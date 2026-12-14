//! Local experiment. Sampled spans overlap, chunk and pipeline counts are independent.
use std::{
    cell::Cell,
    sync::{
        OnceLock,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    time::Instant,
};
#[derive(Clone, Copy)]
pub(crate) struct Options {
    pub profile: bool,
    pub tables: bool,
    pub roots: bool,
    pub memo: bool,
    pub stalls: bool,
    pub pipeline: bool,
}
pub(crate) fn options() -> Options {
    static CFG: OnceLock<Options> = OnceLock::new();
    *CFG.get_or_init(|| {
        Options {
            profile: super::enabled() && super::switch("LARP_WAVE6_PROFILE", true),
            tables: super::switch("LARP_WAVE6_TABLES", true),
            roots: super::switch("LARP_WAVE6_ROOTS", true),
            memo: super::switch("LARP_WAVE6_MEMO", false),
            stalls: super::enabled() && super::switch("LARP_WAVE6_STALLS", true),
            pipeline: super::enabled() && super::switch("LARP_WAVE6_PIPELINE", true),
        }
    })
}
thread_local! {
 static SEQ:Cell<u32>=const{Cell::new(0)};
 static ACTIVE:Cell<bool>=const{Cell::new(false)};
}
static EVENTS: [AtomicU64; 16] = [const { AtomicU64::new(0) }; 16];
static NS: [AtomicU64; 12] = [const { AtomicU64::new(0) }; 12];
static CALLS: [AtomicU64; 12] = [const { AtomicU64::new(0) }; 12];
static MAX: [AtomicU64; 12] = [const { AtomicU64::new(0) }; 12];
static CHUNKS: [AtomicU64; 9] = [const { AtomicU64::new(0) }; 9];
pub(crate) struct Sample(bool);
pub(crate) fn sample() -> Sample {
    let active = options().profile && SEQ.replace(SEQ.get().wrapping_add(1)) & 63 == 15;
    Sample(ACTIVE.replace(active))
}
impl Drop for Sample {
    fn drop(&mut self) {
        ACTIVE.set(self.0);
    }
}
#[inline]
pub(crate) fn event(i: usize) {
    if ACTIVE.get() {
        EVENTS[i].fetch_add(1, Relaxed);
    }
}
pub(crate) struct Timer(usize, Instant);
#[inline]
pub(crate) fn span(i: usize) -> Option<Timer> {
    ACTIVE.get().then(|| Timer(i, Instant::now()))
}
pub(crate) fn pipeline(i: usize) -> Option<Timer> {
    options().pipeline.then(|| Timer(i, Instant::now()))
}
impl Drop for Timer {
    fn drop(&mut self) {
        let ns = self.1.elapsed().as_nanos() as u64;
        CALLS[self.0].fetch_add(1, Relaxed);
        NS[self.0].fetch_add(ns, Relaxed);
        MAX[self.0].fetch_max(ns, Relaxed);
    }
}
pub(crate) fn chunk(start: Instant, lane: usize, worker: bool, commands: u64, words: usize) {
    let ns = start.elapsed().as_nanos() as u64;
    CHUNKS[0].fetch_add(1, Relaxed);
    CHUNKS[1].fetch_max(ns, Relaxed);
    if ns <= 10_000_000 {
        return;
    }
    for (i, ms) in [10, 25, 50, 100, 200].into_iter().enumerate() {
        if ns > ms * 1_000_000 {
            CHUNKS[2 + i].fetch_add(1, Relaxed);
        }
    }
    // Bound logging for moderate spikes. Always retain the counts and peak.
    if ns > 100_000_000 || (ns > 25_000_000 && CHUNKS[7].fetch_add(1, Relaxed) < 4) {
        CHUNKS[8].fetch_add(1, Relaxed);
        tracing::info!(ns, lane, worker, commands, words, "wave6 slow chunk");
    }
}
fn take<const N: usize>(a: &[AtomicU64; N]) -> [u64; N] {
    a.each_ref().map(|v| v.swap(0, Relaxed))
}
pub(crate) fn report(report_frames: u64) {
    let Options {
        profile,
        tables,
        roots,
        memo,
        stalls,
        pipeline,
    } = options();
    if !(profile || tables || roots || memo || stalls || pipeline) {
        return;
    }
    let events = take(&EVENTS);
    let ns = take(&NS);
    let calls = take(&CALLS);
    let peak = take(&MAX);
    let chunks = take(&CHUNKS);
    tracing::info!(
        report_frames,
        profile,
        tables,
        roots,
        memo,
        stalls,
        pipeline,
        ?events,
        ?ns,
        ?calls,
        ?peak,
        ?chunks,
        "wave6 detail: ns"
    );
}
/// The same total capacity. Probe one more slot on a collision. Only evict
/// the primary if both places contain unrelated keys. Never return a near match.
#[inline]
pub(crate) fn probe<T>(
    slots: &[Option<(u64, u64, T)>],
    primary: usize,
    address: u64,
    len: u64,
    enabled: bool,
) -> usize {
    let Some((a, l, _)) = &slots[primary] else {
        return primary;
    };
    if (*a, *l) == (address, len) {
        event(7);
        return primary;
    }
    event(8);
    if !enabled {
        return primary;
    }
    let second = primary ^ (slots.len() / 2);
    match &slots[second] {
        None => {
            event(9);
            second
        }
        Some((b, m, _)) if (*b, *m) == (address, len) => {
            event(10);
            second
        }
        _ => {
            event(11);
            primary
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wave6_collision() {
        for n in [64, 128] {
            let mut slots = vec![None; n];
            let p = n - 1;
            let q = p ^ (n / 2);
            slots[p] = Some((123, 4, 1));
            assert_eq!(probe(&slots, p, 123, 4, true), p);
            assert_eq!(probe(&slots, p, 123, 5, false), p);
            assert_eq!(probe(&slots, p, 123, 5, true), q);
            slots[q] = Some((123, 5, 2));
            assert_eq!(probe(&slots, p, 123, 5, true), q);
            assert_eq!(probe(&slots, p, 124, 5, true), p);
            assert_eq!(probe(&slots, p, 123, 6, true), p);
            slots.fill(None);
            assert_eq!(probe(&slots, p, 123, 5, true), p);
        }
    }
    #[test]
    fn wave6_sampling() {
        let mut count = 0;
        for _ in 0..128 {
            let _s = sample();
            count += usize::from(span(0).is_some());
        }
        assert_eq!(count, if options().profile { 2 } else { 0 });
        assert!(span(0).is_none());
    }
}
