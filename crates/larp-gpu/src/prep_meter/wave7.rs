//! Interval counters. Worker wall times may overlap. Resource and lock samples
//! are deliberately independent of the earlier command sampling offsets.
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
    pub residency: bool,
    pub early: bool,
    pub release: bool,
    pub srv: bool,
    pub locks: bool,
    pub demand: bool,
}
pub(crate) fn options() -> Options {
    static CFG: OnceLock<Options> = OnceLock::new();
    *CFG.get_or_init(|| {
        Options {
            residency: super::enabled() && super::switch("LARP_WAVE7_RESIDENCY", true),
            early: super::switch("LARP_WAVE7_EARLY", true),
            release: super::switch("LARP_WAVE7_RELEASE", true),
            srv: super::switch("LARP_WAVE7_SRV", true),
            locks: super::enabled() && super::switch("LARP_WAVE7_LOCKS", true),
            demand: super::switch("LARP_WAVE7_DEMAND", true),
        }
    })
}
static EVENTS: [AtomicU64; 16] = [const { AtomicU64::new(0) }; 16];
static NS: [AtomicU64; 9] = [const { AtomicU64::new(0) }; 9];
static N: [AtomicU64; 9] = [const { AtomicU64::new(0) }; 9];
static PEAK: [AtomicU64; 9] = [const { AtomicU64::new(0) }; 9];
thread_local! {
 static SAMPLES:Cell<[u32;3]>=const{Cell::new([0;3])};
 static WAIT:Cell<u64>=const{Cell::new(0)};
}
pub(crate) fn event(index: usize) {
    if super::enabled() { EVENTS[index].fetch_add(1, Relaxed); }
}
pub(crate) fn residency(i: usize) {
    if options().residency {
        event(i);
    }
}
pub(crate) fn sample(k: usize) -> bool {
    if !super::enabled() { return false; }
    let mut seq = SAMPLES.get();
    let v = seq[k];
    seq[k] = v.wrapping_add(1);
    SAMPLES.set(seq);
    v & 127 == 47
}
pub(crate) struct Timer(usize, Instant);
pub(crate) fn span(i: usize, enabled: bool) -> Option<Timer> {
    (enabled && super::enabled()).then(|| Timer(i, Instant::now()))
}
impl Drop for Timer {
    fn drop(&mut self) {
        let ns = self.1.elapsed().as_nanos() as u64;
        N[self.0].fetch_add(1, Relaxed);
        NS[self.0].fetch_add(ns, Relaxed);
        PEAK[self.0].fetch_max(ns, Relaxed);
        if self.0 == 5 {
            WAIT.set(WAIT.get().wrapping_add(ns));
        }
    }
}
pub(crate) struct Chunk(Instant, u64, usize, bool);
pub(crate) fn begin(lane: usize, worker: bool) -> Option<Chunk> {
    options()
        .locks
        .then(|| Chunk(Instant::now(), WAIT.get(), lane, worker))
}
impl Drop for Chunk {
    fn drop(&mut self) {
        let ns = self.0.elapsed().as_nanos() as u64;
        if ns <= 100_000_000 {
            return;
        }
        let pending_ns = WAIT.get().wrapping_sub(self.1);
        event(if pending_ns == 0 { 14 } else { 15 });
        tracing::info!(
            ns,
            pending_ns,
            lane = self.2,
            worker = self.3,
            "wave7 long translation"
        );
    }
}
pub(crate) fn rank(seed: bool, quad: bool) -> u8 {
    match (seed, quad) {
        (true, true) => 0,
        (true, false) => 1,
        (false, true) => 2,
        _ => 3,
    }
}
pub(crate) fn release_early(available: Option<u64>, commit: Option<u64>) -> bool {
    available.is_some_and(|v| v < 3 << 30) || commit.is_some_and(|v| v < 4 << 30)
}
fn take<const M: usize>(a: &[AtomicU64; M]) -> [u64; M] {
    a.each_ref().map(|c| c.swap(0, Relaxed))
}
pub(crate) fn report(report_frames: u64) {
    let Options {
        residency,
        early,
        release,
        srv,
        locks,
        demand,
    } = options();
    if !(residency || early || release || srv || locks || demand) {
        return;
    }
    let events = take(&EVENTS);
    let ns = take(&NS);
    let calls = take(&N);
    let peak = take(&PEAK);
    tracing::info!(
        report_frames,
        residency,
        early,
        release,
        srv,
        locks,
        demand,
        ?events,
        ?ns,
        ?calls,
        ?peak,
        "wave7 detail: ns"
    );
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wave7_rank() {
        let mut entries = [
            (false, false, 0),
            (true, false, 1),
            (false, true, 2),
            (true, true, 3),
            (true, false, 4),
        ];
        entries.sort_by_key(|e| rank(e.0, e.1));
        assert_eq!(entries.map(|e| e.2), [3, 1, 4, 2, 0]);
    }
    #[test]
    fn wave7_releases_only_under_pressure() {
        assert!(!release_early(None, None));
        assert!(!release_early(Some(3 << 30), Some(4 << 30)));
        assert!(release_early(Some((3 << 30) - 1), None));
        assert!(release_early(None, Some((4 << 30) - 1)));
    }
    #[test]
    fn wave7_sample_streams_are_independent() {
        SAMPLES.set([0; 3]);
        let profiling = crate::prep_meter::enabled();
        assert_eq!((0..256).filter(|_| sample(0)).count(), if profiling { 2 } else { 0 });
        assert_eq!(SAMPLES.get(), if profiling { [256, 0, 0] } else { [0; 3] });
        assert!(!sample(1));
    }
}
