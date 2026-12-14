//! Sampled CPU time in thin-list translation. Nested stages charge only their own time.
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
    pub vertex: bool,
    pub lookup: bool,
    pub binding: bool,
    pub tails: bool,
}
pub(crate) fn options() -> Options {
    static CFG: OnceLock<Options> = OnceLock::new();
    *CFG.get_or_init(|| {
        Options {
            profile: super::enabled() && super::switch("LARP_WAVE5_PROFILE", true),
            vertex: super::switch("LARP_WAVE5_VERTEX", true),
            lookup: super::switch("LARP_WAVE5_LOOKUP", true),
            binding: super::switch("LARP_WAVE5_BINDING", true),
            tails: super::enabled() && super::switch("LARP_WAVE5_TAILS", true),
        }
    })
}

pub(crate) const LOCK: usize = 1;
pub(crate) const PIPE: usize = 2;
pub(crate) const STATE: usize = 3;
pub(crate) const TABLE: usize = 4;
pub(crate) const MEMORY: usize = 5;
pub(crate) const ROOT: usize = 6;
pub(crate) const ADDRESS: usize = 7;
pub(crate) const INPUT: usize = 8;
pub(crate) const TARGET: usize = 9;
pub(crate) const RECORD: usize = 10;
const N: usize = 11;
#[derive(Clone, Copy)]
struct Clock {
    start: Instant,
    stage: usize,
}
thread_local! {
    static CURRENT:Cell<Option<Clock>>=const{Cell::new(None)};
    static SEQ:Cell<u32>=const{Cell::new(0)};
}
static NS: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
static CALLS: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
static COUNTS: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];
static PEAK: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];
static SLOW: [AtomicU64; 30] = [const { AtomicU64::new(0) }; 30];
static HITS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

pub(crate) fn hit(i: usize) {
    if CURRENT.get().is_some() {
        HITS[i].fetch_add(1, Relaxed);
    }
}
pub(crate) fn sample() -> bool {
    let cfg = options();
    (cfg.profile || cfg.tails) && SEQ.replace(SEQ.get().wrapping_add(1)) & 63 == 31
}
fn switch(next: Option<usize>, now: Instant) -> Option<usize> {
    let old = CURRENT.replace(next.map(|stage| Clock { start: now, stage }))?;
    NS[old.stage].fetch_add(now.duration_since(old.start).as_nanos() as u64, Relaxed);
    Some(old.stage)
}
pub(crate) struct Span(usize);
#[inline]
pub(crate) fn span(i: usize) -> Option<Span> {
    CURRENT.get()?;
    CALLS[i].fetch_add(1, Relaxed);
    switch(Some(i), Instant::now()).map(Span)
}
impl Drop for Span {
    fn drop(&mut self) {
        switch(Some(self.0), Instant::now());
    }
}
pub(crate) struct Command {
    cat: usize,
    start: Instant,
    previous: Option<usize>,
    profile: bool,
}
impl Command {
    pub(crate) fn new(cat: usize) -> Self {
        let profile = cat == 0 && options().profile;
        let start = Instant::now();
        let previous = switch(profile.then_some(0), start);
        Self {
            cat,
            start,
            previous,
            profile,
        }
    }
}
fn levels(ns: u64) -> usize {
    [1, 5, 10, 25, 50]
        .into_iter()
        .take_while(|ms| ns > ms * 1_000_000)
        .count()
}
impl Drop for Command {
    fn drop(&mut self) {
        let now = Instant::now();
        switch(self.previous, now);
        let ns = now.duration_since(self.start).as_nanos() as u64;
        if self.profile {
            CALLS[0].fetch_add(1, Relaxed);
        }
        if options().tails {
            COUNTS[self.cat].fetch_add(1, Relaxed);
            PEAK[self.cat].fetch_max(ns, Relaxed);
            for i in 0..levels(ns) {
                SLOW[self.cat * 5 + i].fetch_add(1, Relaxed);
            }
        }
    }
}
fn take<const M: usize>(a: &[AtomicU64; M]) -> [u64; M] {
    a.each_ref().map(|v| v.swap(0, Relaxed))
}
pub(crate) fn report(report_frames: u64) {
    let Options {
        profile,
        vertex,
        lookup,
        binding,
        tails,
    } = options();
    let ns = take(&NS);
    let calls = take(&CALLS);
    let hits = take(&HITS);
    let counts = take(&COUNTS);
    let peak = take(&PEAK);
    let slow = take(&SLOW);
    tracing::info!(
        report_frames,
        profile,
        vertex,
        lookup,
        binding,
        tails,
        ?ns,
        ?calls,
        ?hits,
        ?counts,
        ?peak,
        ?slow,
        "wave5 translation: sampled ns"
    );
}

pub(crate) fn vertex_limit(slots: u32, enabled: bool) -> usize {
    if enabled {
        32 - slots.leading_zeros() as usize
    } else {
        32
    }
}
pub(crate) fn table_offset(
    made: &[(u8, u32)],
    last: &mut Option<(u8, u32)>,
    slot: u8,
) -> Option<u32> {
    if let Some((s, value)) = *last
        && s == slot
    {
        hit(4);
        return Some(value);
    }
    *last = made.iter().find(|m| m.0 == slot).copied();
    last.map(|m| m.1)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wave5_limits() {
        for (i, ms) in [1u64, 5, 10, 25, 50].into_iter().enumerate() {
            assert_eq!(levels(ms * 1_000_000), i);
            assert_eq!(levels(ms * 1_000_000 + 1), i + 1);
        }
        for mask in [0, 1, 3, 9, 0x80000000, u32::MAX, 0xff00ff] {
            let active = |on| {
                (0..vertex_limit(mask, on))
                    .filter(|s| mask & (1 << s) != 0)
                    .collect::<Vec<_>>()
            };
            assert_eq!(active(true), active(false));
        }
    }
    #[test]
    fn wave5_binding() {
        for made in [&[(2, 3), (2, 4), (5, 8)][..], &[(2, 99)][..], &[]] {
            let mut last = None;
            for slot in [2, 2, 5, 0, 2, 255] {
                assert_eq!(
                    table_offset(made, &mut last, slot),
                    made.iter().find(|m| m.0 == slot).map(|m| m.1)
                );
            }
        }
    }
    #[test]
    fn wave5_nested() {
        let cmd = Command::new(0);
        {
            let _s = span(PIPE);
            {
                let _t = span(TABLE);
            }
            assert_eq!(
                CURRENT.get().map(|c| c.stage),
                options().profile.then_some(PIPE)
            );
        }
        drop(cmd);
        assert!(CURRENT.get().is_none());
    }
}
