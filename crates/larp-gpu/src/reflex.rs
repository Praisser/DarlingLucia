//! Reflex (NVIDIA's low latency mode): the driver holds the title's update
//! thread at the start of a game tick until the card can take the frame that
//! tick makes, so the frame's input is read as late as it can be and no
//! frame waits in the queue behind another.
//!
//! The driver needs two things from an application: a call in which it may
//! sleep, just before a frame's simulation reads its input, and markers that
//! say where a frame's simulation, its submission and its present begin and
//! end, each with the frame's number. The title has neither (a console has
//! no such driver), so the layer gives both from what it knows of the
//! title's frame:
//!
//! - The sleep and the simulation's markers stand around the title's
//!   in-game tick (`larp_game::hooks::Hooks::ingame_tick`), on its update
//!   thread: the tick runs the job graph that reads the pads, updates the
//!   game, then waits for the render thread and builds the frame's draws.
//! - The submission begins where the title's submit thread begins a frame
//!   (the origin event, [`crate::frame`]) and ends at its present; the
//!   present's markers stand around the layer's present of it. With frame
//!   generation that is where the frame is handed over: the driver puts the
//!   number on the swap chain's next present, whichever picture that shows.
//!
//! A frame's number is given at its tick and has to stand on its present,
//! which another thread makes a tick or two later. It goes there with the
//! frame, by the three places where the title hands a frame on:
//!
//! - The update thread flips the frame heaps once in the tick, when the
//!   render thread has finished the frame before and before it is let into
//!   this one ([`frame_built`]): the tick's number waits there for the
//!   render thread. A number still waiting from an earlier flip is of a
//!   frame the render thread never began.
//! - The render thread begins a frame by posting its token item to the
//!   submit thread ([`frame_posted`], `Hooks::post_frame_token`): the
//!   number joins a queue in the items' order, or with no number waiting
//!   (a frame no tick built: the loading screen) a new one does.
//! - The submit thread runs that item as the origin event and takes the
//!   queue's oldest number; the present that follows carries it.
//!
//! A tick that builds no frame (a change of the game's state) marks a
//! simulation whose number no present takes.
//!
//! The calls are NVAPI's (`nvapi64.dll`): the driver's own on Windows, and
//! under Proton dxvk-nvapi's, which hands them to vkd3d-proton's low latency
//! device (`VK_NV_low_latency2`). dxvk-nvapi numbers the frames anew in the
//! order it first sees each; vkd3d-proton takes the number 0 as none,
//! expects the presents' numbers to rise, and gives each submission the
//! lowest number of a simulation start above the last present's end. Numbers
//! from one counter, first marked at their ticks and presented in the ticks'
//! order, meet all of it; where frames of ticks and frames of none mix (into
//! and out of the loading screen) a present can come out of order, and
//! vkd3d-proton then leaves it without a number.
//!
//! The mode is asked for ([`set`]: off, on, or on with boost, which also
//! holds the card at its highest clock whatever the load) by the layer's
//! settings, at the start and from its menu while the title runs. What is
//! asked for is given to the driver by the title's thread that next comes
//! to a tick, an origin event or a present, so NVAPI is first called where
//! the host device is sure to be there, and is not loaded at all while the
//! mode stays off.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::Instant;

use windows::core::Interface;

/// NVAPI's functions, by their numbers for `nvapi_QueryInterface`.
const INITIALIZE: u32 = 0x0150_E828;
const SET_SLEEP_MODE: u32 = 0xAC1C_A9E0;
const SLEEP: u32 = 0x852C_D1D2;
const SET_LATENCY_MARKER: u32 = 0xD998_4C05;
const GET_LATENCY: u32 = 0x1A58_7F9C;

/// `NV_LATENCY_RESULT_PARAMS_V1::FrameReport`.
#[repr(C)]
#[derive(Clone, Copy)]
struct FrameReport {
    frame: u64,
    input_sample: u64,
    simulation: [u64; 2],
    submit: [u64; 2],
    present: [u64; 2],
    driver: [u64; 2],
    os_queue: [u64; 2],
    gpu_start: u64,
    gpu_end: u64,
    gpu_active_us: u32,
    gpu_frame_us: u32,
    reserved: [u8; 120],
}

impl FrameReport {
    const ZERO: Self = Self {
        frame: 0,
        input_sample: 0,
        simulation: [0; 2],
        submit: [0; 2],
        present: [0; 2],
        driver: [0; 2],
        os_queue: [0; 2],
        gpu_start: 0,
        gpu_end: 0,
        gpu_active_us: 0,
        gpu_frame_us: 0,
        reserved: [0; 120],
    };

    fn has_gpu_times(&self) -> bool {
        self.gpu_start != 0 && self.gpu_end > self.gpu_start && self.gpu_active_us != 0
    }
}

const REPORTS: usize = 64;

#[repr(C)]
struct LatencyResults {
    version: u32,
    reports: [FrameReport; REPORTS],
    reserved: [u8; 32],
}

const _: () = {
    use std::mem::offset_of;
    assert!(size_of::<FrameReport>() == 240);
    assert!(offset_of!(FrameReport, gpu_start) == 96);
    assert!(offset_of!(FrameReport, gpu_active_us) == 112);
    assert!(offset_of!(FrameReport, gpu_frame_us) == 116);
    assert!(size_of::<LatencyResults>() == 15_400 && align_of::<LatencyResults>() == 8);
};

/// `LARP_REFLEX_CPU_SLEEP` policy: auto-pauses raw NVAPI sleep while CPU-bound
/// (with 88%/96% GPU-busy hysteresis) to avoid starving FPS in CPU-limited scenes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CpuSleepPolicy {
    Auto,
    Always,
    Never,
}

fn parse_cpu_sleep_policy(raw: Option<&str>) -> CpuSleepPolicy {
    let Some(s) = raw else { return CpuSleepPolicy::Auto };
    match s.trim().to_ascii_lowercase().as_str() {
        "always" | "1" | "on" | "force" => CpuSleepPolicy::Always,
        "never" | "0" | "off" | "no" => CpuSleepPolicy::Never,
        _ => CpuSleepPolicy::Auto,
    }
}

fn cpu_sleep_policy() -> CpuSleepPolicy {
    static POLICY: OnceLock<CpuSleepPolicy> = OnceLock::new();
    *POLICY.get_or_init(|| {
        let p = parse_cpu_sleep_policy(std::env::var("LARP_REFLEX_CPU_SLEEP").ok().as_deref());
        tracing::info!(policy = ?p, "Reflex: CPU-bound auto-pause policy (LARP_REFLEX_CPU_SLEEP)");
        p
    })
}

const STALE_REPORTS: u64 = 32;
const WINDOW: usize = 4;
const SHARE_FRAMES: usize = 16;
const CALM_FRAMES: u32 = 32;
const BUSY_FRAMES: u32 = 3 * WINDOW as u32 + 1;
const SHORT_STRETCH: u32 = 240;
const CALM_MOST: u32 = 128;
const EASE_FRAMES: u32 = 128;
/// 88% pause threshold / 96% resume threshold hysteresis prevents oscillation on brief RT bursts.
const BUSY_PERCENT: [u64; 2] = [88, 96];
const PRESENT_US_THRESH: [u64; 2] = [2_000, 5_000];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BusyReading {
    busy: u64,
    newest: u64,
}

fn gpu_busy_percent(reports: &[FrameReport; REPORTS], presented: u64, last_issued: u64) -> Option<BusyReading> {
    let mut own: Vec<&FrameReport> = Vec::with_capacity(REPORTS);
    for r in reports {
        if r.frame != 0 && r.frame <= presented && r.frame <= last_issued {
            own.push(r);
        }
    }
    if own.len() < WINDOW {
        return None;
    }
    let mut from = own.len() - WINDOW;
    let newest = &own[from..];
    if newest.windows(2).any(|p| p[0].frame >= p[1].frame) {
        return None;
    }
    let timed = |r: &FrameReport| r.has_gpu_times() && r.gpu_frame_us != 0;
    if newest.iter().any(|r| !timed(r)) {
        return None;
    }
    while from > 0 && own.len() - from < SHARE_FRAMES {
        let older = own[from - 1];
        if older.frame >= own[from].frame || !timed(older) {
            break;
        }
        from -= 1;
    }
    let counted = &own[from..];
    let span: u64 = counted.iter().map(|r| u64::from(r.gpu_frame_us)).sum();
    if span == 0 {
        return None;
    }
    let active: u64 = counted.iter().map(|r| u64::from(r.gpu_active_us)).sum();
    let newest_frame = newest[WINDOW - 1].frame;
    if presented.wrapping_sub(newest_frame) > STALE_REPORTS {
        return None;
    }
    Some(BusyReading { busy: (active * 100 / span).min(100), newest: newest_frame })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BoundChange {
    CpuBoundBegins,
    GpuBoundResumes,
}

struct CpuBound {
    presents: [u64; WINDOW],
    at: usize,
    calm: u32,
    need: u32,
    busy_streak: u32,
    eased: u32,
    without: Option<u32>,
}

impl CpuBound {
    const fn new() -> Self {
        Self {
            presents: [0; WINDOW],
            at: 0,
            calm: 0,
            need: CALM_FRAMES,
            busy_streak: 0,
            eased: 0,
            without: None,
        }
    }

    fn avg_present_us(&self) -> u64 {
        self.presents.iter().sum::<u64>() / WINDOW as u64
    }

    fn frame(&mut self, present_us: u64, busy: Option<u64>, fg_held: bool) -> Option<BoundChange> {
        self.presents[self.at] = present_us;
        self.at = (self.at + 1) % WINDOW;
        let full = busy.is_some_and(|b| b >= BUSY_PERCENT[1]);
        self.busy_streak = if full { self.busy_streak.saturating_add(1) } else { 0 };
        let level = usize::from(self.without.is_some());
        let needs_sleep = if fg_held {
            true
        } else if let Some(b) = busy {
            let present_blocked = self.avg_present_us() >= PRESENT_US_THRESH[level];
            let gpu_hot = b >= BUSY_PERCENT[level] && (level == 0 || self.busy_streak >= BUSY_FRAMES);
            present_blocked || gpu_hot
        } else {
            true
        };
        let Some(frames) = self.without else {
            self.calm = if !needs_sleep { self.calm + 1 } else { 0 };
            if !needs_sleep {
                self.eased += 1;
            } else {
                self.eased = self.eased.saturating_sub(1);
            }
            if self.eased >= EASE_FRAMES {
                self.eased = 0;
                self.need = (self.need / 2).max(CALM_FRAMES);
            }
            if self.calm < self.need {
                return None;
            }
            self.calm = 0;
            self.without = Some(0);
            return Some(BoundChange::CpuBoundBegins);
        };
        if !needs_sleep {
            let next = frames.saturating_add(1);
            self.without = Some(next);
            if next >= SHORT_STRETCH {
                self.need = CALM_FRAMES;
            }
            return None;
        }
        if !fg_held && frames < SHORT_STRETCH {
            self.need = (self.need * 2).min(CALM_MOST);
        }
        self.eased = 0;
        self.without = None;
        Some(BoundChange::GpuBoundResumes)
    }
}

struct Watch {
    bound: CpuBound,
    reading: Option<BusyReading>,
    seen: u64,
    next: usize,
    results: LatencyResults,
}

impl Watch {
    const fn new() -> Self {
        Self {
            bound: CpuBound::new(),
            reading: None,
            seen: 0,
            next: 0,
            results: LatencyResults { version: 0, reports: [FrameReport::ZERO; REPORTS], reserved: [0; 32] },
        }
    }

    fn reset(&mut self) {
        self.bound = CpuBound::new();
        self.reading = None;
        self.seen = 0;
        self.next = 0;
    }

    fn poll(&mut self, api: &Api, presented: u64) {
        let Some(get_latency) = api.latency else {
            self.reading = None;
            return;
        };
        self.results.reports.fill(FrameReport::ZERO);
        self.results.version = version::<LatencyResults>();
        // SAFETY: live host device and versioned `LatencyResults`.
        let status = unsafe { get_latency(api.device as *mut c_void, &mut self.results) };
        let parsed = if status == 0 {
            gpu_busy_percent(&self.results.reports, presented, LAST.load(Relaxed).max(presented))
        } else {
            None
        };
        let Some(r) = parsed else {
            self.reading = None;
            return;
        };
        if r.newest <= self.seen && self.bound.without.is_none() {
            self.reading = None;
            return;
        }
        self.seen = self.seen.max(r.newest);
        self.reading = Some(r);
    }
}

static WATCH: Mutex<Watch> = Mutex::new(Watch::new());
static CPU_BOUND: AtomicBool = AtomicBool::new(false);
static NVAPI_PAUSED: AtomicBool = AtomicBool::new(false);
/// True while in a loading/menu stretch (non-ticked presents or `lift(true)`) so
/// returning to gameplay resets NVAPI sleep cadence cleanly instead of poisoning 2k-4k frames.
static IN_LIGHT_STRETCH: AtomicBool = AtomicBool::new(false);
static PRESENT_START_AT: Mutex<Option<Instant>> = Mutex::new(None);

/// `NV_SET_SLEEP_MODE_PARAMS_V1`.
#[repr(C)]
struct SleepMode {
    version: u32,
    low_latency: u8,
    boost: u8,
    /// The shortest frame the driver's sleep allows, 0 for no limit.
    minimum_interval_us: u32,
    use_markers: u8,
    use_min_queue_time: u8,
    reserved: [u8; 30],
}

/// `NV_LATENCY_MARKER_PARAMS_V1`.
#[repr(C)]
struct Marker {
    version: u32,
    frame: u64,
    kind: u32,
    reserved0: u64,
    reserved: [u8; 56],
}

const _: () = assert!(size_of::<SleepMode>() == 44 && size_of::<Marker>() == 88);

/// A structure's version word: its size, and version 1 above it.
const fn version<T>() -> u32 {
    size_of::<T>() as u32 | 1 << 16
}

/// `NV_LATENCY_MARKER_TYPE`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
enum Kind {
    SimulationStart = 0,
    SimulationEnd = 1,
    SubmitStart = 2,
    SubmitEnd = 3,
    PresentStart = 4,
    PresentEnd = 5,
}

struct Api {
    /// Through Streamline (`crate::slfg`, whose frame generation needs its
    /// Reflex): the NVAPI fields are not used.
    streamline: bool,
    /// The host device (it lives as long as the process), as NVAPI takes it.
    device: usize,
    set_sleep_mode: unsafe extern "C" fn(*mut c_void, *mut SleepMode) -> i32,
    sleep: unsafe extern "C" fn(*mut c_void) -> i32,
    marker: unsafe extern "C" fn(*mut c_void, *mut Marker) -> i32,
    latency: Option<unsafe extern "C" fn(*mut c_void, *mut LatencyResults) -> i32>,
}

/// What the driver's low latency mode is asked to be.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Mode {
    Off = 0,
    On = 1,
    /// On, and the card held at its highest clock.
    Boost = 2,
}

/// NVAPI's calls, or why there are none; looked for when the mode is first
/// asked to be on.
static API: OnceLock<Result<Api, String>> = OnceLock::new();
/// The mode asked for, the one last given to the driver (`NONE` before the
/// first), and whether the driver has the mode on.
static WANTED: AtomicU8 = AtomicU8::new(Mode::On as u8);
static LIFT: AtomicBool = AtomicBool::new(false);
static GIVEN: AtomicU8 = AtomicU8::new(NONE);
static ACTIVE: AtomicBool = AtomicBool::new(false);
const NONE: u8 = u8::MAX;

/// Live pre-tick Reflex sleep state: `0` = uninitialized (read `LARP_REFLEX_SLEEP`),
/// `1` = off (skip sleep, keep markers active), `2` = on.
static SLEEP_STATE: AtomicU8 = AtomicU8::new(0);

/// Parses `LARP_REFLEX_SLEEP`: disabled by default to avoid pre-tick CPU sleep
/// starving the GPU on 6-core CPUs; `1`/`on`/`true`/`yes` enables pre-tick
/// Reflex sleep while keeping Reflex mode and PCL/NVAPI markers active.
fn parse_reflex_sleep_env(value: Option<&str>) -> bool {
    let Some(raw) = value else { return false };
    matches!(raw.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true" | "yes")
}

/// Whether `tick_begin` calls `slfg::reflex_sleep` / `NvAPI_D3D_Sleep` before
/// each game tick (`LARP_REFLEX_SLEEP=0` or F10 toggle keeps markers active
/// without sleeping).
pub fn sleep_enabled() -> bool {
    let state = SLEEP_STATE.load(Relaxed);
    if state != 0 {
        return state == 2;
    }
    let from_env = parse_reflex_sleep_env(std::env::var("LARP_REFLEX_SLEEP").ok().as_deref());
    let encoded = if from_env { 2 } else { 1 };
    match SLEEP_STATE.compare_exchange(0, encoded, Relaxed, Relaxed) {
        Ok(_) => from_env,
        Err(existing) => existing == 2,
    }
}

/// Updates pre-tick Reflex sleep live from the F10 settings menu.
pub fn set_sleep_enabled(on: bool) {
    SLEEP_STATE.store(if on { 2 } else { 1 }, Relaxed);
}

/// Temporarily requests Reflex boost while frames are light (menus / black screens).
/// Leaving a menu or loading screen resets NVAPI sleep cadence so menu pacing does not
/// poison gameplay sleep for thousands of frames.
pub(crate) fn lift(on: bool) {
    let was = LIFT.swap(on, Relaxed);
    if on {
        IN_LIGHT_STRETCH.store(true, Relaxed);
    } else if was {
        reset_after_menu_or_load();
    }
}

/// Resets driver sleep cadence and CPU-bound watch after a menu or loading screen.
fn reset_after_menu_or_load() {
    IN_LIGHT_STRETCH.store(false, Relaxed);
    CPU_BOUND.store(false, Relaxed);
    if let Ok(mut w) = WATCH.try_lock() {
        w.reset();
    }
    if NVAPI_PAUSED.swap(false, Relaxed) || ACTIVE.load(Relaxed) {
        // Force `give()` on the next frame to re-send SleepMode cleanly to the driver.
        GIVEN.store(NONE, Relaxed);
    }
}

fn nvapi_set_paused(api: &Api, pause: bool) {
    if api.streamline || NVAPI_PAUSED.load(Relaxed) == pause {
        return;
    }
    let wanted = wanted_now();
    let boost = !pause && wanted == Mode::Boost as u8;
    let mut mode = SleepMode {
        version: version::<SleepMode>(),
        low_latency: u8::from(!pause),
        boost: u8::from(boost),
        minimum_interval_us: 0,
        use_markers: 1,
        use_min_queue_time: 0,
        reserved: [0; 30],
    };
    // SAFETY: live host device and versioned `SleepMode`.
    if unsafe { (api.set_sleep_mode)(api.device as *mut c_void, &mut mode) } == 0 {
        NVAPI_PAUSED.store(pause, Relaxed);
    } else {
        REFUSED.fetch_add(1, Relaxed);
    }
}

fn should_sleep_now(api: &Api) -> bool {
    if !sleep_enabled() {
        return false;
    }
    if api.streamline || crate::dlssfg::running().is_some() {
        return true;
    }
    match cpu_sleep_policy() {
        CpuSleepPolicy::Always => true,
        CpuSleepPolicy::Never => false,
        CpuSleepPolicy::Auto => !CPU_BOUND.load(Relaxed),
    }
}

/// Asks for `mode`, from any thread at any time.
pub fn set(mode: Mode) {
    WANTED.store(mode as u8, Relaxed);
}

/// `LARP_REFLEX_WITH_XEFG=1` overrides the automatic pause of NVAPI Reflex while
/// Intel XeSS Frame Generation (which runs its own XeLL pacer and doubles DXGI
/// presents) is active.
fn reflex_with_xefg() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("LARP_REFLEX_WITH_XEFG").is_some_and(|v| v == "1"))
}

/// For the settings menu: how the mode stands now.
pub fn status() -> String {
    let wanted = if LIFT.load(Relaxed) {
        Mode::Boost as u8
    } else {
        WANTED.load(Relaxed)
    };
    if crate::xefg::on() && !reflex_with_xefg() {
        return if wanted != Mode::Off as u8 {
            "Paused while XeSS frame generation uses Intel XeLL.".to_owned()
        } else {
            String::new()
        };
    }
    let wanted = wanted_now();
    if GIVEN.load(Relaxed) != wanted {
        return larp_core::i18n::text("status.reflex_next_frame").to_owned();
    }
    match API.get() {
        Some(Err(why)) if wanted != Mode::Off as u8 => larp_core::i18n::format("status.not_there", &[why]),
        _ if wanted != Mode::Off as u8 && !ACTIVE.load(Relaxed) => {
            larp_core::i18n::text("status.reflex_refused").to_owned()
        }
        _ => String::new(),
    }
}

/// The calls while the mode is on. A change of what is asked for is given
/// to the driver first.
/// The mode asked for; at least on while Streamline generates frames,
/// which needs Reflex. For raw NVAPI Reflex, activating `SetSleepMode` +
/// latency markers while skipping `NvAPI_D3D_Sleep` (`LARP_REFLEX_SLEEP=0`)
/// causes the NVIDIA driver to stall `Present()` at 30 Hz (Issue #14), so
/// raw NVAPI Reflex stays off unless pre-tick sleep is enabled.
fn wanted_now() -> u8 {
    let wanted = if LIFT.load(Relaxed) {
        Mode::Boost as u8
    } else {
        WANTED.load(Relaxed)
    };
    if crate::xefg::on() && !reflex_with_xefg() {
        if wanted != Mode::Off as u8 {
            static SAID: AtomicBool = AtomicBool::new(false);
            if !SAID.swap(true, Relaxed) {
                tracing::info!(
                    "Reflex: paused while XeSS frame generation uses Intel XeLL (set LARP_REFLEX_WITH_XEFG=1 to force both)"
                );
            }
        }
        return Mode::Off as u8;
    }
    let streamline_fg = crate::slfg::live() && crate::dlssfg::asked_count() != 0;
    if streamline_fg {
        return if wanted == Mode::Off as u8 { Mode::On as u8 } else { wanted };
    }
    if wanted != Mode::Off as u8 && !sleep_enabled() {
        static WARNED: AtomicBool = AtomicBool::new(false);
        if !WARNED.swap(true, Relaxed) {
            tracing::info!(
                "Reflex: keeping NVAPI low latency off while LARP_REFLEX_SLEEP=0 (avoids 30 Hz driver Present stall; set LARP_REFLEX_SLEEP=1 to enable Reflex)"
            );
        }
        return Mode::Off as u8;
    }
    wanted
}

fn api() -> Option<&'static Api> {
    let wanted = wanted_now();
    if GIVEN.load(Relaxed) != wanted {
        give(wanted);
    }
    if ACTIVE.load(Relaxed) { API.get()?.as_ref().ok() } else { None }
}

/// Gives the mode asked for to the driver: one thread at a time.
#[cold]
fn give(wanted: u8) {
    static GIVING: Mutex<()> = Mutex::new(());
    let _one = GIVING.lock().unwrap_or_else(PoisonError::into_inner);
    if GIVEN.load(Relaxed) == wanted {
        return;
    }
    let on = wanted != Mode::Off as u8;
    // Off with NVAPI never loaded: nothing to tell the driver.
    let api = if on { Some(API.get_or_init(load)) } else { API.get() };
    let active = match api {
        None => false,
        Some(Err(why)) => {
            if on {
                tracing::info!("Reflex: not available: {why}");
            }
            false
        }
        Some(Ok(api)) => {
            let boost = wanted == Mode::Boost as u8;
            let mut mode = SleepMode {
                version: version::<SleepMode>(),
                low_latency: u8::from(on),
                boost: u8::from(boost),
                minimum_interval_us: 0,
                use_markers: 1,
                use_min_queue_time: 0,
                reserved: [0; 30],
            };
            // SAFETY: the host device and a structure of the version it
            // names. The mode is the device's: a swap chain made later
            // takes it.
            let status = if api.streamline {
                crate::slfg::reflex_set(u32::from(on) + u32::from(boost))
            } else {
                unsafe { (api.set_sleep_mode)(api.device as *mut c_void, &mut mode) }
            };
            if status != 0 {
                tracing::warn!(status, "Reflex: NvAPI_D3D_SetSleepMode refused the low latency mode (status -3: the driver has none)");
                false
            } else if on {
                let sleep = sleep_enabled();
                if sleep {
                    tracing::info!(
                        boost,
                        "Reflex: low latency mode on; the update thread sleeps before each game tick for as long as the driver says"
                    );
                } else {
                    tracing::info!(
                        boost,
                        "Reflex: low latency mode on (LARP_REFLEX_SLEEP=0: pre-tick sleep skipped; Reflex/PCL markers stay active)"
                    );
                }
                true
            } else {
                tracing::info!("Reflex: low latency mode off");
                false
            }
        }
    };
    ACTIVE.store(active, Relaxed);
    GIVEN.store(wanted, Relaxed);
}

fn load() -> Result<Api, String> {
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    let host = crate::host::host().ok_or("no host device")?;
    if crate::slfg::reflex_ready() {
        unsafe extern "C" fn unused_mode(_: *mut c_void, _: *mut SleepMode) -> i32 {
            -1
        }
        unsafe extern "C" fn unused_sleep(_: *mut c_void) -> i32 {
            -1
        }
        unsafe extern "C" fn unused_marker(_: *mut c_void, _: *mut Marker) -> i32 {
            -1
        }
        tracing::info!("Reflex: through Streamline (its frame generation needs Streamline's Reflex and PCL markers)");
        return Ok(Api {
            streamline: true,
            device: 0,
            set_sleep_mode: unused_mode,
            sleep: unused_sleep,
            marker: unused_marker,
            latency: None,
        });
    }
    let name: Vec<u16> = "nvapi64.dll\0".encode_utf16().collect();
    // SAFETY: a terminated name.
    let module = unsafe { LoadLibraryW(name.as_ptr()) };
    if module.is_null() {
        return Err("no nvapi64.dll: the card's driver is not NVIDIA's".into());
    }
    // SAFETY: a loaded module and a terminated name.
    let query = unsafe { GetProcAddress(module, c"nvapi_QueryInterface".as_ptr().cast()) }
        .ok_or("nvapi64.dll has no nvapi_QueryInterface")?;
    // SAFETY: NVAPI's one export, which takes a function's number and
    // returns the function or null.
    let query: unsafe extern "C" fn(u32) -> *mut c_void = unsafe { std::mem::transmute(query) };
    let find = |id: u32, name: &str| {
        // SAFETY: as above.
        let f = unsafe { query(id) };
        if f.is_null() { Err(format!("NVAPI has no {name}")) } else { Ok(f) }
    };
    // SAFETY: each is NVAPI's function of that number, with its signature
    // from NVAPI's header.
    let (initialize, set_sleep_mode, sleep, marker) = unsafe {
        (
            std::mem::transmute::<*mut c_void, unsafe extern "C" fn() -> i32>(find(INITIALIZE, "NvAPI_Initialize")?),
            std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void, *mut SleepMode) -> i32>(find(
                SET_SLEEP_MODE,
                "NvAPI_D3D_SetSleepMode",
            )?),
            std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void) -> i32>(find(SLEEP, "NvAPI_D3D_Sleep")?),
            std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void, *mut Marker) -> i32>(find(
                SET_LATENCY_MARKER,
                "NvAPI_D3D_SetLatencyMarker",
            )?),
        )
    };
    let latency_ptr = unsafe { query(GET_LATENCY) };
    let latency = (!latency_ptr.is_null()).then(|| unsafe {
        std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void, *mut LatencyResults) -> i32>(latency_ptr)
    });
    // SAFETY: NVAPI's initialisation, which takes nothing.
    let status = unsafe { initialize() };
    if status != 0 {
        return Err(format!("NvAPI_Initialize: status {status}"));
    }
    Ok(Api {
        streamline: false,
        device: host.device.as_raw() as usize,
        set_sleep_mode,
        sleep,
        marker,
        latency,
    })
}

/// The counter the frames' numbers come from (the first is 1).
static LAST: AtomicU64 = AtomicU64::new(0);

fn number() -> u64 {
    LAST.fetch_add(1, Relaxed) + 1
}

/// The frame of the tick being run (only the update thread ticks), and the
/// last one whose heaps flipped.
static TICK: AtomicU64 = AtomicU64::new(0);
static FLIPPED: AtomicU64 = AtomicU64::new(0);

/// The frame the update thread has built and the render thread has not
/// begun, 0 for none.
static BUILT: AtomicU64 = AtomicU64::new(0);

/// A frame's number, and whether a tick gave it.
type Frame = (u64, bool);

/// Frames whose token item the render thread has posted and the submit
/// thread has not run, oldest first, and the frame the submit thread is in.
#[derive(Default)]
struct Submitting {
    posted: VecDeque<Frame>,
    current: Option<Frame>,
}

/// The render thread ends a frame only when the submit thread has made the
/// present before last (one present is in flight), so more posted frames
/// than this are of items that did not come to the origin event.
const POSTED: usize = 4;

fn submitting() -> std::sync::MutexGuard<'static, Submitting> {
    static SUBMITTING: OnceLock<Mutex<Submitting>> = OnceLock::new();
    SUBMITTING.get_or_init(Mutex::default).lock().unwrap_or_else(PoisonError::into_inner)
}

/// Since the last line: sleeps, their microseconds and the longest; presents
/// that carried a tick's number and those that carried their own; built
/// frames the render thread did not begin and posted ones the submit thread
/// did not; calls NVAPI refused.
static SLEEPS: AtomicU64 = AtomicU64::new(0);
static SLEPT_US: AtomicU64 = AtomicU64::new(0);
static LONGEST_US: AtomicU64 = AtomicU64::new(0);
static OF_A_TICK: AtomicU64 = AtomicU64::new(0);
static OF_THEIR_OWN: AtomicU64 = AtomicU64::new(0);
static NOT_BEGUN: AtomicU64 = AtomicU64::new(0);
static NOT_RUN: AtomicU64 = AtomicU64::new(0);
static REFUSED: AtomicU64 = AtomicU64::new(0);

fn mark(api: &Api, frame: u64, kind: Kind) {
    if api.streamline {
        if crate::slfg::pcl_marker(frame, kind as u32) != 0 {
            REFUSED.fetch_add(1, Relaxed);
        }
        return;
    }
    let mut marker = Marker { version: version::<Marker>(), frame, kind: kind as u32, reserved0: 0, reserved: [0; 56] };
    // SAFETY: the host device and a structure of the version it names.
    if unsafe { (api.marker)(api.device as *mut c_void, &mut marker) } != 0 {
        REFUSED.fetch_add(1, Relaxed);
    }
}

/// The title's update thread is about to run a game tick: the driver's
/// sleep, then the simulation of a new frame begins.
pub fn tick_begin() {
    let Some(api) = api() else { return };
    let frame = number();
    if should_sleep_now(api) {
        let _zone = larp_tracy::zone!("Reflex: the driver's sleep before the game tick");
        let before = Instant::now();
        let refused = if api.streamline {
            crate::slfg::reflex_sleep(frame) != 0
        } else {
            // SAFETY: the host device.
            unsafe { (api.sleep)(api.device as *mut c_void) != 0 }
        };
        if refused {
            REFUSED.fetch_add(1, Relaxed);
        }
        let slept = before.elapsed().as_micros() as u64;
        SLEEPS.fetch_add(1, Relaxed);
        SLEPT_US.fetch_add(slept, Relaxed);
        LONGEST_US.fetch_max(slept, Relaxed);
    }
    TICK.store(frame, Relaxed);
    mark(api, frame, Kind::SimulationStart);
}

/// The game tick [`tick_begin`] opened has returned.
pub fn tick_end() {
    let frame = TICK.swap(0, Relaxed);
    if frame != 0
        && let Some(api) = api()
    {
        mark(api, frame, Kind::SimulationEnd);
    }
}

/// The update thread flips the frame heaps: the tick it is in has a frame
/// for the render thread. End Reflex simulation at the first frame-heap flip
/// (with `tick_end` as fallback) so simulation latency reflects game work
/// rather than post-flip wait.
pub fn frame_built() {
    let frame = TICK.load(Relaxed);
    if frame != 0 && FLIPPED.swap(frame, Relaxed) != frame {
        if TICK.compare_exchange(frame, 0, Relaxed, Relaxed).is_ok()
            && let Some(api) = api()
        {
            mark(api, frame, Kind::SimulationEnd);
        }
        if BUILT.swap(frame, Relaxed) != 0 {
            NOT_BEGUN.fetch_add(1, Relaxed);
        }
    }
}

/// The render thread posts a frame's token item, with the token the frame's
/// record has: 0 for a new frame, whose item the submit thread runs as the
/// origin event. A record that has its token is shown again with no origin
/// event; its present takes a number of its own.
pub fn frame_posted(token: u64) {
    let built = BUILT.swap(0, Relaxed);
    if token != 0 {
        NOT_BEGUN.fetch_add(u64::from(built != 0), Relaxed);
        return;
    }
    if !ACTIVE.load(Relaxed) {
        return;
    }
    let frame = if built != 0 { (built, true) } else { (number(), false) };
    let mut submitting = submitting();
    submitting.posted.push_back(frame);
    while submitting.posted.len() > POSTED {
        submitting.posted.pop_front();
        NOT_RUN.fetch_add(1, Relaxed);
    }
}

/// The title's submit thread begins a frame at the origin event: the oldest
/// posted one, or with none posted one of its own.
pub(crate) fn submit_begin() {
    let Some(api) = api() else { return };
    let frame = {
        let mut submitting = submitting();
        let frame = submitting.posted.pop_front().unwrap_or_else(|| (number(), false));
        submitting.current = Some(frame);
        frame.0
    };
    mark(api, frame, Kind::SubmitStart);
}

/// Tracks Reflex present-path markers for one title present so `SubmitEnd`
/// fires when GPU submission finishes and `PresentStart`/`PresentEnd` wrap
/// `swap_chain.Present` *after* `slfg::before_present` tags the frame.
pub(crate) struct Present {
    frame: u64,
    submit_ended: bool,
    present_started: bool,
    present_ended: bool,
}

impl Present {
    pub(crate) const fn inactive() -> Self {
        Self {
            frame: 0,
            submit_ended: false,
            present_started: false,
            present_ended: false,
        }
    }

    pub(crate) const fn is_active(&self) -> bool {
        self.frame != 0
    }

    fn mark_submit_end(&mut self) -> Option<Kind> {
        if self.frame != 0 && !self.submit_ended {
            self.submit_ended = true;
            Some(Kind::SubmitEnd)
        } else {
            None
        }
    }

    fn mark_swap_start(&mut self) -> ([Option<Kind>; 2], usize) {
        if self.frame == 0 || self.present_started {
            return ([None, None], 0);
        }
        let mut kinds = [None, None];
        let mut len = 0;
        if let Some(kind) = self.mark_submit_end() {
            kinds[len] = Some(kind);
            len += 1;
        }
        self.present_started = true;
        kinds[len] = Some(Kind::PresentStart);
        len += 1;
        (kinds, len)
    }

    fn mark_swap_end(&mut self) -> Option<Kind> {
        if self.frame != 0 && self.present_started && !self.present_ended {
            self.present_ended = true;
            Some(Kind::PresentEnd)
        } else {
            None
        }
    }

    fn finish_markers(&mut self) -> Option<Kind> {
        if self.present_started {
            self.mark_swap_end()
        } else {
            self.mark_submit_end()
        }
    }

    pub(crate) fn submit_end(&mut self) {
        if let Some(kind) = self.mark_submit_end()
            && let Some(api) = api()
        {
            mark(api, self.frame, kind);
        }
    }

    pub(crate) fn swap_start(&mut self) {
        let (kinds, len) = self.mark_swap_start();
        if len != 0
            && let Some(api) = api()
        {
            for kind in kinds[..len].iter().flatten() {
                mark(api, self.frame, *kind);
            }
        }
    }

    pub(crate) fn swap_end(&mut self) {
        if let Some(kind) = self.mark_swap_end()
            && let Some(api) = api()
        {
            mark(api, self.frame, kind);
        }
    }

    pub(crate) fn finish(mut self) {
        let present_us = PRESENT_START_AT
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
            .map_or(0, |t| t.elapsed().as_micros() as u64);
        let frame = self.frame;
        if let Some(kind) = self.finish_markers()
            && let Some(api) = api()
        {
            mark(api, frame, kind);
        }
        if frame != 0
            && let Some(api) = api()
            && !api.streamline
            && cpu_sleep_policy() == CpuSleepPolicy::Auto
        {
            let fg_held = crate::dlssfg::running().is_some()
                || (crate::slfg::live() && crate::dlssfg::asked_count() != 0);
            let mut watch = WATCH.lock().unwrap_or_else(PoisonError::into_inner);
            let due = watch.next == 0;
            watch.next = if due { WINDOW - 1 } else { watch.next - 1 };
            if due {
                watch.poll(api, frame);
            }
            let busy = watch.reading.map(|r| r.busy);
            if let Some(change) = watch.bound.frame(present_us, busy, fg_held) {
                let cpu_bound = change == BoundChange::CpuBoundBegins;
                CPU_BOUND.store(cpu_bound, Relaxed);
                drop(watch);
                nvapi_set_paused(api, cpu_bound);
                tracing::info!(
                    cpu_bound,
                    ?busy,
                    present_us,
                    "Reflex: CPU-bound auto-pause state changed"
                );
            }
        }
    }
}

/// The title presents: pops the frame number and publishes [`presenting`] so
/// `crate::slfg::before_present` tags the right frame, while deferring
/// `SubmitEnd` until copy submission and `PresentStart`/`PresentEnd` around
/// `swap_chain.Present`.
pub(crate) fn present_begin() -> Present {
    if api().is_none() {
        return Present::inactive();
    }
    let (frame, ticked) = submitting().current.take().unwrap_or_else(|| (number(), false));
    if ticked {
        OF_A_TICK.fetch_add(1, Relaxed);
        // Transitioning back from loading/menu unticked presents resets driver sleep cadence.
        if IN_LIGHT_STRETCH.load(Relaxed) && !LIFT.load(Relaxed) {
            reset_after_menu_or_load();
        }
    } else {
        OF_THEIR_OWN.fetch_add(1, Relaxed);
        IN_LIGHT_STRETCH.store(true, Relaxed);
    }
    *PRESENT_START_AT.lock().unwrap_or_else(PoisonError::into_inner) = Some(Instant::now());
    PRESENTING.store(frame, Relaxed);
    Present {
        frame,
        submit_ended: false,
        present_started: false,
        present_ended: false,
    }
}

/// The number of the frame being presented (0: none, Reflex inactive), for
/// Streamline's tags of it (`crate::slfg`).
static PRESENTING: AtomicU64 = AtomicU64::new(0);

pub(crate) fn presenting() -> u64 {
    if ACTIVE.load(Relaxed) { PRESENTING.load(Relaxed) } else { 0 }
}

/// The log's line of what was counted since the last, while the mode is on.
pub(crate) fn line() {
    if !ACTIVE.load(Relaxed) {
        return;
    }
    let sleeps = SLEEPS.swap(0, Relaxed);
    let slept = SLEPT_US.swap(0, Relaxed);
    tracing::debug!(
        "Reflex since the last line: {} sleeps before a game tick, {:.1} ms on average, the longest {:.1} ms; presents with a tick's frame number {} and with one of their own {}; built frames the render thread did not begin {} and posted ones the submit thread did not {}; calls refused {}",
        sleeps,
        slept as f64 / 1e3 / sleeps.max(1) as f64,
        LONGEST_US.swap(0, Relaxed) as f64 / 1e3,
        OF_A_TICK.swap(0, Relaxed),
        OF_THEIR_OWN.swap(0, Relaxed),
        NOT_BEGUN.swap(0, Relaxed),
        NOT_RUN.swap(0, Relaxed),
        REFUSED.swap(0, Relaxed),
    );
}

#[cfg(test)]
mod tests {
    use super::{parse_reflex_sleep_env, set_sleep_enabled, sleep_enabled};

    #[test]
    fn reflex_sleep_env_defaults_off_and_honors_on_values() {
        assert!(!parse_reflex_sleep_env(None));
        assert!(!parse_reflex_sleep_env(Some("")));
        assert!(parse_reflex_sleep_env(Some("1")));
        assert!(parse_reflex_sleep_env(Some("on")));
        assert!(parse_reflex_sleep_env(Some("true")));
        assert!(!parse_reflex_sleep_env(Some("0")));
        assert!(!parse_reflex_sleep_env(Some(" 0 ")));
        assert!(!parse_reflex_sleep_env(Some("off")));
        assert!(!parse_reflex_sleep_env(Some("FALSE")));
        assert!(!parse_reflex_sleep_env(Some("No")));
    }

    #[test]
    fn reflex_sleep_live_toggle_updates_state() {
        set_sleep_enabled(false);
        assert!(!sleep_enabled());
        assert_eq!(super::wanted_now(), super::Mode::Off as u8);
        set_sleep_enabled(true);
        assert!(sleep_enabled());
        super::set(super::Mode::Boost);
        assert_eq!(super::wanted_now(), super::Mode::Boost as u8);
        set_sleep_enabled(false);
        assert_eq!(super::wanted_now(), super::Mode::Off as u8);
    }

    #[test]
    fn cpu_bound_hysteresis_pauses_below_88_and_resumes_at_96() {
        let mut cb = super::CpuBound::new();
        // 32 calm frames at 70% GPU busy trigger CPU-bound pause.
        let mut paused = false;
        for _ in 0..super::CALM_FRAMES {
            if cb.frame(500, Some(70), false) == Some(super::BoundChange::CpuBoundBegins) {
                paused = true;
            }
        }
        assert!(paused, "must pause after CALM_FRAMES below 88% GPU busy");
        // Brief 92% burst stays paused (below 96% hysteresis threshold).
        for _ in 0..20 {
            assert_eq!(cb.frame(500, Some(92), false), None);
        }
        // Sustained 97% GPU busy for BUSY_FRAMES resumes Reflex sleep.
        let mut resumed = false;
        for _ in 0..super::BUSY_FRAMES {
            if cb.frame(500, Some(97), false) == Some(super::BoundChange::GpuBoundResumes) {
                resumed = true;
            }
        }
        assert!(resumed, "must resume after sustained >=96% GPU busy");
    }

    #[test]
    fn cpu_sleep_policy_parses_auto_always_and_never() {
        assert_eq!(super::parse_cpu_sleep_policy(None), super::CpuSleepPolicy::Auto);
        assert_eq!(super::parse_cpu_sleep_policy(Some("auto")), super::CpuSleepPolicy::Auto);
        assert_eq!(super::parse_cpu_sleep_policy(Some("always")), super::CpuSleepPolicy::Always);
        assert_eq!(super::parse_cpu_sleep_policy(Some("never")), super::CpuSleepPolicy::Never);
    }

    #[test]
    fn present_markers_split_submit_end_from_swap_chain_and_skip_when_inactive() {
        let mut inactive = super::Present::inactive();
        assert!(!inactive.is_active());
        assert_eq!(inactive.mark_submit_end(), None);
        assert_eq!(inactive.mark_swap_start(), ([None, None], 0));
        assert_eq!(inactive.mark_swap_end(), None);
        assert_eq!(inactive.finish_markers(), None);

        let mut normal = super::Present {
            frame: 42,
            submit_ended: false,
            present_started: false,
            present_ended: false,
        };
        assert!(normal.is_active());
        let mut seq = Vec::new();
        if let Some(k) = normal.mark_submit_end() {
            seq.push(k);
        }
        let (starts, len) = normal.mark_swap_start();
        for k in starts[..len].iter().flatten() {
            seq.push(*k);
        }
        if let Some(k) = normal.mark_swap_end() {
            seq.push(k);
        }
        if let Some(k) = normal.finish_markers() {
            seq.push(k);
        }
        assert_eq!(
            seq,
            vec![super::Kind::SubmitEnd, super::Kind::PresentStart, super::Kind::PresentEnd]
        );

        let mut early = super::Present {
            frame: 43,
            submit_ended: false,
            present_started: false,
            present_ended: false,
        };
        assert_eq!(early.finish_markers(), Some(super::Kind::SubmitEnd));
        assert_eq!(early.finish_markers(), None);
    }
}
