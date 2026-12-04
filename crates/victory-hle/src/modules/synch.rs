//! The title's clock and its `Sleep`.
//!
//! `QueryPerformanceCounter` and `QueryPerformanceFrequency` are the title's
//! clock as the console has it ([`victory_gpu::title_clock`]): the title
//! hands a time in its ticks to `mwaitx`, which counts in the processor's.
//!
//! `Sleep` goes to the host as it is, counted: where the title waits for a
//! value in memory it sleeps for zero milliseconds between looks, and with
//! the system's clock that loop went round 767,000 times a second, each turn
//! a call into the kernel and back (luisd's run 69). A line every five
//! seconds says how many calls there were, how many of them were turns of
//! such a loop, and the loops by how long they lasted: what the title waits
//! for, and for how long, without a trace.
#![allow(non_snake_case)]
// Title code calls these through its import table, passing pointers the real
// API would trust.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

use windows_sys::Win32::System::Threading as host;

use crate::{HleModule, hle_export};

/// A `Sleep(0)` that comes this soon after the thread's last one is a turn
/// of a loop, in microseconds: the title looked at what it waits for and
/// asked again. (With the processor's clock a turn stands up to 100 us in
/// `mwaitx` first: [`victory_gpu::title_clock`].)
const GAP_US: u64 = 150;

fn ticks() -> u64 {
    // SAFETY: the time stamp counter, which every x86-64 processor has.
    #[allow(unused_unsafe)]
    unsafe {
        core::arch::x86_64::_rdtsc()
    }
}

/// The counter's ticks in a microsecond (measured once, over 2 ms).
fn per_us() -> u64 {
    static PER_US: OnceLock<u64> = OnceLock::new();
    *PER_US.get_or_init(|| {
        let (began, from) = (std::time::Instant::now(), ticks());
        while began.elapsed() < std::time::Duration::from_millis(2) {
            std::hint::spin_loop();
        }
        let us = began.elapsed().as_micros() as u64;
        ((ticks() - from) / us.max(1)).max(1)
    })
}

/// What a thread's `Sleep(0)` calls have been lately.
struct Waiting {
    /// When this thread's last `Sleep(0)` returned (0: none yet).
    last: Cell<u64>,
    /// When the loop under way began, and its turns so far.
    began: Cell<u64>,
    turns: Cell<u32>,
    /// Calls and turns not yet added to [`COUNTS`].
    counted: Cell<[u32; 2]>,
}

thread_local! {
    static WAITING: Waiting = const {
        Waiting { last: Cell::new(0), began: Cell::new(0), turns: Cell::new(0), counted: Cell::new([0; 2]) }
    };
}

/// Since the start: calls of `Sleep(0)`, and those that were turns of a loop.
static COUNTS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
/// Loops ended, by how long they lasted (under 10 us, 100 us, 1 ms, 10 ms,
/// longer): how many, and their microseconds.
static LOOPS: [[AtomicU64; 2]; 5] = [const { [const { AtomicU64::new(0) }; 2] }; 5];
static LONGEST_US: AtomicU64 = AtomicU64::new(0);
/// When the next line is due (ticks), and what the last one had.
static NEXT_LINE: AtomicU64 = AtomicU64::new(0);
static LAST_LINE: Mutex<[u64; 12]> = Mutex::new([0; 12]);

/// A loop of this thread ended after `us` microseconds.
fn loop_ended(us: u64) {
    let class = match us {
        0..10 => 0,
        10..100 => 1,
        100..1_000 => 2,
        1_000..10_000 => 3,
        _ => 4,
    };
    LOOPS[class][0].fetch_add(1, Relaxed);
    LOOPS[class][1].fetch_add(us, Relaxed);
    if us > LONGEST_US.load(Relaxed) {
        LONGEST_US.fetch_max(us, Relaxed);
        // Where the title waits so long, for the first records over a
        // millisecond.
        #[cfg(feature = "diagnostics")]
        if us >= 1_000 {
            static SAID: AtomicU64 = AtomicU64::new(0);
            if SAID.fetch_add(1, Relaxed) < 6 {
                tracing::info!(us, callers = %super::kernel::callers(), "a loop of Sleep(0) of the title, the longest so far");
            }
        }
    }
}

/// The line, every five seconds, by whichever thread comes by.
fn line(now: u64) {
    let due = NEXT_LINE.load(Relaxed);
    let every = 5_000_000 * per_us();
    if due == 0 {
        let _ = NEXT_LINE.compare_exchange(0, now + every, Relaxed, Relaxed);
        return;
    }
    if now < due || NEXT_LINE.compare_exchange(due, now + every, Relaxed, Relaxed).is_err() {
        return;
    }
    // (Seconds since the line before: a thread that sleeps seldom may come
    // by late.)
    let s = 5.0 + now.saturating_sub(due) as f64 / per_us() as f64 / 1e6;
    let mut seen = [0u64; 12];
    for (to, from) in seen.iter_mut().zip(&COUNTS) {
        *to = from.load(Relaxed);
    }
    for (class, pair) in LOOPS.iter().enumerate() {
        seen[2 + 2 * class] = pair[0].load(Relaxed);
        seen[3 + 2 * class] = pair[1].load(Relaxed);
    }
    let since = {
        let mut last = LAST_LINE.lock().unwrap_or_else(|e| e.into_inner());
        let since: [u64; 12] = std::array::from_fn(|i| seen[i].saturating_sub(last[i]));
        *last = seen;
        since
    };
    if since[0] == 0 {
        return;
    }
    let ms = |us: u64| us as f64 / 1e3 / s;
    tracing::info!(
        "the title's Sleep(0) a second: {:.0} calls, {:.0} of them turns of a wait loop (the next within {GAP_US} us); \
         loops ended, by how long they lasted: under 10 us {:.0} ({:.1} ms), under 100 us {:.0} ({:.1} ms), under 1 ms {:.0} ({:.1} ms), \
         under 10 ms {:.0} ({:.1} ms), longer {:.0} ({:.1} ms), the longest so far {:.1} ms",
        since[0] as f64 / s,
        since[1] as f64 / s,
        since[2] as f64 / s,
        ms(since[3]),
        since[4] as f64 / s,
        ms(since[5]),
        since[6] as f64 / s,
        ms(since[7]),
        since[8] as f64 / s,
        ms(since[9]),
        since[10] as f64 / s,
        ms(since[11]),
        LONGEST_US.load(Relaxed) as f64 / 1e3,
    );
}

/// `Sleep(0)` of the title.
fn yielded() {
    let per_us = per_us();
    let now = ticks();
    WAITING.with(|w| {
        let last = w.last.get();
        let in_loop = last != 0 && now.wrapping_sub(last) < GAP_US * per_us;
        let mut counted = w.counted.get();
        counted[0] += 1;
        if in_loop {
            counted[1] += 1;
            w.turns.set(w.turns.get() + 1);
        } else {
            // The loop before this call, if it was one, ended at its last
            // return.
            if w.turns.get() != 0 {
                loop_ended(last.wrapping_sub(w.began.get()) / per_us);
            }
            w.began.set(now);
            w.turns.set(0);
        }
        // SAFETY: the title's own call.
        unsafe { host::Sleep(0) };
        let done = ticks();
        w.last.set(done);
        // (Often enough for a loop of 100 us turns, seldom enough for one of
        // 1 us turns.)
        if counted[0] & 0x3f == 0 {
            for (total, n) in COUNTS.iter().zip(counted) {
                total.fetch_add(u64::from(n), Relaxed);
            }
            counted = [0; 2];
            line(done);
        }
        w.counted.set(counted);
    });
}

/// The title's `Sleep`: see the module.
pub extern "system" fn Sleep(ms: u32) {
    if ms == 0 {
        yielded();
    } else {
        // SAFETY: the title's own call.
        unsafe { host::Sleep(ms) };
    }
}

/// The title's performance counter ([`victory_gpu::title_clock`]).
pub extern "system" fn QueryPerformanceCounter(count: *mut i64) -> i32 {
    if count.is_null() {
        return 0;
    }
    // SAFETY: checked non-null; the title's own out pointer.
    unsafe { count.write_unaligned(victory_gpu::title_clock() as i64) };
    1
}

/// Its ticks in a second.
pub extern "system" fn QueryPerformanceFrequency(frequency: *mut i64) -> i32 {
    if frequency.is_null() {
        return 0;
    }
    // SAFETY: checked non-null; the title's own out pointer.
    unsafe { frequency.write_unaligned(victory_gpu::title_clock_frequency() as i64) };
    1
}

pub(crate) fn module() -> HleModule {
    HleModule {
        name: "synch",
        dlls: &["api-ms-win-core-synch-*", "api-ms-win-core-profile-*"],
        exports: vec![
            hle_export!(Sleep),
            hle_export!(QueryPerformanceCounter),
            hle_export!(QueryPerformanceFrequency),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A loop of zero sleeps is seen as one, counted, and comes back.
    #[test]
    fn a_loop_of_zero_sleeps_is_counted_as_one() {
        let before: Vec<u64> = LOOPS.iter().map(|l| l[0].load(Relaxed)).collect();
        // Some work first: the next call begins a loop.
        std::thread::sleep(std::time::Duration::from_millis(2));
        for _ in 0..2_000 {
            Sleep(0);
        }
        // Work again: the call after it ends the loop.
        std::thread::sleep(std::time::Duration::from_millis(2));
        Sleep(0);
        let after: Vec<u64> = LOOPS.iter().map(|l| l[0].load(Relaxed)).collect();
        let ended: u64 = after.iter().zip(&before).map(|(a, b)| a - b).sum();
        assert!(ended >= 1, "no loop was seen to end: {before:?} {after:?}");
        assert!(per_us() > 100, "the counter is slower than any processor's: {}", per_us());
        let began = std::time::Instant::now();
        Sleep(2);
        assert!(began.elapsed() >= std::time::Duration::from_millis(1));
    }

    /// The title's counter and its rate go together.
    #[test]
    fn the_title_clock_is_a_pair() {
        let (mut hz, mut from, mut to) = (0i64, 0i64, 0i64);
        assert_eq!(QueryPerformanceFrequency(&mut hz), 1);
        assert_eq!(QueryPerformanceCounter(&mut from), 1);
        let began = std::time::Instant::now();
        std::thread::sleep(std::time::Duration::from_millis(40));
        assert_eq!(QueryPerformanceCounter(&mut to), 1);
        let (ticks, s) = ((to - from) as f64, began.elapsed().as_secs_f64());
        assert!(hz >= 1_000_000 && (ticks / s / hz as f64 - 1.0).abs() < 0.03, "{ticks} ticks in {s} s at {hz}");
        assert_eq!(QueryPerformanceFrequency(std::ptr::null_mut()), 0);
    }
}
