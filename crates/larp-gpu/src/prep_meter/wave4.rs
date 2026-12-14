//! Scheduler measurements. Worker times overlap and are not frame times.
use std::sync::{OnceLock,atomic::{AtomicU64, Ordering::Relaxed}};
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Options {
    pub priority: bool,
    pub distribution: bool,
    pub wait: bool,
    pub profile: bool,
}

pub(crate) fn options() -> Options {
    static OPTIONS: OnceLock<Options> = OnceLock::new();
    *OPTIONS.get_or_init(|| {
        Options {
            priority: super::switch("LARP_WAVE4_PRIORITY", true),
            distribution: super::switch("LARP_WAVE4_DISTRIBUTION", true),
            wait: super::switch("LARP_WAVE4_WAIT", true),
            profile: super::enabled() && super::switch("LARP_WAVE4_PROFILE", true),
        }
    })
}

pub(crate) fn now() -> u64 {
    static BASE: OnceLock<Instant> = OnceLock::new();
    BASE.get_or_init(Instant::now).elapsed().as_nanos() as u64 + 1
}

#[repr(align(128))]
struct Lane([AtomicU64; 22]);
static LANES: [Lane; 33] = [const { Lane([const { AtomicU64::new(0) }; 22]) }; 33];
static COMMAND: [AtomicU64; 12] = [const { AtomicU64::new(0) }; 12];
pub(crate) const PRIORITIZED: usize = 0;
pub(crate) const FAIR: usize = 1;
pub(crate) const YIELDS: usize = 2;
pub(crate) const SAVED: usize = 3;
pub(crate) const PROGRESS: usize = 4;
pub(crate) const TABLE_NS: usize = 5;
pub(crate) const TABLE_COUNT: usize = 6;

pub(crate) fn add(lane: usize, field: usize, n: u64) {
    if options().profile { LANES[lane].0[field].fetch_add(n, Relaxed); }
}

pub(crate) fn dispatch(lane: usize, queued: u64, critical: u64, backlog: u64, idle: u64) {
    let a = &LANES[lane].0;
    let t = now();
    a[7].fetch_add(1, Relaxed);
    a[8].fetch_add(idle, Relaxed);
    if queued != 0 {
        let delay = t.saturating_sub(queued);
        a[9].fetch_add(delay, Relaxed);
        a[19].fetch_max(delay, Relaxed);
    }
    if critical != 0 {
        a[10].fetch_add(1, Relaxed);
        a[11].fetch_add(t.saturating_sub(critical), Relaxed);
    }
    a[20].fetch_max(backlog, Relaxed);
}

pub(crate) fn chunk(lane: usize, queued: Instant, start: Instant, previous: Option<Instant>, duration: u64, ordinal: u64) {
    let a = &LANES[lane].0;
    a[12].fetch_add(1, Relaxed);
    a[13].fetch_add(duration, Relaxed);
    if let Some(end) = previous {
        a[14].fetch_add(end.saturating_duration_since(queued).as_nanos() as u64, Relaxed);
    }
    for (i, ms) in [5,10,25,50].into_iter().enumerate() {
        if duration >= ms * 1_000_000 { a[15+i].fetch_add(1, Relaxed); }
    }
    a[21].fetch_max(ordinal, Relaxed);
    debug_assert!(start >= queued);
}

thread_local! {
    static CHUNKS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    static READS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}
pub(crate) fn sample_chunk() -> bool {
    options().profile && CHUNKS.replace(CHUNKS.get().wrapping_add(1)) & 63 == 0
}
pub(crate) fn sample_read() -> bool {
    options().profile && READS.replace(READS.get().wrapping_add(1)) & 127 == 0
}

pub(crate) struct Sample(usize, Instant);
impl Sample {
    pub(crate) fn new(category: usize) -> Self { Self(category, Instant::now()) }
}
impl Drop for Sample {
    fn drop(&mut self) {
        COMMAND[self.0*2].fetch_add(1, Relaxed);
        COMMAND[self.0*2+1].fetch_add(self.1.elapsed().as_nanos() as u64, Relaxed);
    }
}

pub(crate) fn report(report_frames: u64) {
    let Options {priority, distribution, wait, profile} = options();
    if !profile { return; }
    let mut totals = [0u64; 22];
    let mut busy = [0u64; 8];
    let mut idle = [0u64; 8];
    for (lane, data) in LANES.iter().enumerate() {
        for (i, cell) in data.0.iter().enumerate() {
            let v = cell.swap(0, Relaxed);
            if i >= 19 { totals[i] = totals[i].max(v); } else { totals[i] += v; }
            if lane < 8 {
                if i == 13 { busy[lane] = v; }
                if i == 8 { idle[lane] = v; }
            }
        }
    }
    let commands = COMMAND.each_ref().map(|v| v.swap(0, Relaxed));
    tracing::info!(report_frames, priority, distribution, wait, profile, ?totals, ?commands, ?busy, ?idle,
        "wave4 scheduler: timings in ns");
}
