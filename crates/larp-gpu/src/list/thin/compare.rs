//! `LARP_THIN_COMPARE=4,6`: two numbers of translating threads tried in turn
//! while the title runs, to tell which is faster on one machine.
//!
//! Why: two play sessions never take the same route, and frame times follow
//! the scene's load closely enough to hide what a thread more or less does.
//! Neighbouring turns of one session see nearly the same scenes.
//!
//! How: as many threads as the larger number are started, and those past the
//! number whose turn it is park ([`parked`]). A thread parks only between two
//! recordings, so nothing about a list or the order of its chunks changes.
//! The turns go A B B A, so a load that rises or falls steadily weighs on
//! both alike. Each turn's frames are logged when it ends (`larp_thin_turn_v1`),
//! without its first [`SETTLE`]: lists handed over before the change are
//! still being translated then.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

/// How long each number is tried at a time.
const TURN: Duration = Duration::from_secs(10);
/// What of a turn is not counted.
const SETTLE: Duration = Duration::from_millis(500);

/// The threads whose turn it is (all without a comparison).
static ACTIVE: AtomicUsize = AtomicUsize::new(usize::MAX);

/// Two different numbers of threads, each from 1 to `most`.
fn parse(asked: &str, most: usize) -> Option<[usize; 2]> {
    let (a, b) = asked.split_once(',')?;
    let [a, b] = [a, b].map(|s| s.trim().parse::<usize>().ok().filter(|n| (1..=most).contains(n)));
    let (a, b) = (a?, b?);
    (a != b).then_some([a, b])
}

/// The numbers compared, if `LARP_THIN_COMPARE` names two.
pub(super) fn counts() -> Option<[usize; 2]> {
    static COUNTS: OnceLock<Option<[usize; 2]>> = OnceLock::new();
    *COUNTS.get_or_init(|| {
        let asked = std::env::var("LARP_THIN_COMPARE").ok()?;
        let counts = parse(&asked, super::MOST_THREADS);
        if counts.is_none() && !asked.trim().is_empty() {
            tracing::warn!(asked, "LARP_THIN_COMPARE wants two different numbers of threads, as in 4,6: nothing is compared");
        }
        counts
    })
}

/// Whether thread `i` stands aside now.
pub(super) fn parked(i: usize) -> bool {
    i >= ACTIVE.load(Relaxed)
}

/// Changed only under the lock the threads look at [`parked`] with.
pub(super) fn set_active(n: usize) {
    ACTIVE.store(n, Relaxed);
}

/// What a turn's frames came to.
#[derive(Debug, PartialEq)]
pub(super) struct Turn {
    pub(super) threads: usize,
    pub(super) frames: usize,
    pub(super) draws_per_frame: u64,
    pub(super) mean_us: u64,
    pub(super) median_us: u64,
    pub(super) p95_us: u64,
    pub(super) over_60ms: usize,
}

/// The turns: told of each presented frame.
#[derive(Debug)]
pub(super) struct Turns {
    counts: [usize; 2],
    turn: usize,
    since: Instant,
    /// The frame before, once the turn's first [`SETTLE`] is over: when, and
    /// the draws until then.
    before: Option<(Instant, u64)>,
    draws: u64,
    us: Vec<u64>,
}

impl Turns {
    pub(super) fn new(counts: [usize; 2], now: Instant) -> Self {
        Self { counts, turn: 0, since: now, before: None, draws: 0, us: Vec::new() }
    }

    /// The number whose turn it is: A B B A, A B B A.
    pub(super) fn threads(&self) -> usize {
        self.counts[usize::from(matches!(self.turn % 4, 1 | 2))]
    }

    /// A frame presented at `now`, with `drawn` draws made so far: the turn
    /// that ended with it, if one did.
    pub(super) fn frame(&mut self, now: Instant, drawn: u64) -> Option<Turn> {
        if let Some((at, had)) = self.before {
            self.us.push((now - at).as_micros() as u64);
            self.draws += drawn.saturating_sub(had);
        }
        let into = now - self.since;
        if into >= SETTLE {
            self.before = Some((now, drawn));
        }
        if into < TURN {
            return None;
        }
        let done = self.take();
        self.turn += 1;
        self.since = now;
        self.before = None;
        done
    }

    fn take(&mut self) -> Option<Turn> {
        let mut us = std::mem::take(&mut self.us);
        let draws = std::mem::take(&mut self.draws);
        us.sort_unstable();
        let n = us.len();
        let last = n.checked_sub(1)?;
        Some(Turn {
            threads: self.threads(),
            frames: n,
            draws_per_frame: draws / n as u64,
            mean_us: us.iter().sum::<u64>() / n as u64,
            median_us: us[last / 2],
            p95_us: us[last * 95 / 100],
            over_60ms: us.iter().filter(|&&t| t > 60_000).count(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_different_numbers_in_range_are_compared() {
        assert_eq!(parse("4,6", 32), Some([4, 6]));
        assert_eq!(parse(" 6 , 4 ", 32), Some([6, 4]));
        for wrong in ["", "4", "4,4", "0,6", "4,33", "4,x", "4,6,8"] {
            assert_eq!(parse(wrong, 32), None, "{wrong}");
        }
    }

    #[test]
    fn turns_go_a_b_b_a_and_leave_out_their_first_frames() {
        let start = Instant::now();
        let mut turns = Turns::new([4, 6], start);
        let mut done = Vec::new();
        // 40 ms and 100 draws a frame, but 200 ms for each turn's first two.
        let (mut at, mut drawn, mut into) = (start, 0, 0);
        while done.len() < 8 {
            at += Duration::from_millis(if into < 2 { 200 } else { 40 });
            drawn += 100;
            into += 1;
            if let Some(turn) = turns.frame(at, drawn) {
                done.push(turn);
                into = 0;
            }
        }
        assert_eq!(done.iter().map(|t| t.threads).collect::<Vec<_>>(), [4, 6, 6, 4, 4, 6, 6, 4]);
        for turn in &done {
            assert_eq!((turn.mean_us, turn.median_us, turn.p95_us), (40_000, 40_000, 40_000));
            assert_eq!((turn.draws_per_frame, turn.over_60ms), (100, 0));
            assert!(turn.frames > 200);
        }
    }

    #[test]
    fn a_turn_of_one_long_frame_says_nothing() {
        let start = Instant::now();
        let mut turns = Turns::new([4, 6], start);
        assert_eq!(turns.frame(start + TURN * 2, 5), None);
        assert_eq!(turns.threads(), 6);
    }
}
