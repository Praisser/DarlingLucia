//! The HUD still updates each second. Fold its raw counter deltas into the
//! same reporting window as present intervals and submission statistics.
use super::{COPY_BACK, PREPARING, SUBMISSION_US, format_ram_commit, private_bytes, private_resident};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

#[derive(Default)]
pub(super) struct Window {
    pub(super) frames: u64,
    draws: u64,
    submission: [u64; 2],
    copy: [u64; 2],
    back: [u64; 2],
    dropped: u64,
    indirect: u64,
    refused: Option<u64>,
    bands: [u64; 4],
}

fn refusals() -> Option<u64> {
    crate::pager::pressure_sample().map(|s| s.0)
}

impl Window {
    pub(super) fn new() -> Self {
        Self { refused: refusals(), bands: crate::cardmem::band_counts(), ..Self::default() }
    }

    fn add(&mut self, frames: u32, draws: u64, times: [u64; 2]) {
        self.frames += u64::from(frames);
        self.draws += draws;
        for (total, us) in self.submission.iter_mut().zip(times) {
            *total += us;
        }
    }

    pub(super) fn second(&mut self, frames: u32, draws: u64) -> (f64, f64) {
        let times = [0, 1].map(|i| SUBMISSION_US[i].swap(0, Relaxed));
        self.add(frames, draws, times);
        let copies = [0, 1].map(|i| PREPARING[i].swap(0, Relaxed));
        for (i, bytes_or_us) in copies.iter().enumerate() {
            self.copy[i] += bytes_or_us;
            self.back[i] += COPY_BACK[i].swap(0, Relaxed);
        }
        self.dropped += crate::draw::take_dropped();
        self.indirect += crate::list::take_indirect();
        (times[0] as f64 / 1e3 / f64::from(frames), copies[1] as f64 / 1e6 / f64::from(frames))
    }

    pub(super) fn emit(&mut self, interval: std::time::Duration, presents: &str, submission: &str) {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT.fetch_add(1, Relaxed);
        let old = std::mem::replace(self, Self::new());
        let n = old.frames as f64;
        let per = |v: u64| v as f64 / n;
        let [cpu, gpu] = old.submission.map(|us| per(us) / 1e3);
        let [copy_ms, copy_mb] = [per(old.copy[0]) / 1e3, per(old.copy[1]) / 1e6];
        let [back_ms, back_mb] = [per(old.back[0]) / 1e3, per(old.back[1]) / 1e6];
        let commit = private_bytes();
        let ram = format_ram_commit(private_resident(), commit);
        let optional = |v: Option<u64>| v.map_or_else(|| "-".to_owned(), |v| v.to_string());
        let vram = optional(crate::cardmem::figures().map(|f| f.used));
        let refused = optional(self.refused.zip(old.refused).and_then(|(end, start)| end.checked_sub(start)));
        let bands = [0, 1, 2, 3].map(|i| self.bands[i].saturating_sub(old.bands[i]));
        let presenter = super::presenter::current();
        let present_intervals = if presents == "-" { 0 } else { presents.split(',').count() };
        tracing::info!(
            target: "larp_gpu::host",
            "{:.1} fps, {:.1} ms/frame ({cpu:.1} ms preparing: copies {copy_ms:.1} ms {copy_mb:.1} MB; {gpu:.1} ms \
             on the GPU; {back_ms:.1} ms copying back {back_mb:.1} MB), {:.0} draws/frame; dropped per frame: \
             {:.0} without a host pipeline ({} being made), {:.0} indirect executions; {ram} | larp_interval_v1 \
             sample_id={id} elapsed_us={} base_frames={} draws={} preparation_us={} gpu_wait_us={} \
             private_commit_bytes={commit} local_vram_bytes={vram} stream_refusals={refused} bands={},{},{},{} \
             presenter={:?} accepted_fg_multiplier={} observed_fg_multiplier={} {submission} \
             present_intervals={present_intervals} present_us={presents}",
            n / interval.as_secs_f64(), interval.as_secs_f64() * 1000.0 / n, per(old.draws),
            per(old.dropped), crate::pipeline::making(), per(old.indirect), interval.as_micros(),
            old.frames, old.draws, old.submission[0], old.submission[1], bands[0], bands[1], bands[2], bands[3],
            presenter.owner, presenter.accepted + 1, presenter.observed.saturating_add(1),
        );
    }
}

#[test]
fn interval_weights_each_frame_instead_of_taking_the_last_second() {
    let mut w = Window::default();
    w.add(10, 30_000, [90_000, 1_000]);
    w.add(30, 150_000, [30_000, 7_000]);
    assert_eq!((w.frames, w.draws / w.frames), (40, 4_500));
    assert_eq!(w.submission.map(|us| us / w.frames), [3_000, 200]);
}
