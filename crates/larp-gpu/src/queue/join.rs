//! Parts a queue may run right behind one another go to the host as one
//! submission (`LARP_JOIN_PARTS=1`, off by default).
//!
//! The title's lists are cut at their waits for memory values, and every
//! part is a host submission of its own: a sweep, a write-watch asking and a
//! signal each. Where the waits between two parts of one queue are met in
//! memory already, both could have been one.
//!
//! Joined are only parts whose preparation does not depend on what the parts
//! before them write ([`crate::host::sendprep::independent`]): alone, such a
//! part would have waited for those to land. A signal, a wait memory does not
//! meet yet, and the end of what is free to run send what was taken first, so
//! nothing the title waits for stands behind a later part. On the card every
//! part keeps an execution and a fence signal of its own, as when it is sent
//! alone: the preparation is what is shared.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use crate::list::Detached;

/// The most parts, and host lists, that go together: the card should have
/// work while the next ones are prepared.
const MOST_PARTS: usize = 4;
const MOST_LISTS: usize = 48;

pub(super) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var("LARP_JOIN_PARTS").is_ok_and(|v| v.trim() == "1");
        tracing::info!("queues: parts that may run together go to the card together (LARP_JOIN_PARTS): {on}");
        on
    })
}

/// Why what was taken was sent.
#[derive(Clone, Copy)]
pub(super) enum Why {
    /// Nothing more was free to run.
    End = 0,
    /// A wait that memory does not meet yet.
    Value = 1,
    /// A signal of the title's.
    Signal = 2,
    /// The next part depends on it.
    Depends = 3,
    /// [`MOST_PARTS`] or [`MOST_LISTS`].
    Full = 4,
}

/// Parts, the submissions they went in, their lists, and those submissions by [`Why`].
static COUNTS: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];
/// Parts between two lines in the log.
const REPORT_EVERY: u64 = 2048;

/// Parts taken off one queue's line and not sent yet, in their order.
#[derive(Default)]
pub(super) struct Together {
    lists: Vec<Detached>,
    order: Vec<usize>,
    after: [u64; 2],
    parts: usize,
}

impl Together {
    pub(super) fn is_empty(&self) -> bool {
        self.parts == 0
    }

    /// One more part, for host queue `to`. What was taken goes first where
    /// the two may not go together.
    pub(super) fn add(&mut self, lists: Vec<Detached>, order: Vec<usize>, after: [u64; 2], to: usize) {
        if !self.is_empty() {
            if !fits(self.parts, self.order.len(), order.len()) {
                self.send(to, Why::Full);
            } else {
                let first: Vec<_> = self.order.iter().map(|&i| self.lists[i].host()).collect();
                let next: Vec<_> = order.iter().map(|&i| lists[i].host()).collect();
                if !crate::host::sendprep::independent(&first, &next) {
                    self.send(to, Why::Depends);
                } else if let Some(last) = first.last() {
                    last.end_at_write();
                }
            }
        }
        append(&mut self.lists, &mut self.order, lists, order);
        for (mine, a) in self.after.iter_mut().zip(after) {
            *mine = (*mine).max(a);
        }
        self.parts += 1;
    }

    /// Gives the host what was taken, if anything, as one submission.
    pub(super) fn send(&mut self, to: usize, why: Why) {
        if self.is_empty() {
            return;
        }
        let Together { lists, order, after, parts } = std::mem::take(self);
        COUNTS[1].fetch_add(1, Relaxed);
        COUNTS[2].fetch_add(order.len() as u64, Relaxed);
        COUNTS[3 + why as usize].fetch_add(1, Relaxed);
        if COUNTS[0].fetch_add(parts as u64, Relaxed) + parts as u64 >= REPORT_EVERY {
            let n: [u64; 8] = std::array::from_fn(|i| COUNTS[i].swap(0, Relaxed));
            tracing::info!(
                "queues: larp_join_parts_v1 parts={} submissions={} lists={} sent_at_end={} at_value={} at_signal={} \
                 dependent={} full={}",
                n[0], n[1], n[2], n[3], n[4], n[5], n[6], n[7]
            );
        }
        match crate::host::host() {
            Some(host) => host.execute_late(lists, order, to, after),
            // (Not reached: parts are only taken with a host.)
            None => crate::list::recycle(lists, &order),
        }
    }
}

/// Whether a part of `next` lists goes with `parts` parts of `lists` lists.
fn fits(parts: usize, lists: usize, next: usize) -> bool {
    parts < MOST_PARTS && lists + next <= MOST_LISTS
}

/// `more` behind `lists`: `order` names places in `lists`, so the places
/// `more_order` names move up by what was there.
fn append<T>(lists: &mut Vec<T>, order: &mut Vec<usize>, more: Vec<T>, more_order: Vec<usize>) {
    let base = lists.len();
    lists.extend(more);
    order.extend(more_order.into_iter().map(|i| i + base));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_part_behind_another_keeps_both_orders() {
        let (mut lists, mut order) = (vec!['a', 'b'], vec![1, 0, 1]);
        append(&mut lists, &mut order, vec!['c', 'd'], vec![1, 0]);
        let run: String = order.iter().map(|&i| lists[i]).collect();
        assert_eq!(run, "babdc");
    }

    #[test]
    fn parts_and_lists_have_a_most() {
        assert!(fits(1, 1, MOST_LISTS - 1));
        assert!(!fits(1, 1, MOST_LISTS));
        assert!(fits(MOST_PARTS - 1, 3, 1));
        assert!(!fits(MOST_PARTS, 4, 1));
    }
}
