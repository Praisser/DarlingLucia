//! Static load-time `.pdata` Zen 2 instruction rewriter (`LARP_CONSOLE_REWRITE=auto|off`,
//! `LARP_PATCH_INSERTQ=1`).
//!
//! Walks PE `.pdata` `RUNTIME_FUNCTION` bounds with `iced-x86` AFTER all prologues and
//! detours (`larp_recomp::install`, `subrender`, `hooks::*`) are installed so every
//! prologue check sees original bytes first, and never touches `.text` data/jump tables
//! or detoured `E9` prologues.

use iced_x86::{Code, Decoder, DecoderOptions, FlowControl, Instruction, InstructionInfoFactory, Mnemonic, Register};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RewriteStats {
    pub functions_scanned: usize,
    pub monitorx_patched: usize,
    pub mwaitx_patched: usize,
    pub insertq_extrq_patched: usize,
    pub clwb_nopped: usize,
    pub clzero_patched: usize,
    pub clzero_skipped: usize,
    pub skipped_detoured: usize,
}

pub fn nop_clwb_enabled() -> bool {
    !std::env::var("LARP_NOP_CLWB")
        .ok()
        .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
}

fn nop_bytes(len: usize) -> Vec<u8> {
    match len {
        1 => vec![0x90],
        2 => vec![0x66, 0x90],
        3 => vec![0x0f, 0x1f, 0x00],
        4 => vec![0x0f, 0x1f, 0x40, 0x00],
        5 => vec![0x0f, 0x1f, 0x44, 0x00, 0x00],
        6 => vec![0x66, 0x0f, 0x1f, 0x44, 0x00, 0x00],
        7 => vec![0x0f, 0x1f, 0x80, 0x00, 0x00, 0x00, 0x00],
        8 => vec![0x0f, 0x1f, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00],
        _ => vec![0x90; len],
    }
}

/// Decodes `bytes` at `ip` and replaces every `clwb` instruction (`66 0F AE /6`) with
/// an equal-length multi-byte NOP while leaving any trailing `sfence` intact.
pub fn nop_clwb_in_slice(bytes: &mut [u8], ip: u64) -> usize {
    let mut decoder = Decoder::with_ip(64, bytes, ip, DecoderOptions::NONE);
    let mut patches: Vec<(usize, Vec<u8>)> = Vec::new();
    while decoder.can_decode() {
        let insn = decoder.decode();
        let off = (insn.ip() as usize).saturating_sub(ip as usize);
        if off + insn.len() > bytes.len() || insn.code() == Code::INVALID {
            return 0;
        }
        if insn.mnemonic() == iced_x86::Mnemonic::Clwb {
            patches.push((off, nop_bytes(insn.len())));
        }
    }
    let count = patches.len();
    for (off, repl) in patches {
        bytes[off..off + repl.len()].copy_from_slice(&repl);
    }
    count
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

pub fn patch_clzero_enabled() -> bool {
    !std::env::var("LARP_PATCH_CLZERO")
        .ok()
        .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
}

#[cfg(target_arch = "x86_64")]
pub fn has_clzero() -> bool {
    let cpuid = core::arch::x86_64::__cpuid(0x8000_0008);
    (cpuid.ebx & 1) != 0
}

#[cfg(not(target_arch = "x86_64"))]
pub fn has_clzero() -> bool {
    false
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

#[cfg(windows)]
extern "win64" fn sse4a_trampoline_helper(dst_lo: u64, src_lo: u64, packed: u32) -> u64 {
    let len = (packed & 0xff) as u8;
    let idx = ((packed >> 8) & 0xff) as u8;
    if (packed & 0x1_0000) != 0 {
        insertq_u64(dst_lo, src_lo, len, idx)
    } else {
        extrq_u64(dst_lo, len, idx)
    }
}

#[cfg(windows)]
struct NearTrampolinePool {
    base: *mut u8,
    cap: usize,
    used: usize,
    clzero_add64: Option<usize>,
}

#[cfg(windows)]
impl NearTrampolinePool {
    unsafe fn alloc_near(anchor: usize, size: usize) -> Option<Self> {
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc,
        };
        let mut off = 0x10_000usize;
        while off < 0x7000_0000 {
            for cand in [anchor.wrapping_sub(off), anchor.wrapping_add(off)] {
                if cand < 0x10000 {
                    continue;
                }
                let p = unsafe {
                    VirtualAlloc(
                        cand as *const _,
                        size,
                        MEM_RESERVE | MEM_COMMIT,
                        PAGE_EXECUTE_READWRITE,
                    )
                };
                if !p.is_null() {
                    let diff = (p as isize).wrapping_sub(anchor as isize);
                    if (-0x7fff_0000..=0x7fff_0000).contains(&diff) {
                        return Some(Self { base: p.cast(), cap: size, used: 0, clzero_add64: None });
                    }
                    unsafe {
                        windows_sys::Win32::System::Memory::VirtualFree(
                            p,
                            0,
                            windows_sys::Win32::System::Memory::MEM_RELEASE,
                        );
                    }
                }
            }
            off += 0x10_0000;
        }
        None
    }

    fn emit_sse4a_thunk(
        &mut self,
        dst_xmm: u8,
        src_xmm: Option<u8>,
        len: u8,
        idx: u8,
    ) -> Option<usize> {
        if self.used + 192 > self.cap {
            return None;
        }
        let start = unsafe { self.base.add(self.used) };
        let mut c = Vec::with_capacity(160);
        // pushfq; push rax, rcx, rdx, r8, r9, r10, r11 (8 pushes -> rsp % 16 == 8)
        c.extend_from_slice(&[0x9c, 0x50, 0x51, 0x52, 0x41, 0x50, 0x41, 0x51, 0x41, 0x52, 0x41, 0x53]);
        // sub rsp, 136 (8 align + 96 xmm0..5 + 32 shadow -> rsp % 16 == 0)
        c.extend_from_slice(&[0x48, 0x81, 0xec, 0x88, 0x00, 0x00, 0x00]);
        // Save xmm0..xmm5 at [rsp + 32 + 16*i]
        for i in 0..6u8 {
            // movdqu [rsp + disp8], xmm_i: F3 0F 7F 44 24 disp8 (for i=0..5, disp = 32 + 16*i <= 112 < 128)
            c.extend_from_slice(&[0xf3, 0x0f, 0x7f, 0x44 | (i << 3), 0x24, 32 + i * 16]);
        }
        // pextrq rcx, xmm<dst>, 0: 66 [48|4C] 0F 3A 16 modrm 00 (reg=dst, rm=rcx=1)
        let rex_dst = 0x48 | ((dst_xmm >> 3) << 2);
        let modrm_dst_rcx = 0xc1 | ((dst_xmm & 7) << 3);
        c.extend_from_slice(&[0x66, rex_dst, 0x0f, 0x3a, 0x16, modrm_dst_rcx, 0x00]);
        if let Some(src) = src_xmm {
            // pextrq rdx, xmm<src>, 0 (rm=rdx=2)
            let rex_src = 0x48 | ((src >> 3) << 2);
            let modrm_src_rdx = 0xc2 | ((src & 7) << 3);
            c.extend_from_slice(&[0x66, rex_src, 0x0f, 0x3a, 0x16, modrm_src_rdx, 0x00]);
        } else {
            // xor edx, edx
            c.extend_from_slice(&[0x31, 0xd2]);
        }
        // mov r8d, packed
        let packed = u32::from(len) | (u32::from(idx) << 8) | if src_xmm.is_some() { 0x1_0000 } else { 0 };
        c.extend_from_slice(&[0x41, 0xb8]);
        c.extend_from_slice(&packed.to_le_bytes());
        // mov rax, sse4a_trampoline_helper; call rax
        let helper = sse4a_trampoline_helper as *const () as usize as u64;
        c.extend_from_slice(&[0x48, 0xb8]);
        c.extend_from_slice(&helper.to_le_bytes());
        c.extend_from_slice(&[0xff, 0xd0]);
        // Restore xmm0..xmm5
        for i in 0..6u8 {
            c.extend_from_slice(&[0xf3, 0x0f, 0x6f, 0x44 | (i << 3), 0x24, 32 + i * 16]);
        }
        // pinsrq xmm<dst>, rax, 0: 66 [48|4C] 0F 3A 22 modrm 00 (reg=dst, rm=rax=0)
        let modrm_dst_rax = 0xc0 | ((dst_xmm & 7) << 3);
        c.extend_from_slice(&[0x66, rex_dst, 0x0f, 0x3a, 0x22, modrm_dst_rax, 0x00]);
        // add rsp, 136
        c.extend_from_slice(&[0x48, 0x81, 0xc4, 0x88, 0x00, 0x00, 0x00]);
        // pop r11, r10, r9, r8, rdx, rcx, rax; popfq; ret
        c.extend_from_slice(&[0x41, 0x5b, 0x41, 0x5a, 0x41, 0x59, 0x41, 0x58, 0x5a, 0x59, 0x58, 0x9d, 0xc3]);

        unsafe {
            std::ptr::copy_nonoverlapping(c.as_ptr(), start, c.len());
        }
        self.used += (c.len() + 15) & !15;
        Some(start as usize)
    }

    /// Shared GPR-only thunk for `clzero; add rax, 0x40` (`0F 01 FC 48 83 C0 40`).
    /// Preserves all GPRs except `rax` (+0x40) and all XMM/YMM registers, and sets
    /// exact architectural RFLAGS via `add rax, 0x40` right before `ret`.
    fn emit_clzero_add64_thunk(&mut self) -> Option<usize> {
        if let Some(addr) = self.clzero_add64 {
            return Some(addr);
        }
        const CODE: [u8; 49] = [
            0x51, // push rcx
            0x52, // push rdx
            0x48, 0x89, 0xc1, // mov rcx, rax
            0x48, 0x83, 0xe1, 0xc0, // and rcx, -64
            0x31, 0xd2, // xor edx, edx
            0x48, 0x89, 0x11, // mov [rcx + 0x00], rdx
            0x48, 0x89, 0x51, 0x08, // mov [rcx + 0x08], rdx
            0x48, 0x89, 0x51, 0x10, // mov [rcx + 0x10], rdx
            0x48, 0x89, 0x51, 0x18, // mov [rcx + 0x18], rdx
            0x48, 0x89, 0x51, 0x20, // mov [rcx + 0x20], rdx
            0x48, 0x89, 0x51, 0x28, // mov [rcx + 0x28], rdx
            0x48, 0x89, 0x51, 0x30, // mov [rcx + 0x30], rdx
            0x48, 0x89, 0x51, 0x38, // mov [rcx + 0x38], rdx
            0x5a, // pop rdx
            0x59, // pop rcx
            0x48, 0x83, 0xc0, 0x40, // add rax, 0x40
            0xc3, // ret
        ];
        if self.used + CODE.len() + 16 > self.cap {
            return None;
        }
        let start = unsafe { self.base.add(self.used) };
        unsafe {
            std::ptr::copy_nonoverlapping(CODE.as_ptr(), start, CODE.len());
        }
        self.used += (CODE.len() + 15) & !15;
        let addr = start as usize;
        self.clzero_add64 = Some(addr);
        Some(addr)
    }

    /// General GPR-only thunk for `clzero` fused with a safe following instruction:
    /// saves/restores RFLAGS around the zeroing stores so `next_bytes` sees exact
    /// guest RFLAGS and updates RFLAGS naturally before `ret`.
    fn emit_clzero_fused_thunk(&mut self, next_bytes: &[u8]) -> Option<usize> {
        const PREFIX: [u8; 46] = [
            0x9c, // pushfq
            0x51, // push rcx
            0x52, // push rdx
            0x48, 0x89, 0xc1, // mov rcx, rax
            0x48, 0x83, 0xe1, 0xc0, // and rcx, -64
            0x31, 0xd2, // xor edx, edx
            0x48, 0x89, 0x11, // mov [rcx + 0x00], rdx
            0x48, 0x89, 0x51, 0x08, // mov [rcx + 0x08], rdx
            0x48, 0x89, 0x51, 0x10, // mov [rcx + 0x10], rdx
            0x48, 0x89, 0x51, 0x18, // mov [rcx + 0x18], rdx
            0x48, 0x89, 0x51, 0x20, // mov [rcx + 0x20], rdx
            0x48, 0x89, 0x51, 0x28, // mov [rcx + 0x28], rdx
            0x48, 0x89, 0x51, 0x30, // mov [rcx + 0x30], rdx
            0x48, 0x89, 0x51, 0x38, // mov [rcx + 0x38], rdx
            0x5a, // pop rdx
            0x59, // pop rcx
            0x9d, // popfq
        ];
        let total = PREFIX.len() + next_bytes.len() + 1;
        if self.used + total + 16 > self.cap {
            return None;
        }
        let start = unsafe { self.base.add(self.used) };
        unsafe {
            std::ptr::copy_nonoverlapping(PREFIX.as_ptr(), start, PREFIX.len());
            std::ptr::copy_nonoverlapping(next_bytes.as_ptr(), start.add(PREFIX.len()), next_bytes.len());
            start.add(PREFIX.len() + next_bytes.len()).write(0xc3);
        }
        self.used += (total + 15) & !15;
        Some(start as usize)
    }
}

#[cfg(windows)]
fn clzero_next_fusable(insn: &Instruction, info_factory: &mut InstructionInfoFactory) -> bool {
    if insn.len() < 2
        || insn.flow_control() != FlowControl::Next
        || insn.is_ip_rel_memory_operand()
        || insn.mnemonic() == Mnemonic::Clwb
        || matches!(
            insn.code(),
            Code::Clzeroq
                | Code::Clzerod
                | Code::Insertq_xmm_xmm_imm8_imm8
                | Code::Extrq_xmm_imm8_imm8
                | Code::Extrq_xmm_xmm
                | Code::Monitorxq
                | Code::Monitorxd
                | Code::Mwaitx
        )
    {
        return false;
    }
    let info = info_factory.info(insn);
    !info.used_registers().iter().any(|r| {
        matches!(
            r.register(),
            Register::RSP | Register::ESP | Register::SP | Register::SPL
        )
    })
}

#[cfg(windows)]
fn xmm_index(reg: iced_x86::Register) -> Option<u8> {
    use iced_x86::Register;
    let idx = (reg as u32).checked_sub(Register::XMM0 as u32)?;
    (idx < 16).then_some(idx as u8)
}

#[cfg(windows)]
fn patch_clzero_in_slice(
    bytes: &[u8],
    slice_ip: u64,
    pool: &mut NearTrampolinePool,
    info_factory: &mut InstructionInfoFactory,
    fn_insns: &mut Vec<Instruction>,
    branch_targets: &mut Vec<usize>,
    require_full_valid: bool,
) -> (Vec<(usize, Vec<u8>)>, usize) {
    let len = bytes.len();
    let base_ip = slice_ip as usize;
    let mut decoder = Decoder::with_ip(64, bytes, slice_ip, DecoderOptions::NONE);
    fn_insns.clear();
    branch_targets.clear();
    let mut has_clzero_insn = false;
    while decoder.can_decode() {
        let insn = decoder.decode();
        let off = (insn.ip() as usize).saturating_sub(base_ip);
        if off + insn.len() > len || insn.code() == Code::INVALID {
            if require_full_valid {
                return (Vec::new(), 0);
            }
            break;
        }
        if insn.mnemonic() == Mnemonic::Clzero {
            has_clzero_insn = true;
        }
        let target = insn.near_branch_target();
        if target != 0 {
            let t_off = (target as usize).wrapping_sub(base_ip);
            if t_off < len {
                branch_targets.push(t_off);
            }
        }
        fn_insns.push(insn);
    }
    if require_full_valid && !has_clzero_insn {
        return (Vec::new(), 0);
    }
    branch_targets.sort_unstable();
    branch_targets.dedup();
    let mut patches = Vec::new();
    let mut skipped = 0usize;
    let mut idx = 0usize;
    while idx < fn_insns.len() {
        let insn = fn_insns[idx];
        let off = (insn.ip() as usize).saturating_sub(base_ip);
        match insn.code() {
            Code::Clzeroq => {
                if idx + 1 < fn_insns.len() {
                    let next = fn_insns[idx + 1];
                    let next_off = off + 3;
                    if next_off + next.len() <= len
                        && branch_targets.binary_search(&next_off).is_err()
                        && clzero_next_fusable(&next, info_factory)
                    {
                        let is_add64 = next.len() == 4
                            && bytes[next_off..next_off + 4] == [0x48, 0x83, 0xc0, 0x40];
                        let target = if is_add64 {
                            pool.emit_clzero_add64_thunk()
                        } else {
                            pool.emit_clzero_fused_thunk(&bytes[next_off..next_off + next.len()])
                        };
                        if let Some(target) = target {
                            let site_end = base_ip + off + 5;
                            let rel = (target as isize).wrapping_sub(site_end as isize);
                            if let Ok(rel32) = i32::try_from(rel) {
                                let total_len = 3 + next.len();
                                let mut repl = Vec::with_capacity(total_len);
                                repl.push(0xe8);
                                repl.extend_from_slice(&rel32.to_le_bytes());
                                if total_len > 5 {
                                    repl.extend_from_slice(&nop_bytes(total_len - 5));
                                }
                                patches.push((off, repl));
                                idx += 2;
                                continue;
                            }
                        }
                    }
                }
                skipped += 1;
            }
            Code::Clzerod => {
                skipped += 1;
            }
            _ => {}
        }
        idx += 1;
    }
    (patches, skipped)
}

/// Scans `.pdata` functions in `[base, base + image_size)` and applies static
/// Zen 2 rewrites (`monitorx`/`mwaitx`/`extrq`/`insertq`) safely without touching detoured `E9` prologues.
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
    let clzero = has_clzero();
    let want_insertq = patch_insertq_enabled() && !sse4a;
    let want_clzero = patch_clzero_enabled() && !clzero;
    let want_clwb = nop_clwb_enabled();

    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
        use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
        use windows_sys::Win32::System::Threading::GetCurrentProcess;

        let mut pool = if want_clzero || want_insertq {
            unsafe { NearTrampolinePool::alloc_near(base, 256 * 1024) }
        } else {
            None
        };
        let mut info_factory = InstructionInfoFactory::new();
        let mut fn_insns: Vec<Instruction> = Vec::new();
        let mut branch_targets: Vec<usize> = Vec::new();

        let mut prev_end = 0usize;
        for rf in funcs {
            let begin = rf.begin_rva as usize;
            let end = rf.end_rva as usize;
            if (want_clwb || want_clzero) && prev_end > 0 && prev_end < begin && begin <= image_size {
                let mut gap_start = prev_end;
                let gap_slice = unsafe { std::slice::from_raw_parts((base + gap_start) as *const u8, begin - gap_start) };
                let skip = gap_slice.iter().take_while(|&&b| b == 0xcc || b == 0x90).count();
                gap_start += skip;
                let trimmed = &gap_slice[skip..];
                let code_len = trimmed
                    .iter()
                    .rposition(|&b| b != 0xcc)
                    .map_or(0, |i| i + 1);
                if want_clwb
                    && code_len >= 4
                    && code_len <= 256
                    && trimmed[0] != 0xe9
                    && trimmed[..code_len].windows(3).any(|w| w == [0x66, 0x0f, 0xae])
                {
                    let mut scratch = trimmed[..code_len].to_vec();
                    let n = nop_clwb_in_slice(&mut scratch, (base + gap_start) as u64);
                    if n > 0 {
                        let ptr = (base + gap_start) as *mut u8;
                        let mut old = 0u32;
                        if unsafe { VirtualProtect(ptr.cast(), code_len, PAGE_EXECUTE_READWRITE, &mut old) } != 0 {
                            unsafe {
                                std::ptr::copy_nonoverlapping(scratch.as_ptr(), ptr, code_len);
                            }
                            let mut ignored = 0u32;
                            unsafe {
                                VirtualProtect(ptr.cast(), code_len, old, &mut ignored);
                                FlushInstructionCache(GetCurrentProcess(), ptr.cast(), code_len);
                            }
                            stats.clwb_nopped += n;
                        }
                    }
                }
                if want_clzero
                    && code_len >= 6
                    && code_len <= 4096
                    && trimmed[0] != 0xe9
                    && trimmed[..code_len].windows(3).any(|w| w == [0x0f, 0x01, 0xfc])
                    && let Some(ref mut p) = pool
                {
                    let (patches, skipped) = patch_clzero_in_slice(
                        &trimmed[..code_len],
                        (base + gap_start) as u64,
                        p,
                        &mut info_factory,
                        &mut fn_insns,
                        &mut branch_targets,
                        true,
                    );
                    stats.clzero_skipped += skipped;
                    if !patches.is_empty() {
                        let ptr = (base + gap_start) as *mut u8;
                        let mut old = 0u32;
                        if unsafe { VirtualProtect(ptr.cast(), code_len, PAGE_EXECUTE_READWRITE, &mut old) } != 0 {
                            for (off, repl) in &patches {
                                unsafe {
                                    std::ptr::copy_nonoverlapping(repl.as_ptr(), ptr.add(*off), repl.len());
                                }
                            }
                            let mut ignored = 0u32;
                            unsafe {
                                VirtualProtect(ptr.cast(), code_len, old, &mut ignored);
                                FlushInstructionCache(GetCurrentProcess(), ptr.cast(), code_len);
                            }
                            stats.clzero_patched += patches.len();
                        }
                    }
                }
            }
            if end > prev_end {
                prev_end = end;
            }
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
            let mut patches: Vec<(usize, Vec<u8>)> = Vec::new();
            let may_have_clzero = want_clzero && bytes.windows(3).any(|w| w == [0x0f, 0x01, 0xfc]);
            if may_have_clzero {
                fn_insns.clear();
                branch_targets.clear();
                while decoder.can_decode() {
                    let insn = decoder.decode();
                    let off = (insn.ip() as usize).saturating_sub(base + begin);
                    if off + insn.len() > len {
                        break;
                    }
                    let target = insn.near_branch_target();
                    if target != 0 {
                        let t_off = (target as usize).wrapping_sub(base + begin);
                        if t_off < len {
                            branch_targets.push(t_off);
                        }
                    }
                    fn_insns.push(insn);
                }
                branch_targets.sort_unstable();
                branch_targets.dedup();
                let mut idx = 0usize;
                while idx < fn_insns.len() {
                    let insn = fn_insns[idx];
                    let off = (insn.ip() as usize).saturating_sub(base + begin);
                    match insn.code() {
                        Code::Clzeroq => {
                            if idx + 1 < fn_insns.len() {
                                let next = fn_insns[idx + 1];
                                let next_off = off + 3;
                                if next_off + next.len() <= len
                                    && branch_targets.binary_search(&next_off).is_err()
                                    && clzero_next_fusable(&next, &mut info_factory)
                                    && let Some(ref mut p) = pool
                                {
                                    let is_add64 = next.len() == 4
                                        && bytes[next_off..next_off + 4] == [0x48, 0x83, 0xc0, 0x40];
                                    let target = if is_add64 {
                                        p.emit_clzero_add64_thunk()
                                    } else {
                                        p.emit_clzero_fused_thunk(&bytes[next_off..next_off + next.len()])
                                    };
                                    if let Some(target) = target {
                                        let site_end = base + begin + off + 5;
                                        let rel = (target as isize).wrapping_sub(site_end as isize);
                                        if let Ok(rel32) = i32::try_from(rel) {
                                            let total_len = 3 + next.len();
                                            let mut repl = Vec::with_capacity(total_len);
                                            repl.push(0xe8);
                                            repl.extend_from_slice(&rel32.to_le_bytes());
                                            if total_len > 5 {
                                                repl.extend_from_slice(&nop_bytes(total_len - 5));
                                            }
                                            patches.push((off, repl));
                                            stats.clzero_patched += 1;
                                            idx += 2;
                                            continue;
                                        }
                                    }
                                }
                            }
                            stats.clzero_skipped += 1;
                        }
                        Code::Clzerod => {
                            stats.clzero_skipped += 1;
                        }
                        Code::Monitorxq | Code::Monitorxd => {
                            patches.push((off, vec![0x0f, 0x1f, 0x00]));
                            stats.monitorx_patched += 1;
                        }
                        Code::Mwaitx => {
                            patches.push((off, vec![0xf3, 0x90, 0x90]));
                            stats.mwaitx_patched += 1;
                        }
                        _ if want_clwb && insn.mnemonic() == Mnemonic::Clwb => {
                            patches.push((off, nop_bytes(insn.len())));
                            stats.clwb_nopped += 1;
                        }
                        Code::Extrq_xmm_imm8_imm8 if want_insertq && insn.len() >= 5 => {
                            if let Some(ref mut p) = pool
                                && let Some(dst) = xmm_index(insn.op0_register())
                                && let Some(target) = p.emit_sse4a_thunk(
                                    dst,
                                    None,
                                    insn.immediate8(),
                                    insn.immediate8_2nd(),
                                )
                            {
                                let site_end = base + begin + off + 5;
                                let rel = (target as isize).wrapping_sub(site_end as isize);
                                if let Ok(rel32) = i32::try_from(rel) {
                                    let mut repl = Vec::with_capacity(insn.len());
                                    repl.push(0xe8);
                                    repl.extend_from_slice(&rel32.to_le_bytes());
                                    repl.resize(insn.len(), 0x90);
                                    patches.push((off, repl));
                                    stats.insertq_extrq_patched += 1;
                                }
                            }
                        }
                        Code::Insertq_xmm_xmm_imm8_imm8 if want_insertq && insn.len() >= 5 => {
                            if let Some(ref mut p) = pool
                                && let Some(dst) = xmm_index(insn.op0_register())
                                && let Some(src) = xmm_index(insn.op1_register())
                                && let Some(target) = p.emit_sse4a_thunk(
                                    dst,
                                    Some(src),
                                    insn.immediate8(),
                                    insn.immediate8_2nd(),
                                )
                            {
                                let site_end = base + begin + off + 5;
                                let rel = (target as isize).wrapping_sub(site_end as isize);
                                if let Ok(rel32) = i32::try_from(rel) {
                                    let mut repl = Vec::with_capacity(insn.len());
                                    repl.push(0xe8);
                                    repl.extend_from_slice(&rel32.to_le_bytes());
                                    repl.resize(insn.len(), 0x90);
                                    patches.push((off, repl));
                                    stats.insertq_extrq_patched += 1;
                                }
                            }
                        }
                        _ => {}
                    }
                    idx += 1;
                }
            } else {
                while decoder.can_decode() {
                    let insn = decoder.decode();
                    let off = (insn.ip() as usize).saturating_sub(base + begin);
                    if off + insn.len() > len {
                        break;
                    }
                    match insn.code() {
                        Code::Monitorxq | Code::Monitorxd => {
                            patches.push((off, vec![0x0f, 0x1f, 0x00])); // nop dword [rax]
                            stats.monitorx_patched += 1;
                        }
                        Code::Mwaitx => {
                            patches.push((off, vec![0xf3, 0x90, 0x90])); // pause; nop
                            stats.mwaitx_patched += 1;
                        }
                        _ if want_clwb && insn.mnemonic() == Mnemonic::Clwb => {
                            patches.push((off, nop_bytes(insn.len())));
                            stats.clwb_nopped += 1;
                        }
                        Code::Extrq_xmm_imm8_imm8 if want_insertq && insn.len() >= 5 => {
                            if let Some(ref mut p) = pool
                                && let Some(dst) = xmm_index(insn.op0_register())
                                && let Some(target) = p.emit_sse4a_thunk(
                                    dst,
                                    None,
                                    insn.immediate8(),
                                    insn.immediate8_2nd(),
                                )
                            {
                                let site_end = base + begin + off + 5;
                                let rel = (target as isize).wrapping_sub(site_end as isize);
                                if let Ok(rel32) = i32::try_from(rel) {
                                    let mut repl = Vec::with_capacity(insn.len());
                                    repl.push(0xe8);
                                    repl.extend_from_slice(&rel32.to_le_bytes());
                                    repl.resize(insn.len(), 0x90);
                                    patches.push((off, repl));
                                    stats.insertq_extrq_patched += 1;
                                }
                            }
                        }
                        Code::Insertq_xmm_xmm_imm8_imm8 if want_insertq && insn.len() >= 5 => {
                            if let Some(ref mut p) = pool
                                && let Some(dst) = xmm_index(insn.op0_register())
                                && let Some(src) = xmm_index(insn.op1_register())
                                && let Some(target) = p.emit_sse4a_thunk(
                                    dst,
                                    Some(src),
                                    insn.immediate8(),
                                    insn.immediate8_2nd(),
                                )
                            {
                                let site_end = base + begin + off + 5;
                                let rel = (target as isize).wrapping_sub(site_end as isize);
                                if let Ok(rel32) = i32::try_from(rel) {
                                    let mut repl = Vec::with_capacity(insn.len());
                                    repl.push(0xe8);
                                    repl.extend_from_slice(&rel32.to_le_bytes());
                                    repl.resize(insn.len(), 0x90);
                                    patches.push((off, repl));
                                    stats.insertq_extrq_patched += 1;
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            if !patches.is_empty() {
                let mut old = 0u32;
                if unsafe { VirtualProtect(ptr.cast(), len, PAGE_EXECUTE_READWRITE, &mut old) } != 0 {
                    for (off, repl) in patches {
                        unsafe {
                            std::ptr::copy_nonoverlapping(repl.as_ptr(), ptr.add(off), repl.len());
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
        if let Some(p) = pool {
            unsafe {
                FlushInstructionCache(GetCurrentProcess(), p.base.cast(), p.used);
            }
        }
    }

    tracing::info!(
        functions_scanned = stats.functions_scanned,
        monitorx = stats.monitorx_patched,
        mwaitx = stats.mwaitx_patched,
        insertq_extrq_patched = stats.insertq_extrq_patched,
        clwb_nopped = stats.clwb_nopped,
        clzero_patched = stats.clzero_patched,
        clzero_skipped = stats.clzero_skipped,
        skipped_detoured = stats.skipped_detoured,
        waitpkg,
        sse4a,
        clzero,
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

    #[cfg(all(windows, target_arch = "x86_64"))]
    #[test]
    fn real_extrq_and_insertq_trampoline_executes_on_host_cpu() {
        use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
        use windows_sys::Win32::System::Memory::{MEM_RELEASE, VirtualFree};
        use windows_sys::Win32::System::Threading::GetCurrentProcess;

        let code_pool = unsafe {
            NearTrampolinePool::alloc_near(
                real_extrq_and_insertq_trampoline_executes_on_host_cpu as *const () as usize,
                64 * 1024,
            )
        }
        .expect("alloc near code buffer");
        let mut tramp_pool = unsafe { NearTrampolinePool::alloc_near(code_pool.base as usize, 64 * 1024) }
            .expect("alloc near trampoline buffer");

        // Function 1: extrq xmm0, 8, 4; ret (66 0F 78 C0 08 04 C3)
        // Function 2: insertq xmm0, xmm1, 8, 4; ret (F2 0F 78 C1 08 04 C3)
        let fn1 = code_pool.base;
        let fn2 = unsafe { code_pool.base.add(64) };
        unsafe {
            std::ptr::copy_nonoverlapping([0x66, 0x0f, 0x78, 0xc0, 0x08, 0x04, 0xc3].as_ptr(), fn1, 7);
            std::ptr::copy_nonoverlapping([0xf2, 0x0f, 0x78, 0xc1, 0x08, 0x04, 0xc3].as_ptr(), fn2, 7);
        }

        let patch_site = |site: *mut u8, len: usize, pool: &mut NearTrampolinePool| {
            let bytes = unsafe { std::slice::from_raw_parts(site, len) };
            let mut dec = Decoder::with_ip(64, bytes, site as u64, DecoderOptions::NONE);
            let insn = dec.decode();
            let dst = xmm_index(insn.op0_register()).unwrap();
            let src = if insn.code() == Code::Insertq_xmm_xmm_imm8_imm8 {
                Some(xmm_index(insn.op1_register()).unwrap())
            } else {
                None
            };
            let target = pool.emit_sse4a_thunk(dst, src, insn.immediate8(), insn.immediate8_2nd()).unwrap();
            let rel32 = i32::try_from((target as isize) - ((site as isize) + 5)).unwrap();
            let mut repl = vec![0xe8];
            repl.extend_from_slice(&rel32.to_le_bytes());
            repl.resize(insn.len(), 0x90);
            unsafe {
                std::ptr::copy_nonoverlapping(repl.as_ptr(), site, repl.len());
            }
        };

        patch_site(fn1, 7, &mut tramp_pool);
        patch_site(fn2, 7, &mut tramp_pool);
        unsafe {
            assert_eq!(*fn1, 0xe8);
            assert_eq!(*fn1.add(5), 0x90);
            assert_eq!(*fn2, 0xe8);
            assert_eq!(*fn2.add(5), 0x90);
            FlushInstructionCache(GetCurrentProcess(), code_pool.base.cast(), 128);
            FlushInstructionCache(GetCurrentProcess(), tramp_pool.base.cast(), tramp_pool.used);
        }

        let hi = 0x1122_3344_5566_7788u64;
        let lo = 0xdead_beef_cafe_babeu64;
        let src_lo = 0x0000_0000_0000_00a5u64;
        let xmm0_in: core::arch::x86_64::__m128i = unsafe { core::mem::transmute([lo, hi]) };
        let xmm1_in: core::arch::x86_64::__m128i = unsafe { core::mem::transmute([src_lo, 0u64]) };

        let mut xmm0_extrq = xmm0_in;
        unsafe {
            core::arch::asm!(
                "call {f}",
                f = in(reg) fn1,
                inout("xmm0") xmm0_extrq,
                clobber_abi("win64"),
            );
        }
        let extrq_words: [u64; 2] = unsafe { core::mem::transmute(xmm0_extrq) };
        assert_eq!(extrq_words[0], extrq_u64(lo, 8, 4));
        assert_eq!(extrq_words[1], hi, "extrq must preserve xmm0[127:64]");

        let mut xmm0_insertq = xmm0_in;
        unsafe {
            core::arch::asm!(
                "call {f}",
                f = in(reg) fn2,
                inout("xmm0") xmm0_insertq,
                in("xmm1") xmm1_in,
                clobber_abi("win64"),
            );
        }
        let insertq_words: [u64; 2] = unsafe { core::mem::transmute(xmm0_insertq) };
        assert_eq!(insertq_words[0], insertq_u64(lo, src_lo, 8, 4));
        assert_eq!(insertq_words[1], hi, "insertq must preserve xmm0[127:64]");

        unsafe {
            VirtualFree(code_pool.base.cast(), 0, MEM_RELEASE);
            VirtualFree(tramp_pool.base.cast(), 0, MEM_RELEASE);
        }
    }

    #[test]
    fn nop_clwb_rewrites_clwb_and_preserves_sfence_and_loop() {
        // Exact 0x4e4b670..0x4e4b68e sequence + trailing sfence (0F AE F8)
        let mut code = vec![
            0x48, 0x8d, 0x44, 0x0a, 0xff, // lea rax, [rdx+rcx-1]
            0x48, 0x83, 0xe1, 0xc0, // and rcx, -0x40
            0x0f, 0x1f, 0x80, 0x00, 0x00, 0x00, 0x00, // nop
            0x66, 0x0f, 0xae, 0x31, // clwb [rcx]
            0x48, 0x83, 0xc1, 0x40, // add rcx, 0x40
            0x48, 0x39, 0xc1, // cmp rcx, rax
            0x76, 0xf3, // jbe -13
            0x0f, 0xae, 0xf8, // sfence
            0xc3, // ret
        ];
        let count = nop_clwb_in_slice(&mut code, 0x1_4e4b_670);
        assert_eq!(count, 1);
        assert_eq!(&code[16..20], &[0x0f, 0x1f, 0x40, 0x00]); // 4-byte nop
        assert_eq!(&code[29..32], &[0x0f, 0xae, 0xf8]); // sfence preserved
        assert_eq!(code[32], 0xc3); // ret preserved
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    #[test]
    fn clzero_add64_and_general_fused_thunks_preserve_state_and_rflags() {
        use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
        use windows_sys::Win32::System::Memory::{MEM_RELEASE, VirtualFree};
        use windows_sys::Win32::System::Threading::GetCurrentProcess;

        #[repr(align(64))]
        struct Buf([u8; 192]);

        let mut tramp_pool =
            unsafe { NearTrampolinePool::alloc_near(nop_bytes as *const () as usize, 64 * 1024) }
                .expect("near pool");
        let add64_thunk = tramp_pool.emit_clzero_add64_thunk().expect("add64 thunk");
        // General fused thunk with `adc r8d, 0x10` (41 83 D0 10) which reads CF and updates RFLAGS.
        let fused_thunk = tramp_pool
            .emit_clzero_fused_thunk(&[0x41, 0x83, 0xd0, 0x10])
            .expect("fused thunk");
        unsafe {
            FlushInstructionCache(GetCurrentProcess(), tramp_pool.base.cast(), tramp_pool.used);
        }

        // 1. Test `clzero; add rax, 0x40` with unaligned `rax` (base + 64 + 19).
        let mut buf = Buf([0xAAu8; 192]);
        let target_ptr = unsafe { buf.0.as_mut_ptr().add(64 + 19) } as u64;
        let mut out_rax: u64;
        let mut out_rcx: u64 = 0x1122_3344_5566_7788;
        let mut out_rdx: u64 = 0x99AA_BBCC_DDEE_FF00;
        let mut out_flags: u64;
        let xmm0_in: core::arch::x86_64::__m128i =
            unsafe { core::mem::transmute([0x0123_4567_89AB_CDEFu64, 0xFEDC_BA98_7654_3210u64]) };
        let mut xmm0_out = xmm0_in;
        unsafe {
            core::arch::asm!(
                "call {f}",
                "pushfq",
                "pop {flags}",
                f = in(reg) add64_thunk,
                inout("rax") target_ptr => out_rax,
                inout("rcx") out_rcx,
                inout("rdx") out_rdx,
                inout("xmm0") xmm0_out,
                flags = out(reg) out_flags,
            );
        }
        assert_eq!(out_rax, target_ptr + 0x40);
        assert_eq!(out_rcx, 0x1122_3344_5566_7788);
        assert_eq!(out_rdx, 0x99AA_BBCC_DDEE_FF00);
        let xmm_words: [u64; 2] = unsafe { core::mem::transmute(xmm0_out) };
        assert_eq!(xmm_words, [0x0123_4567_89AB_CDEFu64, 0xFEDC_BA98_7654_3210u64]);
        assert!(buf.0[..64].iter().all(|&b| b == 0xAA), "prefix must be untouched");
        assert!(buf.0[64..128].iter().all(|&b| b == 0x00), "64B line must be zeroed");
        assert!(buf.0[128..].iter().all(|&b| b == 0xAA), "suffix must be untouched");
        assert_eq!(out_flags & 1, 0, "CF must be 0 for non-wrapping add");

        // 2. Test general fused thunk (`clzero; adc r8d, 0x10`) with CF=1 before call.
        buf.0.fill(0x55);
        let target2 = unsafe { buf.0.as_mut_ptr().add(64 + 7) } as u64;
        let mut out_r8: u64 = 5;
        let mut out_rax2: u64;
        unsafe {
            core::arch::asm!(
                "stc",
                "call {f}",
                f = in(reg) fused_thunk,
                inout("rax") target2 => out_rax2,
                inout("r8") out_r8,
            );
        }
        assert_eq!(out_rax2, target2, "rax must be preserved when next doesn't touch rax");
        assert_eq!(out_r8, 5 + 0x10 + 1, "adc must observe CF=1 preserved through popfq");
        assert!(buf.0[..64].iter().all(|&b| b == 0x55));
        assert!(buf.0[64..128].iter().all(|&b| b == 0x00));
        assert!(buf.0[128..].iter().all(|&b| b == 0x55));

        unsafe {
            VirtualFree(tramp_pool.base.cast(), 0, MEM_RELEASE);
        }
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    #[test]
    fn gap_clzero_scanner_patches_frameless_leaf_sequences_and_ignores_call_operand() {
        use windows_sys::Win32::System::Memory::{MEM_RELEASE, VirtualFree};

        let mut tramp_pool =
            unsafe { NearTrampolinePool::alloc_near(nop_bytes as *const () as usize, 64 * 1024) }
                .expect("near pool");
        let mut info_factory = InstructionInfoFactory::new();
        let mut fn_insns = Vec::new();
        let mut branch_targets = Vec::new();

        // 1. 0x4e8aa70..0x4e8ab2d pattern: clzero; add rax, 0x40; cmp rax, r10; jb -12
        let seq1: [u8; 12] = [0x0f, 0x01, 0xfc, 0x48, 0x83, 0xc0, 0x40, 0x4c, 0x39, 0xd0, 0x72, 0xf4];
        let (p1, s1) = patch_clzero_in_slice(
            &seq1,
            tramp_pool.base as u64,
            &mut tramp_pool,
            &mut info_factory,
            &mut fn_insns,
            &mut branch_targets,
            true,
        );
        assert_eq!(s1, 0);
        assert_eq!(p1.len(), 1);
        assert_eq!(p1[0].0, 0);
        assert_eq!(p1[0].1.len(), 7);
        assert_eq!(p1[0].1[0], 0xe8);
        assert_eq!(&p1[0].1[5..7], &[0x66, 0x90]);

        // 2. 0x4e8ab53..0x4e8abb4 pattern: mov rax, r10; add r10, 0x40; clzero; cmp r10, r11; jb -15
        let seq2: [u8; 15] = [
            0x4c, 0x89, 0xd0, 0x49, 0x83, 0xc2, 0x40, 0x0f, 0x01, 0xfc, 0x4d, 0x39, 0xda, 0x72, 0xf1,
        ];
        let (p2, s2) = patch_clzero_in_slice(
            &seq2,
            tramp_pool.base as u64,
            &mut tramp_pool,
            &mut info_factory,
            &mut fn_insns,
            &mut branch_targets,
            true,
        );
        assert_eq!(s2, 0);
        assert_eq!(p2.len(), 1);
        assert_eq!(p2[0].0, 7);
        assert_eq!(p2[0].1.len(), 6);
        assert_eq!(p2[0].1[0], 0xe8);
        assert_eq!(p2[0].1[5], 0x90);

        // 3. False-positive call rel32 whose immediate contains 0F 01 FC: mov rdi, rcx; call rel32; add rdi, 0x50
        let seq_fp: [u8; 12] = [0x48, 0x89, 0xcf, 0xe8, 0x46, 0x0f, 0x01, 0xfc, 0x48, 0x83, 0xc7, 0x50];
        let (p3, s3) = patch_clzero_in_slice(
            &seq_fp,
            tramp_pool.base as u64,
            &mut tramp_pool,
            &mut info_factory,
            &mut fn_insns,
            &mut branch_targets,
            true,
        );
        assert_eq!(s3, 0);
        assert!(p3.is_empty(), "call rel32 immediate containing 0f 01 fc must never match");

        unsafe {
            VirtualFree(tramp_pool.base.cast(), 0, MEM_RELEASE);
        }
    }
}
