//! AVX2 culling & scatter loops for `0x0009_6f50..0x000a_dbb1` (ported from Korok).

use std::arch::x86_64::*;

use super::{Loop, check_title_code, replace_loops};

const CULLING: usize = 0x0009_6f50;
const CULLING_END: usize = 0x000a_dbb1;
const CULLING_HASH: &str = "c261c088340a81ee9a1b547a828b7da3fb6f7c4d16984b075d6c964fd4332e06";

const SELECT_CALL: &[u8] = &[0x4c, 0x89, 0xe1, 0x4c, 0x89, 0xea, 0x44, 0x8b, 0x44, 0x24, 0x74];
const LOOPS: [Loop; 3] = [
    Loop {
        start: 0x0009_7daf,
        end: 0x0009_8126,
        before: SELECT_CALL,
        call: select::<true> as *const (),
        after: &[],
    },
    Loop {
        start: 0x0009_88a8,
        end: 0x0009_8ba7,
        before: SELECT_CALL,
        call: select::<false> as *const (),
        after: &[],
    },
    Loop {
        start: 0x000a_5a2d,
        end: 0x000a_5a8e,
        before: &[0x48, 0x8b, 0x4c, 0x24, 0x78, 0x48, 0x8b, 0x54, 0x24, 0x68, 0x49, 0x89, 0xc0],
        call: scatter as *const (),
        after: &[],
    },
];

pub(super) fn replace(base: usize, info: &larp_pe::ImageInfo) -> Result<(), String> {
    check_title_code(base, info, CULLING, CULLING_END - CULLING, CULLING_HASH)?;
    replace_loops(base, &LOOPS)
}

const FIELDS: usize = 10;

#[repr(C)]
struct Objects {
    _header: usize,
    handles: *mut u64,
    ids: *mut u32,
    distances: *mut u32,
    fields: [*mut u32; FIELDS],
    _unused: [usize; 3],
    extra: *mut u32,
    _reserved: [usize; 2],
    flags: *mut u32,
    hits: *mut u64,
    hidden: *mut u64,
    _padding: usize,
    indices: *mut i32,
}

const _: () = {
    assert!(std::mem::offset_of!(Objects, handles) == 0x08);
    assert!(std::mem::offset_of!(Objects, ids) == 0x10);
    assert!(std::mem::offset_of!(Objects, distances) == 0x18);
    assert!(std::mem::offset_of!(Objects, fields) == 0x20);
    assert!(std::mem::offset_of!(Objects, extra) == 0x88);
    assert!(std::mem::offset_of!(Objects, flags) == 0xa0);
    assert!(std::mem::offset_of!(Objects, hits) == 0xa8);
    assert!(std::mem::offset_of!(Objects, hidden) == 0xb0);
    assert!(std::mem::offset_of!(Objects, indices) == 0xc0);
};

const VIEW_BIT: usize = 0x718;
const VIEW_LAYER: usize = 0x720;
const VIEW_REQUIRED: usize = 0x722;
const VIEW_CATEGORY: usize = 0x726;

const fn packing<const N: usize>(width: usize) -> [[u8; 16]; N] {
    let mut table = [[0x80; 16]; N];
    let mut kept = 0;
    while kept < N {
        let (mut left, mut out) = (kept, 0);
        while left != 0 {
            let start = left.trailing_zeros() as usize * width;
            let mut byte = 0;
            while byte < width {
                table[kept][out] = (start + byte) as u8;
                out += 1;
                byte += 1;
            }
            left &= left - 1;
        }
        kept += 1;
    }
    table
}

static WORDS: [[u8; 16]; 16] = packing(4);
static PAIRS: [[u8; 16]; 4] = packing(8);

#[inline(always)]
unsafe fn pack_pairs(to: *mut u64, value: __m256i, kept: u32) {
    unsafe {
        let (low, high) = ((kept & 3) as usize, (kept >> 2 & 3) as usize);
        let order = _mm256_set_m128i(
            _mm_loadu_si128(PAIRS[high].as_ptr().cast()),
            _mm_loadu_si128(PAIRS[low].as_ptr().cast()),
        );
        let packed = _mm256_shuffle_epi8(value, order);
        _mm_storeu_si128(to.cast(), _mm256_castsi256_si128(packed));
        _mm_storeu_si128(to.add(low.count_ones() as usize).cast(), _mm256_extracti128_si256::<1>(packed));
    }
}

#[inline(always)]
unsafe fn numbers(first: usize) -> __m256i {
    unsafe { _mm256_add_epi32(_mm256_set1_epi32(first as i32), _mm256_setr_epi32(0, 1, 2, 3, 4, 5, 6, 7)) }
}

#[inline(always)]
unsafe fn pack<const HANDLES: bool, const EIGHT: bool>(
    into: *mut Objects,
    from: *const Objects,
    at: usize,
    out: usize,
    kept: u32,
) {
    unsafe {
        let low = (kept & 15) as usize;
        let next = out + low.count_ones() as usize;
        let order = _mm256_set_m128i(
            _mm_loadu_si128(WORDS[(kept >> 4 & 15) as usize].as_ptr().cast()),
            _mm_loadu_si128(WORDS[low].as_ptr().cast()),
        );
        let store = |to: *mut u32, value: __m256i| {
            let packed = _mm256_shuffle_epi8(value, order);
            _mm_storeu_si128(to.add(out).cast(), _mm256_castsi256_si128(packed));
            if EIGHT {
                _mm_storeu_si128(to.add(next).cast(), _mm256_extracti128_si256::<1>(packed));
            }
        };
        let copy = |to: *mut u32, from: *const u32| {
            let from = from.add(at);
            let value = if EIGHT {
                _mm256_loadu_si256(from.cast())
            } else {
                _mm256_zextsi128_si256(_mm_loadu_si128(from.cast()))
            };
            store(to, value);
        };
        for field in 0..FIELDS {
            copy((*into).fields[field], (*from).fields[field]);
        }
        copy((*into).extra, (*from).extra);
        if HANDLES {
            copy((*into).ids, (*from).ids);
            if !(*from).distances.is_null() {
                copy((*into).distances, (*from).distances);
            }
        }
        store((*into).indices.cast(), numbers(at));
        let four = |at: usize, out: usize, kept: u32| {
            let pairs = |to: *mut u64, from: *const u64| {
                pack_pairs(to.add(out), _mm256_loadu_si256(from.add(at).cast()), kept);
            };
            pairs((*into).hidden, (*from).hidden);
            if HANDLES {
                pairs((*into).handles, (*from).handles);
            }
        };
        four(at, out, kept);
        if EIGHT {
            four(at + 4, next, kept >> 4);
        }
    }
}

#[inline(always)]
unsafe fn copy_eight<const HANDLES: bool>(into: *mut Objects, from: *const Objects, at: usize, out: usize) {
    unsafe {
        let copy = |to: *mut u32, from: *const u32| {
            _mm256_storeu_si256(to.add(out).cast(), _mm256_loadu_si256(from.add(at).cast()));
        };
        let pairs = |to: *mut u64, from: *const u64| {
            for four in [0, 4] {
                let value = _mm256_loadu_si256(from.add(at + four).cast());
                _mm256_storeu_si256(to.add(out + four).cast(), value);
            }
        };
        for field in 0..FIELDS {
            copy((*into).fields[field], (*from).fields[field]);
        }
        copy((*into).extra, (*from).extra);
        _mm256_storeu_si256((*into).indices.add(out).cast(), numbers(at));
        pairs((*into).hidden, (*from).hidden);
        if HANDLES {
            copy((*into).ids, (*from).ids);
            if !(*from).distances.is_null() {
                copy((*into).distances, (*from).distances);
            }
            pairs((*into).handles, (*from).handles);
        }
    }
}

#[inline(always)]
unsafe fn clear(objects: *mut Objects, count: usize) {
    unsafe {
        for at in (0..count).step_by(4) {
            let at = at.min(count - 4);
            _mm_storeu_si128((*objects).flags.add(at).cast(), _mm_setzero_si128());
            _mm256_storeu_si256((*objects).hits.add(at).cast(), _mm256_setzero_si256());
        }
    }
}

#[target_feature(enable = "avx2,popcnt")]
unsafe extern "win64" fn select<const HANDLES: bool>(
    into: *mut Objects,
    from: *mut Objects,
    count: u32,
    view: *const u8,
) -> u32 {
    unsafe {
        let bit = 1i64.wrapping_shl(u32::from(*view.add(VIEW_BIT)));
        let view_bit = _mm256_set1_epi64x(bit);
        let category = _mm256_set1_epi32(i32::from(*view.add(VIEW_CATEGORY)) << 23);
        let layer = _mm256_set1_epi32(i32::from(view.add(VIEW_LAYER).cast::<u16>().read_unaligned()) << 12);
        let required = _mm256_set1_epi32(1i32.wrapping_shl(u32::from(*view.add(VIEW_REQUIRED))));
        let zero = _mm256_setzero_si256();
        let missing = |tags, bits| _mm256_cmpeq_epi32(_mm256_and_si256(tags, bits), zero);
        let shown = |hidden| {
            let clear = _mm256_cmpeq_epi64(_mm256_and_si256(hidden, view_bit), zero);
            _mm256_movemask_pd(_mm256_castsi256_pd(clear)) as u32
        };
        let count = count as usize;
        let slots = count.next_multiple_of(4);
        let (mut out, mut touched) = (0, 0);
        for at in (0..slots).step_by(8) {
            let eight = slots - at >= 8;
            let low = _mm256_loadu_si256((*from).hidden.add(at).cast());
            let high = if eight { _mm256_loadu_si256((*from).hidden.add(at + 4).cast()) } else { low };
            if _mm256_testc_si256(_mm256_and_si256(low, high), view_bit) != 0 {
                continue;
            }
            let load = |field: *const u32| {
                if eight {
                    _mm256_loadu_si256(field.add(at).cast())
                } else {
                    _mm256_zextsi128_si256(_mm_loadu_si128(field.add(at).cast()))
                }
            };
            let tags = load((*from).fields[1]);
            let disabled = _mm256_cmpgt_epi32(tags, _mm256_set1_epi32(-1));
            let rejected = _mm256_or_si256(
                _mm256_or_si256(disabled, missing(load((*from).fields[0]), category)),
                _mm256_or_si256(missing(tags, layer), missing(tags, required)),
            );
            let open = shown(low) | if eight { shown(high) << 4 } else { 0 };
            let hides = open & _mm256_movemask_ps(_mm256_castsi256_ps(rejected)) as u32;
            let hide = |at: usize, rejected, hidden| {
                let bits = _mm256_and_si256(_mm256_cvtepi32_epi64(rejected), view_bit);
                _mm256_storeu_si256((*from).hidden.add(at).cast(), _mm256_or_si256(hidden, bits));
            };
            if hides & 15 != 0 {
                hide(at, _mm256_castsi256_si128(rejected), low);
            }
            if hides >> 4 != 0 {
                hide(at + 4, _mm256_extracti128_si256::<1>(rejected), high);
            }
            let left = open & !hides;
            let four = |left: u32| if left != 0 && bit < 0 { 15 } else { left };
            let (first, last) = (four(left & 15), four(left >> 4));
            let kept = (first | last << 4) & ((1 << (count - at).min(8)) - 1);
            if kept == 255 {
                copy_eight::<HANDLES>(into, from, at, out);
                touched = out + 8;
            } else if first != 0 && last != 0 {
                pack::<HANDLES, true>(into, from, at, out, kept);
                touched = out + (kept & 15).count_ones() as usize + 4;
            } else if first != 0 {
                pack::<HANDLES, false>(into, from, at, out, kept);
                touched = out + 4;
            } else if last != 0 {
                pack::<HANDLES, false>(into, from, at + 4, out, kept >> 4);
                touched = out + 4;
            }
            out += kept.count_ones() as usize;
        }
        clear(into, touched);
        out as u32
    }
}

#[target_feature(enable = "avx2")]
unsafe extern "win64" fn scatter(into: *mut Objects, from: *const Objects, count: usize) {
    unsafe {
        let mut at = 0;
        while at < count {
            let first = (*from).indices.add(at).read();
            if count - at >= 8 {
                let actual = _mm256_loadu_si256((*from).indices.add(at).cast());
                let apart = _mm256_xor_si256(actual, numbers(first as usize));
                if _mm256_testz_si256(apart, apart) != 0 {
                    let to = first as isize;
                    let merge = |to: *mut __m256i, from: *const __m256i| {
                        _mm256_storeu_si256(to, _mm256_or_si256(_mm256_loadu_si256(to), _mm256_loadu_si256(from)));
                    };
                    merge((*into).flags.offset(to).cast(), (*from).flags.add(at).cast());
                    for four in [0, 4] {
                        let (to, at) = (to + four as isize, at + four);
                        merge((*into).hidden.offset(to).cast(), (*from).hidden.add(at).cast());
                        merge((*into).hits.offset(to).cast(), (*from).hits.add(at).cast());
                    }
                    at += 8;
                    continue;
                }
            }
            let end = (at + 8).min(count);
            while at < end {
                if at + 16 < count {
                    let ahead = (*from).indices.add(at + 16).read() as isize;
                    _mm_prefetch::<_MM_HINT_T0>((*into).hidden.wrapping_offset(ahead).cast());
                    _mm_prefetch::<_MM_HINT_T0>((*into).hits.wrapping_offset(ahead).cast());
                    _mm_prefetch::<_MM_HINT_T0>((*into).flags.wrapping_offset(ahead).cast());
                }
                let to = (*from).indices.add(at).read() as isize;
                *(*into).hidden.offset(to) |= *(*from).hidden.add(at);
                *(*into).flags.offset(to) |= *(*from).flags.add(at);
                *(*into).hits.offset(to) |= *(*from).hits.add(at);
                at += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visibility_avx2_select_and_scatter_match_scalar() {
        if !is_x86_feature_detected!("avx2") || !is_x86_feature_detected!("popcnt") {
            return;
        }
        const N: usize = 32;
        let mut from_handles = vec![0xAA00_0000_0000_0000u64; N];
        let mut from_ids = (0..N as u32).collect::<Vec<_>>();
        let mut from_dist = (0..N as u32).map(|i| i * 10).collect::<Vec<_>>();
        let mut from_fields = vec![vec![0xFFFF_FFFFu32; N]; FIELDS];
        let mut from_extra = vec![7u32; N];
        let mut from_flags = vec![0u32; N];
        let mut from_hits = vec![0u64; N];
        let mut from_hidden = vec![0u64; N];
        let mut from_indices = vec![0i32; N];
        for i in 0..N {
            from_fields[1][i] = if i % 3 == 0 { 0 } else { 0x8000_0000 | (1 << 12) | (1 << 2) };
            from_hidden[i] = if i % 5 == 0 { 1 } else { 0 };
        }

        let mut to_handles = vec![0u64; N];
        let mut to_ids = vec![0u32; N];
        let mut to_dist = vec![0u32; N];
        let mut to_fields = vec![vec![0u32; N]; FIELDS];
        let mut to_extra = vec![0u32; N];
        let mut to_flags = vec![0u32; N];
        let mut to_hits = vec![0u64; N];
        let mut to_hidden = vec![0u64; N];
        let mut to_indices = vec![0i32; N];

        let mut from = Objects {
            _header: 0,
            handles: from_handles.as_mut_ptr(),
            ids: from_ids.as_mut_ptr(),
            distances: from_dist.as_mut_ptr(),
            fields: std::array::from_fn(|k| from_fields[k].as_mut_ptr()),
            _unused: [0; 3],
            extra: from_extra.as_mut_ptr(),
            _reserved: [0; 2],
            flags: from_flags.as_mut_ptr(),
            hits: from_hits.as_mut_ptr(),
            hidden: from_hidden.as_mut_ptr(),
            _padding: 0,
            indices: from_indices.as_mut_ptr(),
        };
        let mut into = Objects {
            _header: 0,
            handles: to_handles.as_mut_ptr(),
            ids: to_ids.as_mut_ptr(),
            distances: to_dist.as_mut_ptr(),
            fields: std::array::from_fn(|k| to_fields[k].as_mut_ptr()),
            _unused: [0; 3],
            extra: to_extra.as_mut_ptr(),
            _reserved: [0; 2],
            flags: to_flags.as_mut_ptr(),
            hits: to_hits.as_mut_ptr(),
            hidden: to_hidden.as_mut_ptr(),
            _padding: 0,
            indices: to_indices.as_mut_ptr(),
        };

        let mut view = [0u8; 0x730];
        view[VIEW_BIT] = 0;
        view[VIEW_CATEGORY] = 1;
        view[VIEW_LAYER..VIEW_LAYER + 2].copy_from_slice(&1u16.to_le_bytes());
        view[VIEW_REQUIRED] = 2;

        let kept = unsafe { select::<true>(&mut into, &mut from, 23, view.as_ptr()) };
        let expected: Vec<usize> = (0..23).filter(|&i| i % 5 != 0 && i % 3 != 0).collect();
        assert_eq!(kept as usize, expected.len());
        assert_eq!(
            &to_ids[..kept as usize],
            &expected.iter().map(|&i| i as u32).collect::<Vec<_>>()[..]
        );

        // Mark all kept slots in `into` and scatter back into `from`.
        for i in 0..kept as usize {
            to_flags[i] = 0x10;
            to_hits[i] = 0x20;
            to_hidden[i] = 0x40;
        }
        unsafe { scatter(&mut from, &into, kept as usize) };
        for &idx in &expected {
            assert_eq!(from_flags[idx], 0x10);
            assert_eq!(from_hits[idx], 0x20);
            assert_eq!(from_hidden[idx] & 0x40, 0x40);
        }
    }
}
