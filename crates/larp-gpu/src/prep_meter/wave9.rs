use std::sync::{
    OnceLock,
    atomic::{AtomicU64, Ordering::Relaxed},
};
#[derive(Clone, Copy)]
pub(crate) struct Options {
    pub reuse: bool,
    pub srv: bool,
    pub copies: bool,
    pub words: bool,
    pub cost: bool,
    pub profile: bool,
}
pub(crate) fn options() -> Options {
    static CFG: OnceLock<Options> = OnceLock::new();
    *CFG.get_or_init(|| {
        Options {
            reuse: super::switch("LARP_WAVE9_REUSE", true),
            srv: super::switch("LARP_WAVE9_SRV", true),
            copies: super::switch("LARP_WAVE9_COPIES", true),
            words: super::switch("LARP_WAVE9_WORDS", true),
            cost: super::switch("LARP_WAVE9_COST", true),
            profile: super::enabled() && super::switch("LARP_WAVE9_PROFILE", true),
        }
    })
}
// Shard hot counters to avoid serializing draw workers on one cache line.
#[repr(align(128))]
struct Counters([AtomicU64; 20]);
static COUNTS: [Counters; 32] = [const { Counters([const { AtomicU64::new(0) }; 20]) }; 32];
static NEXT: AtomicU64 = AtomicU64::new(0);
thread_local! {static INDEX:usize=NEXT.fetch_add(1,Relaxed) as usize%32;}
#[inline]
pub(crate) fn note(k: usize) {
    if options().profile {
        INDEX.with(|i| {
            COUNTS[*i].0[k].fetch_add(1, Relaxed);
        });
    }
}
pub(crate) fn score(backlog: u64, estimate: u64) -> u64 {
    backlog.clamp(1, 32)
        * if estimate == 0 {
            100_000
        } else {
            estimate.clamp(10_000, 2_000_000)
        }
}
pub(crate) fn smooth(before: u64, ns: u64) -> u64 {
    let v = ns.clamp(1, 2_000_000);
    if before == 0 { v } else { (before * 3 + v) / 4 }
}
pub(crate) fn batch(away: usize, tables: usize) -> bool {
    tables >= 2 && (1..=256).contains(&away)
}
pub(crate) fn tail(ns: u64) {
    note(if ns >= 10_000_000 {
        19
    } else if ns >= 2_000_000 {
        18
    } else {
        17
    });
}
pub(crate) fn report(report_frames: u64) {
    let Options {
        reuse,
        srv,
        copies,
        words,
        cost,
        profile,
    } = options();
    if !(reuse || srv || copies || words || cost || profile) {
        return;
    }

    let events: [u64; 20] =
        std::array::from_fn(|i| COUNTS.iter().map(|c| c.0[i].swap(0, Relaxed)).sum());
    tracing::info!(
        report_frames,
        reuse,
        srv,
        copies,
        words,
        cost,
        profile,
        ?events,
        "wave9 detail:"
    );
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_cost() {
        assert_eq!(score(0, 0), 100_000);
        assert_eq!(score(u64::MAX, u64::MAX), 64_000_000);
        assert!(score(4, 400_000) > score(2, 300_000));
    }
    #[test]
    fn bounded_sample() {
        assert_eq!(smooth(0, u64::MAX), 2_000_000);
        assert_eq!(smooth(100, 200), 125);
    }
    #[test]
    fn small_batches() {
        assert!(batch(256, 2));
        assert!(!batch(257, 2));
        assert!(!batch(3, 1));
        assert!(!batch(0, 2));
    }
}
