//! Non-duplicate native job graph + visibility + update-loop prefetch hooks
//! (`LARP_NATIVE_JOBS_EXT`, default ON).

use std::arch::x86_64::*;

use super::{check_title_code, patch_all};

mod visibility;

struct Job {
    name: &'static str,
    rva: usize,
    len: usize,
    hash: &'static str,
    entry: &'static [u8],
}

const RELEASE_DEPENDENCIES: Job = Job {
    name: "release_dependencies",
    rva: 0x04e5_3ad0,
    len: 0x14a,
    hash: "728d93f692d1305d57b3944b1c646f23a5c5ab7aa7c347096745b5a051dbd7f8",
    entry: &[0x48, 0x0f, 0xbf, 0xc2, 0x48, 0xc7, 0xc2, 0xe0, 0xfd, 0xff, 0xff],
};

struct Loop {
    start: usize,
    end: usize,
    before: &'static [u8],
    call: *const (),
    after: &'static [u8],
}

const ADD_LOOP: Loop = Loop {
    start: 0x04e5_4025,
    end: 0x04e5_4135,
    before: &[0x50, 0x51, 0x52, 0x41, 0x50, 0x41, 0x51, 0x48, 0x83, 0xec, 0x28, 0x89, 0xc2],
    call: add_dependencies as *const (),
    after: &[0x48, 0x83, 0xc4, 0x28, 0x41, 0x59, 0x41, 0x58, 0x5a, 0x59, 0x58],
};
const ADD_HASH: &str = "3a4b78fb2563100f6be6e4e2d8270e01d4f676c85fb86f05776803399c2a5c70";

const MERGE_LOOP: Loop = Loop {
    start: 0x04e5_421e,
    end: 0x04e5_45c8,
    before: &[],
    call: merge_pending as *const (),
    after: &[0x4c, 0x89, 0xf1, 0x4c, 0x89, 0xe2, 0x49, 0x89, 0xd8, 0x45, 0x89, 0xe9, 0x48, 0x89, 0xf8],
};
const MERGE_HASH: &str = "d1adfa199fa78e72c655613be52b0135679f6a102fbbd861927ec96e4b34f38c";

const UPDATE_LOOP_RVA: usize = 0x04ee_a9a0;
const UPDATE_LOOP_LEN: usize = 205;
const UPDATE_LOOP_HASH: &str = "45f47cb8dab55d69db4cbedb32a0707c35425df3fa9306bf026103bbe8940e01";
const UPDATE_LOOP_PARTS: [(usize, &[u8], &[u8]); 2] = [
    (
        0x63,
        &[
            0x89, 0xc0, 0x48, 0xc1, 0xe0, 0x05, 0xf6, 0x44, 0x03, 0x0c, 0x01, 0x74, 0x59,
            0x48, 0x8b, 0x14, 0x03, 0x48, 0x8b, 0x4a, 0x28, 0x48, 0x01, 0xd8,
        ],
        &[
            0x48, 0xc1, 0xe0, 0x05, 0x48, 0x01, 0xd8, 0x0f, 0x18, 0x48, 0x40, 0xf6, 0x40,
            0x0c, 0x01, 0x74, 0x55, 0x48, 0x8b, 0x10, 0x48, 0x8b, 0x4a, 0x28,
        ],
    ),
    (0xc9, &[0x31, 0xd2, 0xeb, 0xa7], &[0x31, 0xd2, 0xeb, 0xaa]),
];

impl Loop {
    fn code(&self) -> Vec<u8> {
        let mut code = self.before.to_vec();
        code.extend([0x48, 0xb8]);
        code.extend((self.call as u64).to_le_bytes());
        code.extend([0xff, 0xd0]);
        code.extend(self.after);
        let next = self.start + code.len() + 5;
        code.push(0xe9);
        code.extend(((self.end - next) as u32).to_le_bytes());
        code
    }
}

fn replace_loops(base: usize, loops: &[Loop]) -> Result<(), String> {
    let edits: Vec<(usize, Vec<u8>, Vec<u8>)> = loops
        .iter()
        .map(|l| {
            let (at, code) = (base + l.start, l.code());
            let title = unsafe { std::slice::from_raw_parts(at as *const u8, code.len()) }.to_vec();
            (at, title, code)
        })
        .collect();
    let refs: Vec<(usize, &[u8], &[u8])> =
        edits.iter().map(|(at, title, code)| (*at, title.as_slice(), code.as_slice())).collect();
    unsafe { patch_all(&refs) }
}

const STRIDE: usize = 0x220;

#[target_feature(enable = "avx2")]
unsafe extern "win64" fn release_dependencies(graph: *mut u8, job: i16) {
    unsafe {
        update_dependencies::<false>(graph, job as u32);
        graph.add(0x1850).write(1);
    }
}

#[target_feature(enable = "avx2")]
unsafe extern "win64" fn add_dependencies(graph: *mut u8, job: u32) {
    unsafe { update_dependencies::<true>(graph, job) };
}

#[target_feature(enable = "avx2")]
unsafe extern "win64" fn merge_pending(out: *mut u8, pending: *const u8) {
    unsafe {
        for offset in (0..STRIDE).step_by(32) {
            let active = _mm256_loadu_si256(pending.add(offset).cast());
            let blocked = _mm256_loadu_si256(out.add(STRIDE + offset).cast());
            _mm256_storeu_si256(out.add(offset).cast(), _mm256_or_si256(active, blocked));
        }
    }
}

#[inline(always)]
unsafe fn update_dependencies<const ADD: bool>(graph: *mut u8, job: u32) {
    unsafe {
        let rows = graph.add(0x1aa0).cast::<*const u8>().read();
        let row = rows.add(job as usize * STRIDE);
        let counts = graph.add(0x310);
        let update = |offset: usize, half: bool| {
            let load = |p: *const u8| {
                if half {
                    _mm256_zextsi128_si256(_mm_loadu_si128(p.cast()))
                } else {
                    _mm256_loadu_si256(p.cast())
                }
            };
            let store = |p: *mut u8, value| {
                if half {
                    _mm_storeu_si128(p.cast(), _mm256_castsi256_si128(value));
                } else {
                    _mm256_storeu_si256(p.cast(), value);
                }
            };
            let mut carry = load(row.add(offset));
            let mut pending = _mm256_setzero_si256();
            let unchanged = _mm256_testz_si256(carry, carry) != 0;
            for bit in 0..7 {
                let plane = counts.add(bit * STRIDE + offset);
                let old = load(plane);
                if unchanged {
                    pending = _mm256_or_si256(pending, old);
                    continue;
                }
                let next = _mm256_xor_si256(old, carry);
                carry = if ADD { _mm256_and_si256(old, carry) } else { _mm256_andnot_si256(old, carry) };
                pending = _mm256_or_si256(pending, next);
                store(plane, next);
            }
            store(counts.add(7 * STRIDE + offset), pending);
        };
        let head = counts.addr() & 16;
        if head != 0 {
            update(0, true);
        }
        for offset in (head..STRIDE - head).step_by(32) {
            update(offset, false);
        }
        if head != 0 {
            update(STRIDE - 16, true);
        }
    }
}

pub(super) fn install(base: usize, info: &larp_pe::ImageInfo) {
    let mut placed = Vec::with_capacity(4);
    if is_x86_feature_detected!("avx2") {
        if check_title_code(base, info, RELEASE_DEPENDENCIES.rva, RELEASE_DEPENDENCIES.len, RELEASE_DEPENDENCIES.hash)
            .and_then(|()| unsafe { larp_loader::replace(base + RELEASE_DEPENDENCIES.rva, RELEASE_DEPENDENCIES.entry, release_dependencies as *const () as usize) }.map_err(|e| e.to_string()))
            .inspect_err(|e| tracing::warn!("title_opt: release_dependencies skipped: {e}"))
            .is_ok()
        {
            placed.push(RELEASE_DEPENDENCIES.name);
        }
        let loops_res = (|| -> Result<(), String> {
            for (l, hash) in [(&ADD_LOOP, ADD_HASH), (&MERGE_LOOP, MERGE_HASH)] {
                check_title_code(base, info, l.start, l.end - l.start, hash)?;
            }
            replace_loops(base, &[ADD_LOOP, MERGE_LOOP])
        })();
        if loops_res
            .inspect_err(|e| tracing::warn!("title_opt: dependency_loops skipped: {e}"))
            .is_ok()
        {
            placed.push("dependency_loops");
        }
        if is_x86_feature_detected!("popcnt")
            && visibility::replace(base, info)
                .inspect_err(|e| tracing::warn!("title_opt: visibility skipped: {e}"))
                .is_ok()
        {
            placed.push("visibility");
        }
    }
    let update_res = check_title_code(base, info, UPDATE_LOOP_RVA, UPDATE_LOOP_LEN, UPDATE_LOOP_HASH).and_then(|()| {
        let parts = UPDATE_LOOP_PARTS.map(|(at, old, new)| (base + UPDATE_LOOP_RVA + at, old, new));
        unsafe { patch_all(&parts) }
    });
    if update_res
        .inspect_err(|e| tracing::warn!("title_opt: update_loop prefetch skipped: {e}"))
        .is_ok()
    {
        placed.push("update_loop");
    }
    tracing::info!(?placed, "title_opt: native_jobs_ext active (LARP_NATIVE_JOBS_EXT=1)");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_jobs_add_release_merge_match_scalar() {
        if !is_x86_feature_detected!("avx2") {
            return;
        }
        let mut graph = vec![0u8; 0x2000];
        let mut rows = vec![0u8; STRIDE * 4];
        // Set job 1 row bytes: bit 0 & 2 & 3 enabled on byte 5.
        rows[STRIDE + 5] = 0b1101;
        rows[STRIDE + 19] = 0xFF;
        unsafe {
            graph.as_mut_ptr().add(0x1aa0).cast::<*const u8>().write(rows.as_ptr());
            add_dependencies(graph.as_mut_ptr(), 1);
            // Bit 0 of counts should now equal 1 at byte 5 and byte 19, and pending plane (7) should match.
            assert_eq!(graph[0x310 + 5], 0b1101);
            assert_eq!(graph[0x310 + 7 * STRIDE + 5], 0b1101);
            assert_eq!(graph[0x310 + 19], 0xFF);
            assert_eq!(graph[0x310 + 7 * STRIDE + 19], 0xFF);

            add_dependencies(graph.as_mut_ptr(), 1);
            // Count is now 2 -> plane 0 = 0, plane 1 = 0b1101, pending plane 7 still = 0b1101.
            assert_eq!(graph[0x310 + 5], 0);
            assert_eq!(graph[0x310 + STRIDE + 5], 0b1101);
            assert_eq!(graph[0x310 + 7 * STRIDE + 5], 0b1101);

            release_dependencies(graph.as_mut_ptr(), 1);
            assert_eq!(graph[0x1850], 1);
            assert_eq!(graph[0x310 + 5], 0b1101);
            assert_eq!(graph[0x310 + STRIDE + 5], 0);
            assert_eq!(graph[0x310 + 7 * STRIDE + 5], 0b1101);

            release_dependencies(graph.as_mut_ptr(), 1);
            assert_eq!(graph[0x310 + 5], 0);
            assert_eq!(graph[0x310 + 7 * STRIDE + 5], 0);
        }

        let mut out = vec![0u8; STRIDE * 2];
        let mut pending = vec![0u8; STRIDE];
        pending[7] = 0b0101;
        out[STRIDE + 7] = 0b1010;
        unsafe { merge_pending(out.as_mut_ptr(), pending.as_ptr()) };
        assert_eq!(out[7], 0b1111);
    }
}
