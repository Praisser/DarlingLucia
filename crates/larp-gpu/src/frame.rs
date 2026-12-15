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

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::object::{HRESULT, S_FALSE, S_OK, This};

/// What a wait returns when its time is up first.
const TIMEOUT: HRESULT = S_FALSE;
/// The frame-origin event: the one that starts frames and makes tokens.
const ORIGIN: u32 = 0;
/// Make the frame's token even if the wait times out (the title starts the
/// frame early).
const TOKEN_ON_TIMEOUT: u32 = 2;
const SIXTIETH: Duration = Duration::from_micros(16_667);
/// Final spin-wait margin before a frame-wait deadline (`1.5 ms`), absorbing
/// Windows `sleep()` timer overshoot for smooth 30/40/60 FPS cap frame pacing.
const SPIN_MARGIN: Duration = Duration::from_micros(1500);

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

/// Hybrid sleep + `SPIN_MARGIN` spin tail wait; returns immediately when
/// `wait` is zero.
fn sleep_then_spin(wait: Duration) {
    if wait.is_zero() {
        return;
    }
    let Some(deadline) = Instant::now().checked_add(wait) else {
        return;
    };
    let (coarse, _) = sleep_spin_split(wait);
    if !coarse.is_zero() {
        std::thread::sleep(coarse);
    }
    while Instant::now() < deadline {
        std::hint::spin_loop();
    }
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
// Serialize title requests, user changes and clock snapshots under CLOCK.
// Keep the latest title request even while the user overrides it.
static TITLE_INTERVAL_US: AtomicU64 = AtomicU64::new(0);
static USER_INTERVAL_US: AtomicU64 = AtomicU64::new(0);
const UNCAPPED: u64 = u64::MAX;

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
fn next_tick(kind: u32, limit: Duration) -> (u64, Duration, Duration) {
    let mut clock = clock();
    let user = USER_INTERVAL_US.load(Ordering::Relaxed);
    if user == UNCAPPED {
        return (0, Duration::ZERO, Duration::ZERO);
    }
    let c = clock.get_or_insert_with(|| {
        INTERVAL_US.store(SIXTIETH.as_micros() as u64, Ordering::Relaxed);
        Clock { start: Instant::now(), interval: SIXTIETH, first: 0 }
    });
    let (tick, wait) = tick_delay(c, c.start.elapsed(), last(kind).load(Ordering::Relaxed), limit, user != 0);
    (tick, wait, c.interval)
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
    let (tick, wait, interval) = next_tick(kind, limit);
    let _timed = crate::framewaits::call(if limit < interval {
        crate::framewaits::Call::EventPoll
    } else {
        crate::framewaits::Call::EventWait
    });
    crate::framewaits::slept(wait.min(limit).as_micros() as u64);
    let hr = if interval.is_zero() {
        S_OK
    } else if wait > limit {
        sleep_then_spin(limit);
        TIMEOUT
    } else {
        sleep_then_spin(wait);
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
}
