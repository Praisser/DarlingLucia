//! Adaptive multi-vendor working-set trimmer for GPU driver shader caches
//! (`MEM_MAPPED` views of NVIDIA DXCache / `*.nvph`, `D3DSCache`, AMD DXCache,
//! and Intel shader caches).
//!
//! At startup drivers map multi-gigabyte shader cache files into the process
//! address space; `VirtualUnlock` on unlocked file-backed views releases clean
//! pages to the OS standby list without altering backing files, keeping soft
//! faults fast while reclaiming working-set pages on 16 GiB RAM systems.
//!
//! - `LARP_DRIVER_CACHE_TRIM`: steady scan interval in seconds (`0` disables,
//!   default [`DEFAULT_EVERY`] = 60). In default adaptive mode the first scan
//!   runs after [`INITIAL_DELAY_SECS`] (4 s) with [`BURST_EVERY_SECS`] (8 s)
//!   burst scans during the first [`BURST_WINDOW_SECS`] (75 s) of startup.
//! - `LARP_DRIVER_CACHE_PRESSURE_MB`: available physical RAM threshold in MiB
//!   below which previously trimmed views are trimmed again (`0` disables,
//!   default [`DEFAULT_LOW_MB`] = 6144).
//! - `LARP_DRIVER_CACHE_WARM`: `0` leaves the cache file to be mapped on
//!   demand instead of warm-mapping at startup ([`warm_at_startup`]).

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, Once};
use std::time::{Duration, Instant};

const INITIAL_DELAY_SECS: u64 = 4;
const BURST_EVERY_SECS: u64 = 8;
const BURST_WINDOW_SECS: u64 = 75;
const DEFAULT_EVERY: u64 = 60;
/// Scans after which newly discovered views are logged as mapped late.
const LOOKS: u32 = 5;
/// Available memory threshold under which views are re-trimmed, in MiB (3 GiB).
const DEFAULT_LOW_MB: u64 = 3072;
/// `VirtualUnlock` chunk size (4 MiB) to keep working-set lock hold times
/// hitch-free (`<= 2 ms` per slice) on 16 GiB RAM systems.
const PIECE: usize = 4 << 20;
const PAGE: usize = 4096;
const MIN_CACHE_REGION: usize = 1 << 20;

/// Seconds between steady-state scans, 0 for disabled.
fn every() -> u64 {
    std::env::var("LARP_DRIVER_CACHE_TRIM")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(DEFAULT_EVERY)
}

fn adaptive_mode() -> bool {
    std::env::var("LARP_DRIVER_CACHE_TRIM").is_err()
}

/// `LARP_DRIVER_CACHE_PRESSURE_MB`: available MiB under which every view is
/// trimmed again at each scan, 0 for never.
fn low_mb() -> u64 {
    std::env::var("LARP_DRIVER_CACHE_PRESSURE_MB")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(DEFAULT_LOW_MB)
}

/// Whether views should be trimmed again due to low available RAM.
fn short_of_memory(available: u64, low_mb: u64) -> bool {
    low_mb != 0 && available < (low_mb << 20)
}

/// Whether a mapped file path belongs to a GPU driver shader cache (NVIDIA
/// DXCache / `*.nvph`, Windows `D3DSCache`, AMD DXCache, Intel shader cache).
fn is_driver_cache(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".nvph")
        || lower.contains("\\nvidia\\dxcache\\")
        || lower.contains("\\nvidia\\perdriverversion\\dxcache\\")
        || lower.contains("\\d3dscache\\")
        || lower.contains("\\amd\\dxcache\\")
        || lower.contains("\\amd\\dx9cache\\")
        || lower.contains("\\aticache\\")
        || lower.contains("\\intel\\shadercache\\")
        || lower.contains("\\intel\\dxcache\\")
}

/// Computes next scan interval: 4 s initial, 8 s startup burst during the first
/// 75 s, steady `steady_secs` afterwards (avoiding 8 s working-set trim churn
/// during gameplay on 16 GiB RAM systems).
fn next_interval_secs(adaptive: bool, steady_secs: u64, elapsed_secs: u64, _low_ram: bool) -> u64 {
    if !adaptive {
        return steady_secs;
    }
    if elapsed_secs < BURST_WINDOW_SECS {
        BURST_EVERY_SECS
    } else {
        steady_secs
    }
}

/// Generation counter + condvar waking the trimmer thread immediately on [`trim_now`].
static WAKE: (Mutex<u64>, Condvar) = (Mutex::new(0), Condvar::new());
static STARTED_TRIM: AtomicBool = AtomicBool::new(false);
static LAST_MAPPED_MB: AtomicU64 = AtomicU64::new(0);

/// Last observed mapped driver shader-cache size in MiB.
pub(crate) fn last_mapped_mb() -> u64 {
    LAST_MAPPED_MB.load(Ordering::Relaxed)
}

fn wait_for_cycle(seen: &mut u64, timeout: Duration) {
    let guard = WAKE.0.lock().unwrap_or_else(|e| e.into_inner());
    let (guard, _) = WAKE
        .1
        .wait_timeout_while(guard, timeout, |g| *g == *seen)
        .unwrap_or_else(|e| e.into_inner());
    *seen = *guard;
}

/// Wakes the driver cache trimmer thread so it scans and trims cold shader
/// cache working-set pages immediately instead of waiting for the next scan.
/// Never blocks the caller.
pub(crate) fn trim_now() {
    if !STARTED_TRIM.load(Ordering::Acquire) {
        return;
    }
    let mut epoch = WAKE.0.lock().unwrap_or_else(|e| e.into_inner());
    *epoch = epoch.wrapping_add(1);
    WAKE.1.notify_all();
}

/// Starts the background trim thread once when `LARP_DRIVER_CACHE_TRIM != 0`.
pub(crate) fn second() {
    static STARTED: Once = Once::new();
    STARTED.call_once(|| {
        let every = every();
        if every == 0 {
            tracing::info!("driver shader cache: left in the working set (LARP_DRIVER_CACHE_TRIM=0)");
            return;
        }
        let adaptive = adaptive_mode();
        STARTED_TRIM.store(true, Ordering::Release);
        let _ = std::thread::Builder::new()
            .name("larp driver cache trim".into())
            .spawn(move || run(every, adaptive));
    });
}

fn run(every: u64, adaptive: bool) {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_IDLE,
    };
    // SAFETY: lowers only this background maintenance thread to IDLE priority.
    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_IDLE) };

    let low_mb = low_mb();
    let started = Instant::now();
    let mut done: Vec<usize> = Vec::new();
    let mut looks = 0u32;
    let mut wait_secs = if adaptive { INITIAL_DELAY_SECS } else { every };
    let mut pressure_trim_cooldown_until: Option<Instant> = None;
    let mut seen = *WAKE.0.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        wait_for_cycle(&mut seen, Duration::from_secs(wait_secs));
        // Never trim driver shader-cache working-set pages while PSO compiler
        // workers are actively reading from it (prevents driver cache lock stalls).
        if crate::pipeline::making_now() > 0 {
            wait_secs = if adaptive { BURST_EVERY_SECS } else { every };
            continue;
        }
        looks = looks.saturating_add(1);
        let found = find();
        let mapped_bytes: u64 = found.iter().map(|v| v.1 as u64).sum();
        LAST_MAPPED_MB.store(mapped_bytes >> 20, Ordering::Relaxed);
        done.retain(|base| found.iter().any(|v| v.0 == *base));

        let views = fresh(found.clone(), &done);
        let available = crate::host::available_physical_ram().unwrap_or(u64::MAX);
        let under_pressure = short_of_memory(available, low_mb);
        let cooldown_active = pressure_trim_cooldown_until
            .is_some_and(|until| Instant::now() < until);
        let (target_views, again) = if under_pressure && !done.is_empty() && !cooldown_active {
            (found, true)
        } else {
            (views, false)
        };
        if !target_views.is_empty() {
            let before = working_set();
            let mut interrupted = false;
            for &(base, len) in &target_views {
                if !take_out(base, len, Duration::from_millis(2)) {
                    interrupted = true;
                    break;
                }
                if !done.contains(&base) {
                    done.push(base);
                }
            }
            let after = working_set();
            let mb = |b: u64| b >> 20;
            let reclaimed_mb = mb(before.saturating_sub(after));
            if again && !interrupted && reclaimed_mb < 16 {
                pressure_trim_cooldown_until = Some(Instant::now() + Duration::from_secs(120));
                tracing::debug!(
                    reclaimed_mb,
                    "drivercache: <16 MiB reclaimed; backing off pressure trims for 120s"
                );
            }
            let total_mb = mb(target_views.iter().map(|v| v.1 as u64).sum());
            if again {
                tracing::info!(
                    "driver shader cache: {} MB available (under LARP_DRIVER_CACHE_PRESSURE_MB {low_mb}): {} views of {} MB trimmed again; working set {} -> {} MB",
                    mb(available),
                    target_views.len(),
                    total_mb,
                    mb(before),
                    mb(after),
                );
            } else {
                tracing::info!(
                    "driver shader cache: {} views of {} MB trimmed once{}; working set {} -> {} MB",
                    target_views.len(),
                    total_mb,
                    if looks > LOOKS { " (mapped late)" } else { "" },
                    mb(before),
                    mb(after),
                );
            }
        }
        wait_secs = next_interval_secs(adaptive, every, started.elapsed().as_secs(), under_pressure);
    }
}

/// The views of `found` whose base is not among those trimmed already.
fn fresh(found: Vec<(usize, usize)>, done: &[usize]) -> Vec<(usize, usize)> {
    found.into_iter().filter(|v| !done.contains(&v.0)).collect()
}

fn query_mbi(at: usize) -> Option<windows_sys::Win32::System::Memory::MEMORY_BASIC_INFORMATION> {
    use windows_sys::Win32::System::Memory::{MEMORY_BASIC_INFORMATION, VirtualQuery};
    // SAFETY: plain zeroed MBI filled in by `VirtualQuery`.
    let mut m: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: valid out pointer of exact struct size.
    (unsafe { VirtualQuery(at as *const c_void, &mut m, size_of_val(&m)) } != 0).then_some(m)
}

/// Jumps past contiguous regions sharing `alloc_base` in O(log N) `VirtualQuery`
/// calls so fragmented `MEM_PRIVATE` game arenas do not stall scanning.
fn skip_allocation(alloc_base: usize, from: usize) -> usize {
    let mut lo = from;
    let mut step = 64usize << 10;
    let mut hi: Option<usize> = None;
    while let Some(probe) = lo.checked_add(step) {
        if let Some(m) = query_mbi(probe)
            && m.AllocationBase as usize == alloc_base
        {
            lo = (m.BaseAddress as usize).saturating_add(m.RegionSize);
            step = step.saturating_mul(2).min(1usize << 30);
        } else {
            hi = Some(probe);
            break;
        }
    }
    let Some(mut hi) = hi else {
        return lo;
    };
    while lo < hi {
        let mid = lo + ((hi - lo) / 2);
        let aligned = mid & !(PAGE - 1);
        if aligned <= lo {
            if let Some(m) = query_mbi(lo)
                && m.AllocationBase as usize == alloc_base
            {
                lo = (m.BaseAddress as usize).saturating_add(m.RegionSize);
            }
            break;
        }
        if let Some(m) = query_mbi(aligned)
            && m.AllocationBase as usize == alloc_base
        {
            lo = (m.BaseAddress as usize).saturating_add(m.RegionSize);
        } else {
            hi = aligned;
        }
    }
    lo
}

/// Enumerates committed `MEM_MAPPED` views belonging to GPU driver shader caches.
fn find() -> Vec<(usize, usize)> {
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_MAPPED};
    use windows_sys::Win32::System::ProcessStatus::K32GetMappedFileNameW;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    let mut out: Vec<(usize, usize)> = Vec::new();
    let mut at = 0usize;
    let mut buf = [0u16; 512];
    let mut last_alloc: Option<(usize, bool)> = None;
    let mut steps = 0u32;
    let process = unsafe { GetCurrentProcess() };

    while let Some(m) = query_mbi(at) {
        let base = m.BaseAddress as usize;
        let mut next = base.checked_add(m.RegionSize);
        if m.Type == MEM_MAPPED {
            if m.State == MEM_COMMIT && m.RegionSize > 0 {
                let alloc = m.AllocationBase as usize;
                let matched = match last_alloc {
                    Some((prev_alloc, prev_match)) if prev_alloc == alloc => prev_match,
                    _ => {
                        // SAFETY: queries mapped filename for a live MEM_MAPPED region.
                        let chars = unsafe {
                            K32GetMappedFileNameW(
                                process,
                                m.BaseAddress,
                                buf.as_mut_ptr(),
                                buf.len() as u32,
                            )
                        } as usize;
                        let is_match = if chars > 0 {
                            let path = String::from_utf16_lossy(&buf[..chars.min(buf.len())]);
                            is_driver_cache(&path)
                        } else {
                            false
                        };
                        last_alloc = Some((alloc, is_match));
                        is_match
                    }
                };
                if matched {
                    if let Some(prev) = out.last_mut()
                        && prev.0.saturating_add(prev.1) == base
                    {
                        prev.1 = prev.1.saturating_add(m.RegionSize);
                    } else {
                        out.push((base, m.RegionSize));
                    }
                } else if alloc != 0 {
                    let end = skip_allocation(alloc, base.saturating_add(m.RegionSize));
                    if end > base {
                        next = Some(end);
                    }
                }
            }
        } else if !m.AllocationBase.is_null() {
            let end = skip_allocation(m.AllocationBase as usize, base.saturating_add(m.RegionSize));
            if end > base {
                next = Some(end);
            }
        }
        steps = steps.wrapping_add(1);
        if steps.is_multiple_of(128) {
            std::thread::sleep(Duration::from_millis(1));
        }
        match next {
            Some(n) if n > at => at = n,
            _ => break,
        }
    }
    out.retain(|&(_, len)| len >= MIN_CACHE_REGION);
    out
}

fn warm_enabled() -> bool {
    warm_word(std::env::var("LARP_DRIVER_CACHE_WARM").ok().as_deref())
}

/// On unless the switch says off.
fn warm_word(raw: Option<&str>) -> bool {
    !raw.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
}

fn needs_probe(views: &[(usize, usize)]) -> bool {
    !views.iter().any(|&(_, len)| len >= 1 << 30)
}

/// An internal, never dispatched PSO. Its literal changes on every launch
/// and survives optimization because the shader writes it to the UAV.
fn compile_probe() -> windows::core::Result<()> {
    use crate::host;
    use std::mem::ManuallyDrop;
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_COMPUTE_PIPELINE_STATE_DESC, D3D12_ROOT_PARAMETER_TYPE_UAV,
        D3D12_SHADER_BYTECODE, ID3D12PipelineState,
    };
    use windows::core::s;

    let device = &host::host().ok_or_else(windows::core::Error::empty)?.device;
    let literal = std::time::UNIX_EPOCH.elapsed().unwrap_or_default().as_millis() as u32;
    let source = format!(
        "RWByteAddressBuffer u : register(u0); [numthreads(1,1,1)] void main() {{ u.Store(0, {literal}u); }}"
    );
    let code = host::compile(&source, s!("main"), s!("cs_5_1"))?;
    let root_sig = host::root_signature_from_params(
        device,
        &[host::root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_UAV, 0)],
    )?;
    let p_root_signature = ManuallyDrop::new(Some(root_sig));
    let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
        pRootSignature: p_root_signature,
        CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
        ..Default::default()
    };
    // SAFETY: `device`, `pRootSignature`, and `CS` bytecode remain valid across the call.
    let _pso: ID3D12PipelineState = unsafe { device.CreateComputePipelineState(&desc) }?;
    Ok(())
}

/// Warm-maps the driver shader cache at startup if no >=1 GiB view is mapped yet,
/// preventing a multi-second lazy cache map freeze on the first in-world compile.
pub(crate) fn warm_at_startup() {
    static ONCE: Once = Once::new();
    if every() == 0 || !warm_enabled() {
        return;
    }
    ONCE.call_once(|| {
        let views = find();
        if !needs_probe(&views) {
            return;
        }
        let started = Instant::now();
        match compile_probe() {
            Ok(()) => tracing::info!(
                elapsed_ms = started.elapsed().as_millis(),
                "driver shader cache: startup probe warm-mapped DXCache"
            ),
            Err(err) => tracing::info!("driver shader cache: startup probe skipped: {err}"),
        }
        trim_now();
    });
}

/// Calls `VirtualUnlock` in [`PIECE`] (4 MiB) slices with `<= 2 ms` budget/pauses
/// so page faults on gameplay threads never wait on the working-set lock.
/// Returns `false` if interrupted early because shader compilation became busy.
fn take_out(base: usize, len: usize, pause: Duration) -> bool {
    use windows_sys::Win32::System::Memory::VirtualUnlock;

    let mut offset = 0usize;
    while offset < len {
        if crate::pipeline::making_now() > 0 {
            return false;
        }
        let chunk = (len - offset).min(PIECE);
        let slice_start = Instant::now();
        // SAFETY: VirtualUnlock on unlocked file-mapped views gently moves clean pages
        // to the standby list without failing or corrupting mapped data.
        unsafe { VirtualUnlock((base + offset) as *const c_void, chunk) };
        offset += chunk;
        if offset < len {
            let elapsed = slice_start.elapsed();
            let sleep_for = pause.max(elapsed).min(Duration::from_millis(4));
            if !sleep_for.is_zero() {
                std::thread::sleep(sleep_for);
            }
        }
    }
    true
}

/// Current process working set size in bytes.
fn working_set() -> u64 {
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    let mut c = PROCESS_MEMORY_COUNTERS {
        cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        ..Default::default()
    };
    // SAFETY: current process handle and properly sized output struct.
    if unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) } != 0 {
        c.WorkingSetSize as u64
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_view_is_taken_out_once() {
        let found = vec![(0x1000_0000, 8 << 30), (0x9000_0000, 2 << 30)];
        assert_eq!(fresh(found.clone(), &[]), found);
        assert_eq!(
            fresh(found.clone(), &[0x1000_0000]),
            vec![(0x9000_0000, 2 << 30)]
        );
        assert!(fresh(found, &[0x1000_0000, 0x9000_0000]).is_empty());
    }

    #[test]
    fn views_are_taken_out_again_only_when_short() {
        assert!(short_of_memory(2 << 30, DEFAULT_LOW_MB));
        assert!(!short_of_memory(4 << 30, DEFAULT_LOW_MB));
        assert!(!short_of_memory(0, 0));
    }

    #[test]
    fn names_multi_vendor_driver_caches() {
        assert!(is_driver_cache(
            r"\Device\HarddiskVolume3\Users\player\AppData\Local\NVIDIA\DXCache\a0b1c2d3.nvph"
        ));
        assert!(is_driver_cache(
            r"\Device\HarddiskVolume3\Users\player\AppData\LocalLow\NVIDIA\PerDriverVersion\DXCache\a0b1c2d3.bin"
        ));
        assert!(is_driver_cache(
            r"\Device\HarddiskVolume3\Users\player\AppData\Local\D3DSCache\31ef\cache.bin"
        ));
        assert!(is_driver_cache(
            r"\Device\HarddiskVolume3\Users\player\AppData\Local\AMD\DxCache\01234567.bin"
        ));
        assert!(is_driver_cache(
            r"\Device\HarddiskVolume3\Users\player\AppData\Local\Intel\ShaderCache\abcd.bin"
        ));
        assert!(!is_driver_cache(r"\Device\HarddiskVolume3\Windows\System32\d3d12.dll"));
        assert!(!is_driver_cache(r"\Device\HarddiskVolume3\Users\player\AppData\Local\NVIDIA\GLCache\foo.bin"));
    }

    #[test]
    fn adaptive_schedule_bursts_at_startup_and_settles_in_gameplay() {
        assert_eq!(INITIAL_DELAY_SECS, 4);
        assert_eq!(PIECE, 4 << 20);
        assert_eq!(next_interval_secs(true, 60, 10, false), BURST_EVERY_SECS);
        assert_eq!(next_interval_secs(true, 60, 80, false), 60);
        assert_eq!(next_interval_secs(true, 60, 80, true), 60);
        assert_eq!(next_interval_secs(false, 30, 10, true), 30);
    }

    #[test]
    fn trim_now_wakes_wait_cycle_without_waiting_full_interval() {
        STARTED_TRIM.store(true, Ordering::Release);
        let mut seen = *WAKE.0.lock().unwrap_or_else(|e| e.into_inner());
        trim_now();
        let began = Instant::now();
        wait_for_cycle(&mut seen, Duration::from_secs(10));
        assert!(began.elapsed() < Duration::from_secs(2), "trim_now did not wake waiter immediately");
    }

    #[test]
    fn the_cache_is_mapped_at_startup_unless_switched_off() {
        assert!(warm_word(None) && warm_word(Some("")) && warm_word(Some("1")));
        for off in ["0", " Off ", "false", "no"] {
            assert!(!warm_word(Some(off)), "{off}");
        }
    }

    #[test]
    fn needs_probe_only_when_no_gigabyte_view_is_mapped() {
        assert!(needs_probe(&[]));
        assert!(needs_probe(&[(0x1000, 16 << 20)]));
        assert!(!needs_probe(&[(0x1000, 1 << 30)]));
    }
}
