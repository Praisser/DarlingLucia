//! The place of what a thread records in the order the title submits it,
//! and what rests on it.
//!
//! The title submits its render phases by their number, whatever thread
//! recorded them. With the longest started first (`LARP_PHASE_ORDER`,
//! `apps/larp/src/phase_order.rs`) a phase may be recorded before others of
//! a lower number. The pass over the view heap's buffer views
//! (`crate::draw`, `HeapPass`) is taken once a frame, by the first list
//! recorded that needs it, and brings its memory up to date when that list
//! is submitted. Taken by a phase started ahead of its turn it would leave
//! every list submitted before that one with the memory of the frame before.
//! So a list of a lower phase takes the pass again. Behind a phase recorded
//! at its turn nothing is taken again: every lower one had started by then,
//! as in the title's own order.
//!
//! What a phase did that rests on the order of recording is noted for the
//! one who orders them: a ray-tracing build reads the map of structures as
//! the builds recorded so far left it, so builders keep their order.
//!
//! A list whose calls are written down (`crate::list`'s `thin`, the default)
//! is translated later by another thread, and the pass and the builds are
//! met there: the list takes its task with it ([`here`], [`act_as`]). Lists
//! are then translated side by side in no order, so no carrier counts as at
//! its turn.
//!
//! A thread that names no phase, which is every thread with the order off,
//! changes nothing.

use std::cell::Cell;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};

/// Runs of the title's render phases begun.
static RUN: AtomicU64 = AtomicU64::new(0);
/// The lowest phase that took the pass in a run ([`packed`]; 0: none yet).
static CARRIER: AtomicU64 = AtomicU64::new(0);
/// Passes taken again, since [`taken_again`] was asked.
static AGAIN: AtomicU64 = AtomicU64::new(0);

/// What a list belongs to.
#[derive(Clone, Copy)]
pub(crate) struct Task {
    run: u64,
    number: u32,
    /// Lists of lower phases may still take the pass after this one.
    ahead: bool,
    /// Where a ray-tracing build is noted, as 1.
    builds: Option<&'static AtomicU8>,
}

thread_local! {
    static TASK: Cell<Option<Task>> = const { Cell::new(None) };
}

/// A phase recorded by this thread, until this is dropped.
pub struct Recording(());

/// The title begins to run a frame's render phases: they are numbered anew.
pub fn run_started() {
    RUN.fetch_add(1, Ordering::AcqRel);
}

/// This thread records phase `number` of the run under way, `ahead` of its
/// turn or not; `builds` becomes 1 if a list of it builds a ray-tracing
/// structure.
pub fn recording(number: u32, ahead: bool, builds: Option<&'static AtomicU8>) -> Recording {
    let run = RUN.load(Ordering::Acquire);
    let ahead = ahead || crate::list::thin_on();
    TASK.set((run != 0 && number < 1 << 23).then_some(Task { run, number, ahead, builds }));
    Recording(())
}

/// What this thread records, for a list it begins.
pub(crate) fn here() -> Option<Task> {
    TASK.get()
}

/// This thread stands for another task, until this is dropped.
pub(crate) struct As(Option<Task>);

/// This thread translates a list of `task`.
pub(crate) fn act_as(task: Option<Task>) -> As {
    As(TASK.replace(task))
}

impl Drop for As {
    fn drop(&mut self) {
        TASK.set(self.0);
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        TASK.set(None);
    }
}

/// How often the pass was taken again since the last call.
pub fn taken_again() -> u64 {
    AGAIN.swap(0, Ordering::Relaxed)
}

/// A list of this thread records a ray-tracing structure.
pub(crate) fn builds() {
    if let Some(builds) = TASK.get().and_then(|t| t.builds) {
        builds.store(1, Ordering::Relaxed);
    }
}

/// Phase `at` (from 1; 0: before all) of run `run`.
const fn packed(run: u64, at: u32) -> u64 {
    run << 24 | at as u64
}

/// What a phase that needs the pass is to `carrier`, who took it last.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Asks {
    /// No phase ahead of its turn took it before this one.
    Served,
    /// Every one that took it in this run is submitted later.
    Before,
    /// None took it in this run, as far as is said yet.
    Unsaid,
}

const fn asks_of(carrier: u64, run: u64, number: u32) -> Asks {
    if carrier >> 24 != run {
        Asks::Unsaid
    } else if (number as u64) + 1 < carrier & 0xFF_FFFF {
        Asks::Before
    } else {
        Asks::Served
    }
}

/// How the list this thread records stands to those that took the pass;
/// `None` where it names no phase.
pub(crate) fn asks() -> Option<Asks> {
    TASK.get().map(|t| asks_of(CARRIER.load(Ordering::Acquire), t.run, t.number))
}

/// The carrier to keep when a phase takes the pass: the lowest of the newest
/// run (a list may be translated after the next run began).
const fn kept(carrier: u64, new: u64) -> u64 {
    if carrier >> 24 > new >> 24 || carrier >> 24 == new >> 24 && carrier < new { carrier } else { new }
}

/// The list this thread records takes the pass, whose lock it holds;
/// `again`: another took it for the same frame.
pub(crate) fn takes(again: bool) {
    let new = match TASK.get() {
        Some(t) => packed(t.run, if t.ahead { t.number + 1 } else { 0 }),
        // (No phase: it counts as before all, as with the order off.)
        None => match RUN.load(Ordering::Acquire) {
            0 => return,
            run => packed(run, 0),
        },
    };
    CARRIER.store(kept(CARRIER.load(Ordering::Relaxed), new), Ordering::Release);
    if again {
        AGAIN.fetch_add(1, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_phase_before_every_carrier_of_its_run_takes_the_pass_again() {
        let forty = packed(7, 41);
        assert_eq!([3, 39, 40, 41].map(|n| asks_of(forty, 7, n)), [Asks::Before, Asks::Before, Asks::Served, Asks::Served]);
        assert_eq!(asks_of(forty, 8, 3), Asks::Unsaid);
        assert_eq!(asks_of(0, 1, 0), Asks::Unsaid);
        // One at its turn counts as before all.
        assert_eq!(asks_of(packed(7, 0), 7, 0), Asks::Served);
    }

    #[test]
    fn a_list_takes_its_task_to_the_thread_that_translates_it() {
        static BUILT: AtomicU8 = AtomicU8::new(0);
        let task = Task { run: 3, number: 5, ahead: true, builds: Some(&BUILT) };
        {
            let _outer = act_as(Some(Task { number: 9, builds: None, ..task }));
            {
                let _list = act_as(Some(task));
                assert_eq!(here().map(|t| t.number), Some(5));
                builds();
            }
            assert_eq!((here().map(|t| t.number), BUILT.load(Ordering::Relaxed)), (Some(9), 1));
            builds();
        }
        assert!(here().is_none());
    }

    #[test]
    fn the_lowest_carrier_of_a_run_is_kept() {
        assert_eq!(kept(packed(7, 41), packed(7, 4)), packed(7, 4));
        assert_eq!(kept(packed(7, 4), packed(7, 41)), packed(7, 4));
        assert_eq!(kept(packed(7, 0), packed(7, 41)), packed(7, 0));
        // A new run starts over.
        assert_eq!(kept(packed(7, 0), packed(8, 41)), packed(8, 41));
        assert_eq!(kept(0, packed(1, 9)), packed(1, 9));
        // One of the run before, late, does not take its place.
        assert_eq!(kept(packed(8, 41), packed(7, 4)), packed(8, 41));
    }
}
