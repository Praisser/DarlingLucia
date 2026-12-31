//! Command queues. Submitted lists run on the host GPU and are waited for,
//! so fence signals complete at once.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::object::{self, E_INVALIDARG, HRESULT, Iid, Object, QUEUE, S_OK, Table, This, guid};
use crate::resource::PAGEABLE_IIDS;

mod join;

const QUEUE_IIDS: [Iid; 4] = [
    guid(
        0x0ec870a6,
        0x5d7e,
        0x4c22,
        [0x8c, 0xfc, 0x5b, 0xaa, 0xe0, 0x76, 0x16, 0xed],
    ),
    PAGEABLE_IIDS[0],
    PAGEABLE_IIDS[1],
    PAGEABLE_IIDS[2],
];

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(crate) struct QueueDesc {
    kind: u32,
    priority: i32,
    flags: u32,
    nodes: u32,
}

/// The title reads the list type right after the header.
#[repr(C)]
struct Queue {
    object: Object,
    kind: u32,
    desc: QueueDesc,
    /// What the queue was given after a wait for a fence that had not been
    /// reached, in order; it runs when the fence gets there.
    held: std::sync::Mutex<std::collections::VecDeque<Held>>,
}
const _: () = assert!(std::mem::offset_of!(Queue, kind) == 0x10);

/// One thing a waiting queue holds back.
enum Held {
    /// The queue waits for the fence to reach the value.
    Wait(crate::fence::FenceRef, u64),
    /// A list of the next submission waits for a memory value.
    Value(crate::list::ValueWait),
    /// A submission: the lists' host sides, taken from the title's lists
    /// (which it may reset meanwhile), and the order they run in; and per
    /// host queue (`crate::queues`) the fence value from which the card has
    /// run what came before the bottom-of-pipe write that met a wait before
    /// it ([`value_met`]; 0: none).
    Run(Vec<crate::list::Detached>, Vec<usize>, [u64; 2]),
    /// A signal of the queue's, due after what it holds before it.
    Signal(crate::fence::FenceRef, u64),
}

/// The queues that hold something (their addresses). A queue is taken off
/// it and freed with this lock and [`RELEASING`] held ([`release`]): who
/// reads a queue through it holds one of the two.
static WAITING: std::sync::Mutex<Vec<usize>> = std::sync::Mutex::new(Vec::new());

/// One pass of [`release_held`] at a time. A queue's own submissions keep
/// their order without it: a pass holds the queue's `held` lock from
/// taking a submission off its front until the submission is sent, so a
/// second pass cannot send the one behind it first. What it orders is the
/// pass's last word, [`STANDS_AT_VALUE`]: each pass says whether a queue
/// is left standing at an unmet memory value, and with two passes at once
/// an older pass's "no" could land after a newer pass's "yes", and the
/// watcher ([`watch_values`]) would sleep while a queue stands at the gate.
/// It is held for the whole pass, waits for the card included, and is not
/// narrowed: every wait for the card inside a pass is also under the host's
/// submission lock (a submission sent or waited for, a settle for a value
/// wait), which any caller that could send work needs as well, so a
/// narrower lock would free no one to send. It also keeps a queue from
/// being freed while a pass reads it from its copy of [`WAITING`]
/// ([`release`]).
static RELEASING: std::sync::Mutex<()> = std::sync::Mutex::new(());
/// Set when a speculative `release_held(false, _)` sees `RELEASING` busy and
/// returns without blocking; the current holder re-checks after its pass.
static RECHECK: AtomicBool = AtomicBool::new(false);

/// Who waits to take [`RELEASING`] ([`RELEASE_WAITED`]'s places).
#[derive(Clone, Copy)]
pub(crate) enum Releaser {
    /// The title's queue calls: a submission, a wait, the release of a
    /// queue.
    Queue = 0,
    /// The title's present.
    Present = 1,
    /// A fence set at once by a signal (`crate::fence`): the title's
    /// signal on the fence, or a queue's that nothing holds back.
    Fence = 2,
    /// The thread that looks at the queues after a landing
    /// (`crate::host`).
    Helper = 3,
    /// The thread that watches the memory value a queue stands at
    /// ([`watch_values`]).
    Watcher = 4,
}

/// Since the last frame-rate line: microseconds spent waiting to take
/// [`RELEASING`], by [`Releaser`].
static RELEASE_WAITED: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

/// [`RELEASING`], taken for `by`, its wait counted.
fn releasing(by: Releaser) -> std::sync::MutexGuard<'static, ()> {
    let waiting = std::time::Instant::now();
    let one = lock(&RELEASING);
    RELEASE_WAITED[by as usize].fetch_add(waiting.elapsed().as_micros() as u64, Ordering::Relaxed);
    one
}

/// For the frame-rate line: [`RELEASE_WAITED`] since the last one, and
/// zeroed.
pub(crate) fn release_waited() -> [u64; 5] {
    RELEASE_WAITED.each_ref().map(|w| w.swap(0, Ordering::Relaxed))
}

/// Whether a queue stands at a wait for a memory value that is not met
/// ([`release_held`] says so each time it has looked), and the word for the
/// thread that watches such memory ([`watch_values`]).
static STANDS_AT_VALUE: (std::sync::Mutex<bool>, std::sync::Condvar) =
    (std::sync::Mutex::new(false), std::sync::Condvar::new());

/// How often the memory of a value wait a queue stands at is read.
const VALUE_WATCH: std::time::Duration = std::time::Duration::from_micros(100);

/// The thread that reads the memory value a queue stands at, while one
/// does, and has the queues looked at once it is met.
///
/// A queue's wait for a memory value is the card's on the console: the
/// card goes on when the value is there, whoever stored it. The title
/// stores one such value with its CPU, with no call of ours behind the
/// store: its CPU gate word, by a job that nothing on its CPU waits for.
/// Everything else that
/// looks at the queues is a call of the title's or a landing of ours
/// ([`release_held`]'s callers), and the title need not make one: its
/// render thread, in a synchronous texture read-back, submits and then
/// spins on its fence's memory, the signal of which the queue holds behind
/// the gate's wait. With the store after the last look, no frame followed
/// (five runs, the first frame of the world at a cap of
/// 60).
fn watch_values() {
    crate::host::frame_thread();
    loop {
        {
            let mut stands = lock(&STANDS_AT_VALUE.0);
            while !*stands {
                let _noted = crate::stall::doing(crate::stall::Doing::Idle, 0);
                stands = STANDS_AT_VALUE.1.wait(stands).unwrap_or_else(|e| e.into_inner());
            }
        }
        std::thread::sleep(VALUE_WATCH);
        // Without a wait for a lock a looker holds: it looks itself.
        let met = WAITING.try_lock().is_ok_and(|waiting| {
            waiting.iter().any(|&q| {
                // SAFETY: a live queue: one is freed and taken off the list with the list locked ([`release`]).
                let held = unsafe { &(*(q as *const Queue)).held };
                held.try_lock().is_ok_and(|held| matches!(held.front(), Some(Held::Value(wait)) if wait.met()))
            })
        });
        if met {
            static SEEN: AtomicU64 = AtomicU64::new(0);
            let seen = SEEN.fetch_add(1, Ordering::Relaxed) + 1;
            if seen <= 4 || seen.is_power_of_two() {
                tracing::debug!(
                    times = seen,
                    "queues: a memory value a queue stood at was stored with no call behind it; the queues are looked at"
                );
            }
            release_held(false, Releaser::Watcher);
        }
    }
}

/// Says whether a queue stands at an unmet wait for a memory value
/// ([`STANDS_AT_VALUE`]), and starts the thread that watches for it.
fn stands_at_value(stands: bool) {
    let mut now = lock(&STANDS_AT_VALUE.0);
    if *now == stands {
        return;
    }
    *now = stands;
    drop(now);
    if stands {
        static WATCHER: std::sync::Once = std::sync::Once::new();
        WATCHER.call_once(|| {
            if let Err(e) = std::thread::Builder::new().name("larp-value-wait".into()).spawn(watch_values) {
                tracing::warn!(error = %e, "queues: no thread to watch the memory values they wait for");
            }
        });
        STANDS_AT_VALUE.1.notify_one();
    }
}

fn lock<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

// Queues wait for fences, and a list is cut into host lists at its waits
// for memory values (`crate::list::cut`): a queue runs a submission part by
// part ([`submit_cut`]), standing at each wait until the value is in
// memory, with everything recorded before the wait run and its
// bottom-of-pipe writes done, as on the console.
//
// Holding a submission whole made the title's queues wait for each other:
// a graphics submission was held for a value a compute list writes, and
// that compute list for a value an earlier list of the same graphics
// submission writes. Nothing moved until the present forced it, and the
// title reached its present only after waiting about 2.5 s, every frame
// (four runs: 2.4-2.9 s from the last submission to the present call,
// 13-32 ms before waits were honoured; the frame's main graphics
// submissions, 88 lists, ran forced, the compute lists before them).
// Held list by list a wait still held its whole list: the title's lists
// are chains of jobs, each behind a wait for a value another queue's list
// writes in the middle of its own chain (one frame: a compute
// list of 433 commands with 13 waits; graphics lists of the form "341
// dispatches, wait, draws"), so two lists each waited for a write behind
// the other's wait and only the present moved them, in the wrong order.
//
// A present runs what queues still hold: a wait is not kept across frames.

/// A submission to a queue whose lists are cut at their waits.
/// The lists before the first one that waits run at once if the queue
/// holds nothing; the rest goes behind what the queue holds, part by part
/// (`crate::list::detach_parts`): the waits of a part, then its host
/// lists. [`release_held`] runs the queue's line as far as the values are
/// there, now and whenever a submission has run.
fn submit_cut(this: This, lists: &[This]) {
    let Some(host) = crate::host::host() else {
        return;
    };
    if crate::submitahead::on() {
        let began = std::time::Instant::now();
        let ahead = Ahead::take(this, lists);
        crate::submitahead::push_lists(ahead, began);
        return;
    }
    let held = !lock(&queue(this).held).is_empty();
    let first = immediate_prefix(lists, held, crate::list::cut_list);
    #[cfg(feature = "diagnostics")]
    crate::capture::op(this as usize, || {
        let named: Vec<String> = lists
            .iter()
            .map(|&l| match crate::list::host_list(l) {
                Some(h) => format!("{:#x}", std::ptr::from_ref(h) as usize),
                None => format!("title {l:?}"),
            })
            .collect();
        format!(
            "SUBMIT queue kind {:?} held {} lists {named:?} (the first {first} run at once, the rest part by part)",
            Some(queue(this).kind),
            first < lists.len()
        )
    });
    let late = first > 0 && crate::host::late();
    let mut spares = if late {
        crate::list::Reservations::new(lists, first)
    } else {
        crate::list::Reservations::new(&lists[first..], 0)
    };
    let sent = late && crate::host::sendprep::execute(
        host, &lists[..first], crate::queues::for_kind(queue(this).kind), &mut spares,
    );
    if late && !sent {
        // Sent to the card and not waited for: their host sides are taken
        // from the title's lists (which it may reset before they have run)
        // and come back, with their tables' slots, when they are settled.
        let (taken, order) = crate::list::detach(&lists[..first], &mut spares);
        host.execute_late(taken, order, crate::queues::for_kind(queue(this).kind), [0; 2]);
    } else if first > 0 && !late {
        let now: Vec<_> = lists[..first]
            .iter()
            .flat_map(|&l| crate::list::host_lists_of(l))
            .collect();
        host.execute(&now);
        // They have run: their descriptor tables' slots are free again, as
        // on the path without cuts ([`execute`]). This path replaced that
        // one without the call, so the lists that run at once kept their
        // slots until the title's reset and the ring ran out as before
        // (one run: 3,143 of 15,942 tables refused in one frame).
        crate::list::tables_done(&lists[..first]);
    }
    if first < lists.len() {
        let parts = crate::list::detach_parts(&lists[first..], &mut spares);
        static SEEN: AtomicU64 = AtomicU64::new(0);
        if SEEN.fetch_add(1, Ordering::Relaxed) < 8 {
            tracing::debug!(
                kind = queue(this).kind,
                lists = lists.len(),
                run_at_once = first,
                parts = parts.len(),
                waits = parts.iter().map(|p| p.0.len()).sum::<usize>(),
                "queues: a submission is given to its queue part by part (its lists wait for memory values)"
            );
        }
        {
            let mut held = lock(&queue(this).held);
            for (waits, taken, order) in parts {
                held.extend(waits.into_iter().map(Held::Value));
                held.push_back(Held::Run(taken, order, [0; 2]));
            }
        }
        let mut waiting = lock(&WAITING);
        if !waiting.contains(&(this as usize)) {
            waiting.push(this as usize);
        }
    }
    // Publish inputs only once the prefix and any held tail are accepted.
    // Present drains held work before tagging.
    crate::dlssfg::BatchInputs::take(lists).publish();
    // What ran may be what another queue waits for, and what was just
    // given to the queue may be free to run already.
    release_held(false, Releaser::Queue);
}

fn immediate_prefix<T>(lists: &[T], held: bool, waits: impl Fn(T) -> bool) -> usize
where
    T: Copy,
{
    if held { 0 } else { lists.iter().copied().position(waits).unwrap_or(lists.len()) }
}

#[test]
fn lifecycle_ahead_and_inline_keep_fifo_at_every_wait_boundary() {
    let lists = [0, 1, 2, 3, 4];
    for mask in 0..32 {
        let waits = |i: usize| mask & (1 << i) != 0;
        for held in [false, true] {
            let inline = immediate_prefix(&lists, held, waits);
            let ahead = immediate_prefix(&lists, false, waits);
            assert_eq!(inline, if held { 0 } else { ahead });
            assert!(lists[..inline].iter().all(|&i| !waits(i)));
            if !held && inline < lists.len() { assert!(waits(lists[inline])); }
            let (head, tail) = lists.split_at(ahead);
            let mut pending = Vec::new();
            let mut issued = Vec::new();
            if held { pending.extend_from_slice(head); } else { issued.extend_from_slice(head); }
            pending.extend_from_slice(tail);
            assert_eq!(issued, lists[..inline]);
            issued.extend(pending);
            assert_eq!(issued, lists);
        }
    }
}

/// Detached title submission run off the title's thread (`crate::submitahead`).
pub(crate) enum Ahead {
    Detached {
        queue: usize,
        to: usize,
        head: Vec<(Vec<crate::list::Detached>, Vec<usize>)>,
        tail: crate::list::Parts,
        inputs: crate::dlssfg::BatchInputs,
        lists: usize,
    },
    /// Kicked `thin` batch whose translation finishes on `larp-submit-ahead`.
    PendingThin {
        queue: usize,
        batch: crate::list::ThinBatch,
    },
}

// SAFETY: detached host command lists and `ThinBatch` are `Send`, and `Queue`
// outlives any queued item because `release` drains `submitahead` first.
unsafe impl Send for Ahead {}

fn offlock_reap_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_OFFLOCK_REAP").as_deref() != Ok("0"))
}

impl Ahead {
    fn from_thin(this: This, batch: crate::list::ThinBatch) -> Ahead {
        Ahead::PendingThin {
            queue: this as usize,
            batch,
        }
    }

    fn take(this: This, lists: &[This]) -> Ahead {
        let cut = immediate_prefix(lists, false, crate::list::cut_list);
        let mut spares = crate::list::Reservations::new(lists, cut);
        let head = if cut > 0 { vec![crate::list::detach(&lists[..cut], &mut spares)] } else { Vec::new() };
        let tail = if cut < lists.len() { crate::list::detach_parts(&lists[cut..], &mut spares) } else { Vec::new() };
        Ahead::Detached {
            queue: this as usize,
            to: crate::queues::for_kind(queue(this).kind),
            head,
            tail,
            inputs: crate::dlssfg::BatchInputs::take(lists),
            lists: lists.len(),
        }
    }

    pub(crate) fn lists(&self) -> usize {
        match self {
            Ahead::Detached { lists, .. } => *lists,
            Ahead::PendingThin { batch, .. } => batch.len(),
        }
    }

    pub(crate) fn run(self) {
        match self {
            Ahead::PendingThin { queue: q, mut batch } => {
                let this = q as This;
                let lists = batch.finish();
                let detached = Ahead::take(this, &lists);
                // All Back lists are now detached; offload Recording::drop (WORDS/BACKS/COM Release) off submit thread.
                if offlock_reap_on() {
                    crate::host::reap_now(0, batch);
                } else {
                    drop(batch);
                }
                detached.run();
            }
            Ahead::Detached { queue: q, to, head, tail, inputs, .. } => {
                let this = q as This;
                let Some(host) = crate::host::host() else {
                    return;
                };
                let (now, behind) = if lock(&queue(this).held).is_empty() {
                    (head, Vec::new())
                } else {
                    (Vec::new(), head)
                };
                for (taken, order) in now {
                    host.execute_late(taken, order, to, [0; 2]);
                }
                let mut pushed = false;
                {
                    let mut held = lock(&queue(this).held);
                    for (taken, order) in behind {
                        held.push_back(Held::Run(taken, order, [0; 2]));
                        pushed = true;
                    }
                    for (waits, taken, order) in tail {
                        held.extend(waits.into_iter().map(Held::Value));
                        held.push_back(Held::Run(taken, order, [0; 2]));
                        pushed = true;
                    }
                }
                if pushed {
                    let mut waiting = lock(&WAITING);
                    if !waiting.contains(&(this as usize)) {
                        waiting.push(this as usize);
                    }
                }
                inputs.publish();
                release_held(false, Releaser::Queue);
            }
        }
    }
}

/// Adds `what()` to what the queue holds, if it holds anything (it waits
/// for a fence): whether it was added.
fn hold(this: This, what: impl FnOnce() -> Held) -> bool {
    if this.is_null() {
        return false;
    }
    let mut held = lock(&queue(this).held);
    if held.is_empty() {
        return false;
    }
    held.push_back(what());
    true
}

#[inline]
fn queue_coalesce_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("LARP_QUEUE_COALESCE")
            .ok()
            .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
    })
}

enum WaitCheck {
    NotWait,
    Unmet,
    Met([u64; 2]),
}

fn coalesce_held_runs_with(
    held: &mut std::collections::VecDeque<Held>,
    lists: &mut Vec<crate::list::Detached>,
    order: &mut Vec<usize>,
    after: &mut [u64; 2],
    all: bool,
    coalesce: bool,
    mut check: impl FnMut(&Held) -> WaitCheck,
) -> usize {
    if !coalesce || all {
        return 0;
    }
    let mut extra_lists = 0usize;
    let mut extra_order = 0usize;
    let mut any_run = false;
    for item in held.iter() {
        match item {
            Held::Wait(..) | Held::Value(..) => match check(item) {
                WaitCheck::Met(_) => {}
                WaitCheck::Unmet | WaitCheck::NotWait => break,
            },
            Held::Run(next_lists, next_order, _) => {
                any_run = true;
                extra_lists += next_lists.len();
                extra_order += next_order.len();
            }
            Held::Signal(..) => break,
        }
    }
    if !any_run {
        return 0;
    }
    lists.reserve(extra_lists);
    order.reserve(extra_order);
    let mut merged = 0usize;
    loop {
        let mut prefix_len = 0usize;
        let mut found_run = false;
        while let Some(item) = held.get(prefix_len) {
            match item {
                Held::Wait(..) | Held::Value(..) => match check(item) {
                    WaitCheck::Met(_) => prefix_len += 1,
                    WaitCheck::Unmet | WaitCheck::NotWait => break,
                },
                Held::Run(..) => {
                    found_run = true;
                    break;
                }
                Held::Signal(..) => break,
            }
        }
        if !found_run {
            break;
        }
        for _ in 0..prefix_len {
            let popped = held.pop_front().expect("checked prefix");
            if let WaitCheck::Met(val_after) = check(&popped) {
                for (b, a) in after.iter_mut().zip(val_after) {
                    *b = (*b).max(a);
                }
            }
        }
        if let Some(Held::Run(next_lists, next_order, next_after)) = held.pop_front() {
            let base = lists.len();
            lists.extend(next_lists);
            order.extend(next_order.into_iter().map(|i| i + base));
            for (b, a) in after.iter_mut().zip(next_after) {
                *b = (*b).max(a);
            }
            merged += 1;
        } else {
            break;
        }
    }
    merged
}

fn extract_ready_held(held: &mut std::collections::VecDeque<Held>, all: bool, ready: &mut Vec<Held>) -> bool {
    let mut at_value = false;
    loop {
        let met = match held.front() {
            None => break,
            Some(Held::Wait(fence, value)) if !all && crate::fence::value(fence.as_this()) < *value => {
                break;
            }
            Some(Held::Value(wait)) => match value_met(wait) {
                None if !all => {
                    at_value = true;
                    break;
                }
                met => met,
            },
            Some(_) => None,
        };
        let mut item = held.pop_front().unwrap();
        match &mut item {
            Held::Wait(..) => {}
            Held::Value(wait) => {
                if let Some(after) = met
                    && let Some(Held::Run(_, _, behind)) = held.iter_mut().find(|h| matches!(h, Held::Run(..)))
                {
                    for (b, a) in behind.iter_mut().zip(after) {
                        *b = (*b).max(a);
                    }
                }
                if all && met.is_none() {
                    static SEEN: AtomicU64 = AtomicU64::new(0);
                    if SEEN.fetch_add(1, Ordering::Relaxed) < 16 {
                        tracing::warn!(
                            ?wait,
                            "queues: a wait for a memory value was not met at a present; the queue runs on"
                        );
                    }
                }
            }
            Held::Run(lists, order, after) => {
                coalesce_held_runs_with(held, lists, order, after, all, queue_coalesce_on(), |h| match h {
                    Held::Wait(fence, value) => {
                        if crate::fence::value(fence.as_this()) >= *value {
                            WaitCheck::Met([0; 2])
                        } else {
                            WaitCheck::Unmet
                        }
                    }
                    Held::Value(wait) => match value_met(wait) {
                        Some(val_after) => WaitCheck::Met(val_after),
                        None => WaitCheck::Unmet,
                    },
                    _ => WaitCheck::NotWait,
                });
            }
            Held::Signal(..) => {}
        }
        ready.push(item);
    }
    at_value
}

fn drain_held(all: bool) {
    thread_local! {
        static QUEUES_TLS: std::cell::RefCell<Vec<usize>> = const { std::cell::RefCell::new(Vec::new()) };
        static READY_TLS: std::cell::RefCell<Vec<Held>> = const { std::cell::RefCell::new(Vec::new()) };
    }
    // Whether a queue is left standing at a memory value: the last pass
    // over the queues says (it moves nothing).
    let mut at_value;
    let joining = !all && crate::host::late() && crate::host::host().is_some() && join::on();
    loop {
        at_value = false;
        let mut queues = QUEUES_TLS.with(|cell| cell.take());
        queues.clear();
        queues.extend_from_slice(&lock(&WAITING));
        let mut moved = false;
        for &q in queues.iter() {
            // SAFETY: a live queue: one is freed and taken off the list
            // only with `RELEASING` held, which this pass holds
            // ([`release`]).
            let held_mutex = unsafe { &(*(q as *const Queue)).held };
            // SAFETY: a live queue, as above.
            let to = crate::queues::for_kind(unsafe { (*(q as *const Queue)).kind });
            let mut ready = READY_TLS.with(|cell| cell.take());
            ready.clear();
            let (q_at_value, now_empty) = {
                let mut held = lock(held_mutex);
                let q_at_value = extract_ready_held(&mut held, all, &mut ready);
                let now_empty = held.is_empty();
                (q_at_value, now_empty)
            };
            // `held_mutex` is dropped BEFORE any `host.execute`, `late_signal`,
            // `fence::set`, or `Held` `Drop` runs, so `queue::signal` -> `hold()`
            // on the serial submit thread never contends with `larp-drain-held`.
            if now_empty {
                lock(&WAITING).retain(|&w| w != q);
            }
            if q_at_value {
                at_value = true;
            }
            if !ready.is_empty() {
                moved = true;
                let mut together = join::Together::default();
                for item in ready.drain(..) {
                    match item {
                        Held::Wait(..) | Held::Value(..) => {}
                        Held::Run(lists, order, after) => {
                            #[cfg(feature = "diagnostics")]
                            let _released = crate::heapfeed::Released::part();
                            #[cfg(feature = "diagnostics")]
                            crate::capture::op(q, || {
                                format!(
                                    "RUN held submission of {} lists (forced {all})",
                                    order.len()
                                )
                            });
                            if joining {
                                together.add(lists, order, after, to);
                            } else if crate::host::late()
                                && let Some(host) = crate::host::host()
                            {
                                host.execute_late(lists, order, to, after);
                            } else {
                                let _ = after;
                                let ran = {
                                    let runs: Vec<&crate::host::HostList> =
                                        order.iter().map(|&i| lists[i].host()).collect();
                                    match crate::host::host() {
                                        Some(host) => {
                                            host.execute(&runs);
                                            true
                                        }
                                        None => false,
                                    }
                                };
                                if ran {
                                    crate::list::recycle(lists, &order);
                                }
                            }
                            if all {
                                #[cfg(feature = "diagnostics")]
                                crate::copystat::add(crate::copystat::C::Forced, 1);
                                static ONCE: AtomicBool = AtomicBool::new(false);
                                if !ONCE.swap(true, Ordering::Relaxed) {
                                    tracing::warn!(
                                        "queues: a queue still held a submission at a present; its fence was not reached"
                                    );
                                }
                            }
                        }
                        Held::Signal(fence, value) => {
                            together.send(to, join::Why::Signal);
                            if !crate::host::late_signal(fence.as_this(), value) {
                                crate::fence::set(fence.as_this(), value);
                            }
                        }
                    }
                }
                together.send(to, if q_at_value { join::Why::Value } else { join::Why::End });
            }
            READY_TLS.with(|cell| *cell.borrow_mut() = ready);
        }
        QUEUES_TLS.with(|cell| {
            let mut slot = cell.borrow_mut();
            if slot.capacity() < queues.capacity() {
                *slot = queues;
            }
        });
        if !moved {
            break;
        }
    }
    stands_at_value(at_value);
}

/// Runs what waiting queues hold as far as their fences have been reached
/// (`all`: all of it), each queue's in the order it was given. Called
/// where a fence may have moved: after a signal and after a submission (a
/// list's bottom-of-pipe write may be into a fence), never from inside
/// one. `by` says who calls, for the count of waits to take
/// [`RELEASING`].
const DRAIN_HELD_BACKPRESSURE_QUEUES: usize = 16;

fn async_drain_held_from(raw: Option<&str>) -> bool {
    !raw.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
}

fn async_drain_held_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| async_drain_held_from(std::env::var("LARP_ASYNC_DRAIN_HELD").ok().as_deref()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DrainRoute {
    Empty,
    Offload,
    Sync,
}

fn drain_route_for(
    async_on: bool,
    all: bool,
    by: Releaser,
    waiting_len: usize,
    backpressure_cap: usize,
) -> DrainRoute {
    if waiting_len == 0 {
        return DrainRoute::Empty;
    }
    if async_on && !all && matches!(by, Releaser::Queue | Releaser::Helper) && waiting_len <= backpressure_cap {
        DrainRoute::Offload
    } else {
        DrainRoute::Sync
    }
}

static DRAIN_WORKER_STATE: (std::sync::Mutex<bool>, std::sync::Condvar) =
    (std::sync::Mutex::new(false), std::sync::Condvar::new());

fn ensure_drain_held_worker() -> bool {
    static STARTED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *STARTED.get_or_init(|| {
        std::thread::Builder::new()
            .name("larp-drain-held".into())
            .spawn(|| {
                crate::host::frame_thread();
                loop {
                    {
                        let mut pending = lock(&DRAIN_WORKER_STATE.0);
                        while !*pending {
                            pending = DRAIN_WORKER_STATE.1.wait(pending).unwrap_or_else(|e| e.into_inner());
                        }
                        *pending = false;
                    }
                    release_held_sync(false, Releaser::Watcher);
                }
            })
            .is_ok()
    })
}

pub(crate) fn release_held(all: bool, by: Releaser) {
    let waiting_len = lock(&WAITING).len();
    match drain_route_for(async_drain_held_on(), all, by, waiting_len, DRAIN_HELD_BACKPRESSURE_QUEUES) {
        DrainRoute::Empty => return,
        DrainRoute::Offload if ensure_drain_held_worker() => {
            let mut pending = lock(&DRAIN_WORKER_STATE.0);
            *pending = true;
            drop(pending);
            DRAIN_WORKER_STATE.1.notify_one();
            return;
        }
        DrainRoute::Offload | DrainRoute::Sync => {}
    }
    release_held_sync(all, by);
}

fn release_held_sync(all: bool, by: Releaser) {
    if lock(&WAITING).is_empty() {
        return;
    }
    let opt = crate::perf_flags::opt_release_held();
    let _zones = crate::submitzones::enter(crate::submitzones::Place::Release);
    // Only speculative queue/helper/watcher passes may return on contention;
    // fence signals stay synchronous so a rapid fence rewind cannot hide an
    // intermediate signal value, and present drains synchronously.
    let mut guard = if opt && !all && !matches!(by, Releaser::Fence | Releaser::Present) {
        RECHECK.store(true, Ordering::SeqCst);
        match RELEASING.try_lock() {
            Ok(g) => g,
            Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return,
        }
    } else {
        releasing(by)
    };
    loop {
        RECHECK.store(false, Ordering::SeqCst);
        drain_held(all);
        drop(guard);
        if !crate::perf_flags::opt_release_held() || !RECHECK.load(Ordering::SeqCst) {
            break;
        }
        guard = match RELEASING.try_lock() {
            Ok(g) => g,
            Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => break,
        };
    }
}

/// At a present: runs the normal pass (when `late`) and then the forced pass
/// under a single `RELEASING` guard so a ready producer is always submitted
/// before any consumer is forced past an unmet wait.
fn release_held_at_present(late: bool) {
    if lock(&WAITING).is_empty() {
        return;
    }
    let _zones = crate::submitzones::enter(crate::submitzones::Place::Release);
    let guard = releasing(Releaser::Present);
    RECHECK.store(false, Ordering::SeqCst);
    if late {
        drain_held(false);
    }
    send_late_heaps();
    drain_held(true);
    drop(guard);
    if crate::perf_flags::opt_release_held() && RECHECK.load(Ordering::SeqCst) {
        release_held(false, Releaser::Present);
    }
}

/// Whether something held stands behind a memory value that nothing has
/// stored yet, or has sent the card to store.
fn behind_a_value<'a>(held: impl IntoIterator<Item = &'a Held>, met: impl Fn(&crate::list::ValueWait) -> bool) -> bool {
    held.into_iter().any(|h| matches!(h, Held::Value(wait) if !met(wait)))
}

/// At a present, before the waits are passed unmet: a queue that still
/// stands behind a memory value may stand at the title's gate, whose job
/// writes the frame's heaps back and then stores the value. The frame would
/// run on what the card had at those addresses two or three frames before.
/// The bytes are final by then, so what the job has not announced yet is
/// announced here (`crate::heapfeed::send_late`); nothing waits. Call with
/// [`RELEASING`] held.
fn send_late_heaps() {
    let queues = lock(&WAITING).clone();
    let behind = queues.into_iter().any(|q| {
        // SAFETY: a live queue: one is freed and taken off the list only
        // with `RELEASING` held, which the caller holds ([`release`]).
        let queue = unsafe { &*(q as *const Queue) };
        behind_a_value(lock(&queue.held).iter(), |wait| value_met(wait).is_some())
    });
    if !behind {
        return;
    }
    let started = std::time::Instant::now();
    let Some(sent) = crate::heapfeed::send_late() else { return };
    static TIMES: AtomicU64 = AtomicU64::new(0);
    let times = TIMES.fetch_add(1, Ordering::Relaxed) + 1;
    if times <= 4 || times.is_power_of_two() {
        tracing::info!(
            times,
            next_open = sent.next_open,
            bytes = sent.bytes,
            us = started.elapsed().as_micros() as u64,
            "queues: a present came before the title's job that writes the frame's heaps back; the present sent them to \
             the card (said four times, then at each power of two)"
        );
    }
}

/// What each waiting queue holds, for the stall report (`crate::stall`):
/// its kind, what it stands at with the value there now, and what is
/// behind that. A title thread that waits for a fence a queue holds a
/// signal of, before the present that would run the queue on, waits for
/// good (the title's synchronous texture read-back does, in three runs).
/// Looks without waiting: a lock found held is said.
pub(crate) fn held_report() -> Vec<String> {
    let Ok(waiting) = WAITING.try_lock() else {
        return vec!["queues: the list of waiting queues is locked".into()];
    };
    let mut lines = Vec::new();
    for &q in waiting.iter() {
        // SAFETY: a live queue: one is freed and taken off the list with the list locked ([`release`]).
        let queue = unsafe { &*(q as *const Queue) };
        let Ok(held) = queue.held.try_lock() else {
            lines.push(format!("queue {q:#x} kind {}: what it holds is locked", queue.kind));
            continue;
        };
        let stands = match held.front() {
            None => "nothing".to_string(),
            Some(Held::Wait(fence, value)) => {
                format!(
                    "a wait for the fence {:#x} to reach {value} (now {})",
                    fence.addr(),
                    crate::fence::value(fence.as_this())
                )
            }
            Some(Held::Value(wait)) => format!("{wait:?} (in memory now: {:?})", wait.now()),
            Some(Held::Run(_, order, _)) => format!("a submission of {} lists", order.len()),
            Some(Held::Signal(fence, value)) => format!("a signal of the fence {:#x} to {value}", fence.addr()),
        };
        let count = |f: fn(&Held) -> bool| held.iter().filter(|h| f(h)).count();
        let signals: Vec<String> = held
            .iter()
            .filter_map(|h| match h {
                Held::Signal(fence, value) => {
                    Some(format!("{:#x} to {value} (now {})", fence.addr(), crate::fence::value(fence.as_this())))
                }
                _ => None,
            })
            .take(4)
            .collect();
        lines.push(format!(
            "queue {q:#x} kind {} stands at {stands}; behind it {} fence waits, {} value waits, {} submissions, {} signals {signals:?}",
            queue.kind,
            count(|h| matches!(h, Held::Wait(..))),
            count(|h| matches!(h, Held::Value(_))),
            count(|h| matches!(h, Held::Run(..))),
            count(|h| matches!(h, Held::Signal(..))),
        ));
    }
    lines
}

/// Whether a queue may pass `wait`: memory holds the value, or, with
/// submissions sent to the card without a wait (`crate::host::late`), it
/// will once those in the air have run. If it may, per host queue the
/// fence value from which the card has run what came before the
/// bottom-of-pipe write that meets it (0: none), which the part behind the
/// wait goes behind.
fn value_met(wait: &crate::list::ValueWait) -> Option<[u64; 2]> {
    if wait.met() {
        return Some([0; 2]);
    }
    if crate::host::late() { crate::host::late_met(wait) } else { None }
}

fn queue<'a>(this: This) -> &'a Queue {
    // SAFETY: called from queue methods only.
    unsafe { &*this.cast::<Queue>() }
}

pub(crate) extern "system" fn create(
    _: This,
    desc: *const QueueDesc,
    iid: *const Iid,
    out: *mut This,
) -> HRESULT {
    // SAFETY: the title passes a description (null is tolerated).
    let Some(&desc) = (unsafe { desc.as_ref() }) else {
        return E_INVALIDARG;
    };
    tracing::debug!(?desc, "queues: command queue made");
    let queue = Box::new(Queue {
        object: if crate::device::newer() {
            Object::new(&NEWER_FUNCTIONS)
        } else {
            Object::new(&FUNCTIONS)
        },
        kind: desc.kind,
        desc,
        held: Default::default(),
    });
    object::hand_out(QUEUE, queue, iid, &QUEUE_IIDS, out)
}

/// The console's queue description: an engine or pipe and a queue on it
/// in place of PC's priority and node mask.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(crate) struct QueueDescX {
    kind: u32,
    flags: u32,
    engine_or_pipe: u32,
    queue: u32,
}

/// Device method `CreateCommandQueueX`. The host picks engines itself, so
/// the queue is created as on PC.
pub(crate) extern "system" fn create_x(
    this: This,
    desc: *const QueueDescX,
    iid: *const Iid,
    out: *mut This,
) -> HRESULT {
    // SAFETY: the title passes a description (null is tolerated).
    let Some(&x) = (unsafe { desc.as_ref() }) else {
        return E_INVALIDARG;
    };
    tracing::debug!(desc = ?x, "queues: console command queue made");
    let desc = QueueDesc {
        kind: x.kind,
        priority: 0,
        flags: x.flags,
        nodes: 1,
    };
    create(this, &desc, iid, out)
}

extern "system" fn query(this: This, iid: *const Iid, out: *mut This) -> HRESULT {
    object::answer(
        QUEUE,
        iid,
        object::is(iid, &QUEUE_IIDS).then_some(this),
        out,
    )
}
/// The title's release of a queue reference. The last one frees the queue,
/// which may still be in [`WAITING`]; whoever reads a queue through that
/// list holds [`RELEASING`] (a pass of [`release_held`], from its copy of
/// the list to its end) or the list's own lock (the memory value watcher,
/// the stall report). So the last release takes both, in a pass's order,
/// takes the queue off the list and frees it before either is let go: no
/// one finds it there freed. A release that leaves a reference takes
/// neither.
extern "system" fn release(this: This) -> u32 {
    let mut held_releasing = false;
    let count = object::release_boxed_held::<Queue, _>(this, || {
        crate::submitahead::drain(crate::submitahead::Drain::Release);
        let one = releasing(Releaser::Queue);
        held_releasing = true;
        let mut waiting = lock(&WAITING);
        waiting.retain(|&q| q != this as usize);
        (one, waiting)
    });
    // Hand off any speculative rescan that saw `RELEASING` busy while this
    // queue was being destroyed.
    if held_releasing && RECHECK.load(Ordering::SeqCst) {
        release_held(false, Releaser::Queue);
    }
    count
}

/// Runs the lists' host lists and waits for them (decision 0007). A queue
/// that waits for a fence keeps them until the fence is reached.
extern "system" fn execute(this: This, count: u32, lists: *const This) {
    if lists.is_null() {
        return;
    }
    let _timed = crate::framewaits::call(crate::framewaits::Call::Execute);
    if let Some(host) = crate::host::host() {
        // SAFETY: the title passes `count` lists.
        let lists = unsafe { std::slice::from_raw_parts(lists, count as usize) };
        // Lists whose calls are written down: when both `thin` and `submitahead`
        // are active on a live queue, kick translation without blocking the
        // title thread and let `larp-submit-ahead` collect + detach the `Back`
        // lists once translation finishes.
        let made;
        let lists = if crate::list::thin_on() {
            if !this.is_null() && crate::submitahead::on() {
                let mut batch = crate::list::thin_kick_submitted(lists);
                if !batch.has_direct() {
                    larp_tracy::title_thread_name("title: submits");
                    let _zones = crate::submitzones::enter(crate::submitzones::Place::Queue);
                    let began = std::time::Instant::now();
                    crate::submitahead::push_lists(Ahead::from_thin(this, batch), began);
                    return;
                }
                made = batch.finish();
                &made[..]
            } else {
                made = crate::list::thin_submitted(lists);
                &made[..]
            }
        } else {
            lists
        };
        larp_tracy::title_thread_name("title: submits");
        let _zones = crate::submitzones::enter(crate::submitzones::Place::Queue);
        #[cfg(feature = "diagnostics")]
        crate::passes::submitted(
            this as usize,
            if this.is_null() { u32::MAX } else { queue(this).kind },
            lists.iter().flat_map(|&l| crate::list::host_parts(l)),
        );
        if !this.is_null() {
            submit_cut(this, lists);
            return;
        }
        crate::submitahead::drain(crate::submitahead::Drain::Other);
        let kept = hold(this, || {
            let (taken, order) = crate::list::detach(lists, &mut crate::list::Reservations::new(lists, 0));
            Held::Run(taken, order, [0; 2])
        });
        // Diagnostics: the order submissions are made in, next to the
        // commands of the frame's `ops` file (which are in recording order).
        #[cfg(feature = "diagnostics")]
        crate::capture::op(this as usize, || {
            let kind = (!this.is_null()).then(|| queue(this).kind);
            // The lists as the frame's other lines name them (their host sides).
            let named: Vec<String> = lists
                .iter()
                .map(|&l| match crate::list::host_list(l) {
                    Some(h) => format!("{:#x}", std::ptr::from_ref(h) as usize),
                    None => format!("title {l:?}"),
                })
                .collect();
            format!("SUBMIT queue kind {kind:?} held {kept} lists {named:?}")
        });
        if kept {
            return;
        }
        let host_lists: Vec<_> = lists
            .iter()
            .flat_map(|&l| crate::list::host_lists_of(l))
            .collect();
        host.execute(&host_lists);
        crate::dlssfg::BatchInputs::take(lists).publish();
        crate::list::tables_done(lists);
        // What the lists wrote at the bottom of the pipe may be a fence
        // another queue waits for.
        release_held(false, Releaser::Queue);
        return;
    }
    let _ = this;
    static ONCE: AtomicBool = AtomicBool::new(false);
    if !ONCE.swap(true, Ordering::Relaxed) {
        tracing::warn!(count, "queues: command lists submitted with no host device to run them");
    }
}

/// A present's plane as the title fills it (`frame_submit_thread_main`,
/// 72 bytes each): frame token, the plane's resources, then the part of
/// each that is shown and where on the screen (the title gives the whole
/// of one resource over the whole screen, `crate::planes`) and its colour
/// space.
#[repr(C)]
pub(crate) struct Plane {
    token: u64,
    count: u32,
    resources: *const This,
    _source: *const u8,
    _placement: *const u8,
    colour_space: u32,
    _rest: [u32; 7],
}
const _: () = assert!(std::mem::size_of::<Plane>() == 72);
/// The colour space a plane in HDR10 has: PQ over BT.2020
/// (`DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020`).
const HDR10_COLOUR_SPACE: u32 = 12;
/// Submission tagged with the frame it belongs to `(count, lists, frame
/// token, flags)`; frames are paced elsewhere, so it runs as a plain one.
extern "system" fn execute_x(this: This, count: u32, lists: *const This, _token: u64, _flags: u32) {
    execute(this, count, lists);
}
/// Signal with sync settings for the top and bottom of the pipe; our
/// submissions are complete when they return, so it signals at once.
extern "system" fn signal2_x(
    this: This,
    fence: This,
    value: u64,
    _bottom: *const u8,
    _top: *const u8,
) -> HRESULT {
    signal(this, fence, value)
}
/// Markers and events only matter to profilers.
extern "system" fn marker(_: This) {}
extern "system" fn signal(this: This, fence: This, value: u64) -> HRESULT {
    if fence.is_null() {
        return E_INVALIDARG;
    }
    let _zones = crate::submitzones::enter(crate::submitzones::Place::Signal);
    let _timed = crate::framewaits::call(crate::framewaits::Call::Signal);
    crate::framewaits::signalled(fence as usize, value);
    if !this.is_null() && crate::submitahead::busy() {
        let (queue, fence) = (this as usize, crate::fence::FenceRef::retain(fence));
        crate::submitahead::push_call(move || {
            let _ = signal_now(queue as This, fence.as_this(), value);
        });
        return S_OK;
    }
    signal_now(this, fence, value)
}

fn signal_now(this: This, fence: This, value: u64) -> HRESULT {
    crate::fence::asked(fence, value);
    // A queue that waits signals after what it holds.
    if hold(this, || Held::Signal(crate::fence::FenceRef::retain(fence), value)) {
        return S_OK;
    }
    // Behind the submissions sent to the card and not waited for: the
    // fence is set when they are settled.
    if crate::host::late_signal(fence, value) {
        return S_OK;
    }
    let _ = this;
    crate::fence::signal(fence, value)
}
/// From here on the queue runs nothing it is given until `fence` reaches
/// `value`: how the console orders work between queues (the title's
/// compute queue waits for the depth the graphics queue draws). Our
/// submissions run when they are made, so a wait for a value already
/// reached is nothing; otherwise what the queue is given next is held
/// ([`Held`]) until a signal or a list's bottom-of-pipe write gets the
/// fence there.
extern "system" fn wait(this: This, fence: This, value: u64) -> HRESULT {
    if fence.is_null() {
        return E_INVALIDARG;
    }
    let _zones = crate::submitzones::enter(crate::submitzones::Place::Wait);
    let _timed = crate::framewaits::call(crate::framewaits::Call::Wait);
    if !this.is_null() && crate::submitahead::busy() {
        let (queue, fence) = (this as usize, crate::fence::FenceRef::retain(fence));
        crate::submitahead::push_call(move || wait_now(queue as This, fence.as_this(), value));
        return S_OK;
    }
    wait_now(this, fence, value);
    S_OK
}

fn parse_queue_wait_dedup(raw: Option<&str>) -> bool {
    matches!(
        raw.map(str::trim).map(str::to_ascii_lowercase).as_deref(),
        Some("1" | "on" | "true" | "yes")
    )
}

/// `LARP_QUEUE_WAIT_DEDUP=0|off|false|no` disables monotonic redundant
/// `Wait` deduplication in `queue::wait_now` (default ON).
fn queue_wait_dedup_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| parse_queue_wait_dedup(std::env::var("LARP_QUEUE_WAIT_DEDUP").ok().as_deref()))
}

/// Strictly monotonic wait check for one `(dst_queue, src_fence)` pair:
/// skips only when the live fence has already reached `value` (`now >= value`)
/// or a queued wait in `held` already waits for `>= value`. Never skips when
/// `value` exceeds both `now` and `existing_max_for_fence`.
#[inline]
fn should_skip_queued_wait(
    dedup_on: bool,
    now: u64,
    value: u64,
    existing_max_for_fence: Option<u64>,
) -> bool {
    dedup_on && (now >= value || existing_max_for_fence.is_some_and(|waited| value <= waited))
}

fn wait_now(this: This, fence: This, value: u64) {
    if !this.is_null() {
        let now = crate::fence::value(fence);
        // Whether the title uses this at all (the first calls).
        {
            static CALLS: AtomicU64 = AtomicU64::new(0);
            if CALLS.fetch_add(1, Ordering::Relaxed) < 8 {
                tracing::debug!(kind = queue(this).kind, now, value, "queues: a queue is told to wait for a fence");
            }
        }
        #[cfg(feature = "diagnostics")]
        crate::capture::op(this as usize, || format!("WAIT queue kind {} for fence {fence:?} value {value} (now {now})", queue(this).kind));
        let dedup_on = queue_wait_dedup_on();
        let behind = {
            let mut held = lock(&queue(this).held);
            let existing_max = dedup_on
                .then(|| {
                    held.iter()
                        .filter_map(|item| match item {
                            Held::Wait(f, v) if f.as_this() == fence => Some(*v),
                            _ => None,
                        })
                        .max()
                })
                .flatten();
            if should_skip_queued_wait(dedup_on, now, value, existing_max) {
                false
            } else {
                let behind = !held.is_empty() || now < value;
                if behind {
                    held.push_back(Held::Wait(crate::fence::FenceRef::retain(fence), value));
                }
                behind
            }
        };
        if behind {
            static SEEN: AtomicU64 = AtomicU64::new(0);
            if SEEN.fetch_add(1, Ordering::Relaxed) < 8 {
                tracing::debug!(
                    kind = queue(this).kind,
                    now,
                    value,
                    "queues: a queue waits for a fence not reached yet"
                );
            }
        }
        if behind {
            {
                let mut waiting = lock(&WAITING);
                if !waiting.contains(&(this as usize)) {
                    waiting.push(this as usize);
                }
            }
            // The fence may have got there meanwhile.
            release_held(false, Releaser::Queue);
        }
    }
    let _ = (this, value);
}
/// Ticks per second of GPU timestamps (see [`Written::GpuTimestamp`]).
extern "system" fn timestamp_frequency(_: This, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: checked non-null.
    unsafe { out.write(TIMESTAMP_FREQUENCY) };
    S_OK
}
const TIMESTAMP_FREQUENCY: u64 = 100_000_000;

/// What a list's bottom-of-pipe write stores when the list has run.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Written {
    Value(u64),
    /// The GPU clock: [`TIMESTAMP_FREQUENCY`] ticks per second since the
    /// process started (our GPU work is done on the CPU's timeline).
    GpuTimestamp,
    /// The CPU's performance counter.
    SystemTimestamp,
    /// The qword at this address of a mapped host buffer the list keeps,
    /// as the list's work left it (a host structure's compacted size).
    Mapped(usize),
    /// The answer of a title query at this address (`crate::query`), as
    /// the lists that counted it left it.
    Answer(usize),
    /// Into the layer's own memory, not the title's (`crate::query`'s
    /// answers): this value.
    Own(u64),
    /// Into the layer's own memory: the qword there plus the one at this
    /// address of a mapped host buffer the list keeps (a host query's
    /// count).
    Add(usize),
}

impl Written {
    /// Stores the low `bytes` (4 or 8) of the value at `at`.
    pub(crate) fn write(self, at: *mut u8, bytes: usize) {
        // The layer's own words: an aligned qword held while the list that
        // writes it is.
        let own = || {
            // SAFETY: as above.
            unsafe { &*at.cast::<std::sync::atomic::AtomicU64>() }
        };
        match self {
            Written::Own(v) => {
                own().store(v, std::sync::atomic::Ordering::Relaxed);
                return;
            }
            Written::Add(from) => {
                // SAFETY: a qword of a mapping the list keeps.
                let n = unsafe { std::ptr::read_volatile(from as *const u64) };
                own().fetch_add(n, std::sync::atomic::Ordering::Relaxed);
                return;
            }
            _ => {}
        }
        let value = match self {
            Written::Value(v) => v,
            Written::GpuTimestamp => {
                static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
                let elapsed = START.get_or_init(std::time::Instant::now).elapsed();
                (elapsed.as_nanos() / (1_000_000_000 / u128::from(TIMESTAMP_FREQUENCY))) as u64
            }
            Written::SystemTimestamp => system_timestamp(),
            // SAFETY: a mapped buffer the list keeps until its reset.
            Written::Mapped(from) => unsafe { std::ptr::read_volatile(from as *const u64) },
            Written::Answer(from) => crate::query::landed(from),
            Written::Own(_) | Written::Add(_) => return,
        };
        // SAFETY: the title names writable GPU memory (unified with ours).
        unsafe {
            if bytes == 4 {
                at.cast::<u32>().write_unaligned(value as u32);
            } else {
                at.cast::<u64>().write_unaligned(value);
            }
        }
        // Into a live piece's system copy: the piece does not see it
        // (counted).
        #[cfg(feature = "diagnostics")]
        crate::pieces::ours(at as usize, bytes, crate::pieces::Ours::BottomOfPipe);
        // Into the heap fed in the card's memory: likewise.
        crate::heapfeed::layer_wrote(at as usize, bytes);
    }
}

fn system_timestamp() -> u64 {
    let mut count = 0;
    // SAFETY: a valid out pointer.
    unsafe { windows_sys::Win32::System::Performance::QueryPerformanceCounter(&mut count) };
    count as u64
}

/// Frames presented so far.
static FRAMES: AtomicU64 = AtomicU64::new(0);

/// What runs after each present, on the presenting thread, once the host's
/// Present has returned (`larp-hle` gameinput: the time from a change of
/// pad state to the presents after it).
static ON_PRESENT: std::sync::OnceLock<fn()> = std::sync::OnceLock::new();

/// Sets what runs after each present.
pub fn on_present(hook: fn()) {
    let _ = ON_PRESENT.set(hook);
}

/// Frames presented so far ([`FRAMES`]).
pub(crate) fn presented() -> u64 {
    FRAMES.load(Ordering::Relaxed)
}

/// The plane the others are laid over: the first in the HDR10 colour space
/// that has a resource, else the first plane.
///
/// Under its HDR output mode with an interface plane of its own (which a
/// custom output size brings, through the legacy 4K interface flag), the
/// title gives the interface first (sRGB, 8 bits) and its scene second
/// (HDR10, 10 bits), and the console's display lays the interface over the
/// scene. Taken as the base, the interface would set the swap chain's
/// format (8 bits, so HDR10 never on) and the opaque scene would cover it.
/// Otherwise (SDR, where the scene comes first, or a first plane in the
/// HDR10 colour space) the first plane stays the base.
fn base_plane(planes: &[Plane]) -> usize {
    planes
        .iter()
        .position(|plane| {
            plane.colour_space == HDR10_COLOUR_SPACE
                && plane.count > 0
                && !plane.resources.is_null()
        })
        .unwrap_or(0)
}

/// Shows the planes' first resources in our window, the others laid over
/// the base plane ([`base_plane`], `crate::planes`).
///
/// shortcut: every plane whole over the whole window, whatever part and
/// placement its parameters give; the sources expected in the common
/// state.
extern "system" fn present(
    _: This,
    planes: u32,
    plane_parameters: *const Plane,
    _parameters: *const u8,
) -> HRESULT {
    larp_tracy::title_thread_name("title: presents");
    let _zones = crate::submitzones::enter(crate::submitzones::Place::Present);
    let _timed = crate::framewaits::call(crate::framewaits::Call::Present);
    crate::submitahead::drain(crate::submitahead::Drain::Present);
    crate::copyback::flush_frame_end();
    #[cfg(feature = "diagnostics")]
    crate::copystat::present_begins();
    #[cfg(feature = "diagnostics")]
    crate::passrec::present_begins();
    // The present is sent ahead too: what waits for a value a flight will
    // write runs behind that flight, and nothing is settled here; what a
    // queue holds runs in its own order before anything is forced. Both the
    // normal pass and the forced pass execute under one `RELEASING` guard.
    //
    // shortcut: what a queue still holds at a present runs now, whatever
    // its fence or memory value: a wait is not kept across frames.
    //
    // On the console the queue that stands at a wait stays there, and the
    // present, posted behind it on the same queue, waits with it. The one
    // wait the title leaves to time is its CPU gate:
    // the frame's
    // graphics lists wait on the GPU for the gate word, which a write-back
    // job stores, and nothing on the title's CPU waits for that job before
    // the present of the same frame is posted. So only time orders the
    // gate's store before the present; on the console the present simply
    // runs once the queue has passed the gate. Serving that faithfully
    // means a present held in the queue behind the wait and made by another
    // thread once the queue reaches it. The layer instead runs, at the
    // present, everything a queue still holds, the wait passed unmet. A
    // run's log shows when it happens: "a wait for a memory value was not
    // met at a present" (each wait passed so, the first 16) and "a queue
    // still held a submission at a present" (once). What the late job would
    // have announced is announced first ([`send_late_heaps`]), so the frame
    // is drawn from its own bytes all the same.
    release_held_at_present(crate::host::late());
    let frame = FRAMES.fetch_add(1, Ordering::Relaxed) + 1;
    if cfg!(feature = "diagnostics") && frame.is_power_of_two() {
        let (draws, dispatches) = crate::list::take_counts();
        let (drawn, dispatched) = {
            static DRAWN: AtomicU64 = AtomicU64::new(0);
            static DISPATCHED: AtomicU64 = AtomicU64::new(0);
            let since = |last: &AtomicU64, now: u64| now - last.swap(now, Ordering::Relaxed);
            (
                since(&DRAWN, crate::draw::drawn()),
                since(&DISPATCHED, crate::draw::dispatched()),
            )
        };
        tracing::debug!(
            frame,
            draws,
            drawn,
            dispatches,
            dispatched,
            "present: draws and dispatches since the last line, and those run on the host"
        );
        if frame >= 256 {
            let (hits, misses) = crate::shader_cache::counts();
            tracing::debug!(hits, misses, "shaders: from the cache and translated so far");
        }
    }
    crate::capture::frame_drew(frame, crate::draw::drawn());
    #[cfg(feature = "diagnostics")]
    if crate::capture::listed(frame) {
        crate::capture::dump_targets(frame);
    }
    let all: &[Plane] = if planes > 0 && !plane_parameters.is_null() {
        // SAFETY: the title passes `planes` plane descriptions.
        unsafe { std::slice::from_raw_parts(plane_parameters, planes as usize) }
    } else {
        &[]
    };
    let base = base_plane(all);
    if base != 0 {
        static ONCE: AtomicBool = AtomicBool::new(false);
        if !ONCE.swap(true, Ordering::Relaxed) {
            tracing::info!(
                base,
                planes,
                "present: the plane in the HDR10 colour space is the base, the others are laid over it (said once)"
            );
        }
    }
    if let Some(plane) = all.get(base)
        && plane.count > 0
        && !plane.resources.is_null()
        // SAFETY: the plane lists `count` resources.
        && let resource = unsafe { *plane.resources }
        && let Some((texture, _)) = crate::resource::host_side(resource)
        && let Some(host) = crate::host::host()
    {
        #[cfg(feature = "diagnostics")]
        if crate::capture::listed(frame) {
            tracing::debug!(frame, resource = ?resource, layouts = ?texture.layouts(), "present: a captured frame's picture");
        }
        // The planes other than the base, in their order, each by its first
        // resource.
        let over: Vec<_> = all
            .iter()
            .enumerate()
            .filter(|&(i, plane)| i != base && plane.count > 0 && !plane.resources.is_null())
            // SAFETY: each plane lists `count` resources.
            .filter_map(|(_, plane)| crate::resource::host_copy(unsafe { *plane.resources }))
            .collect();
        let reflex = crate::reflex::present_begin();
        let shown = host.present(&texture, &over, frame);
        crate::reflex::present_end(reflex);
        #[cfg(feature = "diagnostics")]
        blinks(frame, resource, shown);
        #[cfg(not(feature = "diagnostics"))]
        let _ = shown;
    }
    // Diagnostics: the pass recorder's frame, triggers and saves.
    #[cfg(feature = "diagnostics")]
    crate::passrec::presented(frame);
    if let Some(hook) = ON_PRESENT.get() {
        hook();
    }
    // The profiler's frame: from present to present.
    larp_tracy::frame_mark();
    S_OK
}
/// Diagnostics: logs a presented frame that is black after one that was
/// not, with what was presented and how many draws ran since.
#[cfg(feature = "diagnostics")]
fn blinks(frame: u64, resource: This, shown: Option<bool>) {
    static LAST: std::sync::Mutex<(bool, u64, u64)> = std::sync::Mutex::new((false, 0, 0));
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let drawn = crate::draw::drawn();
    let black = shown.unwrap_or(false);
    let draws = crate::draw::take_frame();
    if black && !last.0 {
        last.2 += 1;
        tracing::debug!(
            frame,
            resource = ?resource,
            draws = drawn - last.1,
            copied = shown.is_some(),
            black_frames = last.2,
            levels = ?crate::capture::recent_levels(),
            "present: a black frame after a frame that was not"
        );
        for d in draws {
            tracing::trace!("present: black frame {frame}, draw: {d}");
        }
        AFTER.store(frame + 6, Ordering::Relaxed);
    }
    // Six frames on: the levels around it (a fade or a single drop).
    static AFTER: AtomicU64 = AtomicU64::new(0);
    if AFTER.load(Ordering::Relaxed) == frame {
        tracing::debug!(frame, levels = ?crate::capture::recent_levels(), "present: levels six frames after the black frame");
    }
    *last = (black, drawn, last.2);
}

/// Suspend (0xb8 in newer queues): the title calls it on its way to being
/// suspended (window closed, `larp_hle::modules::lifecycle`), at
/// title+0x24900a5. It got `E_NOTIMPL` from the missing slot, logged as a
/// warning on every exit. The submissions sent to the card are settled so
/// the queue is idle, as a suspended one is; arguments are not read.
extern "system" fn suspend(_: This) -> HRESULT {
    crate::host::settle_for_suspend();
    S_OK
}

/// Resume (0xc0 in newer queues): nothing was stopped by [`suspend`], so
/// the queue takes work again at once.
extern "system" fn resume(_: This) -> HRESULT {
    S_OK
}

extern "system" fn desc(this: This, out: *mut QueueDesc) {
    if !out.is_null() {
        // SAFETY: checked non-null; the title passes room for a description.
        unsafe { out.write(queue(this).desc) };
    }
}

/// The queue methods by their slot in older titles' queues (the 2020-era
/// layout): IUnknown 3, object 4, device child 1, queue 26 (12 as on PC,
/// then console ones).
const METHODS: [(usize, *const ()); 16] = [
    (0, query as *const ()),
    (2, release as *const ()),
    (7, object::parent_device as *const ()), // 0x38
    (10, execute as *const ()),              // 0x50
    (11, marker as *const ()),               // 0x58 set marker
    (12, marker as *const ()),               // 0x60 begin event
    (13, marker as *const ()),               // 0x68 end event
    (14, signal as *const ()),               // 0x70
    (15, wait as *const ()),                 // 0x78
    (16, timestamp_frequency as *const ()),  // 0x80
    (21, suspend as *const ()),              // 0xa8 (newer 0xb8)
    (22, resume as *const ()),               // 0xb0 (newer 0xc0)
    (26, desc as *const ()),                 // 0xd0
    // 29 (0xe8) `CopyPageMappingsBatchX`: the title's streaming pager calls
    // it, and it does not run (`crate::pager`); a call is said by the
    // slot's report.
    (30, present as *const ()),              // 0xf0
    (33, execute_x as *const ()),            // 0x108
    (32, signal2_x as *const ()),            // 0x100
];

/// Newer titles' queues have two more methods before Signal, which moved
/// from 0x70 to 0x80: every slot from 0x70 on is two later (taken here as
/// starting exactly at 0x70, the methods before it kept in place).
/// Inferred from the title's calls: Signal 0x80 `(fence,
/// value)`, timestamp frequency 0x90 (title+0x24841a6), suspend and resume
/// 0xb8/0xc0, PresentX 0x100, the frame-token submission 0x118 `(count,
/// lists, token, flags)` (title+0x24821dd).
const fn newer_slot(slot: usize) -> usize {
    if slot >= 14 { slot + 2 } else { slot }
}

/// The table has the newer queues' length, 38 methods (to 0x128): a call of
/// one we do not have is answered and said, not a jump past the table.
const fn queue_table(newer: bool) -> [*const (); 38] {
    let mut f = object::d3d12_object(object::missing_table::<QUEUE, 38>());
    let mut i = 0;
    while i < METHODS.len() {
        let (slot, method) = METHODS[i];
        f[if newer { newer_slot(slot) } else { slot }] = method;
        i += 1;
    }
    f
}

static FUNCTIONS: Table<38> = Table(queue_table(false));
static NEWER_FUNCTIONS: Table<38> = Table(queue_table(true));

#[cfg(test)]
mod tests {
    use super::*;

    const SRGB: u32 = 0; // DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709

    fn plane(colour_space: u32, resource: &This) -> Plane {
        Plane {
            token: 0,
            count: 1,
            resources: resource,
            _source: std::ptr::null(),
            _placement: std::ptr::null(),
            colour_space,
            _rest: [0; 7],
        }
    }

    #[test]
    fn the_first_plane_is_the_base_in_sdr() {
        let resource: This = std::ptr::null();
        // The scene, then the interface: both sRGB.
        assert_eq!(
            base_plane(&[plane(SRGB, &resource), plane(SRGB, &resource)]),
            0
        );
        assert_eq!(base_plane(&[plane(SRGB, &resource)]), 0);
    }

    #[test]
    fn the_hdr10_scene_is_the_base_when_the_interface_comes_first() {
        let resource: This = std::ptr::null();
        let planes = [plane(SRGB, &resource), plane(HDR10_COLOUR_SPACE, &resource)];
        assert_eq!(base_plane(&planes), 1);
    }

    #[test]
    fn an_hdr10_scene_given_first_stays_the_base() {
        let resource: This = std::ptr::null();
        let planes = [plane(HDR10_COLOUR_SPACE, &resource), plane(SRGB, &resource)];
        assert_eq!(base_plane(&planes), 0);
        assert_eq!(base_plane(&[plane(HDR10_COLOUR_SPACE, &resource)]), 0);
    }

    #[test]
    fn an_hdr10_plane_without_a_resource_is_not_the_base() {
        let resource: This = std::ptr::null();
        let mut empty = plane(HDR10_COLOUR_SPACE, &resource);
        empty.count = 0;
        assert_eq!(base_plane(&[plane(SRGB, &resource), empty]), 0);
        let mut unlisted = plane(HDR10_COLOUR_SPACE, &resource);
        unlisted.resources = std::ptr::null();
        assert_eq!(base_plane(&[plane(SRGB, &resource), unlisted]), 0);
    }

    #[test]
    fn no_plane_gives_the_first() {
        assert_eq!(base_plane(&[]), 0);
    }

    /// Suspend and resume answer where the title calls them in newer
    /// queues (0xb8, 0xc0), and are a success.
    #[test]
    fn suspend_and_resume_are_in_the_newer_table() {
        let newer = queue_table(true);
        assert_eq!(newer[0xb8 / 8], suspend as *const ());
        assert_eq!(newer[0xc0 / 8], resume as *const ());
        assert_eq!(resume(std::ptr::null_mut()), S_OK);
    }

    #[test]
    fn queued_wait_and_signal_retain_fence_until_drained_or_queue_released() {
        let make_fence = |initial: u64| -> This {
            let mut out: This = std::ptr::null();
            assert_eq!(
                crate::fence::create(
                    std::ptr::null(),
                    initial,
                    0,
                    &crate::fence::FENCE_IIDS[0],
                    &mut out,
                ),
                S_OK
            );
            out
        };
        let make_queue = || -> This {
            let desc = QueueDesc {
                kind: 0,
                priority: 0,
                flags: 0,
                nodes: 0,
            };
            let mut q: This = std::ptr::null();
            assert_eq!(
                create(std::ptr::null(), &raw const desc, &QUEUE_IIDS[0], &mut q),
                S_OK
            );
            q
        };
        let release_com = |obj: This| -> u32 {
            let rel: extern "system" fn(This) -> u32 =
                unsafe { std::mem::transmute(*(*obj).table().add(2)) };
            rel(obj)
        };
        let refs = |obj: This| -> u32 {
            object::add_ref(obj);
            release_com(obj)
        };

        let (q, gate, signalled) = (make_queue(), make_fence(0), make_fence(0));
        assert_eq!(refs(gate), 1);
        assert_eq!(wait(q, gate, 1), S_OK);
        assert_eq!(refs(gate), 2, "held wait must retain its fence");
        assert_eq!(signal(q, signalled, 3), S_OK);
        assert_eq!(refs(signalled), 2, "held signal must retain its fence");

        // Title releases its own reference while the wait is still queued:
        // the fence stays alive until the wait is drained.
        assert_eq!(release_com(gate), 1);
        assert_eq!(crate::fence::value(gate), 0);

        crate::fence::set(gate, 1);
        {
            let _guard = releasing(Releaser::Fence);
            drain_held(false);
        }
        assert_eq!(crate::fence::value(signalled), 3);
        assert_eq!(refs(signalled), 1, "drained signal must drop its fence reference");
        assert!(lock(&queue(q).held).is_empty());
        assert_eq!(release_com(signalled), 0);
        assert_eq!(release_com(q), 0);

        // Releasing a queue that still holds a pending wait drops its fence reference.
        let (q, gate) = (make_queue(), make_fence(0));
        assert_eq!(wait(q, gate, 1), S_OK);
        assert_eq!(refs(gate), 2);
        assert_eq!(release_com(q), 0);
        assert_eq!(refs(gate), 1, "releasing the queue must drop held fence references");
        assert_eq!(release_com(gate), 0);
    }

    #[test]
    fn extract_ready_held_leaves_unmet_tail_and_releases_queue_lock() {
        let make_fence = |initial: u64| -> This {
            let mut out: This = std::ptr::null();
            assert_eq!(
                crate::fence::create(
                    std::ptr::null(),
                    initial,
                    0,
                    &crate::fence::FENCE_IIDS[0],
                    &mut out,
                ),
                S_OK
            );
            out
        };
        let release_com = |obj: This| -> u32 {
            let rel: extern "system" fn(This) -> u32 =
                unsafe { std::mem::transmute(*(*obj).table().add(2)) };
            rel(obj)
        };
        let gate = make_fence(0);
        let sig = make_fence(0);
        let mut q = std::collections::VecDeque::new();
        q.push_back(Held::Signal(crate::fence::FenceRef::retain(sig), 1));
        q.push_back(Held::Wait(crate::fence::FenceRef::retain(gate), 1));
        q.push_back(Held::Signal(crate::fence::FenceRef::retain(sig), 2));

        let mut ready = Vec::new();
        assert!(!extract_ready_held(&mut q, false, &mut ready));
        assert_eq!(ready.len(), 1, "only ready prefix before unmet wait is extracted");
        assert_eq!(q.len(), 2, "unmet wait and trailing signal remain queued");
        drop(ready);
        crate::fence::set(gate, 1);

        let mut ready2 = Vec::new();
        assert!(!extract_ready_held(&mut q, false, &mut ready2));
        assert_eq!(ready2.len(), 2);
        assert!(q.is_empty());
        drop(ready2);
        assert_eq!(release_com(gate), 0);
        assert_eq!(release_com(sig), 0);
    }

    /// Suspend returns only once what was sent to the card has landed: with
    /// a flight being landed, it waits for the landing to end.
    #[test]
    #[ignore = "requires a D3D12 adapter"]
    fn suspend_returns_once_the_flights_in_the_air_have_landed() {
        use std::time::{Duration, Instant};
        const LANDING: Duration = Duration::from_millis(150);
        crate::host::host().expect("a D3D12 device");
        assert!(crate::host::late(), "flights are settled only with late submission (LARP_GPU_TIMING unset)");
        crate::host::set_line_landing(true);
        let landed = std::thread::spawn(|| {
            std::thread::sleep(LANDING);
            crate::host::set_line_landing(false);
        });
        let asked = Instant::now();
        assert_eq!(suspend(std::ptr::null_mut()), S_OK);
        assert!(asked.elapsed() >= LANDING, "suspend returned while a flight was still landing");
        landed.join().unwrap();
        // Nothing in the air: it does not wait (a wait with nothing to land
        // would never end, so a loose bound tells; a tight one could fail
        // on a busy machine).
        let asked = Instant::now();
        assert_eq!(suspend(std::ptr::null_mut()), S_OK);
        assert!(asked.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn coalesce_held_runs_merges_met_values_and_stops_at_signals_or_unmet_waits() {
        let mut fence: This = std::ptr::null();
        assert_eq!(
            crate::fence::create(std::ptr::null(), 0, 0, &crate::fence::FENCE_IIDS[0], &mut fence),
            S_OK
        );
        let mut q = std::collections::VecDeque::new();
        q.push_back(Held::Run(Vec::new(), vec![0, 1], [10, 20]));
        q.push_back(Held::Wait(crate::fence::FenceRef::retain(fence), 1));
        q.push_back(Held::Run(Vec::new(), vec![0], [15, 5]));
        q.push_back(Held::Signal(crate::fence::FenceRef::retain(fence), 2));
        q.push_back(Held::Run(Vec::new(), vec![0], [99, 99]));

        let (mut lists, mut order, mut after) = match q.pop_front().unwrap() {
            Held::Run(l, o, a) => (l, o, a),
            _ => unreachable!(),
        };
        // Unmet Wait blocks coalescing.
        let m0 = coalesce_held_runs_with(&mut q, &mut lists, &mut order, &mut after, false, true, |_| WaitCheck::Unmet);
        assert_eq!(m0, 0);
        assert_eq!(order, vec![0, 1]);
        assert_eq!(after, [10, 20]);

        // Disabled flag or `all == true` never coalesces.
        let m_off = coalesce_held_runs_with(&mut q, &mut lists, &mut order, &mut after, false, false, |_| {
            WaitCheck::Met([50, 0])
        });
        assert_eq!(m_off, 0);
        let m_all = coalesce_held_runs_with(&mut q, &mut lists, &mut order, &mut after, true, true, |_| {
            WaitCheck::Met([50, 0])
        });
        assert_eq!(m_all, 0);

        // Met Wait coalesces the Run behind it, folds after via max, and stops at Held::Signal.
        let m1 = coalesce_held_runs_with(&mut q, &mut lists, &mut order, &mut after, false, true, |_| {
            WaitCheck::Met([30, 12])
        });
        assert_eq!(m1, 1);
        assert_eq!(order, vec![0, 1, 0]);
        assert_eq!(after, [30, 20]);
        assert_eq!(q.len(), 2, "must stop before Held::Signal + trailing Run");
        assert!(matches!(q.front(), Some(Held::Signal(..))));
        q.clear();

        let rel: extern "system" fn(This) -> u32 = unsafe { std::mem::transmute(*(*fence).table().add(2)) };
        let _ = rel(fence);
    }

    #[test]
    fn async_drain_held_routing_respects_toggle_backpressure_and_sync_releasers() {
        use super::{DRAIN_HELD_BACKPRESSURE_QUEUES, DrainRoute, Releaser, async_drain_held_from, drain_route_for};

        assert!(async_drain_held_from(None));
        assert!(async_drain_held_from(Some("1")));
        assert!(!async_drain_held_from(Some("0")));
        assert!(!async_drain_held_from(Some("off")));

        assert_eq!(
            drain_route_for(true, false, Releaser::Queue, 0, DRAIN_HELD_BACKPRESSURE_QUEUES),
            DrainRoute::Empty
        );
        assert_eq!(
            drain_route_for(true, false, Releaser::Queue, 4, DRAIN_HELD_BACKPRESSURE_QUEUES),
            DrainRoute::Offload
        );
        assert_eq!(
            drain_route_for(true, false, Releaser::Helper, 4, DRAIN_HELD_BACKPRESSURE_QUEUES),
            DrainRoute::Offload
        );
        // Backpressure cap triggers synchronous drain.
        assert_eq!(
            drain_route_for(
                true,
                false,
                Releaser::Queue,
                DRAIN_HELD_BACKPRESSURE_QUEUES + 1,
                DRAIN_HELD_BACKPRESSURE_QUEUES
            ),
            DrainRoute::Sync
        );
        // Fence, Present, Watcher, and `all == true` always stay synchronous.
        assert_eq!(
            drain_route_for(true, false, Releaser::Fence, 4, DRAIN_HELD_BACKPRESSURE_QUEUES),
            DrainRoute::Sync
        );
        assert_eq!(
            drain_route_for(true, false, Releaser::Present, 4, DRAIN_HELD_BACKPRESSURE_QUEUES),
            DrainRoute::Sync
        );
        assert_eq!(
            drain_route_for(true, true, Releaser::Queue, 4, DRAIN_HELD_BACKPRESSURE_QUEUES),
            DrainRoute::Sync
        );
        // LARP_ASYNC_DRAIN_HELD=0 restores prior synchronous path.
        assert_eq!(
            drain_route_for(false, false, Releaser::Queue, 4, DRAIN_HELD_BACKPRESSURE_QUEUES),
            DrainRoute::Sync
        );
    }

    #[test]
    fn queue_wait_dedup_is_strictly_monotonic_and_resets_when_queue_clears() {
        use super::{Held, parse_queue_wait_dedup, should_skip_queued_wait};

        assert!(!parse_queue_wait_dedup(None));
        assert!(parse_queue_wait_dedup(Some("1")));
        assert!(!parse_queue_wait_dedup(Some("0")));
        assert!(!parse_queue_wait_dedup(Some("off")));

        // Monotonicity: skip <= already waited or <= live completed value, never > both.
        assert!(!should_skip_queued_wait(true, 0, 1, None));
        assert!(should_skip_queued_wait(true, 10, 10, None));
        assert!(should_skip_queued_wait(true, 10, 5, None));
        assert!(!should_skip_queued_wait(true, 10, 11, None));
        assert!(should_skip_queued_wait(true, 0, 8, Some(10)));
        assert!(should_skip_queued_wait(true, 0, 10, Some(10)));
        assert!(!should_skip_queued_wait(true, 0, 11, Some(10)));
        // Disabled switch never skips via dedup.
        assert!(!should_skip_queued_wait(false, 10, 5, Some(10)));

        // Live Held queue: distinct fences stay independent; higher value is never skipped;
        // clearing held (queue reset/release) drops prior wait watermark.
        let mut f1: This = std::ptr::null_mut();
        let mut f2: This = std::ptr::null_mut();
        assert_eq!(crate::fence::create(std::ptr::null_mut(), 0, 0, &crate::fence::FENCE_IIDS[0], &mut f1), S_OK);
        assert_eq!(crate::fence::create(std::ptr::null_mut(), 0, 0, &crate::fence::FENCE_IIDS[0], &mut f2), S_OK);
        let mut held = std::collections::VecDeque::new();
        held.push_back(Held::Wait(crate::fence::FenceRef::retain(f1), 10));
        let max_for = |q: &std::collections::VecDeque<Held>, target: This| {
            q.iter()
                .filter_map(|item| match item {
                    Held::Wait(f, v) if f.as_this() == target => Some(*v),
                    _ => None,
                })
                .max()
        };
        assert!(should_skip_queued_wait(true, 0, 9, max_for(&held, f1)));
        assert!(!should_skip_queued_wait(true, 0, 11, max_for(&held, f1)));
        assert!(!should_skip_queued_wait(true, 0, 1, max_for(&held, f2)));
        held.clear();
        assert!(!should_skip_queued_wait(true, 0, 9, max_for(&held, f1)));

        let rel1: extern "system" fn(This) -> u32 = unsafe { std::mem::transmute(*(*f1).table().add(2)) };
        let rel2: extern "system" fn(This) -> u32 = unsafe { std::mem::transmute(*(*f2).table().add(2)) };
        let _ = rel1(f1);
        let _ = rel2(f2);
    }
}
