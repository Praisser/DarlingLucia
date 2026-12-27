//! Script steps on an object that is gone, answered instead of ending the game.
//!
//! The title's script interpreter does not look whether there is an object
//! before three of its steps read it. A mission whose object is gone by then
//! ends the game with a read of a null page. Each of the three has an answer
//! that scripts are written for:
//!
//! 1. **A method called on no object** (`+0x3de5cea`). Where the script's next
//!    step tests the answer, the answer is 0: the arguments come off the
//!    script's stack but for the first slot, which is the missing object and so
//!    is 0 already, and the interpreter goes on as after any call. A call whose
//!    answer is not tested at once is left to end the game: whether it has an
//!    answer is not known there, and a stack off by one does harm later.
//! 2. **An entry of a list that is not there** (`+0x3de39f1`). The interpreter
//!    answers 0 for a number past a list's end; a missing list is a list with
//!    nothing in it.
//! 3. **A handle released through no object** (`+0x3de5030`), in the clean-up of
//!    one script: `if (d.handle != 0) { d.handle = 0; release(d.handle) }`. It
//!    goes on where its own "handle is 0" goes.
//!
//! All three are answered in the vectored exception handler, which looks at the
//! title's live code, the interpreter's registers and the script thread first.
//! It takes no lock, allocates nothing and only counts; [`script_guard_seen`]
//! is for a normal thread that says it in the log.

use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed};

use windows_sys::Win32::Foundation::EXCEPTION_ACCESS_VIOLATION;
use windows_sys::Win32::System::Diagnostics::Debug::{
    CONTEXT, EXCEPTION_RECORD, ReadProcessMemory, WriteProcessMemory,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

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
        0x4c, 0x8d, 0x7c, 0x0e, 0x02, 0x48, 0x8d, 0x04, 0x0e, 0xc4, 0xc1, 0x7b, 0x10, 0x07, 0x48, 0x89,
        0xc6, 0xe9, 0x03, 0xa8, 0xff, 0xff,
    ],
);
/// The interpreter's table of steps, in `r12`.
const STEPS: usize = 0x0655_3900;

/// The script with the clean-up, and its block of steps that releases a handle,
/// once for each of two handles: they differ in the local that holds the object
/// and in the field. With each the field's offset, which is the address read.
const RELEASE_SCRIPT: u32 = 0x6c65_3e50;
const RELEASES: [(usize, [u8; 50]); 2] = [(0x2c, release(0x7b, 0xb1)), (0x30, release(0xe6, 0x4d))];
/// How far into the block the interpreter is at the load.
const RELEASE_AT: usize = 11;

const fn release(local: u8, field: u8) -> [u8; 50] {
    [
        0x03, 0x8b, 0xd5, 0xa0, 0x87, local, 0x7d, 0x93, field, 0x6d, 0x7d, 0x81, 0xf7, 0xd2, 0xdd, 0x0b,
        0x81, 0xf7, 0xd2, 0xe2, 0x48, 0x7c, 0x94, 0xd7, 0x32, 0x58, 0xdc, 0x32, local, 0x7d, 0x93, field,
        0xdd, 0x0b, 0x9e, 0x12, 0xdc, 0x32, local, 0x7d, 0x93, field, 0x1f, 0xcd, 0xa5, 0xd9, 0x5b, 0x22,
        0xa4, 0xd0,
    ]
}

/// The mapped image, or 0 while the guard is off.
static BASE: AtomicUsize = AtomicUsize::new(0);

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
/// What each kind is, for the log.
const KINDS: [&str; 4] = [
    "a method called on an object that is gone was answered 0",
    "an entry of a list that is not there was answered 0",
    "a handle of an object that is gone was not released",
    "a method called on an object that is gone could not be answered, so the game ends",
];

static MET: [Met; 4] =
    [const { Met { times: AtomicU64::new(0), script: AtomicU32::new(0), at: AtomicU32::new(0) } }; 4];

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
pub fn script_guard_seen() -> [ScriptGuardSeen; 4] {
    std::array::from_fn(|i| ScriptGuardSeen {
        what: KINDS[i],
        times: MET[i].times.load(Relaxed),
        script: MET[i].script.load(Relaxed),
        at: MET[i].at.load(Relaxed),
    })
}

/// Turns the guard on for the supported build mapped at `base`, if its code is
/// the one these places are of. Whether it is on. The caller has checked the
/// image's hash.
pub fn script_guard(base: usize) -> bool {
    let known = CALL.is_in(base)
        && AFTER_CALL.is_in(base)
        && LIST.is_in(base)
        && AFTER_LIST.is_in(base)
        && LOAD.is_in(base)
        && BRANCH.is_in(base);
    BASE.store(if known { base } else { 0 }, Relaxed);
    known
}

/// `N` bytes at `at`, or `None` where nothing is mapped.
fn read<const N: usize>(at: usize) -> Option<[u8; N]> {
    let mut bytes = [0; N];
    let mut done = 0;
    // SAFETY: the system checks the source; the destination is `N` live bytes.
    let ok = unsafe {
        ReadProcessMemory(GetCurrentProcess(), at as *const _, bytes.as_mut_ptr().cast(), N, &mut done)
    };
    (ok != 0 && done == N).then_some(bytes)
}

fn word(at: usize, offset: usize) -> Option<usize> {
    read(at.checked_add(offset)?).map(usize::from_le_bytes)
}

/// The top of the script's stack, which `r13` points at: one aligned word, so
/// all of it is written or nothing.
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

/// The running script and the offset of its next step, from the interpreter's
/// frame.
fn script(ctx: &CONTEXT) -> Option<(u32, u32)> {
    let program = word(ctx.Rsp as usize, 0x50)?;
    let id = u32::from_le_bytes(read(program.checked_add(0x10)?)?);
    let at = (ctx.Rsi as usize).checked_sub(word(program, 0xe8)?)?;
    Some((id, u32::try_from(at).ok()?))
}

/// The number of the step whose first two bytes are `b`, as the interpreter
/// finds it (`+0x3de2671`).
fn step(b: [u8; 2]) -> u16 {
    u16::from_le_bytes(b).wrapping_mul(0x3315)
}

/// Whether the steps at `next` test the answer of the call before them: a jump
/// on the top of the stack, or a small number pushed (no operands) and a jump
/// on the two compared.
fn tests_the_answer(next: [u8; 4]) -> bool {
    match step([next[0], next[1]]) {
        0x9f..=0xa4 => true,
        0x21..=0x2b => (0xa5..=0xb5).contains(&step([next[2], next[3]])),
        _ => false,
    }
}

/// For the exception handler: whether `ctx` now goes on past the fault. If not,
/// nothing was changed.
pub(crate) fn recover(fault: &EXCEPTION_RECORD, ctx: &mut CONTEXT) -> bool {
    let base = BASE.load(Relaxed);
    if base == 0
        || fault.ExceptionCode != EXCEPTION_ACCESS_VIOLATION
        || fault.ExceptionFlags != 0
        || fault.NumberParameters != 2
        || fault.ExceptionInformation[0] != 0
        || fault.ExceptionAddress as usize != ctx.Rip as usize
    {
        return false;
    }
    let address = fault.ExceptionInformation[1];
    let met = match (ctx.Rip as usize).wrapping_sub(base) {
        rva if rva == CALL.0 => call(base, address, ctx),
        rva if rva == LIST.0 => list(base, address, ctx),
        rva if rva == LOAD_READ => handle(base, address, ctx),
        _ => None,
    };
    let Some((kind, (script, at))) = met else { return false };
    MET[kind].script.store(script, Relaxed);
    MET[kind].at.store(at, Relaxed);
    MET[kind].times.fetch_add(1, Relaxed);
    kind != LEFT
}

type Answered = Option<(usize, (u32, u32))>;

fn call(base: usize, address: usize, ctx: &mut CONTEXT) -> Answered {
    // The count of arguments is a byte of the step; the object is the first.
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
    // As a call that came back leaves them.
    ctx.Rbp = thread as u64;
    ctx.Rdi = ctx.R14 * 8;
    ctx.Rip = (base + AFTER_CALL.0) as u64;
    Some((CALLS, place))
}

fn list(base: usize, address: usize, ctx: &mut CONTEXT) -> Answered {
    if address != 8 || ctx.Rax != 0 {
        return None;
    }
    // The list lies two places below the stack's top, as the 0 it is: the
    // answer is in its place already.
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
    // The load's address is the one value the block has on the stack there.
    if !sound || !set_top(ctx, slot) {
        return None;
    }
    ctx.Rcx = (block.len() - RELEASE_AT) as u64;
    ctx.Rip = (base + BRANCH.0) as u64;
    Some((HANDLES, place))
}

#[cfg(test)]
mod tests {
    use super::{RELEASE_AT, RELEASES, step, tests_the_answer};

    /// The two bytes whose step is `number`: the multiplier is odd, so there is
    /// one for each.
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
        let mut ctx = windows_sys::Win32::System::Diagnostics::Debug::CONTEXT::default();
        assert!(!super::recover(&Default::default(), &mut ctx));
    }
}
