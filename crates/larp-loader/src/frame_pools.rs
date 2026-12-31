//! A thread that asks a frame pool for room before the pools are set up waits for them.
//!
//! The six pools each frame's memory is taken from keep what they have left in a word each. The
//! title's start writes the words on one thread while others begin: one that asks first reads 0,
//! which is no pool at all, and the title ends itself at an `int3` (`+0x31f50`). The rest of the pool
//! is written moments later: its word, its base, its offset, its first buffer, in that order. The
//! thread waits here for all of them, 1 ms at a time for at most 10 s.
//!
//! The title took a lock right before the stop and gives it back right behind it, so that is where
//! the thread goes on, with a 0 for the word it read. The title then finds the word changed and
//! begins anew with the word as it is. What it had worked out of the pool before (`rbx`) is worked
//! out again here.
//!
//! A pool that is set up and has no room is left to the title. The code is compared as the wait is
//! turned on and before each wait. Adapted from another GPL-3.0-or-later project.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{EXCEPTION_BREAKPOINT, GetLastError, SetLastError};
use windows_sys::Win32::System::Diagnostics::Debug::{CONTEXT, EXCEPTION_RECORD};

use crate::script_guard::read;

/// The pools' words.
const WORDS: usize = 0x077a_e340;
const POOLS: u64 = 6;
/// `lea rax, [WORDS]; mov r14, [rax+r12*8]`.
const LOOK: usize = 0x0003_1ee0;
const LOOK_CODE: [u8; 11] = [0x48, 0x8d, 0x05, 0x59, 0xc4, 0x77, 0x07, 0x4e, 0x8b, 0x34, 0xe0];
/// `mov rcx, rbp; call` (the lock), the stop, `mov rcx, rbp; call` (given back), `jmp` to the compare.
const LOCK: usize = 0x0003_1f48;
const LOCK_CODE: [u8; 19] = [
    0x48, 0x89, 0xe9, 0xe8, 0xf0, 0x2b, 0xfd, 0xff, 0xcc, 0x48, 0x89, 0xe9, 0xe8, 0x57, 0xbb, 0xd6, 0x04, 0xeb, 0xc3,
];
const STOP: usize = 0x0003_1f50;
/// By pool: how many buffers it has (`u32`), its offset (`u32`), its base, its first buffer (three a pool).
const COUNTS: usize = 0x077a_e280;
const OFFSETS: usize = 0x077a_e2a0;
const BASES: usize = 0x077a_e310;
const BUFFERS: usize = 0x077a_e1d0;
/// The longest wait; then the game ends where it did.
const WAIT_MOST: Duration = Duration::from_secs(10);

/// The image the wait is on for, 0 for none.
static BASE: AtomicUsize = AtomicUsize::new(0);
static WAITED: AtomicU64 = AtomicU64::new(0);

/// Turns the wait on for the supported build mapped at `base`, if its code is the code read. Whether
/// it is on. The caller has checked the image's hash; no title code runs yet.
pub fn frame_pool_wait(base: usize) -> bool {
    let known = known(base);
    BASE.store(if known { base } else { 0 }, Relaxed);
    known
}

/// How often a thread waited.
pub fn frame_pool_waits() -> u64 {
    WAITED.load(Relaxed)
}

fn known(base: usize) -> bool {
    base != 0 && read(base + LOOK) == Some(LOOK_CODE) && read(base + LOCK) == Some(LOCK_CODE)
}

/// For the exception handler: whether `ctx` now goes on behind the stop. If not, nothing was changed.
pub(crate) fn recover(fault: &EXCEPTION_RECORD, ctx: &mut CONTEXT) -> bool {
    let base = BASE.load(Relaxed);
    if base == 0 || fault.ExceptionCode != EXCEPTION_BREAKPOINT {
        return false;
    }
    // SAFETY: this thread's last error, which the title's code must not see change.
    let last = unsafe { GetLastError() };
    let waited = wait(base, fault, ctx, WAIT_MOST, || std::thread::sleep(Duration::from_millis(1)));
    // SAFETY: as above.
    unsafe { SetLastError(last) };
    if waited {
        WAITED.fetch_add(1, Relaxed);
    }
    waited
}

/// Whether the pool came; `false`, with `ctx` as it was, for any other stop and for a pool still
/// not there after `most`.
fn wait(base: usize, fault: &EXCEPTION_RECORD, ctx: &mut CONTEXT, most: Duration, mut pause: impl FnMut()) -> bool {
    // Windows reports the `int3` itself, some others the byte after it.
    let stops = |at: usize| matches!(at.checked_sub(base), Some(rva) if rva == STOP || rva == STOP + 1);
    if fault.ExceptionCode != EXCEPTION_BREAKPOINT
        || fault.ExceptionFlags != 0
        || !stops(fault.ExceptionAddress as usize)
        || !stops(ctx.Rip as usize)
        // A word that was there is a pool with no room.
        || ctx.R14 != 0
        || ctx.R12 >= POOLS
        || !known(base)
    {
        return false;
    }
    let pool = ctx.R12 as usize;
    let long = |at: usize| read(base + at).map(u64::from_le_bytes);
    let word = |at: usize| read(base + at).map(|b| u64::from(u32::from_le_bytes(b)));
    // Its base is written after its word: with a base and no word it is a pool that was used up.
    if long(BASES + 8 * pool).is_none_or(|b| b != 0) && long(WORDS + 8 * pool) == Some(0) {
        return false;
    }
    let began = Instant::now();
    loop {
        let (Some(left), Some(start), Some(first), Some(count)) =
            (long(WORDS + 8 * pool), long(BASES + 8 * pool), long(BUFFERS + 24 * pool), word(COUNTS + 4 * pool))
        else {
            return false;
        };
        if left != 0 && start != 0 && (first != 0 || count == 0) {
            // (One more, for the offset of a pool with no buffer to tell that it is there.)
            pause();
            let Some(offset) = word(OFFSETS + 4 * pool) else { return false };
            ctx.Rbx = offset.wrapping_add(start).wrapping_sub(first);
            (ctx.R14, ctx.R15, ctx.Rip) = (0, 0, (base + STOP + 1) as u64);
            return true;
        }
        if began.elapsed() >= most {
            return false;
        }
        pause();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_titles_code_leads_to_these_places() {
        let rel = |code: &[u8], at: usize| i32::from_le_bytes(code[at..at + 4].try_into().unwrap()) as isize;
        assert_eq!((LOOK + 7).wrapping_add_signed(rel(&LOOK_CODE, 3)), WORDS);
        assert_eq!(LOCK_CODE[STOP - LOCK], 0xcc);
        assert_eq!((LOCK + 19).wrapping_add_signed(LOCK_CODE[18] as i8 as isize), 0x3_1f1e, "the compare");
    }

    #[test]
    fn a_thread_waits_for_the_whole_pool_and_goes_on_where_the_lock_is_given_back() {
        let mut image = vec![0u8; WORDS + 8 * POOLS as usize];
        let base = image.as_mut_ptr() as usize;
        // SAFETY (all): inside the image, which nothing else uses.
        let bytes = |at: usize, code: &[u8]| unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), (base + at) as *mut u8, code.len()) };
        let put = |at: usize, value: u64| unsafe { ((base + at) as *mut u64).write_unaligned(value) };
        let put32 = |at: usize, value: u32| unsafe { ((base + at) as *mut u32).write_unaligned(value) };
        bytes(LOOK, &LOOK_CODE);
        assert!(!known(base) && !known(0));
        bytes(LOCK, &LOCK_CODE);
        assert!(known(base));

        // SAFETY: plain data.
        let (mut ctx, mut fault): (CONTEXT, EXCEPTION_RECORD) = unsafe { std::mem::zeroed() };
        let stop = base + STOP;
        (ctx.Rip, ctx.R12, ctx.R15, ctx.Rbx) = (stop as u64, 1, 0x100, 5);
        fault.ExceptionCode = EXCEPTION_BREAKPOINT;
        fault.ExceptionAddress = stop as *mut _;
        let none = || panic!("no wait here");
        // Nobody sets it up.
        assert!(!wait(base, &fault, &mut ctx, Duration::ZERO, none));
        assert_eq!((ctx.Rip, ctx.R14, ctx.R15, ctx.Rbx), (stop as u64, 0, 0x100, 5));

        put32(COUNTS + 4, 2);
        let mut pauses = 0;
        assert!(wait(base, &fault, &mut ctx, WAIT_MOST, || {
            pauses += 1;
            // As the start writes them, another pool's word first.
            match pauses {
                1 => put(WORDS + 16, 1 << 54),
                2 => put(WORDS + 8, 1 << 54),
                3 => put(BASES + 8, 0x7000),
                4 => put32(OFFSETS + 4, 0x30),
                5 => put(BUFFERS + 24, 0x1000),
                _ => {}
            }
        }));
        assert_eq!((pauses, ctx.Rip, ctx.R14, ctx.R15), (6, (stop + 1) as u64, 0, 0));
        assert_eq!(ctx.Rbx, 0x30 + 0x7000 - 0x1000);

        // Used up to the last byte, full, no pool of that number.
        ctx.Rip = stop as u64;
        put(WORDS + 8, 0);
        assert!(!wait(base, &fault, &mut ctx, WAIT_MOST, none));
        put(WORDS + 8, 1 << 54);
        ctx.R14 = 7;
        assert!(!wait(base, &fault, &mut ctx, WAIT_MOST, none));
        (ctx.R14, ctx.R12) = (0, POOLS);
        assert!(!wait(base, &fault, &mut ctx, WAIT_MOST, none));
        // Another place; and the stop reported past itself.
        ctx.R12 = 1;
        fault.ExceptionAddress = (stop - 1) as *mut _;
        assert!(!wait(base, &fault, &mut ctx, WAIT_MOST, none));
        fault.ExceptionAddress = (stop + 1) as *mut _;
        ctx.Rip = stop as u64 + 1;
        assert!(wait(base, &fault, &mut ctx, WAIT_MOST, || {}));
        // The code changed since.
        bytes(STOP, &[0x90]);
        ctx.Rip = stop as u64;
        assert!(!wait(base, &fault, &mut ctx, WAIT_MOST, none));
    }
}
