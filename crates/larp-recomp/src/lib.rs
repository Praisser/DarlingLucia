//! Prologue-verified native Rust + AVX2/AVX-512 hot-function detours for
//! Xbox Series master build `b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93`:
//! - `ClearBoundDescriptorSlots` (`+0x4da9ec0`)
//! - `CriticalSectionLock` (`+0x4b40`) & `CriticalSectionLockFast` (`+0x19ba0`)
//! - `MarkStreamingBit` (`+0x4d9ed60`) & `MarkStreamingBitRaw` (`+0x4d9edf0`)
//! - `SpatialRadiusCull` (`+0x54c03e0`) & `SpatialSegmentCull` (`+0x2987e60`)
//! - `CPreScanGraph` occlusion rasterizer & binner (`+0x4de9760`, `+0x4de98b0`,
//!   `+0x52836e0`, `+0x5283bf0`, toggle `LARP_RECOMP_OCCLUSION`, AVX-512F with AVX2+FMA fallback)

#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub mod alloc;
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub mod clear_map;
pub mod clear_slots;
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub mod core_rt;
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub mod jobs;
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub mod lod;
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub mod lookup;
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub mod mem;
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub mod occlusion;
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub mod render;
pub mod ring;
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub mod spatial;
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub mod stream_gc;
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub mod sync;
pub mod tables;

use std::fmt;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

pub const RETAIL_BUILD_HASH: &str =
    "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";

const TLS_LOAD_LEN: usize = 9;
pub const DETOUR_POOL_LEN: usize = 0x1000;

static EXPLICIT_TLS_INDEX: AtomicU32 = AtomicU32::new(u32::MAX);
static DETECTED_TLS_INDEX: AtomicU32 = AtomicU32::new(u32::MAX);

pub fn title_tls_index() -> Option<u32> {
    let explicit = EXPLICIT_TLS_INDEX.load(Relaxed);
    if explicit != u32::MAX {
        return Some(explicit);
    }
    let detected = DETECTED_TLS_INDEX.load(Relaxed);
    (detected != u32::MAX).then_some(detected)
}

#[inline(always)]
pub(crate) fn resolved_tls_index_unchecked() -> usize {
    let explicit = EXPLICIT_TLS_INDEX.load(Relaxed);
    if explicit != u32::MAX {
        return explicit as usize;
    }
    DETECTED_TLS_INDEX.load(Relaxed) as usize
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecompStatus {
    Done,
    Differs,
    Failed(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SimdTier {
    Avx512,
    Avx2Fma,
    #[default]
    Scalar,
}

impl SimdTier {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Avx512 => "AVX-512",
            Self::Avx2Fma => "AVX2+FMA",
            Self::Scalar => "Scalar",
        }
    }
}

impl fmt::Display for SimdTier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Detects the highest SIMD tier via CPUID/XGETBV (`Avx512` if AVX-512F+VL+BW+DQ
/// and OS ZMM state enabled, else `Avx2Fma` if AVX2+FMA, else `Scalar`).
pub fn detect_simd_tier() -> SimdTier {
    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("avx512f")
            && std::arch::is_x86_feature_detected!("avx512vl")
            && std::arch::is_x86_feature_detected!("avx512bw")
            && std::arch::is_x86_feature_detected!("avx512dq")
        {
            return SimdTier::Avx512;
        }
        if std::arch::is_x86_feature_detected!("avx2") && std::arch::is_x86_feature_detected!("fma") {
            return SimdTier::Avx2Fma;
        }
    }
    SimdTier::Scalar
}

#[derive(Debug, Clone, Copy)]
pub struct FunctionTarget {
    pub name: &'static str,
    pub offset: usize,
    pub prologue: &'static [u8],
    pub replacement: usize,
}

pub fn tail_jump_stub(target: usize) -> [u8; 14] {
    let mut out = [0u8; 14];
    out[..6].copy_from_slice(&[0xff, 0x25, 0x00, 0x00, 0x00, 0x00]);
    out[6..14].copy_from_slice(&(target as u64).to_le_bytes());
    out
}

pub fn rel32_jump(at: usize, to: usize) -> Option<[u8; 5]> {
    let rel = i32::try_from(to as i64 - (at as i64 + 5)).ok()?;
    let [a, b, c, d] = rel.to_le_bytes();
    Some([0xe9, a, b, c, d])
}

pub fn is_tls_load(c: &[u8]) -> bool {
    if c.len() < TLS_LOAD_LEN {
        return false;
    }
    let rex = c[1];
    let reg = usize::from((c[3] >> 3) & 7) | if rex & 4 != 0 { 8 } else { 0 };
    c[0] == 0x65
        && (rex == 0x48 || rex == 0x4c)
        && c[2] == 0x8b
        && (c[3] & 0xc7) == 0x04
        && c[4..TLS_LOAD_LEN] == [0x25, 0x58, 0, 0, 0]
        && reg != 4
}

pub fn is_redirected_tls_load(c: &[u8]) -> bool {
    c.len() >= TLS_LOAD_LEN && c[0] == 0xe8 && c[5..TLS_LOAD_LEN] == [0x0f, 0x1f, 0x40, 0x00]
}

pub fn same_code(live: &[u8], expected: &[u8]) -> bool {
    if live.len() != expected.len() {
        return false;
    }
    let mut i = 0;
    while i < expected.len() {
        if is_tls_load(&expected[i..])
            && (live[i..i + TLS_LOAD_LEN] == expected[i..i + TLS_LOAD_LEN]
                || is_redirected_tls_load(&live[i..]))
        {
            i += TLS_LOAD_LEN;
        } else if live[i] == expected[i] {
            i += 1;
        } else {
            return false;
        }
    }
    true
}

#[cfg(windows)]
fn is_readable_range(va: usize, len: usize) -> bool {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_GUARD, PAGE_NOACCESS, VirtualQuery,
    };
    if len == 0 {
        return va != 0;
    }
    let Some(end) = va.checked_add(len) else {
        return false;
    };
    let mut cur = va;
    while cur < end {
        let mut mbi: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        let got = unsafe { VirtualQuery(cur as *const _, &mut mbi, size_of_val(&mbi)) };
        if got == 0
            || mbi.State != MEM_COMMIT
            || mbi.Protect == 0
            || (mbi.Protect & (PAGE_NOACCESS | PAGE_GUARD)) != 0
        {
            return false;
        }
        let region_end = (mbi.BaseAddress as usize).saturating_add(mbi.RegionSize);
        if region_end <= cur {
            return false;
        }
        cur = region_end;
    }
    true
}

#[cfg(windows)]
fn decode_redirected_tls_thunk(thunk_addr: usize) -> Option<u32> {
    if !is_readable_range(thunk_addr, 18) {
        return None;
    }
    let tb = unsafe { std::slice::from_raw_parts(thunk_addr as *const u8, 18) };
    if !is_tls_load(&tb[..9]) {
        return None;
    }
    let rex = tb[1];
    let modrm = tb[3];
    let r = (rex >> 2) & 1;
    let low = (modrm >> 3) & 7;
    if tb[9] != (0x48 | (r << 2) | r)
        || tb[10] != 0x8d
        || tb[11] != (0x80 | (low << 3) | low)
    {
        return None;
    }
    let disp = if low == 4 {
        if tb[12] != 0x24 || tb[17] != 0xc3 {
            return None;
        }
        u32::from_le_bytes([tb[13], tb[14], tb[15], tb[16]])
    } else {
        if tb[16] != 0xc3 {
            return None;
        }
        u32::from_le_bytes([tb[12], tb[13], tb[14], tb[15]])
    };
    if !disp.is_multiple_of(8) {
        return None;
    }
    let idx = disp / 8;
    (idx < 1088).then_some(idx)
}

#[cfg(windows)]
fn decode_tls_load_site(base: usize, size: usize, site_rva: usize) -> Option<u32> {
    if site_rva.checked_add(TLS_LOAD_LEN).is_none_or(|end| end > size) {
        return None;
    }
    let site_va = base.checked_add(site_rva)?;
    if !is_readable_range(site_va, TLS_LOAD_LEN) {
        return None;
    }
    let c = unsafe { std::slice::from_raw_parts(site_va as *const u8, TLS_LOAD_LEN) };
    if is_tls_load(c) {
        return Some(0);
    }
    if is_redirected_tls_load(c) {
        let rel = i32::from_le_bytes([c[1], c[2], c[3], c[4]]);
        let thunk_addr = (site_va + 5).wrapping_add_signed(rel as isize);
        return decode_redirected_tls_thunk(thunk_addr);
    }
    None
}

#[cfg(windows)]
pub fn probe_title_tls_index(base: usize, size: usize) -> Option<u32> {
    let explicit = EXPLICIT_TLS_INDEX.load(Relaxed);
    if explicit != u32::MAX {
        return Some(explicit);
    }
    let lock_end = sync::CRIT_SECTION_LOCK_TLS_LOAD_RVA.checked_add(TLS_LOAD_LEN)?;
    if lock_end > size {
        return None;
    }
    let lock_va = base.checked_add(sync::CRIT_SECTION_LOCK_RVA)?;
    if !is_readable_range(lock_va, sync::CRIT_SECTION_LOCK_PROLOGUE.len()) {
        return None;
    }
    let lock_prologue = unsafe {
        std::slice::from_raw_parts(lock_va as *const u8, sync::CRIT_SECTION_LOCK_PROLOGUE.len())
    };
    if !same_code(lock_prologue, sync::CRIT_SECTION_LOCK_PROLOGUE) {
        return None;
    }
    let idx = decode_tls_load_site(base, size, sync::CRIT_SECTION_LOCK_TLS_LOAD_RVA)?;
    DETECTED_TLS_INDEX.store(idx, Relaxed);
    Some(idx)
}

#[cfg(windows)]
pub(crate) struct DetourPool {
    base: usize,
    used: usize,
}

#[cfg(windows)]
impl DetourPool {
    pub(crate) fn new(image_base: usize, image_size: usize) -> Option<Self> {
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree,
        };
        const GRANULE: usize = 0x1_0000;
        let image_end = image_base.saturating_add(image_size.max(1));
        let below_anchor = image_base & !(GRANULE - 1);
        let above_anchor = image_end.next_multiple_of(GRANULE);

        let reaches_all = |pool_base: usize| -> bool {
            let pool_last = pool_base.saturating_add(DETOUR_POOL_LEN);
            rel32_jump(image_base, pool_base).is_some()
                && rel32_jump(image_base, pool_last).is_some()
                && rel32_jump(image_end, pool_base).is_some()
                && rel32_jump(image_end, pool_last).is_some()
        };

        for step in 1..=0x7000usize {
            let candidates = [
                below_anchor.checked_sub(step * GRANULE),
                above_anchor.checked_add((step - 1) * GRANULE),
            ];
            for hint in candidates.into_iter().flatten() {
                if !reaches_all(hint) {
                    continue;
                }
                let got = unsafe {
                    VirtualAlloc(hint as *const _, DETOUR_POOL_LEN, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE)
                } as usize;
                if got != 0 && reaches_all(got) {
                    return Some(Self { base: got, used: 0 });
                }
                if got != 0 {
                    unsafe { VirtualFree(got as *mut _, 0, MEM_RELEASE) };
                }
            }
        }
        None
    }

    pub(crate) fn emit_tail_jump(&mut self, replacement: usize) -> Option<usize> {
        use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
        use windows_sys::Win32::System::Memory::{
            PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE, VirtualProtect,
        };
        use windows_sys::Win32::System::Threading::GetCurrentProcess;

        let stub = tail_jump_stub(replacement);
        let align_len = stub.len().next_multiple_of(16);
        if self.used + align_len > DETOUR_POOL_LEN {
            return None;
        }
        let addr = self.base + self.used;
        let mut slot = [0xccu8; 16];
        slot[..stub.len()].copy_from_slice(&stub);
        unsafe {
            let mut old = 0u32;
            if VirtualProtect(self.base as *const _, DETOUR_POOL_LEN, PAGE_EXECUTE_READWRITE, &mut old) == 0 {
                return None;
            }
            std::ptr::copy_nonoverlapping(slot.as_ptr(), addr as *mut u8, slot.len());
            let mut ignored = 0u32;
            VirtualProtect(self.base as *const _, DETOUR_POOL_LEN, PAGE_EXECUTE_READ, &mut ignored);
            FlushInstructionCache(GetCurrentProcess(), addr as *const _, slot.len());
        }
        self.used += align_len;
        Some(addr)
    }

    pub(crate) fn flush_all(&self) {
        if self.used == 0 {
            return;
        }
        use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        unsafe { FlushInstructionCache(GetCurrentProcess(), self.base as *const _, self.used) };
    }
}

#[cfg(windows)]
pub(crate) fn verify_target(base: usize, size: usize, target: &FunctionTarget) -> RecompStatus {
    if target.prologue.len() < 5 {
        return RecompStatus::Failed("prologue signature shorter than 5-byte jump");
    }
    if target.offset.checked_add(target.prologue.len()).is_none_or(|end| end > size) {
        return RecompStatus::Failed("target prologue extends past mapped image");
    }
    let Some(va) = base.checked_add(target.offset) else {
        return RecompStatus::Failed("address overflow");
    };
    if !is_readable_range(va, target.prologue.len()) {
        return RecompStatus::Failed("target prologue page not committed/readable");
    }
    let live = unsafe { std::slice::from_raw_parts(va as *const u8, target.prologue.len()) };
    if same_code(live, target.prologue) {
        RecompStatus::Done
    } else {
        RecompStatus::Differs
    }
}

#[cfg(windows)]
unsafe fn detour_leads_to(at: usize, replacement: usize) -> bool {
    if !is_readable_range(at, 5) {
        return false;
    }
    let jump = unsafe { (at as *const [u8; 5]).read_unaligned() };
    let [0xe9, a, b, c, d] = jump else {
        return false;
    };
    let stub = (at + 5).wrapping_add_signed(i32::from_le_bytes([a, b, c, d]) as isize);
    let expected = tail_jump_stub(replacement);
    is_readable_range(stub, expected.len())
        && unsafe { std::slice::from_raw_parts(stub as *const u8, expected.len()) } == expected
}

/// Whether `CriticalSectionLock` is the title's own code or this crate's detour of it.
///
/// # Safety
/// `base` must be the mapped title image, with nothing patching it concurrently.
#[cfg(windows)]
pub unsafe fn critical_section_lock_callable(base: usize) -> bool {
    unsafe {
        lock_callable_at(
            base + sync::CRIT_SECTION_LOCK_RVA,
            sync::recomp_critical_section_lock as *const () as usize,
        )
    }
}

#[cfg(windows)]
unsafe fn lock_callable_at(at: usize, replacement: usize) -> bool {
    let prologue = sync::CRIT_SECTION_LOCK_PROLOGUE;
    is_readable_range(at, prologue.len())
        && (same_code(unsafe { std::slice::from_raw_parts(at as *const u8, prologue.len()) }, prologue)
            || unsafe { detour_leads_to(at, replacement) })
}

#[cfg(windows)]
pub(crate) unsafe fn install_detour(
    base: usize,
    size: usize,
    pool: &mut DetourPool,
    target: &FunctionTarget,
) -> RecompStatus {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    let verified = verify_target(base, size, target);
    if verified != RecompStatus::Done {
        return verified;
    }
    let at = base + target.offset;
    let Some(stub_addr) = pool.emit_tail_jump(target.replacement) else {
        return RecompStatus::Failed("no room in detour pool");
    };
    let Some(jump) = rel32_jump(at, stub_addr) else {
        return RecompStatus::Failed("detour stub out of rel32 reach");
    };
    unsafe {
        let mut old = 0u32;
        if VirtualProtect(at as *const _, jump.len(), PAGE_EXECUTE_READWRITE, &mut old) == 0 {
            return RecompStatus::Failed("VirtualProtect(PAGE_EXECUTE_READWRITE) failed");
        }
        std::ptr::copy_nonoverlapping(jump.as_ptr(), at as *mut u8, jump.len());
        let mut ignored = 0u32;
        VirtualProtect(at as *const _, jump.len(), old, &mut ignored);
        FlushInstructionCache(GetCurrentProcess(), at as *const _, jump.len());
    }
    RecompStatus::Done
}

pub fn enabled_from_env() -> bool {
    match std::env::var("LARP_RECOMP") {
        Ok(v) => !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"),
        Err(_) => true,
    }
}

pub(crate) fn env_default_on(name: &str) -> bool {
    match std::env::var(name) {
        Ok(v) => !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"),
        Err(_) => true,
    }
}

pub(crate) fn env_default_off(name: &str) -> bool {
    match std::env::var(name) {
        Ok(v) => matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true" | "yes"),
        Err(_) => false,
    }
}

/// Installs the prologue-verified native Rust/SIMD detours
/// strictly for Xbox Series master build `b99f876b...` after `subrender::recording_threads`.
///
/// # Safety
/// The image of `size` bytes at `base` must remain mapped for the lifetime of the
/// process and no title thread may be executing it yet.
pub unsafe fn install(hash: &str, base: usize, size: usize) -> usize {
    if !enabled_from_env() {
        tracing::info!("larp-recomp: disabled via LARP_RECOMP=off");
        return 0;
    }
    if hash != RETAIL_BUILD_HASH {
        tracing::warn!(hash, "larp-recomp: title hash mismatch, skipping detours");
        return 0;
    }
    let mut total = alloc::targets().len()
        + lod::targets().len()
        + lookup::targets().len()
        + occlusion::targets().len()
        + spatial::targets().len()
        + sync::targets().len()
        + clear_slots::targets().len()
        + clear_map::targets().len();
    let simd = detect_simd_tier();
    #[cfg(windows)]
    {
        let Some(mut pool) = DetourPool::new(base, size) else {
            tracing::warn!("larp-recomp: DetourPool allocation failed, skipping detours");
            return 0;
        };
        let tls_verified = probe_title_tls_index(base, size).is_some();
        let mut installed = 0usize;
        installed += unsafe { alloc::apply(base, size, tls_verified, &mut pool) };
        installed += unsafe { lod::apply(base, size, tls_verified, &mut pool) };
        installed += unsafe { lookup::apply(base, size, &mut pool) };
        installed += unsafe { clear_slots::apply(base, size, &mut pool) };
        installed += unsafe { clear_map::apply(base, size, simd, &mut pool) };
        installed += unsafe { sync::apply(base, size, tls_verified, &mut pool) };
        installed += unsafe { spatial::apply(base, size, &mut pool) };
        let (occ_installed, occ_isa) = unsafe { occlusion::apply(base, size, &mut pool) };
        installed += occ_installed;
        if env_default_on("LARP_RECOMP_TABLES") {
            let n = unsafe { tables::apply(base, size, &mut pool) };
            installed += n;
            total += n;
        }
        if env_default_on("LARP_RECOMP_RING") {
            let n = unsafe { ring::apply(base, size, 1, &mut pool) };
            installed += n;
            total += n;
        }
        if env_default_off("LARP_RECOMP_RENDER") {
            let n = unsafe { render::apply(base, size, &mut pool) };
            installed += n;
            total += n;
        }
        if env_default_on("LARP_RECOMP_JOBS") {
            let n = unsafe { jobs::apply(base, size, &mut pool) };
            installed += n;
            total += n;
        }
        if env_default_on("LARP_RECOMP_MEM") {
            let n = unsafe { mem::apply(base, size, &mut pool) };
            installed += n;
            total += n;
        }
        if env_default_on("LARP_RECOMP_STREAM_GC") {
            let n = unsafe { stream_gc::apply(base, size, &mut pool) };
            installed += n;
            total += n;
        }
        if env_default_on("LARP_RECOMP_CORE_RT") {
            let n = unsafe { core_rt::apply(base, size, &mut pool) };
            installed += n;
            total += n;
        }
        tracing::debug!(occ_installed, occ_isa, "larp-recomp: occlusion pass complete");
        pool.flush_all();
        tracing::info!(installed, total, simd = simd.as_str(), "larp-recomp: installed={installed}/{total} simd={simd}");
        installed
    }
    #[cfg(not(windows))]
    {
        let _ = (base, size, total, simd);
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prologue_mismatch_safely_returns_differs() {
        let mut buf = [0x90u8; 64];
        let target = FunctionTarget {
            name: "SyntheticMismatch",
            offset: 0,
            prologue: clear_slots::CLEAR_BOUND_SLOTS_PROLOGUE,
            replacement: 0,
        };
        #[cfg(windows)]
        {
            assert_eq!(verify_target(buf.as_mut_ptr() as usize, buf.len(), &target), RecompStatus::Differs);
        }
        assert!(matches!(detect_simd_tier(), SimdTier::Avx512 | SimdTier::Avx2Fma | SimdTier::Scalar));
    }

    #[cfg(windows)]
    #[test]
    fn lock_stays_callable_through_own_detour_only() {
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree,
        };
        let size = 0x1000;
        let own = sync::recomp_critical_section_lock as *const () as usize;
        let foreign = sync::recomp_critical_section_lock_fast as *const () as usize;
        let prologue = sync::CRIT_SECTION_LOCK_PROLOGUE;
        let target = |replacement| FunctionTarget { name: "Lock", offset: 0, prologue, replacement };
        unsafe {
            let base = VirtualAlloc(std::ptr::null(), size, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) as usize;
            assert_ne!(base, 0);
            assert!(!lock_callable_at(base, own));
            let mut pool = DetourPool::new(base, size).unwrap();
            for (replacement, callable) in [(own, true), (foreign, false)] {
                std::ptr::copy_nonoverlapping(prologue.as_ptr(), base as *mut u8, prologue.len());
                assert!(lock_callable_at(base, own));
                assert_eq!(install_detour(base, size, &mut pool, &target(replacement)), RecompStatus::Done);
                assert_eq!(lock_callable_at(base, own), callable);
            }
            VirtualFree(pool.base as *mut _, 0, MEM_RELEASE);
            VirtualFree(base as *mut _, 0, MEM_RELEASE);
        }
    }

    #[test]
    fn hash_mismatch_skips_cleanly() {
        let installed = unsafe { install("0000", 0, 0) };
        assert_eq!(installed, 0);
    }

    #[test]
    fn env_default_off_defaults_false_when_unset() {
        assert!(!env_default_off("LARP_RECOMP_TEST_UNSET_FLAG"));
    }
}
