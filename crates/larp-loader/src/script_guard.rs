//! Script steps on an object that is gone, script divide-by-zero, script-call
//! unwind, and verified null-read guards answered instead of ending the game.
//!
//! All recovery runs in the vectored exception handler and checks the live code
//! bytes, the interpreter's registers, and the script thread state before
//! modifying `CONTEXT`.
//!
//! - Method call on no object (`+0x3de5cea`): answers 0 when the next step
//!   immediately tests the answer.
//! - Entry of a missing list (`+0x3de39f1`): answers 0.
//! - Handle release through no object (`+0x3de5030`): branches to its own
//!   "handle is 0" path.
//! - Script VM call unwind (`+0x3de256c..+0x3de9bab` -> `+0x3de7d66`): for
//!   remaining null-page faults and `EXCEPTION_INT_DIVIDE_BY_ZERO` inside a
//!   script call made by the title, marks the script thread as returned and
//!   resumes at the VM exit. A tight-loop breaker stops unwinding if the same
//!   script site faults endlessly.
//! - Verified null-read guards not already hooked elsewhere:
//!   `+0x4bebb60` (character tasks), `+0x33ae9a0`, `+0x33ae356`, and
//!   `+0x33adb05` (missing contact list).
//!
//! `LARP_SCRIPT_GUARD=0` disables this entire handler cleanly.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::time::Instant;

use windows_sys::Win32::Foundation::{EXCEPTION_ACCESS_VIOLATION, EXCEPTION_INT_DIVIDE_BY_ZERO};
use windows_sys::Win32::System::Diagnostics::Debug::{
    CONTEXT, EXCEPTION_RECORD, ReadProcessMemory, WriteProcessMemory,
};
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READWRITE, PAGE_GUARD, PAGE_READWRITE,
    VirtualQuery,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

const SWITCH: &str = "LARP_SCRIPT_GUARD";
const NULL_PAGE_END: usize = 0x1_0000;

/// A place in the title's code and the bytes there.
struct Place<const N: usize>(usize, [u8; N]);

impl<const N: usize> Place<N> {
    fn is_in(&self, base: usize) -> bool {
        base.checked_add(self.0).and_then(read) == Some(self.1)
    }
}

/// `mov rdi, [r15]; mov rcx, rdi; vzeroupper`: the called object's class.
const CALL: Place<9> = Place(0x03de_5cea, [0x49, 0x8b, 0x3f, 0x48, 0x89, 0xf9, 0xc5, 0xf8, 0x77]);
/// Where the interpreter goes on after a call: `lea r12, [the steps]; jmp`.
const AFTER_CALL: Place<12> =
    Place(0x03de_5e47, [0x4c, 0x8d, 0x25, 0xb2, 0xda, 0x76, 0x02, 0xe9, 0xd2, 0x37, 0x00, 0x00]);
/// `cmp edx, [rax+8]; jae; imul edx, [rax+16]`: a list's length.
const LIST: Place<9> = Place(0x03de_39f1, [0x3b, 0x50, 0x08, 0x73, 0x11, 0x0f, 0xaf, 0x50, 0x10]);
/// Where it goes on after an entry: `add qword [r13], -8; jmp`.
const AFTER_LIST: Place<10> =
    Place(0x03de_82f7, [0x49, 0x83, 0x45, 0x00, 0xf8, 0xe9, 0x24, 0x13, 0x00, 0x00]);
/// The 32-bit load: `mov rcx, [r13]; mov rdx, [rcx-8]; mov edx, [rdx]; jmp`.
const LOAD: Place<15> = Place(
    0x03de_5028,
    [0x49, 0x8b, 0x4d, 0x00, 0x48, 0x8b, 0x51, 0xf8, 0x8b, 0x12, 0xe9, 0xab, 0x2d, 0x00, 0x00],
);
/// Its third instruction, the one that reads through the missing object.
const LOAD_READ: usize = LOAD.0 + 8;
/// A branch: goes on with the step at `rsi + rcx`.
const BRANCH: Place<22> = Place(
    0x03de_7e32,
    [
        0x4c, 0x8d, 0x7c, 0x0e, 0x02, 0x48, 0x8d, 0x04, 0x0e, 0xc4, 0xc1, 0x7b, 0x10, 0x07, 0x48,
        0x89, 0xc6, 0xe9, 0x03, 0xa8, 0xff, 0xff,
    ],
);
/// The interpreter's table of steps, in `r12`.
const STEPS: usize = 0x0655_3900;

/// Full `SCRIPT_VM` call-unwind metadata.
struct ScriptVm {
    body: std::ops::Range<usize>,
    thread_slot: usize,
    stack_slot: usize,
    stack_field: usize,
    state_field: usize,
    running: u8,
    returned: u8,
    exit: usize,
    return_slot: usize,
    called_from: usize,
    wrapper_slot: usize,
    wrapper_return: usize,
    code: &'static [(usize, &'static [u8])],
}

const SCRIPT_VM: ScriptVm = ScriptVm {
    body: 0x3de_256c..0x3de_9bab,
    thread_slot: 0x58,
    stack_slot: 0x70,
    stack_field: 0x90,
    state_field: 0x10,
    running: 1,
    returned: 2,
    exit: 0x3de_7d66,
    return_slot: 0x518,
    called_from: 0x3de_2054,
    wrapper_slot: 0x588,
    wrapper_return: 0x5_188f,
    code: &[
        (0x3de_256c, &[0x80, 0x79, 0x10, 0x01]),
        (0x3de_25d0, &[0x4c, 0x8d, 0xad, 0x90, 0x00, 0x00, 0x00]),
        (0x3de_25e1, &[0x48, 0x89, 0x6c, 0x24, 0x58, 0x4c, 0x89, 0x6c, 0x24, 0x70]),
        (0x3de_7d62, &[0xc6, 0x45, 0x10, 0x02, 0xc5, 0xf8, 0x77, 0xe8]),
        (0x3de_9bab, &[0xcc]),
        (0x3de_1f10, &[0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x30]),
        (0x3de_204f, &[0xe8, 0xec, 0x04, 0x00, 0x00]),
        (0x3de_206b, &[0x80, 0x7e, 0x10, 0x02]),
        (0x5_1872, &[0x8a, 0x5e, 0x10, 0xc6, 0x46, 0x10, 0x01]),
        (0x5_1888, &[0x41, 0xff, 0x92, 0x88, 0x00, 0x00, 0x00, 0x88, 0x5e, 0x10]),
    ],
};

#[derive(Clone, Copy)]
enum Holder {
    Rax,
    Rcx,
}

struct NullRead {
    at: usize,
    holder: Holder,
    field: usize,
    resume: usize,
    answer: Option<u8>,
    code: &'static [(usize, &'static [u8])],
}

/// Verified null-read sites not already hooked by `crashguards.rs`.
const NULL_READS: [NullRead; 4] = [
    // Character tasks lookup on a character with no task block yet.
    NullRead {
        at: 0x4be_bb60,
        holder: Holder::Rax,
        field: 0x650,
        resume: 0x4be_bbb1,
        answer: None,
        code: &[
            (0x4be_ba70, &[0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x28, 0x48, 0x85, 0xc9]),
            (
                0x4be_bb55,
                &[
                    0x8b, 0x8e, 0x9c, 0x00, 0x00, 0x00, 0xe8, 0x90, 0x55, 0x1b, 0x00, 0x48, 0x8b,
                    0x80, 0x50, 0x06, 0x00, 0x00,
                ],
            ),
            (0x4be_bbb1, &[0x31, 0xff, 0x89, 0xf8, 0x48, 0x83, 0xc4, 0x28, 0x5b, 0x5d, 0x5f, 0x5e, 0xc3]),
        ],
    },
    // Ground search under a character whose contact list is gone while its count is non-zero.
    NullRead {
        at: 0x33a_e9a0,
        holder: Holder::Rcx,
        field: 0x8,
        resume: 0x33a_e9d9,
        answer: Some(0),
        code: &[
            (0x33a_e304, &[0xe8, 0xe7, 0x05, 0x00, 0x00, 0x89, 0xc7]),
            (0x33a_e8f0, &[0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x70]),
            (0x33a_e923, &[0x0f, 0xb7, 0x5e, 0x1e, 0x66, 0x85, 0xdb, 0x0f, 0x84, 0xa3, 0x00, 0x00, 0x00]),
            (0x33a_e999, &[0x48, 0x8b, 0x0e, 0x48, 0xc1, 0xe0, 0x06, 0xc5, 0xfa, 0x10, 0x44, 0x01, 0x08]),
            (
                0x33a_e9d3,
                &[
                    0x66, 0x85, 0xdb, 0x0f, 0x95, 0xc0, 0x48, 0x83, 0xc4, 0x70, 0x5b, 0x5f, 0x5e,
                    0x41, 0x5e, 0x41, 0x5f, 0xc3,
                ],
            ),
        ],
    },
    // Ground answer under a character whose contact list is gone while its count is non-zero.
    NullRead {
        at: 0x33a_e356,
        holder: Holder::Rcx,
        field: 0x8,
        resume: 0x33a_e309,
        answer: Some(0),
        code: &[
            (0x33a_e260, &[0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x78]),
            (
                0x33a_e2bb,
                &[
                    0x83, 0x7e, 0x20, 0x04, 0x8a, 0x84, 0x24, 0xe8, 0x00, 0x00, 0x00, 0x75, 0x0f,
                    0x66, 0x83, 0x7e, 0x1e, 0x00, 0x74, 0x08, 0x84, 0xc0, 0x74, 0x3a, 0x31, 0xc0,
                    0xeb, 0x78,
                ],
            ),
            (0x33a_e304, &[0xe8, 0xe7, 0x05, 0x00, 0x00, 0x89, 0xc7, 0xeb, 0x7f]),
            (0x33a_e34f, &[0x48, 0x8b, 0x0e, 0x48, 0xc1, 0xe0, 0x06, 0xc5, 0xfa, 0x10, 0x44, 0x01, 0x08]),
            (
                0x33a_e38c,
                &[
                    0x8b, 0x4e, 0x18, 0xe8, 0x9c, 0x2d, 0xac, 0x01, 0x66, 0xc7, 0x46, 0x1e, 0x00,
                    0x00, 0xc7, 0x46, 0x20, 0x00, 0x00, 0x00, 0x00,
                ],
            ),
        ],
    },
    // Closest-contact choice when the contact list is gone while its count is non-zero.
    NullRead {
        at: 0x33a_db05,
        holder: Holder::Rax,
        field: 0x30,
        resume: 0x33a_dee9,
        answer: None,
        code: &[
            (
                0x33a_d9b0,
                &[
                    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48,
                    0x81, 0xec, 0x38, 0x01, 0x00, 0x00,
                ],
            ),
            (0x33a_da3f, &[0x66, 0x83, 0x7e, 0x1e, 0x00, 0x0f, 0x84, 0x9f, 0x04, 0x00, 0x00]),
            (
                0x33a_daf5,
                &[
                    0x48, 0x8b, 0x06, 0xc4, 0xc1, 0x78, 0x28, 0x06, 0x80, 0xbc, 0x24, 0xa8, 0x01,
                    0x00, 0x00, 0x00, 0xc5, 0xf8, 0x59, 0x44, 0x38, 0x10,
                ],
            ),
            (0x33a_dee9, &[0x31, 0xed, 0xc5, 0xf8, 0x28, 0xb4, 0x24, 0x90, 0x00, 0x00, 0x00]),
            (
                0x33a_df45,
                &[
                    0x89, 0xe8, 0x48, 0x81, 0xc4, 0x38, 0x01, 0x00, 0x00, 0x5b, 0x5d, 0x5f, 0x5e,
                    0x41, 0x5c, 0x41, 0x5d, 0x41, 0x5e, 0x41, 0x5f, 0xc3,
                ],
            ),
        ],
    },
];

impl NullRead {
    fn held(&self, ctx: &CONTEXT) -> u64 {
        match self.holder {
            Holder::Rax => ctx.Rax,
            Holder::Rcx => ctx.Rcx,
        }
    }

    fn resumes_at(
        &self,
        base: usize,
        rip: usize,
        held: u64,
        kind: usize,
        address: usize,
        read_bytes: &impl Fn(usize, &mut [u8]) -> bool,
    ) -> Option<usize> {
        if kind != 0 || held != 0 || address != self.field || rip != base.checked_add(self.at)? {
            return None;
        }
        if !code_holds(base, self.code, read_bytes) {
            return None;
        }
        base.checked_add(self.resume)
    }
}

/// The script with the clean-up, and its block of steps that releases a handle.
const RELEASE_SCRIPT: u32 = 0x6c65_3e50;
const RELEASES: [(usize, [u8; 50]); 2] = [(0x2c, release(0x7b, 0xb1)), (0x30, release(0xe6, 0x4d))];
const RELEASE_AT: usize = 11;

const fn release(local: u8, field: u8) -> [u8; 50] {
    [
        0x03, 0x8b, 0xd5, 0xa0, 0x87, local, 0x7d, 0x93, field, 0x6d, 0x7d, 0x81, 0xf7, 0xd2,
        0xdd, 0x0b, 0x81, 0xf7, 0xd2, 0xe2, 0x48, 0x7c, 0x94, 0xd7, 0x32, 0x58, 0xdc, 0x32, local,
        0x7d, 0x93, field, 0xdd, 0x0b, 0x9e, 0x12, 0xdc, 0x32, local, 0x7d, 0x93, field, 0x1f,
        0xcd, 0xa5, 0xd9, 0x5b, 0x22, 0xa4, 0xd0,
    ]
}

/// Tight-loop breaker state for repeated script faults.
const LOOP_PLACES: usize = 64;
const LOOP_PAUSE_US: u64 = 2_000;
const LOOP_LONGEST_US: u64 = 250_000;
const LOOP_LONGEST_ENDS_US: u64 = 2_000_000;
const LOOP_MOST: u64 = 4_096;
const LOOP_QUIET_US: u64 = 60_000_000;

#[derive(Clone, Copy, PartialEq, Eq)]
struct FaultSite {
    thread: usize,
    instruction: usize,
}

#[derive(Clone, Copy)]
struct Series {
    last: u64,
    busy: u64,
    count: u64,
}

impl Series {
    const NONE: Self = Self { last: 0, busy: 0, count: 0 };

    fn step(&mut self, now: u64) {
        let gap = if self.count == 0 { 0 } else { now.saturating_sub(self.last) };
        if gap < LOOP_PAUSE_US {
            self.busy += gap;
        } else {
            self.busy = self.busy.saturating_sub(gap);
            if self.busy == 0 {
                self.count = 0;
            }
        }
        self.last = now;
        self.count += 1;
    }

    fn goes_round(&self, scale: u64) -> bool {
        self.count > LOOP_MOST * scale || self.busy >= LOOP_LONGEST_US * scale
    }
}

#[derive(Clone, Copy)]
struct TrackedPlace {
    at: Option<FaultSite>,
    series: Series,
    loops: bool,
}

impl TrackedPlace {
    const FREE: Self = Self { at: None, series: Series::NONE, loops: false };
}

struct Turns {
    all: Series,
    ends: Series,
    places: [TrackedPlace; LOOP_PLACES],
}

impl Turns {
    const fn new() -> Self {
        Self {
            all: Series::NONE,
            ends: Series::NONE,
            places: [TrackedPlace::FREE; LOOP_PLACES],
        }
    }

    fn slot(&mut self, at: FaultSite) -> usize {
        if let Some(i) = self.places.iter().position(|p| p.at == Some(at)) {
            return i;
        }
        let i = (0..LOOP_PLACES)
            .min_by_key(|&i| (self.places[i].at.is_some(), self.places[i].series.last))
            .unwrap_or(0);
        self.places[i] = TrackedPlace { at: Some(at), ..TrackedPlace::FREE };
        i
    }

    fn allow_skip(&mut self, at: FaultSite, now: u64) -> bool {
        let i = self.slot(at);
        let place = &mut self.places[i];
        if place.loops && now.saturating_sub(place.series.last) < LOOP_QUIET_US {
            place.series.last = now;
            return false;
        }
        place.series.step(now);
        self.all.step(now);
        place.loops = place.series.goes_round(1) || self.all.goes_round(8);
        !place.loops
    }

    fn allow_end(&mut self, now: u64) -> bool {
        self.ends.step(now);
        self.ends.busy < LOOP_LONGEST_ENDS_US
    }
}

static TURNS: Mutex<Turns> = Mutex::new(Turns::new());

fn now_us() -> u64 {
    static STARTED: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    STARTED.get_or_init(Instant::now).elapsed().as_micros() as u64
}

fn switch_enabled(value: Option<&str>) -> bool {
    !matches!(
        value.map(str::trim).map(str::to_ascii_lowercase).as_deref(),
        Some("0" | "off" | "false" | "no")
    )
}

/// The mapped image, or 0 while the guard is off.
static BASE: AtomicUsize = AtomicUsize::new(0);
static VM_READY: AtomicBool = AtomicBool::new(false);

/// What was met of one kind: how often, and the last script and place in it.
struct Met {
    times: AtomicU64,
    script: AtomicU32,
    at: AtomicU32,
}

const CALLS: usize = 0;
const LISTS: usize = 1;
const HANDLES: usize = 2;
const LEFT: usize = 3;
const UNWOUND: usize = 4;
const NULL_READ_COUNT: usize = 5;

const KINDS: [&str; 6] = [
    "a method called on an object that is gone was answered 0",
    "an entry of a list that is not there was answered 0",
    "a handle of an object that is gone was not released",
    "a method called on an object that is gone could not be answered, so the game ends",
    "a script call was unwound after a null-page fault or integer divide-by-zero",
    "a verified null-read site returned its safe fallback value",
];

static MET: [Met; 6] = [const {
    Met { times: AtomicU64::new(0), script: AtomicU32::new(0), at: AtomicU32::new(0) }
}; 6];

/// One kind of step the guard has met.
#[derive(Debug, Clone, Copy)]
pub struct ScriptGuardSeen {
    pub what: &'static str,
    pub times: u64,
    /// The last script it was met in, and the offset in that script.
    pub script: u32,
    pub at: u32,
}

/// What the guard has met so far, of every kind.
pub fn script_guard_seen() -> [ScriptGuardSeen; 6] {
    std::array::from_fn(|i| ScriptGuardSeen {
        what: KINDS[i],
        times: MET[i].times.load(Relaxed),
        script: MET[i].script.load(Relaxed),
        at: MET[i].at.load(Relaxed),
    })
}

/// Turns the guard on for the supported build mapped at `base`, if its code is
/// verified and `LARP_SCRIPT_GUARD` is not disabled. The caller has checked the
/// image's hash.
pub fn script_guard(base: usize) -> bool {
    if !switch_enabled(std::env::var(SWITCH).ok().as_deref()) {
        BASE.store(0, Relaxed);
        VM_READY.store(false, Relaxed);
        return false;
    }
    let known = CALL.is_in(base)
        && AFTER_CALL.is_in(base)
        && LIST.is_in(base)
        && AFTER_LIST.is_in(base)
        && LOAD.is_in(base)
        && BRANCH.is_in(base);
    let vm_ok = code_holds(base, SCRIPT_VM.code, &read_slice);
    VM_READY.store(known && vm_ok, Relaxed);
    BASE.store(if known { base } else { 0 }, Relaxed);
    known
}

/// `N` bytes at `at`, or `None` where nothing is mapped.
pub(crate) fn read<const N: usize>(at: usize) -> Option<[u8; N]> {
    let mut bytes = [0; N];
    let mut done = 0;
    // SAFETY: the system checks the source; the destination is `N` live bytes.
    let ok = unsafe {
        ReadProcessMemory(
            GetCurrentProcess(),
            at as *const _,
            bytes.as_mut_ptr().cast(),
            N,
            &mut done,
        )
    };
    (ok != 0 && done == N).then_some(bytes)
}

fn read_slice(at: usize, buf: &mut [u8]) -> bool {
    let mut done = 0;
    // SAFETY: the system checks the source; `buf` is live writable memory.
    let ok = unsafe {
        ReadProcessMemory(
            GetCurrentProcess(),
            at as *const _,
            buf.as_mut_ptr().cast(),
            buf.len(),
            &mut done,
        )
    };
    ok != 0 && done == buf.len()
}

fn code_holds(
    base: usize,
    code: &[(usize, &[u8])],
    read_bytes: &impl Fn(usize, &mut [u8]) -> bool,
) -> bool {
    let mut found = [0u8; 48];
    code.iter().all(|&(rva, want)| {
        let Some(dst) = found.get_mut(..want.len()) else { return false };
        base.checked_add(rva).is_some_and(|at| read_bytes(at, dst)) && dst == want
    })
}

fn word(at: usize, offset: usize) -> Option<usize> {
    read(at.checked_add(offset)?).map(usize::from_le_bytes)
}

fn word_with(at: usize, read_bytes: &impl Fn(usize, &mut [u8]) -> bool) -> Option<usize> {
    let mut bytes = [0u8; 8];
    read_bytes(at, &mut bytes).then(|| usize::from_le_bytes(bytes))
}

fn writable(address: usize) -> bool {
    let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    let n = unsafe { VirtualQuery(address as *const _, &mut info, size_of_val(&info)) };
    n != 0
        && info.State == MEM_COMMIT
        && info.Protect & PAGE_GUARD == 0
        && matches!(info.Protect & 0xff, PAGE_READWRITE | PAGE_EXECUTE_READWRITE)
}

fn set_top(ctx: &CONTEXT, top: usize) -> bool {
    let mut done = 0;
    // SAFETY: the system checks the destination; the source is a live word.
    let ok = unsafe {
        WriteProcessMemory(
            GetCurrentProcess(),
            ctx.R13 as *const _,
            (&raw const top).cast(),
            size_of::<usize>(),
            &mut done,
        )
    };
    ok != 0 && done == size_of::<usize>()
}

fn script(ctx: &CONTEXT) -> Option<(u32, u32)> {
    let program = word(ctx.Rsp as usize, 0x50)?;
    let id = u32::from_le_bytes(read(program.checked_add(0x10)?)?);
    let at = (ctx.Rsi as usize).checked_sub(word(program, 0xe8)?)?;
    Some((id, u32::try_from(at).ok()?))
}

fn step(b: [u8; 2]) -> u16 {
    u16::from_le_bytes(b).wrapping_mul(0x3315)
}

fn tests_the_answer(next: [u8; 4]) -> bool {
    match step([next[0], next[1]]) {
        0x9f..=0xa4 => true,
        0x21..=0x2b => (0xa5..=0xb5).contains(&step([next[2], next[3]])),
        _ => false,
    }
}

#[derive(Debug, PartialEq, Eq)]
struct ScriptCallEnd {
    thread: usize,
    resume: usize,
}

fn running_thread(
    vm: &ScriptVm,
    base: usize,
    rsp: usize,
    read_bytes: &impl Fn(usize, &mut [u8]) -> bool,
) -> Option<usize> {
    if !code_holds(base, vm.code, read_bytes) {
        return None;
    }
    let thread = word_with(rsp.checked_add(vm.thread_slot)?, read_bytes)?;
    let stack = word_with(rsp.checked_add(vm.stack_slot)?, read_bytes)?;
    let mut state = [0u8];
    let runs = thread >= NULL_PAGE_END
        && stack == thread.checked_add(vm.stack_field)?
        && read_bytes(thread.checked_add(vm.state_field)?, &mut state)
        && state[0] == vm.running;
    runs.then_some(thread)
}

fn end_from(
    vm: &ScriptVm,
    base: usize,
    rip: usize,
    rsp: usize,
    read_bytes: &impl Fn(usize, &mut [u8]) -> bool,
) -> Option<ScriptCallEnd> {
    if !vm.body.contains(&rip.checked_sub(base)?) {
        return None;
    }
    let thread = running_thread(vm, base, rsp, read_bytes)?;
    let called = word_with(rsp.checked_add(vm.return_slot)?, read_bytes)?
        == base.checked_add(vm.called_from)?
        && word_with(rsp.checked_add(vm.wrapper_slot)?, read_bytes)?
            == base.checked_add(vm.wrapper_return)?;
    called.then_some(ScriptCallEnd { thread, resume: base.checked_add(vm.exit)? })
}

fn record(kind: usize, place: (u32, u32)) {
    MET[kind].script.store(place.0, Relaxed);
    MET[kind].at.store(place.1, Relaxed);
    MET[kind].times.fetch_add(1, Relaxed);
}

fn unwind_script_call(base: usize, ctx: &mut CONTEXT) -> bool {
    if !VM_READY.load(Relaxed) {
        return false;
    }
    let Some(end) = end_from(&SCRIPT_VM, base, ctx.Rip as usize, ctx.Rsp as usize, &read_slice)
    else {
        return false;
    };
    let state_addr = end.thread + SCRIPT_VM.state_field;
    if !writable(state_addr) {
        return false;
    }
    let allow = TURNS.try_lock().map_or(true, |mut turns| turns.allow_end(now_us()));
    if !allow {
        return false;
    }
    // SAFETY: `writable(state_addr)` verified committed RW memory for this live script thread.
    unsafe { (state_addr as *mut u8).write_volatile(SCRIPT_VM.returned) };
    ctx.Rip = end.resume as u64;
    let place = script(ctx).unwrap_or((0, (ctx.Rip as usize).wrapping_sub(base) as u32));
    record(UNWOUND, place);
    true
}

fn recover_null_read(base: usize, address: usize, ctx: &mut CONTEXT) -> bool {
    let rip = ctx.Rip as usize;
    let Some(case) = NULL_READS
        .iter()
        .find(|c| address == c.field && c.held(ctx) == 0 && rip == base.wrapping_add(c.at))
    else {
        return false;
    };
    let Some(resume) = case.resumes_at(base, rip, case.held(ctx), 0, address, &read_slice) else {
        return false;
    };
    if let Some(answer) = case.answer {
        ctx.Rax = u64::from(answer);
    }
    ctx.Rip = resume as u64;
    record(NULL_READ_COUNT, (0, case.at as u32));
    true
}

/// For the exception handler: whether `ctx` now goes on past the fault. If not,
/// nothing was changed.
pub(crate) fn recover(fault: &EXCEPTION_RECORD, ctx: &mut CONTEXT) -> bool {
    let base = BASE.load(Relaxed);
    if base == 0
        || fault.ExceptionFlags != 0
        || fault.ExceptionAddress as usize != ctx.Rip as usize
    {
        return false;
    }
    if fault.ExceptionCode == EXCEPTION_INT_DIVIDE_BY_ZERO {
        return unwind_script_call(base, ctx);
    }
    if fault.ExceptionCode != EXCEPTION_ACCESS_VIOLATION || fault.NumberParameters != 2 {
        return false;
    }
    let kind = fault.ExceptionInformation[0];
    let address = fault.ExceptionInformation[1];
    if kind == 0 {
        let met = match (ctx.Rip as usize).wrapping_sub(base) {
            rva if rva == CALL.0 => call(base, address, ctx),
            rva if rva == LIST.0 => list(base, address, ctx),
            rva if rva == LOAD_READ => handle(base, address, ctx),
            _ => None,
        };
        if let Some((met_kind, place)) = met {
            let site = FaultSite { thread: ctx.Rsp as usize, instruction: ctx.Rsi as usize };
            let allow = TURNS
                .try_lock()
                .map_or(true, |mut turns| turns.allow_skip(site, now_us()));
            if allow {
                record(met_kind, place);
                return met_kind != LEFT;
            }
            return unwind_script_call(base, ctx);
        }
        if recover_null_read(base, address, ctx) {
            return true;
        }
    }
    if matches!(kind, 0 | 1) && address < NULL_PAGE_END {
        return unwind_script_call(base, ctx);
    }
    false
}

type Answered = Option<(usize, (u32, u32))>;

fn call(base: usize, address: usize, ctx: &mut CONTEXT) -> Answered {
    if address != 0 || ctx.R15 != 0 || !(1..=255).contains(&ctx.R14) {
        return None;
    }
    let thread = word(ctx.Rsp as usize, 0x58)?;
    let next = ctx.Rsi as usize;
    if thread.checked_add(0x90)? != ctx.R13 as usize || word(word(thread, 0x48)?, 0)? != next {
        return None;
    }
    let arguments = word(thread, 0x90)?.checked_sub(ctx.R14 as usize * 8)?;
    if !arguments.is_multiple_of(8) || word(arguments, 0)? != 0 {
        return None;
    }
    let place = script(ctx)?;
    if !tests_the_answer(read(next)?) {
        return Some((LEFT, place));
    }
    if !set_top(ctx, arguments + 8) {
        return None;
    }
    ctx.Rbp = thread as u64;
    ctx.Rdi = ctx.R14 * 8;
    ctx.Rip = (base + AFTER_CALL.0) as u64;
    Some((CALLS, place))
}

fn list(base: usize, address: usize, ctx: &mut CONTEXT) -> Answered {
    if address != 8 || ctx.Rax != 0 {
        return None;
    }
    let place = ctx.Rcx as usize;
    if word(ctx.R13 as usize, 0)? != place.checked_add(16)? || word(place, 0)? != 0 {
        return None;
    }
    let place = script(ctx)?;
    ctx.Rip = (base + AFTER_LIST.0) as u64;
    Some((LISTS, place))
}

fn handle(base: usize, address: usize, ctx: &mut CONTEXT) -> Answered {
    let (_, block) = RELEASES.iter().find(|(field, _)| *field == address)?;
    let thread = word(ctx.Rsp as usize, 0x58)?;
    let stack = thread.checked_add(0x90)?;
    let top = word(stack, 0)?;
    let slot = top.checked_sub(8)?;
    let start = (ctx.Rsi as usize).checked_sub(RELEASE_AT)?;
    let place = script(ctx)?;
    let sound = ctx.R13 as usize == stack
        && ctx.Rbp as usize == thread
        && ctx.R12 as usize == base + STEPS
        && ctx.Rcx as usize == top
        && ctx.Rdx as usize == address
        && word(slot, 0)? == address
        && place.0 == RELEASE_SCRIPT
        && read(start)? == *block;
    if !sound || !set_top(ctx, slot) {
        return None;
    }
    ctx.Rcx = (block.len() - RELEASE_AT) as u64;
    ctx.Rip = (base + BRANCH.0) as u64;
    Some((HANDLES, place))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Memory(Vec<(usize, Vec<u8>)>);

    impl Memory {
        fn of_script_call(base: usize, rsp: usize, thread: usize) -> Self {
            let mut regions: Vec<(usize, Vec<u8>)> =
                SCRIPT_VM.code.iter().map(|&(rva, bytes)| (base + rva, bytes.to_vec())).collect();
            let mut put_word = |at: usize, value: usize| {
                regions.push((at, value.to_le_bytes().to_vec()));
            };
            put_word(rsp + 0x58, thread);
            put_word(rsp + 0x70, thread + 0x90);
            put_word(rsp + 0x518, base + 0x3de_2054);
            put_word(rsp + 0x588, base + 0x5_188f);
            regions.push((thread + 0x10, vec![1]));
            Self(regions)
        }

        fn read(&self, at: usize, buf: &mut [u8]) -> bool {
            let Some((start, bytes)) =
                self.0.iter().find(|(start, b)| at >= *start && at + buf.len() <= start + b.len())
            else {
                return false;
            };
            buf.copy_from_slice(&bytes[at - start..at - start + buf.len()]);
            true
        }
    }

    fn bytes_of(number: u16) -> [u8; 2] {
        (0..=u16::MAX).map(u16::to_le_bytes).find(|&b| step(b) == number).unwrap()
    }

    #[test]
    fn only_a_test_right_after_the_call_counts() {
        let four = |a: u16, b: u16| {
            let (a, b) = (bytes_of(a), bytes_of(b));
            [a[0], a[1], b[0], b[1]]
        };
        assert!(tests_the_answer(four(0x9f, 0)));
        assert!(tests_the_answer(four(0xa4, 0)));
        assert!(tests_the_answer(four(0x21, 0xa5)));
        assert!(!tests_the_answer(four(0x21, 0x9f)));
        assert!(!tests_the_answer(four(0x9e, 0x9f)));
        assert!(!tests_the_answer(four(0xa5, 0xa5)));
    }

    #[test]
    fn the_two_releases_differ_in_local_and_field_alone() {
        let (a, b) = (&RELEASES[0].1, &RELEASES[1].1);
        let differ: Vec<_> = (0..a.len()).filter(|&i| a[i] != b[i]).collect();
        assert_eq!(differ, [5, 8, 28, 31, 38, 41]);
        assert!(RELEASE_AT < a.len());
    }

    #[test]
    fn nothing_is_answered_while_the_guard_is_off() {
        let mut ctx = CONTEXT::default();
        assert!(!recover(&Default::default(), &mut ctx));
    }

    #[test]
    fn script_vm_unwind_matches_expected_frame() {
        let (base, rsp, thread) = (0x7ffd_2f09_0000, 0x0084_b54f_df30, 0x0009_3aba_1230);
        let mem = Memory::of_script_call(base, rsp, thread);
        assert_eq!(
            end_from(&SCRIPT_VM, base, base + 0x3de_5030, rsp, &|at, b| mem.read(at, b)),
            Some(ScriptCallEnd { thread, resume: base + 0x3de_7d66 })
        );
        assert!(end_from(&SCRIPT_VM, base, base + 0x3de_2563, rsp, &|at, b| mem.read(at, b)).is_none());
        assert!(end_from(&SCRIPT_VM, base, base + 0x3de_9bab, rsp, &|at, b| mem.read(at, b)).is_none());
    }

    #[test]
    fn verified_null_reads_resume_at_expected_targets() {
        let base = 0x7ffb_61c2_0000;
        let expected = [
            (0x4be_bb60, 0x650, 0x4be_bbb1, None),
            (0x33a_e9a0, 0x8, 0x33a_e9d9, Some(0)),
            (0x33a_e356, 0x8, 0x33a_e309, Some(0)),
            (0x33a_db05, 0x30, 0x33a_dee9, None),
        ];
        for (case, (at, field, resume, answer)) in NULL_READS.iter().zip(expected) {
            let regions: Vec<(usize, Vec<u8>)> =
                case.code.iter().map(|&(rva, b)| (base + rva, b.to_vec())).collect();
            let reader = |addr: usize, buf: &mut [u8]| {
                let Some((s, b)) = regions.iter().find(|(s, b)| addr >= *s && addr + buf.len() <= s + b.len()) else {
                    return false;
                };
                buf.copy_from_slice(&b[addr - s..addr - s + buf.len()]);
                true
            };
            assert_eq!(case.resumes_at(base, base + at, 0, 0, field, &reader), Some(base + resume));
            assert_eq!(case.resumes_at(base, base + at, 1, 0, field, &reader), None);
            assert_eq!(case.resumes_at(base, base + at, 0, 1, field, &reader), None);
            assert_eq!(case.answer, answer);
        }
    }

    #[test]
    fn loop_breaker_trips_on_tight_repeats_and_respects_switch() {
        let mut turns = Turns::new();
        let site = FaultSite { thread: 0x1000, instruction: 0x2000 };
        assert!(turns.allow_skip(site, 0));
        for i in 1..=LOOP_MOST {
            let _ = turns.allow_skip(site, i * 10);
        }
        assert!(!turns.allow_skip(site, (LOOP_MOST + 1) * 10));
        assert!(switch_enabled(None));
        assert!(switch_enabled(Some("1")));
        assert!(!switch_enabled(Some("0")));
        assert!(!switch_enabled(Some("off")));
    }
}
