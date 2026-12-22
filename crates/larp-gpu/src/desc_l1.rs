//! Lock-free L1-resident (256-entry, ~8 KiB) per-worker descriptor-table fingerprint cache
//! (`LARP_DESC_L1_CACHE=1`, `=0` disables). Uses a 128-bit double hash + global `AtomicU64`
//! epoch bumped on heap reset / view write / texture unmap / frame boundary for zero staleness.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;

const SLOTS: usize = 256;
const SLOT_MASK: usize = SLOTS - 1;

static DESC_L1_EPOCH: AtomicU64 = AtomicU64::new(1);

pub(crate) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_DESC_L1_CACHE").as_deref() != Ok("0"))
}

#[inline]
pub(crate) fn bump_epoch() {
    DESC_L1_EPOCH.fetch_add(1, Ordering::Release);
}

#[inline]
pub(crate) fn current_epoch() -> u64 {
    DESC_L1_EPOCH.load(Ordering::Acquire)
}

#[inline]
fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

/// 128-bit collision-resistant fingerprint for a slice of descriptor keys/handles.
#[inline]
pub(crate) fn fingerprint_u64s(seed: u64, vals: &[u64]) -> (u64, u64) {
    let mut h1 = splitmix64(seed ^ (vals.len() as u64));
    let mut h2 = splitmix64(seed.wrapping_mul(0x517c_c1b7_2722_0a95) ^ 0xa076_1d64_78bd_642f);
    for &v in vals {
        h1 = splitmix64(h1 ^ v);
        h2 = h2.rotate_left(17).wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ splitmix64(v);
    }
    (h1, h2)
}

#[derive(Clone, Copy, Default)]
struct Entry {
    epoch: u64,
    heap_id: u64,
    hash1: u64,
    hash2: u64,
    root_slot: u32,
    len: u32,
    gpu_ptr: u64,
}

pub(crate) struct DescL1Cache {
    entries: [Entry; SLOTS],
    hits: u64,
    misses: u64,
}

impl Default for DescL1Cache {
    fn default() -> Self {
        Self::new()
    }
}

impl DescL1Cache {
    pub(crate) fn new() -> Self {
        Self {
            entries: [Entry::default(); SLOTS],
            hits: 0,
            misses: 0,
        }
    }

    #[inline]
    pub(crate) fn lookup(
        &mut self,
        heap_id: u64,
        root_slot: u32,
        len: u32,
        hash1: u64,
        hash2: u64,
    ) -> Option<u64> {
        if !enabled() {
            return None;
        }
        let ep = current_epoch();
        let idx = ((hash1 ^ heap_id ^ (root_slot as u64)) as usize) & SLOT_MASK;
        let e = self.entries[idx];
        if e.epoch == ep
            && e.heap_id == heap_id
            && e.root_slot == root_slot
            && e.len == len
            && e.hash1 == hash1
            && e.hash2 == hash2
        {
            self.hits += 1;
            return Some(e.gpu_ptr);
        }
        self.misses += 1;
        None
    }

    #[inline]
    pub(crate) fn insert(
        &mut self,
        heap_id: u64,
        root_slot: u32,
        len: u32,
        hash1: u64,
        hash2: u64,
        gpu_ptr: u64,
    ) {
        if !enabled() {
            return;
        }
        let idx = ((hash1 ^ heap_id ^ (root_slot as u64)) as usize) & SLOT_MASK;
        self.entries[idx] = Entry {
            epoch: current_epoch(),
            heap_id,
            hash1,
            hash2,
            root_slot,
            len,
            gpu_ptr,
        };
    }

    #[inline]
    pub(crate) fn stats(&self) -> (u64, u64) {
        (self.hits, self.misses)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desc_l1_hits_and_invalidates_on_epoch_bump() {
        let mut c = DescL1Cache::new();
        let (h1, h2) = fingerprint_u64s(7, &[0x11, 0x22, 0x33]);
        assert_eq!(c.lookup(1, 2, 3, h1, h2), None);
        c.insert(1, 2, 3, h1, h2, 0xdead_beef);
        assert_eq!(c.lookup(1, 2, 3, h1, h2), Some(0xdead_beef));
        // Wrong hash2 must miss
        assert_eq!(c.lookup(1, 2, 3, h1, h2 ^ 1), None);
        // Global epoch bump must invalidate immediately
        bump_epoch();
        assert_eq!(c.lookup(1, 2, 3, h1, h2), None);
    }
}