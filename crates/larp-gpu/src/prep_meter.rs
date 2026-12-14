//! Optional interval totals for CPU work. Timings may overlap across threads.
use std::sync::OnceLock;
pub(crate) mod wave7;
pub(crate) mod wave8;
pub(crate) mod wave10;
pub(crate) mod wave11;
pub(crate) mod wave12;
pub(crate) mod wave9;
pub(crate) mod wave6;
pub(crate) mod wave5;
pub(crate) mod wave4;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

pub(crate) const WATCH: usize = 0;
pub(crate) const CARD: usize = 1;
pub(crate) const TOUCH: usize = 2;
pub(crate) const WEIGHT: usize = 3;
pub(crate) const THIN: usize = 4;
pub(crate) const PLAN: usize = 5;
static NS: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];
static CALLS: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];

// RC1 keeps scheduling and residency behavior independent of interval logging.
pub(crate) fn switch(key: &str, default: bool) -> bool {
    std::env::var(key).map_or(default, |s| s == "1")
}

pub(crate) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_PREP_METER").as_deref() == Ok("1"))
}

#[inline]
pub(crate) fn measure<T>(slot: usize, work: impl FnOnce() -> T) -> T {
    if !enabled() {
        return work();
    }
    let start = std::time::Instant::now();
    let result = work();
    NS[slot].fetch_add(start.elapsed().as_nanos() as u64, Relaxed);
    CALLS[slot].fetch_add(1, Relaxed);
    result
}

pub(crate) fn report(report_frames: u64) {
    if !enabled() { return; }
    wave7::report(report_frames);
    wave8::report(report_frames);
    wave10::report(report_frames);
    wave11::report(report_frames);
    wave12::report(report_frames);
    wave9::report(report_frames);
    wave6::report(report_frames);
    wave5::report(report_frames);
    wave4::report(report_frames);
    if enabled() {
        let us = NS.each_ref().map(|n| n.swap(0, Relaxed) / 1000);
        let calls = CALLS.each_ref().map(|n| n.swap(0, Relaxed));
        tracing::info!(report_frames, ?us, ?calls, "prep interval totals in us: watch, card_before, touch, weight, thin_finish, list_plan");
        let stage_us = FINISH_NS.each_ref().map(|n| n.swap(0, Relaxed) / 1000);
        let events = EVENTS.each_ref().map(|n| n.swap(0, Relaxed));
        tracing::info!(report_frames, ?stage_us, ?events,
            "wave2 completion: ready_lock, pending, search, promote, translate_here, inner_lock, wait, collect, kick");
        let mut worker = [0u64; 9];
        for lane in &WORKERS {
            let values = lane.0.each_ref().map(|v| v.swap(0, Relaxed));
            for (i, v) in values.into_iter().enumerate() {
                if i < 5 || i == 8 { worker[i] += v; } else { worker[i] = worker[i].max(v); }
            }
        }
        let submit = SUBMIT.each_ref().map(|v| v.swap(0, Relaxed));
        let completion_only = completion_only();
        tracing::info!(report_frames, completion_only, ?worker, ?submit,
            "wave3 timing: chunks, queue_ns, translate_ns, idle_ns, depth_sum, peak_depth, max_queue_ns, max_translate_ns, dispatches; resumes, resume_ns, early, timeout_ns, max_batch_ns, max_resume_ns, blocked_batches, batch_tail_ns");
    }
}

pub(crate) fn completion_only() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| switch("LARP_WAVE3_COMPLETION", true))
}

pub(crate) fn stamp() -> Option<std::time::Instant> {
    enabled().then(std::time::Instant::now)
}

// Keep the eight active translators off each other's cache lines.
#[repr(align(128))]
struct Lane([AtomicU64; 9]);
static WORKERS: [Lane; 32] = [const { Lane([const { AtomicU64::new(0) }; 9]) }; 32];
static SUBMIT: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];

#[cfg(test)]
#[test]
fn timeouts_and_early_wakes_do_not_inflate_resume_time() {
    let mut c = Completion::default();
    c.wake(true, 1300, Some(10));
    c.wake(false, 600, None);
    c.wake(false, 800, Some(300));
    c.wake(false, 400, Some(50));
    c.tail(5000);
    assert_eq!(c.detail, [2, 350, 1, 1300, 5000, 300, 1, 5000]);
}

pub(crate) fn chunk(lane: usize, queue: u64, translation: u64) {
    let a = &WORKERS[lane].0;
    a[0].fetch_add(1, Relaxed);
    a[1].fetch_add(queue, Relaxed);
    a[2].fetch_add(translation, Relaxed);
    a[6].fetch_max(queue, Relaxed);
    a[7].fetch_max(translation, Relaxed);
}

pub(crate) fn dispatch(lane: usize, idle: u64, depth: usize) {
    let a = &WORKERS[lane].0;
    a[8].fetch_add(1, Relaxed); a[3].fetch_add(idle, Relaxed);
    a[4].fetch_add(depth as u64, Relaxed);
    a[5].fetch_max(depth as u64, Relaxed);
}

pub(crate) const READY_LOCK: usize = 0;
pub(crate) const PENDING: usize = 1;
pub(crate) const SEARCH: usize = 2;
pub(crate) const PROMOTE: usize = 3;
pub(crate) const TRANSLATE_HERE: usize = 4;
pub(crate) const INNER_LOCK: usize = 5;
pub(crate) const WAIT: usize = 6;
pub(crate) const COLLECT: usize = 7;
pub(crate) const KICK: usize = 8;
pub(crate) const BATCHES: usize = 0;
pub(crate) const SLOTS: usize = 1;
pub(crate) const INCOMPLETE: usize = 2;
pub(crate) const FAST: usize = 3;
pub(crate) const LOCKS: usize = 4;
pub(crate) const SEARCHES: usize = 5;
pub(crate) const MOVES: usize = 6;
pub(crate) const CLAIMS: usize = 7;
pub(crate) const WAITS: usize = 8;
pub(crate) const TIMEOUTS: usize = 9;
static FINISH_NS: [AtomicU64; 9] = [const { AtomicU64::new(0) }; 9];
static EVENTS: [AtomicU64; 10] = [const { AtomicU64::new(0) }; 10];

// Batch-local measurements. Only publish after releasing the queue and recording locks.
#[derive(Default)]
pub(crate) struct Completion {
    ns: [u64; 9],
    pub(crate) events: [u64; 10],
    detail: [u64; 8],
}

impl Completion {
    pub(crate) fn wake(&mut self, timeout: bool, elapsed: u64, resume: Option<u64>) {
        if timeout {
            self.detail[3] += elapsed;
        } else if let Some(ns) = resume {
            self.detail[0] += 1;
            self.detail[1] += ns;
            self.detail[5] = self.detail[5].max(ns);
        } else {
            self.detail[2] += 1;
        }
    }

    pub(crate) fn tail(&mut self, ns: u64) {
        self.detail[4] = ns;
        self.detail[6] = 1;
        self.detail[7] = ns;
    }

    #[inline]
    pub(crate) fn timed<T>(&mut self, stage: usize, f: impl FnOnce() -> T) -> T {
        if !enabled() {
            return f();
        }
        let start = std::time::Instant::now();
        let result = f();
        self.ns[stage] += start.elapsed().as_nanos() as u64;
        result
    }

    pub(crate) fn publish(self) {
        if enabled() {
            for (i, v) in self.detail.into_iter().enumerate() {
                if v == 0 { continue; }
                if i == 4 || i == 5 { SUBMIT[i].fetch_max(v, Relaxed); }
                else { SUBMIT[i].fetch_add(v, Relaxed); }
            }
            for (to, n) in FINISH_NS.iter().zip(self.ns).chain(EVENTS.iter().zip(self.events)) {
                if n != 0 {
                    to.fetch_add(n, Relaxed);
                }
            }
        }
    }
}
