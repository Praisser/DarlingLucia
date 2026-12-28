//! The longest render phases start first on the recording threads
//! (`LARP_PHASE_ORDER`, off by default), and a full queue of phases waits for
//! room (`LARP_PHASE_ROOM`, on by default).
//!
//! Off, because it cost time where it was measured: by turns in one run on
//! an 8-core laptop (`LARP_TURNS`, 168 pairs of windows), a frame took
//! 28.03 ms without the order and 1.12 ms more with it (give or take 0.20),
//! most of it in fast driving. Our lists are written down by the recording
//! threads and translated by others (`LARP_DEFER_LISTS`), so few phases are
//! long there.
//!
//! The title's render thread puts a frame's render phases into a queue, a
//! batch at a time, and its recording threads take them in that order. A
//! batch is done when its longest phase is, so a long one that stands late in
//! it ends the frame late, while the threads that took the short ones have
//! nothing left. So:
//!
//! 1. How long each phase takes is measured where a recording thread runs it,
//!    as a moving mean by the phase's number and function.
//! 2. When the render thread takes the queue's lock to end a batch, the long
//!    phases that wait for no other go to its front, longest first
//!    ([`put_in_order`]).
//! 3. The recording threads, which the title wakes at a batch's first phase,
//!    are woken when the batch is in order and the lock is free again.
//!
//! Not changed: which phases run, what each records, and the order the card
//! is given the lists in, which the title keeps in records of its own.
//!
//! What holds a phase back:
//!
//! - It waits for another ([`PHASE_WAITS_FOR`]). Everything that is not moved
//!   keeps its order, so none comes before the one it waits for.
//! - Two threads always go on in the title's order ([`KEPT_FOR_THE_REST`]):
//!   with every thread in a phase far back, those the title submits first
//!   are not recorded, and the memory all lists share is not given back.
//! - Few of the title's transient pages are left ([`few_pages`]): its oldest
//!   phases have shares of their own, one started ahead has only what is
//!   left for all.
//! - It builds ray-tracing structures and an earlier one that is not in front
//!   does too: a build reads the map of structures as those before it left it.
//!
//! What rests on the order of recording in our own layer is taken care of in
//! `larp_gpu::phaseorder`.
//!
//! The full queue: the title has room for 128 entries and leaves out what
//! does not fit, a phase its render thread then waits for without end. With
//! `LARP_PHASE_ROOM` the push gives the lock back and waits, ten seconds at
//! most, then does as the title.
//!
//! `LARP_RECORD_PRIORITY` (off): `1` runs the recording threads above normal,
//! `2` at highest, below the sound's threads. Never lowers one.
//!
//! The measured order is adapted from other GPL-3.0 builds of this layer. All
//! places are those of the one build known, each compared with the bytes it
//! must have before it is changed.

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

/// The build whose image every offset below is of.
const BUILD: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";

/// In `frame_run_render_phases`: the queue's lock before a batch is ended,
/// the two places it is given back after, and the wake sent at a batch's
/// first phase.
const LOCK_SITE: usize = 0x43C_3B41;
const UNLOCK_SITES: [usize; 2] = [0x43C_3B96, 0x43C_3C08];
const WAKE_SITE: usize = 0x43C_407A;
/// In a recording thread's loop: the call that runs the task it took,
/// `(task, context, async context)`.
const RUN_SITE: usize = 0x43C_430F;
/// What those calls name: the lock and its release `(mutex)`, the wake
/// `(event)` and the runner of a task.
const LOCK: usize = 0x4E9_B640;
const UNLOCK: usize = 0x4E9_B630;
const WAKE: usize = 0x5930;
const RUN: usize = 0x43C_4370;

/// The queue: 128 tasks in a ring, the places last put in and last taken,
/// and how many it holds.
const RING: usize = 0x9C3_BA30;
const PLACES: usize = 128;
const PUT: usize = 0x9C3_BE48;
const TAKEN: usize = 0x9C3_BE4C;
const HELD: usize = 0x9C3_BE50;
/// A batch longer than this is left as it is.
const LONGEST_BATCH: usize = 120;
/// In a task: its phase, and its number in the frame.
const TASK_NUMBER: usize = 0x2C;
/// In a phase: the semaphore of what it waits for (0: none), its function
/// and its number.
const PHASE_WAITS_FOR: usize = 0x00;
const PHASE_FUNCTION: usize = 0x08;
const PHASE_NUMBER: usize = 0x1C;
/// The transient pages left for every phase, and all of them.
const PAGES_LEFT: usize = 0x9C3_D7EC;
const PAGES: usize = 0xA94_3914;

/// A phase is long from this many microseconds on.
const LONG_US: u32 = 1_200;
/// The threads left to the title's order.
const KEPT_FOR_THE_REST: u32 = 2;
/// The most wakes held, and the most phases in front at once.
const MOST_WAKES: usize = 16;
const MOST_IN_FRONT: usize = 6;

/// A read of the count at a push, after the queue's lock was taken.
struct Read {
    at: usize,
    bytes: [u8; 6],
    /// Where the lock is put into rcx for its call, and from rdi or rbx.
    lock_set: usize,
    lock_in_rdi: bool,
}

const READS: [Read; 3] = [
    // A batch's end.
    Read { at: 0x43C_3B46, bytes: [0x8B, 0x05, 0x04, 0x83, 0x87, 0x05], lock_set: 0x43C_3B3E, lock_in_rdi: false },
    // A phase.
    Read { at: 0x43C_3C7C, bytes: [0x8B, 0x05, 0xCE, 0x81, 0x87, 0x05], lock_set: 0x43C_3C74, lock_in_rdi: false },
    // The recording threads' end.
    Read { at: 0x43C_3155, bytes: [0x8B, 0x05, 0xF5, 0x8C, 0x87, 0x05], lock_set: 0x43C_3143, lock_in_rdi: true },
];
/// What follows each: `cmp eax, 80h; je`.
const FULL_TEST: [u8; 7] = [0x3D, 0x80, 0, 0, 0, 0x0F, 0x84];
/// How long a push waits for room.
const ROOM_WAIT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Off,
    Time,
    Order,
}

/// `LARP_PHASE_ORDER`: off unless asked.
fn order_mode(value: Option<&str>) -> Mode {
    match value.map(str::trim) {
        None | Some("") => Mode::Off,
        asked => mode(asked),
    }
}

fn mode(value: Option<&str>) -> Mode {
    match value.map(str::trim) {
        None | Some("" | "1" | "on" | "true" | "yes") => Mode::Order,
        Some("time") => Mode::Time,
        Some(_) => Mode::Off,
    }
}

static BASE: AtomicUsize = AtomicUsize::new(0);
/// Whether batches are put in order and wakes held.
static ORDERS: AtomicBool = AtomicBool::new(false);
/// Whether the phases' own times are taken ([`run_timed`] is in place).
static TIMED: AtomicBool = AtomicBool::new(false);
/// Whether everything [`ORDERS`] needs is in place.
static PLACED: AtomicBool = AtomicBool::new(false);
static THREADS: AtomicU32 = AtomicU32::new(0);
/// The priority of the recording threads; 0: the title's.
static PRIORITY: AtomicI32 = AtomicI32::new(0);

/// The wakes held: only the render thread writes and sends them.
static WAKES: [AtomicUsize; MOST_WAKES] = [const { AtomicUsize::new(0) }; MOST_WAKES];
static WAKES_HELD: AtomicUsize = AtomicUsize::new(0);

/// The tasks moved to the front that no thread has started yet.
static IN_FRONT: [AtomicUsize; MOST_IN_FRONT] = [const { AtomicUsize::new(0) }; MOST_IN_FRONT];
/// Long phases being recorded now.
static LONG_RUNNING: AtomicU32 = AtomicU32::new(0);

/// The phases: a key, written once, the moving mean of its microseconds, and
/// whether it ever built ray-tracing structures. Open addressing.
const SLOTS: usize = 256;
const PROBES: usize = 8;
static KEYS: [AtomicU64; SLOTS] = [const { AtomicU64::new(0) }; SLOTS];
static MICROS: [AtomicU32; SLOTS] = [const { AtomicU32::new(0) }; SLOTS];
static BUILDS: [AtomicU8; SLOTS] = [const { AtomicU8::new(0) }; SLOTS];

/// Since the last line: runs of the render phases and their microseconds,
/// phases moved ahead, and batches left alone for want of pages.
static RUNS: AtomicU32 = AtomicU32::new(0);
static RUNS_US: AtomicU64 = AtomicU64::new(0);
static MOVED: AtomicU32 = AtomicU32::new(0);
static SHORT_OF_PAGES: AtomicU32 = AtomicU32::new(0);
/// Pushes that found the queue full.
static FULL: AtomicU32 = AtomicU32::new(0);

/// A phase's key: its function's place in the image and its number. Never 0.
fn key(function: usize, number: u32) -> u64 {
    ((function as u64) << 32) | u64::from(number) | (1 << 63)
}

/// The slot of `key`, made if there is room near its place.
fn slot(key: u64, make: bool) -> Option<usize> {
    let first = (key.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 56) as usize;
    for probe in 0..PROBES {
        let at = (first + probe) % SLOTS;
        match KEYS[at].load(Relaxed) {
            found if found == key => return Some(at),
            0 if make => match KEYS[at].compare_exchange(0, key, Relaxed, Relaxed) {
                Ok(_) => return Some(at),
                Err(found) if found == key => return Some(at),
                Err(_) => {}
            },
            0 => return None,
            _ => {}
        }
    }
    None
}

/// The mean after a run of `micros`: an eighth of the way to it. A stall
/// counts as 50 ms at most.
fn mean(old: u32, micros: u32) -> u32 {
    let micros = micros.min(50_000);
    if old == 0 { micros.max(1) } else { (old * 7 + micros) / 8 }
}

/// What is known of a queued phase.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Queued {
    /// Its mean time; 0: not measured yet, or it waits for another.
    us: u32,
    /// It builds ray-tracing structures, or is not measured yet and may.
    builds: bool,
    /// It was moved to the front before and is still queued.
    kept: bool,
}

/// The order of a batch: into `order`, the places of the phases that go in
/// front, longest first, then every other place as it stood. No more than
/// `room` go there that were not there before. Returns how many are in front.
fn order(queue: &[Queued], room: usize, order: &mut [u8]) -> usize {
    // One that builds may only pass phases that do not: the first builder.
    let first_builder = queue.iter().position(|q| q.builds);
    let mut long = [0u8; PLACES];
    let mut longs = 0;
    for (i, q) in queue.iter().enumerate() {
        if q.us >= LONG_US && (!q.builds || first_builder == Some(i)) {
            long[longs] = i as u8;
            longs += 1;
        }
    }
    long[..longs].sort_unstable_by_key(|&i| (std::cmp::Reverse(queue[i as usize].us), i));
    let mut front = [false; PLACES];
    let (mut filled, mut new) = (0, 0);
    for &i in &long[..longs] {
        let kept = queue[i as usize].kept;
        if kept || new < room {
            new += usize::from(!kept);
            front[i as usize] = true;
            order[filled] = i;
            filled += 1;
        }
    }
    let in_front = filled;
    for i in (0..queue.len()).filter(|&i| !front[i]) {
        order[filled] = i as u8;
        filled += 1;
    }
    in_front
}

/// How many more phases may go in front: the threads woken, less those kept
/// for the rest, less the long phases running or in front already.
fn room(woken: usize, threads: u32, busy: u32) -> usize {
    let most = (woken as u32).min(threads).saturating_sub(KEPT_FOR_THE_REST).min(MOST_IN_FRONT as u32);
    most.saturating_sub(busy) as usize
}

/// Whether too few pages are left for all to start one ahead: under a third
/// of what the title leaves at a frame's start (a fifth of all less four),
/// eight at most.
fn few_pages(left: u32, all: u32) -> bool {
    left < if all == 0 { 8 } else { (all.saturating_sub(4) / 15).min(8) }
}

type OfOne = unsafe extern "system" fn(usize) -> usize;
type Runner = unsafe extern "system" fn(usize, usize, usize) -> u64;

fn title(at: usize) -> usize {
    BASE.load(Relaxed) + at
}

/// A function of the title's that takes one argument.
///
/// # Safety
/// `at` is [`LOCK`], [`UNLOCK`] or [`WAKE`], and `argument` what it takes.
unsafe fn call(at: usize, argument: usize) -> usize {
    // SAFETY: the caller's promise; the image stays mapped.
    unsafe { std::mem::transmute::<usize, OfOne>(title(at))(argument) }
}

fn count(at: usize) -> u32 {
    // SAFETY: a counter in the image's data, four bytes, aligned.
    unsafe { (title(at) as *const u32).read_volatile() }
}

/// Sends the wakes held.
fn send_wakes() {
    let held = WAKES_HELD.swap(0, Relaxed);
    for wake in &WAKES[..held.min(MOST_WAKES)] {
        let event = wake.swap(0, Relaxed);
        if event != 0 {
            // SAFETY: the title's wake with the event it passed to it.
            unsafe { call(WAKE, event) };
        }
    }
}

/// In place of the wake sent at a batch's first phase: held.
unsafe extern "system" fn wake_held(event: usize) -> usize {
    let held = WAKES_HELD.load(Relaxed);
    if !ORDERS.load(Relaxed) || held >= MOST_WAKES {
        // SAFETY: the call this stands for.
        return unsafe { call(WAKE, event) };
    }
    WAKES[held].store(event, Relaxed);
    WAKES_HELD.store(held + 1, Relaxed);
    1
}

/// A phase's key.
///
/// # Safety
/// `phase` is a phase of the title's.
unsafe fn key_of(phase: usize) -> u64 {
    // SAFETY: the caller's promise; a phase is over 0x20 bytes.
    unsafe {
        let function = ((phase + PHASE_FUNCTION) as *const usize).read().wrapping_sub(BASE.load(Relaxed));
        key(function, ((phase + PHASE_NUMBER) as *const u32).read())
    }
}

/// # Safety
/// `task` is a task in the title's queue.
unsafe fn queued(task: usize) -> Queued {
    // SAFETY: a queued task names its phase first.
    unsafe {
        let phase = (task as *const usize).read();
        if phase == 0 {
            return Queued { builds: true, ..Queued::default() };
        }
        let at = slot(key_of(phase), false).filter(|&at| MICROS[at].load(Relaxed) != 0);
        let builds = at.is_none_or(|at| BUILDS[at].load(Relaxed) != 0);
        let waits = ((phase + PHASE_WAITS_FOR) as *const usize).read() != 0;
        let us = if waits { 0 } else { at.map_or(0, |at| MICROS[at].load(Relaxed)) };
        Queued { us, builds, kept: false }
    }
}

/// Puts the batch in the queue in order.
///
/// # Safety
/// The caller holds the title's queue lock.
unsafe fn put_in_order(woken: usize) {
    let (put, taken, held) = (count(PUT) as usize, count(TAKEN) as usize, count(HELD) as usize);
    if !(2..=LONGEST_BATCH).contains(&held) || (taken + held) % PLACES != put % PLACES {
        return;
    }
    if few_pages(count(PAGES_LEFT), count(PAGES)) {
        SHORT_OF_PAGES.fetch_add(1, Relaxed);
        return;
    }
    let ring = title(RING) as *mut usize;
    // SAFETY: a place of the ring, in the image's data, under its lock.
    let place = |i: usize| unsafe { ring.add((taken + 1 + i) % PLACES) };
    let mut tasks = [0usize; PLACES];
    let mut queue = [Queued::default(); PLACES];
    let mut still = [false; MOST_IN_FRONT];
    let mut n = 0;
    while n < held {
        // SAFETY: as above. Up to the mark that ends a batch.
        let task = unsafe { place(n).read() };
        if task == 0 {
            break;
        }
        // SAFETY: a task the title queued and no thread has taken.
        (tasks[n], queue[n]) = (task, unsafe { queued(task) });
        if let Some(front) = IN_FRONT.iter().position(|f| f.load(Relaxed) == task) {
            (queue[n].kept, still[front]) = (true, true);
        }
        n += 1;
    }
    // One no longer queued runs, or has run.
    for (front, still) in IN_FRONT.iter().zip(still) {
        if !still {
            front.store(0, Relaxed);
        }
    }
    let waiting = still.iter().filter(|&&s| s).count() as u32;
    let room = room(woken, THREADS.load(Relaxed), LONG_RUNNING.load(Relaxed) + waiting);
    let mut to = [0u8; PLACES];
    let in_front = order(&queue[..n], room, &mut to[..n]);
    for (at, &from) in to[..in_front].iter().enumerate() {
        // (One that passes none is where the title has it.)
        if !queue[from as usize].kept && (0..from).any(|earlier| !to[..at].contains(&earlier)) {
            if let Some(free) = IN_FRONT.iter().find(|f| f.load(Relaxed) == 0) {
                free.store(tasks[from as usize], Relaxed);
            }
            MOVED.fetch_add(1, Relaxed);
        }
    }
    for (at, &from) in to[..n].iter().enumerate().filter(|&(at, &from)| at != from as usize) {
        // SAFETY: the same places, each given a task that was in one.
        unsafe { place(at).write(tasks[from as usize]) };
    }
}

/// In place of the queue's lock before a batch is ended.
unsafe extern "system" fn lock_and_order(mutex: usize) -> usize {
    // SAFETY: the call this stands for.
    let locked = unsafe { call(LOCK, mutex) };
    let woken = WAKES_HELD.load(Relaxed);
    if woken != 0 {
        // SAFETY: the lock was just taken.
        unsafe { put_in_order(woken) };
    }
    locked
}

/// In place of the lock's release after it.
unsafe extern "system" fn unlock_and_wake(mutex: usize) -> usize {
    // SAFETY: the call this stands for.
    let unlocked = unsafe { call(UNLOCK, mutex) };
    if WAKES_HELD.load(Relaxed) != 0 {
        send_wakes();
    }
    unlocked
}

/// Raises the thread that calls it to [`PRIORITY`], if it is lower. By turns
/// (`LARP_TURNS`) it is given its own back.
fn raise() {
    use windows_sys::Win32::System::Threading::{GetCurrentThread, GetThreadPriority, SetThreadPriority};
    thread_local! {
        /// What the thread had before it was raised.
        static BEFORE: std::cell::Cell<Option<i32>> = const { std::cell::Cell::new(None) };
    }
    let wanted = PRIORITY.load(Relaxed);
    if wanted == 0 {
        return;
    }
    let off = larp_gpu::turns::turning("LARP_RECORD_PRIORITY") == Some(false);
    // SAFETY: this thread's own priority. (A failed read is the largest number.)
    unsafe {
        let now = GetThreadPriority(GetCurrentThread());
        match BEFORE.get() {
            Some(before) if off => {
                SetThreadPriority(GetCurrentThread(), before);
                BEFORE.set(None);
            }
            _ if !off && now < wanted => {
                BEFORE.set(Some(now));
                SetThreadPriority(GetCurrentThread(), wanted);
            }
            _ => {}
        }
    }
}

/// Counts a long phase as running until it is dropped.
struct Long(bool);

impl Drop for Long {
    fn drop(&mut self) {
        if self.0 {
            LONG_RUNNING.fetch_sub(1, Relaxed);
        }
    }
}

/// In place of a recording thread's call that runs the task it took.
unsafe extern "system" fn run_timed(task: usize, context: usize, other: usize) -> u64 {
    raise();
    let ahead = IN_FRONT.iter().any(|f| f.compare_exchange(task, 0, Relaxed, Relaxed).is_ok());
    // SAFETY: the task this thread took from the queue.
    let (at, number) = unsafe {
        let phase = (task as *const usize).read();
        ((phase != 0).then(|| slot(key_of(phase), true)).flatten(), ((task + TASK_NUMBER) as *const u32).read())
    };
    let long = Long(ahead || at.is_some_and(|at| MICROS[at].load(Relaxed) >= LONG_US));
    if long.0 {
        LONG_RUNNING.fetch_add(1, Relaxed);
    }
    let recording = ORDERS.load(Relaxed).then(|| larp_gpu::phaseorder::recording(number, ahead, at.map(|at| &BUILDS[at])));
    let started = Instant::now();
    // SAFETY: the call this stands for, with its arguments.
    let result = unsafe { std::mem::transmute::<usize, Runner>(title(RUN))(task, context, other) };
    drop(recording);
    larp_gpu::turns::recorded(started.elapsed().as_micros() as u64);
    if let Some(at) = at {
        let micros = started.elapsed().as_micros().min(50_000) as u32;
        MICROS[at].store(mean(MICROS[at].load(Relaxed), micros), Relaxed);
    }
    result
}

/// The title begins to run a frame's render phases.
pub(crate) fn before_phases() -> (Instant, Option<u64>) {
    let turn = larp_gpu::turns::run_started();
    if PLACED.load(Relaxed)
        && let Some(on) = larp_gpu::turns::turning("LARP_PHASE_ORDER")
    {
        ORDERS.store(on, Relaxed);
    }
    if ORDERS.load(Relaxed) {
        larp_gpu::phaseorder::run_started();
    }
    (Instant::now(), turn)
}

/// ... and has run them: a wake still held goes out.
pub(crate) fn after_phases((began, turn): (Instant, Option<u64>)) {
    larp_gpu::turns::run_ended(turn);
    if WAKES_HELD.load(Relaxed) != 0 {
        send_wakes();
    }
    if !TIMED.load(Relaxed) {
        return;
    }
    let us = RUNS_US.fetch_add(began.elapsed().as_micros() as u64, Relaxed) + began.elapsed().as_micros() as u64;
    let runs = RUNS.fetch_add(1, Relaxed) + 1;
    if runs < 900 {
        return;
    }
    RUNS.store(0, Relaxed);
    RUNS_US.store(0, Relaxed);
    let per = |n: f64| n / f64::from(runs);
    let longest: Vec<String> = longest().iter().map(|&(number, us)| format!("{number}: {:.1}", f64::from(us) / 1000.0)).collect();
    tracing::info!(
        "render phases: {:.2} ms a frame over {runs} frames; started ahead {:.2} a frame, buffer pass taken again {:.3}, batches \
         left for want of pages {}; the longest by number, ms: {}",
        per(us as f64 / 1000.0),
        per(f64::from(MOVED.swap(0, Relaxed))),
        per(larp_gpu::phaseorder::taken_again() as f64),
        SHORT_OF_PAGES.swap(0, Relaxed),
        longest.join(", ")
    );
}

/// The six longest phases: number and microseconds.
fn longest() -> [(u32, u32); 6] {
    let mut all: Vec<(u32, u32)> = KEYS.iter().zip(&MICROS).map(|(k, us)| (k.load(Relaxed) as u32, us.load(Relaxed))).collect();
    all.sort_unstable_by_key(|&(_, us)| std::cmp::Reverse(us));
    std::array::from_fn(|i| all[i])
}

/// The queue's count once there is room for a push, or [`PLACES`] after
/// `most`: `count` reads it with the lock, `unlock` and `lock` give the lock
/// back and take it again, `pause` waits a turn.
fn room_within(
    count: impl Fn() -> u32,
    unlock: impl Fn(),
    lock: impl Fn(),
    mut pause: impl FnMut(u32),
    most: Duration,
) -> u32 {
    let began = Instant::now();
    let mut turn = 0;
    loop {
        let now = count();
        if now < PLACES as u32 || began.elapsed() >= most {
            return now;
        }
        unlock();
        pause(turn);
        lock();
        turn += 1;
    }
}

/// At a push, with the queue's lock (held): the count the title compares.
extern "system" fn count_with_room(lock: usize) -> u32 {
    let now = count(HELD);
    if now < PLACES as u32 {
        return now;
    }
    let began = Instant::now();
    let after = room_within(
        || count(HELD),
        || {
            // SAFETY: the lock the caller holds.
            unsafe { call(UNLOCK, lock) };
            // Nobody takes a phase from a queue nobody was woken for.
            send_wakes();
        },
        || {
            // SAFETY: the same lock, given back above.
            unsafe { call(LOCK, lock) };
        },
        |turn| {
            if turn < 64 {
                std::thread::yield_now();
            } else {
                std::thread::sleep(Duration::from_millis(1));
            }
        },
        ROOM_WAIT,
    );
    let n = FULL.fetch_add(1, Relaxed) + 1;
    if n <= 4 || n.is_power_of_two() {
        tracing::warn!(
            waited_ms = began.elapsed().as_millis() as u64,
            times = n,
            left_out = after >= PLACES as u32,
            "render phases: the title's queue was full at a push (LARP_PHASE_ROOM)"
        );
    }
    after
}

/// The code called at a read: [`count_with_room`] with the lock, its answer
/// in eax. The read follows a call, after which the title's code holds
/// nothing in a register a call may change.
fn stub(lock_in_rdi: bool) -> Vec<u8> {
    // sub rsp, 28h; mov rcx, rdi | rbx; mov rax, count_with_room; call rax; add rsp, 28h; ret
    let mut s = vec![0x48, 0x83, 0xEC, 0x28, 0x48, 0x89, if lock_in_rdi { 0xF9 } else { 0xD9 }, 0x48, 0xB8];
    s.extend((count_with_room as *const () as u64).to_le_bytes());
    s.extend([0xFF, 0xD0, 0x48, 0x83, 0xC4, 0x28, 0xC3]);
    s
}

/// The five bytes of a `call` at `site` to `target`.
fn call_bytes(site: usize, target: usize) -> [u8; 5] {
    let r = (target.wrapping_sub(site + 5) as u32).to_le_bytes();
    [0xE8, r[0], r[1], r[2], r[3]]
}

/// Compares the three reads with the build's code.
///
/// # Safety
/// `base` is the mapped image of [`BUILD`].
unsafe fn reads_match(base: usize) -> bool {
    READS.iter().all(|r| {
        // SAFETY: code of the image; read only.
        let (set, read) = unsafe {
            (
                std::slice::from_raw_parts((base + r.lock_set) as *const u8, 3),
                std::slice::from_raw_parts((base + r.at) as *const u8, 6 + FULL_TEST.len()),
            )
        };
        set == [0x48, 0x89, if r.lock_in_rdi { 0xF9 } else { 0xD9 }] && read[..6] == r.bytes && read[6..] == FULL_TEST
    })
}

/// Places what the switches ask for in the title at `base`.
///
/// # Safety
/// `base` is the mapped image whose hash is `blake3_hex`, the recording
/// threads' own hooks are in, and no title thread runs yet.
pub unsafe fn install(blake3_hex: &str, base: usize) {
    if !blake3_hex.eq_ignore_ascii_case(BUILD) {
        tracing::warn!("render phases: no order and no room for this build (LARP_PHASE_ORDER, LARP_PHASE_ROOM)");
        return;
    }
    if mode(std::env::var("LARP_PHASE_ROOM").ok().as_deref()) == Mode::Order {
        // SAFETY: the image checked by its hash.
        if unsafe { reads_match(base) } {
            BASE.store(base, Relaxed);
            let mut placed = 0;
            for r in &READS {
                // SAFETY: one whole instruction, compared above, entered only at its first byte.
                match unsafe { larp_loader::call_stub(base + r.at, &r.bytes, &stub(r.lock_in_rdi)) } {
                    Ok(()) => placed += 1,
                    Err(e) => tracing::warn!("render phases: the count at title+{:#x} not replaced: {e}", r.at),
                }
            }
            if placed != 0 {
                tracing::info!(placed, of = READS.len(), "render phases: a full queue waits for room (LARP_PHASE_ROOM)");
            }
        } else {
            tracing::warn!("render phases: the queue's code is not as known; a full queue leaves phases out");
        }
    }

    let mode = order_mode(std::env::var("LARP_PHASE_ORDER").ok().as_deref());
    let priority = std::env::var("LARP_RECORD_PRIORITY").ok().and_then(|v| v.trim().parse::<i32>().ok()).unwrap_or(0).clamp(0, 2);
    if mode == Mode::Off && priority == 0 {
        tracing::info!("render phases: in the title's order (LARP_PHASE_ORDER)");
        return;
    }
    if !crate::subrender::more_threads() {
        tracing::info!("render phases: in the title's order, with its own five recording threads (LARP_SUBRENDER_WORKERS)");
        return;
    }
    if crate::lighting_split::asked() {
        tracing::info!("render phases: in the title's order with the lighting split (LARP_LIGHTING_SPLIT)");
        return;
    }
    BASE.store(base, Relaxed);
    PRIORITY.store(priority, Relaxed);
    THREADS.store(crate::subrender::threads() as u32, Relaxed);
    // SAFETY (every call): a call of the image checked by its hash, compared
    // again with the call it must be; the hook has the signature of what it names.
    let place = |site: usize, target: usize, hook: usize| unsafe { larp_loader::call_site(base + site, &call_bytes(site, target), hook) };
    if let Err(e) = place(RUN_SITE, RUN, run_timed as *const () as usize) {
        tracing::warn!("render phases: their run not hooked: {e}; the title's order stays");
        return;
    }
    TIMED.store(true, Relaxed);
    if priority != 0 {
        tracing::info!(priority, "render phases: the recording threads' priority (LARP_RECORD_PRIORITY)");
    }
    if mode != Mode::Order {
        tracing::info!("render phases: in the title's order, timed (LARP_PHASE_ORDER)");
        return;
    }
    // The wake last: once it is held, all that sends it is there.
    let hooks = [
        (UNLOCK_SITES[0], UNLOCK, unlock_and_wake as *const () as usize),
        (UNLOCK_SITES[1], UNLOCK, unlock_and_wake as *const () as usize),
        (LOCK_SITE, LOCK, lock_and_order as *const () as usize),
        (WAKE_SITE, WAKE, wake_held as *const () as usize),
    ];
    for (site, target, hook) in hooks {
        if let Err(e) = place(site, target, hook) {
            tracing::warn!("render phases: the call at title+{site:#x} not hooked: {e}; the title's order stays");
            return;
        }
    }
    PLACED.store(true, Relaxed);
    ORDERS.store(true, Relaxed);
    tracing::info!("render phases: the longest start first (LARP_PHASE_ORDER=0: the title's order)");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn long(us: u32) -> Queued {
        Queued { us, ..Queued::default() }
    }

    fn ordered(queue: &[Queued], room: usize) -> (Vec<u8>, usize) {
        let mut to = vec![0u8; queue.len()];
        let in_front = order(queue, room, &mut to);
        (to, in_front)
    }

    #[test]
    fn the_switch_reads_on_time_or_off() {
        assert_eq!([None, Some(""), Some("1"), Some(" on ")].map(mode), [Mode::Order; 4]);
        assert_eq!(mode(Some("time")), Mode::Time);
        assert_eq!([Some("0"), Some("off"), Some("x")].map(mode), [Mode::Off; 3]);
        assert_eq!([None, Some(" "), Some("0")].map(order_mode), [Mode::Off; 3]);
        assert_eq!([Some("1"), Some("time")].map(order_mode), [Mode::Order, Mode::Time]);
    }

    #[test]
    fn long_phases_go_first_and_the_rest_keep_their_order() {
        let queue = [300, 9_000, 0, 23_000, 1_199, 1_200, 9_000].map(long);
        assert_eq!(ordered(&queue, 6), (vec![3, 1, 6, 5, 0, 2, 4], 4));
        assert_eq!(ordered(&queue, 2), (vec![3, 1, 0, 2, 4, 5, 6], 2));
        assert_eq!(ordered(&queue, 0), (vec![0, 1, 2, 3, 4, 5, 6], 0));
        assert_eq!(ordered(&[], 6), (vec![], 0));
    }

    #[test]
    fn one_in_front_already_stays_there_and_takes_no_room() {
        let mut queue = [300, 9_000, 23_000, 5_000].map(long);
        queue[3].kept = true;
        assert_eq!(ordered(&queue, 1), (vec![2, 3, 0, 1], 2));
        assert_eq!(ordered(&queue, 0), (vec![3, 0, 1, 2], 1));
    }

    #[test]
    fn builders_keep_their_order() {
        let builder = |us| Queued { us, builds: true, kept: false };
        // The first may pass the others; the second may not pass the first.
        assert_eq!(ordered(&[long(10), builder(2_000), long(3_000), builder(9_000)], 6), (vec![2, 1, 0, 3], 2));
        // One not measured yet counts as a builder and holds the rest.
        assert_eq!(ordered(&[builder(0), builder(9_000), long(3_000)], 6), (vec![2, 0, 1], 1));
    }

    #[test]
    fn two_threads_are_left_to_the_titles_order() {
        assert_eq!((room(6, 6, 0), room(8, 8, 0), room(6, 6, 3), room(6, 6, 9)), (4, 6, 1, 0));
        assert_eq!((room(3, 8, 0), room(16, 6, 0), room(1, 8, 0)), (1, 4, 0));
    }

    #[test]
    fn few_pages_are_a_third_of_the_title_s_fifth() {
        assert!(few_pages(7, 0) && !few_pages(8, 0));
        assert!(few_pages(3, 64) && !few_pages(4, 64));
        assert!(!few_pages(8, 10_000));
    }

    #[test]
    fn a_phases_time_is_a_moving_mean_by_function_and_number() {
        assert_eq!((mean(0, 4_000), mean(0, 0), mean(8_000, 0), mean(8_000, 16_000)), (4_000, 1, 7_000, 9_000));
        let (a, b) = (key(0x1000, 1), key(0x1000, 2));
        assert_eq!(slot(a, false), None);
        let at = slot(a, true).unwrap();
        assert_eq!((slot(a, false), slot(b, false)), (Some(at), None));
    }

    #[test]
    fn the_calls_and_reads_name_what_they_must() {
        assert_eq!(call_bytes(RUN_SITE, RUN), [0xE8, 0x5C, 0, 0, 0]);
        assert_eq!(call_bytes(WAKE_SITE, WAKE), [0xE8, 0xB1, 0x18, 0xC4, 0xFB]);
        assert_eq!(call_bytes(LOCK_SITE, LOCK), [0xE8, 0xFA, 0x7A, 0xAD, 0]);
        for r in &READS {
            let rel = i32::from_le_bytes(r.bytes[2..].try_into().unwrap()) as isize;
            assert_eq!((r.at + 6).wrapping_add_signed(rel), HELD, "{:#x}", r.at);
        }
        assert_eq!(stub(true)[4..7], [0x48, 0x89, 0xF9]);
        assert_eq!(stub(false).len(), 24);
    }

    #[test]
    fn a_full_queue_is_let_go_until_there_is_room() {
        use std::cell::Cell;
        let (queued, held) = (Cell::new(128), Cell::new(true));
        let count = || {
            assert!(held.get());
            queued.get()
        };
        let pause = |turn| {
            assert!(!held.get());
            if turn == 2 {
                queued.set(127);
            }
        };
        assert_eq!(room_within(count, || held.set(false), || held.set(true), pause, Duration::from_secs(60)), 127);
        assert!(held.get());
        assert_eq!(room_within(|| 128, || {}, || {}, |_| {}, Duration::ZERO), 128);
    }
}
