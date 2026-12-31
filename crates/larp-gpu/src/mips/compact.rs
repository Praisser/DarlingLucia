//! Sparse texture heap compaction (`LARP_OPT_TEXTURE_COMPACT`, default ON).
//!
//! When streamed textures come and go during long drives, 32/64 MiB D3D12MA
//! pool heaps accumulate hundreds of megabytes of stranded free space while
//! the VRAM governor starts downgrading texture resolution. This pass
//! identifies the sparsest heaps, drops any unreferenced kept-reserve textures
//! in them, and relocates idle settled textures into *existing* denser heaps
//! (`ALLOCATION_FLAG_NEVER_ALLOCATE` — VRAM never spikes) using the existing
//! `Op::Copy` + `Op::Shows` pipeline in `Host::mips_send`.

use super::*;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

const MIN_FREE_IN_HEAPS_BYTES: u64 = 128 << 20;
const NEAR_TARGET_MARGIN_BYTES: u64 = 300 << 20;
const MAX_TEXTURES_PER_PASS: usize = 64;
const MAX_BYTES_PER_PASS: u64 = 24 << 20;
const CALM_FRAME_STRIDE: u64 = 30;
const URGENT_FRAME_STRIDE: u64 = 10;
const REFUSAL_LIMIT: u32 = 4;
const REFUSAL_COOLDOWN: Duration = Duration::from_secs(30);

static LAST_FRAME: AtomicU64 = AtomicU64::new(0);
static MOVED_TEXTURES: AtomicU64 = AtomicU64::new(0);
static MOVED_BYTES: AtomicU64 = AtomicU64::new(0);
static REFUSED_TOTAL: AtomicU64 = AtomicU64::new(0);

struct Backoff {
    consecutive_refusals: u32,
    rest_until: Option<Instant>,
}

static BACKOFF: Mutex<Backoff> = Mutex::new(Backoff {
    consecutive_refusals: 0,
    rest_until: None,
});

pub(super) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("LARP_OPT_TEXTURE_COMPACT")
            .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
    })
}

fn single_plane_subresources(desc: &D3D12_RESOURCE_DESC) -> Option<u32> {
    if desc.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D || desc.SampleDesc.Count != 1 {
        return None;
    }
    if (desc.Flags.0
        & (D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET.0 | D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL.0))
        != 0
    {
        return None;
    }
    let mips = u32::from(desc.MipLevels);
    let slices = u32::from(desc.DepthOrArraySize);
    let count = mips.checked_mul(slices)?;
    (count > 0 && count <= 1024).then_some(count)
}

/// Evaluates whether sparse texture heap compaction should run this frame and,
/// if so, queues up to `MAX_TEXTURES_PER_PASS` / `MAX_BYTES_PER_PASS` safe
/// relocations via `Op::Copy` + `Op::Shows`.
pub(super) fn maybe_compact(frame: u64) {
    if !enabled() {
        return;
    }
    let Some([all_heap_bytes, taken_bytes]) = crate::texheap::bytes() else {
        return;
    };
    let free_in_heaps = all_heap_bytes.saturating_sub(taken_bytes);
    if free_in_heaps < MIN_FREE_IN_HEAPS_BYTES {
        return;
    }

    let (used, target) = match crate::cardmem::figures() {
        Some(f) if f.target() > 0 => (f.used, f.target()),
        _ => return,
    };
    let urgent = used >= target;
    if !urgent && used.saturating_add(NEAR_TARGET_MARGIN_BYTES) < target {
        return;
    }

    let stride = if urgent { URGENT_FRAME_STRIDE } else { CALM_FRAME_STRIDE };
    let prev = LAST_FRAME.load(Relaxed);
    if frame < prev.saturating_add(stride) {
        return;
    }
    {
        let bo = BACKOFF.lock().unwrap_or_else(|e| e.into_inner());
        if bo.rest_until.is_some_and(|t| Instant::now() < t) {
            return;
        }
    }
    if LAST_FRAME
        .compare_exchange(prev, frame, Relaxed, Relaxed)
        .is_err()
    {
        return;
    }

    let Some(host) = crate::host::host() else {
        return;
    };

    // Snapshot candidate idle textures grouped by their D3D12MA heap ID under
    // `MIPS`, then release the lock before calling D3D12MA / CreatePlacedResource.
    struct Candidate {
        slot_index: usize,
        generation: u16,
        handle: u64,
        heap_id: u64,
        bytes: u64,
        subresources: u32,
        old_hosted: Arc<Hosted>,
    }

    let block = crate::texheap::block_size().max(1);
    let sparse_limit = block.saturating_mul(60) / 100;

    let candidates: Vec<Candidate> = {
        let Ok(mut guard) = MIPS.try_lock() else {
            return;
        };
        let Some(m) = guard.as_mut() else {
            return;
        };

        let mut heap_bytes: HashMap<u64, u64> = HashMap::new();
        let mut heap_large: HashMap<u64, bool> = HashMap::new();
        let mut raw_cands: Vec<Candidate> = Vec::new();

        for (idx, slot) in m.slots.iter().enumerate() {
            let Some(rec) = slot.record.as_ref() else {
                continue;
            };
            if rec.loaded.is_some() || !rec.changes.is_empty() {
                continue;
            }
            let Some((_, _, ref hosted)) = rec.shown else {
                continue;
            };
            if !hosted.ready() {
                continue;
            }
            let Some(tex) = hosted.made() else {
                continue;
            };
            let Some(bytes) = hosted.bytes() else {
                continue;
            };
            let heap_id = crate::texheap::heap_of(tex);
            if heap_id == 0 {
                continue;
            }
            *heap_bytes.entry(heap_id).or_insert(0) += bytes;
            if hosted.desc().Alignment != 4096 {
                heap_large.insert(heap_id, true);
            }

            // Only relocate when unshared or solely owned by this handle in `store`.
            if let Some(name) = rec.shown_name {
                if m.store.by_name.get(&name).is_none_or(|s| s.users > 1) {
                    continue;
                }
            }
            let Some(subresources) = single_plane_subresources(hosted.desc()) else {
                continue;
            };
            let handle = handle_of(idx as u32, slot.generation);
            raw_cands.push(Candidate {
                slot_index: idx,
                generation: slot.generation,
                handle,
                heap_id,
                bytes,
                subresources,
                old_hosted: hosted.clone(),
            });
        }

        // Pick the sparsest heaps below 60% full, prioritizing 32/64 MiB
        // standard heaps over 8 MiB 4 KiB-aligned heaps so each pass reclaims
        // megabytes instead of getting capped on tiny 4 KiB textures.
        let mut sparse_heaps: Vec<(bool, u64, u64)> = heap_bytes
            .into_iter()
            .filter(|&(_, used_b)| used_b > 0 && used_b <= sparse_limit)
            .map(|(h, used_b)| (heap_large.get(&h).copied().unwrap_or(false), used_b, h))
            .collect();
        sparse_heaps.sort_by_key(|&(is_large, used_b, _)| (!is_large, used_b));
        let target_heaps: HashSet<u64> = sparse_heaps.into_iter().take(3).map(|(_, _, h)| h).collect();
        if target_heaps.is_empty() {
            return;
        }

        // Drop any unreferenced kept-only reserve textures sitting in target sparse heaps.
        let kept_in_targets: Vec<Name> = m
            .store
            .by_name
            .iter()
            .filter_map(|(&name, s)| {
                if s.users == 0 {
                    let h = s.hosted.made().map(crate::texheap::heap_of).unwrap_or(0);
                    if target_heaps.contains(&h) {
                        return Some(name);
                    }
                }
                None
            })
            .collect();
        for name in kept_in_targets {
            if let Some(s) = m.store.remove_entry(name) {
                m.store.kept.remove(&s.since);
                m.store.kept_bytes = m.store.kept_bytes.saturating_sub(s.bytes);
                m.store.going.push_back((crate::host::started(), frame, s.bytes));
            }
        }

        let mut picked: Vec<Candidate> = raw_cands
            .into_iter()
            .filter(|c| target_heaps.contains(&c.heap_id))
            .collect();
        picked.sort_by_key(|c| (c.heap_id, std::cmp::Reverse(c.bytes)));
        picked
    };

    if candidates.is_empty() {
        return;
    }

    // Relocate outside the `MIPS` lock (never allocates a new heap).
    let mut moved_count = 0usize;
    let mut moved_b = 0u64;
    let mut local_refusals = 0u32;
    let mut ready_ops: Vec<(usize, u16, u64, Arc<Hosted>, Arc<Hosted>, u32, u64)> = Vec::new();

    for c in candidates {
        if moved_count >= MAX_TEXTURES_PER_PASS || moved_b >= MAX_BYTES_PER_PASS {
            break;
        }
        let Some(old_tex) = c.old_hosted.made() else {
            continue;
        };
        match crate::texheap::relocate(host, old_tex) {
            Some((new_tex, new_bytes)) => {
                let new_hosted = Hosted::for_relocated(&c.old_hosted, new_tex, new_bytes);
                ready_ops.push((
                    c.slot_index,
                    c.generation,
                    c.handle,
                    c.old_hosted,
                    new_hosted,
                    c.subresources,
                    new_bytes,
                ));
                moved_count += 1;
                moved_b += new_bytes;
                local_refusals = 0;
            }
            None => {
                local_refusals += 1;
                REFUSED_TOTAL.fetch_add(1, Relaxed);
                if local_refusals >= REFUSAL_LIMIT {
                    break;
                }
            }
        }
    }

    {
        let mut bo = BACKOFF.lock().unwrap_or_else(|e| e.into_inner());
        if moved_count > 0 {
            bo.consecutive_refusals = 0;
            bo.rest_until = None;
        } else if local_refusals > 0 {
            bo.consecutive_refusals = bo.consecutive_refusals.saturating_add(local_refusals);
            if bo.consecutive_refusals >= REFUSAL_LIMIT {
                bo.rest_until = Some(Instant::now() + REFUSAL_COOLDOWN);
                bo.consecutive_refusals = 0;
            }
        }
    }

    if ready_ops.is_empty() {
        return;
    }

    // Atomically publish relocations whose handle & `old_hosted` are still unchanged.
    let mut ops_to_queue: Vec<Op> = Vec::with_capacity(ready_ops.len() * 2);
    let mut published = 0u64;
    let mut published_bytes = 0u64;

    {
        let mut guard = MIPS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(m) = guard.as_mut() {
            for (slot_idx, generation, handle, old_hosted, new_hosted, subresources, bytes) in ready_ops {
                let Some(slot) = m.slots.get_mut(slot_idx) else {
                    continue;
                };
                if slot.generation != generation {
                    continue;
                }
                let Some(rec) = slot.record.as_mut() else {
                    continue;
                };
                if rec.loaded.is_some() || !rec.changes.is_empty() {
                    continue;
                }
                let Some((_, _, ref mut cur_hosted)) = rec.shown else {
                    continue;
                };
                if !Arc::ptr_eq(cur_hosted, &old_hosted) {
                    continue;
                }
                if let Some(name) = rec.shown_name {
                    if let Some(stored) = m.store.by_name.get_mut(&name) {
                        if stored.users > 1 {
                            continue;
                        }
                        stored.hosted = new_hosted.clone();
                    }
                }
                *cur_hosted = new_hosted.clone();
                let subs: Vec<(u32, u32)> = (0..subresources).map(|i| (i, i)).collect();
                ops_to_queue.push(Op::Copy {
                    from: old_hosted,
                    into: new_hosted.clone(),
                    subresources: subs,
                });
                ops_to_queue.push(Op::Shows {
                    handle,
                    hosted: new_hosted,
                });
                published += 1;
                published_bytes += bytes;
            }
        }
    }

    if !ops_to_queue.is_empty() {
        queue(ops_to_queue);
        let total_moved = MOVED_TEXTURES.fetch_add(published, Relaxed) + published;
        let total_mb = (MOVED_BYTES.fetch_add(published_bytes, Relaxed) + published_bytes) >> 20;
        static FIRST_LOG: std::sync::Once = std::sync::Once::new();
        FIRST_LOG.call_once(|| {
            tracing::info!(
                moved = total_moved,
                moved_mb = total_mb,
                free_in_heaps_mb = free_in_heaps >> 20,
                "texture heap compaction active (LARP_OPT_TEXTURE_COMPACT)"
            );
        });
    }
}
