//! Pins D3D12 driver background compiler threads (`"D3D Background Thread"`)
//! to efficiency cores (`bg_mask`) or the trailing logical cores at EcoQoS
//! (`ThreadPowerThrottling` execution speed) and `THREAD_PRIORITY_LOWEST`.
//!
//! Leaving D3D12 background shader recompilation enabled lets the driver
//! optimize hot PSOs in the background while keeping those threads off the
//! frame-critical cores. Controlled by `LARP_DRIVER_THREADS_ASIDE` (default on;
//! `0`/`off`/`false`/`no` disables). Skipped on Wine.

use std::sync::atomic::{AtomicUsize, Ordering};

static BG_MASK: AtomicUsize = AtomicUsize::new(0);

pub fn set_bg_mask(mask: usize) {
    BG_MASK.store(mask, Ordering::Release);
}

pub(crate) fn bg_mask() -> usize {
    BG_MASK.load(Ordering::Acquire)
}

/// Whether `LARP_DRIVER_THREADS_ASIDE` is enabled (default true).
fn enabled() -> bool {
    match std::env::var("LARP_DRIVER_THREADS_ASIDE") {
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

/// Computes the affinity mask to park D3D driver background threads on.
/// Prefers `hint` (e.g. hybrid E-cores) intersected with `allowed`; otherwise
/// picks the last logical cores on CPUs with at least 8 logical processors.
fn aside_mask(allowed: usize, hint: usize) -> usize {
    let preferred = allowed & hint;
    if preferred != 0 {
        return preferred;
    }
    let of = allowed.count_ones() as usize;
    if of < 8 {
        return 0;
    }
    let want = if of >= 12 {
        (of / 8).next_multiple_of(2).max(2)
    } else {
        2
    };
    let mut mask = 0usize;
    let mut picked = 0usize;
    for bit in (0..usize::BITS as usize).rev() {
        let flag = 1usize << bit;
        if allowed & flag != 0 {
            mask |= flag;
            picked += 1;
            if picked >= want {
                break;
            }
        }
    }
    mask
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) fn sweep_and_pin() {
    use std::collections::HashSet;
    use std::ffi::c_void;
    use std::sync::Mutex;
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE, LocalFree};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetCurrentProcessId, GetProcessAffinityMask, OpenThread,
        SetThreadAffinityMask, SetThreadPriority, THREAD_PRIORITY_LOWEST,
        THREAD_QUERY_LIMITED_INFORMATION, THREAD_SET_INFORMATION,
    };

    const THREAD_POWER_THROTTLING: i32 = 1;
    const THREAD_POWER_THROTTLING_CURRENT_VERSION: u32 = 1;
    const THREAD_POWER_THROTTLING_EXECUTION_SPEED: u32 = 1;

    #[repr(C)]
    struct ThreadPowerThrottlingState {
        version: u32,
        control_mask: u32,
        state_mask: u32,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetThreadDescription(thread: *mut c_void, desc: *mut *mut u16) -> i32;
        fn SetThreadInformation(
            thread: *mut c_void,
            class: i32,
            info: *const c_void,
            size: u32,
        ) -> i32;
    }

    if crate::host::on_wine() || !enabled() {
        return;
    }

    static SEEN: Mutex<Option<HashSet<u32>>> = Mutex::new(None);
    let mut state = SEEN.lock().unwrap_or_else(|e| e.into_inner());

    let mut allowed = 0usize;
    let mut system = 0usize;
    if unsafe { GetProcessAffinityMask(GetCurrentProcess(), &mut allowed, &mut system) } == 0 {
        return;
    }
    let mask = aside_mask(allowed, bg_mask());
    if mask == 0 {
        return;
    }

    let pid = unsafe { GetCurrentProcessId() };
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
    if snap == INVALID_HANDLE_VALUE {
        return;
    }
    let mut entry = THREADENTRY32 {
        dwSize: size_of::<THREADENTRY32>() as u32,
        ..unsafe { std::mem::zeroed() }
    };
    let seen = state.get_or_insert_with(HashSet::new);
    let throttling = ThreadPowerThrottlingState {
        version: THREAD_POWER_THROTTLING_CURRENT_VERSION,
        control_mask: THREAD_POWER_THROTTLING_EXECUTION_SPEED,
        state_mask: THREAD_POWER_THROTTLING_EXECUTION_SPEED,
    };
    let mut newly_pinned = 0u32;
    if unsafe { Thread32First(snap, &mut entry) } != 0 {
        loop {
            if entry.th32OwnerProcessID == pid && !seen.contains(&entry.th32ThreadID) {
                let h = unsafe {
                    OpenThread(
                        THREAD_QUERY_LIMITED_INFORMATION | THREAD_SET_INFORMATION,
                        0,
                        entry.th32ThreadID,
                    )
                };
                if !h.is_null() {
                    let mut desc_ptr: *mut u16 = std::ptr::null_mut();
                    let hr = unsafe { GetThreadDescription(h, &mut desc_ptr) };
                    if hr >= 0 && !desc_ptr.is_null() {
                        let mut len = 0usize;
                        while unsafe { *desc_ptr.add(len) } != 0 {
                            len += 1;
                        }
                        let desc = String::from_utf16_lossy(unsafe {
                            std::slice::from_raw_parts(desc_ptr, len)
                        });
                        unsafe {
                            LocalFree(desc_ptr.cast());
                        }
                        if desc.contains("D3D Background Thread") {
                            unsafe {
                                let _ = SetThreadAffinityMask(h, mask);
                                let _ = SetThreadInformation(
                                    h,
                                    THREAD_POWER_THROTTLING,
                                    (&raw const throttling).cast(),
                                    size_of::<ThreadPowerThrottlingState>() as u32,
                                );
                                let _ = SetThreadPriority(h, THREAD_PRIORITY_LOWEST);
                            }
                            seen.insert(entry.th32ThreadID);
                            newly_pinned += 1;
                        }
                    }
                    unsafe {
                        let _ = CloseHandle(h);
                    }
                }
            }
            if unsafe { Thread32Next(snap, &mut entry) } == 0 {
                break;
            }
        }
    }
    unsafe {
        let _ = CloseHandle(snap);
    }
    if newly_pinned > 0 {
        tracing::debug!(
            pinned = newly_pinned,
            mask = format_args!("{mask:#x}"),
            "driver threads: parked D3D background compiler threads"
        );
    }
}

#[cfg(not(all(windows, target_arch = "x86_64")))]
pub(crate) fn sweep_and_pin() {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aside_mask_prefers_hint_then_trailing_cores() {
        // Hybrid hint takes precedence when intersecting allowed mask.
        assert_eq!(aside_mask(0xFFFF, 0xF000), 0xF000);
        // Too few logical cores (< 8) -> no pinning.
        assert_eq!(aside_mask(0x3F, 0), 0);
        // 8 logical cores -> last 2.
        assert_eq!(aside_mask(0xFF, 0), 0xC0);
        // 16 logical cores -> (16/8).next_multiple_of(2).max(2) = 2 -> bits 15, 14.
        assert_eq!(aside_mask(0xFFFF, 0), 0xC000);
        // 24 logical cores -> (24/8)=3 -> next_multiple_of(2)=4 -> top 4 bits.
        assert_eq!(aside_mask(0x00FF_FFFF, 0), 0x00F0_0000);
    }
}
