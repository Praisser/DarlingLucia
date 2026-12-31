//! Native D3D12 performance overlay (`F3` 4-state cycle:
//! `0: OFF -> 1: Compact Bar -> 2: Standard HUD -> 3: Expert Diagnostics -> 0: OFF`).
//!
//! In `OFF`, each presented frame reads a single atomic and performs zero
//! allocations, zero OS core polling, and zero GPU work.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use crate::overlay::scene::PerfTier;

static BUILD_LABEL: OnceLock<String> = OnceLock::new();

pub fn set_build_label(label: impl Into<String>) {
    let _ = BUILD_LABEL.set(label.into());
}

pub fn build_version_badge() -> String {
    if let Some(raw) = BUILD_LABEL.get() {
        for tok in raw.split_whitespace() {
            if let Some(ver) = tok.strip_prefix('v')
                && ver.chars().next().is_some_and(|c| c.is_ascii_digit())
            {
                return format!("v{ver}");
            }
        }
    }
    format!("v{}", env!("CARGO_PKG_VERSION"))
}

const UNREAD: u32 = u32::MAX;
static STATE: AtomicU32 = AtomicU32::new(UNREAD);
static GENERATION: AtomicU32 = AtomicU32::new(1);

fn init_state() -> u32 {
    let s = STATE.load(Ordering::Acquire);
    if s != UNREAD {
        return s;
    }
    let compact_alias = std::env::var("LARP_PERF_OVERLAY_COMPACT")
        .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true" | "fps" | "compact"));
    let env_tier = PerfTier::from_setting(std::env::var("LARP_PERF_OVERLAY").ok().as_deref());
    let initial = match (env_tier, compact_alias) {
        (Some(PerfTier::Standard), true) | (None, true) => PerfTier::CompactBar,
        (Some(t), _) => t,
        (None, false) => PerfTier::Off,
    } as u32;
    let _ = STATE.compare_exchange(UNREAD, initial, Ordering::AcqRel, Ordering::Acquire);
    STATE.load(Ordering::Acquire)
}

/// Cycles `F3` through `OFF -> Compact Bar -> Standard -> Expert -> OFF`.
pub fn toggle() {
    init_state();
    let _sampler = sampler::lock();
    let prev = PerfTier::from_u8(STATE.load(Ordering::Acquire) as u8);
    let next = prev.next();
    STATE.store(next as u32, Ordering::Release);
    GENERATION.fetch_add(1, Ordering::Relaxed);
    if next == PerfTier::Off {
        super::hide_perf_scene();
        super::hide_corner();
    } else {
        sampler::force_refresh_locked(_sampler);
    }
}

pub fn set_tier(tier: PerfTier) {
    init_state();
    let _sampler = sampler::lock();
    STATE.store(tier as u32, Ordering::Release);
    GENERATION.fetch_add(1, Ordering::Relaxed);
    if tier == PerfTier::Off {
        super::hide_perf_scene();
        super::hide_corner();
    } else {
        sampler::force_refresh_locked(_sampler);
    }
}

pub fn tier() -> PerfTier {
    PerfTier::from_u8(init_state() as u8)
}

pub fn visible() -> bool {
    tier() != PerfTier::Off
}

pub fn is_expert() -> bool {
    tier() == PerfTier::Expert
}

pub fn toggle_logging() -> bool {
    sampler::toggle_logging()
}

pub fn set_logging(on: bool) {
    sampler::set_logging(on);
}

static PRESENTS: AtomicU64 = AtomicU64::new(0);

pub(crate) fn presented() {
    PRESENTS.fetch_add(1, Ordering::Relaxed);
}

static BUSY: AtomicU32 = AtomicU32::new(u32::MAX);
static COPIED: AtomicU32 = AtomicU32::new(u32::MAX);
static PREP_MS: AtomicU32 = AtomicU32::new(u32::MAX);

pub(crate) fn second(busy_percent: f64, copied_mb: f64, prep_ms: f64) {
    BUSY.store((busy_percent as f32).to_bits(), Ordering::Relaxed);
    COPIED.store((copied_mb as f32).to_bits(), Ordering::Relaxed);
    PREP_MS.store((prep_ms as f32).to_bits(), Ordering::Relaxed);
}

/// Lock-free DirectStorage atomic snapshot pushed from `larp-hle::modules::dstorage::work`
/// only when the performance HUD is visible.
static DS_IO_MBS: AtomicU32 = AtomicU32::new(0);
static DS_HIT_PCT: AtomicU32 = AtomicU32::new(0x7FC0_0000); // NaN until first sample
static DS_CACHE_MB: AtomicU32 = AtomicU32::new(0);
static DS_WORKERS_ACTIVE: AtomicU32 = AtomicU32::new(0);
static DS_WORKERS_MAX: AtomicU32 = AtomicU32::new(0);

pub fn publish_dstorage(
    io_mbs: f32,
    inflate_hit_pct: f32,
    cache_mb: usize,
    workers_active: usize,
    workers_max: usize,
) {
    DS_IO_MBS.store(io_mbs.to_bits(), Ordering::Relaxed);
    DS_HIT_PCT.store(inflate_hit_pct.to_bits(), Ordering::Relaxed);
    DS_CACHE_MB.store(cache_mb as u32, Ordering::Relaxed);
    DS_WORKERS_ACTIVE.store(workers_active as u32, Ordering::Relaxed);
    DS_WORKERS_MAX.store(workers_max as u32, Ordering::Relaxed);
}

pub(crate) use sampler::frame;

mod sampler {
    use std::collections::VecDeque;
    use std::fs::{self, File};
    use std::io::{BufWriter, Write};
    use std::path::PathBuf;
    use std::sync::{Mutex, MutexGuard};
    use std::time::{Duration, Instant};

    use super::{
        BUSY, COPIED, DS_CACHE_MB, DS_HIT_PCT, DS_IO_MBS, DS_WORKERS_ACTIVE, DS_WORKERS_MAX,
        GENERATION, Ordering, PREP_MS, PRESENTS, STATE, init_state, tier,
    };
    use crate::hostmem::{Place, Pool};
    use crate::overlay::scene::{
        Accent, POOL_COLOR_BIND, POOL_COLOR_COPIES, POOL_COLOR_FED_HEAP,
        POOL_COLOR_FREE, POOL_COLOR_GEOMETRY, POOL_COLOR_OTHER, POOL_COLOR_RAYTRACING,
        POOL_COLOR_STREAMED, POOL_COLOR_TEXTURES, POOL_COLOR_UNNAMED, PerfScene, PerfTier,
        VramPoolItem, expert_layout, interface_blur_on, set_telemetry_logging_state,
    };

    const GRAPH: usize = 120;
    const EXPERT_GRAPH: usize = 96;
    const REFRESH: Duration = Duration::from_millis(250);
    const RATE_OVER_MS: f32 = 1000.0;
    const LOWS_OVER_MS: f32 = 60_000.0;
    const LOWS_LEAST: usize = 100;
    const PRESENT_SAMPLES: usize = 5;

    struct CsvLogger {
        writer: BufWriter<File>,
        started: Instant,
        rows_since_flush: u32,
    }

    impl CsvLogger {
        fn open() -> Option<(Self, PathBuf)> {
            let dir = std::env::var("LARP_PERF_LOG_DIR")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| {
                    std::env::current_exe()
                        .ok()
                        .and_then(|p| p.parent().map(|d| d.join("logs")))
                        .unwrap_or_else(|| PathBuf::from("logs"))
                });
            fs::create_dir_all(&dir).ok()?;
            let secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            let pid = std::process::id();
            let path = dir.join(format!("perf-{secs}-{pid}.csv"));
            let file = File::create(&path).ok()?;
            let mut writer = BufWriter::with_capacity(8192, file);
            let _ = writeln!(
                writer,
                "elapsed_s,tier,fps,frame_ms,low1_ms,low01_ms,longest_ms,cpu_pct,cpu_prep_ms,gpu_pct,gpu_ms,ram_gb,ram_commit_gb,vram_gb,ds_mbs,ds_hit_pct"
            );
            Some((Self { writer, started: Instant::now(), rows_since_flush: 0 }, path))
        }

        #[allow(clippy::too_many_arguments)]
        fn write_row(
            &mut self,
            tier: u8,
            fps: f32,
            frame_ms: f32,
            low1_ms: f32,
            low01_ms: f32,
            longest_ms: f32,
            cpu_pct: f32,
            prep_ms: f32,
            gpu_pct: f32,
            gpu_ms: f32,
            ram_gb: f64,
            commit_gb: f64,
            vram_gb: f64,
            ds_mbs: f32,
            ds_hit_pct: f32,
        ) {
            let elapsed = self.started.elapsed().as_secs_f64();
            let _ = writeln!(
                self.writer,
                "{elapsed:.2},{tier},{fps:.1},{frame_ms:.2},{low1_ms:.2},{low01_ms:.2},{longest_ms:.2},{cpu_pct:.1},{prep_ms:.2},{gpu_pct:.1},{gpu_ms:.2},{ram_gb:.2},{commit_gb:.2},{vram_gb:.2},{ds_mbs:.1},{ds_hit_pct:.1}"
            );
            self.rows_since_flush += 1;
            if self.rows_since_flush >= 4 {
                self.rows_since_flush = 0;
                let _ = self.writer.flush();
            }
        }
    }

    impl Drop for CsvLogger {
        fn drop(&mut self) {
            let _ = self.writer.flush();
        }
    }

    static CSV_LOGGER: Mutex<Option<CsvLogger>> = Mutex::new(None);

    pub(super) fn set_logging(on: bool) {
        let mut guard = CSV_LOGGER.lock().unwrap_or_else(|e| e.into_inner());
        if on {
            if guard.is_none() {
                if let Some((logger, path)) = CsvLogger::open() {
                    let path_str = path.display().to_string();
                    *guard = Some(logger);
                    set_telemetry_logging_state(true, 0);
                    crate::overlay::scene::set_telemetry_logging_path(Some(path_str));
                    tracing::info!(path = %path.display(), "perf overlay: CSV telemetry logging started (Shift+F3)");
                }
            }
        } else if let Some(mut old) = guard.take() {
            let _ = old.writer.flush();
            set_telemetry_logging_state(false, 0);
            crate::overlay::scene::set_telemetry_logging_path(None);
            tracing::info!("perf overlay: CSV telemetry logging stopped");
        }
        drop(guard);
        if tier() != PerfTier::Off {
            let s = lock();
            force_refresh_locked(s);
        }
    }

    pub(super) fn toggle_logging() -> bool {
        let next = {
            let guard = CSV_LOGGER.lock().unwrap_or_else(|e| e.into_inner());
            guard.is_none()
        };
        set_logging(next);
        next
    }

    struct CpuMeter {
        #[cfg(windows)]
        last: Option<(Instant, u64)>,
        #[cfg(windows)]
        percent: Option<f32>,
        #[cfg(windows)]
        cores: usize,
        #[cfg(windows)]
        phys_cores: usize,
        #[cfg(windows)]
        prev_per_core: Vec<(i64, i64, i64)>,
        core_loads: Vec<f32>,
    }

    impl CpuMeter {
        fn new() -> Self {
            #[cfg(windows)]
            let (cores, phys) = {
                let logical = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
                let phys = query_physical_cores().unwrap_or_else(|| (logical / 2).max(1));
                (logical, phys)
            };
            #[cfg(not(windows))]
            let (cores, phys) = (1usize, 1usize);
            Self {
                #[cfg(windows)]
                last: None,
                #[cfg(windows)]
                percent: None,
                #[cfg(windows)]
                cores,
                #[cfg(windows)]
                phys_cores: phys,
                #[cfg(windows)]
                prev_per_core: Vec::new(),
                core_loads: vec![0.0; cores],
            }
        }

        #[cfg(windows)]
        fn sample(&mut self, now: Instant) -> Option<f32> {
            const FIRST_INTERVAL: Duration = Duration::from_millis(200);
            const STEADY_INTERVAL: Duration = Duration::from_millis(950);
            let min_dt = if self.percent.is_none() { FIRST_INTERVAL } else { STEADY_INTERVAL };
            if let Some((prev_at, _)) = self.last
                && now.duration_since(prev_at) < min_dt
            {
                return self.percent;
            }
            let total_100ns = process_cpu_100ns()?;
            if let Some((prev_at, prev_100ns)) = self.last {
                let dt = now.duration_since(prev_at);
                if let Some(pct) = cpu_percent(total_100ns.saturating_sub(prev_100ns), dt, self.cores) {
                    self.percent = Some(pct);
                }
            }
            self.last = Some((now, total_100ns));
            self.percent
        }

        #[cfg(not(windows))]
        fn sample(&mut self, _now: Instant) -> Option<f32> {
            None
        }

        #[cfg(windows)]
        fn sample_per_core(&mut self) {
            if let Some(cur) = query_per_core_times(self.cores) {
                if self.prev_per_core.len() == cur.len() {
                    self.core_loads.resize(cur.len(), 0.0);
                    for (i, (&(idle0, kern0, user0), &(idle1, kern1, user1))) in
                        self.prev_per_core.iter().zip(&cur).enumerate()
                    {
                        let d_idle = idle1.saturating_sub(idle0).max(0) as f64;
                        let d_kern = kern1.saturating_sub(kern0).max(0) as f64;
                        let d_user = user1.saturating_sub(user0).max(0) as f64;
                        // Windows KernelTime includes IdleTime.
                        let busy = (d_kern - d_idle).max(0.0) + d_user;
                        let total = d_kern + d_user;
                        self.core_loads[i] = if total > 0.0 {
                            ((busy / total) * 100.0).clamp(0.0, 100.0) as f32
                        } else {
                            0.0
                        };
                    }
                }
                self.prev_per_core = cur;
            }
        }

        #[cfg(not(windows))]
        fn sample_per_core(&mut self) {}
    }

    pub(super) fn cpu_percent(delta_100ns: u64, wall_elapsed: Duration, logical_cores: usize) -> Option<f32> {
        let wall_secs = wall_elapsed.as_secs_f64();
        if !wall_secs.is_finite() || wall_secs <= 0.0 || logical_cores == 0 {
            return None;
        }
        let cpu_secs = delta_100ns as f64 * 1e-7;
        let pct = (cpu_secs / (wall_secs * logical_cores as f64)) * 100.0;
        pct.is_finite().then(|| (pct as f32).clamp(0.0, 100.0))
    }

    #[cfg(windows)]
    fn process_cpu_100ns() -> Option<u64> {
        use windows_sys::Win32::Foundation::FILETIME;
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
        let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
        // SAFETY: querying current process times into initialized FILETIME structs.
        let ok = unsafe { GetProcessTimes(GetCurrentProcess(), &mut created, &mut exited, &mut kernel, &mut user) };
        if ok == 0 {
            return None;
        }
        let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
        Some(ticks(kernel).saturating_add(ticks(user)))
    }

    #[cfg(windows)]
    fn query_physical_cores() -> Option<usize> {
        use windows_sys::Win32::System::SystemInformation::{
            GetLogicalProcessorInformationEx, RelationProcessorCore, SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
        };
        let mut len = 0u32;
        // SAFETY: initial query determines buffer size.
        unsafe { GetLogicalProcessorInformationEx(RelationProcessorCore, std::ptr::null_mut(), &mut len) };
        if len == 0 {
            return None;
        }
        let mut buf = vec![0u8; len as usize];
        // SAFETY: `buf` is `len` bytes long.
        let ok = unsafe {
            GetLogicalProcessorInformationEx(
                RelationProcessorCore,
                buf.as_mut_ptr().cast::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX>(),
                &mut len,
            )
        };
        if ok == 0 {
            return None;
        }
        let mut off = 0usize;
        let mut count = 0usize;
        while off + std::mem::size_of::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX>() <= len as usize {
            // SAFETY: aligned read within returned `len` bounds.
            let rec = unsafe { &*(buf.as_ptr().add(off).cast::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX>()) };
            if rec.Size == 0 {
                break;
            }
            count += 1;
            off += rec.Size as usize;
        }
        (count > 0).then_some(count)
    }

    #[cfg(windows)]
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct SysProcPerfInfo {
        idle_time: i64,
        kernel_time: i64,
        user_time: i64,
        dpc_time: i64,
        interrupt_time: i64,
        interrupt_count: u32,
        _pad: u32,
    }

    #[cfg(windows)]
    fn query_per_core_times(expected_cores: usize) -> Option<Vec<(i64, i64, i64)>> {
        use std::ffi::c_void;
        use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};

        type NtQueryFn = unsafe extern "system" fn(u32, *mut c_void, u32, *mut u32) -> i32;
        static FN: std::sync::OnceLock<Option<NtQueryFn>> = std::sync::OnceLock::new();
        let func = (*FN.get_or_init(|| {
            // SAFETY: ntdll is always loaded in Win32 processes; symbol name is NUL-terminated.
            unsafe {
                let ntdll = GetModuleHandleA(c"ntdll.dll".as_ptr().cast());
                if ntdll.is_null() {
                    return None;
                }
                let addr = GetProcAddress(ntdll, c"NtQuerySystemInformation".as_ptr().cast())?;
                Some(std::mem::transmute::<_, NtQueryFn>(addr))
            }
        }))?;

        let cap = expected_cores.max(1);
        let mut info = vec![SysProcPerfInfo::default(); cap];
        let mut ret_len = 0u32;
        // SystemProcessorPerformanceInformation = 8
        // SAFETY: passes valid buffer and receives actual filled byte length.
        let status = unsafe {
            func(
                8,
                info.as_mut_ptr().cast(),
                (cap * std::mem::size_of::<SysProcPerfInfo>()) as u32,
                &mut ret_len,
            )
        };
        if status < 0 {
            return None;
        }
        let n = (ret_len as usize / std::mem::size_of::<SysProcPerfInfo>()).min(info.len());
        Some(info[..n].iter().map(|s| (s.idle_time, s.kernel_time, s.user_time)).collect())
    }

    pub(super) struct Sampler {
        generation: u32,
        last: Instant,
        times: VecDeque<f32>,
        minute: VecDeque<f32>,
        minute_ms: f32,
        refreshed: Option<Instant>,
        presents: VecDeque<(Instant, u64)>,
        cpu_hist: VecDeque<f32>,
        gpu_hist: VecDeque<f32>,
        io_hist: VecDeque<f32>,
        minute_scratch: Vec<f32>,
        cpu: CpuMeter,
    }

    static SAMPLER: Mutex<Option<Sampler>> = Mutex::new(None);

    pub(super) fn lock() -> MutexGuard<'static, Option<Sampler>> {
        SAMPLER.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn force_refresh_locked(mut held: MutexGuard<'static, Option<Sampler>>) {
        let now = Instant::now();
        let g = GENERATION.load(Ordering::Relaxed);
        let cur_tier = tier();
        if cur_tier == PerfTier::Off {
            return;
        }
        if let Some(s) = held.as_mut() {
            s.generation = g;
            s.refreshed = Some(now);
            let scene = s.build_scene(now, cur_tier);
            drop(held);
            crate::overlay::show_perf_scene(scene);
        } else {
            let mut s = Sampler::new(g, now);
            let scene = s.build_scene(now, cur_tier);
            *held = Some(s);
            drop(held);
            crate::overlay::show_perf_scene(scene);
        }
    }

    impl Sampler {
        fn new(generation: u32, now: Instant) -> Self {
            Self {
                generation,
                last: now,
                times: VecDeque::with_capacity(GRAPH + 1),
                minute: VecDeque::new(),
                minute_ms: 0.0,
                refreshed: None,
                presents: VecDeque::with_capacity(PRESENT_SAMPLES + 1),
                cpu_hist: VecDeque::with_capacity(EXPERT_GRAPH + 1),
                gpu_hist: VecDeque::with_capacity(EXPERT_GRAPH + 1),
                io_hist: VecDeque::with_capacity(EXPERT_GRAPH + 1),
                minute_scratch: Vec::new(),
                cpu: CpuMeter::new(),
            }
        }
    }

    pub(crate) fn frame() {
        if init_state() == 0 {
            return;
        }
        let mut held = lock();
        let cur_tier = PerfTier::from_u8(STATE.load(Ordering::Acquire) as u8);
        if cur_tier == PerfTier::Off {
            return;
        }
        let g = GENERATION.load(Ordering::Relaxed);
        let now = Instant::now();
        if held.as_ref().is_none_or(|s| s.generation != g) {
            let prev = held.take();
            let mut fresh = Sampler::new(g, now);
            if let Some(p) = prev {
                fresh.times = p.times;
                fresh.minute = p.minute;
                fresh.minute_ms = p.minute_ms;
                fresh.presents = p.presents;
                fresh.cpu_hist = p.cpu_hist;
                fresh.gpu_hist = p.gpu_hist;
                fresh.io_hist = p.io_hist;
            }
            *held = Some(fresh);
        }
        let s = held.as_mut().expect("made above");
        if s.refreshed.is_some() {
            let ms = now.duration_since(s.last).as_secs_f32() * 1000.0;
            s.times.push_back(ms);
            if s.times.len() > GRAPH {
                s.times.pop_front();
            }
            s.minute.push_back(ms);
            s.minute_ms += ms;
            while s.minute.len() > 1 && s.minute_ms - s.minute[0] >= LOWS_OVER_MS {
                s.minute_ms -= s.minute.pop_front().unwrap_or(0.0);
            }
        }
        s.last = now;
        if s.refreshed.is_some_and(|at| now.duration_since(at) < REFRESH) {
            return;
        }
        s.refreshed = Some(now);
        s.presents.push_back((now, PRESENTS.load(Ordering::Relaxed)));
        if s.presents.len() > PRESENT_SAMPLES {
            s.presents.pop_front();
        }
        let scene = s.build_scene(now, cur_tier);
        drop(held);
        crate::overlay::show_perf_scene(scene);
    }

    fn gb(bytes: u64) -> f64 {
        bytes as f64 / f64::from(1u32 << 30)
    }

    fn size_str(bytes: u64) -> String {
        if bytes >= 1 << 30 { format!("{:.1} GB", gb(bytes)) } else { format!("{} MB", bytes >> 20) }
    }

    fn pool_color(pool: Pool) -> [u8; 3] {
        match pool {
            Pool::Textures => POOL_COLOR_TEXTURES,
            Pool::Copies => POOL_COLOR_COPIES,
            Pool::Streamed => POOL_COLOR_STREAMED,
            Pool::Geometry => POOL_COLOR_GEOMETRY,
            Pool::RayTracing => POOL_COLOR_RAYTRACING,
            Pool::FedHeap => POOL_COLOR_FED_HEAP,
            Pool::Bind => POOL_COLOR_BIND,
            _ => POOL_COLOR_OTHER,
        }
    }

    #[derive(Debug, Clone, Copy, Default)]
    struct BottleneckInput {
        vram_used: u64,
        vram_target: u64,
        vram_budget: u64,
        shared_used: u64,
        dynamic_stage: u32,
        pipelines_making: u64,
        fps: Option<f32>,
        cap_fps: Option<f32>,
        gpu_busy: f32,
    }

    fn classify_bottleneck(input: BottleneckInput) -> (&'static str, Accent) {
        const TWO_GIB: u64 = 2 << 30;
        let vram_over_budget = input.vram_budget > 0 && input.vram_used > input.vram_budget;
        let vram_high_stage =
            input.vram_budget > 0 && input.vram_used > input.vram_target && input.dynamic_stage >= 3;
        let vram_spilling =
            input.vram_target > 0 && input.shared_used >= TWO_GIB && input.vram_used >= input.vram_target;
        if vram_over_budget || vram_high_stage || vram_spilling {
            return ("VRAM!", Accent::Critical);
        }
        if input.pipelines_making > 0 {
            return ("Shaders", Accent::Warning);
        }
        if let (Some(fps), Some(cap)) = (input.fps, input.cap_fps)
            && fps.is_finite()
            && cap.is_finite()
            && cap > 0.0
            && fps >= (cap - 2.0).max(0.5)
        {
            return ("CAP", Accent::Healthy);
        }
        if !input.gpu_busy.is_finite() {
            return ("--", Accent::Muted);
        }
        if input.gpu_busy >= 90.0 {
            ("GPU", Accent::Critical)
        } else if input.gpu_busy < 85.0 {
            ("CPU", Accent::Warning)
        } else {
            ("GPU/CPU", Accent::Primary)
        }
    }

    fn dynamic_stage_tag(stage: u32) -> Option<&'static str> {
        match stage {
            0 => None,
            1 => Some("[2K]"),
            2 => Some("[1K]"),
            3 => Some("[1K-1]"),
            _ => Some("[512-2]"),
        }
    }

    fn tr(key: &'static str, fallback: &'static str) -> String {
        let s = larp_core::i18n::text(key);
        if s == key { fallback.to_owned() } else { s.to_owned() }
    }

    impl Sampler {
        fn build_scene(&mut self, now: Instant, cur_tier: PerfTier) -> PerfScene {
            let each = crate::dlssfg::generated_each();
            let xess = crate::xefg::status().map(|(_, shown_each)| shown_each);
            let sl_shown = crate::slfg::shown_per_frame();
            let shown = match (self.presents.front(), self.presents.back()) {
                (Some(&(t0, c0)), Some(&(t1, c1))) if (each > 0 || xess.is_some() || sl_shown > 1) && t1 > t0 => {
                    let rate = (c1 - c0) as f64 / t1.duration_since(t0).as_secs_f64();
                    Some(if let Some(shown_each) = xess {
                        rate * f64::from(shown_each)
                    } else if sl_shown > 1 {
                        rate * f64::from(sl_shown)
                    } else {
                        rate
                    })
                }
                _ => None,
            };

            let (mut n, mut sum) = (0u32, 0.0f32);
            for &ms in self.times.iter().rev() {
                if sum >= RATE_OVER_MS {
                    break;
                }
                (n, sum) = (n + 1, sum + ms);
            }
            let fps_val = (n > 0 && sum > 0.0).then(|| n as f32 * 1000.0 / sum);
            let frame_ms_val = (n > 0).then(|| sum / n as f32);
            let fps_text = fps_val.map_or_else(|| "-".to_owned(), |f| format!("{f:.0}"));
            let gen_fps_text = shown.map(|g| format!("({g:.0})"));
            let frame_ms_text = frame_ms_val.map_or_else(|| "- ms".to_owned(), |m| format!("{m:.1} ms"));

            let frame_gen_text = if sl_shown > 1 {
                Some(match shown {
                    Some(out_fps) => format!("DLSS {sl_shown}x ({out_fps:.0})"),
                    None => format!("DLSS {sl_shown}x"),
                })
            } else if let Some(shown_each) = xess {
                Some(match shown {
                    Some(out_fps) => format!("XeSS {shown_each}x ({out_fps:.0})"),
                    None => format!("XeSS {shown_each}x"),
                })
            } else if each > 0 {
                let mult = each + 1;
                Some(match shown {
                    Some(out_fps) => format!("{mult}x ({out_fps:.0})"),
                    None => format!("{mult}x"),
                })
            } else {
                None
            };

            let [busy, copied, prep_ms] =
                [&BUSY, &COPIED, &PREP_MS].map(|v| f32::from_bits(v.load(Ordering::Relaxed)));
            let cpu_pct = self.cpu.sample(now);
            let cpu_pct_text = cpu_pct.map_or_else(|| "--".to_owned(), |c| format!("{c:.0}%"));
            let cpu_ms_text = if prep_ms.is_finite() && prep_ms >= 0.0 {
                format!("{prep_ms:.1} ms")
            } else {
                "- ms".to_owned()
            };
            let gpu_pct = busy.is_finite().then_some(busy);
            let gpu_pct_text = gpu_pct.map_or_else(|| "--".to_owned(), |g| format!("{g:.0}%"));

            let pass_ms = crate::cardzones::pass_timing_ms();
            let est_gpu_ms = match (pass_ms, frame_ms_val, gpu_pct) {
                (Some((gfx, cmp)), _, _) => Some(gfx + cmp),
                (None, Some(fm), Some(gp)) => Some(fm * (gp / 100.0)),
                _ => None,
            };
            let gpu_ms_text = if let Some((gfx, cmp)) = pass_ms {
                format!("{:.1} ms", gfx + cmp)
            } else if busy.is_finite() {
                format!("{copied:.0} MB/f")
            } else {
                "-".to_owned()
            };

            let (resident, commit, vram, target) = if panel_thread_enabled() {
                sample_panel_memory_cached()
            } else {
                sample_panel_memory_live()
            };
            let ram_text = if commit > 0 {
                format!("{:.1} GB ({:.1} cmt)", gb(resident), gb(commit))
            } else {
                format!("{:.1} GB", gb(resident))
            };

            let dyn_stage = crate::cardmem::dynamic_stage();
            let (bar_vram_text, vram_text, vram_over_budget) = match (vram, target) {
                (Some(g), Some(t)) => (
                    format!("{:.1}/{:.1} GB", gb(g[0][1]), gb(g[0][0])),
                    format!("{:.1} / {:.1} / {:.1} GB", gb(g[0][1]), gb(t), gb(g[0][0])),
                    g[0][1] > g[0][0],
                ),
                _ => ("--".to_owned(), "--".to_owned(), false),
            };

            // Lows & Longest
            self.minute_scratch.clear();
            self.minute_scratch.extend(self.minute.iter().copied());
            let count = self.minute_scratch.len();
            let fps_unit = tr("perf.fps_unit", "fps");
            let (low_1_fps, low_1_ms, low_01_fps, low_01_ms, longest_fps, longest_ms, l1_v, l01_v, lm_v) =
                if count >= LOWS_LEAST {
                    let k01 = ((count as f32 * 0.01).ceil() as usize).max(1).min(count);
                    self.minute_scratch.select_nth_unstable_by(k01 - 1, |a, b| b.total_cmp(a));
                    let low_1 = self.minute_scratch[..k01].iter().sum::<f32>() / k01 as f32;
                    let k001 = ((count as f32 * 0.001).ceil() as usize).max(1).min(count);
                    self.minute_scratch[..k01].select_nth_unstable_by(k001 - 1, |a, b| b.total_cmp(a));
                    let low_01 = self.minute_scratch[..k001].iter().sum::<f32>() / k001 as f32;
                    let longest_m = self.minute_scratch[..k001].iter().copied().fold(0.0f32, f32::max);
                    let fmt_pair = |m: f32| {
                        let f = format!("{:.0} {fps_unit}", 1000.0 / m.max(0.001));
                        let t = if m < 99.95 { format!("{m:.1} ms") } else { format!("{m:.0} ms") };
                        (f, t)
                    };
                    let (a, b) = fmt_pair(low_1);
                    let (c, d) = fmt_pair(low_01);
                    let (e, f) = fmt_pair(longest_m);
                    (a, b, c, d, e, f, low_1, low_01, longest_m)
                } else {
                    ("-".into(), "-".into(), "-".into(), "-".into(), "-".into(), "-".into(), 0.0, 0.0, 0.0)
                };

            let [made, loaded, making, waiting] = crate::pipeline::host_counts();
            let (limit_label, limit_accent) = classify_bottleneck(BottleneckInput {
                vram_used: vram.map_or(0, |g| g[0][1]),
                vram_target: target.unwrap_or(0),
                vram_budget: vram.map_or(0, |g| g[0][0]),
                shared_used: vram.map_or(0, |g| g[1][1]),
                dynamic_stage: dyn_stage,
                pipelines_making: making.max(waiting),
                fps: fps_val,
                cap_fps: crate::frame::cap_fps(),
                gpu_busy: busy,
            });

            // VRAM pool breakdown
            let mut vram_pools = Vec::new();
            let mut vram_budget_share = None;
            if let Some(g) = vram {
                let budget = g[0][0];
                let used = g[0][1];
                let a = crate::hostmem::now();
                let mut parts: Vec<(&str, u64, [u8; 3], bool)> = a
                    .largest(Place::Card)
                    .into_iter()
                    .map(|(p, bytes)| (p.name(), bytes, pool_color(p), false))
                    .collect();
                if a.free[Place::Card as usize] > 0 {
                    parts.push((larp_core::i18n::text("perf.heaps_free"), a.free[Place::Card as usize], POOL_COLOR_FREE, false));
                }
                parts.sort_by_key(|&(_, bytes, _, _)| std::cmp::Reverse(bytes));
                let named = a.total(Place::Card);
                let unnamed = used.saturating_sub(named);
                let scale = budget.max(used).max(named).max(1) as f32;
                vram_budget_share = Some(budget as f32 / scale);
                if unnamed > 0 {
                    let at = parts.iter().position(|p| p.1 < unnamed).unwrap_or(parts.len());
                    parts.insert(at, (larp_core::i18n::text("perf.unnamed_vram"), unnamed, POOL_COLOR_UNNAMED, true));
                }
                const ROW_LEAST: u64 = 64 << 20;
                let small: u64 = parts.iter().filter(|p| p.1 < ROW_LEAST).map(|p| p.1).sum();
                parts.retain(|p| p.1 >= ROW_LEAST);
                if small > 0 {
                    parts.push((larp_core::i18n::text("perf.smaller_pools"), small, POOL_COLOR_OTHER, false));
                }
                for (name, bytes, color, is_unnamed) in parts {
                    vram_pools.push(VramPoolItem {
                        label: name.to_owned(),
                        size_text: size_str(bytes),
                        share: bytes as f32 / scale,
                        color,
                        is_unnamed,
                    });
                }
            }

            let (shared_text, shared_over) = match vram {
                Some(g) if g[1][1] >= 1 << 29 => (
                    Some(format!("{:.1} / {:.1} GB", gb(g[1][1]), gb(g[1][0]))),
                    g[1][1] > g[1][0],
                ),
                _ => (None, false),
            };

            let (stream_text, stream_fixed) = match (crate::pager::effective_budget(), dynamic_stage_tag(dyn_stage)) {
                (Some((bytes, src)), None) => (Some(crate::pager::format_stream_budget(bytes, src)), false),
                (Some((bytes, src)), Some(tag)) => (Some(format!("{} {tag}", crate::pager::format_stream_budget(bytes, src))), true),
                (None, Some(tag)) => (Some(tag.to_owned()), true),
                (None, None) => (None, false),
            };

            let pipelines_text = format!("{}", made + loaded);
            let compiling_text = (waiting > 0).then(|| {
                let queued = waiting.saturating_sub(making);
                larp_core::i18n::format("perf.compiling_detail", &[&making, &queued])
            });

            // Frametime graph Y scaling: smooth p99 ceiling without jittery jumping.
            let mut ft_samples: Vec<f32> = self.times.iter().copied().collect();
            let frametime_top_ms = if ft_samples.len() >= 8 {
                let mut sorted = ft_samples.clone();
                let p99_idx = ((sorted.len() as f32 * 0.99) as usize).min(sorted.len() - 1);
                let (_, p99, _) = sorted.select_nth_unstable_by(p99_idx, f32::total_cmp);
                (*p99 * 1.15).clamp(36.0, 120.0)
            } else {
                ft_samples.iter().copied().fold(36.0f32, f32::max).min(120.0)
            };
            if ft_samples.is_empty() {
                ft_samples.push(16.6);
            }

            // Tier 3 Expert polling (per-core OS query + graphs + CSV logging)
            let ds_io = f32::from_bits(DS_IO_MBS.load(Ordering::Relaxed));
            let ds_hit = f32::from_bits(DS_HIT_PCT.load(Ordering::Relaxed));
            let ds_mb = DS_CACHE_MB.load(Ordering::Relaxed);
            let ds_w_act = DS_WORKERS_ACTIVE.load(Ordering::Relaxed);
            let ds_w_max = DS_WORKERS_MAX.load(Ordering::Relaxed);

            if cur_tier == PerfTier::Expert {
                self.cpu.sample_per_core();
                self.cpu_hist.push_back(if prep_ms.is_finite() { prep_ms } else { 0.0 });
                if self.cpu_hist.len() > EXPERT_GRAPH {
                    self.cpu_hist.pop_front();
                }
                self.gpu_hist.push_back(est_gpu_ms.unwrap_or(0.0));
                if self.gpu_hist.len() > EXPERT_GRAPH {
                    self.gpu_hist.pop_front();
                }
                self.io_hist.push_back(if ds_io.is_finite() { ds_io.max(0.0) } else { 0.0 });
                if self.io_hist.len() > EXPERT_GRAPH {
                    self.io_hist.pop_front();
                }
            }

            // Opt-in CSV telemetry logging
            let (logging_active, logging_elapsed_secs) = {
                let mut log_guard = CSV_LOGGER.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(logger) = log_guard.as_mut() {
                    let secs = logger.started.elapsed().as_secs();
                    logger.write_row(
                        cur_tier as u8,
                        fps_val.unwrap_or(0.0),
                        frame_ms_val.unwrap_or(0.0),
                        l1_v,
                        l01_v,
                        lm_v,
                        cpu_pct.unwrap_or(0.0),
                        if prep_ms.is_finite() { prep_ms } else { 0.0 },
                        gpu_pct.unwrap_or(0.0),
                        est_gpu_ms.unwrap_or(0.0),
                        gb(resident),
                        gb(commit),
                        vram.map_or(0.0, |g| gb(g[0][1])),
                        if ds_io.is_finite() { ds_io } else { 0.0 },
                        if ds_hit.is_finite() { ds_hit } else { 0.0 },
                    );
                    set_telemetry_logging_state(true, secs);
                    (true, secs)
                } else {
                    set_telemetry_logging_state(false, 0);
                    (false, 0)
                }
            };

            let (peak_idx, peak_pct) = self
                .cpu
                .core_loads
                .iter()
                .enumerate()
                .max_by(|a, b| a.1.total_cmp(b.1))
                .map_or((0, 0.0f32), |(i, &v)| (i, v));
            let peak_core_text = format!("Peak C{peak_idx:02}: {peak_pct:.0}%");

            let dual_top_ms = self
                .cpu_hist
                .iter()
                .chain(self.gpu_hist.iter())
                .copied()
                .fold(20.0f32, f32::max);
            let io_top_mbs = self.io_hist.iter().copied().fold(32.0f32, f32::max);
            let io_mbs_text = if ds_io.is_finite() && ds_io >= 0.0 {
                format!("{ds_io:.1} MB/s")
            } else {
                "0.0 MB/s".to_owned()
            };

            let (diag_gfx_ms, diag_cmp_ms) = match pass_ms {
                Some((gfx, cmp)) => (format!("{gfx:.2} ms"), format!("{cmp:.2} ms")),
                None => ("—".to_owned(), "—".to_owned()),
            };
            let diag_ds_hit = if ds_hit.is_finite() {
                format!("{ds_hit:.1}% ({ds_mb} MB)")
            } else {
                format!("— ({ds_mb} MB)")
            };
            let diag_ds_workers = if ds_w_max > 0 {
                format!("{ds_w_act}/{ds_w_max}")
            } else {
                "—".to_owned()
            };

            let (d_mode, d_ms) = crate::denoise::telemetry();
            let denoise_row = if d_mode == crate::denoise::RayDenoiserMode::Off {
                None
            } else {
                let lbl = d_mode.short_label();
                Some(match d_ms {
                    Some(ms) => format!("{lbl} · {ms:.2} ms"),
                    None => format!("{lbl} · —"),
                })
            };

            PerfScene {
                tier: cur_tier,
                layout: expert_layout(),
                blur: interface_blur_on(),
                fps_text,
                gen_fps_text,
                frame_ms_text,
                cpu_pct,
                cpu_pct_text,
                cpu_ms_text: cpu_ms_text.clone(),
                gpu_pct,
                gpu_pct_text,
                gpu_ms_text: if cur_tier == PerfTier::Expert {
                    est_gpu_ms.map_or_else(|| "—".to_owned(), |m| format!("{m:.1} ms"))
                } else {
                    gpu_ms_text
                },
                ram_text,
                bar_vram_text,
                vram_text,
                vram_over_budget,
                low_1_fps,
                low_1_ms,
                low_01_fps,
                low_01_ms,
                longest_fps,
                longest_ms,
                limit_label: limit_label.to_owned(),
                limit_accent,
                frame_gen_text,
                frametime_samples: ft_samples,
                frametime_top_ms,
                cpu_samples: self.cpu_hist.iter().copied().collect(),
                gpu_samples: self.gpu_hist.iter().copied().collect(),
                gpu_samples_real: pass_ms.is_some(),
                dual_top_ms,
                io_samples: self.io_hist.iter().copied().collect(),
                io_top_mbs,
                io_mbs_text,
                vram_budget_share,
                vram_pools,
                shared_text,
                shared_over,
                stream_text,
                stream_fixed,
                pipelines_text: pipelines_text.clone(),
                compiling_text,
                build_label: super::BUILD_LABEL.get().cloned(),
                core_loads: if cur_tier == PerfTier::Expert {
                    self.cpu.core_loads.clone()
                } else {
                    Vec::new()
                },
                phys_cores: self.cpu.phys_cores,
                log_cores: self.cpu.cores,
                peak_core_text,
                diag_gfx_ms,
                diag_cmp_ms,
                diag_prep_ms: cpu_ms_text.clone(),
                diag_ds_hit,
                diag_ds_workers,
                diag_pipelines: pipelines_text,
                denoise_row,
                logging_active,
                logging_elapsed_secs,
                log_path_text: crate::overlay::scene::telemetry_logging_path(),
                lbl_1p_low: tr("perf.1pct_low", "1% Low"),
                lbl_01p_low: tr("perf.01pct_low", "0.1% Low"),
                lbl_longest: tr("perf.longest", "Longest"),
                lbl_limit: tr("perf.limit", "Limit"),
                lbl_frame_gen: tr("perf.frame_gen", "Frame Gen"),
                lbl_shared: tr("perf.shared", "Shared"),
                lbl_stream: tr("perf.stream", "Stream"),
                lbl_pipelines: tr("perf.pipelines", "Pipelines"),
                lbl_compiling: tr("perf.compiling", "Compiling"),
                lbl_diag_title: tr("perf.diag.title", "DIAGNOSTICS"),
                lbl_cpu_vs_gpu: tr("perf.diag.cpu_vs_gpu", "CPU vs GPU"),
                lbl_streaming_io: tr("perf.diag.streaming_io", "Streaming I/O"),
                lbl_per_core: tr("perf.diag.per_core", "PER-CORE CPU"),
                lbl_breakdown: tr("perf.diag.breakdown", "PIPELINE & QUEUE BREAKDOWN"),
                lbl_primary_limit: tr("perf.diag.primary_limit", "Primary Limit"),
                lbl_gfx_queue: tr("perf.diag.gfx_queue", "Graphics Queue"),
                lbl_cmp_queue: tr("perf.diag.cmp_queue", "Compute Queue"),
                lbl_cpu_prep: tr("perf.diag.cpu_prep", "CPU Prep / Lists"),
                lbl_ds_hit: tr("perf.diag.ds_hit", "DStorage Inflate Hit"),
                lbl_ds_workers: tr("perf.diag.ds_workers", "DStorage Workers"),
                lbl_log_off: tr("perf.diag.log_off", "Log: Off"),
                lbl_log_active: tr("perf.diag.log_active", "Log: Active"),
                lbl_fps_unit: fps_unit,
            }
        }
    }

    type PanelMemSample = (u64, u64, Option<[[u64; 4]; 2]>, Option<u64>);

    fn panel_thread_enabled() -> bool {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| std::env::var("LARP_OPT_PANEL_THREAD").as_deref() != Ok("0"))
    }

    fn sample_panel_memory_live() -> PanelMemSample {
        let resident = crate::host::private_resident();
        let commit = crate::host::private_bytes();
        let vram = crate::host::host().and_then(|h| h.video_memory_groups());
        let target = vram.map(|g| crate::cardmem::figures().map_or(g[0][0], |f| f.target()));
        (resident, commit, vram, target)
    }

    /// Reads the latest RAM & DXGI VRAM figures sampled off the Present thread
    /// (`LARP_OPT_PANEL_THREAD=0` reverts to synchronous Present-thread polling).
    fn sample_panel_memory_cached() -> PanelMemSample {
        static STARTED: std::sync::OnceLock<()> = std::sync::OnceLock::new();
        static CACHE: Mutex<PanelMemSample> = Mutex::new((0, 0, None, None));

        STARTED.get_or_init(|| {
            let _ = std::thread::Builder::new()
                .name("larp-panel-mem".into())
                .spawn(|| loop {
                    if STATE.load(Ordering::Relaxed) == 0 {
                        std::thread::sleep(Duration::from_millis(500));
                        continue;
                    }
                    let sample = sample_panel_memory_live();
                    *CACHE.lock().unwrap_or_else(|e| e.into_inner()) = sample;
                    std::thread::sleep(Duration::from_millis(250));
                });
        });

        *CACHE.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn classify_bottleneck_prioritizes_vram_shaders_cap_and_compute_balance() {
            const GB: u64 = 1 << 30;
            let base = BottleneckInput {
                vram_used: 6 * GB,
                vram_target: 7 * GB,
                vram_budget: 8 * GB,
                shared_used: 0,
                dynamic_stage: 0,
                pipelines_making: 0,
                fps: Some(45.0),
                cap_fps: Some(60.0),
                gpu_busy: 95.0,
            };

            assert_eq!(classify_bottleneck(BottleneckInput { vram_used: 8 * GB + 1, pipelines_making: 3, fps: Some(60.0), ..base }).0, "VRAM!");
            assert_eq!(classify_bottleneck(BottleneckInput { vram_used: 7 * GB + 1, dynamic_stage: 3, pipelines_making: 2, ..base }).0, "VRAM!");
            assert_eq!(classify_bottleneck(BottleneckInput { vram_used: 7 * GB + 1, dynamic_stage: 2, ..base }).0, "GPU");
            assert_eq!(classify_bottleneck(BottleneckInput { vram_used: 7 * GB, shared_used: 2 * GB, pipelines_making: 1, ..base }).0, "VRAM!");
            assert_eq!(classify_bottleneck(BottleneckInput { vram_used: 7 * GB - 1, shared_used: 2 * GB, ..base }).0, "GPU");
            assert_eq!(classify_bottleneck(BottleneckInput { pipelines_making: 4, fps: Some(60.0), gpu_busy: 50.0, ..base }), ("Shaders", Accent::Warning));
            assert_eq!(classify_bottleneck(BottleneckInput { fps: Some(58.5), cap_fps: Some(60.0), gpu_busy: 40.0, ..base }), ("CAP", Accent::Healthy));
            assert_eq!(classify_bottleneck(BottleneckInput { gpu_busy: 90.0, ..base }), ("GPU", Accent::Critical));
            assert_eq!(classify_bottleneck(BottleneckInput { gpu_busy: 84.9, ..base }), ("CPU", Accent::Warning));
            assert_eq!(classify_bottleneck(BottleneckInput { gpu_busy: 85.0, ..base }), ("GPU/CPU", Accent::Primary));
            assert_eq!(classify_bottleneck(BottleneckInput { gpu_busy: f32::NAN, ..base }), ("--", Accent::Muted));
        }

        #[test]
        fn cpu_percent_math_and_clamping() {
            assert_eq!(cpu_percent(40_000_000, Duration::from_secs(1), 8), Some(50.0));
            assert_eq!(cpu_percent(100_000_000, Duration::from_secs(1), 4), Some(100.0));
            assert_eq!(cpu_percent(10_000_000, Duration::ZERO, 8), None);
            assert_eq!(cpu_percent(10_000_000, Duration::from_secs(1), 0), None);
        }

        #[test]
        fn perf_tier_four_state_cycle_reaches_all_tiers() {
            assert_eq!(PerfTier::Off.next(), PerfTier::CompactBar);
            assert_eq!(PerfTier::CompactBar.next(), PerfTier::Standard);
            assert_eq!(PerfTier::Standard.next(), PerfTier::Expert);
            assert_eq!(PerfTier::Expert.next(), PerfTier::Off);
        }
    }
}
