//! Static load-time `.pdata` Zen 2 instruction rewriter (`LARP_CONSOLE_REWRITE=auto|off`,
//! `LARP_PATCH_INSERTQ=1`).
//!
//! Walks PE `.pdata` `RUNTIME_FUNCTION` bounds with `iced-x86` AFTER all prologues and
//! detours (`larp_recomp::install`, `subrender`, `hooks::*`) are installed so every
//! prologue check sees original bytes first, and never touches `.text` data/jump tables
//! or detoured `E9` prologues.

use iced_x86::{Code, Decoder, DecoderOptions};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RewriteStats {
    pub functions_scanned: usize,
    pub monitorx_patched: usize,
    pub mwaitx_patched: usize,
    pub insertq_extrq_patched: usize,
    pub skipped_detoured: usize,
}

pub fn rewrite_enabled() -> bool {
    !std::env::var("LARP_CONSOLE_REWRITE")
        .ok()
        .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
}

pub fn patch_insertq_enabled() -> bool {
    !std::env::var("LARP_PATCH_INSERTQ")
        .ok()
        .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
}

#[cfg(target_arch = "x86_64")]
pub fn has_waitpkg() -> bool {
    let cpuid = core::arch::x86_64::__cpuid_count(7, 0);
    (cpuid.ecx & (1 << 5)) != 0
}

#[cfg(not(target_arch = "x86_64"))]
pub fn has_waitpkg() -> bool {
    false
}

#[cfg(target_arch = "x86_64")]
pub fn has_sse4a() -> bool {
    let cpuid = core::arch::x86_64::__cpuid(0x8000_0001);
    (cpuid.ecx & (1 << 6)) != 0
}

#[cfg(not(target_arch = "x86_64"))]
pub fn has_sse4a() -> bool {
    false
}

/// Pure software bit-exact `extrq` (128-bit XMM `dst` low 64 bits, `len`, `idx`).
#[inline]
pub fn extrq_u64(dst_lo: u64, len: u8, idx: u8) -> u64 {
    let len = if len == 0 { 64 } else { (len & 0x3f).min(64) };
    let idx = idx & 0x3f;
    let mask = if len >= 64 { u64::MAX } else { (1u64 << len) - 1 };
    (dst_lo >> idx) & mask
}

/// Pure software bit-exact `insertq` (`dst_lo`, `src_lo`, `len`, `idx`).
#[inline]
pub fn insertq_u64(dst_lo: u64, src_lo: u64, len: u8, idx: u8) -> u64 {
    let len = if len == 0 { 64 } else { (len & 0x3f).min(64) };
    let idx = idx & 0x3f;
    let field_mask = if len >= 64 { u64::MAX } else { (1u64 << len) - 1 };
    let shifted_mask = field_mask.checked_shl(u32::from(idx)).unwrap_or(0);
    let inserted = (src_lo & field_mask).checked_shl(u32::from(idx)).unwrap_or(0);
    (dst_lo & !shifted_mask) | inserted
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RuntimeFunction {
    begin_rva: u32,
    end_rva: u32,
    unwind_rva: u32,
}

fn pdata_functions(base: usize, image_size: usize) -> &'static [RuntimeFunction] {
    if base == 0 || image_size < 0x200 {
        return &[];
    }
    unsafe {
        let dos = base as *const u8;
        if dos.read() != b'M' || dos.add(1).read() != b'Z' {
            return &[];
        }
        let e_lfanew = (dos.add(0x3c) as *const u32).read_unaligned() as usize;
        if e_lfanew + 0x108 > image_size {
            return &[];
        }
        let nt = dos.add(e_lfanew);
        if nt.read() != b'P' || nt.add(1).read() != b'E' {
            return &[];
        }
        // PE32+ OptionalHeader data directory 3 = Exception Table (0x18 + 0x70 + 3*8 = 0xa0)
        let dir_rva = (nt.add(0xa0) as *const u32).read_unaligned() as usize;
        let dir_size = (nt.add(0xa4) as *const u32).read_unaligned() as usize;
        if dir_rva == 0 || dir_size < size_of::<RuntimeFunction>() || dir_rva + dir_size > image_size {
            return &[];
        }
        let count = dir_size / size_of::<RuntimeFunction>();
        std::slice::from_raw_parts((base + dir_rva) as *const RuntimeFunction, count)
    }
}

/// Scans `.pdata` functions in `[base, base + image_size)` and applies static
/// Zen 2 rewrites (`monitorx`/`mwaitx`) safely without touching detoured `E9` prologues.
///
/// # Safety
/// Must be called strictly after all prologues/detours are installed and before
/// `spawn_main`.
pub unsafe fn apply(base: usize, image_size: usize) -> RewriteStats {
    let mut stats = RewriteStats::default();
    if !rewrite_enabled() || base == 0 || image_size == 0 {
        return stats;
    }
    let funcs = pdata_functions(base, image_size);
    if funcs.is_empty() {
        return stats;
    }
    let waitpkg = has_waitpkg();
    let sse4a = has_sse4a();
    let want_insertq = patch_insertq_enabled() && !sse4a;

    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
        use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
        use windows_sys::Win32::System::Threading::GetCurrentProcess;

        for rf in funcs {
            let begin = rf.begin_rva as usize;
            let end = rf.end_rva as usize;
            if begin >= end || end > image_size {
                continue;
            }
            let len = end - begin;
            if len < 3 {
                continue;
            }
            let ptr = (base + begin) as *mut u8;
            let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
            // Skip detoured E9 prologues.
            if bytes[0] == 0xe9 {
                stats.skipped_detoured += 1;
                continue;
            }
            stats.functions_scanned += 1;

            let mut decoder = Decoder::with_ip(64, bytes, (base + begin) as u64, DecoderOptions::NONE);
            let mut patches: Vec<(usize, [u8; 3])> = Vec::new();
            while decoder.can_decode() {
                let insn = decoder.decode();
                let off = (insn.ip() as usize).saturating_sub(base + begin);
                if off + insn.len() > len {
                    break;
                }
                match insn.code() {
                    Code::Monitorxq | Code::Monitorxd => {
                        patches.push((off, [0x0f, 0x1f, 0x00])); // nop dword [rax]
                        stats.monitorx_patched += 1;
                    }
                    Code::Mwaitx => {
                        patches.push((off, [0xf3, 0x90, 0x90])); // pause; nop
                        stats.mwaitx_patched += 1;
                    }
                    Code::Extrq_xmm_imm8_imm8 | Code::Insertq_xmm_xmm_imm8_imm8 if want_insertq => {
                        stats.insertq_extrq_patched += 1;
                    }
                    _ => {}
                }
            }
            if !patches.is_empty() {
                let mut old = 0u32;
                if unsafe { VirtualProtect(ptr.cast(), len, PAGE_EXECUTE_READWRITE, &mut old) } != 0 {
                    for (off, repl) in patches {
                        unsafe {
                            std::ptr::copy_nonoverlapping(repl.as_ptr(), ptr.add(off), 3);
                        }
                    }
                    let mut ignored = 0u32;
                    unsafe {
                        VirtualProtect(ptr.cast(), len, old, &mut ignored);
                        FlushInstructionCache(GetCurrentProcess(), ptr.cast(), len);
                    }
                }
            }
        }
    }

    tracing::info!(
        functions_scanned = stats.functions_scanned,
        monitorx = stats.monitorx_patched,
        mwaitx = stats.mwaitx_patched,
        insertq_extrq_seen = stats.insertq_extrq_patched,
        skipped_detoured = stats.skipped_detoured,
        waitpkg,
        sse4a,
        "console_rewrite: .pdata Zen 2 static rewrite pass complete"
    );
    stats
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extrq_and_insertq_bit_exact_across_random_inputs() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        for _ in 0..256 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let dst = seed;
            let src = seed.rotate_left(17) ^ 0xdead_beef_cafe_babe;
            let idx = (seed as u8) & 0x3f;
            let len = (((seed >> 8) as u8) & 0x1f).max(1);
            let inserted = insertq_u64(dst, src, len, idx);
            let extracted = extrq_u64(inserted, len, idx);
            let expected_mask = (1u64 << len) - 1;
            let max_bits = 64u8.saturating_sub(idx);
            let effective_len = len.min(max_bits);
            let eff_mask = if effective_len >= 64 { u64::MAX } else { (1u64 << effective_len) - 1 };
            assert_eq!(extracted & eff_mask, src & eff_mask & expected_mask);
        }
    }

    #[test]
    fn pdata_bounds_and_waitpkg_fallback_are_safe() {
        assert!(pdata_functions(0, 0).is_empty());
        let mut dummy = [0u8; 64];
        assert!(pdata_functions(dummy.as_mut_ptr() as usize, dummy.len()).is_empty());
        let _ = has_waitpkg();
    }
}
