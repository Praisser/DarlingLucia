//! The title's performance counter.
//!
//! The title takes the ticks of `QueryPerformanceCounter` for the
//! processor's own, those of the time stamp counter: it works out "100
//! microseconds" in the former and hands that number to `mwaitx` as the
//! longest it will stand for a value in memory to change (a fence's, as it
//! waits for the card every frame; a count of jobs). On the console the two
//! are one clock. On a PC the system's counter has ten million ticks a
//! second and this processor's 4,700 million: the wait asked for 100 us
//! lasted 0.2, and the loop around it, which sleeps for zero milliseconds
//! between turns, went round 767,000 times a second. One thread of the title
//! stood so for 650 to 690 ms of every second in the world, 23 ms of every
//! frame, each turn a call into the kernel and back (luisd's run 69; trace
//! 65: 6.4 s of 19.5 inside `SleepEx`).
//!
//! So the title's counter is the time stamp counter here too, where the
//! processor has `mwaitx` and a counter that runs at one rate whatever the
//! core does: the wait then stands in the processor's light sleep until our
//! store to the fence wakes it, or for the 100 us the title meant.
//! `VICTORY_TITLE_CLOCK=host`: the system's counter, as before; `tsc`: the
//! processor's also where it has no `mwaitx` of its own.
//!
//! What we write for the title in the same ticks goes by this clock too (the
//! system timestamp a list writes when it has run, `crate::queue`).

use std::sync::OnceLock;

/// The system's counter and its ticks per second.
fn host_counter() -> u64 {
    #[cfg(windows)]
    {
        let mut count = 0;
        // SAFETY: a valid out pointer.
        unsafe { windows_sys::Win32::System::Performance::QueryPerformanceCounter(&mut count) };
        count as u64
    }
    #[cfg(not(windows))]
    0
}

fn host_frequency() -> u64 {
    #[cfg(windows)]
    {
        let mut ticks = 0;
        // SAFETY: a valid out pointer.
        unsafe { windows_sys::Win32::System::Performance::QueryPerformanceFrequency(&mut ticks) };
        (ticks as u64).max(1)
    }
    #[cfg(not(windows))]
    10_000_000
}

#[cfg(target_arch = "x86_64")]
fn stamp() -> u64 {
    // SAFETY: the time stamp counter, which every x86-64 processor has.
    #[allow(unused_unsafe)]
    unsafe {
        core::arch::x86_64::_rdtsc()
    }
}

/// What the processor says of itself: whether its time stamp counter runs at
/// one rate in every power state, and whether it has `monitorx`/`mwaitx`.
#[cfg(target_arch = "x86_64")]
fn processor() -> (bool, bool) {
    // SAFETY: the instruction every x86-64 processor has.
    #[allow(unused_unsafe)]
    let leaf = |n: u32| unsafe { core::arch::x86_64::__cpuid(n) };
    let most = leaf(0x8000_0000).eax;
    let invariant = most >= 0x8000_0007 && leaf(0x8000_0007).edx & 1 << 8 != 0;
    let waits = most >= 0x8000_0001 && leaf(0x8000_0001).ecx & 1 << 29 != 0;
    (invariant, waits)
}

/// Whether the title's counter is the processor's.
fn stamped() -> bool {
    static STAMPED: OnceLock<bool> = OnceLock::new();
    *STAMPED.get_or_init(|| {
        #[cfg(target_arch = "x86_64")]
        {
            let (invariant, waits) = processor();
            let asked = std::env::var("VICTORY_TITLE_CLOCK").ok();
            let on = match asked.as_deref().map(str::trim) {
                Some("host" | "0") => false,
                Some("tsc" | "1") => invariant,
                _ => invariant && waits,
            };
            tracing::info!(
                on,
                invariant,
                mwaitx = waits,
                "the title's performance counter is the processor's time stamp counter, as on the console (VICTORY_TITLE_CLOCK=host: the system's)"
            );
            on
        }
        #[cfg(not(target_arch = "x86_64"))]
        false
    })
}

/// The time stamp counter's ticks in a second, measured once against the
/// system's counter over a tenth of a second.
#[cfg(target_arch = "x86_64")]
fn stamps_a_second() -> u64 {
    static HZ: OnceLock<u64> = OnceLock::new();
    *HZ.get_or_init(|| {
        // The system's counter read on both sides of the processor's: the
        // middle is when it was read, to a few tens of nanoseconds.
        let both = || {
            let before = host_counter();
            let at = stamp();
            let after = host_counter();
            (before + (after - before) / 2, at)
        };
        let (c0, t0) = both();
        std::thread::sleep(std::time::Duration::from_millis(100));
        let (c1, t1) = both();
        let hz = (u128::from(t1 - t0) * u128::from(host_frequency()) / u128::from((c1 - c0).max(1))) as u64;
        tracing::info!(hz, "the time stamp counter's ticks a second, as the title is told");
        hz.max(1)
    })
}

/// The title's `QueryPerformanceCounter`.
pub fn title_clock() -> u64 {
    #[cfg(target_arch = "x86_64")]
    if stamped() {
        return stamp();
    }
    host_counter()
}

/// The title's `QueryPerformanceFrequency`.
pub fn title_clock_frequency() -> u64 {
    #[cfg(target_arch = "x86_64")]
    if stamped() {
        return stamps_a_second();
    }
    host_frequency()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The clock goes forward at the rate it says, whichever it is.
    #[test]
    fn the_title_clock_runs_at_the_rate_it_gives() {
        let hz = title_clock_frequency();
        assert!(hz >= 1_000_000, "{hz} ticks a second");
        let (from, began) = (title_clock(), std::time::Instant::now());
        std::thread::sleep(std::time::Duration::from_millis(50));
        let (ticks, s) = (title_clock() - from, began.elapsed().as_secs_f64());
        let measured = ticks as f64 / s;
        assert!((measured / hz as f64 - 1.0).abs() < 0.02, "{measured} ticks a second against {hz}");
    }

    /// The time stamp counter's rate is a processor's: some thousand million
    /// a second, and the same when measured again.
    #[cfg(all(windows, target_arch = "x86_64"))]
    #[test]
    fn the_time_stamp_counter_is_measured() {
        let hz = stamps_a_second();
        assert!((500_000_000..20_000_000_000).contains(&hz), "{hz} ticks a second");
        let (c0, t0) = (host_counter(), stamp());
        std::thread::sleep(std::time::Duration::from_millis(60));
        let (c1, t1) = (host_counter(), stamp());
        let again = (t1 - t0) as f64 * host_frequency() as f64 / (c1 - c0) as f64;
        assert!((again / hz as f64 - 1.0).abs() < 0.001, "{again} against {hz}");
    }
}
