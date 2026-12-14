use std::{
    sync::{
        OnceLock,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    time::Instant,
};
#[derive(Clone, Copy)]
pub(crate) struct Options {
    pub catalog: bool,
    pub priority: bool,
    pub keys: bool,
    pub batches: bool,
    pub overlap: bool,
    pub timing: bool,
}
pub(crate) fn options() -> Options {
    static CFG: OnceLock<Options> = OnceLock::new();
    *CFG.get_or_init(|| {
        Options {
            catalog: super::switch("LARP_WAVE8_CATALOG", true),
            priority: super::switch("LARP_WAVE8_PRIORITY", true),
            keys: super::enabled() && super::switch("LARP_WAVE8_KEYS", true),
            batches: super::switch("LARP_WAVE8_BATCHES", true),
            overlap: super::enabled() && super::switch("LARP_WAVE8_OVERLAP", true),
            timing: super::enabled() && super::switch("LARP_WAVE8_TIMING", true),
        }
    })
}
static NS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
static N: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
static PEAK: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
pub(crate) struct Timer(usize, Instant);
pub(crate) fn span(i: usize) -> Option<Timer> {
    options().timing.then(|| Timer(i, Instant::now()))
}
impl Drop for Timer {
    fn drop(&mut self) {
        let ns = self.1.elapsed().as_nanos() as u64;
        N[self.0].fetch_add(1, Relaxed);
        NS[self.0].fetch_add(ns, Relaxed);
        PEAK[self.0].fetch_max(ns, Relaxed);
    }
}
pub(crate) fn mark(key: &str, action: &'static str) {
    if options().keys {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut h = DefaultHasher::new();
        key.hash(&mut h);
        tracing::info!(id = h.finish(), action, "wave8 key");
    }
}
pub(crate) fn rank(seed: bool, local: bool, quad: bool, early: bool, priority: bool) -> (bool, u8) {
    (
        priority && !(local && seed),
        if early {
            super::wave7::rank(seed, quad)
        } else {
            0
        },
    )
}
pub(crate) struct Chunk(Instant, usize, bool);
pub(crate) fn begin(lane: usize, worker: bool) -> Option<Chunk> {
    options()
        .overlap
        .then(|| Chunk(Instant::now(), lane, worker))
}
impl Drop for Chunk {
    fn drop(&mut self) {
        let ns = self.0.elapsed().as_nanos() as u64;
        if ns <= 100_000_000 {
            return;
        }
        tracing::info!(ns, lane = self.1, worker = self.2, "wave8 overlap");
    }
}
fn take<const M: usize>(a: &[AtomicU64; M]) -> [u64; M] {
    a.each_ref().map(|c| c.swap(0, Relaxed))
}
pub(crate) fn report(report_frames: u64) {
    let Options {
        catalog,
        priority,
        keys,
        batches,
        overlap,
        timing,
    } = options();
    if !(catalog || priority || keys || batches || overlap || timing) {
        return;
    }

    let ns = take(&NS);
    let calls = take(&N);
    let peak = take(&PEAK);
    tracing::info!(
        report_frames,
        catalog,
        priority,
        keys,
        batches,
        overlap,
        timing,
        ?ns,
        ?calls,
        ?peak,
        "wave8 detail: ns"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn repeated_first() {
        assert!(rank(true, true, false, true, true) < rank(true, false, true, true, true));
    }
    #[test]
    fn fallback_order() {
        assert_eq!(rank(false, true, true, true, false), (false, 2));
        assert_eq!(rank(true, true, true, false, false), (false, 0));
    }
}
