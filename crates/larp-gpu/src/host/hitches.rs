//! Attribute long gaps to disjoint wall-clock phases. Pipeline timings are
//! concurrent observations and must never be added to those phases.
use super::*;
use std::sync::atomic::AtomicU64;
use std::time::Instant;

pub(crate) fn threshold_us() -> u64 {
    static LIMIT: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *LIMIT.get_or_init(|| {
        std::env::var("LARP_LOG_STALL_MS").ok().and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(100).saturating_mul(1000)
    })
}

#[derive(Default)]
struct PipelineTimes {
    local: AtomicU64,
    remote: AtomicU64,
    total: AtomicU64,
}

impl PipelineTimes {
    fn record(&self, local: bool, us: u64) {
        let peak = if local { &self.local } else { &self.remote };
        peak.fetch_max(us, Ordering::Relaxed);
        self.total.fetch_add(us, Ordering::Relaxed);
    }

    // Approximate boundary for workers completing concurrently with a present.
    fn take(&self) -> [u64; 3] {
        [&self.local, &self.remote, &self.total].map(|v| v.swap(0, Ordering::Relaxed))
    }
}

static PIPELINES: PipelineTimes = PipelineTimes {
    local: AtomicU64::new(0),
    remote: AtomicU64::new(0),
    total: AtomicU64::new(0),
};

pub(crate) fn pipeline_completed(
    frame: u64,
    us: u64,
    key: &str,
    kind: &'static str,
    warmed: bool,
    creation: Option<crate::pipeline::blobs::CreationTiming>,
) {
    let local = creation.is_some();
    let limit = threshold_us();
    if limit == 0 { return; }
    PIPELINES.record(local, us);
    if us > limit {
        let timing = creation.filter(|t| t.from_blob.is_some());
        tracing::info!(frame, local, us, key, kind, warmed,
            from_blob = timing.and_then(|t| t.from_blob),
            blob_lookup_us = timing.map(|t| t.lookup.as_micros() as u64),
            driver_us = timing.map(|t| t.driver.as_micros() as u64),
            "larp_pipeline_wait_v1");
    }
}

pub(super) enum Timing {
    // The generator can perform multiple presents inside this call.
    Generated(Instant),
    Swap { pacing: Instant, start: Instant, end: Instant },
}

impl Timing {
    fn phases(self, previous: Instant, now: Instant) -> [u64; 5] {
        let at = |instant: Instant| instant.duration_since(previous).as_micros() as u64;
        match self {
            Self::Generated(start) => [at(start), 0, 0, 0, at(now) - at(start)],
            Self::Swap { pacing, start, end } => [
                at(pacing), at(start) - at(pacing), at(end) - at(start), at(now) - at(end), 0,
            ],
        }
    }
}

fn host_ram_snapshot_mb() -> (u64, u64) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        // SAFETY: zero-initialized Win32 struct with `dwLength` set to its exact byte size.
        let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
        status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        if unsafe { GlobalMemoryStatusEx(&mut status) } != 0 {
            return (status.ullAvailPhys >> 20, status.ullAvailPageFile >> 20);
        }
    }
    (0, 0)
}

pub(super) fn report(frame: u64, previous: Option<Instant>, timing: Timing, now: Instant) {
    let limit = threshold_us();
    if limit == 0 { return; }
    let [make_peak_us, wait_peak_us, pipeline_thread_us] = PIPELINES.take();
    let Some(previous) = previous else { return };
    let gap_us = now.duration_since(previous).as_micros() as u64;
    if gap_us <= limit { return; }
    let [before_us, pacing_setup_us, present_us, after_us, generated_us] = timing.phases(previous, now);
    let state = presenter::current();
    let (free_ram_mb, avail_commit_mb) = host_ram_snapshot_mb();
    tracing::info!(
        frame, gap_us, before_us, pacing_setup_us, present_us, after_us, generated_us,
        make_peak_us, wait_peak_us, pipeline_thread_us, free_ram_mb, avail_commit_mb,
        presenter = ?state.owner, accepted_fg = state.accepted + 1, observed_fg = state.observed + 1,
        "larp_stall_v1"
    );
}

impl Presenter {
    pub(super) fn swap_and_time(
        &mut self, owner: presenter::Owner, size: [u32; 2], flown: u64, air: u64,
    ) -> Timing {
        let _zone = larp_tracy::zone!("swap chain Present");
        crate::cardawake::frame_from_total(crate::draw::drawn());
        crate::antilag::update(crate::frame::cap_fps().map_or(0, |f| f.round() as u32));
        let streamline = owner == presenter::Owner::Streamline;
        let xefg = owner == presenter::Owner::XeSs;
        if streamline {
            crate::slfg::before_present(crate::reflex::presenting(), size);
        } else if xefg {
            crate::xefg::before_present();
        }
        let active = presenter::current().proxy_pacing();
        crate::frame::note_work(self.meter.presented);
        let pacing = Instant::now();
        crate::frame::pace_present(active || crate::framewarp::active());
        let called = Instant::now();
        let (base, flags) = vblanks::present_params(present_flags());
        let held = vblanks::present_vblanks(self.hwnd, base, flags, active);
        let sync_interval = vblanks::effective_sync(base, held);
        let start = Instant::now();
        // SAFETY: the presenter owns the live swap chain for the duration of the call.
        let hr = unsafe { self.swap_chain.Present(sync_interval, flags) };
        let end = Instant::now();
        presented(hr);
        if held > 1 && hr.0 == 0 && !crate::frame::adaptive_holding() {
            vblanks::drain_flips(&self.swap_chain, held);
        }
        if streamline {
            crate::slfg::after_present();
        } else if xefg {
            crate::xefg::after_present();
        }
        if flown != 0 {
            present_ahead(flown, air, called.elapsed());
            if present_wait() == PresentWait::AtPresent && FINISHED.load(Ordering::Acquire) < flown {
                let _phase = crate::vmcalls::enter(crate::vmcalls::Phase::RelayWait);
                relay_wait(WHY_SYNC, |_| FINISHED.load(Ordering::Acquire) >= flown);
            }
        }
        Timing::Swap { pacing, start, end }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn swap_and_generated_paths_account_for_the_exact_gap() {
        let prev = Instant::now();
        let at = |us| prev + Duration::from_micros(us);
        let timing = Timing::Swap { pacing: at(120_000), start: at(121_000), end: at(171_000) };
        assert_eq!(timing.phases(prev, at(171_200)), [120_000, 1000, 50_000, 200, 0]);
        assert_eq!(Timing::Generated(at(500)).phases(prev, at(171_200)), [500, 0, 0, 0, 170_700]);
    }

    #[test]
    fn pipeline_peaks_reset_and_thread_time_can_overlap() {
        let times = PipelineTimes::default();
        times.record(true, 20);
        times.record(false, 30);
        times.record(true, 10);
        assert_eq!(times.take(), [20, 30, 60]);
        assert_eq!(times.take(), [0; 3]);
    }
}
