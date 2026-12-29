//! The title's lighting phase recorded in three parts at the same time
//! (`LARP_LIGHTING_SPLIT=1`, off by default).
//!
//! The lighting is the longest of the phases the recording threads take, and
//! one thread records all of it, so a frame's recording ends no sooner than
//! that thread does. The phase's function is cut at two places that no branch
//! crosses:
//!
//! - the first part runs from the start to marker 0x48, as in the whole phase;
//! - the second from marker 0x49 (the reflections' light) to 0x4B;
//! - the third from the bind of shared table 1 before marker 0x4E to the end.
//!
//! At the start of `frame_run_render_phases` two phases of ours go into the
//! title's list right behind the lighting. The title gives each a command list
//! of its own and submits them in the list's order, so the card's order is
//! that of the whole phase. Each part runs the function's own opening and
//! ending; between them it goes to its first instruction and leaves at its cut.
//!
//! What one thread kept from part to part is given to each:
//!
//! - the phase's viewport, which its draws change, is copied for each part;
//! - the thread's lighting state and the constants the first part sets are set
//!   again; the mirror's filter constants are the first part's own bytes;
//! - what an earlier part left bound on its context ([`Left`]): a table that
//!   reads a name its part never bound is filled with the earlier part's view.
//!   Until that part has ended the later one waits for it, but only for names
//!   the earlier part is known to change.
//!
//! Three shared tables only the lighting fills are filled by the part that
//! does so in the whole phase ([`before_first_bind`]).
//!
//! The recording threads take tasks in the list's order, so a part only ever
//! waits for one that a thread has started already, and the first part waits
//! for none: no wait can close a circle. A wait has a limit all the same; one
//! that meets it, or a view that cannot be handed on, leaves the lighting
//! whole for a while.
//!
//! `LARP_LIGHTING_SPLIT=time` leaves the phase whole and logs how long it
//! takes, to compare with the parts' times.
//!
//! Only with more recording threads than the build's five
//! (`crate::subrender`): there the title's async compute is off, so a phase
//! has one context, and there is a thread for the parts.

use std::cell::{Cell, RefCell, UnsafeCell};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentThreadStackLimits};

/// The build whose image every offset below is of.
const BUILD: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";

/// The lighting phase's function as the phases name it (a jump to the body),
/// the body, and its ending.
const PHASE: usize = 0x15B_4AA0;
const BODY: usize = 0x15B_4AB0;
const EPILOG: usize = 0x15B_6D84;
/// The first instructions of the second and of the third part.
const SECOND_START: usize = 0x15B_5C3C;
const THIRD_START: usize = 0x15B_63AB;
/// The lighting's phase number.
const PHASE_ID: u32 = 1;

/// A direct call of the title that a hook takes over.
#[derive(Clone, Copy)]
struct Site {
    at: usize,
    bytes: [u8; 5],
}

impl Site {
    /// The offset of the function the call names.
    const fn target(&self) -> usize {
        let rel = i32::from_le_bytes([self.bytes[1], self.bytes[2], self.bytes[3], self.bytes[4]]);
        (self.at + 5).wrapping_add_signed(rel as isize)
    }
}

/// A recording thread's call of the function that runs one task.
const RUN_TASK: Site = Site { at: 0x43C_430F, bytes: [0xE8, 0x5C, 0x00, 0x00, 0x00] };
/// The setter of the phase's viewport.
const VIEWPORT: Site = Site { at: 0x15B_4B3A, bytes: [0xE8, 0xA1, 0xF3, 0xA4, 0x03] };
/// Marker 0x3F, the end of the opening.
const MARKER_3F: Site = Site { at: 0x15B_4B71, bytes: [0xE8, 0xDA, 0x4E, 0xDB, 0xFE] };
/// Marker 0x47: the first part has written what the others read.
const MARKER_47: Site = Site { at: 0x15B_58AE, bytes: [0xE8, 0x9D, 0x41, 0xDB, 0xFE] };
/// Marker 0x49, the first part's cut.
const MARKER_49: Site = Site { at: 0x15B_5C66, bytes: [0xE8, 0xE5, 0x3D, 0xDB, 0xFE] };
/// The mirror's resolve in the second part.
const MIRROR_RESOLVE: Site = Site { at: 0x15B_6207, bytes: [0xE8, 0x04, 0x23, 0xCE, 0x01] };
/// The light of the reflections in the second part.
const REFLECTIONS: Site = Site { at: 0x15B_62EB, bytes: [0xE8, 0x30, 0x40, 0xFE, 0x01] };
/// The bind of shared table 1, the second part's cut and the third's start.
const BIND_TABLE_1: Site = Site { at: 0x15B_63B4, bytes: [0xE8, 0x27, 0xBF, 0xD1, 0x03] };
/// The upload of the mirror's filter constants, in the first part.
const MIRROR_CONSTANTS: Site = Site { at: 0x25E_852E, bytes: [0xE8, 0x2D, 0x4F, 0x85, 0x02] };

/// `(manager, phase)`: puts a finished phase into the title's free list.
const RELEASE_PHASE: usize = 0x4EA_5B20;
const RELEASE_PHASE_ENTRY: [u8; 7] = [0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x20];
/// `(context, table object)`: fills a global block's shared table.
const SHARED_FILL: usize = 0x4FD_29E0;
const SHARED_FILL_ENTRY: [u8; 6] = [0x41, 0x57, 0x41, 0x56, 0x41, 0x54];

/// `(context, id, data)`: tells a context that global constants changed.
const NOTIFY_CONSTANTS: usize = 0x4DA_8E20;
/// `(context)`: binds the G-buffer's views.
const BIND_GBUFFERS: usize = 0x50D_0D10;
/// Binds the depth view and the constants all the lighting's passes read.
const BIND_INPUTS: [usize; 4] = [0x50C_CB70, 0x1D_9C50, 0x1D_9CF0, 0x357_4440];
/// Two blocks of constants bound for the whole phase: (its id, the block).
const STATIC_CONSTANTS: [(usize, usize); 2] = [(0x876_A790, 0x876_A750), (0x876_F2E0, 0x876_F2A0)];
/// `(mode: u32)`: the thread's draw mode; 3 in the lighting.
const SET_DRAW_MODE: usize = 0x4ED_7E40;
/// `(scale: f32)`: the sun's constants; 1.0 in the lighting.
const SET_SUN: usize = 0x50C_C340;
/// `(scale: u32)`: 1 is set ahead of the second part.
const SET_SCALE: usize = 0x533_8CA0;
/// The light's constants, and those that follow the clock.
const SET_LIGHT: [usize; 2] = [0x533_8C90, 0x118_1300];

/// `(context, 0)`: binds the mirror's written view.
const MIRROR_VIEW: usize = 0x202_E7D0;
const MIRROR_FLAGS_ID: usize = 0x765_8A00;
const MIRROR_FLAGS: usize = 0x765_8974;
const MIRROR_BLEND_ID: usize = 0x765_8A02;
/// `() -> *const [f32; 5]`: the taps of the mirror's filter.
const MIRROR_TAPS: usize = 0x25E_85C0;
/// `() -> f32`: the time constant of the mirror's filter.
const MIRROR_TAU: usize = 0x25E_6980;
/// The title's `expf`, and the frame's time step.
const EXPF: usize = 0x5F4_0780;
const TIME_STEP: usize = 0xA94_3794;

/// Offsets in a thread's TLS block: its context, and its current phase.
const THREAD_CONTEXT: usize = 0x12A8;
const THREAD_PHASE: usize = 0x10E8;

/// Offsets in a context: what is bound by name (views, written views,
/// constants, one pointer each), and the sizes of data bound but not uploaded
/// yet (two bytes a name, for views and for constants).
const VIEWS: usize = 0x40;
const WRITTEN_VIEWS: usize = 0x39C0;
const CONSTANTS: usize = 0x5540;
const VIEW_SIZES: usize = 0x6200;
const CONSTANT_SIZES: usize = 0x70C0;
/// The bits that say which of a context's tables are out of date.
const DIRTY: usize = 0x20;
/// Where a context's binding block is, which a table fill is given.
const BINDING_BLOCK: usize = 0x1_2780;
/// More than a context's length.
const CONTEXT_SIZE: usize = 0x4_8000;

const FIRST_WRITTEN: usize = (WRITTEN_VIEWS - VIEWS) / 8;
const FIRST_CONSTANTS: usize = (CONSTANTS - VIEWS) / 8;
const NAMES: usize = (VIEW_SIZES - VIEWS) / 8;
const CONSTANT_SLOTS: usize = NAMES - FIRST_CONSTANTS;

/// The title's viewport object.
const VIEWPORT_SIZE: usize = 0x730;

/// The longest a part waits before it goes on without what it waits for: for a
/// part no thread has started, and for one that runs, which a pipeline still
/// being built can hold up.
const WAIT_UNSTARTED: Duration = Duration::from_secs(2);
const WAIT_STARTED: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
enum Part {
    First = 1,
    Second = 2,
    Third = 3,
}

static BASE: AtomicUsize = AtomicUsize::new(0);
/// Every hook is placed: the lighting may be split.
static PLACED: AtomicBool = AtomicBool::new(false);
static RELEASE_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static SHARED_FILL_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
/// Where the assembly below goes on when no part leaves there.
static MARKER_TARGET: AtomicUsize = AtomicUsize::new(0);
static VIEWPORT_TARGET: AtomicUsize = AtomicUsize::new(0);
static TABLE_1_TARGET: AtomicUsize = AtomicUsize::new(0);
static AFTER_3F: AtomicUsize = AtomicUsize::new(0);
static AFTER_49: AtomicUsize = AtomicUsize::new(0);
static AFTER_TABLE_1: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    /// The part this thread records.
    static HERE: Cell<Option<Part>> = const { Cell::new(None) };
    /// This part's own code has begun and not ended: names it has not bound
    /// hold [`untouched`].
    static MARKED: Cell<bool> = const { Cell::new(false) };
    /// The names given an earlier part's view, and that view.
    static GIVEN: RefCell<Vec<(usize, usize)>> = const { RefCell::new(Vec::new()) };
    /// The global block whose first bind this part is in, or was in last.
    static BLOCK: Cell<usize> = const { Cell::new(usize::MAX) };
    /// How long this part has waited, in microseconds.
    static WAITED_US: Cell<u64> = const { Cell::new(0) };
}

fn base() -> usize {
    BASE.load(Ordering::Relaxed)
}

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn thread_block() -> usize {
    larp_loader::title_tls_block().expect("a thread of the title's has its TLS block")
}

/// The context this thread records into; 0 without one.
fn context() -> usize {
    // SAFETY: a field of the title's TLS block, on a thread of the title's.
    unsafe { ((thread_block() + THREAD_CONTEXT) as *const usize).read() }
}

// ---------------------------------------------------------------------------
// What the parts tell each other.

/// The first part is past marker 0x47, or has ended.
const PAST_47: u8 = 1 << 0;
/// The first part has bound the block, or is past where it does.
const BOUND_2E: u8 = 1 << 1;
const BOUND_04: u8 = 1 << 2;
/// What the part leaves bound can be read ([`Cut`]), or it has ended.
const FIRST_LEFT: u8 = 1 << 3;
const SECOND_LEFT: u8 = 1 << 4;
/// A thread has started the part.
const FIRST_BEGAN: u8 = 1 << 5;
const SECOND_BEGAN: u8 = 1 << 6;

struct Marks {
    state: Mutex<u8>,
    /// `state` as last written, to be read without the lock.
    seen: AtomicU8,
    moved: Condvar,
}

impl Marks {
    const fn new() -> Self {
        Self { state: Mutex::new(u8::MAX), seen: AtomicU8::new(u8::MAX), moved: Condvar::new() }
    }

    /// A new set of parts: none has said anything.
    fn clear(&self) {
        *locked(&self.state) = 0;
        self.seen.store(0, Ordering::Release);
    }

    fn set(&self, marks: u8) {
        if self.has_all(marks) {
            return;
        }
        let mut state = locked(&self.state);
        *state |= marks;
        self.seen.store(*state, Ordering::Release);
        drop(state);
        self.moved.notify_all();
    }

    fn has_all(&self, marks: u8) -> bool {
        self.seen.load(Ordering::Acquire) & marks == marks
    }

    fn has_any(&self, marks: u8) -> bool {
        self.seen.load(Ordering::Acquire) & marks != 0
    }

    /// Waits for any of `marks`; false if the limit ran out first: `started`
    /// once any of `began` is set, else `unstarted`.
    fn wait(&self, marks: u8, began: u8, unstarted: Duration, started: Duration) -> bool {
        let since = Instant::now();
        let mut state = locked(&self.state);
        while *state & marks == 0 {
            let most = if *state & began != 0 { started } else { unstarted };
            let left = most.saturating_sub(since.elapsed());
            if left.is_zero() {
                return false;
            }
            state = self.moved.wait_timeout(state, left).unwrap_or_else(|e| e.into_inner()).0;
        }
        true
    }
}

static MARKS: Marks = Marks::new();

/// Waits, on a later part's thread, until an earlier one has set any of
/// `marks`.
fn wait_for(marks: u8, what: &str) -> bool {
    if MARKS.has_any(marks) {
        return true;
    }
    let start = Instant::now();
    let began = if marks & SECOND_LEFT != 0 { SECOND_BEGAN } else { FIRST_BEGAN };
    let in_time = MARKS.wait(marks, began, WAIT_UNSTARTED, WAIT_STARTED);
    WAITED_US.set(WAITED_US.get() + start.elapsed().as_micros() as u64);
    if !in_time {
        stay_whole(&format!("a part went on without {what} after {:.1} s", start.elapsed().as_secs_f32()));
    }
    in_time
}

/// The frames the lighting stays whole from now, and how often that was asked.
static WHOLE_FOR: AtomicU32 = AtomicU32::new(0);
static WHOLE_ASKED: AtomicU32 = AtomicU32::new(0);

/// How many frames the `n`th reason (from 0) to leave the lighting whole does
/// so for: twice as many each time, then all that are left.
fn whole_for(n: u32) -> u32 {
    if n < 8 { 600 << n } else { u32::MAX }
}

/// Leaves the lighting whole for a while: something a part needs could not be
/// had, so a frame may show it.
#[cold]
fn stay_whole(why: &str) {
    if WHOLE_FOR.load(Ordering::Acquire) != 0 {
        return;
    }
    let n = WHOLE_ASKED.fetch_add(1, Ordering::Relaxed);
    let frames = whole_for(n);
    WHOLE_FOR.store(frames, Ordering::Release);
    if frames == u32::MAX {
        tracing::warn!("lighting split: {why}; the lighting stays whole for this run");
    } else {
        tracing::warn!("lighting split: {why}; the lighting stays whole for {frames} frames");
    }
}

/// Counts a frame down; true if the lighting is left whole in it.
fn whole_now() -> bool {
    let left = WHOLE_FOR.load(Ordering::Acquire);
    if left != 0 && left != u32::MAX {
        WHOLE_FOR.store(left - 1, Ordering::Release);
    }
    left != 0
}

// ---------------------------------------------------------------------------
// The two phases of ours in the title's list.

/// A phase as the title's list holds it: what it waits for, its function,
/// the function's two arguments, its number and a list of ours to leave empty.
#[repr(C, align(64))]
struct Phase {
    waits: usize,
    function: usize,
    this: usize,
    argument: u32,
    id: u32,
    rest: [usize; 4],
}

#[repr(transparent)]
struct OwnPhase(UnsafeCell<Phase>);

// SAFETY: written on the render thread only, and only while no part of the
// last set is in flight (`IN_FLIGHT`); the recording threads read it.
unsafe impl Sync for OwnPhase {}

impl OwnPhase {
    const fn new() -> Self {
        Self(UnsafeCell::new(Phase { waits: 0, function: 0, this: 0, argument: 0, id: PHASE_ID, rest: [0; 4] }))
    }

    fn at(&self) -> usize {
        self.0.get() as usize
    }
}

static SECOND: OwnPhase = OwnPhase::new();
static THIRD: OwnPhase = OwnPhase::new();

/// The title's phase that is the first part this frame, until a thread takes it.
static SOURCE: AtomicUsize = AtomicUsize::new(0);
/// The parts of the last set that have not ended, a bit each.
static IN_FLIGHT: AtomicU32 = AtomicU32::new(0);
/// The number of the set in flight.
static SET: AtomicU64 = AtomicU64::new(0);

const ALL_PARTS: u32 = part_bit(Part::First) | part_bit(Part::Second) | part_bit(Part::Third);

const fn part_bit(part: Part) -> u32 {
    1 << part as u32
}

/// The title's ring of phases to run, in the object `frame_run_render_phases`
/// is given: 128 pointers, the place last written, the place last read and
/// the count.
const RING: usize = 0x50;
const RING_LEN: usize = 128;
const RING_WRITE: usize = 0x450;
const RING_READ: usize = 0x454;
const RING_COUNT: usize = 0x458;
/// A word per phase number: [`ON_RENDER_THREAD`] or a recording thread's.
const RING_THREADS: usize = 0x530;
const ON_RENDER_THREAD: u32 = 0x8000_0000;

/// Puts `added` behind entry `k` (from the one read next) of a ring that holds
/// `count` entries, the later ones moved on.
fn insert_after(ring: &mut [usize; RING_LEN], read: usize, count: usize, k: usize, added: &[usize]) {
    let place = |j: usize| (read + 1 + j) % RING_LEN;
    for j in (k + 1..count).rev() {
        ring[place(j + added.len())] = ring[place(j)];
    }
    for (i, &phase) in added.iter().enumerate() {
        ring[place(k + 1 + i)] = phase;
    }
}

/// At the start of `frame_run_render_phases(list)`, on the render thread:
/// puts the second and the third part behind the lighting.
pub fn before_phases(list: usize) {
    if !PLACED.load(Ordering::Acquire) || list == 0 || whole_now() {
        return;
    }
    let base = base();
    // SAFETY: the title's list object, which only this thread changes and
    // which it is about to run; the phases in it are live.
    unsafe {
        let ring = &mut *((list + RING) as *mut [usize; RING_LEN]);
        let write = (list + RING_WRITE) as *mut u32;
        let count = (list + RING_COUNT) as *mut u32;
        let read = ((list + RING_READ) as *const u32).read() as usize;
        let n = count.read() as usize;
        let threads = ((list + RING_THREADS) as *const usize).read();
        if !(2..RING_LEN - 8).contains(&n)
            || read >= RING_LEN
            || (read + n) % RING_LEN != write.read() as usize
            || threads == 0
            || ((threads + PHASE_ID as usize * 4) as *const u32).read() == ON_RENDER_THREAD
        {
            return;
        }
        let Some(k) = (0..n).find(|&j| {
            let phase = ring[(read + 1 + j) % RING_LEN] as *const Phase;
            !phase.is_null() && (*phase).waits == 0 && (*phase).function == base + PHASE && (*phase).id == PHASE_ID
        }) else {
            return;
        };
        if IN_FLIGHT.compare_exchange(0, ALL_PARTS, Ordering::AcqRel, Ordering::Acquire).is_err() {
            static SKIPPED: AtomicU64 = AtomicU64::new(0);
            let skipped = SKIPPED.fetch_add(1, Ordering::Relaxed) + 1;
            if skipped.is_power_of_two() {
                tracing::warn!("lighting split: the parts of the frame before still run; {skipped} frames left whole so far");
            }
            return;
        }
        let source = ring[(read + 1 + k) % RING_LEN];
        let (this, argument) = {
            let phase = source as *const Phase;
            ((*phase).this, (*phase).argument)
        };
        SET.fetch_add(1, Ordering::AcqRel);
        MARKS.clear();
        for cut in &CUTS {
            locked(cut).trusted.fill(0);
        }
        for (own, function) in [(&SECOND, second_part as *const () as usize), (&THIRD, third_part as *const () as usize)] {
            own.0.get().write(Phase { waits: 0, function, this, argument, id: PHASE_ID, rest: [0; 4] });
        }
        SOURCE.store(source, Ordering::Release);
        insert_after(ring, read, n, k, &[SECOND.at(), THIRD.at()]);
        write.write(((read + n + 2) % RING_LEN) as u32);
        count.write((n + 2) as u32);
    }
}

fn run_body(this: usize, argument: u32) -> u64 {
    // SAFETY: the lighting's body, with the arguments its phase has.
    let body: extern "system" fn(usize, u32) -> u64 = unsafe { std::mem::transmute(base() + BODY) };
    body(this, argument)
}

static STARTED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

// The two do the same; each counts for itself, so the linker keeps them apart.
#[inline(never)]
extern "system" fn second_part(this: usize, argument: u32) -> u64 {
    STARTED[0].fetch_add(1, Ordering::Relaxed);
    run_body(this, argument)
}

#[inline(never)]
extern "system" fn third_part(this: usize, argument: u32) -> u64 {
    STARTED[1].fetch_add(1, Ordering::Relaxed);
    let result = run_body(this, argument);
    // It has no cut: its own code ends with the function.
    own_code_ends(Part::Third);
    result
}

/// In place of the title's release of a finished phase: ours stay out of its
/// free list.
extern "system" fn release_phase(manager: usize, phase: usize) -> u64 {
    if phase == SECOND.at() || phase == THIRD.at() {
        // SAFETY: what the function does besides, on a thread of the title's.
        unsafe { ((thread_block() + THREAD_PHASE) as *mut usize).write(0) };
        return 0;
    }
    // SAFETY: the function as it was.
    let original: extern "system" fn(usize, usize) -> u64 = unsafe { std::mem::transmute(RELEASE_ORIGINAL.load(Ordering::Acquire)) };
    original(manager, phase)
}

/// What a recording thread is about to run.
#[derive(Clone, Copy)]
enum Task {
    Other,
    Whole,
    Part(Part),
}

fn task_of(phase: usize) -> Task {
    if phase == SECOND.at() {
        Task::Part(Part::Second)
    } else if phase == THIRD.at() {
        Task::Part(Part::Third)
    } else if phase == 0 {
        Task::Other
    } else if SOURCE.load(Ordering::Acquire) == phase
        && SOURCE.compare_exchange(phase, 0, Ordering::AcqRel, Ordering::Acquire).is_ok()
    {
        Task::Part(Part::First)
    } else {
        // SAFETY: the task's phase, live until the task has run.
        let function = unsafe { (*(phase as *const Phase)).function };
        if function == base() + PHASE { Task::Whole } else { Task::Other }
    }
}

/// Ends a part however its task ends: nothing waits for it any more, and the
/// next frame may write what the parts share.
struct Ending(Part);

impl Drop for Ending {
    fn drop(&mut self) {
        match self.0 {
            Part::First => MARKS.set(PAST_47 | BOUND_2E | BOUND_04 | FIRST_LEFT),
            Part::Second => MARKS.set(SECOND_LEFT),
            Part::Third => {}
        }
        MARKED.set(false);
        HERE.set(None);
        // The last thing: what follows belongs to the next set.
        IN_FLIGHT.fetch_and(!part_bit(self.0), Ordering::Release);
    }
}

/// In place of a recording thread's call of the function that runs a task.
extern "system" fn run_task(task: usize, context: usize, async_context: usize) -> u64 {
    // SAFETY: the function the call names.
    let run: extern "system" fn(usize, usize, usize) -> u64 = unsafe { std::mem::transmute(base() + RUN_TASK.target()) };
    // SAFETY: a task's first word is its phase.
    let kind = if task == 0 { Task::Other } else { task_of(unsafe { (task as *const usize).read() }) };
    match kind {
        Task::Other => run(task, context, async_context),
        Task::Whole => {
            let start = Instant::now();
            let result = run(task, context, async_context);
            WHOLE_TIME.add(start.elapsed().as_micros() as u64, 0);
            tell_times();
            result
        }
        Task::Part(part) => {
            let ending = Ending(part);
            HERE.set(Some(part));
            WAITED_US.set(0);
            match part {
                Part::First => MARKS.set(FIRST_BEGAN),
                Part::Second => MARKS.set(SECOND_BEGAN),
                Part::Third => {}
            }
            let start = Instant::now();
            let result = run(task, context, async_context);
            PART_TIMES[part as usize - 1].add(start.elapsed().as_micros() as u64, WAITED_US.get());
            if part == Part::First {
                tell_times();
            }
            drop(ending);
            result
        }
    }
}

// ---------------------------------------------------------------------------
// Times, for the log.

struct Time {
    runs: AtomicU64,
    took_us: AtomicU64,
    waited_us: AtomicU64,
}

impl Time {
    const fn new() -> Self {
        Self { runs: AtomicU64::new(0), took_us: AtomicU64::new(0), waited_us: AtomicU64::new(0) }
    }

    fn add(&self, took: u64, waited: u64) {
        self.took_us.fetch_add(took, Ordering::Relaxed);
        self.waited_us.fetch_add(waited, Ordering::Relaxed);
        self.runs.fetch_add(1, Ordering::Relaxed);
    }

    /// Runs, and per run the milliseconds taken and those of them waited,
    /// since the last call.
    fn take(&self) -> (u64, f64, f64) {
        let runs = self.runs.swap(0, Ordering::Relaxed);
        let each = |c: &AtomicU64| c.swap(0, Ordering::Relaxed) as f64 / 1000.0 / runs.max(1) as f64;
        (runs, each(&self.took_us), each(&self.waited_us))
    }
}

static WHOLE_TIME: Time = Time::new();
static PART_TIMES: [Time; 3] = [const { Time::new() }; 3];
/// Names filled from an earlier part's view, since the last line.
static TAKEN_OVER: AtomicU64 = AtomicU64::new(0);

/// One line for every 1,800 frames of lighting.
fn tell_times() {
    const FRAMES: u64 = 1800;
    static SEEN: AtomicU64 = AtomicU64::new(0);
    if (SEEN.fetch_add(1, Ordering::Relaxed) + 1) % FRAMES != 0 {
        return;
    }
    let (whole, whole_ms, _) = WHOLE_TIME.take();
    let [(split, first, _), (_, second, second_waited), (_, third, third_waited)] = PART_TIMES.each_ref().map(Time::take);
    let taken = TAKEN_OVER.swap(0, Ordering::Relaxed);
    tracing::info!(
        "lighting recorded: {split} frames in three parts of {first:.2}, {second:.2} (waited {second_waited:.2}) and \
         {third:.2} ms (waited {third_waited:.2}), {taken} views taken over from an earlier part; {whole} frames whole, \
         {whole_ms:.2} ms"
    );
}

// ---------------------------------------------------------------------------
// What a part leaves bound, for the parts after it.

/// The object a name holds while its part has not bound it: views and
/// constants that read as none. The title compares such a pointer when it
/// binds, and reads through it only when it fills a table, before which every
/// such name of the table is given a value ([`give`]).
struct Untouched([Option<&'static [u64; 4]>; 8]);

/// Where an object of the title's has the pointer to its descriptor: a view
/// (written or not), and constants.
const VIEW_DESCRIPTOR: usize = 0x18 / 8;
const CONSTANTS_DESCRIPTOR: usize = 0x38 / 8;

static UNTOUCHED: Untouched = {
    static NONE: [u64; 4] = [0; 4];
    let mut words = [None; 8];
    words[VIEW_DESCRIPTOR] = Some(&NONE);
    words[CONSTANTS_DESCRIPTOR] = Some(&NONE);
    Untouched(words)
};

fn untouched() -> usize {
    UNTOUCHED.0.as_ptr() as usize
}

/// Where the size of data bound to `name` is in a context; written views have
/// none.
fn size_at(name: usize) -> Option<usize> {
    if name < FIRST_WRITTEN {
        Some(VIEW_SIZES + name * 2)
    } else if name < FIRST_CONSTANTS {
        None
    } else {
        Some(CONSTANT_SIZES + (name - FIRST_CONSTANTS) * 2)
    }
}

fn descriptor_at(name: usize) -> usize {
    if name < FIRST_CONSTANTS { VIEW_DESCRIPTOR } else { CONSTANTS_DESCRIPTOR }
}

fn name_says(name: usize) -> String {
    if name < FIRST_WRITTEN {
        format!("view {name:#x}")
    } else if name < FIRST_CONSTANTS {
        format!("written view {:#x}", name - FIRST_WRITTEN)
    } else {
        format!("constants {:#x}", name - FIRST_CONSTANTS)
    }
}

/// Copies title memory; false if a page of it cannot be read.
fn read_into(at: usize, out: &mut [u8]) -> bool {
    let mut done = 0;
    // SAFETY: the destination is `out`; the kernel checks the source.
    unsafe { ReadProcessMemory(GetCurrentProcess(), at as *const _, out.as_mut_ptr().cast(), out.len(), &mut done) != 0 && done == out.len() }
}

fn read_words<const N: usize>(at: usize) -> Option<[usize; N]> {
    let mut words = [0usize; N];
    // SAFETY: the array's own bytes; every value of them is a number.
    let bytes = unsafe { std::slice::from_raw_parts_mut(words.as_mut_ptr().cast::<u8>(), N * 8) };
    read_into(at, bytes).then_some(words)
}

/// An object copied with its descriptor.
struct Copied {
    object: [usize; 8],
    descriptor: [usize; 4],
}

/// What a part left bound: per name the pointer, and the size where it is data
/// not uploaded yet. Data, and objects that lie in the part's context or on
/// its stack, are copied, for the next task of that thread writes over them.
struct Left {
    names: Box<[usize]>,
    sizes: Box<[u16]>,
    copies: Vec<Copied>,
    data: Vec<u8>,
}

impl Left {
    const DATA_MOST: usize = 512 << 10;

    /// The vectors never grow past what they get here: their elements are
    /// pointed to.
    fn new() -> Self {
        Self {
            names: vec![0; NAMES].into_boxed_slice(),
            sizes: vec![0; NAMES].into_boxed_slice(),
            copies: Vec::with_capacity(NAMES),
            data: Vec::with_capacity(Self::DATA_MOST),
        }
    }

    /// # Safety
    /// `context` is the calling thread's.
    unsafe fn read(&mut self, context: usize) {
        self.copies.clear();
        self.data.clear();
        self.sizes.fill(0);
        // SAFETY: the context's array of names.
        unsafe { std::ptr::copy_nonoverlapping((context + VIEWS) as *const usize, self.names.as_mut_ptr(), NAMES) };
        let (mut low, mut high) = (0, 0);
        // SAFETY: two locals to write to.
        unsafe { GetCurrentThreadStackLimits(&mut low, &mut high) };
        for name in 0..NAMES {
            let at = self.names[name];
            if at == 0 || at == untouched() {
                continue;
            }
            // SAFETY: a size of the context's.
            let size = size_at(name).map_or(0, |of| unsafe { ((context + of) as *const u16).read() });
            if size != 0 {
                self.sizes[name] = size;
                self.names[name] = self.copy_data(at, usize::from(size));
            } else if at.wrapping_sub(context) < CONTEXT_SIZE || (low..high).contains(&at) {
                self.names[name] = self.copy_object(at, descriptor_at(name));
            }
        }
    }

    /// The copy's address; 0 if it cannot be had.
    fn copy_data(&mut self, at: usize, size: usize) -> usize {
        let from = self.data.len().next_multiple_of(16);
        if from + size > Self::DATA_MOST {
            return 0;
        }
        self.data.resize(from + size, 0);
        if read_into(at, &mut self.data[from..]) { self.data[from..].as_ptr() as usize } else { 0 }
    }

    fn copy_object(&mut self, at: usize, descriptor_at: usize) -> usize {
        let Some(object) = read_words::<8>(at) else { return 0 };
        let Some(descriptor) = read_words::<4>(object[descriptor_at]) else { return 0 };
        if self.copies.len() == self.copies.capacity() {
            return 0;
        }
        self.copies.push(Copied { object, descriptor });
        let copy = self.copies.last_mut().expect("just pushed");
        copy.object[descriptor_at] = copy.descriptor.as_ptr() as usize;
        copy.object.as_ptr() as usize
    }
}

const WORDS: usize = NAMES.div_ceil(64);

/// The end of a part's own code: what it left, and what is known of it.
struct Cut {
    /// The set `left` is of.
    set: u64,
    left: Option<Left>,
    /// The names the part has ever changed in this run.
    ever: [u64; WORDS],
    /// Names a later part took this part to leave alone, this frame.
    trusted: [u64; WORDS],
}

impl Cut {
    const fn new() -> Self {
        Self { set: 0, left: None, ever: [0; WORDS], trusted: [0; WORDS] }
    }

    /// Reads what `context` holds; `before` is what a name the part has not
    /// changed holds. The first name a later part wrongly trusted, if any.
    ///
    /// # Safety
    /// As [`Left::read`].
    unsafe fn keep(&mut self, context: usize, set: u64, before: usize) -> Option<usize> {
        let left = self.left.get_or_insert_with(Left::new);
        // SAFETY: the caller's promise.
        unsafe { left.read(context) };
        let mut wrong = None;
        for (word, names) in left.names.chunks(64).enumerate() {
            let changed = names.iter().enumerate().fold(0u64, |bits, (k, &at)| bits | u64::from(at != before) << k);
            let new = changed & !self.ever[word];
            self.ever[word] |= new;
            let missed = new & self.trusted[word];
            if missed != 0 {
                wrong.get_or_insert(word * 64 + missed.trailing_zeros() as usize);
            }
        }
        self.set = set;
        wrong
    }

    /// Whether the part, which has not ended, is known not to change `name`.
    /// The first time a name is asked for it is not: that waits, once.
    fn leaves_alone(&mut self, name: usize) -> bool {
        let (word, bit) = (name / 64, 1 << (name % 64));
        if self.ever[word] & bit != 0 {
            return false;
        }
        self.trusted[word] |= bit;
        true
    }
}

static CUTS: [Mutex<Cut>; 2] = [const { Mutex::new(Cut::new()) }; 2];

/// The shared tables, a bit a block, that a later part has filled without a
/// name an earlier part (by its number from 0) was still to bind. No part may
/// wait inside a fill, so the next frames wait ahead of it ([`before_first_bind`]).
static AFTER_EARLIER: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// The mark of an earlier part's cut.
const LEFT_MARKS: [u8; 2] = [FIRST_LEFT, SECOND_LEFT];

/// The names each later part has asked an earlier one for.
static ASKED: [[AtomicU64; WORDS]; 2] = [const { [const { AtomicU64::new(0) }; WORDS] }; 2];

/// What a name's earlier parts left there.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Found {
    Nothing,
    Bound { at: usize, size: u16 },
    /// It was bound, and what it held could not be copied.
    Lost,
}

/// `name` as the parts before the later one left it, the nearest first.
/// `ready(earlier)` says whether that part's cut can be read; `None`, that the
/// part is known not to change the name.
fn find(cuts: &[Mutex<Cut>], name: usize, set: u64, mut ready: impl FnMut(usize) -> Option<bool>) -> Found {
    for earlier in (0..cuts.len()).rev() {
        match ready(earlier) {
            None => continue,
            Some(false) => return Found::Nothing,
            Some(true) => {}
        }
        let cut = locked(&cuts[earlier]);
        let Some(left) = cut.left.as_ref().filter(|_| cut.set == set) else { continue };
        match (left.names[name], left.sizes[name]) {
            (0, 0) => return Found::Nothing,
            (0, _) => return Found::Lost,
            (at, _) if at == untouched() => {}
            (at, size) => return Found::Bound { at, size },
        }
    }
    Found::Nothing
}

/// The pointer and the size `part` gets for `name`, which it has not bound.
/// `shared`: inside the fill of a table other threads may be waiting to fill,
/// where no part may wait.
fn taken_over(part: Part, name: usize, shared: bool) -> (usize, u16) {
    let later = part as usize - 2;
    let bit = 1u64 << (name % 64);
    let first_ask = ASKED[later][name / 64].fetch_or(bit, Ordering::Relaxed) & bit == 0;
    let ready = |earlier: usize| {
        let mark = LEFT_MARKS[earlier];
        if MARKS.has_any(mark) {
            return Some(true);
        }
        if (shared || !first_ask) && locked(&CUTS[earlier]).leaves_alone(name) && !MARKS.has_any(mark) {
            return None;
        }
        if MARKS.has_any(mark) {
            return Some(true);
        }
        if shared {
            let block = BLOCK.get();
            if block < 64 && AFTER_EARLIER[earlier].fetch_or(1 << block, Ordering::Relaxed) & 1 << block == 0 {
                tracing::info!(
                    "lighting split: shared table {block:#x} reads {}, which an earlier part binds; the {part:?} part \
                     fills it after that part from now on",
                    name_says(name)
                );
            }
            return Some(false);
        }
        Some(wait_for(mark, "what an earlier one leaves bound"))
    };
    match find(&CUTS[..=later], name, SET.load(Ordering::Acquire), ready) {
        Found::Nothing => (0, 0),
        Found::Bound { at, size } if size != 0 || descriptor_readable(at, name) => {
            TAKEN_OVER.fetch_add(1, Ordering::Relaxed);
            if first_ask {
                tracing::info!("lighting split: the {part:?} part reads {} as an earlier part left it", name_says(name));
            }
            (at, size)
        }
        Found::Bound { .. } | Found::Lost => {
            stay_whole(&format!("the {part:?} part reads {}, whose data is gone", name_says(name)));
            (0, 0)
        }
    }
}

fn descriptor_readable(object: usize, name: usize) -> bool {
    read_words::<1>(object + descriptor_at(name) * 8).is_some_and(|[at]| read_words::<4>(at).is_some())
}

/// Every name of `context` that holds `from` gets `to`.
///
/// # Safety
/// `context` is the calling thread's.
unsafe fn replace_all(context: usize, from: usize, to: usize) {
    // SAFETY: the context's array of names.
    let names = unsafe { std::slice::from_raw_parts_mut((context + VIEWS) as *mut usize, NAMES) };
    for at in names.iter_mut().filter(|at| **at == from) {
        *at = to;
    }
}

/// Before a table is filled from `context` by `layout`, on a later part's
/// thread: each name of the layout the part has not bound gets what the parts
/// before it left there. `persistent` as in `larp_gpu::tablefill`.
///
/// # Safety
/// `context` is the calling thread's, and `layout` one of the title's.
unsafe fn give(part: Part, context: usize, layout: usize, persistent: bool, shared: bool) {
    // SAFETY: the layout's bytes and words, which the fill reads next, and
    // names and sizes of the context's.
    unsafe {
        let byte = |at: usize| usize::from(((layout + at) as *const u8).read());
        let more = |at: usize| if persistent { byte(at) } else { 0 };
        let runs = [
            (more(10) + byte(11), 0),
            (more(12) + byte(13), FIRST_WRITTEN),
            (byte(15), FIRST_CONSTANTS),
        ];
        let mut entry = (layout + 24) as *const u32;
        for (count, first) in runs {
            for _ in 0..count {
                let name = first + (entry.read_unaligned() & 0x7FF) as usize;
                entry = entry.add(1);
                if name >= NAMES {
                    continue;
                }
                let bound = (context + VIEWS + name * 8) as *mut usize;
                if bound.read() != untouched() {
                    continue;
                }
                let (at, size) = taken_over(part, name, shared);
                GIVEN.with_borrow_mut(|given| given.push((name, at)));
                bound.write(at);
                if let Some(of) = size_at(name).filter(|_| size != 0) {
                    ((context + of) as *mut u16).write(size);
                }
            }
        }
    }
}

/// Before the title fills a descriptor table (`crate::hooks`).
#[inline]
pub fn before_fill(binding_block: u64, layout: u64) {
    if MARKED.get()
        && layout != 0
        && let Some(part) = HERE.get()
    {
        let shared = crate::hooks::in_global_table_bind();
        // SAFETY: the fill's own arguments: this thread's context's binding
        // block, and a layout of the title's.
        unsafe { give(part, binding_block as usize - BINDING_BLOCK, layout as usize, false, shared) };
    }
}

/// In place of the fill of a global block's shared table.
extern "system" fn shared_fill(context: usize, table: usize) -> u64 {
    if MARKED.get()
        && let Some(part) = HERE.get()
    {
        // SAFETY: the table object's layout, whose low two bits are its root
        // index; this thread's context.
        unsafe {
            let layout = ((table + 8) as *const usize).read() & !3;
            if layout != 0 {
                give(part, context, layout, true, true);
            }
        }
    }
    // SAFETY: the function as it was.
    let original: extern "system" fn(usize, usize) -> u64 = unsafe { std::mem::transmute(SHARED_FILL_ORIGINAL.load(Ordering::Acquire)) };
    original(context, table)
}

/// A later part's own code starts: from here a name it has not bound is
/// [`untouched`].
fn own_code_starts() {
    let context = context();
    if context != 0 {
        GIVEN.with_borrow_mut(Vec::clear);
        // SAFETY: this thread's context.
        unsafe { replace_all(context, 0, untouched()) };
        MARKED.set(true);
    }
}

/// `part`'s own code has ended: what it leaves is kept for the parts after it.
fn own_code_ends(part: Part) {
    let context = context();
    if context == 0 {
        return;
    }
    let marked = MARKED.replace(false);
    GIVEN.with_borrow_mut(|given| {
        // What it was given is not of its making.
        for (name, at) in given.drain(..) {
            let bound = (context + VIEWS + name * 8) as *mut usize;
            // SAFETY: a name of this thread's context.
            unsafe {
                if marked && bound.read() == at {
                    bound.write(untouched());
                }
            }
        }
    });
    if part != Part::Third {
        let before = if part == Part::First { 0 } else { untouched() };
        // SAFETY: this thread's context.
        let wrong = unsafe { locked(&CUTS[part as usize - 1]).keep(context, SET.load(Ordering::Acquire), before) };
        if let Some(name) = wrong {
            tracing::warn!(
                "lighting split: the {part:?} part changed {} for the first time, after a later part had read it",
                name_says(name)
            );
        }
    }
    if marked {
        // SAFETY: this thread's context.
        unsafe { replace_all(context, untouched(), 0) };
    }
    match part {
        // Behind marker 0x47, by whichever way the part came.
        Part::First => MARKS.set(PAST_47 | BOUND_2E | BOUND_04 | FIRST_LEFT),
        Part::Second => MARKS.set(SECOND_LEFT),
        Part::Third => {}
    }
}

// ---------------------------------------------------------------------------
// The shared tables only the lighting fills.

/// What ends a later part's wait for the first bind of `block` in a frame:
/// the setter runs then, on the binding thread's context, and in the whole
/// phase that is the first part's. No wait for any other block.
fn block_marks(block: usize) -> Option<u8> {
    match block {
        0x2E => Some(BOUND_2E | PAST_47),
        0x04 => Some(BOUND_04 | PAST_47),
        0x2F => Some(PAST_47),
        _ => None,
    }
}

/// Before this thread binds a global block whose table is not written this
/// frame. Not to be called with a lock held that the first part may need.
#[inline]
pub fn before_first_bind(block: usize) {
    let Some(part) = HERE.get().filter(|&p| p != Part::First) else { return };
    BLOCK.set(block);
    if let Some(marks) = block_marks(block) {
        wait_for(marks, "a shared table of the first");
    }
    if MARKED.get() && block < 64 {
        for (needs, mark) in AFTER_EARLIER.iter().zip(LEFT_MARKS).take(part as usize - 1) {
            if needs.load(Ordering::Relaxed) & 1 << block != 0 {
                wait_for(mark, "what a shared table reads of an earlier one");
            }
        }
    }
}

/// After such a bind.
#[inline]
pub fn after_first_bind(block: usize) {
    if HERE.get() == Some(Part::First) {
        match block {
            0x2E => MARKS.set(BOUND_2E),
            0x04 => MARKS.set(BOUND_04),
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------
// The places in the lighting's function.

#[repr(align(64))]
struct Viewport(UnsafeCell<[u8; VIEWPORT_SIZE]>);

// SAFETY: each is one part's, and one thread at a time records a part.
unsafe impl Sync for Viewport {}

static VIEWPORTS: [Viewport; 3] = [const { Viewport(UnsafeCell::new([0; VIEWPORT_SIZE])) }; 3];

/// The viewport a part draws with, a copy of the phase's; 0: the phase's own.
extern "C" fn own_viewport(original: usize) -> usize {
    let Some(part) = HERE.get().filter(|_| original != 0) else { return 0 };
    let own = VIEWPORTS[part as usize - 1].0.get().cast::<u8>();
    // SAFETY: the title's object, which no part writes, and the part's copy.
    unsafe { std::ptr::copy_nonoverlapping(original as *const u8, own, VIEWPORT_SIZE) };
    own as usize
}

/// At marker 0x3F: gives a later part the state the first one makes, and says
/// where the part starts; 0 to go on.
extern "C" fn at_3f() -> usize {
    let Some(part) = HERE.get().filter(|&p| p != Part::First) else { return 0 };
    let base = base();
    // SAFETY: the title's own functions and globals in the image of the build
    // checked, on a recording thread inside the lighting's function, as the
    // first part calls them.
    unsafe {
        let block = thread_block();
        ((block + 0x973) as *mut u8).write(1);
        ((block + 0x974) as *mut u32).write(0);
        ((block + 0x9A0) as *mut u32).write(0);
        ((block + 0x9A4) as *mut u8).write(1);
        ((block + 0x9A5) as *mut u8).write(0);
        let call = |at: usize| {
            let f: extern "system" fn() = std::mem::transmute(base + at);
            f();
        };
        let context = context();
        if context != 0 {
            let gbuffers: extern "system" fn(usize) = std::mem::transmute(base + BIND_GBUFFERS);
            gbuffers(context);
            for (id, constants) in STATIC_CONSTANTS {
                bind_static_constants(context, u32::from(((base + id) as *const u16).read()), base + constants);
            }
        }
        BIND_INPUTS.into_iter().for_each(call);
        let mode: extern "system" fn(u32) = std::mem::transmute(base + SET_DRAW_MODE);
        mode(3);
        let sun: extern "system" fn(f32) = std::mem::transmute(base + SET_SUN);
        sun(1.0);
        if part == Part::Second {
            let scale: extern "system" fn(u32) = std::mem::transmute(base + SET_SCALE);
            scale(1);
        }
        SET_LIGHT.into_iter().for_each(call);
    }
    own_code_starts();
    base + if part == Part::Second { SECOND_START } else { THIRD_START }
}

/// At marker 0x49: the first part leaves; 0 to go on.
extern "C" fn at_49() -> usize {
    if HERE.get() != Some(Part::First) {
        return 0;
    }
    own_code_ends(Part::First);
    base() + EPILOG
}

/// At the bind of shared table 1: the second part leaves, and the third waits
/// for what the first writes and takes the mirror's state; 0 to go on.
extern "C" fn at_table_1() -> usize {
    match HERE.get() {
        Some(Part::Second) => {
            own_code_ends(Part::Second);
            base() + EPILOG
        }
        Some(Part::Third) => {
            if wait_for(PAST_47, "the first having written what it reads") {
                mirror_state(mirror_constants());
            }
            0
        }
        _ => 0,
    }
}

extern "system" fn at_47(context: usize, marker: u32) -> u64 {
    if HERE.get() == Some(Part::First) {
        MARKS.set(PAST_47 | BOUND_2E | BOUND_04);
    }
    // SAFETY: the function the call names.
    let mark: extern "system" fn(usize, u32) -> u64 = unsafe { std::mem::transmute(MARKER_TARGET.load(Ordering::Relaxed)) };
    mark(context, marker)
}

/// In place of the call that lights the reflections: in the second part, once
/// the first has set the views both share.
extern "system" fn reflections() -> u64 {
    if HERE.get() == Some(Part::Second) {
        wait_for(PAST_47, "the views it shares with the first");
    }
    // SAFETY: the function the call names, which takes no argument.
    let light: extern "system" fn() -> u64 = unsafe { std::mem::transmute(base() + REFLECTIONS.target()) };
    light()
}

// ---------------------------------------------------------------------------
// The mirror's constants.

type Upload = extern "system" fn(usize, u32, *const u8, usize) -> usize;
type Notify = extern "system" fn(usize, u32, usize);

/// The mirror's filter constants as the first part sent them in set `set`.
#[derive(Clone, Copy)]
struct Mirror {
    set: u64,
    id: u32,
    bytes: [u8; 48],
}

static MIRROR: Mutex<Option<Mirror>> = Mutex::new(None);

/// In place of the upload of the mirror's filter constants.
extern "system" fn mirror_uploaded(context: usize, id: u32, data: *const u8, len: usize) -> usize {
    if HERE.get() == Some(Part::First) && len == 48 && !data.is_null() {
        let mut bytes = [0; 48];
        // SAFETY: the title's own source of the upload, `len` long.
        unsafe { std::ptr::copy_nonoverlapping(data, bytes.as_mut_ptr(), len) };
        *locked(&MIRROR) = Some(Mirror { set: SET.load(Ordering::Acquire), id, bytes });
    }
    // SAFETY: the function the call names.
    let upload: Upload = unsafe { std::mem::transmute(base() + MIRROR_CONSTANTS.target()) };
    upload(context, id, data, len)
}

/// The first part's, if a mirror is on screen this frame. Only once it is past
/// marker 0x47.
fn mirror_constants() -> Option<Mirror> {
    locked(&MIRROR).filter(|m| m.set == SET.load(Ordering::Acquire))
}

/// Binds a block of constants that is in the image, as the title does.
///
/// # Safety
/// `context` is this thread's and `constants` the object of the global `id`.
unsafe fn bind_static_constants(context: usize, id: u32, constants: usize) {
    let slot = (id >> 2) as usize;
    if id == 0 || slot >= CONSTANT_SLOTS {
        return;
    }
    // SAFETY: the slot is one of the context's; the title's own function.
    unsafe {
        let bound = (context + CONSTANTS + slot * 8) as *mut usize;
        if bound.read() != constants {
            bound.write(constants);
            let dirty = (context + DIRTY) as *mut u64;
            dirty.write(dirty.read() | 0x1000 << (id & 3));
            let notify: Notify = std::mem::transmute(base() + NOTIFY_CONSTANTS);
            notify(context, id, 0);
            ((context + CONSTANT_SIZES + slot * 2) as *mut u16).write(0);
        }
    }
}

/// Uploads `bytes` as global constants `id` and binds them.
///
/// # Safety
/// `context` is this thread's.
unsafe fn bind_constants(context: usize, id: u32, bytes: &[u8]) {
    let slot = (id >> 2) as usize;
    if id == 0 || slot >= CONSTANT_SLOTS {
        return;
    }
    // SAFETY: as the title does at each such upload.
    unsafe {
        let upload: Upload = std::mem::transmute(base() + MIRROR_CONSTANTS.target());
        let notify: Notify = std::mem::transmute(base() + NOTIFY_CONSTANTS);
        notify(context, id, upload(context, id, bytes.as_ptr(), bytes.len()));
        ((context + CONSTANT_SIZES + slot * 2) as *mut u16).write(0);
    }
}

/// The constants of the mirror's filter over time.
fn mirror_blend(taps: [f32; 5], step: f32, tau: f32, expf: impl Fn(f32) -> f32) -> [f32; 12] {
    let [a, b, c, d, e] = taps;
    [a, b, c, d, e, 0.0, 0.0, 0.0, expf(-step / tau), expf(step / (tau * -0.5)), 0.0, 0.0]
}

/// Binds the mirror's written view and its constants on this thread's context,
/// as the first part has them on its own: the filter's from `sent`, or worked
/// out as the title does.
fn mirror_state(sent: Option<Mirror>) {
    let context = context();
    if context == 0 {
        return;
    }
    let base = base();
    // SAFETY: the title's own functions and globals in the image of the build
    // checked, on a recording thread inside the lighting's function.
    unsafe {
        let view: extern "system" fn(usize, u8) = std::mem::transmute(base + MIRROR_VIEW);
        view(context, 0);
        let mut flags = [0u8; 16];
        flags[..4].copy_from_slice(&((base + MIRROR_FLAGS) as *const u32).read().to_le_bytes());
        bind_constants(context, u32::from(((base + MIRROR_FLAGS_ID) as *const u16).read()), &flags);
        if let Some(sent) = sent {
            bind_constants(context, sent.id, &sent.bytes);
            return;
        }
        let id = u32::from(((base + MIRROR_BLEND_ID) as *const u16).read());
        if id != 0 {
            let taps: extern "system" fn() -> *const [f32; 5] = std::mem::transmute(base + MIRROR_TAPS);
            let tau: extern "system" fn() -> f32 = std::mem::transmute(base + MIRROR_TAU);
            let expf: extern "system" fn(f32) -> f32 = std::mem::transmute(base + EXPF);
            let blend = mirror_blend(taps().read_unaligned(), ((base + TIME_STEP) as *const f32).read(), tau(), |x| expf(x));
            let mut bytes = [0u8; 48];
            for (out, value) in bytes.chunks_exact_mut(4).zip(blend) {
                out.copy_from_slice(&value.to_le_bytes());
            }
            bind_constants(context, id, &bytes);
        }
    }
}

/// In place of the mirror's resolve: in the second part, after the first has
/// written what it reads, with the first part's constants.
extern "system" fn mirror_resolve(a: usize, b: usize, c: usize, d: usize) -> u64 {
    let second = HERE.get() == Some(Part::Second);
    if second {
        wait_for(PAST_47, "the mirror the first draws");
        let context = context();
        if context != 0
            && let Some(sent) = mirror_constants()
        {
            // SAFETY: this thread's context.
            unsafe { bind_constants(context, sent.id, &sent.bytes) };
        }
    }
    // SAFETY: the function the call names.
    let resolve: extern "system" fn(usize, usize, usize, usize) -> u64 = unsafe { std::mem::transmute(base() + MIRROR_RESOLVE.target()) };
    let result = resolve(a, b, c, d);
    if second {
        mirror_state(mirror_constants());
    }
    result
}

unsafe extern "C" {
    fn larp_light_viewport();
    fn larp_light_at_3f();
    fn larp_light_at_49();
    fn larp_light_at_table_1();
}

// The first stands in for a call: the return address puts the title's saved
// viewport, [rsp + 0x98] there, at [rsp + 0xA0]. The part's own goes into that
// slot, for the later reloads, and to the setter, which returns to the title.
//
// The others are jumped to from where a call was, so the stack is the title's
// own (aligned to 16) and no return address is left behind when a part goes
// elsewhere: they make the call themselves and jump back behind it. All four
// calls take two arguments. A later part finds in rdi what the skipped code
// leaves there, the phase's object, which rbx holds.
std::arch::global_asm!(
    "
    .globl larp_light_viewport
larp_light_viewport:
    push rcx
    sub rsp, 0x20
    call {own_viewport}
    add rsp, 0x20
    pop rcx
    test rax, rax
    jz 1f
    mov rcx, rax
    mov [rsp + 0xA0], rax
1:  jmp qword ptr [rip + {viewport}]

    .globl larp_light_at_3f
larp_light_at_3f:
    sub rsp, 0x30
    mov [rsp + 0x20], rcx
    mov [rsp + 0x28], rdx
    call {at_3f}
    mov rcx, [rsp + 0x20]
    mov rdx, [rsp + 0x28]
    add rsp, 0x30
    test rax, rax
    jnz 1f
    call qword ptr [rip + {marker}]
    jmp qword ptr [rip + {after_3f}]
1:  mov rdi, rbx
    jmp rax

    .globl larp_light_at_49
larp_light_at_49:
    sub rsp, 0x30
    mov [rsp + 0x20], rcx
    mov [rsp + 0x28], rdx
    call {at_49}
    mov rcx, [rsp + 0x20]
    mov rdx, [rsp + 0x28]
    add rsp, 0x30
    test rax, rax
    jnz 1f
    call qword ptr [rip + {marker}]
    jmp qword ptr [rip + {after_49}]
1:  jmp rax

    .globl larp_light_at_table_1
larp_light_at_table_1:
    sub rsp, 0x30
    mov [rsp + 0x20], rcx
    mov [rsp + 0x28], rdx
    call {at_table_1}
    mov rcx, [rsp + 0x20]
    mov rdx, [rsp + 0x28]
    add rsp, 0x30
    test rax, rax
    jnz 1f
    call qword ptr [rip + {bind_table_1}]
    jmp qword ptr [rip + {after_table_1}]
1:  jmp rax
    ",
    own_viewport = sym own_viewport,
    at_3f = sym at_3f,
    at_49 = sym at_49,
    at_table_1 = sym at_table_1,
    viewport = sym VIEWPORT_TARGET,
    marker = sym MARKER_TARGET,
    bind_table_1 = sym TABLE_1_TARGET,
    after_3f = sym AFTER_3F,
    after_49 = sym AFTER_49,
    after_table_1 = sym AFTER_TABLE_1,
);

// ---------------------------------------------------------------------------

/// `LARP_LIGHTING_SPLIT`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    Off,
    /// The phase is whole; its time is logged.
    Time,
    Split,
}

fn mode(value: Option<&str>) -> Mode {
    match value.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Some("1" | "on" | "true" | "yes") => Mode::Split,
        Some("time") => Mode::Time,
        _ => Mode::Off,
    }
}

/// Whether the switch asks for hooks, one of them where a recording thread
/// runs a phase.
pub fn asked() -> bool {
    mode(std::env::var("LARP_LIGHTING_SPLIT").ok().as_deref()) != Mode::Off
}

/// Places the hooks `LARP_LIGHTING_SPLIT` asks for in the title at `base`.
///
/// # Safety
/// `base` is the mapped image whose hash is given, and no title thread runs
/// yet. After `crate::subrender::recording_threads`.
pub unsafe fn install(blake3_hex: &str, base: usize) {
    let mode = mode(std::env::var("LARP_LIGHTING_SPLIT").ok().as_deref());
    if mode == Mode::Off {
        return;
    }
    if !blake3_hex.eq_ignore_ascii_case(BUILD) {
        tracing::warn!("lighting split: none for this build (LARP_LIGHTING_SPLIT)");
        return;
    }
    if !crate::subrender::more_threads() {
        tracing::warn!("lighting split: needs more than five recording threads (LARP_SUBRENDER_WORKERS); the lighting stays whole");
        return;
    }
    BASE.store(base, Ordering::Release);
    for (cell, at) in [
        (&MARKER_TARGET, MARKER_3F.target()),
        (&VIEWPORT_TARGET, VIEWPORT.target()),
        (&TABLE_1_TARGET, BIND_TABLE_1.target()),
        (&AFTER_3F, MARKER_3F.at + 5),
        (&AFTER_49, MARKER_49.at + 5),
        (&AFTER_TABLE_1, BIND_TABLE_1.at + 5),
    ] {
        cell.store(base + at, Ordering::Release);
    }
    // SAFETY: the caller's promise.
    match unsafe { place(base, mode) } {
        Ok(()) if mode == Mode::Split => {
            PLACED.store(true, Ordering::Release);
            tracing::info!("lighting split: the lighting is recorded in three parts at the same time (LARP_LIGHTING_SPLIT)");
        }
        Ok(()) => tracing::info!("lighting split: the lighting stays whole and is timed (LARP_LIGHTING_SPLIT=time)"),
        // Those placed let everything through: no part ever runs.
        Err(e) => tracing::warn!("lighting split: {e}; the lighting stays whole"),
    }
}

/// # Safety
/// As [`install`], for [`BUILD`].
unsafe fn place(base: usize, mode: Mode) -> Result<(), larp_loader::DetourError> {
    // SAFETY: calls and functions of the image checked by its hash, each
    // compared with its bytes again; each hook has the signature of what it
    // stands in for, or is assembly made for its place.
    unsafe {
        larp_loader::call_site(base + RUN_TASK.at, &RUN_TASK.bytes, run_task as *const () as usize)?;
        if mode != Mode::Split {
            return Ok(());
        }
        for (site, hook) in [
            (VIEWPORT, larp_light_viewport as *const () as usize),
            (MARKER_47, at_47 as *const () as usize),
            (MIRROR_RESOLVE, mirror_resolve as *const () as usize),
            (REFLECTIONS, reflections as *const () as usize),
            (MIRROR_CONSTANTS, mirror_uploaded as *const () as usize),
        ] {
            larp_loader::call_site(base + site.at, &site.bytes, hook)?;
        }
        for (site, hook) in [
            (MARKER_3F, larp_light_at_3f as *const () as usize),
            (MARKER_49, larp_light_at_49 as *const () as usize),
            (BIND_TABLE_1, larp_light_at_table_1 as *const () as usize),
        ] {
            larp_loader::replace(base + site.at, &site.bytes, hook)?;
        }
        larp_loader::detour(base + SHARED_FILL, &SHARED_FILL_ENTRY, &[], shared_fill as *const () as usize, &SHARED_FILL_ORIGINAL)?;
        larp_loader::detour(base + RELEASE_PHASE, &RELEASE_PHASE_ENTRY, &[], release_phase as *const () as usize, &RELEASE_ORIGINAL)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_calls_name_the_functions_they_are_taken_for() {
        assert_eq!(RUN_TASK.target(), 0x43C_4370);
        assert_eq!(VIEWPORT.target(), 0x500_3EE0);
        for marker in [MARKER_3F, MARKER_47, MARKER_49] {
            assert_eq!(marker.target(), 0x36_9A50);
        }
        assert_eq!(MIRROR_RESOLVE.target(), 0x329_8510);
        assert_eq!(REFLECTIONS.target(), 0x359_A320);
        assert_eq!(BIND_TABLE_1.target(), 0x52D_22E0);
        assert_eq!(MIRROR_CONSTANTS.target(), 0x4E3_D460);
    }

    #[test]
    fn the_parts_go_behind_the_lighting_and_the_rest_moves_on() {
        for read in [0, 120, 126, 127] {
            let mut ring = [0usize; RING_LEN];
            let place = |j: usize| (read + 1 + j) % RING_LEN;
            for j in 0..5 {
                ring[place(j)] = 10 + j;
            }
            insert_after(&mut ring, read, 5, 1, &[77, 78]);
            let now: Vec<usize> = (0..8).map(|j| ring[place(j)]).collect();
            assert_eq!(now, [10, 11, 77, 78, 12, 13, 14, 0], "read at {read}");
        }
    }

    #[test]
    fn a_wait_ends_with_a_mark_or_its_limit() {
        let marks = Marks::new();
        assert!(marks.has_all(PAST_47 | SECOND_LEFT), "with no set in flight nothing waits");
        marks.clear();
        let (short, long) = (Duration::from_millis(1), Duration::from_secs(30));
        assert!(!marks.wait(PAST_47, FIRST_BEGAN, short, long), "no thread has started the part");
        marks.set(FIRST_BEGAN);
        assert!(!marks.wait(PAST_47, FIRST_BEGAN, long, short), "the other limit from then on");
        std::thread::scope(|s| {
            s.spawn(|| marks.set(PAST_47));
            assert!(marks.wait(PAST_47 | BOUND_2E, FIRST_BEGAN, short, long));
        });
        assert!(!marks.has_any(BOUND_2E | FIRST_LEFT));
    }

    #[test]
    fn names_lie_where_the_title_has_them() {
        assert_eq!((FIRST_WRITTEN, FIRST_CONSTANTS, CONSTANT_SLOTS), (1840, 2720, 408));
        assert_eq!(size_at(3), Some(0x6206));
        assert_eq!(size_at(FIRST_WRITTEN), None);
        assert_eq!(size_at(FIRST_CONSTANTS + 2), Some(0x70C4));
    }

    fn cut(set: u64, names: &[(usize, usize, u16)], rest: usize) -> Mutex<Cut> {
        let mut left = Left::new();
        left.names.fill(rest);
        for &(name, at, size) in names {
            left.names[name] = at;
            left.sizes[name] = size;
        }
        Mutex::new(Cut { set, left: Some(left), ..Cut::new() })
    }

    #[test]
    fn a_name_is_as_the_nearest_earlier_part_left_it() {
        let cuts = [cut(7, &[(1, 100, 0), (2, 200, 16), (3, 300, 0)], 0), cut(7, &[(1, 111, 0), (3, 0, 0), (4, 0, 8)], untouched())];
        let all = |name| find(&cuts, name, 7, |_| Some(true));
        assert_eq!(all(1), Found::Bound { at: 111, size: 0 });
        assert_eq!(all(2), Found::Bound { at: 200, size: 16 });
        assert_eq!(all(3), Found::Nothing, "the second part unbound it");
        assert_eq!(all(4), Found::Lost);
        assert_eq!(all(5), Found::Nothing);
        assert_eq!(find(&cuts, 1, 7, |earlier| (earlier == 0).then_some(true)), Found::Bound { at: 100, size: 0 });
        assert_eq!(find(&cuts, 1, 7, |_| Some(false)), Found::Nothing);
        assert_eq!(find(&cuts, 1, 8, |_| Some(true)), Found::Nothing, "another frame's");
    }

    #[test]
    fn a_part_is_trusted_with_the_names_it_never_changed() {
        let mut cut = Cut::new();
        cut.ever[1] = 1 << 5;
        assert!(!cut.leaves_alone(64 + 5));
        assert!(cut.leaves_alone(64 + 6));
        assert_eq!(cut.trusted[1], 1 << 6);
    }

    #[test]
    fn whole_frames_double_and_then_stay() {
        assert_eq!([0, 1, 7, 8, 50].map(whole_for), [600, 1200, 76_800, u32::MAX, u32::MAX]);
    }

    #[test]
    fn the_mirrors_constants_are_laid_out_as_the_titles() {
        let blend = mirror_blend([1.0, 2.0, 3.0, 4.0, 5.0], 2.0, 4.0, |x| x);
        assert_eq!(blend, [1.0, 2.0, 3.0, 4.0, 5.0, 0.0, 0.0, 0.0, -0.5, -1.0, 0.0, 0.0]);
    }

    #[test]
    fn the_split_is_asked_for() {
        assert_eq!([None, Some(""), Some("0"), Some("off"), Some("2")].map(mode), [Mode::Off; 5]);
        assert_eq!([Some("1"), Some(" On "), Some("time")].map(mode), [Mode::Split, Mode::Split, Mode::Time]);
    }
}
