//! Detour for `0x55ae100` (`ClearHashTableBuckets`, #1 game CPU hotspot).
//! Verified against `game_scarlett_master.exe` (`0x55ae100..0x55ae182`):
//! - `cap == 0` (`+0x0e: jz +0x6f`) and `rem == 0` (`+0x17: jz +0x6f`) both jump
//!   to `*(map + 0x10) = 0; *(ctx + 0xf001c) = 0x3000; return map`.
//! - Non-empty bucket chains are drained in full per bucket (`+0x4c..+0x63`) before
//!   checking `rem != 0` at the outer bucket loop.

#[cfg(windows)]
use super::RecompStatus;
#[cfg(windows)]
use crate::DetourPool;
use crate::{FunctionTarget, SimdTier};

pub const CLEAR_HASH_BUCKETS_RVA: usize = 0x55a_e100;

pub(crate) const CLEAR_HASH_BUCKETS_PROLOGUE: &[u8] = &[
    0x56, 0x48, 0x8b, 0x81, 0x10, 0x00, 0x0f, 0x00, 0x8b, 0x50, 0x08, 0x48,
    0x85, 0xd2, 0x74, 0x5f, 0x44, 0x8b, 0x40, 0x10, 0x45, 0x85, 0xc0, 0x74,
];

pub(crate) fn targets() -> [FunctionTarget; 1] {
    [FunctionTarget {
        name: "ClearHashTableBuckets",
        offset: CLEAR_HASH_BUCKETS_RVA,
        prologue: CLEAR_HASH_BUCKETS_PROLOGUE,
        replacement: clear_hash_buckets_scalar_abi as *const () as usize,
    }]
}

#[inline(always)]
unsafe fn clear_hash_buckets_scalar(ctx: *mut u8) -> *mut u8 {
    // SAFETY: guest `ctx` and `map` follow the verified `0x55ae100` layout.
    unsafe {
        let map = *(ctx.add(0xf0010) as *const *mut u8);
        let cap = *(map.add(0x08) as *const u32) as usize;
        let mut rem = *(map.add(0x10) as *const u32);
        if cap != 0 && rem != 0 {
            let buckets = *(map as *const *mut *mut u8);
            let mut freelist = *(map.add(0x28) as *const *mut u8);
            let mut i = 0usize;
            while i < cap && rem != 0 {
                let mut node = *buckets.add(i);
                if !node.is_null() {
                    *buckets.add(i) = std::ptr::null_mut();
                    while !node.is_null() {
                        let next = *(node.add(0x20) as *const *mut u8);
                        *(node as *mut *mut u8) = freelist;
                        freelist = node;
                        rem = rem.wrapping_sub(1);
                        node = next;
                    }
                }
                i += 1;
            }
            *(map.add(0x28) as *mut *mut u8) = freelist;
        }
        *(map.add(0x10) as *mut u32) = 0;
        *(ctx.add(0xf001c) as *mut u32) = 0x3000;
        map
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe extern "win64" fn clear_hash_buckets_avx2(ctx: *mut u8) -> *mut u8 {

    // SAFETY: guest `ctx` and `map` follow the verified `0x55ae100` layout.
    unsafe {
        let map = *(ctx.add(0xf0010) as *const *mut u8);
        let cap = *(map.add(0x08) as *const u32) as usize;
        let mut rem = *(map.add(0x10) as *const u32);
        if cap != 0 && rem != 0 {
            let buckets = *(map as *const *mut *mut u8);
            let mut freelist = *(map.add(0x28) as *const *mut u8);
            let mut i = 0usize;

            use std::arch::x86_64::{
                _MM_HINT_T0, __m256i, _mm_prefetch, _mm256_castsi256_pd, _mm256_cmpeq_epi64,
                _mm256_loadu_si256, _mm256_movemask_pd, _mm256_or_si256, _mm256_setzero_si256,
                _mm256_testz_si256,
            };
            let zero = _mm256_setzero_si256();
            while i + 16 <= cap && rem != 0 {
                if i + 64 < cap {
                    _mm_prefetch(buckets.add(i + 64) as *const i8, _MM_HINT_T0);
                }
                let v0 = _mm256_loadu_si256(buckets.add(i) as *const __m256i);
                let v1 = _mm256_loadu_si256(buckets.add(i + 4) as *const __m256i);
                let v2 = _mm256_loadu_si256(buckets.add(i + 8) as *const __m256i);
                let v3 = _mm256_loadu_si256(buckets.add(i + 12) as *const __m256i);
                let combined = _mm256_or_si256(_mm256_or_si256(v0, v1), _mm256_or_si256(v2, v3));
                if _mm256_testz_si256(combined, combined) != 0 {
                    i += 16;
                    continue;
                }
                let m0 = ((!_mm256_movemask_pd(_mm256_castsi256_pd(_mm256_cmpeq_epi64(v0, zero)))) as u32) & 0xF;
                let m1 = ((!_mm256_movemask_pd(_mm256_castsi256_pd(_mm256_cmpeq_epi64(v1, zero)))) as u32) & 0xF;
                let m2 = ((!_mm256_movemask_pd(_mm256_castsi256_pd(_mm256_cmpeq_epi64(v2, zero)))) as u32) & 0xF;
                let m3 = ((!_mm256_movemask_pd(_mm256_castsi256_pd(_mm256_cmpeq_epi64(v3, zero)))) as u32) & 0xF;
                let mut mask = m0 | (m1 << 4) | (m2 << 8) | (m3 << 12);
                while mask != 0 {
                    let b = mask.trailing_zeros() as usize;
                    mask &= mask - 1;
                    let j = i + b;
                    let mut node = *buckets.add(j);
                    *buckets.add(j) = std::ptr::null_mut();
                    while !node.is_null() {
                        let next = *(node.add(0x20) as *const *mut u8);
                        *(node as *mut *mut u8) = freelist;
                        freelist = node;
                        rem = rem.wrapping_sub(1);
                        node = next;
                    }
                    if rem == 0 {
                        break;
                    }
                }
                i += 16;
            }
            while i < cap && rem != 0 {
                let mut node = *buckets.add(i);
                if !node.is_null() {
                    *buckets.add(i) = std::ptr::null_mut();
                    while !node.is_null() {
                        let next = *(node.add(0x20) as *const *mut u8);
                        *(node as *mut *mut u8) = freelist;
                        freelist = node;
                        rem = rem.wrapping_sub(1);
                        node = next;
                    }
                }
                i += 1;
            }
            *(map.add(0x28) as *mut *mut u8) = freelist;
        }
        *(map.add(0x10) as *mut u32) = 0;
        *(ctx.add(0xf001c) as *mut u32) = 0x3000;
        map
    }
}

unsafe extern "win64" fn clear_hash_buckets_scalar_abi(ctx: *mut u8) -> *mut u8 {
    unsafe { clear_hash_buckets_scalar(ctx) }
}

/// # Safety
/// `base..base+size` must be the mapped retail title image before threads run it.
#[cfg(windows)]
pub(crate) unsafe fn apply(base: usize, size: usize, simd: SimdTier, pool: &mut DetourPool) -> usize {
    let replacement = match simd {
        #[cfg(target_arch = "x86_64")]
        SimdTier::Avx512 | SimdTier::Avx2Fma => clear_hash_buckets_avx2 as *const () as usize,
        _ => clear_hash_buckets_scalar_abi as *const () as usize,
    };
    let target = FunctionTarget {
        name: "ClearHashTableBuckets",
        offset: CLEAR_HASH_BUCKETS_RVA,
        prologue: CLEAR_HASH_BUCKETS_PROLOGUE,
        replacement,
    };
    let status = unsafe { crate::install_detour(base, size, pool, &target) };
    usize::from(status == RecompStatus::Done)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[repr(align(16))]
    struct NodeBuf([u8; 48]);

    #[repr(align(16))]
    struct MapBuf([u8; 64]);

    struct CtxBuf(Vec<u8>);

    impl CtxBuf {
        fn new(map_ptr: *mut u8) -> Self {
            let mut v = vec![0u8; 0xf0040];
            unsafe {
                (v.as_mut_ptr().add(0xf0010) as *mut *mut u8).write(map_ptr);
            }
            Self(v)
        }
    }

    fn run_case(cap: usize, chains: &[Vec<usize>], rem: u32, use_avx2: bool) -> (Vec<usize>, Vec<usize>, u32, u32) {
        let mut nodes: Vec<NodeBuf> = (0..16).map(|_| NodeBuf([0u8; 48])).collect();
        let mut buckets: Vec<*mut u8> = vec![std::ptr::null_mut(); cap.max(1)];
        for (b_idx, chain) in chains.iter().enumerate() {
            if b_idx >= cap || chain.is_empty() {
                continue;
            }
            buckets[b_idx] = nodes[chain[0]].0.as_mut_ptr();
            for w in chain.windows(2) {
                let ptr = nodes[w[0]].0.as_mut_ptr();
                let next_ptr = nodes[w[1]].0.as_mut_ptr();
                unsafe { (ptr.add(0x20) as *mut *mut u8).write(next_ptr) };
            }
            let last_ptr = nodes[*chain.last().unwrap()].0.as_mut_ptr();
            unsafe { (last_ptr.add(0x20) as *mut *mut u8).write(std::ptr::null_mut()) };
        }
        let mut map = MapBuf([0u8; 64]);
        let map_ptr = map.0.as_mut_ptr();
        let sentinel = nodes[15].0.as_mut_ptr();
        unsafe {
            (map_ptr as *mut *mut *mut u8).write(if cap == 0 { std::ptr::null_mut() } else { buckets.as_mut_ptr() });
            (map_ptr.add(0x08) as *mut u32).write(cap as u32);
            (map_ptr.add(0x10) as *mut u32).write(rem);
            (map_ptr.add(0x28) as *mut *mut u8).write(sentinel);
        }
        let mut ctx = CtxBuf::new(map_ptr);
        let ctx_ptr = ctx.0.as_mut_ptr();
        let ret = unsafe {
            if use_avx2 && std::arch::is_x86_feature_detected!("avx2") {
                clear_hash_buckets_avx2(ctx_ptr)
            } else {
                clear_hash_buckets_scalar_abi(ctx_ptr)
            }
        };
        assert_eq!(ret, map_ptr);
        let mut freelist_order = Vec::new();
        let mut cur = unsafe { *(map_ptr.add(0x28) as *const *mut u8) };
        while !cur.is_null() {
            let idx = nodes.iter().position(|n| n.0.as_ptr() == cur).expect("valid node");
            freelist_order.push(idx);
            cur = unsafe { *(cur as *const *mut u8) };
        }
        let remaining_nonnull: Vec<usize> = (0..cap)
            .filter(|&i| !buckets[i].is_null())
            .collect();
        let out_count = unsafe { *(map_ptr.add(0x10) as *const u32) };
        let out_status = unsafe { *(ctx_ptr.add(0xf001c) as *const u32) };
        (freelist_order, remaining_nonnull, out_count, out_status)
    }

    #[test]
    fn clear_hash_buckets_avx2_matches_scalar_across_capacities() {
        for cap in 0usize..=64 {
            // Empty map
            let s = run_case(cap, &[], 0, false);
            let a = run_case(cap, &[], 0, true);
            assert_eq!(s, a, "empty cap={cap}");
            assert_eq!(a.2, 0);
            assert_eq!(a.3, 0x3000);

            if cap > 0 {
                // Sparse multi-node chains + early stop (leaves later buckets untouched)
                let mut chains = vec![Vec::new(); cap];
                chains[0] = vec![0, 1];
                if cap > 6 {
                    chains[6] = vec![2];
                }
                if cap > 14 {
                    chains[14] = vec![3, 4];
                }
                if cap > 16 {
                    chains[16] = vec![5];
                }
                if cap > 31 {
                    chains[31] = vec![6, 7];
                }
                let rem = if cap > 14 { 3 } else { 2 };
                let s = run_case(cap, &chains, rem, false);
                let a = run_case(cap, &chains, rem, true);
                assert_eq!(s, a, "sparse cap={cap} rem={rem}");
                assert_eq!(a.2, 0);
                assert_eq!(a.3, 0x3000);
                if cap > 16 {
                    assert!(a.1.contains(&16), "bucket 16 past early-stop must stay untouched (cap={cap})");
                }

                // Dense chains clearing all populated nodes
                let mut dense = vec![Vec::new(); cap];
                let mut total = 0u32;
                let mut next_node = 0usize;
                for b in 0..cap {
                    if next_node < 15 && b % 2 == 0 {
                        dense[b] = vec![next_node];
                        next_node += 1;
                        total += 1;
                    }
                }
                let s_dense = run_case(cap, &dense, total, false);
                let a_dense = run_case(cap, &dense, total, true);
                assert_eq!(s_dense, a_dense, "dense cap={cap}");
                assert!(a_dense.1.is_empty());
            }
        }
    }
}
