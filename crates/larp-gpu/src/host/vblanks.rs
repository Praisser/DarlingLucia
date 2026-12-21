//! Adapted from larp-more-better v0.8.0 (b72e757d06, GPL-3.0-or-later) & VODKA v0.9.0-rc.3.
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::time::Duration;

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Dxgi::{
    DXGI_FRAME_STATISTICS, DXGI_PRESENT, IDXGIOutput, IDXGISwapChain3,
};

use crate::outputrate::Refresh;

const NS_PER_S: u128 = 1_000_000_000;
const MOST_VBLANKS: u128 = 4;
const TOLERANCE_ONE_IN: u128 = 200;
const HOLD_LEAD_PER_MILLE: u128 = 1;
const MOST_AHEAD: u32 = 1;
const MOST_QUEUED: u32 = 16;

const ASKED_BY_DEFAULT: u32 = 3;

pub(super) fn parse_swapchain_buffers(raw: Option<&str>) -> u32 {
    raw.and_then(|v| v.trim().parse::<u32>().ok())
        .map_or(ASKED_BY_DEFAULT, |n| n.clamp(2, 4))
}

pub(super) fn native_swapchain_buffers() -> u32 {
    static NATIVE: OnceLock<u32> = OnceLock::new();
    *NATIVE.get_or_init(|| {
        parse_swapchain_buffers(std::env::var("LARP_SWAPCHAIN_BUFFERS").ok().as_deref())
    })
}

pub(super) fn vsync_requested() -> bool {
    static VSYNC: OnceLock<bool> = OnceLock::new();
    *VSYNC.get_or_init(|| {
        std::env::var("LARP_VSYNC")
            .ok()
            .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true"))
    })
}

pub(super) fn present_params(present_flags: DXGI_PRESENT) -> (u32, DXGI_PRESENT) {
    if vsync_requested() {
        (1, DXGI_PRESENT(0))
    } else {
        (0, present_flags)
    }
}

static LAST_PRESENT_ACCEPTED: AtomicBool = AtomicBool::new(true);

pub(super) fn set_last_present_accepted(accepted: bool) {
    LAST_PRESENT_ACCEPTED.store(accepted, Relaxed);
}

#[allow(dead_code)]
pub(crate) fn last_present_accepted() -> bool {
    LAST_PRESENT_ACCEPTED.load(Relaxed)
}

fn parse_present_max_inflight(value: &str) -> usize {
    match value.trim().parse::<usize>() {
        Ok(limit @ 0..=8) => limit,
        _ => {
            tracing::warn!(
                value,
                "LARP_PRESENT_MAX_INFLIGHT expects 0 (disabled) or 1 through 8, disabling the limit"
            );
            0
        }
    }
}

pub(super) fn paced_in_flight(
    explicit: Option<usize>,
    streamline: bool,
    fg_off: bool,
    reflex_frame: u64,
    asked: u32,
) -> usize {
    explicit.unwrap_or_else(|| {
        if !streamline && fg_off && reflex_frame == 0 {
            asked.saturating_sub(2) as usize
        } else {
            0
        }
    })
}

pub(super) fn present_max_inflight(
    streamline: bool,
    fg_off: bool,
    reflex_frame: u64,
    asked: u32,
) -> usize {
    static LIMIT: OnceLock<Option<usize>> = OnceLock::new();
    let explicit = *LIMIT.get_or_init(|| {
        std::env::var_os("LARP_PRESENT_MAX_INFLIGHT")
            .map(|value| parse_present_max_inflight(&value.to_string_lossy()))
    });
    paced_in_flight(explicit, streamline, fg_off, reflex_frame, asked)
}

pub(super) fn oldest_excess_flight<T>(
    ahead: &[(T, u64)],
    finished: u64,
    limit: usize,
) -> Option<u64> {
    if limit == 0 {
        return None;
    }
    let mut active: Vec<u64> = ahead
        .iter()
        .map(|(_, flown)| *flown)
        .filter(|&flown| flown > finished)
        .collect();
    if active.len() < limit {
        return None;
    }
    active.sort_unstable();
    active.get(active.len() - limit).copied()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Presenting {
    pub vsync: bool,
    pub tearing: bool,
    pub generating: bool,
    pub warping: bool,
    pub cap_pacing: bool,
}

impl Presenting {
    fn engaged(self) -> bool {
        self.vsync && !self.tearing && !self.generating && !self.warping && self.cap_pacing
    }
}

fn per_frame(refresh: Refresh, interval: Duration) -> u32 {
    if refresh.den == 0 || refresh.num <= refresh.den {
        return 1;
    }
    let frame = u128::from(refresh.num) * interval.as_nanos();
    let vblank = u128::from(refresh.den) * NS_PER_S;
    let vblanks = (frame + vblank / 2) / vblank;
    if !(2..=MOST_VBLANKS).contains(&vblanks)
        || frame.abs_diff(vblanks * vblank) * TOLERANCE_ONE_IN > vblanks * vblank
    {
        return 1;
    }
    vblanks as u32
}

pub(super) fn hold_period(refresh: Refresh, vblanks: u32) -> Duration {
    let ns = u128::from(vblanks) * u128::from(refresh.den) * NS_PER_S * (1000 - HOLD_LEAD_PER_MILLE)
        / (u128::from(refresh.num.max(1)) * 1000);
    Duration::from_nanos(u64::try_from(ns).unwrap_or(u64::MAX))
}

pub(super) fn held(
    presenting: Presenting,
    refresh: impl FnOnce() -> Option<Refresh>,
    interval: impl FnOnce() -> Duration,
) -> Option<(u32, Refresh)> {
    if !presenting.engaged() {
        return None;
    }
    let refresh = refresh()?;
    let vblanks = per_frame(refresh, interval());
    (vblanks > 1).then_some((vblanks, refresh))
}

pub(super) fn effective_sync(base: u32, vblanks: u32) -> u32 {
    base.saturating_mul(vblanks).min(MOST_VBLANKS as u32)
}

pub(super) fn drain_flips_inner(
    vblanks: u32,
    mut queued: impl FnMut() -> Option<u32>,
    mut wait_vblank: impl FnMut() -> bool,
) -> u32 {
    let mut waited = 0;
    while vblanks > 1
        && waited < vblanks
        && queued().is_some_and(|flips| (MOST_AHEAD + 1..=MOST_QUEUED).contains(&flips))
        && wait_vblank()
    {
        waited += 1;
    }
    waited
}

pub(super) fn drain_flips(swap_chain: &IDXGISwapChain3, vblanks: u32) {
    let mut output = None;
    // SAFETY: the presenter owns the live swap chain throughout the bounded wait.
    unsafe {
        drain_flips_inner(
            vblanks,
            || {
                let presents = swap_chain.GetLastPresentCount().ok()?;
                let mut stats = DXGI_FRAME_STATISTICS::default();
                swap_chain.GetFrameStatistics(&mut stats).ok()?;
                Some(presents.wrapping_sub(stats.PresentCount))
            },
            || {
                output
                    .get_or_insert_with(|| swap_chain.GetContainingOutput().ok())
                    .as_ref()
                    .is_some_and(|output: &IDXGIOutput| output.WaitForVBlank().is_ok())
            },
        );
    }
}

pub(super) fn say(vblanks: u32, refresh: Option<Refresh>, interval: Duration) {
    static SAID: AtomicU32 = AtomicU32::new(1);
    if SAID.swap(vblanks, Relaxed) != vblanks {
        tracing::info!(
            sync_interval = vblanks,
            refresh_num = refresh.map_or(0, |r| r.num),
            refresh_den = refresh.map_or(0, |r| r.den),
            frame_interval_us = interval.as_micros() as u64,
            "presents: vsync holds each frame for {vblanks} refreshes"
        );
    }
}

pub(super) fn present_vblanks(hwnd: HWND, sync: u32, flags: DXGI_PRESENT, generating: bool) -> u32 {
    use windows::Win32::Graphics::Dxgi::DXGI_PRESENT_ALLOW_TEARING;
    let presenting = Presenting {
        vsync: sync == 1,
        tearing: flags.contains(DXGI_PRESENT_ALLOW_TEARING),
        generating,
        warping: crate::framewarp::active(),
        cap_pacing: !crate::frame::adaptive_holding(),
    };
    let interval = Duration::from_micros(u64::from(crate::frame::interval_us()));
    let held_res = held(
        presenting,
        || crate::outputrate::exact_refresh(hwnd.0 as usize),
        || interval,
    );
    crate::frame::hold_to_vblanks(held_res.map(|(k, refresh)| hold_period(refresh, k)));
    let k = held_res.map_or(1, |(k, _)| k);
    say(k, held_res.map(|(_, refresh)| refresh), interval);
    k
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn present_native_buffer_count_defaults_to_three_and_clamps() {
        assert_eq!(parse_swapchain_buffers(None), 3);
        assert_eq!(parse_swapchain_buffers(Some("invalid")), 3);
        assert_eq!(parse_swapchain_buffers(Some("1")), 2);
        assert_eq!(parse_swapchain_buffers(Some(" 3 ")), 3);
        assert_eq!(parse_swapchain_buffers(Some("8")), 4);
    }

    #[test]
    fn present_max_inflight_overrides_the_native_pacing_default() {
        for asked in 2..=4 {
            assert_eq!(paced_in_flight(None, false, true, 0, asked), asked as usize - 2);
            assert_eq!(paced_in_flight(Some(0), false, true, 0, asked), 0);
            assert_eq!(paced_in_flight(Some(2), false, true, 0, asked), 2);
        }
        assert_eq!(paced_in_flight(None, true, true, 0, 3), 0);
        assert_eq!(paced_in_flight(None, false, false, 0, 4), 0);
        assert_eq!(paced_in_flight(None, false, true, 7, 3), 0);
    }

    #[test]
    fn present_max_inflight_waits_for_oldest_unfinished_flight_in_reused_slots() {
        let ahead = [((), 14), ((), 0), ((), 9), ((), 12), ((), 7)];
        assert_eq!(oldest_excess_flight(&ahead, 0, 0), None);
        assert_eq!(oldest_excess_flight(&ahead, 7, 4), None);
        assert_eq!(oldest_excess_flight(&ahead, 7, 3), Some(9));
        assert_eq!(oldest_excess_flight(&ahead, 7, 2), Some(12));
        assert_eq!(oldest_excess_flight(&ahead, 7, 1), Some(14));
    }

    #[test]
    fn exact_divisor_holds_vblanks_and_drains_queued_flips() {
        let presenting = Presenting {
            vsync: true,
            tearing: false,
            generating: false,
            warping: false,
            cap_pacing: true,
        };
        assert_eq!(
            held(presenting, || Some(Refresh::hz(60)), || Duration::from_micros(33_333)),
            Some((2, Refresh::hz(60)))
        );
        assert_eq!(
            held(
                Presenting { cap_pacing: false, ..presenting },
                || Some(Refresh::hz(60)),
                || Duration::from_micros(33_333)
            ),
            None
        );
        let queued = std::cell::Cell::new(3u32);
        assert_eq!(
            drain_flips_inner(2, || Some(queued.get()), || { queued.set(queued.get() - 1); true }),
            2
        );
    }
}
