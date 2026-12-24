//! The once-a-second sweep before a submission starts, and the pool of
//! scratch chunks it trims.

use super::*;

/// Things of some sizes that nothing holds now, kept for whoever next asks
/// for one of the same size.
pub(super) struct Spare<T> {
    kept: Vec<(T, u64)>,
    pub(super) bytes: u64,
    /// The fewest bytes kept since [`Spare::release_unneeded`] last looked.
    least: u64,
    unneeded: crate::idlepool::Unneeded,
}

impl<T> Spare<T> {
    pub(super) const fn new() -> Self {
        Spare { kept: Vec::new(), bytes: 0, least: 0, unneeded: crate::idlepool::Unneeded::new() }
    }

    /// A kept thing of `size` bytes, the one given last.
    pub(super) fn take(&mut self, size: u64) -> Option<T> {
        let at = self.kept.iter().rposition(|(_, s)| *s == size)?;
        self.bytes -= size;
        self.least = self.least.min(self.bytes);
        Some(self.kept.remove(at).0)
    }

    /// Keeps `thing` (`size` bytes) unless that takes the kept bytes past
    /// `most`: then it comes back.
    pub(super) fn give(&mut self, thing: T, size: u64, most: u64) -> Option<T> {
        if self.bytes + size > most {
            return Some(thing);
        }
        self.bytes += size;
        self.kept.push((thing, size));
        None
    }

    /// Evicts oldest kept chunks until total retained bytes fits within `max_bytes`,
    /// returning each evicted chunk with its byte size.
    pub(super) fn trim_to(&mut self, max_bytes: u64) -> Vec<(T, u64)> {
        let mut evicted = Vec::new();
        while self.bytes > max_bytes && !self.kept.is_empty() {
            let (thing, size) = self.kept.remove(0);
            self.bytes = self.bytes.saturating_sub(size);
            evicted.push((thing, size));
        }
        evicted
    }

    /// The most bytes to keep so that only what nothing needed for the last
    /// seconds goes ([`crate::idlepool`]).
    fn needed(&mut self) -> u64 {
        let least = std::mem::replace(&mut self.least, self.bytes).min(self.bytes);
        self.bytes - self.unneeded.look(least)
    }
}

/// Trims pooled scratch buffers in [`SPARE`]: what nothing needed for the
/// last seconds, or without that rule what is past a bound that depends on
/// free physical RAM.
fn trim_spare() -> Vec<(Chunk, u64)> {
    let max_bytes = if crate::perf_flags::opt_sweep_idle() {
        SPARE.lock().unwrap_or_else(|e| e.into_inner()).needed()
    } else {
        match available_physical_ram() {
            Some(avail) if avail < (2 << 30) => 0,
            Some(avail) if avail < (4 << 30) => 32 << 20,
            _ => SPARE_MOST,
        }
    };
    trim_spare_from(&SPARE, max_bytes, &ALIVE)
}

/// Milliseconds a sweep may take before it is logged.
const SLOW_SWEEP_MS: u128 = 2;

/// Once a second, before a submission starts: lets go of what nothing
/// names any more (copies of windows of title memory).
/// Note: staged descriptor sweeps (`crate::descriptor::stage::sweep`) run
/// incrementally outside `submitted.lock()` via [`sweep_staged_outside_lock`].
pub(super) fn sweep() {
    tick();
    static LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let now = now_ms();
    let last = LAST.load(Ordering::Relaxed);
    if now < last + 1000
        || LAST
            .compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed)
            .is_err()
    {
        return;
    }
    let from = std::time::Instant::now();
    let mut steps: [(&str, u128); 8] = [("", 0); 8];
    let mut step = 0;
    let mut done = |name: &'static str| {
        steps[step] = (name, from.elapsed().as_micros());
        step += 1;
    };
    crate::pipeline::save_lists_soon();
    reclaim_idle_aux_lists();
    done("lists");
    let spare = trim_spare();
    let spares = spare.len();
    if crate::perf_flags::opt_sweep_idle() {
        // Released off the submitting thread: no list holds them.
        if !spare.is_empty() {
            reap_now(0, spare);
        }
        done("scratch");
        let allocators = crate::allocators::release_unneeded();
        if !allocators.is_empty() {
            reap_now(0, allocators);
        }
        done("allocators");
    } else {
        drop(spare);
        done("scratch");
        let avail = available_physical_ram();
        crate::allocators::trim_free(if avail.is_some_and(|a| a < (2 << 30)) {
            8
        } else if avail.is_some_and(|a| a < (4 << 30)) {
            16
        } else {
            32
        });
        done("allocators");
        crate::heapfeed::reclaim_idle(if avail.is_some_and(|a| a < (2 << 30)) { 0 } else { 2 });
    }
    done("fed heap arenas");
    crate::memory::sweep_idle();
    crate::poolheap::reclaim_stale();
    crate::rt::prune_live();
    crate::pieces::sweep_idle();
    done("copies");
    crate::shadow::let_go_idle();
    done("windows");
    trim_card_work(now);
    let finished = finished();
    crate::shadow::trim_uploads(finished, now);
    crate::heapfeed::trim_uploads(finished, now);
    done("idle arenas");
    if from.elapsed().as_millis() >= SLOW_SWEEP_MS {
        tracing::debug!("sweep: {} us; {spares} scratch chunks let go; us since its start after each step: {steps:?}", from.elapsed().as_micros());
    }
}

#[cfg(test)]
mod tests {
    use super::Spare;

    #[test]
    fn scratch_that_every_frame_uses_stays_and_the_rest_goes() {
        let mut spare: Spare<u32> = Spare::new();
        for i in 0..6 {
            assert!(spare.give(i, 10, 1000).is_none());
        }
        let mut gone = Vec::new();
        for _ in 0..12 {
            // A second of frames that need four at once.
            let used: Vec<u32> = (0..4).map(|_| spare.take(10).unwrap()).collect();
            for t in used {
                assert!(spare.give(t, 10, 1000).is_none());
            }
            let most = spare.needed();
            gone.extend(spare.trim_to(most));
        }
        assert_eq!(gone, vec![(0, 10), (1, 10)]);
        assert_eq!(spare.bytes, 40);
    }
}
