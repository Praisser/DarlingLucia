//! Frame pacing: the title sets a frame interval and waits for each frame
//! to begin. Ours is a clock started by the first interval set, ticking
//! once per interval; the token is the frame number. Each event kind
//! (origin, vblank, flip) happens once per tick, so two waits for the same
//! kind never end on the same tick: the title polls the origin
//! with "token on time-out" (starting its next frame at once) and is paced
//! by a blocking wait for the flip before each present.
//!
//! shortcut: event offsets are ignored (every event is at the tick); tie
//! the clock to presentation if a title paces by them.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

pub(crate) mod cadence;

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::object::{HRESULT, S_FALSE, S_OK, This};

/// What a wait returns when its time is up first.
const TIMEOUT: HRESULT = S_FALSE;
/// The frame-origin event: the one that starts frames and makes tokens.
const ORIGIN: u32 = 0;
/// The flip event: the blocking wait before each present.
const FLIP: u32 = 2;
/// Make the frame's token even if the wait times out (the title starts the
/// frame early).
const TOKEN_ON_TIMEOUT: u32 = 2;
const SIXTIETH: Duration = Duration::from_micros(16_667);
/// Final spin-wait margin before a frame-wait deadline (`1.5 ms`), absorbing
/// OS timer overshoot for smooth 30/40/60 FPS cap frame pacing.
const SPIN_MARGIN: Duration = Duration::from_micros(1500);
/// Minimum remaining duration before engaging the high-resolution waitable timer
/// (`2.0 ms`); shorter waits spin with `_mm_pause()` / `spin_loop()`.
const HIRES_MIN_SLEEP: Duration = Duration::from_micros(2000);

fn hires_timer_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_PACE_HIRES_TIMER").as_deref() != Ok("0"))
}

struct HiResTimer {
    handle: *mut std::ffi::c_void,
    set: unsafe extern "system" fn(
        *mut std::ffi::c_void,
        *const i64,
        i32,
        *const std::ffi::c_void,
        *const std::ffi::c_void,
        i32,
    ) -> i32,
    wait: unsafe extern "system" fn(*mut std::ffi::c_void, u32) -> u32,
    close: unsafe extern "system" fn(*mut std::ffi::c_void) -> i32,
}

impl HiResTimer {
    fn new() -> Option<Self> {
        use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
        use windows::core::{PCSTR, w};
        const CREATE_WAITABLE_TIMER_HIGH_RESOLUTION: u32 = 0x0000_0002;
        const TIMER_ALL_ACCESS: u32 = 0x001F_0003;
        // SAFETY: kernel32 is always loaded in Win32 processes; signatures match Win32 SDK.
        unsafe {
            let k32 = GetModuleHandleW(w!("kernel32.dll")).ok()?;
            let create: unsafe extern "system" fn(
                *const std::ffi::c_void,
                *const u16,
                u32,
                u32,
            ) -> *mut std::ffi::c_void = std::mem::transmute(GetProcAddress(
                k32,
                PCSTR(c"CreateWaitableTimerExW".as_ptr().cast()),
            )?);
            let set = std::mem::transmute(GetProcAddress(
                k32,
                PCSTR(c"SetWaitableTimer".as_ptr().cast()),
            )?);
            let wait = std::mem::transmute(GetProcAddress(
                k32,
                PCSTR(c"WaitForSingleObject".as_ptr().cast()),
            )?);
            let close = std::mem::transmute(GetProcAddress(
                k32,
                PCSTR(c"CloseHandle".as_ptr().cast()),
            )?);
            let handle = create(
                std::ptr::null(),
                std::ptr::null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS,
            );
            if handle.is_null() {
                return None;
            }
            Some(Self { handle, set, wait, close })
        }
    }

    fn sleep(&self, dur: Duration) -> bool {
        // Negative relative due time in 100 ns intervals.
        let ticks_100ns = (dur.as_nanos() / 100).min(i64::MAX as u128) as i64;
        if ticks_100ns <= 0 {
            return true;
        }
        let due: i64 = -ticks_100ns;
        // SAFETY: valid timer handle owned by this thread.
        unsafe {
            if (self.set)(self.handle, &due, 0, std::ptr::null(), std::ptr::null(), 0) == 0 {
                return false;
            }
            let _ = (self.wait)(self.handle, u32::MAX);
            true
        }
    }
}

impl Drop for HiResTimer {
    fn drop(&mut self) {
        // SAFETY: valid owned Win32 handle.
        unsafe {
            let _ = (self.close)(self.handle);
        }
    }
}

thread_local! {
    static HIRES_TIMER: std::cell::OnceCell<Option<HiResTimer>> = const { std::cell::OnceCell::new() };
}

fn coarse_sleep(dur: Duration) {
    if dur.is_zero() {
        return;
    }
    if hires_timer_on() {
        let slept = HIRES_TIMER.with(|cell| {
            cell.get_or_init(HiResTimer::new)
                .as_ref()
                .is_some_and(|t| t.sleep(dur))
        });
        if slept {
            return;
        }
    }
    std::thread::sleep(dur);
}

/// Splits a wait duration into `(coarse_sleep, spin_tail)`: sleeps up to
/// [`SPIN_MARGIN`] before the deadline and spins the remaining tail.
fn sleep_spin_split(wait: Duration) -> (Duration, Duration) {
    if wait.is_zero() {
        return (Duration::ZERO, Duration::ZERO);
    }
    if wait > SPIN_MARGIN {
        (wait - SPIN_MARGIN, SPIN_MARGIN)
    } else {
        (Duration::ZERO, wait)
    }
}

/// Sleeps until absolute monotonic `deadline` using a high-resolution waitable
/// timer when `remaining > 2000 µs` (waking `1500 µs` early), then spins with
/// `spin_loop()`. Falls back to `std::thread::sleep` on timer error.
fn sleep_until_deadline(deadline: Instant) {
    let now = Instant::now();
    if now >= deadline {
        return;
    }
    let rem = deadline - now;
    if rem > HIRES_MIN_SLEEP {
        let (coarse, _) = sleep_spin_split(rem);
        if !coarse.is_zero() {
            coarse_sleep(coarse);
        }
    }
    while Instant::now() < deadline {
        std::hint::spin_loop();
    }
}

/// Hybrid sleep + `SPIN_MARGIN` spin tail wait; returns immediately when
/// `wait` is zero.
fn sleep_then_spin(wait: Duration) {
    if wait.is_zero() {
        return;
    }
    let Some(deadline) = Instant::now().checked_add(wait) else {
        return;
    };
    sleep_until_deadline(deadline);
}

struct Clock {
    start: Instant,
    interval: Duration,
    /// The tick number at `start` (ticks go on across interval changes).
    first: u64,
}

static CLOCK: Mutex<Option<Clock>> = Mutex::new(None);
static FRAME: AtomicU64 = AtomicU64::new(0);
static INTERVAL_US: AtomicU64 = AtomicU64::new(0);
static LAST_FRAME_US: AtomicU64 = AtomicU64::new(0);
static VBLANK_HOLD_NS: AtomicU64 = AtomicU64::new(0);
static ADAPTIVE_HOLDING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
// Serialize title requests, user changes and clock snapshots under CLOCK.
// Keep the latest title request even while the user overrides it.
static TITLE_INTERVAL_US: AtomicU64 = AtomicU64::new(0);
static USER_INTERVAL_US: AtomicU64 = AtomicU64::new(0);
const UNCAPPED: u64 = u64::MAX;

/// Sample work before the local smoothing delay, even with no local pacer.
pub(crate) fn note_work(previous: Option<Instant>) {
    if let Some(start) = previous {
        LAST_FRAME_US.store(start.elapsed().as_micros() as u64, Ordering::Relaxed);
    }
}

/// Microseconds waited for a flip, and by the pacer before a present,
/// since [`take_spare_us`] took them.
static FLIP_WAIT_US: AtomicU64 = AtomicU64::new(0);
static PACE_WAIT_US: AtomicU64 = AtomicU64::new(0);

/// The time the frames since the last call had to spare. The two waits may
/// run side by side, so the longer one counts.
pub fn take_spare_us() -> u64 {
    FLIP_WAIT_US.swap(0, Ordering::Relaxed).max(PACE_WAIT_US.swap(0, Ordering::Relaxed))
}

/// Most recent frame work duration, in microseconds.
pub fn last_frame_us() -> u64 {
    LAST_FRAME_US.load(Ordering::Relaxed)
}

/// The user's selection persists until a new selection or a reset to default.
pub fn apply_live_fps(fps: Option<u32>) {
    let us = match fps.unwrap_or(0) {
        0 => 0,
        1000.. => UNCAPPED,
        f => (1_000_000 + u64::from(f) / 2) / u64::from(f),
    };
    let mut c = clock();
    if USER_INTERVAL_US.swap(us, Ordering::Relaxed) == us {
        return;
    }
    let interval = effective_interval_us(TITLE_INTERVAL_US.load(Ordering::Relaxed) as u32);
    set_clock_interval(&mut c, interval);
    drop(c);
    if us == UNCAPPED {
        tracing::info!("frame interval: uncapped by frame_rate setting");
    } else {
        tracing::info!(?fps, ?interval, "frame interval: applied frame_rate setting");
    }
}

fn set_clock_interval(c: &mut Option<Clock>, interval: Option<Duration>) {
    INTERVAL_US.store(interval.map_or(0, |d| d.as_micros() as u64), Ordering::Relaxed);
    let interval = interval.map(|d| if cadence::enabled() { cadence::precise_period(d) } else { d });
    // Repeated title requests must not postpone an existing deadline.
    if c.as_ref().map(|v| v.interval) == interval {
        return;
    }
    *c = interval.map(|interval| Clock {
        start: Instant::now(),
        interval,
        first: LAST.iter().map(|t| t.load(Ordering::Relaxed)).max().unwrap_or(0),
    });
}

fn effective_interval_us(asked_us: u32) -> Option<Duration> {
    match USER_INTERVAL_US.load(Ordering::Relaxed) {
        UNCAPPED => None,
        0 if asked_us == 0 => Some(SIXTIETH),
        0 => Some(Duration::from_micros(u64::from(asked_us))),
        us => Some(Duration::from_micros(us)),
    }
}

fn clock() -> std::sync::MutexGuard<'static, Option<Clock>> {
    CLOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// Device method: a frame every `length` microseconds. The period is how
/// many intervals a frame may take to reach the display (pipeline depth),
/// not part of the rate.
pub(crate) extern "system" fn set_interval(
    _: This,
    _output: This,
    length: u32,
    _period: u32,
    _flags: u32,
) -> HRESULT {
    let mut c = clock();
    TITLE_INTERVAL_US.store(u64::from(length), Ordering::Relaxed);
    let interval = effective_interval_us(length);
    set_clock_interval(&mut c, interval);
    drop(c);
    tracing::info!(?interval, asked_us = length, "frame interval: asked by the title");
    S_OK
}

fn interval_us_to_fps(us: u64) -> Option<f32> {
    (us > 0).then(|| 1_000_000.0 / us as f32)
}

/// Active frame-rate cap in frames per second (`None` before pacing begins or when uncapped).
pub(crate) fn cap_fps() -> Option<f32> {
    interval_us_to_fps(INTERVAL_US.load(Ordering::Relaxed))
}

pub(crate) fn hold_to_vblanks(hold: Option<Duration>) {
    let ns = hold.map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX));
    VBLANK_HOLD_NS.store(ns, Ordering::Relaxed);
}

pub(crate) fn adaptive_holding() -> bool {
    ADAPTIVE_HOLDING.load(Ordering::Relaxed)
}

pub(crate) fn interval_us() -> u32 {
    INTERVAL_US.load(Ordering::Relaxed).min(u64::from(u32::MAX)) as u32
}

fn pace_smooth_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("LARP_PACE_SMOOTH").as_deref() != Ok("0")
            && std::env::var("LARP_SMOOTH_PACING").as_deref() != Ok("0")
    })
}

#[allow(dead_code)]
pub(crate) fn flip_rebase_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("LARP_FLIP_REBASE")
            .ok()
            .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
    })
}

#[allow(dead_code)]
pub(crate) fn frame_catch_up_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("LARP_FRAME_CATCH_UP")
            .ok()
            .is_some_and(|v| v.trim() == "1")
    })
}

fn pace_fast_decay_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_PACE_FAST_DECAY").as_deref() != Ok("0"))
}

fn pace_floor_max_us() -> u64 {
    static MAX_US: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *MAX_US.get_or_init(|| {
        std::env::var("LARP_PACE_FLOOR_MAX_US")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .map(|us| us.clamp(16_667, 100_000))
            .unwrap_or(45_000)
    })
}

/// Low-latency anti-snap-back adaptive pacing floor with asymmetric fast-decay:
/// blocks 1-3 frame drained-queue snap-back dips (`14-21 ms`), while decaying
/// smoothly back to target in `< 0.6 s` once `>= 4` consecutive raw frames
/// finish `>= 4 ms` below the active floor.
#[derive(Clone, Copy, Debug)]
struct PaceFloor {
    last_present: Option<Instant>,
    ema_us: u64,
    fast_streak: u8,
}

impl PaceFloor {
    const fn new() -> Self {
        Self { last_present: None, ema_us: 0, fast_streak: 0 }
    }

    fn plan(&mut self, now: Instant, base_us: u64, max_floor_us: u64) -> Option<Instant> {
        self.plan_with_decay(now, base_us, max_floor_us, pace_fast_decay_on())
    }

    fn plan_with_decay(&mut self, now: Instant, base_us: u64, max_floor_us: u64, fast_decay: bool) -> Option<Instant> {
        const OUTLIER_US: u64 = 150_000;
        const FAST_MARGIN_US: u64 = 4_000;
        const FAST_STREAK_MIN: u8 = 4;
        const FAST_STEP_MIN_US: u64 = 1_500;
        const FAST_STEP_MAX_US: u64 = 2_200;
        if base_us == 0 {
            self.last_present = Some(now);
            self.ema_us = 0;
            self.fast_streak = 0;
            return None;
        }
        let max_floor_us = max_floor_us.max(base_us);
        let Some(prev) = self.last_present else {
            self.last_present = Some(now);
            self.ema_us = base_us;
            self.fast_streak = 0;
            return None;
        };
        let raw_us = now.saturating_duration_since(prev).as_micros().min(u128::from(u64::MAX)) as u64;
        if raw_us > OUTLIER_US {
            // Loading screen / alt-tab pause: do not poison EMA.
            self.last_present = Some(now);
            self.ema_us = base_us;
            self.fast_streak = 0;
            return None;
        }
        if self.ema_us < base_us {
            self.ema_us = base_us;
        }
        let floor_us = ((self.ema_us.saturating_mul(92)) / 100).clamp(base_us, max_floor_us);
        let deadline = prev.checked_add(Duration::from_micros(floor_us)).filter(|&dl| dl > now);
        let sample_us = raw_us.clamp(base_us, max_floor_us);
        if raw_us.saturating_add(FAST_MARGIN_US) <= floor_us && self.ema_us > base_us {
            self.fast_streak = self.fast_streak.saturating_add(1);
        } else {
            self.fast_streak = 0;
        }
        self.ema_us = if sample_us > self.ema_us {
            (self.ema_us.saturating_mul(3) + sample_us) / 4
        } else if fast_decay && self.fast_streak >= FAST_STREAK_MIN {
            let diff = self.ema_us - sample_us;
            let step = (diff / 4).clamp(FAST_STEP_MIN_US, FAST_STEP_MAX_US).min(diff);
            self.ema_us - step
        } else {
            (self.ema_us.saturating_mul(15) + sample_us) / 16
        };
        deadline
    }

    fn presented(&mut self, at: Instant) {
        self.last_present = Some(at);
    }
}

static PACE_FLOOR: Mutex<PaceFloor> = Mutex::new(PaceFloor::new());
static PRESENT_CADENCE: Mutex<cadence::Cadence> = Mutex::new(cadence::Cadence::new());

fn streamline_or_xefg_active() -> bool {
    (crate::slfg::live() && crate::dlssfg::asked_count() != 0) || crate::xefg::presents()
}

/// Anti-snap-back present pacer called immediately before `swap_chain.Present()`.
/// Yields immediately when `LARP_PACE_SMOOTH=0`, uncapped, or an external pacer
/// (Streamline DLSS-G / FSR FG / XeSS FG) owns swap-chain pacing.
pub(crate) fn pace_present(external_pacer: bool) {
    if !pace_smooth_on()
        || external_pacer
        || streamline_or_xefg_active()
        || USER_INTERVAL_US.load(Ordering::Relaxed) == UNCAPPED
    {
        ADAPTIVE_HOLDING.store(false, Ordering::Relaxed);
        return;
    }
    let base_us = INTERVAL_US.load(Ordering::Relaxed);
    if base_us == 0 {
        ADAPTIVE_HOLDING.store(false, Ordering::Relaxed);
        return;
    }
    let now = Instant::now();
    let interval = if cadence::enabled() {
        cadence::precise_period(Duration::from_micros(base_us))
    } else {
        Duration::from_micros(base_us)
    };
    let deadline = {
        let mut floor = PACE_FLOOR.lock().unwrap_or_else(|e| e.into_inner());
        floor.plan(now, base_us, pace_floor_max_us())
    };
    ADAPTIVE_HOLDING.store(deadline.is_some(), Ordering::Relaxed);
    let mut anchored_at = now;
    if let Some(dl) = deadline {
        if cadence::enabled() {
            let mut cad = PRESENT_CADENCE.lock().unwrap_or_else(|e| e.into_inner());
            let _ = cad.reserve(now, interval);
        }
        let left = dl.saturating_duration_since(Instant::now());
        PACE_WAIT_US.fetch_add(left.as_micros() as u64, Ordering::Relaxed);
        sleep_until_deadline(dl);
        let entry = Instant::now();
        anchored_at = if cadence::enabled() {
            let mut cad = PRESENT_CADENCE.lock().unwrap_or_else(|e| e.into_inner());
            cad.observe(entry.saturating_duration_since(now), entry);
            cadence::Cadence::anchor(dl, now, entry, interval)
        } else {
            entry
        };
    }
    PACE_FLOOR.lock().unwrap_or_else(|e| e.into_inner()).presented(anchored_at);
}

/// Device method: events are scheduled at every tick.
pub(crate) extern "system" fn schedule(
    _: This,
    _kind: u32,
    _offset: u32,
    _list: *const u8,
    _flags: u32,
) -> HRESULT {
    S_OK
}

/// Frames begun so far (frame waits that ended).
pub fn current() -> u64 {
    FRAME.load(Ordering::Relaxed)
}

/// Per event kind (origin, vblank, flip and later kinds): the last tick a
/// wait for it ended on.
static LAST: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

fn last(kind: u32) -> &'static AtomicU64 {
    &LAST[(kind as usize).min(LAST.len() - 1)]
}

/// The next tick after now and after the last one a wait for `kind` ended
/// on (an event happens once per tick: a wait woken a little early must not
/// let the next one end on the same tick), and how long until it.
fn next_tick_deadline(kind: u32, limit: Duration) -> (u64, Duration, Duration, Option<Instant>) {
    let mut clock = clock();
    let user = USER_INTERVAL_US.load(Ordering::Relaxed);
    if user == UNCAPPED {
        return (0, Duration::ZERO, Duration::ZERO, None);
    }
    let c = clock.get_or_insert_with(|| {
        INTERVAL_US.store(SIXTIETH.as_micros() as u64, Ordering::Relaxed);
        Clock { start: Instant::now(), interval: SIXTIETH, first: 0 }
    });
    let now = Instant::now();
    let elapsed = now.saturating_duration_since(c.start);
    let (tick, wait) = tick_delay(c, elapsed, last(kind).load(Ordering::Relaxed), limit, user != 0);
    let deadline = if wait.is_zero() { None } else { now.checked_add(wait) };
    (tick, wait, c.interval, deadline)
}

#[cfg(test)]
fn next_tick(kind: u32, limit: Duration) -> (u64, Duration, Duration) {
    let (tick, wait, interval, _) = next_tick_deadline(kind, limit);
    (tick, wait, interval)
}

fn tick_delay(c: &Clock, elapsed: Duration, last: u64, limit: Duration, user: bool) -> (u64, Duration) {
    let elapsed = elapsed.as_nanos();
    let interval = c.interval.as_nanos();
    let tick = (c.first + (elapsed / interval + 1) as u64).max(last + 1);
    let at = u128::from(tick - c.first) * interval;
    let wait = Duration::from_nanos(at.saturating_sub(elapsed) as u64);
    // A missed user deadline is ready even for a short poll. Preserve the
    // title's original timeout semantics when no user rate is selected.
    if tick > last + 1 && (user || limit >= wait) {
        return (tick - 1, Duration::ZERO);
    }
    (tick, wait)
}

/// Device method: blocks until the next tick (or the time-out); an origin
/// wait then hands out the new frame's token. Other events keep the token
/// the title passes. Ticks are absolute (start plus whole intervals), so
/// lateness never accumulates.
pub(crate) extern "system" fn wait(
    _: This,
    kind: u32,
    timeout_ms: u32,
    _list: *const u8,
    flags: u32,
    token: *mut u64,
) -> HRESULT {
    larp_tracy::title_thread_name("title: waits for frame events");
    let _zones = crate::submitzones::enter(crate::submitzones::Place::FrameWait);
    let origin = kind == ORIGIN;
    let limit = Duration::from_millis(u64::from(timeout_ms));
    let (tick, wait, interval, deadline) = next_tick_deadline(kind, limit);
    let _timed = crate::framewaits::call(if limit < interval {
        crate::framewaits::Call::EventPoll
    } else {
        crate::framewaits::Call::EventWait
    });
    crate::framewaits::slept(wait.min(limit).as_micros() as u64);
    if kind == FLIP {
        FLIP_WAIT_US.fetch_add(wait.min(limit).as_micros() as u64, Ordering::Relaxed);
    }
    let hr = if interval.is_zero() {
        S_OK
    } else if wait > limit {
        sleep_then_spin(limit);
        TIMEOUT
    } else {
        if let Some(dl) = deadline {
            sleep_until_deadline(dl);
        }
        last(kind).fetch_max(tick, Ordering::Relaxed);
        S_OK
    };
    #[cfg(feature = "diagnostics")]
    {
        use crate::copystat::{C, add};
        add(C::PaceWaits, 1);
        add(C::PaceUs, wait.min(limit).as_micros() as u64);
    }
    // A frame begun on a time-out takes no tick: its flip still does.
    if origin && (hr == S_OK || flags & TOKEN_ON_TIMEOUT != 0) {
        // Tokens count frames (consecutive), not ticks.
        let frame = FRAME.fetch_add(1, Ordering::Relaxed) + 1;
        // The title's frame as it begins one: the origin event's new token.
        larp_tracy::frame_mark_named!("title frame (origin event)");
        crate::host::tick();
        crate::cardmem::pressure_tick(frame);
        crate::cardmem::reserve::tick();
        crate::cardmem::outputdetail::tick(frame);
        crate::stall::start();
        crate::reflex::submit_begin();
        if !token.is_null() {
            // SAFETY: checked non-null; the title passes its token.
            unsafe { token.write(frame) };
        }
    }
    #[cfg(feature = "diagnostics")]
    tracing::trace!(
        kind,
        timeout_ms,
        flags,
        hr,
        tick,
        wait_us = wait.as_micros() as u64,
        frame = current(),
        "frame wait: returned"
    );
    hr
}

/// Device method: no statistics are kept, so none are returned.
pub(crate) extern "system" fn statistics(
    _: This,
    _token: u64,
    _kinds: u32,
    count: *mut u32,
    _out: *mut u8,
) -> HRESULT {
    if !count.is_null() {
        // SAFETY: checked non-null.
        unsafe { count.write(0) };
    }
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    static SERIAL: Mutex<()> = Mutex::new(());

    fn title(us: u32) {
        assert_eq!(set_interval(std::ptr::null_mut(), std::ptr::null_mut(), us, 1, 0), S_OK);
    }

    #[test]
    fn user_fps_override_persists_across_title_set_interval_calls() {
        let _guard = SERIAL.lock().unwrap();
        title(33_333);
        for (fps, us) in [(30, 33_333), (40, 25_000), (60, 16_667), (90, 11_111), (120, 8_333), (144, 6_944), (123, 8_130)] {
            apply_live_fps(Some(fps));
            let start = clock().as_ref().unwrap().start;
            for asked in [33_333, 16_667] {
                title(asked);
                assert_eq!(INTERVAL_US.load(Ordering::Relaxed), us);
                assert_eq!(clock().as_ref().unwrap().start, start);
                assert_eq!(effective_interval_us(asked), Some(Duration::from_micros(us)));
            }
        }
        apply_live_fps(Some(0));
        assert_eq!(effective_interval_us(0), Some(SIXTIETH));
        assert_eq!(INTERVAL_US.load(Ordering::Relaxed), 16_667);
    }

    #[test]
    fn uncapped_1000_disables_pacing_and_clears_on_default() {
        let _guard = SERIAL.lock().unwrap();
        for fps in [1000, 1001] {
            apply_live_fps(Some(fps));
            title(16_667);
            title(33_333);
            assert_eq!(effective_interval_us(33_333), None);
            assert_eq!(cap_fps(), None);
            assert_eq!(next_tick(ORIGIN, Duration::ZERO), (0, Duration::ZERO, Duration::ZERO));
            assert_eq!(wait(std::ptr::null_mut(), 2, 0, std::ptr::null(), 0, std::ptr::null_mut()), S_OK);
            assert_eq!(cap_fps(), None);
            apply_live_fps(None);
            assert_eq!(effective_interval_us(33_333), Some(Duration::from_micros(33_333)));
            assert_eq!(INTERVAL_US.load(Ordering::Relaxed), 33_333);
        }
    }

    #[test]
    fn user_deadline_just_missed_is_ready_even_for_a_poll() {
        for us in [16_667, 11_111, 8_333, 6_944] {
            let interval = Duration::from_micros(us);
            let c = Clock { start: Instant::now(), interval, first: 0 };
            let late = interval + Duration::from_micros(1);
            assert_eq!(tick_delay(&c, late, 0, Duration::ZERO, true), (1, Duration::ZERO));
            assert_eq!(tick_delay(&c, late, 1, Duration::ZERO, true), (2, interval - Duration::from_micros(1)));
        }
    }

    #[test]
    fn sleep_spin_split_keeps_zero_overhead_and_caps_spin_tail_at_1500us() {
        assert_eq!(sleep_spin_split(Duration::ZERO), (Duration::ZERO, Duration::ZERO));
        assert_eq!(
            sleep_spin_split(Duration::from_micros(500)),
            (Duration::ZERO, Duration::from_micros(500))
        );
        assert_eq!(
            sleep_spin_split(Duration::from_micros(1500)),
            (Duration::ZERO, Duration::from_micros(1500))
        );
        assert_eq!(
            sleep_spin_split(Duration::from_micros(1501)),
            (Duration::from_micros(1), Duration::from_micros(1500))
        );
        assert_eq!(
            sleep_spin_split(SIXTIETH),
            (Duration::from_micros(16_667 - 1500), Duration::from_micros(1500))
        );

        let t0 = Instant::now();
        sleep_then_spin(Duration::ZERO);
        assert!(t0.elapsed() < Duration::from_millis(5));

        sleep_then_spin(Duration::MAX);
    }

    #[test]
    fn interval_us_to_fps_maps_common_caps_and_zero() {
        assert_eq!(interval_us_to_fps(0), None);
        let fps_60 = interval_us_to_fps(16_667).unwrap();
        assert!((fps_60 - 60.0).abs() < 0.05);
        let fps_30 = interval_us_to_fps(33_333).unwrap();
        assert!((fps_30 - 30.0).abs() < 0.05);
    }

    #[test]
    fn pace_floor_eliminates_snapback_and_decays_smoothly() {
        let base_us = 33_333;
        let max_floor_us = 50_000;
        let mut floor = PaceFloor::new();
        let mut t = Instant::now();
        assert!(floor.plan(t, base_us, max_floor_us).is_none());
        floor.presented(t);
        for raw_ms in [45u64, 46, 70] {
            t += Duration::from_millis(raw_ms);
            let _ = floor.plan(t, base_us, max_floor_us);
            assert!(floor.ema_us <= max_floor_us);
            floor.presented(t);
        }
        // Snap-back frame (16 ms after 70 ms spike) must be held >= 38 ms after prev
        // (EMA ramped 33.3 -> 36.2 -> 38.7 -> 41.5 ms; 92% floor = 38.2 ms).
        let prev = t;
        t += Duration::from_millis(16);
        let dl = floor.plan(t, base_us, max_floor_us).expect("snap-back frame must be paced");
        assert!(dl.duration_since(prev) >= Duration::from_millis(38), "got {:?}", dl.duration_since(prev));
        assert!(floor.ema_us <= max_floor_us);
        floor.presented(dl);
        t = dl;
        // After 25 frames of 30 ms raw work, EMA decays back within <= 35.5 ms.
        for _ in 0..25 {
            t += Duration::from_millis(30);
            let _ = floor.plan(t, base_us, max_floor_us);
            floor.presented(t);
        }
        assert!(floor.ema_us <= 35_500, "ema_us did not decay: {}", floor.ema_us);
    }

    #[test]
    fn pace_floor_ignores_loading_outliers_and_uncapped() {
        let base_us = 33_333;
        let max_floor_us = 50_000;
        let mut floor = PaceFloor::new();
        let t0 = Instant::now();
        assert!(floor.plan(t0, base_us, max_floor_us).is_none());
        // Drive EMA up first.
        let t1 = t0 + Duration::from_millis(50);
        let _ = floor.plan(t1, base_us, max_floor_us);
        assert!(floor.ema_us > base_us);
        // 500 ms loading spike must reset EMA and not pin subsequent frames.
        let t2 = t1 + Duration::from_millis(500);
        assert!(floor.plan(t2, base_us, max_floor_us).is_none());
        assert_eq!(floor.ema_us, base_us);
        let t3 = t2 + Duration::from_millis(34);
        assert!(floor.plan(t3, base_us, max_floor_us).is_none());
        assert!(floor.ema_us < 40_000);
        // Uncapped disables pacing.
        assert!(floor.plan(t3 + Duration::from_millis(10), 0, max_floor_us).is_none());
        assert_eq!(floor.ema_us, 0);
    }

    #[test]
    fn hires_waitable_timer_sleeps_near_deadline_without_overshoot() {
        let t0 = Instant::now();
        sleep_until_deadline(t0 + Duration::from_millis(4));
        let elapsed = t0.elapsed();
        assert!(elapsed >= Duration::from_micros(3500), "woke early: {elapsed:?}");
        assert!(elapsed <= Duration::from_millis(12), "overshot excessively: {elapsed:?}");
    }

    #[test]
    fn tick_delay_has_zero_cumulative_drift_across_120_ticks() {
        let interval = Duration::from_micros(16_667);
        let c = Clock { start: Instant::now(), interval, first: 0 };
        let mut last = 0u64;
        for i in 0..120u64 {
            // Simulate jittery wakeups (0..=400 µs late on alternating ticks).
            let jitter = Duration::from_micros((i % 5) * 100);
            let elapsed = interval * (i as u32) + jitter;
            let (tick, wait) = tick_delay(&c, elapsed, last, Duration::from_secs(1), true);
            assert_eq!(tick, i + 1);
            assert_eq!(elapsed + wait, interval * ((i + 1) as u32));
            last = tick;
        }
    }

    #[test]
    fn pace_floor_fast_decay_recovers_in_under_one_second_without_snapback() {
        let base_us = 33_333;
        let max_floor_us = 45_000;
        let mut floor = PaceFloor::new();
        let mut t = Instant::now();
        assert!(floor.plan_with_decay(t, base_us, max_floor_us, true).is_none());
        floor.presented(t);
        for _ in 0..8 {
            t += Duration::from_millis(45);
            let _ = floor.plan_with_decay(t, base_us, max_floor_us, true);
            floor.presented(t);
        }
        assert!(floor.ema_us >= 43_000, "ema_us did not ramp up: {}", floor.ema_us);

        // Single snap-back frame (16 ms) must stay 100% blocked and only set fast_streak == 1.
        let prev = t;
        t += Duration::from_millis(16);
        let dl1 = floor
            .plan_with_decay(t, base_us, max_floor_us, true)
            .expect("single snap-back must be paced");
        assert!(dl1.duration_since(prev) >= Duration::from_millis(39), "got {:?}", dl1.duration_since(prev));
        assert_eq!(floor.fast_streak, 1);
        floor.presented(dl1);
        t = dl1;

        // Second snap-back frame (16 ms) must also remain blocked (fast_streak == 2 < 4).
        let prev2 = t;
        t += Duration::from_millis(16);
        let dl2 = floor
            .plan_with_decay(t, base_us, max_floor_us, true)
            .expect("second snap-back must be paced");
        assert!(dl2.duration_since(prev2) >= Duration::from_millis(38), "got {:?}", dl2.duration_since(prev2));
        assert_eq!(floor.fast_streak, 2);
        floor.presented(dl2);
        t = dl2;

        // A heavy frame must immediately reset fast_streak back to 0.
        t += Duration::from_millis(45);
        let _ = floor.plan_with_decay(t, base_us, max_floor_us, true);
        assert_eq!(floor.fast_streak, 0);
        floor.presented(t);

        // Now >= 4 consecutive fast frames (>= 4 ms below floor) must decay ema_us cleanly in < 1 s.
        let mut prev_floor = ((floor.ema_us.saturating_mul(92)) / 100).clamp(base_us, max_floor_us);
        for _ in 0..25 {
            t += Duration::from_millis(30);
            let _ = floor.plan_with_decay(t, base_us, max_floor_us, true);
            let new_floor = ((floor.ema_us.saturating_mul(92)) / 100).clamp(base_us, max_floor_us);
            assert!(
                prev_floor.saturating_sub(new_floor) <= 2_200,
                "floor drop exceeded 2.2 ms: {prev_floor} -> {new_floor}"
            );
            prev_floor = new_floor;
            floor.presented(t);
        }
        assert!(floor.ema_us <= 34_500, "fast decay did not recover: {}", floor.ema_us);
    }
}
