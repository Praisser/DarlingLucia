//! System commit-limit pressure monitoring with hysteresis.
//!
//! Windows charges D3D12 allocations against system commit charge alongside
//! host RAM. This module polls live commit headroom and growable page-file
//! headroom every [`POLL_EVERY`] and publishes a single [`PressureTier`] that
//! caches (such as kept mip textures in `crate::mips`) read with one atomic
//! load:
//! - [`PressureTier::Normal`]: normal ceilings.
//! - [`PressureTier::Tight`]: `< 3 GiB` headroom (recovers at `5 GiB`) — kept
//!   mip ceiling halved.
//! - [`PressureTier::Critical`]: `< 1.5 GiB` growable headroom (recovers to
//!   `Tight` at `2.5 GiB`) — kept mip ceiling dropped to `0`.
//!
//! Off under Wine unless explicitly enabled via `LARP_COMMIT_PRESSURE=1`.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering::Relaxed};
use std::time::Duration;

/// Polling cadence for commit headroom sampling.
pub(crate) const POLL_EVERY: Duration = Duration::from_secs(5);

const GIB: u64 = 1 << 30;
const MIB: u64 = 1 << 20;

const TIGHT_BELOW: u64 = 3 * GIB;
const TIGHT_UNTIL: u64 = 5 * GIB;
const CRITICAL_BELOW: u64 = 3 * GIB / 2;
const CRITICAL_UNTIL: u64 = 5 * GIB / 2;
const LIVE_COUNTS_BELOW: u64 = 8 * GIB;
const LIVE_COUNTS_UNTIL: u64 = 10 * GIB;

/// System commit pressure tier.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum PressureTier {
    /// Ample commit headroom.
    Normal = 0,
    /// Tight commit headroom: halve kept mip ceiling.
    Tight = 1,
    /// Critical commit headroom: drop kept mip ceiling to zero.
    Critical = 2,
}

impl PressureTier {
    fn summary(self) -> &'static str {
        match self {
            PressureTier::Normal => "kept mip textures back to normal ceiling",
            PressureTier::Tight => "kept mip textures held to half ceiling",
            PressureTier::Critical => "no mip textures kept",
        }
    }
}

static LEVEL: AtomicU8 = AtomicU8::new(PressureTier::Normal as u8);
static WARNED: AtomicU8 = AtomicU8::new(0);

/// Current commit pressure tier (single relaxed atomic load).
pub(crate) fn tier() -> PressureTier {
    match LEVEL.load(Relaxed) {
        1 => PressureTier::Tight,
        2 => PressureTier::Critical,
        _ => PressureTier::Normal,
    }
}

/// Transition function with hysteresis for `live` commit room and `room`
/// including growable page-file capacity.
fn after(was: PressureTier, live: u64, room: u64) -> PressureTier {
    let by_room = if room < CRITICAL_BELOW || (was == PressureTier::Critical && room < CRITICAL_UNTIL) {
        PressureTier::Critical
    } else if room < TIGHT_BELOW || (was != PressureTier::Normal && room < TIGHT_UNTIL) {
        PressureTier::Tight
    } else {
        PressureTier::Normal
    };
    let (live_below, room_below) = match was {
        PressureTier::Normal => (TIGHT_BELOW, LIVE_COUNTS_BELOW),
        _ => (TIGHT_UNTIL, LIVE_COUNTS_UNTIL),
    };
    if by_room == PressureTier::Normal && live < live_below && room < room_below {
        PressureTier::Tight
    } else {
        by_room
    }
}

fn parse_asked(raw: Option<&str>) -> Option<bool> {
    match raw?.trim().to_ascii_lowercase().as_str() {
        "1" | "on" | "true" | "yes" => Some(true),
        "0" | "off" | "false" | "no" => Some(false),
        _ => None,
    }
}

fn enabled_for(asked: Option<bool>, wine: bool) -> bool {
    asked.unwrap_or(!wine)
}

/// Whether commit-pressure polling is enabled (`LARP_COMMIT_PRESSURE`, default
/// ON on native Windows, OFF under Wine).
pub(crate) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let asked = parse_asked(std::env::var("LARP_COMMIT_PRESSURE").ok().as_deref());
        let wine = crate::host::on_wine();
        let on = enabled_for(asked, wine);
        if asked.is_some() || wine {
            tracing::info!(
                on,
                wine,
                "commit pressure: {}",
                if asked.is_some() {
                    "configured via LARP_COMMIT_PRESSURE"
                } else {
                    "disabled under Wine"
                }
            );
        }
        on
    })
}

/// Polls Windows live and growable commit headroom and updates [`tier`].
pub(crate) fn poll() {
    if !enabled() {
        return;
    }
    let Some((used, limit, ceiling)) = sample_commit() else {
        return;
    };
    note(used, limit, ceiling);
}

/// Records a commit sample `(used, limit, ceiling)` in bytes and updates [`tier`].
pub(crate) fn note(used: u64, limit: u64, ceiling: u64) {
    let live = limit.saturating_sub(used);
    let room = ceiling.max(limit).saturating_sub(used);
    let was = tier();
    let now = after(was, live, room);
    if now == was {
        return;
    }
    LEVEL.store(now as u8, Relaxed);
    let bit = 1u8 << (now as u8);
    let first = now > was && (WARNED.fetch_or(bit, Relaxed) & bit) == 0;
    let (used_mb, limit_mb, live_mb, room_mb) = (used >> 20, limit >> 20, live >> 20, room >> 20);
    if first {
        tracing::warn!(
            used_mb,
            limit_mb,
            live_mb,
            room_mb,
            "commit pressure: {was:?} -> {now:?}, Windows commit headroom is low: {} (said once per tier)",
            now.summary()
        );
    } else {
        tracing::info!(
            used_mb,
            limit_mb,
            live_mb,
            room_mb,
            "commit pressure: {was:?} -> {now:?}: {}",
            now.summary()
        );
    }
}

/// Reads `(commit_used, commit_limit, growable_commit_ceiling)` in bytes.
fn sample_commit() -> Option<(u64, u64, u64)> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut mem = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: `dwLength` matches `MEMORYSTATUSEX`.
    if unsafe { GlobalMemoryStatusEx(&mut mem) } == 0 {
        return None;
    }
    let limit = mem.ullTotalPageFile;
    let used = limit.saturating_sub(mem.ullAvailPageFile);
    let growth = pagefile_max_bytes(mem.ullTotalPhys).unwrap_or(0);
    let ceiling = mem.ullTotalPhys.saturating_add(growth).max(limit);
    Some((used, limit, ceiling))
}

/// Estimates maximum configured or system-managed page-file bytes from the
/// registry `PagingFiles` multi-string value and free disk space on each drive.
fn pagefile_max_bytes(total_phys: u64) -> Option<u64> {
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_LOCAL_MACHINE, KEY_READ, REG_MULTI_SZ, RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
    };

    let subkey: Vec<u16> =
        "SYSTEM\\CurrentControlSet\\Control\\Session Manager\\Memory Management\0"
            .encode_utf16()
            .collect();
    let value_name: Vec<u16> = "PagingFiles\0".encode_utf16().collect();
    let mut key: HKEY = std::ptr::null_mut();
    // SAFETY: NUL-terminated wide key name and valid out handle.
    if unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, subkey.as_ptr(), 0, KEY_READ, &mut key) } != 0 {
        return None;
    }
    let mut reg_type = 0u32;
    let mut bytes = 0u32;
    // SAFETY: queries required buffer size for `PagingFiles`.
    let rc = unsafe {
        RegQueryValueExW(
            key,
            value_name.as_ptr(),
            std::ptr::null(),
            &mut reg_type,
            std::ptr::null_mut(),
            &mut bytes,
        )
    };
    if rc != 0 || reg_type != REG_MULTI_SZ || bytes < 2 {
        // SAFETY: closes handle opened above.
        unsafe { RegCloseKey(key) };
        return None;
    }
    let mut buf = vec![0u16; (bytes as usize).div_ceil(2)];
    // SAFETY: buffer holds at least `bytes` bytes.
    let rc = unsafe {
        RegQueryValueExW(
            key,
            value_name.as_ptr(),
            std::ptr::null(),
            &mut reg_type,
            buf.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    // SAFETY: closes handle opened above.
    unsafe { RegCloseKey(key) };
    if rc != 0 {
        return None;
    }
    let mut total_max = 0u64;
    for entry in buf.split(|&c| c == 0) {
        if entry.is_empty() {
            continue;
        }
        let line = String::from_utf16_lossy(entry);
        let mut parts = line.split_whitespace();
        let Some(path) = parts.next() else { continue };
        let initial_mb = parts.next().and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
        let max_mb = parts.next().and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
        let drive_free = drive_free_bytes(path).unwrap_or(0);
        if initial_mb == 0 && max_mb == 0 {
            // System-managed pagefile: Windows caps around 3x RAM (or 4 GiB min)
            // bounded by available volume free space.
            let sys_cap = total_phys.saturating_mul(3).max(4 * GIB);
            total_max = total_max.saturating_add(sys_cap.min(drive_free));
        } else {
            let cap = max_mb.max(initial_mb).saturating_mul(MIB);
            let bounded = if drive_free > 0 { cap.min(drive_free.saturating_add(initial_mb.saturating_mul(MIB))) } else { cap };
            total_max = total_max.saturating_add(bounded);
        }
    }
    Some(total_max)
}

fn drive_free_bytes(pagefile_path: &str) -> Option<u64> {
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let bytes = pagefile_path.as_bytes();
    let root = if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        format!("{}:\\\0", bytes[0] as char)
    } else if bytes.starts_with(b"?:") {
        std::env::var("SystemDrive")
            .ok()
            .map(|d| format!("{d}\\\0"))
            .unwrap_or_else(|| "C:\\\0".to_owned())
    } else {
        return None;
    };
    let wide: Vec<u16> = root.encode_utf16().collect();
    let mut avail = 0u64;
    // SAFETY: NUL-terminated drive root and valid output pointer.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut avail,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(avail)
}

#[cfg(test)]
mod tests {
    use super::PressureTier::{Critical, Normal, Tight};
    use super::{after, enabled_for, parse_asked};

    const GIB: u64 = 1 << 30;
    const MIB: u64 = 1 << 20;

    #[test]
    fn tight_under_3gib_and_critical_under_1_5gib() {
        let fixed = |was, room| after(was, room, room);
        assert_eq!(fixed(Normal, 20 * GIB), Normal);
        assert_eq!(fixed(Normal, 3 * GIB), Normal);
        assert_eq!(fixed(Normal, 3 * GIB - 1), Tight);
        assert_eq!(fixed(Normal, 1536 * MIB), Tight);
        assert_eq!(fixed(Normal, 1536 * MIB - 1), Critical);
        assert_eq!(fixed(Normal, 0), Critical);
    }

    #[test]
    fn hysteresis_prevents_oscillation_across_thresholds() {
        let fixed = |was, room| after(was, room, room);
        assert_eq!(fixed(Tight, 4 * GIB), Tight);
        assert_eq!(fixed(Tight, 5 * GIB - 1), Tight);
        assert_eq!(fixed(Tight, 5 * GIB), Normal);
        assert_eq!(fixed(Critical, 2 * GIB), Critical);
        assert_eq!(fixed(Critical, 2560 * MIB - 1), Critical);
        assert_eq!(fixed(Critical, 2560 * MIB), Tight);
        assert_eq!(fixed(Critical, 5 * GIB), Normal);
        assert_eq!(fixed(Tight, GIB), Critical);
    }

    #[test]
    fn growable_pagefile_prevents_false_critical() {
        assert_eq!(after(Normal, 0, 9 * GIB), Normal);
        assert_eq!(after(Tight, 0, 9 * GIB), Tight);
        assert_eq!(after(Tight, 0, 10 * GIB), Normal);
        assert_eq!(after(Normal, 2 * GIB, 6 * GIB), Tight);
        assert_eq!(after(Normal, 0, 2 * GIB), Tight);
        assert_eq!(after(Critical, 0, 4 * GIB), Tight);
        assert_eq!(after(Tight, 5 * GIB, 6 * GIB), Normal);
        assert_eq!(after(Normal, 0, GIB), Critical);
    }

    #[test]
    fn enabled_defaults_on_windows_and_off_under_wine() {
        assert!(enabled_for(None, false));
        assert!(!enabled_for(None, true));
        assert!(!enabled_for(Some(false), false));
        assert!(enabled_for(Some(true), true));
        assert_eq!(parse_asked(Some("1")), Some(true));
        assert_eq!(parse_asked(Some("off")), Some(false));
        assert_eq!(parse_asked(None), None);
    }
}
