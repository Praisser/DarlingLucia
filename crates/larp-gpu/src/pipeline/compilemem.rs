//! Commit-charge and physical-RAM guard for cold host pipeline compilation.
//!
//! Cold DXIL/SPIR-V driver compilation can transiently allocate hundreds of
//! megabytes of private commit per worker thread. On machines with tight RAM
//! or fixed pagefiles, launching another cold compile near the Windows commit
//! limit triggers driver allocation failures or system-wide OOM.
//!
//! This module samples Windows commit headroom (accounting for growable
//! pagefiles when `LARP_COMMIT_GROWTH` is enabled), available physical RAM,
//! and an exponential moving estimate of per-compile private-bytes spikes.
//! Background `larp-pipelines-*` workers defer cold compiles when headroom
//! would drop below `LARP_COMMIT_FLOOR_MB` (default 4096 MiB) or
//! `LARP_MEMORY_FLOOR_MB` (default 1024 MiB), without permanently failing the
//! pipeline. On-demand title threads and bypassed draw-requested compiles are
//! never refused.

use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

const MIB: u64 = 1 << 20;
const DEFAULT_COMMIT_FLOOR_MB: u64 = 4096;
const DEFAULT_MEMORY_FLOOR_MB: u64 = 1024;
/// Initial conservative spike estimate per concurrent cold compile (256 MiB).
const INITIAL_ESTIMATE_BYTES: u64 = 256 * MIB;
const MIN_ESTIMATE_BYTES: u64 = 32 * MIB;
const MAX_ESTIMATE_BYTES: u64 = 2048 * MIB;

thread_local! {
    /// Set when `begin()` defers a cold compile on this thread; cleared by
    /// `take_deferred()` at the pipeline worker boundary.
    static DEFERRED: Cell<bool> = const { Cell::new(false) };
    /// Nesting counter for `with_bypass()` so draw-requested compiles proceed.
    static BYPASS: Cell<u32> = const { Cell::new(0) };
}

static DEFERRED_COUNT: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Floors {
    pub(crate) commit_floor: u64,
    pub(crate) ram_floor: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Figures {
    pub(crate) commit_free: u64,
    pub(crate) commit_limit: u64,
    pub(crate) phys_free: u64,
    pub(crate) pagefile_growth: u64,
    pub(crate) process_private: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    Allow,
    Defer(&'static str),
}

struct Estimator {
    /// Smoothed per-compile private-bytes peak delta.
    per_compile: u64,
    /// Number of cold compiles currently in flight across workers.
    in_flight: usize,
    /// How many times deferral has been logged.
    logged: u64,
}

impl Estimator {
    const fn new() -> Self {
        Self {
            per_compile: INITIAL_ESTIMATE_BYTES,
            in_flight: 0,
            logged: 0,
        }
    }

    fn projected(&self) -> u64 {
        let active = (self.in_flight as u64).saturating_add(1);
        self.per_compile.saturating_mul(active)
    }

    fn observe(&mut self, delta: u64) {
        let clamped = delta.clamp(MIN_ESTIMATE_BYTES, MAX_ESTIMATE_BYTES);
        // Fast attack, slow decay EWMA so sudden heavy shaders raise the guard immediately.
        if clamped > self.per_compile {
            self.per_compile = (self.per_compile / 2).saturating_add(clamped / 2);
        } else {
            self.per_compile = (self.per_compile * 7 / 8).saturating_add(clamped / 8);
        }
    }
}

static STATE: Mutex<Estimator> = Mutex::new(Estimator::new());

fn switch_enabled(name: &str) -> bool {
    match std::env::var(name) {
        Ok(v) => {
            let v = v.trim();
            !(v == "0"
                || v.eq_ignore_ascii_case("off")
                || v.eq_ignore_ascii_case("false")
                || v.eq_ignore_ascii_case("no"))
        }
        Err(_) => true,
    }
}

fn opt_in_enabled(name: &str) -> bool {
    match std::env::var(name) {
        Ok(v) => {
            let v = v.trim();
            v == "1"
                || v.eq_ignore_ascii_case("on")
                || v.eq_ignore_ascii_case("true")
                || v.eq_ignore_ascii_case("yes")
        }
        Err(_) => false,
    }
}

/// Off by default (`LARP_COMPILE_MEMORY=1` opts in): `pipeline::make` already
/// throttles worker concurrency cleanly under memory pressure without failing
/// background `Create*PipelineState` calls with synthetic `E_OUTOFMEMORY`.
fn guard_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| opt_in_enabled("LARP_COMPILE_MEMORY"))
}

fn commit_growth_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| switch_enabled("LARP_COMMIT_GROWTH"))
}

fn parse_mb(name: &str, default_mb: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(default_mb)
        .saturating_mul(MIB)
}

fn floors() -> Floors {
    static FLOORS: OnceLock<Floors> = OnceLock::new();
    *FLOORS.get_or_init(|| Floors {
        commit_floor: parse_mb("LARP_COMMIT_FLOOR_MB", DEFAULT_COMMIT_FLOOR_MB),
        ram_floor: parse_mb("LARP_MEMORY_FLOOR_MB", DEFAULT_MEMORY_FLOOR_MB),
    })
}

/// Pure policy evaluation for unit testing and runtime gating.
pub(crate) fn evaluate(figures: Figures, floors: Floors, projected: u64) -> Verdict {
    if floors.commit_floor > 0 {
        let effective_commit = figures.commit_free.saturating_add(figures.pagefile_growth);
        if effective_commit.saturating_sub(projected) < floors.commit_floor {
            return Verdict::Defer("commit headroom below floor");
        }
    }
    if floors.ram_floor > 0 && figures.phys_free.saturating_sub(projected) < floors.ram_floor {
        return Verdict::Defer("physical RAM below floor");
    }
    Verdict::Allow
}

fn is_pipeline_worker() -> bool {
    std::thread::current()
        .name()
        .is_some_and(|n| n.starts_with("larp-pipelines-"))
}

/// Runs `f` with compile-memory deferral temporarily bypassed (used when a
/// draw or dispatch actively requires the pipeline).
pub(crate) fn with_bypass<R>(f: impl FnOnce() -> R) -> R {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            BYPASS.with(|b| b.set(b.get().saturating_sub(1)));
        }
    }
    BYPASS.with(|b| b.set(b.get().saturating_add(1)));
    let _reset = Reset;
    f()
}

/// Returns and clears whether a cold compile on this thread was deferred.
pub(crate) fn take_deferred() -> bool {
    DEFERRED.with(|d| d.replace(false))
}

/// Returns the error code used when a background cold compile is deferred.
pub(crate) fn refusal() -> windows::core::Error {
    DEFERRED.with(|d| d.set(true));
    windows::core::Error::from(windows::Win32::Foundation::E_OUTOFMEMORY)
}

/// RAII guard for an admitted cold pipeline compilation.
pub(crate) struct Permit {
    tracked: bool,
    start_private: u64,
}

impl Drop for Permit {
    fn drop(&mut self) {
        if !self.tracked {
            return;
        }
        let end_private = process_private_bytes();
        let delta = end_private.saturating_sub(self.start_private);
        let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
        state.in_flight = state.in_flight.saturating_sub(1);
        if delta > 0 {
            state.observe(delta);
        }
    }
}

/// Attempts to acquire compile-memory headroom before a cold `Create*PipelineState`.
/// Returns `None` if a background worker should defer this compile; the caller
/// converts `None` via [`refusal()`].
pub(crate) fn begin(name: &str) -> Option<Permit> {
    if !guard_enabled() || !is_pipeline_worker() || BYPASS.with(|b| b.get() > 0) {
        return Some(Permit {
            tracked: false,
            start_private: 0,
        });
    }
    let Some(figures) = sample_figures() else {
        return Some(Permit {
            tracked: false,
            start_private: 0,
        });
    };
    let fl = floors();
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let projected = state.projected();
    match evaluate(figures, fl, projected) {
        Verdict::Allow => {
            state.in_flight = state.in_flight.saturating_add(1);
            Some(Permit {
                tracked: true,
                start_private: figures.process_private,
            })
        }
        Verdict::Defer(reason) => {
            let n = DEFERRED_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
            state.logged += 1;
            let should_log = state.logged <= 4 || state.logged.is_power_of_two();
            let in_flight = state.in_flight;
            drop(state);
            DEFERRED.with(|d| d.set(true));
            if should_log {
                tracing::warn!(
                    pipeline = name,
                    reason,
                    deferred = n,
                    in_flight,
                    commit_free_mb = figures.commit_free / MIB,
                    commit_growth_mb = figures.pagefile_growth / MIB,
                    phys_free_mb = figures.phys_free / MIB,
                    projected_mb = projected / MIB,
                    commit_floor_mb = fl.commit_floor / MIB,
                    ram_floor_mb = fl.ram_floor / MIB,
                    "compile memory guard: deferring background cold pipeline compile"
                );
            }
            None
        }
    }
}

#[cfg(windows)]
fn process_private_bytes() -> u64 {
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    // SAFETY: zero-initialized Win32 struct with `cb` set to exact size.
    let mut counters: PROCESS_MEMORY_COUNTERS_EX = unsafe { std::mem::zeroed() };
    counters.cb = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
    let ok = unsafe {
        K32GetProcessMemoryInfo(
            GetCurrentProcess(),
            (&raw mut counters).cast::<PROCESS_MEMORY_COUNTERS>(),
            counters.cb,
        )
    };
    if ok != 0 {
        counters.PrivateUsage as u64
    } else {
        0
    }
}

#[cfg(not(windows))]
fn process_private_bytes() -> u64 {
    0
}

/// Parses Windows `PagingFiles` (`REG_MULTI_SZ`) lines of the form
/// `"C:\pagefile.sys <min_mb> <max_mb>"` (where `0 0` indicates system-managed).
fn parse_paging_files(words: &[u16]) -> Vec<(String, u64, u64)> {
    let mut out = Vec::new();
    for slice in words.split(|&w| w == 0) {
        if slice.is_empty() {
            continue;
        }
        let line = String::from_utf16_lossy(slice);
        let mut parts = line.split_whitespace();
        let Some(path) = parts.next() else {
            continue;
        };
        let min_mb = parts.next().and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
        let max_mb = parts.next().and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
        out.push((path.to_owned(), min_mb, max_mb));
    }
    out
}

/// Computes potential pagefile expansion headroom from parsed `PagingFiles` entries
/// and per-volume free space.
fn estimate_pagefile_growth(
    entries: &[(String, u64, u64)],
    total_phys: u64,
    commit_limit: u64,
    mut free_space_for: impl FnMut(&str) -> Option<u64>,
) -> u64 {
    let current_pagefile = commit_limit.saturating_sub(total_phys);
    let mut max_total_pagefile = 0u64;
    for (path, min_mb, max_mb) in entries {
        let Some(free_disk) = free_space_for(path) else {
            continue;
        };
        // Leave a 2 GiB safety margin on the volume hosting the pagefile.
        let usable_disk = free_disk.saturating_sub(2048 * MIB);
        let cap = if *min_mb == 0 && *max_mb == 0 {
            // System-managed pagefile can grow up to roughly 3x RAM (bounded by disk).
            let sys_cap = total_phys.saturating_mul(3).max(4096 * MIB);
            sys_cap.min(current_pagefile.saturating_add(usable_disk))
        } else {
            let fixed_max = (*max_mb).max(*min_mb).saturating_mul(MIB);
            fixed_max.min(current_pagefile.saturating_add(usable_disk))
        };
        max_total_pagefile = max_total_pagefile.saturating_add(cap);
    }
    max_total_pagefile.saturating_sub(current_pagefile)
}

#[cfg(windows)]
fn pagefile_growth_bytes(total_phys: u64, commit_limit: u64) -> u64 {
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    use windows_sys::Win32::System::Registry::{
        HKEY_LOCAL_MACHINE, RRF_RT_REG_MULTI_SZ, RegGetValueW,
    };

    if !commit_growth_enabled() {
        return 0;
    }

    static ENTRIES: OnceLock<Vec<(String, u64, u64)>> = OnceLock::new();
    let entries = ENTRIES.get_or_init(|| {
        let subkey: Vec<u16> = "SYSTEM\\CurrentControlSet\\Control\\Session Manager\\Memory Management"
            .encode_utf16()
            .chain([0])
            .collect();
        let value: Vec<u16> = "PagingFiles".encode_utf16().chain([0]).collect();
        let mut bytes: u32 = 0;
        let status = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                subkey.as_ptr(),
                value.as_ptr(),
                RRF_RT_REG_MULTI_SZ,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut bytes,
            )
        };
        if status != 0 || bytes < 2 {
            return Vec::new();
        }
        let mut buf = vec![0u16; (bytes as usize).div_ceil(2)];
        let mut out_bytes = (buf.len() * 2) as u32;
        let status = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                subkey.as_ptr(),
                value.as_ptr(),
                RRF_RT_REG_MULTI_SZ,
                std::ptr::null_mut(),
                buf.as_mut_ptr().cast(),
                &mut out_bytes,
            )
        };
        if status != 0 {
            return Vec::new();
        }
        let words = (out_bytes as usize) / 2;
        parse_paging_files(&buf[..words.min(buf.len())])
    });

    if entries.is_empty() {
        return 0;
    }

    estimate_pagefile_growth(entries, total_phys, commit_limit, |path| {
        let root = if path.len() >= 3 && path.as_bytes()[1] == b':' {
            format!("{}\\", &path[..2])
        } else {
            return None;
        };
        let wide: Vec<u16> = root.encode_utf16().chain([0]).collect();
        let mut free_avail = 0u64;
        let mut total = 0u64;
        let mut total_free = 0u64;
        let ok = unsafe {
            GetDiskFreeSpaceExW(
                wide.as_ptr(),
                &mut free_avail,
                &mut total,
                &mut total_free,
            )
        };
        (ok != 0).then_some(free_avail)
    })
}

#[cfg(windows)]
fn sample_figures() -> Option<Figures> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

    // SAFETY: zero-initialized Win32 struct with `dwLength` set to exact size.
    let mut mem: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    mem.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
    if unsafe { GlobalMemoryStatusEx(&mut mem) } == 0 {
        return None;
    }
    let growth = pagefile_growth_bytes(mem.ullTotalPhys, mem.ullTotalPageFile);
    Some(Figures {
        commit_free: mem.ullAvailPageFile,
        commit_limit: mem.ullTotalPageFile,
        phys_free: mem.ullAvailPhys,
        pagefile_growth: growth,
        process_private: process_private_bytes(),
    })
}

#[cfg(not(windows))]
fn sample_figures() -> Option<Figures> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evaluate_respects_commit_growth_and_ram_floors() {
        let floors = Floors {
            commit_floor: 4096 * MIB,
            ram_floor: 1024 * MIB,
        };
        // Low raw commit but growable pagefile gives enough headroom -> allow.
        let growable = Figures {
            commit_free: 2048 * MIB,
            commit_limit: 32768 * MIB,
            phys_free: 4096 * MIB,
            pagefile_growth: 4096 * MIB,
            process_private: 2048 * MIB,
        };
        assert_eq!(evaluate(growable, floors, 512 * MIB), Verdict::Allow);

        // Without growth, commit drops below floor -> defer.
        let tight_commit = Figures {
            pagefile_growth: 0,
            ..growable
        };
        assert!(matches!(
            evaluate(tight_commit, floors, 512 * MIB),
            Verdict::Defer(_)
        ));

        // Healthy commit but physical RAM below floor -> defer.
        let tight_ram = Figures {
            phys_free: 1200 * MIB,
            ..growable
        };
        assert!(matches!(
            evaluate(tight_ram, floors, 512 * MIB),
            Verdict::Defer(_)
        ));
    }

    #[test]
    fn parse_and_estimate_system_and_fixed_pagefiles() {
        let raw: Vec<u16> = "C:\\pagefile.sys 0 0\0D:\\pagefile.sys 4096 16384\0\0"
            .encode_utf16()
            .collect();
        let parsed = parse_paging_files(&raw);
        assert_eq!(
            parsed,
            vec![
                ("C:\\pagefile.sys".to_owned(), 0, 0),
                ("D:\\pagefile.sys".to_owned(), 4096, 16384),
            ]
        );

        let total_phys = 16384 * MIB;
        let commit_limit = 20480 * MIB; // 4 GiB current pagefile
        let growth = estimate_pagefile_growth(
            &parsed[..1],
            total_phys,
            commit_limit,
            |_| Some(20480 * MIB), // 20 GiB free -> 18 GiB usable
        );
        assert_eq!(growth, 18432 * MIB);
    }

    #[test]
    fn estimator_tracks_peaks_and_decays_slowly() {
        let mut est = Estimator::new();
        let initial = est.per_compile;
        est.observe(1024 * MIB);
        assert!(est.per_compile > initial);
        let after_spike = est.per_compile;
        est.observe(MIN_ESTIMATE_BYTES);
        assert!(est.per_compile < after_spike);
        assert!(est.per_compile > MIN_ESTIMATE_BYTES);
    }
}
