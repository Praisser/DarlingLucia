//! CPU scheduling experiments. No changes to submission order or GPU fences.
use std::sync::{OnceLock, atomic::{AtomicU64, Ordering::Relaxed}};
use std::time::Instant;

#[derive(Clone, Copy)]
pub(crate) struct Options {
    pub urgent: bool,
    pub redirect: bool,
    pub oldest: bool,
    pub retry: bool,
    pub adaptive: bool,
    pub profile: bool,
}

pub(crate) fn options() -> Options {
    static CFG: OnceLock<Options> = OnceLock::new();
    *CFG.get_or_init(|| {
        Options {
            urgent: super::switch("LARP_WAVE12_URGENT", true),
            redirect: super::switch("LARP_WAVE12_REDIRECT", true),
            oldest: super::switch("LARP_WAVE12_OLDEST", false),
            retry: super::switch("LARP_WAVE12_RETRY", false),
            adaptive: super::switch("LARP_WAVE12_ADAPTIVE", true),
            profile: super::enabled() && super::switch("LARP_WAVE12_PROFILE", true),
        }
    })
}

static ACTIVE: AtomicU64 = AtomicU64::new(0);
static COUNTS: [AtomicU64; 12] = [const { AtomicU64::new(0) }; 12];
pub(crate) fn add(i: usize, n: u64) {
    if options().profile { COUNTS[i].fetch_add(n, Relaxed); }
}
pub(crate) struct Blocking(Option<Instant>);
pub(crate) fn blocking() -> Option<Blocking> {
    let cfg = options();
    if !(cfg.redirect || cfg.profile) { return None; }
    ACTIVE.fetch_add(1, Relaxed);
    Some(Blocking(cfg.profile.then(Instant::now)))
}
impl Drop for Blocking {
    fn drop(&mut self) {
        ACTIVE.fetch_sub(1, Relaxed);
        if let Some(start) = self.0 {
            add(1, 1);
            add(2, start.elapsed().as_nanos() as u64);
        }
    }
}
pub(crate) fn blocked() -> bool { ACTIVE.load(Relaxed) != 0 }
pub(crate) fn batch_size(ram: Option<u64>, commit: Option<u64>) -> usize {
    if ram.is_some_and(|x| x < 3072 << 20) || commit.is_some_and(|x| x < 4096 << 20) { 256 } else { 1024 }
}
pub(crate) fn report(report_frames: u64) {
    let Options { urgent, redirect, oldest, retry, adaptive, profile } = options();
    if !profile { return; }
    let events = COUNTS.each_ref().map(|v| v.swap(0, Relaxed));
    tracing::info!(report_frames, urgent, redirect, oldest, retry, adaptive, profile, ?events, "wave12 detail:");
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn adaptive_thresholds() {
        assert_eq!(batch_size(None, None), 1024);
        assert_eq!(batch_size(Some(3072 << 20), Some(4096 << 20)), 1024);
        assert_eq!(batch_size(Some(2048 << 20), None), 256);
        assert_eq!(batch_size(None, Some(3000 << 20)), 256);
    }
}
