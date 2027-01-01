//! Fence-tracked native PC resource registry (`DEFAULT` / `GPU_UPLOAD`).
//!
//! Provides generational `(slot, generation)` handles with strict GPU fence and
//! grace-period retirement so no migrated native allocation or descriptor slot
//! is reused while still in flight on the GPU. Also provides an AVX2
//! non-temporal streaming copy helper (`_mm256_stream_si256` + `_mm_sfence`)
//! with automatic scalar fallback for write-combined ReBAR `GPU_UPLOAD` writes.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Minimum wall-clock grace period before a retired slot may be recycled,
/// matching the defensive lifetime guard for asynchronous GPU consumers.
pub const RETIRE_GRACE: Duration = Duration::from_millis(1000);

/// Backing heap class for a native resource entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeapClass {
    /// Device-local VRAM (`D3D12_HEAP_TYPE_DEFAULT`).
    Default,
    /// CPU-visible write-combined ReBAR (`D3D12_HEAP_TYPE_GPU_UPLOAD`).
    GpuUpload,
}

/// Generational handle identifying one slot in [`ResourceBook`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ResourceHandle {
    pub slot: u32,
    pub generation: u32,
}

/// Metadata stored per allocated native resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntryMeta {
    pub heap: HeapClass,
    pub size_bytes: u64,
    pub tight_aligned: bool,
    pub last_fence: u64,
}

struct Slot<T> {
    generation: u32,
    value: Option<(EntryMeta, T)>,
}

struct Retired {
    slot: u32,
    fence: u64,
    at: Instant,
}

/// Generational, fence-tracked registry of native D3D12 resources.
pub struct ResourceBook<T> {
    slots: Vec<Slot<T>>,
    retired: VecDeque<Retired>,
    free: Vec<u32>,
    grace: Duration,
}

impl<T> Default for ResourceBook<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> ResourceBook<T> {
    pub fn new() -> Self {
        Self::with_grace(RETIRE_GRACE)
    }

    pub fn with_grace(grace: Duration) -> Self {
        Self {
            slots: Vec::new(),
            retired: VecDeque::new(),
            free: Vec::new(),
            grace,
        }
    }

    /// Reclaims retired slots whose `fence <= completed_fence` and grace
    /// period has elapsed.
    pub fn collect(&mut self, completed_fence: u64, now: Instant) -> usize {
        let mut reclaimed = 0;
        while let Some(front) = self.retired.front() {
            if front.fence <= completed_fence && now.saturating_duration_since(front.at) >= self.grace {
                let item = self.retired.pop_front().unwrap();
                self.free.push(item.slot);
                reclaimed += 1;
            } else {
                break;
            }
        }
        reclaimed
    }

    /// Inserts a resource, recycling a free slot if available.
    pub fn insert(&mut self, meta: EntryMeta, value: T) -> ResourceHandle {
        if let Some(slot_idx) = self.free.pop() {
            let slot = &mut self.slots[slot_idx as usize];
            slot.generation = slot.generation.wrapping_add(1).max(1);
            slot.value = Some((meta, value));
            ResourceHandle {
                slot: slot_idx,
                generation: slot.generation,
            }
        } else {
            let slot_idx = self.slots.len() as u32;
            self.slots.push(Slot {
                generation: 1,
                value: Some((meta, value)),
            });
            ResourceHandle {
                slot: slot_idx,
                generation: 1,
            }
        }
    }

    /// Looks up a live entry, returning `None` if stale or retired.
    pub fn get(&self, handle: ResourceHandle) -> Option<(&EntryMeta, &T)> {
        let slot = self.slots.get(handle.slot as usize)?;
        if slot.generation != handle.generation {
            return None;
        }
        slot.value.as_ref().map(|(m, v)| (m, v))
    }

    /// Updates the highest fence that references `handle`.
    pub fn touch(&mut self, handle: ResourceHandle, fence: u64) -> bool {
        let Some(slot) = self.slots.get_mut(handle.slot as usize) else {
            return false;
        };
        if slot.generation != handle.generation {
            return false;
        }
        if let Some((meta, _)) = slot.value.as_mut() {
            meta.last_fence = meta.last_fence.max(fence);
            return true;
        }
        false
    }

    /// Retires `handle` so its slot is withheld until `fence` completes and
    /// the grace period expires.
    pub fn retire(&mut self, handle: ResourceHandle, fence: u64, now: Instant) -> Option<T> {
        let slot = self.slots.get_mut(handle.slot as usize)?;
        if slot.generation != handle.generation {
            return None;
        }
        let (meta, value) = slot.value.take()?;
        let wait_fence = meta.last_fence.max(fence);
        self.retired.push_back(Retired {
            slot: handle.slot,
            fence: wait_fence,
            at: now,
        });
        Some(value)
    }

    /// Number of currently retired slots awaiting fence/grace reclamation.
    pub fn pending_retired(&self) -> usize {
        self.retired.len()
    }
}

/// Copies `src` into write-combined `dst` using AVX2 non-temporal stores when
/// available and buffers are 32-byte aligned, falling back cleanly to
/// `copy_from_slice` otherwise.
pub fn write_combined_copy(dst: &mut [u8], src: &[u8]) {
    assert_eq!(dst.len(), src.len(), "write_combined_copy length mismatch");
    #[cfg(target_arch = "x86_64")]
    {
        if src.len() >= 32
            && (dst.as_ptr() as usize) & 31 == 0
            && is_x86_feature_detected!("avx2")
        {
            // SAFETY: lengths match, `dst` is 32-byte aligned, and AVX2 is verified.
            unsafe { avx2_stream_copy(dst, src) };
            return;
        }
    }
    dst.copy_from_slice(src);
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn avx2_stream_copy(dst: &mut [u8], src: &[u8]) {
    use std::arch::x86_64::{__m256i, _mm_sfence, _mm256_loadu_si256, _mm256_stream_si256};
    let len = src.len();
    let chunks = len / 32;
    let d_ptr = dst.as_mut_ptr();
    let s_ptr = src.as_ptr();
    for i in 0..chunks {
        let off = i * 32;
        // SAFETY: `off + 32 <= len` and `d_ptr + off` is 32-byte aligned.
        unsafe {
            let v = _mm256_loadu_si256(s_ptr.add(off) as *const __m256i);
            _mm256_stream_si256(d_ptr.add(off) as *mut __m256i, v);
        }
    }
    let tail = chunks * 32;
    if tail < len {
        dst[tail..].copy_from_slice(&src[tail..]);
    }
    // Ensures non-temporal stores are globally ordered before return.
    _mm_sfence();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resource_book_enforces_generation_and_grace_period() {
        let mut book = ResourceBook::with_grace(Duration::from_millis(50));
        let t0 = Instant::now();
        let meta = EntryMeta {
            heap: HeapClass::Default,
            size_bytes: 4096,
            tight_aligned: true,
            last_fence: 5,
        };
        let h1 = book.insert(meta, "rt_a");
        assert_eq!(book.get(h1).map(|(_, v)| *v), Some("rt_a"));
        assert!(book.touch(h1, 10));
        assert_eq!(book.retire(h1, 7, t0), Some("rt_a"));
        assert!(book.get(h1).is_none());
        assert_eq!(book.pending_retired(), 1);

        // Fence completed but grace period not elapsed.
        assert_eq!(book.collect(10, t0 + Duration::from_millis(10)), 0);
        // Grace period elapsed but fence not completed.
        assert_eq!(book.collect(9, t0 + Duration::from_millis(100)), 0);
        // Both satisfied -> reclaimed and slot recycled with bumped generation.
        assert_eq!(book.collect(10, t0 + Duration::from_millis(100)), 1);
        let h2 = book.insert(meta, "rt_b");
        assert_eq!(h2.slot, h1.slot);
        assert_eq!(h2.generation, h1.generation + 1);
        assert!(book.get(h1).is_none());
        assert_eq!(book.get(h2).map(|(_, v)| *v), Some("rt_b"));
    }

    #[test]
    fn write_combined_copy_matches_scalar_with_tail() {
        let src: Vec<u8> = (0..137u8).map(|i| i.wrapping_mul(37).wrapping_add(13)).collect();
        let mut dst = vec![0u8; src.len()];
        write_combined_copy(&mut dst, &src);
        assert_eq!(dst, src);
    }
}
