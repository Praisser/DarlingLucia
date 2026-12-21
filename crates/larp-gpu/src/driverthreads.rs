//! Pins `"D3D Background Thread"` pools to `bg_mask` (or the last physical core
//! on uniform `>= 8` LP CPUs) at `THREAD_PRIORITY_LOWEST`, complementing
//! `bg_throttle.rs` and `SetBackgroundProcessingMode(DISABLE)`.

use std::sync::atomic::{AtomicUsize, Ordering};

static BG_MASK: AtomicUsize = AtomicUsize::new(0);

pub fn set_bg_mask(mask: usize) {
    BG_MASK.store(mask, Ordering::Release);
}

pub(crate) fn bg_mask() -> usize {
    BG_MASK.load(Ordering::Acquire)
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) fn sweep_and_pin() {
    use std::collections::HashSet;
    use std::ffi::c_void;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE, LocalFree};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetCurrentProcessId, GetProcessAffinityMask, OpenThread,
        SetThreadAffinityMask, SetThreadPriority, THREAD_PRIORITY_LOWEST,
        THREAD_QUERY_LIMITED_INFORMATION, THREAD_SET_INFORMATION,
    };

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetThreadDescription(thread: *mut c_void, desc: *mut *mut u16) -> i32;
    }

    static LAST_SWEEP: Mutex<(Option<Instant>, Option<HashSet<u32>>)> = Mutex::new((None, None));
    let mut state = LAST_SWEEP.lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    if let Some(prev) = state.0
        && now.duration_since(prev) < Duration::from_secs(4)
    {
        return;
    }
    state.0 = Some(now);

    let mut mask = bg_mask();
    if mask == 0 {
        let mut allowed = 0usize;
        let mut system = 0usize;
        if unsafe { GetProcessAffinityMask(GetCurrentProcess(), &mut allowed, &mut system) } != 0
            && allowed.count_ones() >= 8
        {
            // Last physical core pair on uniform >= 8 LP CPUs.
            let highest = 63u32 - (allowed as u64).leading_zeros();
            let pair = if highest >= 1 {
                (1usize << highest) | (1usize << (highest - 1))
            } else {
                1usize << highest
            };
            mask = allowed & pair;
        }
    }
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
    let seen = state.1.get_or_insert_with(HashSet::new);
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
                                let _ = SetThreadPriority(h, THREAD_PRIORITY_LOWEST);
                            }
                            seen.insert(entry.th32ThreadID);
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
}

#[cfg(not(all(windows, target_arch = "x86_64")))]
pub(crate) fn sweep_and_pin() {}
