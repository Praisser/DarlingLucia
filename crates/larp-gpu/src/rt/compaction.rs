#![allow(dead_code)]

//! Async prebuilt BLAS compaction scheduler (`LARP_RT_COMPACTION`, default ON).
//!
//! Forces `ALLOW_COMPACTION` on rehydrated static BLASes (`!top && flags & ALLOW_UPDATE == 0`),
//! waits 8 frames for young title builds, skips <10% savings, prioritizes largest savings first,
//! and enforces a 64 MiB/frame (128 MiB under pressure) and 64 copies/frame (256 under pressure)
//! budget.

use std::ffi::OsStr;
use std::sync::OnceLock;

use super::ALLOW_COMPACTION;
use super::ALLOW_UPDATE;
use super::PERFORM_UPDATE;

pub(super) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::perf_flags::parse_default_on_flag(
            std::env::var_os("LARP_RT_COMPACTION").as_deref().map(OsStr::new),
        );
        tracing::info!(
            on,
            frame_mb = FRAME_BYTES >> 20,
            frame_pressed_mb = FRAME_BYTES_PRESSED >> 20,
            "host ray tracing: async static BLAS compaction (LARP_RT_COMPACTION)"
        );
        on
    })
}

pub(super) fn rehydrate_flags(flags: u32, top: bool, enabled: bool) -> u32 {
    let flags = flags & !PERFORM_UPDATE;
    if enabled && !top && (flags & ALLOW_UPDATE) == 0 {
        flags | ALLOW_COMPACTION
    } else {
        flags
    }
}

fn least_saving(len: u64) -> u64 {
    len.div_ceil(10)
}

pub(super) fn worthwhile(size: u64, len: u64) -> bool {
    size != 0 && size.checked_next_multiple_of(256).is_some_and(|n| n <= len.saturating_sub(least_saving(len)))
}

pub(super) fn compact_most(pressure: bool) -> usize {
    static ASKED: OnceLock<Option<usize>> = OnceLock::new();
    ASKED
        .get_or_init(|| std::env::var("LARP_RT_COMPACT_MOST").ok()?.trim().parse().ok())
        .unwrap_or(if pressure { 256 } else { 64 })
}

pub(super) fn pressure(figures: Option<crate::cardmem::Figures>) -> bool {
    figures.is_some_and(|f| f.budget != 0 && f.used > f.target())
}

const YOUNG_FRAMES: u64 = 8;

pub(super) fn young(built: Option<u64>, frame: u64) -> bool {
    built.is_some_and(|b| frame.saturating_sub(b) < YOUNG_FRAMES)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Candidate {
    pub(super) name: u64,
    pub(super) build: u64,
    pub(super) old_len: u64,
    pub(super) size: u64,
}

impl Candidate {
    fn priority(&self) -> std::cmp::Reverse<(u64, u64)> {
        let saved = self.old_len.saturating_sub(self.size.next_multiple_of(256));
        std::cmp::Reverse((saved, self.name))
    }
}

pub(super) fn prioritize(found: &mut Vec<Candidate>, most: usize) {
    let priority = |c: &Candidate| c.priority();
    if found.len() > most {
        found.select_nth_unstable_by_key(most, priority);
        found.truncate(most);
    }
    found.sort_unstable_by_key(priority);
}

const FRAME_BYTES: u64 = 64 << 20;
const FRAME_BYTES_PRESSED: u64 = 128 << 20;

pub(super) struct Budget {
    frame: u64,
    bytes: u64,
    copies: usize,
}

impl Budget {
    pub(super) const fn new() -> Budget {
        Budget { frame: 0, bytes: 0, copies: 0 }
    }

    fn turn(&mut self, frame: u64) {
        if self.frame < frame {
            self.frame = frame;
            self.bytes = 0;
            self.copies = 0;
        }
    }

    pub(super) fn copies_left(&mut self, frame: u64, pressed: bool, most: usize) -> usize {
        self.turn(frame);
        let limit = if pressed { FRAME_BYTES_PRESSED } else { FRAME_BYTES };
        if self.bytes >= limit { 0 } else { most.saturating_sub(self.copies) }
    }

    pub(super) fn reserve(&mut self, frame: u64, pressed: bool, found: &mut Vec<Candidate>) -> Option<u64> {
        self.turn(frame);
        let limit = if pressed { FRAME_BYTES_PRESSED } else { FRAME_BYTES };
        let mut cut = None;
        for (i, c) in found.iter().enumerate() {
            if self.bytes != 0 && self.bytes.saturating_add(c.old_len) > limit {
                cut = Some(c.name);
                found.truncate(i);
                break;
            }
            self.bytes += c.old_len;
        }
        self.copies += found.len();
        cut
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rehydrate_flags_adds_allow_compaction_only_for_static_blas() {
        assert_eq!(rehydrate_flags(0, false, true), ALLOW_COMPACTION);
        assert_eq!(rehydrate_flags(PERFORM_UPDATE, false, true), ALLOW_COMPACTION);
        assert_eq!(rehydrate_flags(ALLOW_UPDATE, false, true), ALLOW_UPDATE);
        assert_eq!(rehydrate_flags(0, true, true), 0);
        assert_eq!(rehydrate_flags(0, false, false), 0);
    }

    #[test]
    fn worthwhile_enforces_ten_percent_threshold() {
        assert!(!worthwhile(0, 1024));
        assert!(!worthwhile(950, 1024));
        assert!(worthwhile(768, 1024));
        assert!(!worthwhile(922, 1024)); // 922 rounds to 1024
    }

    #[test]
    fn young_waits_eight_frames_and_prioritize_picks_largest_savings() {
        assert!(young(Some(10), 17));
        assert!(!young(Some(10), 18));
        assert!(!young(None, 18));

        let mut c = vec![
            Candidate { name: 1, build: 1, old_len: 1000, size: 800 },
            Candidate { name: 2, build: 1, old_len: 5000, size: 1000 },
            Candidate { name: 3, build: 1, old_len: 3000, size: 1000 },
        ];
        prioritize(&mut c, 2);
        assert_eq!(c.iter().map(|x| x.name).collect::<Vec<_>>(), vec![2, 3]);
    }

    #[test]
    fn budget_caps_bytes_per_frame_and_resets_next_frame() {
        let mut b = Budget::new();
        let mut c = vec![
            Candidate { name: 1, build: 1, old_len: 40 << 20, size: 10 << 20 },
            Candidate { name: 2, build: 1, old_len: 30 << 20, size: 10 << 20 },
        ];
        assert_eq!(b.reserve(1, false, &mut c), Some(2));
        assert_eq!(c.len(), 1);
        assert_eq!(b.copies_left(2, false, 64), 64);
    }
}
