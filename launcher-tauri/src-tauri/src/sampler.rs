use crate::telemetry::{sidecar_path_for_log, HardwareSidecarSample};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[cfg(windows)]
mod hw {
    use std::ffi::c_void;
    use std::mem::MaybeUninit;
    use windows::core::PCSTR;
    use windows::Win32::Foundation::{FILETIME, HMODULE};
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryA};
    use windows::Win32::System::Threading::GetSystemTimes;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct NvmlUtilization {
        gpu: u32,
        memory: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct NvmlMemory {
        total: u64,
        free: u64,
        used: u64,
    }

    type FnNvmlInit = unsafe extern "C" fn() -> i32;
    type FnNvmlShutdown = unsafe extern "C" fn() -> i32;
    type FnNvmlGetHandle = unsafe extern "C" fn(u32, *mut *mut c_void) -> i32;
    type FnNvmlGetUtil = unsafe extern "C" fn(*mut c_void, *mut NvmlUtilization) -> i32;
    type FnNvmlGetMem = unsafe extern "C" fn(*mut c_void, *mut NvmlMemory) -> i32;

    pub struct NvmlHandle {
        _lib: HMODULE,
        dev: *mut c_void,
        get_util: Option<FnNvmlGetUtil>,
        get_mem: Option<FnNvmlGetMem>,
        shutdown: Option<FnNvmlShutdown>,
    }

    impl NvmlHandle {
        pub fn try_load() -> Option<Self> {
            unsafe {
                let lib = LoadLibraryA(PCSTR(c"nvml.dll".as_ptr().cast())).ok()?;
                let init: FnNvmlInit = std::mem::transmute(GetProcAddress(lib, PCSTR(c"nvmlInit_v2".as_ptr().cast()))?);
                if init() != 0 {
                    return None;
                }
                let get_handle: FnNvmlGetHandle =
                    std::mem::transmute(GetProcAddress(lib, PCSTR(c"nvmlDeviceGetHandleByIndex_v2".as_ptr().cast()))?);
                let mut dev: *mut c_void = std::ptr::null_mut();
                if get_handle(0, &mut dev) != 0 || dev.is_null() {
                    return None;
                }
                let get_util = GetProcAddress(lib, PCSTR(c"nvmlDeviceGetUtilizationRates".as_ptr().cast()))
                    .map(|p| std::mem::transmute(p));
                let get_mem = GetProcAddress(lib, PCSTR(c"nvmlDeviceGetMemoryInfo".as_ptr().cast()))
                    .map(|p| std::mem::transmute(p));
                let shutdown = GetProcAddress(lib, PCSTR(c"nvmlShutdown".as_ptr().cast()))
                    .map(|p| std::mem::transmute(p));
                Some(Self {
                    _lib: lib,
                    dev,
                    get_util,
                    get_mem,
                    shutdown,
                })
            }
        }

        pub fn poll(&self) -> (Option<f32>, Option<u32>) {
            let gpu_pct = self.get_util.and_then(|f| {
                let mut util = NvmlUtilization { gpu: 0, memory: 0 };
                if unsafe { f(self.dev, &mut util) } == 0 {
                    Some(util.gpu.min(100) as f32)
                } else {
                    None
                }
            });
            let vram_mb = self.get_mem.and_then(|f| {
                let mut mem = NvmlMemory {
                    total: 0,
                    free: 0,
                    used: 0,
                };
                if unsafe { f(self.dev, &mut mem) } == 0 {
                    Some((mem.used / (1024 * 1024)) as u32)
                } else {
                    None
                }
            });
            (gpu_pct, vram_mb)
        }
    }

    impl Drop for NvmlHandle {
        fn drop(&mut self) {
            if let Some(shutdown) = self.shutdown {
                unsafe {
                    let _ = shutdown();
                }
            }
        }
    }

    fn ft_to_u64(ft: FILETIME) -> u64 {
        ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
    }

    pub struct CpuSampler {
        prev_idle: u64,
        prev_total: u64,
        primed: bool,
    }

    impl CpuSampler {
        pub fn new() -> Self {
            let mut s = Self {
                prev_idle: 0,
                prev_total: 0,
                primed: false,
            };
            let _ = s.poll(); // prime baseline tick so first recorded value is never fake 0%
            s
        }

        pub fn poll(&mut self) -> Option<f32> {
            let mut idle = MaybeUninit::<FILETIME>::uninit();
            let mut kernel = MaybeUninit::<FILETIME>::uninit();
            let mut user = MaybeUninit::<FILETIME>::uninit();
            let ok = unsafe {
                GetSystemTimes(
                    Some(idle.as_mut_ptr()),
                    Some(kernel.as_mut_ptr()),
                    Some(user.as_mut_ptr()),
                )
            };
            if ok.is_err() {
                return None;
            }
            let idle_v = ft_to_u64(unsafe { idle.assume_init() });
            let total_v = ft_to_u64(unsafe { kernel.assume_init() })
                .saturating_add(ft_to_u64(unsafe { user.assume_init() }));
            if !self.primed {
                self.prev_idle = idle_v;
                self.prev_total = total_v;
                self.primed = true;
                return None;
            }
            let d_idle = idle_v.saturating_sub(self.prev_idle);
            let d_total = total_v.saturating_sub(self.prev_total);
            self.prev_idle = idle_v;
            self.prev_total = total_v;
            if d_total == 0 {
                return None;
            }
            let busy = d_total.saturating_sub(d_idle) as f32;
            Some(((busy / d_total as f32) * 100.0).clamp(0.0, 100.0))
        }
    }
}

pub fn spawn_hardware_sampler(log_path: PathBuf, stop: Arc<AtomicBool>) {
    let sidecar_path = sidecar_path_for_log(&log_path);
    std::thread::spawn(move || {
        let Ok(mut file) = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&sidecar_path)
        else {
            return;
        };

        let started = Instant::now();
        #[cfg(windows)]
        let mut cpu = hw::CpuSampler::new();
        #[cfg(windows)]
        let nvml = hw::NvmlHandle::try_load();

        while !stop.load(Ordering::Relaxed) {
            for _ in 0..25 {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            let t_sec = started.elapsed().as_secs() as u32;
            #[cfg(windows)]
            let (cpu_pct, gpu_pct, vram_mb) = {
                let c = cpu.poll().map(|v| (v * 10.0).round() / 10.0);
                let (g, v) = nvml.as_ref().map_or((None, None), |n| n.poll());
                (c, g, v)
            };
            #[cfg(not(windows))]
            let (cpu_pct, gpu_pct, vram_mb): (Option<f32>, Option<f32>, Option<u32>) =
                (None, None, None);

            if cpu_pct.is_none() && gpu_pct.is_none() && vram_mb.is_none() {
                continue;
            }
            let sample = HardwareSidecarSample {
                t_sec,
                cpu_pct,
                gpu_pct,
                vram_mb,
                ram_mb: None,
            };
            if let Ok(line) = serde_json::to_string(&sample) {
                let _ = writeln!(file, "{line}");
                let _ = file.flush();
            }
        }
    });
}
