//! Pins `"D3D Background Thread"` pools to `bg_mask` (or the last physical core
//! on uniform `>= 8` LP CPUs) at `THREAD_PRIORITY_LOWEST`, complementing
//! `bg_throttle.rs` and `SetBackgroundProcessingMode(DISABLE)`.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

static BG_MASK: AtomicUsize = AtomicUsize::new(0);
/// Whether Streamline's idle flip-tracker thread should be parked at IDLE on the last core
/// (when DLSS Frame Generation is off, Streamline 2.14+ still spins 0.4–1.0 CPU cores).
static QUIET_FLIP_TRACKER: AtomicBool = AtomicBool::new(true);

pub fn set_bg_mask(mask: usize) {
    BG_MASK.store(mask, Ordering::Release);
}

pub(crate) fn bg_mask() -> usize {
    BG_MASK.load(Ordering::Acquire)
}

#[cfg(all(windows, target_arch = "x86_64"))]
static FLIP_TRACKERS: std::sync::Mutex<Vec<(usize, i32, usize)>> = std::sync::Mutex::new(Vec::new());

/// Moves Streamline's `"nv.sl.dlss_g.thread.flip-tracker"` thread to `THREAD_PRIORITY_IDLE`
/// on the last core when DLSS Frame Generation is off, and restores its original priority
/// and affinity immediately when frame generation turns on.
#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) fn quiet_flip_tracker(aside: bool) {
    let changed = QUIET_FLIP_TRACKER.swap(aside, Ordering::Relaxed) != aside;
    let empty = FLIP_TRACKERS.lock().unwrap_or_else(|e| e.into_inner()).is_empty();
    if empty && aside {
        sweep_and_pin();
    } else if changed {
        place_flip_trackers(aside);
    }
}

#[cfg(not(all(windows, target_arch = "x86_64")))]
pub(crate) fn quiet_flip_tracker(_aside: bool) {}

#[cfg(all(windows, target_arch = "x86_64"))]
fn last_core_mask() -> usize {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessAffinityMask};
    let mut allowed = 0usize;
    let mut system = 0usize;
    if unsafe { GetProcessAffinityMask(GetCurrentProcess(), &mut allowed, &mut system) } != 0
        && allowed != 0
    {
        let highest = 63u32 - (allowed as u64).leading_zeros();
        allowed & (1usize << highest)
    } else {
        0
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn place_flip_trackers(aside: bool) {
    use windows_sys::Win32::System::Threading::{
        SetThreadAffinityMask, SetThreadPriority, THREAD_PRIORITY_IDLE,
    };
    let mask = last_core_mask();
    for &(handle, orig_prio, orig_mask) in
        FLIP_TRACKERS.lock().unwrap_or_else(|e| e.into_inner()).iter()
    {
        // SAFETY: handle opened with THREAD_SET_INFORMATION and retained for process lifetime.
        unsafe {
            let _ = SetThreadPriority(handle as _, if aside { THREAD_PRIORITY_IDLE } else { orig_prio });
            if mask != 0 && orig_mask != 0 {
                let _ = SetThreadAffinityMask(handle as _, if aside { mask } else { orig_mask });
            }
        }
    }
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
        GetCurrentProcess, GetCurrentProcessId, GetProcessAffinityMask, GetThreadPriority,
        OpenThread, SetThreadAffinityMask, SetThreadPriority, THREAD_PRIORITY_LOWEST,
        THREAD_QUERY_LIMITED_INFORMATION, THREAD_SET_INFORMATION,
    };

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetThreadDescription(thread: *mut c_void, desc: *mut *mut u16) -> i32;
    }

    // The background scanner schedules both walks on the same cadence.
    static SEEN: Mutex<Option<HashSet<u32>>> = Mutex::new(None);
    let mut state = SEEN.lock().unwrap_or_else(|e| e.into_inner());

    let mut allowed = 0usize;
    let mut system = 0usize;
    let has_affinity =
        unsafe { GetProcessAffinityMask(GetCurrentProcess(), &mut allowed, &mut system) } != 0;

    let mut mask = bg_mask();
    if mask == 0 && has_affinity && allowed.count_ones() >= 8 {
        // Last physical core pair on uniform >= 8 LP CPUs.
        let highest = 63u32 - (allowed as u64).leading_zeros();
        let pair = if highest >= 1 {
            (1usize << highest) | (1usize << (highest - 1))
        } else {
            1usize << highest
        };
        mask = allowed & pair;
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
                    let mut keep_handle = false;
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
                        if mask != 0 && desc.contains("D3D Background Thread") {
                            unsafe {
                                let _ = SetThreadAffinityMask(h, mask);
                                let _ = SetThreadPriority(h, THREAD_PRIORITY_LOWEST);
                            }
                            seen.insert(entry.th32ThreadID);
                        } else if desc == "nv.sl.dlss_g.thread.flip-tracker" {
                            seen.insert(entry.th32ThreadID);
                            let orig_prio = unsafe { GetThreadPriority(h) };
                            FLIP_TRACKERS
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .push((h as usize, orig_prio, allowed));
                            keep_handle = true;
                            tracing::info!(
                                tid = entry.th32ThreadID,
                                quiet = QUIET_FLIP_TRACKER.load(Ordering::Relaxed),
                                "driver threads: Streamline flip tracker tracked"
                            );
                            if QUIET_FLIP_TRACKER.load(Ordering::Relaxed) {
                                place_flip_trackers(true);
                            }
                        }
                    }
                    if !keep_handle {
                        unsafe {
                            let _ = CloseHandle(h);
                        }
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
}

#[cfg(not(all(windows, target_arch = "x86_64")))]
pub(crate) fn sweep_and_pin() {}
