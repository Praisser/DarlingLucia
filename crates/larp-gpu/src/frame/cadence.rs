//! Two-stage flat FPS limiter & drift-free nanosecond cadence refinement (`LARP_PRESENT_GATE`,
//! default ON).
//!
//! Refines common microsecond frame intervals (30/40/60/90/120/144 FPS) to exact nanosecond
//! periods (< 0.5 ns rounding error per frame) and tracks bounded wake tolerance
//! (`min(3% of interval, 500 us)`) so minor OS wake jitter stays locked to the frame grid
//! while genuinely late frames start a fresh period without snap-back catch-up bursts.

use std::sync::OnceLock;
use std::time::{Duration, Instant};

const GAP: Duration = Duration::from_millis(250);
const MIN_RESERVE: Duration = Duration::from_millis(1);
const MAX_RESERVE: Duration = Duration::from_millis(6);
const MARGIN: Duration = Duration::from_micros(300);
const INITIAL_PEAK: Duration = Duration::from_millis(4);

/// Kill switch: `LARP_PRESENT_GATE` (default ON; `0`/`off`/`false`/`no` disables).
pub(crate) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::perf_flags::parse_default_on_flag(std::env::var_os("LARP_PRESENT_GATE").as_deref());
        tracing::info!(on, "frame pacing: flat nanosecond present gate (LARP_PRESENT_GATE)");
        on
    })
}

/// Bounded wake tolerance: absorbs at most 3% of a frame interval, capped at 500 us.
pub(crate) fn wake_tolerance(interval: Duration) -> Duration {
    (interval * 3 / 100).min(Duration::from_micros(500))
}

/// Refines a rounded microsecond interval (e.g. `16_667 us` -> `16_666_667 ns`) when it
/// matches an integer FPS cap, eliminating cumulative drift on long sessions.
pub(crate) fn precise_period(period: Duration) -> Duration {
    let us = period.as_micros();
    if us == 0 {
        return period;
    }
    let fps = (1_000_000 + us / 2) / us;
    if fps > 0 {
        let rounded_us = (1_000_000 + fps / 2) / fps;
        if rounded_us == us {
            return Duration::from_nanos(((1_000_000_000 + fps / 2) / fps) as u64);
        }
    }
    period
}

/// Adaptive preparation-reserve tracker used by the two-stage present gate.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Cadence {
    last: Option<Instant>,
    peak: Duration,
}

impl Cadence {
    pub(crate) const fn new() -> Self {
        Self { last: None, peak: INITIAL_PEAK }
    }
}

impl Default for Cadence {
    fn default() -> Self {
        Self::new()
    }
}

impl Cadence {
    /// Computes the presentation reserve window for an interval, or `None` when uncapped
    /// or faster than 250 FPS (`< 4 ms`).
    pub(crate) fn reserve(&mut self, now: Instant, interval: Duration) -> Option<Duration> {
        if interval < Duration::from_millis(4) {
            *self = Self::default();
            return None;
        }
        if self.last.is_none_or(|last| now.saturating_duration_since(last) > GAP) {
            self.peak = INITIAL_PEAK;
        }
        Some((self.peak + MARGIN).clamp(MIN_RESERVE, MAX_RESERVE.min(interval * 55 / 100)))
    }

    /// Observes actual copy/submit preparation work; tracks increases immediately and
    /// sheds isolated spikes gradually.
    pub(crate) fn observe(&mut self, work: Duration, at: Instant) {
        let decayed = self.peak.saturating_sub(self.peak / 500);
        self.peak = work.max(decayed).min(MAX_RESERVE - MARGIN);
        self.last = Some(at);
    }

    /// Computes the next frame grid anchor given target `deadline`, completion `ready`,
    /// actual `entry`, and `interval`: keeps the grid on bounded wake jitter, rebases on late work.
    pub(crate) fn anchor(deadline: Instant, ready: Instant, entry: Instant, interval: Duration) -> Instant {
        if ready <= deadline && entry.saturating_duration_since(deadline) <= wake_tolerance(interval) {
            deadline
        } else {
            entry
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn precise_period_refines_common_fps_caps_to_nanoseconds() {
        assert_eq!(precise_period(Duration::from_micros(33_333)), Duration::from_nanos(33_333_333));
        assert_eq!(precise_period(Duration::from_micros(16_667)), Duration::from_nanos(16_666_667));
        assert_eq!(precise_period(Duration::from_micros(8_333)), Duration::from_nanos(8_333_333));
        assert_eq!(precise_period(Duration::from_micros(6_944)), Duration::from_nanos(6_944_444));
        // Exact integer periods stay exact.
        assert_eq!(precise_period(Duration::from_micros(25_000)), Duration::from_nanos(25_000_000));
        // Zero stays zero.
        assert_eq!(precise_period(Duration::ZERO), Duration::ZERO);
    }

    #[test]
    fn wake_tolerance_bounds_jitter_at_three_percent_or_500us() {
        assert_eq!(wake_tolerance(Duration::from_micros(33_333)), Duration::from_micros(500));
        assert_eq!(wake_tolerance(Duration::from_micros(16_667)), Duration::from_micros(500));
        assert_eq!(wake_tolerance(Duration::from_micros(8_333)), Duration::from_nanos(249_990));
    }

    #[test]
    fn cadence_reserve_and_anchor_absorb_jitter_and_rebase_late_frames() {
        let mut c = Cadence::default();
        let t0 = Instant::now();
        let interval = Duration::from_nanos(16_666_667);
        let r = c.reserve(t0, interval).unwrap();
        assert!(r >= MIN_RESERVE && r <= MAX_RESERVE);
        c.observe(Duration::from_millis(2), t0 + Duration::from_millis(16));
        assert!(c.reserve(t0 + Duration::from_millis(16), interval).is_some());

        let deadline = t0 + interval;
        // On-time work with 200 us OS oversleep stays locked to grid.
        assert_eq!(
            Cadence::anchor(deadline, deadline - Duration::from_micros(100), deadline + Duration::from_micros(200), interval),
            deadline
        );
        // Late work rebases to actual entry without catch-up burst.
        let late = deadline + Duration::from_millis(3);
        assert_eq!(Cadence::anchor(deadline, late, late, interval), late);
    }
}
