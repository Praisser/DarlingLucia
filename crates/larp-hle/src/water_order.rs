//! Foam and ripples on pools, fountains and other small water, kept in the
//! frame they were made for (`LARP_WATER_DISTURBER_ORDER`, on by default,
//! `0` turns it off; read once at the start). One known build only: on any
//! other, or where a checked byte differs, nothing is placed.
//!
//! **What goes wrong.** The title keeps what disturbs its water in two
//! managers (A at `+0xA4DC080`, B `0x220760` above it). Each has two banks of
//! records and a selector naming the bank writers append to; readers use the
//! other. Once a frame a job rotates both managers (`+0x395990`): it flips
//! the selectors, empties the new write banks and returns still holding both
//! managers' locks, which the title releases later. The render side's water
//! pass (the call at `+0xA8DE37`) appends its records from a recording
//! thread, and nothing orders it against that rotation. So:
//!
//! 1. A pass that runs before its frame's rotation appends to the bank that
//!    is about to be published with the previous frame's records: that frame
//!    shows two passes and the next none, and the foam flickers.
//! 2. Inside one pass the title reads the published bank's record count once
//!    under the manager's lock and then at seven places without it. A
//!    rotation in between hands those another bank's count.
//!
//! **What this does.** (1) The records of a pass are copied instead of
//! appended. When the pass returns they are appended together, under both
//! managers' locks taken with the title's own lock routine in the order the
//! rotation takes them: at once if the frame's rotation has run and no other
//! pass wrote to the bank now open, else when the next rotation returns,
//! while it still holds both locks. Every record still goes through the
//! title's own append, which takes or refuses it as always. (2) Inside the
//! pass, the count read under the lock is what the reads after it get.
//!
//! **Where the title's own order stays**, each counted in the `water order:`
//! log line: passes before the first rotation, passes while the rotations
//! have stopped (loads, pauses), a pass that ends while another's records
//! already wait, and what a pass submits past [`SET_CAP`] records. Lock
//! ownership that is not as expected, or a panic in a hook, turns the switch
//! off for the run; the title's own path then does everything.

use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize};
use std::sync::{Mutex, MutexGuard};

/// The only build the offsets below describe, by its image's BLAKE3.
const KNOWN_BUILD: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";
const SWITCH: &str = "LARP_WATER_DISTURBER_ORDER";

/// The two managers, and offsets in each.
const MANAGERS: [usize; 2] = [0xa4d_c080, 0xa6f_c7e0];
/// The manager's lock: a 64-bit word whose high half is the owner's id.
const LOCK: usize = 0x40;
/// Which bank writers append to (0 or 1; readers use the other).
const SELECTOR: usize = 0x9_d310;
/// Bank headers: capacity (u32), then count (u32).
const BANKS: [usize; 2] = [0x2_d2f0, 0x6_5300];
/// The bytes of a submitted record the append reads (the last a qword at `0xA0`).
const RECORD: usize = 0xb0;
/// Records of one pass held back; the first past it appends what is held and
/// leaves the rest of the pass to the title.
const SET_CAP: usize = 128;
/// In the title's thread-local block: the id its lock routine writes as the owner.
const THREAD_ID: usize = 0x1454;
/// Rotations are taken to have stopped once this many frame swaps pass without one.
const STALL_SWAPS: u64 = 2;
/// Frame swaps between two looks at the counts for the log line.
const LOG_EVERY_SWAPS: u64 = 1800;

// The fields are read as atomics: each must lie at its size's alignment (the
// image base is page aligned, so the offsets carry it).
const _: () = {
    let mut i = 0;
    while i < MANAGERS.len() {
        assert!((MANAGERS[i] + LOCK).is_multiple_of(8));
        assert!((MANAGERS[i] + SELECTOR).is_multiple_of(4));
        assert!((MANAGERS[i] + BANKS[0] + 4).is_multiple_of(4));
        assert!((MANAGERS[i] + BANKS[1] + 4).is_multiple_of(4));
        i += 1;
    }
    assert!(THREAD_ID.is_multiple_of(4));
};

const PASS_FN: usize = 0x262_3bd0;
const SUBMIT_FN: usize = 0x8e_0b50;
const APPEND_FN: usize = 0xed_0890;
const ROTATE_FN: usize = 0x39_5990;
const SWAP_FN: usize = 0x8d_e430;
const LOCK_FN: usize = 0x4b40;
const UNLOCK_FN: usize = 0x4d9_dab0;
/// The published bank's record count, `count(manager) -> i32`.
const COUNT_FN: usize = 0x62_b420;
/// The water pass's caller, hooked whole: `push rbx; sub rsp, 20h`. Its one
/// argument is an integer in `ecx`.
const OUTER_FN: usize = 0xa8_dde0;
const OUTER_ENTRY: [u8; 5] = [0x53, 0x48, 0x83, 0xec, 0x20];

/// A direct call (`E8`) or tail jump (`E9`) of the title's that a hook takes
/// over: where it is, its bytes, and the function they reach.
#[derive(Clone, Copy, Debug)]
struct Site {
    at: usize,
    bytes: [u8; 5],
    to: usize,
}

impl Site {
    /// Where the branch's displacement takes it.
    fn decoded(&self) -> usize {
        let [_, a, b, c, d] = self.bytes;
        (self.at + 5).wrapping_add_signed(i32::from_le_bytes([a, b, c, d]) as isize)
    }
}

const fn site(at: usize, bytes: [u8; 5], to: usize) -> Site {
    Site { at, bytes, to }
}

/// The water pass, and its three submissions.
const PASS_SITE: Site = site(0xa8_de37, [0xe8, 0x94, 0x5d, 0xb9, 0x01], PASS_FN);
const SUBMIT_SITES: [Site; 3] = [
    site(0xaa_453b, [0xe8, 0x10, 0xc6, 0xe3, 0xff], SUBMIT_FN),
    site(0xaa_49ed, [0xe8, 0x5e, 0xc1, 0xe3, 0xff], SUBMIT_FN),
    site(0xaa_4b0a, [0xe8, 0x41, 0xc0, 0xe3, 0xff], SUBMIT_FN),
];
/// The engine's frame swap.
const SWAP_SITE: Site = site(0x8d_e424, [0xe8, 0x07, 0x00, 0x00, 0x00], SWAP_FN);
/// Tail jumps: the router's into the append (`rcx` manager, `rdx` record), and
/// a thunk's into the rotation (`rcx` manager A).
const ROUTE_TAIL: Site = site(0xed_06aa, [0xe9, 0xe1, 0x01, 0x00, 0x00], APPEND_FN);
const ROTATE_TAIL: Site = site(0x39_5984, [0xe9, 0x07, 0x00, 0x00, 0x00], ROTATE_FN);
/// The count read under the manager's lock, and those without it.
const COUNT_LOCKED_SITE: Site = site(0x62_aef0, [0xe8, 0x2b, 0x05, 0x00, 0x00], COUNT_FN);
const COUNT_UNLOCKED_SITES: [Site; 7] = [
    site(0x62_ad32, [0xe8, 0xe9, 0x06, 0x00, 0x00], COUNT_FN),
    site(0x88_cf4a, [0xe8, 0xd1, 0xe4, 0xd9, 0xff], COUNT_FN),
    site(0x153_4db0, [0xe8, 0x6b, 0x66, 0x0f, 0xff], COUNT_FN),
    site(0xaa_3aaa, [0xe8, 0x71, 0x79, 0xb8, 0xff], COUNT_FN),
    site(0x1fe_3b4e, [0xe8, 0xcd, 0x78, 0x64, 0xfe], COUNT_FN),
    site(0xd3_0f0e, [0xe8, 0x0d, 0xa5, 0x8f, 0xff], COUNT_FN),
    site(0xd3_0fcf, [0xe8, 0x4c, 0xa4, 0x8f, 0xff], COUNT_FN),
];

/// Every site a hook takes over.
fn sites() -> impl Iterator<Item = Site> {
    [PASS_SITE, SWAP_SITE, ROUTE_TAIL, ROTATE_TAIL, COUNT_LOCKED_SITE]
        .into_iter()
        .chain(SUBMIT_SITES)
        .chain(COUNT_UNLOCKED_SITES)
}

/// The lock routine's `mov rax, gs:[0x58]`, which the loader rewrites to a
/// call and a no-op when the image's TLS index is not 0.
const LOCK_TLS_LOAD_AT: usize = 0x4b52;
const LOCK_TLS_LOAD: [u8; 9] = [0x65, 0x48, 0x8b, 0x04, 0x25, 0x58, 0x00, 0x00, 0x00];
const LOCK_TLS_NOP: [u8; 4] = [0x0f, 0x1f, 0x40, 0x00];

/// The title's code the offsets above describe, compared before anything is written.
const VERIFY: [(usize, &[u8], &str); 16] = [
    (0x39_5980, &[0x48, 0x8b, 0x49, 0x38], "the rotation thunk's manager A"),
    (
        ROTATE_FN,
        &[0x56, 0x57, 0x48, 0x83, 0xec, 0x28, 0x48, 0x89, 0xce, 0x48, 0x83, 0xc1, 0x40],
        "the rotation's lock of A",
    ),
    (0x39_59b2, &[0x48, 0x8d, 0xbe, 0x60, 0x07, 0x22, 0x00], "the rotation's manager B"),
    (0x39_59e0, &[0x8b, 0x81, 0x10, 0xd3, 0x09, 0x00], "the selector flip"),
    (0x39_5a15, &[0x48, 0x69, 0xc0, 0x10, 0x80, 0x03, 0x00], "the bank stride"),
    (
        0x39_5a1c,
        &[0x48, 0xc7, 0x84, 0x06, 0xf0, 0xd2, 0x02, 0x00, 0x00, 0x04, 0x00, 0x00],
        "the new write bank's reset",
    ),
    (
        0x39_5a30,
        &[0x89, 0xc8, 0xc1, 0xe9, 0x1f, 0x01, 0xc1, 0x83, 0xe1, 0xfe, 0x29, 0xc8, 0xc3],
        "the bank of a selector",
    ),
    (0xed_08fb, &[0x48, 0x8d, 0x71, 0x40], "the append's lock"),
    (0xed_0921, &[0x42, 0x8b, 0x84, 0x37, 0xf4, 0xd2, 0x02, 0x00], "the append's count"),
    (
        0xed_0a40,
        &[0x8b, 0x48, 0x04, 0x8d, 0x51, 0x01, 0x48, 0x69, 0xc9, 0xe0, 0x00, 0x00, 0x00, 0x89, 0x50, 0x04],
        "the append's count increment",
    ),
    (LOCK_FN, &[0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x55, 0x53], "the lock routine"),
    (
        0x4b5b,
        &[0x48, 0x89, 0xce, 0x48, 0x8b, 0x00, 0x8b, 0xb8, 0x54, 0x14, 0x00, 0x00],
        "the lock's owner id",
    ),
    (0x4b70, &[0x48, 0x89, 0xd8, 0x48, 0xc1, 0xe8, 0x20, 0x39, 0xc7], "the lock's owner half"),
    (UNLOCK_FN, &[0x48, 0x8b, 0x01, 0xff, 0x49, 0x10, 0x75, 0x2a], "the unlock routine"),
    (COUNT_FN, &[0x56, 0x53, 0x48, 0x83, 0xec, 0x28, 0x48, 0x89, 0xce], "the count routine"),
    (OUTER_FN, &OUTER_ENTRY, "the water pass's caller"),
];

// ---------------------------------------------------------------------------
// The order, free of the title's memory (tested below).

/// What happens to a pass's records when the pass returns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
    /// Append now: the open bank is this pass's.
    Now,
    /// Keep them; append when the next rotation returns.
    Defer,
    /// Append now, in the title's own order.
    Title,
    /// The rotations have stopped: append now, after the waiting records.
    Stalled,
}

/// What a rotation's return does with the waiting records.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Rotated {
    Idle,
    /// Append them: the bank just opened is theirs.
    Replay,
    /// Something else rotated (the selectors did not both flip): append them
    /// without claiming the bank.
    Foreign,
}

/// At most one pass's records in each bank between two rotations, and at most
/// one pass's waiting.
#[derive(Debug)]
struct Ledger {
    rotations: u64,
    /// The swap count at the last rotation.
    rotated_at: u64,
    /// The pass whose records the open bank holds (0: none).
    owner: u64,
    /// The pass whose records wait.
    waiting: Option<u64>,
    selectors: [u32; 2],
}

impl Ledger {
    const fn new() -> Self {
        Self { rotations: 0, rotated_at: 0, owner: 0, waiting: None, selectors: [0; 2] }
    }

    fn stalled(&self, swaps: u64) -> bool {
        swaps >= self.rotated_at.saturating_add(STALL_SWAPS)
    }

    /// `pass`, past [`SET_CAP`], is about to append to the open bank. Gives
    /// the bank's number (its rotation) and whether the waiting records go first.
    fn overflow(&mut self, pass: u64, swaps: u64) -> (u64, bool) {
        if self.rotations == 0 {
            return (0, false);
        }
        if self.stalled(swaps) {
            self.owner = 0;
            return (self.rotations, self.waiting.take().is_some());
        }
        if self.owner == 0 {
            self.owner = pass;
        }
        (self.rotations, false)
    }

    /// `pass`, begun at swap count `began`, has returned at `swaps`.
    /// `written`: the bank it already appended to, when it went past [`SET_CAP`].
    fn pass_end(&mut self, pass: u64, began: u64, swaps: u64, written: Option<u64>) -> End {
        if self.rotations == 0 {
            return End::Title;
        }
        if self.stalled(swaps) {
            self.owner = 0;
            self.waiting = None;
            return End::Stalled;
        }
        if let Some(written) = written {
            if written == self.rotations && self.owner == 0 {
                self.owner = pass;
            }
            return End::Title;
        }
        // A pass that began before its frame's rotation belongs to the bank
        // that rotation opens, even when the one still open is empty.
        let early = self.rotated_at < began;
        if !early && (self.owner == 0 || self.owner == pass) {
            self.owner = pass;
            return End::Now;
        }
        if self.waiting.is_none() {
            self.waiting = Some(pass);
            return End::Defer;
        }
        End::Title
    }

    /// The rotation has run at swap count `swaps`, leaving `selectors`.
    fn rotated(&mut self, swaps: u64, selectors: [u32; 2]) -> Rotated {
        let first = self.rotations == 0;
        let flipped = selectors[0] == self.selectors[0] ^ 1 && selectors[1] == self.selectors[1] ^ 1;
        self.rotations = self.rotations.saturating_add(1);
        self.rotated_at = swaps;
        self.selectors = selectors;
        self.owner = 0;
        let Some(pass) = self.waiting.take() else { return Rotated::Idle };
        if !first && !flipped {
            return Rotated::Foreign;
        }
        self.owner = pass;
        Rotated::Replay
    }
}

/// One of the two managers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Manager {
    A = 0,
    B = 1,
}

/// The counts one thread's water pass has read under each manager's lock.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Reads {
    /// A water pass is running on this thread.
    active: bool,
    locked: [Option<i32>; 2],
}

impl Reads {
    /// The count was read under `manager`'s lock.
    fn record(&mut self, manager: Manager, count: i32) {
        if self.active {
            self.locked[manager as usize] = Some(count);
        }
    }

    /// What a read without the lock gives where the title's count is `live`.
    fn resolve(&self, manager: Manager, live: i32) -> i32 {
        self.locked[manager as usize].filter(|_| self.active).unwrap_or(live)
    }
}

// ---------------------------------------------------------------------------
// The title's side.

/// The title image's base; stored before the first hook is placed.
static BASE: AtomicUsize = AtomicUsize::new(0);
/// Every hook is in place and nothing has turned the switch off.
static ACTIVE: AtomicBool = AtomicBool::new(false);
static OUTER_ORIG: AtomicUsize = AtomicUsize::new(0);
static PASSES: AtomicU64 = AtomicU64::new(0);
/// Frame swaps so far: compared between threads, publishes nothing.
static SWAPS: AtomicU64 = AtomicU64::new(0);

/// Counts for the log line.
static NOW: AtomicU64 = AtomicU64::new(0);
static HELD: AtomicU64 = AtomicU64::new(0);
static TITLE: AtomicU64 = AtomicU64::new(0);
static STALLED: AtomicU64 = AtomicU64::new(0);
static FOREIGN: AtomicU64 = AtomicU64::new(0);
static RECORDS: AtomicU64 = AtomicU64::new(0);
static REFUSED: AtomicU64 = AtomicU64::new(0);
static READS_HELD: AtomicU64 = AtomicU64::new(0);

fn bump(count: &AtomicU64) {
    count.fetch_add(1, Relaxed);
}

/// A copy of one submitted record. The title's append reads it with aligned
/// 16-byte loads.
#[derive(Clone, Copy)]
#[repr(C, align(16))]
struct Record([u8; RECORD]);

/// One pass's records, in the order it submitted them.
#[derive(Default)]
struct Set {
    pass: u64,
    began: u64,
    /// The pass went past [`SET_CAP`]: the bank it last appended to.
    written: Option<u64>,
    records: Vec<(Manager, Record)>,
}

/// The order and the waiting records. Touched only by a thread that owns both
/// managers' locks.
struct State {
    ledger: Ledger,
    waiting: Option<Set>,
}

static STATE: Mutex<State> = Mutex::new(State { ledger: Ledger::new(), waiting: None });

thread_local! {
    /// The records of the pass open on this thread; out of the cell while
    /// they are worked on, so nothing borrows it across a call into the title.
    static OPEN: Cell<Option<Set>> = const { Cell::new(None) };
    /// The record the water pass is submitting on this thread right now.
    static INPUT: Cell<usize> = const { Cell::new(0) };
    static READS: Cell<Reads> = const { Cell::new(Reads { active: false, locked: [None; 2] }) };
}

type Title1 = unsafe extern "system" fn(usize) -> usize;
type Title2 = unsafe extern "system" fn(usize, usize) -> usize;
type Title4 = unsafe extern "system" fn(usize, usize, usize, usize) -> usize;
type CountFn = unsafe extern "system" fn(usize) -> i32;

fn active() -> bool {
    // Acquire: pairs with the Release store in `install`.
    ACTIVE.load(Acquire)
}

fn base() -> usize {
    // Acquire: pairs with the Release store in `install`, made before any hook could run.
    BASE.load(Acquire)
}

fn turn_off(why: &str) {
    if ACTIVE.swap(false, Relaxed) {
        tracing::warn!("water order: {why}; off for the rest of this run, the title's own order is used");
    }
}

/// Runs a hook's own logic without letting a panic unwind into the title's
/// frames; a panic turns the switch off for the run.
fn guarded<R>(f: impl FnOnce() -> R) -> Option<R> {
    let r = catch_unwind(AssertUnwindSafe(f)).ok();
    if r.is_none() {
        turn_off("a hook panicked");
    }
    r
}

fn address(m: Manager) -> usize {
    base() + MANAGERS[m as usize]
}

fn manager_at(at: usize) -> Option<Manager> {
    [Manager::A, Manager::B].into_iter().find(|&m| address(m) == at)
}

/// Calls the title function at `rva` with the registers a hook received.
fn call4(rva: usize, a: usize, b: usize, c: usize, d: usize) -> usize {
    // SAFETY: a title function `checks` verified before BASE was stored, called
    // on the thread that reached the hook with the registers it passed; none
    // of them takes a vector or stack argument.
    unsafe { std::mem::transmute::<usize, Title4>(base() + rva)(a, b, c, d) }
}

fn call1(rva: usize, a: usize) {
    // SAFETY: as `call4`; the lock and unlock routines take one argument.
    unsafe { std::mem::transmute::<usize, Title1>(base() + rva)(a) };
}

/// The title's append of `record` to manager `m`'s write bank.
fn append(m: usize, record: usize) -> usize {
    // SAFETY: as `call4`; the append reads only its manager and its record.
    unsafe { std::mem::transmute::<usize, Title2>(base() + APPEND_FN)(m, record) }
}

/// The title's count of manager `m`'s published bank.
fn count_of(m: usize) -> i32 {
    // SAFETY: as `call4`; the count reads only its manager.
    unsafe { std::mem::transmute::<usize, CountFn>(base() + COUNT_FN)(m) }
}

fn load_u32(at: usize) -> u32 {
    // SAFETY: an aligned field of the mapped image or of the title's
    // thread-local block, which the title writes from other threads.
    unsafe { AtomicU32::from_ptr(at as *mut u32) }.load(Relaxed)
}

fn selector(m: Manager) -> u32 {
    load_u32(address(m) + SELECTOR)
}

/// How many records manager `m`'s write bank holds.
fn write_count(m: Manager) -> u32 {
    load_u32(address(m) + BANKS[(selector(m) & 1) as usize] + 4)
}

/// Whether this thread owns both managers' locks, as the title's lock routine
/// marks an owner.
fn owns_both() -> bool {
    let id = larp_loader::title_tls_block().map_or(0, |block| load_u32(block + THREAD_ID));
    let owner = |m| {
        // SAFETY: as `load_u32`, 8-aligned (asserted on the offsets).
        let word = unsafe { AtomicU64::from_ptr((address(m) + LOCK) as *mut u64) }.load(Relaxed);
        (word >> 32) as u32
    };
    id != 0 && id != u32::MAX && owner(Manager::A) == id && owner(Manager::B) == id
}

/// The order, for a thread that owns both managers' locks; `None` turns the
/// switch off. Never waits: only an owner of the locks gets here, so another
/// holder means the locks do not work as verified. Dropped before any call
/// into the title.
fn state() -> Option<MutexGuard<'static, State>> {
    if !owns_both() {
        turn_off("the title's locks are not held as expected");
        return None;
    }
    let guard = STATE.try_lock().ok();
    if guard.is_none() {
        turn_off("its state was entered twice");
    }
    guard
}

/// Both managers' locks, taken with the title's own routine in the order the
/// rotation takes them, and released on every way out.
struct TitleLocks(());

impl TitleLocks {
    fn take() -> Self {
        call1(LOCK_FN, address(Manager::A) + LOCK);
        call1(LOCK_FN, address(Manager::B) + LOCK);
        Self(())
    }
}

impl Drop for TitleLocks {
    fn drop(&mut self) {
        call1(UNLOCK_FN, address(Manager::B) + LOCK);
        call1(UNLOCK_FN, address(Manager::A) + LOCK);
    }
}

/// Appends one record through the title's own append. The caller owns both locks.
fn commit_one(m: Manager, record: usize) {
    let before = write_count(m);
    append(address(m), record);
    bump(&RECORDS);
    if write_count(m) == before {
        bump(&REFUSED);
    }
}

/// Appends records in order. The caller owns both locks.
fn commit(records: &[(Manager, Record)]) {
    for (m, record) in records {
        commit_one(*m, record.0.as_ptr() as usize);
    }
}

/// Appends the closed pass's records, or leaves them for the next rotation.
/// Gives the emptied buffer back when they did not have to wait.
fn finish(mut set: Set) -> Option<Set> {
    if set.records.is_empty() && set.written.is_none() {
        return Some(set);
    }
    let _locks = TitleLocks::take();
    let swaps = SWAPS.load(Relaxed);
    let mut first = None;
    if let Some(mut state) = state() {
        let end = if active() {
            state.ledger.pass_end(set.pass, set.began, swaps, set.written)
        } else {
            End::Title
        };
        match end {
            End::Defer => {
                state.waiting = Some(set);
                bump(&HELD);
                return None;
            }
            End::Stalled => {
                first = state.waiting.take();
                bump(&STALLED);
            }
            End::Now => bump(&NOW),
            End::Title => bump(&TITLE),
        }
    }
    if let Some(first) = first {
        commit(&first.records);
    }
    commit(&set.records);
    set.records.clear();
    Some(set)
}

/// Keeps a copy of `record` with the open pass's. Past [`SET_CAP`], appends
/// what is held and then `record`. Whether the record is dealt with.
fn keep(set: &mut Set, manager: Manager, record: usize) -> bool {
    if set.written.is_none() && set.records.len() < SET_CAP {
        // SAFETY: the record the water pass is submitting on this thread right
        // now (INPUT matched it), of which the append reads RECORD bytes.
        let bytes = unsafe { (record as *const [u8; RECORD]).read_unaligned() };
        set.records.push((manager, Record(bytes)));
        return true;
    }
    let _locks = TitleLocks::take();
    let swaps = SWAPS.load(Relaxed);
    let (mut bank, mut first) = (0, None);
    if let Some(mut state) = state() {
        let (open, flush) = state.ledger.overflow(set.pass, swaps);
        bank = open;
        first = if flush { state.waiting.take() } else { None };
    }
    if let Some(first) = first {
        commit(&first.records);
    }
    commit(&set.records);
    set.records.clear();
    commit_one(manager, record);
    set.written = Some(bank);
    true
}

/// Whether the record the router hands to the append was kept, or is the
/// title's to append.
fn stage(m: usize, record: usize) -> bool {
    if record == 0 || INPUT.get() != record || !active() {
        return false;
    }
    let Some(manager) = manager_at(m) else { return false };
    let Some(mut set) = OPEN.take() else { return false };
    let kept = keep(&mut set, manager, record);
    OPEN.set(Some(set));
    kept
}

fn rotated(m: usize) {
    if !active() || manager_at(m) != Some(Manager::A) {
        return;
    }
    let selectors = [selector(Manager::A), selector(Manager::B)];
    // The rotation returns holding both locks; `state` checks that.
    let waiting = {
        let Some(mut state) = state() else { return };
        match state.ledger.rotated(SWAPS.load(Relaxed), selectors) {
            Rotated::Idle => None,
            Rotated::Replay => state.waiting.take(),
            Rotated::Foreign => {
                bump(&FOREIGN);
                state.waiting.take()
            }
        }
    };
    if let Some(waiting) = waiting {
        commit(&waiting.records);
    }
}

/// Puts a thread-local back to what it was, also when a panic unwinds.
struct Restore<T: Copy + 'static>(&'static std::thread::LocalKey<Cell<T>>, T);

impl<T: Copy + 'static> Restore<T> {
    fn enter(cell: &'static std::thread::LocalKey<Cell<T>>, now: T) -> Self {
        Self(cell, cell.replace(now))
    }
}

impl<T: Copy + 'static> Drop for Restore<T> {
    fn drop(&mut self) {
        self.0.set(self.1);
    }
}

// ---------------------------------------------------------------------------
// The hooks. Each passes the title's call through whatever it decides.

/// The water pass.
extern "system" fn pass(a: usize, b: usize, c: usize, d: usize) -> usize {
    thread_local! {
        /// An emptied buffer for this thread's next pass.
        static SPARE: Cell<Option<Set>> = const { Cell::new(None) };
    }
    if active() {
        guarded(|| {
            let mut set = SPARE.take().unwrap_or_default();
            set.pass = PASSES.fetch_add(1, Relaxed) + 1;
            set.began = SWAPS.load(Relaxed);
            set.written = None;
            OPEN.set(Some(set));
        });
    }
    let r = call4(PASS_FN, a, b, c, d);
    // Out of the cell from here: appends, ours included, take the title's path.
    if let Some(set) = OPEN.take() {
        guarded(|| SPARE.set(finish(set)));
    }
    r
}

/// A submission from the water pass.
extern "system" fn submit(record: usize, b: usize, c: usize, d: usize) -> usize {
    let _input = Restore::enter(&INPUT, record);
    call4(SUBMIT_FN, record, b, c, d)
}

/// The router's tail jump into the append.
extern "system" fn route(m: usize, record: usize) -> usize {
    if guarded(|| stage(m, record)).unwrap_or(false) {
        return 0; // the water pass's submissions do not read the result
    }
    append(m, record)
}

/// The rotation; returns holding both locks, as the title's does.
extern "system" fn rotate(a: usize, b: usize, c: usize, d: usize) -> usize {
    let r = call4(ROTATE_FN, a, b, c, d);
    guarded(|| rotated(a));
    r
}

/// The engine's frame swap.
extern "system" fn swap(a: usize, b: usize, c: usize, d: usize) -> usize {
    let r = call4(SWAP_FN, a, b, c, d);
    if (SWAPS.fetch_add(1, Relaxed) + 1).is_multiple_of(LOG_EVERY_SWAPS) {
        guarded(log_counts);
    }
    r
}

/// The water pass's caller: the span the count read under the lock holds for.
extern "system" fn outer(a: usize) -> usize {
    let _reads = Restore::enter(&READS, Reads { active: active(), locked: [None; 2] });
    // SAFETY: `detour` stored the original's entry before it patched the
    // function; its caller passes one integer argument.
    unsafe { std::mem::transmute::<usize, Title1>(OUTER_ORIG.load(Acquire))(a) }
}

/// The count read under the manager's lock: kept on the thread.
extern "system" fn count_locked(m: usize) -> i32 {
    let count = count_of(m);
    if let Some(manager) = manager_at(m) {
        let mut reads = READS.get();
        reads.record(manager, count);
        READS.set(reads);
    }
    count
}

/// A count read without the lock.
extern "system" fn count_unlocked(m: usize) -> i32 {
    let live = count_of(m);
    let Some(manager) = manager_at(m).filter(|_| active()) else { return live };
    let count = READS.get().resolve(manager, live);
    if count != live {
        bump(&READS_HELD);
    }
    count
}

fn log_counts() {
    static LOGGED: AtomicU64 = AtomicU64::new(0);
    let n = |c: &AtomicU64| c.load(Relaxed);
    let records = n(&RECORDS);
    if LOGGED.swap(records, Relaxed) == records {
        return;
    }
    tracing::info!(
        "water order{}: {} passes appended at once, {} held for their rotation, {} in the title's order, {} with \
         the rotations stopped, {} met by another rotation; {records} records, {} refused by the title; {} count \
         reads corrected",
        if active() { "" } else { " (off for this run)" },
        n(&NOW),
        n(&HELD),
        n(&TITLE),
        n(&STALLED),
        n(&FOREIGN),
        n(&REFUSED),
        n(&READS_HELD),
    );
}

// ---------------------------------------------------------------------------
// Placing the hooks.

/// Every byte, site and field above, checked before anything is written.
/// `bytes(at, len)`: those of the image, `None` past its `size`.
fn checks<'a>(
    size: usize,
    tls_redirected: bool,
    bytes: impl Fn(usize, usize) -> Option<&'a [u8]>,
) -> Result<(), String> {
    for (at, want, what) in VERIFY {
        if bytes(at, want.len()) != Some(want) {
            return Err(format!("{what} at title+{at:#x} is not as expected"));
        }
    }
    let load = bytes(LOCK_TLS_LOAD_AT, LOCK_TLS_LOAD.len());
    if !load.is_some_and(|got| {
        if tls_redirected { got[0] == 0xe8 && got[5..] == LOCK_TLS_NOP } else { got == LOCK_TLS_LOAD }
    }) {
        return Err(format!("the lock's thread block at title+{LOCK_TLS_LOAD_AT:#x} is not as expected"));
    }
    for s in sites() {
        if bytes(s.at, 5) != Some(&s.bytes[..]) || s.decoded() != s.to {
            return Err(format!("the branch at title+{:#x} is not the one to title+{:#x}", s.at, s.to));
        }
    }
    if MANAGERS.iter().any(|m| m + SELECTOR + 4 > size) {
        return Err("a manager lies past the image".to_owned());
    }
    Ok(())
}

/// Takes over `s`, a call or a tail jump by its opcode, for `hook`.
///
/// # Safety
/// As `larp_loader::call_site` and `larp_loader::jmp_site`; `hook` has the
/// signature of the function at `s.to`.
unsafe fn take_over(base: usize, s: Site, hook: usize) -> Result<(), larp_loader::DetourError> {
    // SAFETY: the caller's promise.
    unsafe {
        if s.bytes[0] == 0xe9 {
            larp_loader::jmp_site(base + s.at, &s.bytes, hook)
        } else {
            larp_loader::call_site(base + s.at, &s.bytes, hook)
        }
    }
}

/// Places every hook; stops at the first that fails.
///
/// # Safety
/// `base` is the image [`checks`] passed; no title thread runs yet.
unsafe fn place(base: usize) -> Result<(), larp_loader::DetourError> {
    // SAFETY: verified sites of the image, each hook with the signature of
    // what it stands in for; no title thread runs yet.
    unsafe {
        larp_loader::detour(base + OUTER_FN, &OUTER_ENTRY, &[], outer as *const () as usize, &OUTER_ORIG)?;
        take_over(base, COUNT_LOCKED_SITE, count_locked as *const () as usize)?;
        for s in COUNT_UNLOCKED_SITES {
            take_over(base, s, count_unlocked as *const () as usize)?;
        }
        take_over(base, PASS_SITE, pass as *const () as usize)?;
        for s in SUBMIT_SITES {
            take_over(base, s, submit as *const () as usize)?;
        }
        take_over(base, SWAP_SITE, swap as *const () as usize)?;
        take_over(base, ROUTE_TAIL, route as *const () as usize)?;
        take_over(base, ROTATE_TAIL, rotate as *const () as usize)
    }
}

/// Places the hooks in the image with BLAKE3 `hash`, `size` bytes at `base`,
/// unless `LARP_WATER_DISTURBER_ORDER=0`. Goes in before anything else hooks
/// the title's lock routine, whose code it checks.
///
/// # Safety
/// `base` is the mapped title image of `size` bytes; no title thread runs yet.
pub unsafe fn install(hash: &str, base: usize, size: usize) {
    let off = std::env::var(SWITCH)
        .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"));
    if off {
        tracing::info!("water order: off ({SWITCH}=0)");
        return;
    }
    if !hash.eq_ignore_ascii_case(KNOWN_BUILD) {
        tracing::info!("water order: not for this game build");
        return;
    }
    let redirected = larp_loader::title_tls_index().is_some_and(|i| i != 0);
    let checked = checks(size, redirected, |at, len| {
        // SAFETY: inside the mapped image, checked against its size.
        (at + len <= size).then(|| unsafe { std::slice::from_raw_parts((base + at) as *const u8, len) })
    });
    if let Err(why) = checked {
        tracing::warn!("water order: left out, nothing placed: {why}");
        return;
    }
    // Before the first hook: one already placed when a later one fails still
    // reaches the title.
    BASE.store(base, Release);
    // SAFETY: the image `checks` passed; no title thread runs yet.
    match unsafe { place(base) } {
        Ok(()) => {
            ACTIVE.store(true, Release);
            tracing::info!("water order: on ({SWITCH}=0 turns it off)");
        }
        Err(e) => {
            tracing::warn!("water order: a hook could not be placed ({e}); the title's own order is used");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A ledger after its first rotation, at swap count 1.
    fn synced() -> Ledger {
        let mut l = Ledger::new();
        assert_eq!(l.rotated(1, [1, 1]), Rotated::Idle);
        l
    }

    #[test]
    fn every_site_reaches_its_function() {
        assert_eq!(sites().count(), 15);
        for s in sites() {
            assert_eq!(s.decoded(), s.to, "{s:x?}");
        }
        assert!([ROUTE_TAIL, ROTATE_TAIL].iter().all(|s| s.bytes[0] == 0xe9));
        assert_eq!(sites().filter(|s| s.bytes[0] == 0xe8).count(), 13);
    }

    #[test]
    fn before_the_first_rotation_the_titles_order_stays() {
        assert_eq!(Ledger::new().pass_end(1, 0, 0, None), End::Title);
    }

    #[test]
    fn a_pass_after_its_rotation_appends_at_once() {
        assert_eq!(synced().pass_end(1, 1, 1, None), End::Now);
    }

    #[test]
    fn a_pass_before_its_rotation_waits_for_it() {
        let mut l = synced();
        assert_eq!(l.pass_end(1, 2, 2, None), End::Defer, "early, though the open bank is empty");
        assert_eq!(l.rotated(2, [0, 0]), Rotated::Replay);
        assert_eq!(l.pass_end(2, 2, 2, None), End::Defer, "the bank is the first pass's");
        assert_eq!(l.pass_end(3, 2, 2, None), End::Title, "one already waits");
    }

    #[test]
    fn stopped_rotations_let_the_waiting_records_go_first() {
        let mut l = synced();
        assert_eq!(l.pass_end(1, 2, 2, None), End::Defer);
        assert_eq!(l.pass_end(2, 3, 3, None), End::Stalled);
        assert_eq!(l.rotated(3, [0, 0]), Rotated::Idle, "nothing waits any more");
    }

    #[test]
    fn another_rotation_does_not_give_the_waiting_pass_the_bank() {
        let mut l = synced();
        assert_eq!(l.pass_end(1, 2, 2, None), End::Defer);
        assert_eq!(l.rotated(2, [1, 1]), Rotated::Foreign);
        assert_eq!(l.pass_end(2, 2, 2, None), End::Now);
    }

    #[test]
    fn a_pass_past_the_cap_owns_the_bank_it_wrote() {
        let mut l = synced();
        assert_eq!(l.overflow(1, 1), (1, false));
        assert_eq!(l.pass_end(1, 1, 1, Some(1)), End::Title);
        assert_eq!(l.pass_end(2, 1, 1, None), End::Defer);
        assert_eq!(l.overflow(3, 3), (1, true), "stalled: the waiting records go first");
    }

    #[test]
    fn a_count_read_under_the_lock_holds_for_the_pass() {
        let mut r = Reads { active: true, ..Reads::default() };
        assert_eq!(r.resolve(Manager::A, 7), 7, "nothing read under the lock yet");
        r.record(Manager::A, 5);
        assert_eq!(r.resolve(Manager::A, 7), 5);
        assert_eq!(r.resolve(Manager::B, 7), 7);
        let mut outside = Reads::default();
        outside.record(Manager::A, 5);
        assert_eq!(outside.resolve(Manager::A, 7), 7);
    }
}
