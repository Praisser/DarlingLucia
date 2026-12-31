//! Reads of the title's scripts through nothing, answered 0.
//!
//! The title's script interpreter takes values through addresses its scripts hold, without looking
//! whether there is one. A script that starts while a save or a mission loads can hold the address of
//! something that is not there yet, or no longer: the read then ends the title.
//!
//! [`PLACES`] are the interpreter's reads whose value goes on the script's stack and nowhere else.
//! Below [`NOTHING_BELOW`], where Windows maps nothing, each gives 0, as if the memory were there and
//! empty; the two that compare a number with a list's length compare it with 0, and the interpreter
//! takes its own way for "no such entry". What it writes, copies whole or calls through nothing stays
//! a crash, and so does a place that comes back without the title getting on.
//!
//! One more place is no script's ([`PART`]): the title asks twice in a row for a part of an object and
//! looks only the first time whether there is one. Gone in between, it leaves where it leaves when
//! there is none.
//!
//! [`crate::script_guard`] is asked before: where it knows what is asked for, its answer is the better
//! one. The handler looks at the instruction as it stands, takes no lock, allocates nothing and only
//! counts. Adapted from another GPL-3.0-or-later project.

use std::cell::Cell;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

use iced_x86::{Decoder, DecoderOptions, Instruction, Mnemonic, OpKind, Register};
use windows_sys::Win32::Foundation::EXCEPTION_ACCESS_VIOLATION;
use windows_sys::Win32::System::Diagnostics::Debug::{CONTEXT, EXCEPTION_RECORD};

use crate::script_guard::read;

/// Windows maps nothing in a process's first 64 KiB.
const NOTHING_BELOW: usize = 0x1_0000;

/// The interpreter's reads, in order.
static PLACES: [usize; 49] = [
    0x3de_27ee, 0x3de_2963, 0x3de_298c, 0x3de_29d2, 0x3de_2b48, 0x3de_2b7b, 0x3de_2c30, 0x3de_2dd7, 0x3de_2f54, 0x3de_312e,
    0x3de_3655, 0x3de_39b5, 0x3de_39f1, 0x3de_4412, 0x3de_45c6, 0x3de_45d8, 0x3de_460a, 0x3de_475c, 0x3de_4797, 0x3de_498e,
    0x3de_49a5, 0x3de_4ad5, 0x3de_4ae7, 0x3de_4f10, 0x3de_5030, 0x3de_508d, 0x3de_527d, 0x3de_52cb, 0x3de_531d, 0x3de_53eb,
    0x3de_5401, 0x3de_5553, 0x3de_5770, 0x3de_591f, 0x3de_61cd, 0x3de_62ca, 0x3de_64b2, 0x3de_683b, 0x3de_6899, 0x3de_6d94,
    0x3de_6dc8, 0x3de_792b, 0x3de_8a50, 0x3de_8e27, 0x3de_915c, 0x3de_916c, 0x3de_922e, 0x3de_9530, 0x3de_9724,
];

/// `mov ecx, [rax+9ch]`, `rax` the part; and `add rsp, 20h; pop rsi; ret`, with that 0 as the answer.
const PART: usize = 0x19b_b7f5;
const PART_CODE: [u8; 6] = [0x8b, 0x88, 0x9c, 0x00, 0x00, 0x00];
const NO_PART: usize = 0x19b_b7d1;
const NO_PART_CODE: [u8; 6] = [0x48, 0x83, 0xc4, 0x20, 0x5e, 0xc3];

/// More answers for one place of one thread within [`TIGHT`] are a loop that does not get on. A walk
/// over the objects around the player asks some hundreds of times in a frame.
const MOST: u32 = 4096;
const TIGHT: Duration = Duration::from_millis(100);

/// Where the known image is, 0 without it.
static BASE: AtomicUsize = AtomicUsize::new(0);
static ANSWERED: AtomicU64 = AtomicU64::new(0);
static LAST: AtomicUsize = AtomicUsize::new(0);

/// One of the interpreter's reads, as its instruction says.
struct Read {
    /// The register that is loaded, or compared.
    register: Register,
    compares: bool,
    length: u64,
}

impl Read {
    /// Of the instruction `code` begins with, if it loads a general register from memory or compares
    /// one of 32 bits with memory.
    fn of(code: &[u8]) -> Option<Read> {
        let mut read = Instruction::default();
        Decoder::new(64, code, DecoderOptions::NONE).decode_out(&mut read);
        let compares = match read.mnemonic() {
            Mnemonic::Mov | Mnemonic::Movzx | Mnemonic::Movsx => false,
            Mnemonic::Cmp => true,
            _ => return None,
        };
        let register = read.op0_register();
        let sound = read.op0_kind() == OpKind::Register
            && read.op1_kind() == OpKind::Memory
            && (register.is_gpr32() || (register.is_gpr64() && !compares))
            && read.segment_prefix() == Register::None;
        sound.then(|| Read { register, compares, length: read.len() as u64 })
    }
}

fn general(ctx: &mut CONTEXT, register: Register) -> Option<&mut u64> {
    Some(match register.full_register() {
        Register::RAX => &mut ctx.Rax,
        Register::RCX => &mut ctx.Rcx,
        Register::RDX => &mut ctx.Rdx,
        _ => return None,
    })
}

/// The flags a compare sets.
const COMPARED: u32 = 0x8d5;

/// Those of a compare of `number` with 0: nothing is borrowed and nothing overflows; zero, sign and
/// the parity of the low byte are the number's own.
fn compared_with_zero(number: u32) -> u32 {
    u32::from((number as u8).count_ones().is_multiple_of(2)) << 2 | u32::from(number == 0) << 6 | (number >> 31) << 7
}

/// Turns the answers on for the supported build mapped at `base`, if each place holds a read. Whether
/// they are on. The caller has checked the image's hash; no title code runs yet.
pub fn script_reads(base: usize) -> bool {
    let known = PLACES.iter().all(|place| read::<8>(base + place).is_some_and(|code| Read::of(&code).is_some()))
        && read(base + PART) == Some(PART_CODE)
        && read(base + NO_PART) == Some(NO_PART_CODE);
    BASE.store(if known { base } else { 0 }, Relaxed);
    known
}

/// How often one was answered, and the place of the last.
pub fn script_reads_seen() -> (u64, usize) {
    (ANSWERED.load(Relaxed), LAST.load(Relaxed))
}

/// For the exception handler: whether `ctx` now goes on past the read. If not, nothing was changed.
pub(crate) fn recover(fault: &EXCEPTION_RECORD, ctx: &mut CONTEXT) -> bool {
    let base = BASE.load(Relaxed);
    if base == 0 {
        return false;
    }
    let before = *ctx;
    let Some(place) = answer(base, fault, ctx) else { return false };
    if !gets_on(place, Instant::now()) {
        *ctx = before;
        return false;
    }
    LAST.store(place, Relaxed);
    ANSWERED.fetch_add(1, Relaxed);
    true
}

/// The place of the read that `fault` is, with `ctx` behind it; `None`, and nothing changed, for any
/// other fault.
fn answer(base: usize, fault: &EXCEPTION_RECORD, ctx: &mut CONTEXT) -> Option<usize> {
    let through_nothing = fault.ExceptionCode == EXCEPTION_ACCESS_VIOLATION
        && fault.ExceptionFlags == 0
        && fault.NumberParameters == 2
        && fault.ExceptionInformation[0] == 0
        && fault.ExceptionInformation[1] < NOTHING_BELOW
        && fault.ExceptionAddress as usize == ctx.Rip as usize;
    if !through_nothing {
        return None;
    }
    let place = (ctx.Rip as usize).checked_sub(base)?;
    if place == PART {
        if ctx.Rax != 0 {
            return None;
        }
        ctx.Rip = (base + NO_PART) as u64;
        return Some(place);
    }
    PLACES.binary_search(&place).ok()?;
    let read = Read::of(&read::<8>(base + place)?)?;
    let register = general(ctx, read.register)?;
    if read.compares {
        let flags = compared_with_zero(*register as u32);
        ctx.EFlags = ctx.EFlags & !COMPARED | flags;
    } else {
        *register = 0;
    }
    ctx.Rip += read.length;
    Some(place)
}

thread_local! {
    // (Plain data: nothing is run for it as a thread ends.) The place, since when, and how often.
    static REPEAT: Cell<(usize, Option<Instant>, u32)> = const { Cell::new((0, None, 0)) };
}

/// Counts an answer for `place` on this thread: false once it repeats without the title getting on.
fn gets_on(place: usize, now: Instant) -> bool {
    REPEAT
        .try_with(|repeat| {
            let (last, since, times) = repeat.get();
            let again = last == place && since.is_some_and(|since| now.saturating_duration_since(since) < TIGHT);
            let (since, times) = if again { (since, times + 1) } else { (Some(now), 1) };
            repeat.set((place, since, times));
            times <= MOST
        })
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS, PAGE_READWRITE, VirtualAlloc, VirtualFree};

    /// Room for an image, of which the interpreter's pages alone are there.
    struct Image(usize);

    const FROM: usize = 0x3de_2000;
    const TO: usize = 0x3de_a000;

    impl Image {
        fn new() -> Image {
            // SAFETY: address space of ours, given back at the drop.
            unsafe {
                let base = VirtualAlloc(std::ptr::null(), TO, MEM_RESERVE, PAGE_NOACCESS) as usize;
                assert_ne!(base, 0);
                assert!(!VirtualAlloc((base + FROM) as *const _, TO - FROM, MEM_COMMIT, PAGE_READWRITE).is_null());
                Image(base)
            }
        }

        fn place(&self, at: usize, code: &[u8]) {
            assert!((FROM..TO).contains(&at) && at + code.len() <= TO);
            // SAFETY: inside the pages made above.
            unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), (self.0 + at) as *mut u8, code.len()) };
        }
    }

    impl Drop for Image {
        fn drop(&mut self) {
            // SAFETY: made in `new`.
            unsafe { VirtualFree(self.0 as *mut _, 0, MEM_RELEASE) };
        }
    }

    fn reading(base: usize, at: usize, address: usize) -> (EXCEPTION_RECORD, CONTEXT) {
        // SAFETY: numbers, pointers and arrays of bytes.
        let (mut fault, mut ctx): (EXCEPTION_RECORD, CONTEXT) = unsafe { std::mem::zeroed() };
        (ctx.Rax, ctx.Rcx, ctx.Rdx, ctx.Rbx) = (!0, !0, !0, !0);
        ctx.Rip = (base + at) as u64;
        fault.ExceptionAddress = ctx.Rip as *mut _;
        (fault.ExceptionCode, fault.NumberParameters) = (EXCEPTION_ACCESS_VIOLATION, 2);
        fault.ExceptionInformation[1] = address;
        (fault, ctx)
    }

    /// `mov edx, [rdx]`, `movzx ecx, byte [rcx+rdx+8]`, `mov rcx, [rcx+rdx]` and `cmp edx, [rax+8]`.
    const LOAD: &[u8] = &[0x8b, 0x12];
    const LOAD_BYTE: &[u8] = &[0x0f, 0xb6, 0x4c, 0x11, 0x08];
    const LOAD_WHOLE: &[u8] = &[0x48, 0x8b, 0x0c, 0x11];
    const COMPARE: &[u8] = &[0x3b, 0x50, 0x08];

    #[test]
    fn a_read_through_nothing_gives_zero_in_its_register_alone() {
        let image = Image::new();
        let at = PLACES[3];
        for (code, registers) in [(LOAD, (!0, !0, 0)), (LOAD_BYTE, (!0, 0, !0)), (LOAD_WHOLE, (!0, 0, !0))] {
            image.place(at, code);
            let (fault, mut ctx) = reading(image.0, at, 0x2c);
            assert_eq!(answer(image.0, &fault, &mut ctx), Some(at));
            assert_eq!((ctx.Rax, ctx.Rcx, ctx.Rdx), registers, "{code:x?}");
            assert_eq!((ctx.Rip, ctx.Rbx), ((image.0 + at + code.len()) as u64, !0));
        }
    }

    #[test]
    fn a_list_that_is_not_there_has_the_length_0() {
        const CARRY: u32 = 1;
        const ZERO: u32 = 1 << 6;
        let image = Image::new();
        let at = PLACES[0];
        image.place(at, COMPARE);
        for (number, zero) in [(0u64, ZERO), (3, 0), (0xffff_ffff, 0)] {
            let (fault, mut ctx) = reading(image.0, at, 8);
            (ctx.Rdx, ctx.EFlags) = (number, COMPARED | 0x200);
            assert!(answer(image.0, &fault, &mut ctx).is_some());
            // Not below the length: the interpreter's "no such entry". The other flags stay.
            assert_eq!(ctx.EFlags & (CARRY | ZERO | 0x200), zero | 0x200, "{number:#x}");
            assert_eq!(ctx.Rdx, number);
        }
    }

    #[test]
    fn a_part_that_went_between_two_looks_is_none() {
        let (fault, mut ctx) = reading(0x1000_0000, PART, 0x9c);
        assert_eq!(answer(0x1000_0000, &fault, &mut ctx), None, "there was something");
        ctx.Rax = 0;
        assert_eq!(answer(0x1000_0000, &fault, &mut ctx), Some(PART));
        assert_eq!((ctx.Rip, ctx.Rax), (0x1000_0000 + NO_PART as u64, 0));
    }

    #[test]
    fn any_other_fault_stays_a_crash() {
        let image = Image::new();
        let at = PLACES[3];
        image.place(at, LOAD);
        type Change = fn(&mut EXCEPTION_RECORD, &mut CONTEXT);
        let changes: [Change; 6] = [
            |fault, _| fault.ExceptionInformation[1] = NOTHING_BELOW, // an address that was one
            |fault, _| fault.ExceptionInformation[0] = 1,             // a write
            |fault, _| fault.ExceptionCode += 1,
            |fault, _| fault.ExceptionFlags = 1,
            |_, ctx| ctx.Rip += 1,
            |fault, ctx| {
                // No place of the table.
                ctx.Rip += 0x10;
                fault.ExceptionAddress = ctx.Rip as *mut _;
            },
        ];
        for (i, change) in changes.iter().enumerate() {
            let (mut fault, mut ctx) = reading(image.0, at, 0);
            change(&mut fault, &mut ctx);
            let before = (ctx.Rip, ctx.Rax, ctx.Rcx, ctx.Rdx);
            assert_eq!(answer(image.0, &fault, &mut ctx), None, "{i}");
            assert_eq!(before, (ctx.Rip, ctx.Rax, ctx.Rcx, ctx.Rdx), "{i}");
        }
        // Another instruction there: a store, a call, a load of a byte's register.
        for code in [&[0x89, 0x12][..], &[0xff, 0x12], &[0x8a, 0x12]] {
            image.place(at, code);
            let (fault, mut ctx) = reading(image.0, at, 0);
            assert_eq!(answer(image.0, &fault, &mut ctx), None, "{code:x?}");
        }
    }

    #[test]
    fn a_place_that_does_not_get_on_is_given_up() {
        assert!(PLACES.is_sorted_by(|a, b| a < b));
        let now = Instant::now();
        assert!((0..MOST).all(|_| gets_on(1, now)));
        assert!(!gets_on(1, now));
        assert!(gets_on(2, now) && gets_on(1, now));
        assert!(gets_on(1, now + TIGHT));
    }
}
