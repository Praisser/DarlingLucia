//! Host copies of memory the GPU owns outside the title's alias pool
//! (`crate::shadow`'s owned copies), placed in shared 4–8 MiB reusable heaps
//! (`LARP_OWNED_SLABS`, on by default; `0` commits each on its own).
//!
//! Each committed buffer is a kernel allocation costing 1–3 ms on the title's
//! render thread. Placing copies inside shared 4 MiB (tight `< 9 GiB` VRAM) or
//! 8 MiB (larger VRAM) heaps cuts kernel `CreateHeap` stalls and reduces VRAM
//! pinning compared to monolithic 16 MiB bump-only slabs:
//! - Copies pack fullest-heap-first into any heap with remaining virgin zeroed
//!   tail, so a single large request never abandons half-empty heaps.
//! - Each placed buffer carries a [`Placed`] handle whose drop routes its slab
//!   credit through `crate::host::retire` (fence-gated retirement), returning
//!   empty heaps immediately under VRAM/RAM pressure or once idle.
//! - Every slice comes from a fresh D3D12-zeroed virgin tail, preserving the
//!   zero-initialized buffer invariant without requiring cross-queue clears.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::{
    D3D12_HEAP_DESC, D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS, D3D12_HEAP_PROPERTIES,
    D3D12_HEAP_TYPE_DEFAULT, ID3D12Heap,
};

/// Normal heap size (`8 MiB`) and tight `< 9 GiB` heap size (`4 MiB`).
const HEAP_NORMAL: u64 = 8 << 20;
const HEAP_TIGHT: u64 = 4 << 20;
/// Largest copy placed (`1 MiB`).
const LARGEST: u64 = 1 << 20;
/// Buffer placement alignment (`64 KiB`).
const ALIGN: u64 = 1 << 16;
/// Growth slack past twice live copy bytes (`may_grow`).
const SLACK: u64 = 64 << 20;

fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::switch_on("LARP_OWNED_SLABS"))
}

fn heap_capacity(tight: bool) -> u64 {
    if tight { HEAP_TIGHT } else { HEAP_NORMAL }
}

/// Live copy bytes and kept heap bytes.
#[derive(Default)]
struct Counts {
    live: AtomicU64,
    kept: AtomicU64,
}

static COUNTS: Counts = Counts {
    live: AtomicU64::new(0),
    kept: AtomicU64::new(0),
};

/// A heap's share of `Counts::kept`, credited when dropped.
struct Book {
    counts: &'static Counts,
    capacity: u64,
}

impl Drop for Book {
    fn drop(&mut self) {
        self.counts.kept.fetch_sub(self.capacity, Relaxed);
    }
}

struct SlabHeap<H> {
    id: u64,
    heap: H,
    size: u64,
    zeroed_hwm: u64,
    live_bytes: u64,
    empty_since_ms: Option<u64>,
    _book: Book,
}

impl<H> SlabHeap<H> {
    fn virgin_left(&self) -> u64 {
        self.size.saturating_sub(self.zeroed_hwm)
    }

    fn take_virgin(&mut self, bytes: u64) -> Option<u64> {
        let at = self.zeroed_hwm.checked_next_multiple_of(ALIGN)?;
        let end = at.checked_add(bytes)?;
        if end > self.size {
            return None;
        }
        self.zeroed_hwm = end;
        self.live_bytes = self.live_bytes.saturating_add(bytes);
        self.empty_since_ms = None;
        Some(at)
    }

    fn release_bytes(&mut self, bytes: u64, now_ms: u64) {
        self.live_bytes = self.live_bytes.saturating_sub(bytes);
        if self.live_bytes == 0 {
            self.empty_since_ms = Some(now_ms);
        }
    }
}

/// Fence-retired slot token held by [`Placed`] and released once GPU
/// submissions referencing the buffer have finished.
struct SlotReturn<H: 'static> {
    slabs: &'static Slabs<H>,
    heap_id: u64,
    bytes: u64,
}

impl<H: 'static> Drop for SlotReturn<H> {
    fn drop(&mut self) {
        self.slabs.release_slot(self.heap_id, self.bytes);
    }
}

/// A copy's place: kept with the host copy, counting its bytes as alive until
/// the copy is retired after GPU completion.
pub(crate) struct Placed {
    slot: Option<SlotReturn<ID3D12Heap>>,
    retire: fn(SlotReturn<ID3D12Heap>),
}

impl Drop for Placed {
    fn drop(&mut self) {
        if let Some(slot) = self.slot.take() {
            (self.retire)(slot);
        }
    }
}

fn may_grow(live: u64, kept: u64, size: u64, capacity: u64) -> bool {
    kept.saturating_add(capacity)
        <= live
            .saturating_add(size)
            .saturating_mul(2)
            .saturating_add(SLACK)
}

struct Slabs<H: 'static> {
    counts: &'static Counts,
    heaps: Mutex<Vec<SlabHeap<H>>>,
    next_id: AtomicU64,
    now_ms: fn() -> u64,
    over_pressure: fn() -> bool,
}

impl<H: 'static> Slabs<H> {
    const fn new(
        counts: &'static Counts,
        now_ms: fn() -> u64,
        over_pressure: fn() -> bool,
    ) -> Self {
        Self {
            counts,
            heaps: Mutex::new(Vec::new()),
            next_id: AtomicU64::new(1),
            now_ms,
            over_pressure,
        }
    }

    fn release_slot(&self, heap_id: u64, bytes: u64) {
        self.counts.live.fetch_sub(bytes, Relaxed);
        let now = (self.now_ms)();
        let drop_heap = {
            let mut heaps = self.heaps.lock().unwrap_or_else(|e| e.into_inner());
            let Some(idx) = heaps.iter().position(|h| h.id == heap_id) else {
                return;
            };
            heaps[idx].release_bytes(bytes, now);
            if heaps[idx].live_bytes != 0 {
                return;
            }
            // Drop exhausted empty heaps immediately (no virgin tail left) or
            // when another empty heap exists; keep at most one fresh spare unless
            // under pressure.
            let exhausted = heaps[idx].virgin_left() < ALIGN;
            let has_other_empty = heaps
                .iter()
                .enumerate()
                .any(|(i, h)| i != idx && h.live_bytes == 0);
            if exhausted || has_other_empty {
                Some(heaps.swap_remove(idx))
            } else {
                None
            }
        };
        drop(drop_heap);

        if (self.over_pressure)() {
            let spare = {
                let mut heaps = self.heaps.lock().unwrap_or_else(|e| e.into_inner());
                heaps
                    .iter()
                    .position(|h| h.live_bytes == 0)
                    .map(|i| heaps.swap_remove(i))
            };
            drop(spare);
        }
    }

    fn drop_empty(&self, idle_ms: Option<u64>) -> u64 {
        let now = (self.now_ms)();
        let mut gone = Vec::new();
        {
            let Ok(mut heaps) = self.heaps.try_lock() else {
                return 0;
            };
            let mut i = 0;
            while i < heaps.len() {
                let is_empty = heaps[i].live_bytes == 0;
                let stale = match idle_ms {
                    None => is_empty,
                    Some(ms) => {
                        is_empty
                            && heaps[i]
                                .empty_since_ms
                                .is_some_and(|at| now.saturating_sub(at) >= ms)
                    }
                };
                if stale {
                    gone.push(heaps.swap_remove(i));
                } else {
                    i += 1;
                }
            }
        }
        let freed: u64 = gone.iter().map(|h| h.size).sum();
        drop(gone);
        freed
    }
}

impl<H: Clone + 'static> Slabs<H> {
    fn place_slot(
        &'static self,
        size: u64,
        capacity: u64,
        make: impl FnOnce(u64) -> Option<H>,
    ) -> Option<(H, u64, SlotReturn<H>)> {
        if size == 0 || size > LARGEST {
            return None;
        }
        let bytes = size.next_multiple_of(ALIGN);
        {
            let mut heaps = self.heaps.lock().unwrap_or_else(|e| e.into_inner());
            // Fullest-heap-first: pack into the heap with the smallest remaining
            // virgin tail that fits `bytes`, avoiding abandoning half-full heaps.
            if let Some(idx) = heaps
                .iter()
                .enumerate()
                .filter(|(_, h)| h.virgin_left() >= bytes)
                .min_by_key(|(_, h)| h.virgin_left())
                .map(|(i, _)| i)
                && let Some(at) = heaps[idx].take_virgin(bytes)
            {
                let h = &heaps[idx];
                self.counts.live.fetch_add(bytes, Relaxed);
                return Some((
                    h.heap.clone(),
                    at,
                    SlotReturn { slabs: self, heap_id: h.id, bytes },
                ));
            }
            if !may_grow(
                self.counts.live.load(Relaxed),
                self.counts.kept.load(Relaxed),
                bytes,
                capacity,
            ) {
                return None;
            }
        }

        let heap = make(capacity)?;
        let id = self.next_id.fetch_add(1, Relaxed);
        self.counts.kept.fetch_add(capacity, Relaxed);
        let mut fresh = SlabHeap {
            id,
            heap: heap.clone(),
            size: capacity,
            zeroed_hwm: 0,
            live_bytes: 0,
            empty_since_ms: None,
            _book: Book { counts: self.counts, capacity },
        };
        let at = fresh.take_virgin(bytes)?;
        self.counts.live.fetch_add(bytes, Relaxed);
        self.heaps
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(fresh);
        Some((heap, at, SlotReturn { slabs: self, heap_id: id, bytes }))
    }
}

// SAFETY: D3D12 heaps are free-threaded.
unsafe impl Send for SlabHeap<ID3D12Heap> {}
// SAFETY: `Slabs` synchronizes heap access through `Mutex` and atomics.
unsafe impl Sync for Slabs<ID3D12Heap> {}
// SAFETY: `SlotReturn` only holds a `&'static Slabs` reference and plain integers.
unsafe impl Send for SlotReturn<ID3D12Heap> {}
unsafe impl Sync for SlotReturn<ID3D12Heap> {}

static SLABS: Slabs<ID3D12Heap> = Slabs::new(&COUNTS, crate::host::now_ms, over_pressure);

fn over_pressure() -> bool {
    crate::cardmem::tight_over_budget() || crate::cardmem::ram::is_critical()
}

/// A heap and an offset in it, never placed before, for a buffer of `size`
/// bytes, and the [`Placed`] guard to keep with the copy; `None` commits the
/// copy on its own.
pub(crate) fn place(size: u64) -> Option<(ID3D12Heap, u64, Placed)> {
    if !enabled() {
        return None;
    }
    let capacity = heap_capacity(crate::cardmem::tight_budget());
    let (heap, offset, slot) = SLABS.place_slot(size, capacity, make)?;
    Some((
        heap,
        offset,
        Placed { slot: Some(slot), retire: crate::host::retire },
    ))
}

/// Sweeps idle empty copy slabs under memory pressure (1 Hz from `cardmem::ram`).
pub(crate) fn sweep() {
    if !enabled() {
        return;
    }
    let idle_ms = if crate::cardmem::tight_over_budget() || crate::cardmem::ram::is_critical() {
        Some(0)
    } else if crate::cardmem::over_target() || crate::cardmem::ram::giving() {
        Some(2_000)
    } else if crate::cardmem::tight_budget() {
        Some(10_000)
    } else {
        return;
    };
    let _ = SLABS.drop_empty(idle_ms);
}

/// Synchronously releases all completely empty copy slabs (used by OOM rescue
/// and critical RAM reclaim). Returns freed bytes.
pub(crate) fn let_go_of_empty() -> u64 {
    SLABS.drop_empty(None)
}

fn make(capacity: u64) -> Option<ID3D12Heap> {
    let host = crate::host::host()?;
    let desc = D3D12_HEAP_DESC {
        SizeInBytes: capacity,
        Properties: D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_DEFAULT,
            ..Default::default()
        },
        Alignment: 0,
        Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
    };
    let made = crate::cardmem::rescue::retry_oom(|| {
        let mut heap: Option<ID3D12Heap> = None;
        // SAFETY: plain heap creation; zero-initialized by default.
        unsafe { host.device.CreateHeap(&desc, &mut heap) }?;
        heap.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_POINTER))
    });
    let heap = match made {
        Ok(heap) => heap,
        Err(err) => {
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| {
                tracing::warn!(
                    error = %err,
                    "host copies: no heap to place them in: each is made on its own (said once)"
                )
            });
            return None;
        }
    };
    crate::hostmem::heap(crate::hostmem::Pool::Copies, &heap);
    crate::residency::set_heap(&host.device, &heap, crate::residency::Priority::Elevated);
    crate::host::name(&heap, || "host copies of memory the GPU owns".to_owned());
    tracing::debug!(
        capacity_mb = capacity >> 20,
        live_mb = COUNTS.live.load(Relaxed) >> 20,
        kept_mb = (COUNTS.kept.load(Relaxed) + capacity) >> 20,
        "host copies: reusable slab heap created"
    );
    Some(heap)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_slabs(over: fn() -> bool) -> &'static Slabs<u32> {
        let counts: &'static Counts = Box::leak(Box::default());
        Box::leak(Box::new(Slabs::new(counts, || 1_000, over)))
    }

    #[test]
    fn capacities_scale_for_tight_and_normal_cards() {
        assert_eq!(heap_capacity(true), 4 << 20);
        assert_eq!(heap_capacity(false), 8 << 20);
    }

    #[test]
    fn packs_fullest_tail_first_without_abandoning_half_empty_heaps() {
        let slabs = test_slabs(|| false);
        let cap = 4 * ALIGN;
        // Allocate 3 * ALIGN -> 1 * ALIGN left in heap 1.
        let a = slabs.place_slot(3 * ALIGN, cap, |_| Some(1)).unwrap();
        assert_eq!((a.0, a.1), (1, 0));
        // Request 2 * ALIGN -> creates heap 2 (2 * ALIGN left).
        let b = slabs.place_slot(2 * ALIGN, cap, |_| Some(2)).unwrap();
        assert_eq!((b.0, b.1), (2, 0));
        // Request 1 * ALIGN -> packs into heap 1's remaining 1 * ALIGN tail!
        let c = slabs.place_slot(ALIGN, cap, |_| unreachable!()).unwrap();
        assert_eq!((c.0, c.1), (1, 3 * ALIGN));
        assert_eq!(slabs.counts.live.load(Relaxed), 6 * ALIGN);
        assert_eq!(slabs.counts.kept.load(Relaxed), 2 * cap);
        // Dropping a & c empties exhausted heap 1 immediately.
        drop((a, c));
        assert_eq!(slabs.counts.kept.load(Relaxed), cap);
        drop(b);
    }

    #[test]
    fn over_pressure_reclaims_last_empty_heap_and_let_go_empties_all() {
        let slabs = test_slabs(|| true);
        let cap = 4 * ALIGN;
        let a = slabs.place_slot(ALIGN, cap, |_| Some(1)).unwrap();
        assert_eq!(slabs.counts.kept.load(Relaxed), cap);
        drop(a);
        assert_eq!(slabs.counts.live.load(Relaxed), 0);
        assert_eq!(slabs.counts.kept.load(Relaxed), 0);

        let slabs2 = test_slabs(|| false);
        let b = slabs2.place_slot(ALIGN, cap, |_| Some(1)).unwrap();
        drop(b);
        assert_eq!(slabs2.counts.kept.load(Relaxed), cap);
        assert_eq!(slabs2.drop_empty(None), cap);
        assert_eq!(slabs2.counts.kept.load(Relaxed), 0);
    }

    #[test]
    fn growth_bound_matches_twice_live_plus_slack() {
        assert!(may_grow(0, 0, ALIGN, SLACK));
        assert!(!may_grow(0, ALIGN, 0, SLACK));
        assert!(may_grow(ALIGN, SLACK, 0, 2 * ALIGN));
        assert!(!may_grow(ALIGN, SLACK, 0, 2 * ALIGN + 1));
    }
}
