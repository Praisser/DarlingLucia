//! Keeps the title's world-loader thread from starving on `<= 15T` CPUs
//! (`LARP_WORLD_LOADER_PRIORITY`, default `late` on `< 16T` CPUs, `-1` disables).
//!
//! When a round takes longer than 33 ms, raises the loader thread priority to
//! `THREAD_PRIORITY_NORMAL` (0) until it rests, then restores its original priority.
//! Verified on retail build `b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93`.

use std::fmt;
use std::sync::atomic::{AtomicUsize, Ordering::Acquire};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    DUPLICATE_SAME_ACCESS, DuplicateHandle, GetLastError, HANDLE, SetLastError,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThread, GetThreadPriority, SetThreadPriority,
};

const RETAIL_BUILD_HASH: &str =
    "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";
const SWITCH: &str = "LARP_WORLD_LOADER_PRIORITY";
const LATE: Duration = Duration::from_millis(33);
const LATE_SMALL_CPU: Duration = Duration::from_millis(50);
const SMALL_CPU_LIMIT: usize = 12;
const LATE_STREAK: u32 = 3;
const HOLD: Duration = Duration::from_millis(500);
const COOLDOWN: Duration = Duration::from_millis(2000);
const LOG_EVERY: Duration = Duration::from_secs(10);
const MIN_LOG_SPAN: Duration = Duration::from_secs(1);
const ROOM_FROM: usize = 16;
const NORMAL: i32 = 0;
const MAX_PRIO: i32 = 2;

const ROUND_RVA: usize = 0x1B_2B00;
const ROUND_ENTRY: [u8; 5] = [0x56, 0x48, 0x83, 0xEC, 0x20];
const REST_RVA: usize = 0x221_9570;
const REST_ENTRY: [u8; 9] = [0x48, 0x83, 0xEC, 0x28, 0xBA, 0xFF, 0xFF, 0xFF, 0xFF];
const KNOWN: [(usize, &[u8]); 4] = [
    (ROUND_RVA, &ROUND_ENTRY),
    (REST_RVA, &REST_ENTRY),
    (0x259_324F, &[0xE8, 0xAC, 0xF8, 0xC1, 0xFD]),
    (0x259_33D5, &[0xE8, 0x96, 0x61, 0xC8, 0xFF]),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Seat {
    AsAsked,
    At(i32),
    WhileLate,
}

impl Seat {
    fn parse(asked: &str, logical_cpus: usize) -> Option<Seat> {
        let trimmed = asked.trim();
        let effective = if trimmed.is_empty() {
            if logical_cpus < ROOM_FROM { "late" } else { "-1" }
        } else {
            trimmed
        };
        match effective {
            "-1" | "0" if effective == "-1" => Some(Seat::AsAsked),
            "late" => Some(Seat::WhileLate),
            s => s
                .parse::<i32>()
                .ok()
                .filter(|p| (NORMAL..=MAX_PRIO).contains(p))
                .map(Seat::At),
        }
    }

    fn wants(self, own: i32, late: bool) -> i32 {
        match self {
            Seat::At(seat) => own.max(seat),
            Seat::WhileLate if late => own.max(NORMAL),
            Seat::AsAsked | Seat::WhileLate => own,
        }
    }
}

struct Stats {
    since: Instant,
    rounds: u32,
    late: u32,
    longest: Duration,
    rested: Duration,
    raised: u32,
}

impl Stats {
    fn new(now: Instant) -> Self {
        Self { since: now, rounds: 0, late: 0, longest: Duration::ZERO, rested: Duration::ZERO, raised: 0 }
    }
}

struct Summary {
    seconds: f64,
    seat: Seat,
    own: i32,
    stats: Stats,
}

impl fmt::Display for Summary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "world loader: {:.1} rounds/s over {:.1} s, longest {:.0} ms, {} of {} over {} ms, resting {:.0}%; priority ",
            f64::from(self.stats.rounds) / self.seconds,
            self.seconds,
            self.stats.longest.as_secs_f64() * 1e3,
            self.stats.late,
            self.stats.rounds,
            LATE.as_millis(),
            1e2 * self.stats.rested.as_secs_f64() / self.seconds,
        )?;
        match self.seat {
            Seat::AsAsked => write!(f, "{} (title default)", self.own),
            Seat::At(p) => write!(f, "{}", p.max(self.own)),
            Seat::WhileLate => write!(f, "{} (raised to {} while late, {}x)", self.own, NORMAL.max(self.own), self.stats.raised),
        }
    }
}

struct Loader {
    own: i32,
    given: i32,
    late: bool,
    late_threshold: Duration,
    late_streak: u32,
    hold_until: Option<Instant>,
    cooldown_until: Option<Instant>,
    began: Instant,
    rests: Option<Instant>,
    seat: Seat,
    stats: Stats,
}

impl Loader {
    fn new(own: i32, now: Instant, seat: Seat, cpus: usize) -> Self {
        let late_threshold = if cpus <= SMALL_CPU_LIMIT { LATE_SMALL_CPU } else { LATE };
        Self {
            own,
            given: own,
            late: false,
            late_threshold,
            late_streak: 0,
            hold_until: None,
            cooldown_until: None,
            began: now,
            rests: None,
            seat,
            stats: Stats::new(now),
        }
    }

    fn settle(&mut self, seat: Seat) -> Option<i32> {
        let wanted = seat.wants(self.own, self.late);
        if wanted == self.given {
            return None;
        }
        self.stats.raised += u32::from(wanted > self.given);
        self.given = wanted;
        Some(wanted)
    }

    fn round(&mut self, now: Instant, seat: Seat) -> (Option<i32>, Option<Summary>) {
        let took = now.saturating_duration_since(self.began);
        self.began = now;
        let is_late = took > self.late_threshold;
        if is_late {
            self.late_streak = self.late_streak.saturating_add(1);
            if self.late {
                self.hold_until = Some(now + HOLD);
            } else if self.late_streak >= LATE_STREAK && self.cooldown_until.is_none_or(|until| now >= until) {
                self.late = true;
                self.hold_until = Some(now + HOLD);
            }
        } else {
            self.late_streak = 0;
            if self.late && self.hold_until.is_some_and(|until| now >= until) {
                self.late = false;
                self.hold_until = None;
                self.cooldown_until = Some(now + COOLDOWN);
            }
        }
        self.stats.rounds += 1;
        self.stats.late += u32::from(is_late);
        self.stats.longest = self.stats.longest.max(took);
        let passed = now.saturating_duration_since(self.stats.since);
        let summary = (passed >= LOG_EVERY || seat != self.seat).then(|| Summary {
            seconds: passed.as_secs_f64(),
            seat: self.seat,
            own: self.own,
            stats: std::mem::replace(&mut self.stats, Stats::new(now)),
        });
        self.seat = seat;
        (self.settle(seat), summary.filter(|_| passed >= MIN_LOG_SPAN))
    }

    fn rests(&mut self, now: Instant) -> Option<i32> {
        self.rests = Some(now);
        self.late_streak = 0;
        if self.late && self.hold_until.is_none_or(|until| now >= until) {
            self.late = false;
            self.hold_until = None;
            self.cooldown_until = Some(now + COOLDOWN);
        }
        self.settle(self.seat)
    }

    fn wakes(&mut self, now: Instant) {
        if let Some(since) = self.rests.take() {
            let rested = now.saturating_duration_since(since);
            self.began += rested;
            self.stats.rested += rested;
        }
    }
}

struct Running {
    thread: usize,
    loader: Loader,
}

impl Running {
    fn here(now: Instant, seat: Seat) -> Self {
        let mut thread: HANDLE = std::ptr::null_mut();
        let own = unsafe {
            let process = GetCurrentProcess();
            DuplicateHandle(process, GetCurrentThread(), process, &mut thread, 0, 0, DUPLICATE_SAME_ACCESS);
            GetThreadPriority(GetCurrentThread())
        };
        let cpus = std::thread::available_parallelism().map_or(8, |n| n.get());
        Self { thread: thread as usize, loader: Loader::new(own, now, seat, cpus) }
    }

    fn apply(&self, priority: Option<i32>) {
        if let Some(p) = priority
            && self.thread != 0
        {
            unsafe { SetThreadPriority(self.thread as HANDLE, p) };
        }
    }
}

static ROUND_BODY: AtomicUsize = AtomicUsize::new(0);
static REST_BODY: AtomicUsize = AtomicUsize::new(0);
static SEAT: OnceLock<Seat> = OnceLock::new();
static RUNNING: Mutex<Option<Running>> = Mutex::new(None);

fn keep_last_error<T>(f: impl FnOnce() -> T) -> T {
    let err = unsafe { GetLastError() };
    let out = f();
    unsafe { SetLastError(err) };
    out
}

fn with_running(f: impl FnOnce(&mut Running, Instant)) {
    if let Some(running) = RUNNING.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        f(running, Instant::now());
    }
}

extern "system" fn hook_round() {
    let original: extern "system" fn() = unsafe { std::mem::transmute(ROUND_BODY.load(Acquire)) };
    keep_last_error(|| {
        let now = Instant::now();
        let seat = SEAT.get().copied().unwrap_or(Seat::AsAsked);
        let summary = {
            let mut guard = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
            let running = guard.get_or_insert_with(|| Running::here(now, seat));
            let (prio, summary) = running.loader.round(now, seat);
            running.apply(prio);
            summary
        };
        if let Some(line) = summary {
            tracing::info!("{line} ({SWITCH})");
        }
    });
    original();
}

extern "system" fn hook_rest(signal: usize) -> usize {
    let original: extern "system" fn(usize) -> usize =
        unsafe { std::mem::transmute(REST_BODY.load(Acquire)) };
    keep_last_error(|| {
        with_running(|running, now| {
            let prio = running.loader.rests(now);
            running.apply(prio);
        });
    });
    let done = original(signal);
    with_running(|running, now| running.loader.wakes(now));
    done
}

unsafe fn verify_known(base: usize) -> Result<(), String> {
    for (rva, expected) in KNOWN {
        let actual = unsafe { std::slice::from_raw_parts((base + rva) as *const u8, expected.len()) };
        if actual != expected {
            return Err(format!("bytes differ at title+{rva:#x}"));
        }
    }
    Ok(())
}

pub(crate) fn install(blake3_hex: &str, base: usize) {
    let cpus = std::thread::available_parallelism().map_or(8, |n| n.get());
    let asked = std::env::var(SWITCH).unwrap_or_default();
    let seat = Seat::parse(&asked, cpus).unwrap_or_else(|| {
        tracing::warn!("world loader: {SWITCH}={asked} invalid (expected -1, 0, 1, 2, or late); using default");
        Seat::parse("", cpus).unwrap_or(Seat::AsAsked)
    });
    if seat == Seat::AsAsked {
        return;
    }
    if !blake3_hex.eq_ignore_ascii_case(RETAIL_BUILD_HASH) {
        return;
    }
    // SAFETY: title image mapped at `base`; `verify_known` checks all prologues/call sites.
    let res = unsafe {
        verify_known(base).and_then(|()| {
            larp_loader::detour(base + ROUND_RVA, &ROUND_ENTRY, &[], hook_round as *const () as usize, &ROUND_BODY)
                .map_err(|e| format!("title+{ROUND_RVA:#x}: {e}"))?;
            larp_loader::detour(base + REST_RVA, &REST_ENTRY, &[], hook_rest as *const () as usize, &REST_BODY)
                .map_err(|e| format!("title+{REST_RVA:#x}: {e}"))
        })
    };
    match res {
        Ok(()) => {
            let _ = SEAT.set(seat);
            tracing::info!(?seat, cpus, "world loader priority active ({SWITCH})");
        }
        Err(why) => tracing::warn!("world loader priority skipped: {why}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seat_defaults_to_late_below_16_threads_and_respects_kill_switch() {
        assert_eq!(Seat::parse("", 12), Some(Seat::WhileLate));
        assert_eq!(Seat::parse("", 16), Some(Seat::AsAsked));
        assert_eq!(Seat::parse("-1", 12), Some(Seat::AsAsked));
        assert_eq!(Seat::parse("0", 12), Some(Seat::At(0)));
        assert_eq!(Seat::parse("2", 16), Some(Seat::At(2)));
        assert_eq!(Seat::parse("bogus", 12), None);
    }

    #[test]
    fn loader_requires_late_streak_holds_across_brief_rest_and_enforces_cooldown() {
        let mut t = Instant::now();
        let mut loader = Loader::new(-1, t, Seat::WhileLate, 12);

        // On <= 12T, 40 ms is below the 50 ms threshold and does not build a streak.
        t += Duration::from_millis(40);
        assert_eq!(loader.round(t, Seat::WhileLate).0, None);

        // Two 55 ms rounds are not enough (streak = 2 < 3).
        for _ in 0..2 {
            t += Duration::from_millis(55);
            assert_eq!(loader.round(t, Seat::WhileLate).0, None);
        }

        // Third consecutive late round promotes to NORMAL (0) and arms 500 ms hold.
        t += Duration::from_millis(55);
        assert_eq!(loader.round(t, Seat::WhileLate).0, Some(0));

        // Brief rest within 500 ms hold window keeps NORMAL priority.
        t += Duration::from_millis(100);
        assert_eq!(loader.rests(t), None);

        // Rest after 500 ms hold expires demotes back to -1 and starts 2000 ms cooldown.
        t += Duration::from_millis(450);
        assert_eq!(loader.rests(t), Some(-1));
        loader.wakes(t);

        // Three late rounds during 2000 ms cooldown do NOT re-promote.
        for _ in 0..3 {
            t += Duration::from_millis(55);
            assert_eq!(loader.round(t, Seat::WhileLate).0, None);
        }

        // Once cooldown (>= 2000 ms) has elapsed, another late round promotes again.
        t += Duration::from_millis(2000);
        assert_eq!(loader.round(t, Seat::WhileLate).0, Some(0));
    }

    #[test]
    fn loader_uses_33ms_threshold_above_12_threads() {
        let mut t = Instant::now();
        let mut loader = Loader::new(-1, t, Seat::WhileLate, 16);
        for expected in [None, None, Some(0)] {
            t += Duration::from_millis(40);
            assert_eq!(loader.round(t, Seat::WhileLate).0, expected);
        }
    }
}
