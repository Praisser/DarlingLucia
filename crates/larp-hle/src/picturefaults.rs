//! Four faults of the title's own in the picture, on the supported build. Nothing is written unless
//! the code around each place is the code read.
//!
//! - `turns`: above about 330 degrees a second the title turns the last frame's camera towards this
//!   one's and makes the motion vectors from it. In a flick of the mouse they tell a part of the turn, and
//!   the upscalers, which go by them, draw edges twice. The limit is 60 degrees a frame here, which no
//!   hand turns by; a look behind at once still meets it.
//! - `glass`: glass is drawn again after the water with a copy of the scene to show through it, and the
//!   title binds its black picture over that copy: windows are black with the camera under water. The
//!   test that decides reads the flag that pass alone sets.
//! - `phone`: every look a script sets makes the exposure jump to its target for three frames. The
//!   phone's look, which blurs what is behind it, no longer does.
//! - `detail`: see [`detail`](mod@detail).
//!
//! `LARP_PICTURE_FAULTS=0` leaves all of them as the title has them; a list of names (`turns,phone`)
//! leaves those. RVAs are from the preferred base `0x140000000`; the image's BLAKE3 hash is checked.
//! Adapted from another GPL-3.0-or-later project.

use std::sync::atomic::{AtomicI32, AtomicU32, AtomicUsize, Ordering};

use larp_loader::{detour, near_data, patch};

use crate::crashguards::{Installed, KNOWN_BUILD, same, wanted};

mod detail;

const SWITCH: &str = "LARP_PICTURE_FAULTS";

type Fault = (&'static str, unsafe fn(usize) -> Installed);
const FAULTS: [Fault; 4] = [("turns", turns), ("glass", glass), ("phone", phone), ("detail", detail::steady)];

// --- turns ---

/// `vmulss xmm12, frame's time, [degrees a second]`: the most degrees a frame turns by.
const TURN: usize = 0x0087_52a1;
const TURN_CODE: [u8; 8] = [
    0xc5, 0x32, 0x59, 0x25, 0xbf, 0x23, 0xa5, 0x08,
];
/// The turn in degrees compared with it, and the jump of one above it.
const TURN_TEST: usize = 0x0087_52cf;
const TURN_TEST_CODE: [u8; 11] = [
    0xc4, 0x41, 0x78, 0x2e, 0xdc, 0x0f, 0x87, 0x26, 0x03, 0x00, 0x00,
];
const MOST_TURN: f32 = 60.0;

/// `vmovss xmm12, [rip+to]`, as long as the instruction at `at` it stands for; `None` out of its reach.
fn most_turn(at: usize, number: usize) -> Option<[u8; 8]> {
    let to = i32::try_from(number as i64 - (at as i64 + 8)).ok()?.to_le_bytes();
    Some([0xc5, 0x7a, 0x10, 0x25, to[0], to[1], to[2], to[3]])
}

unsafe fn turns(base: usize) -> Installed {
    let at = base + TURN;
    // SAFETY: `install`'s promise. One whole instruction that writes xmm12 and no flag, as the one it
    // stands for; its number is in memory of ours that is never freed.
    unsafe {
        same(at, &TURN_CODE)?;
        same(base + TURN_TEST, &TURN_TEST_CODE)?;
        let number = near_data(at, 16).map_err(|e| e.to_string())?;
        (number as *mut f32).write(MOST_TURN);
        let new = most_turn(at, number).ok_or("no room near")?;
        patch(at, &TURN_CODE, &new).map_err(|e| e.to_string())
    }
}

// --- glass ---

/// `pass | 20h == 2bh`: glass, or glass in a mirror, gets the black picture (`esi` the pass, `edi`
/// whether it is the one after the water).
const BLACK_BEHIND: usize = 0x0020_5046;
const BLACK_BEHIND_CODE: [u8; 8] = [
    0x89, 0xf0, 0x83, 0xc8, 0x20, 0x83, 0xf8, 0x2b,
];
/// `lea eax, [rsi-0bh]; and al, 0dfh; or al, dil`: as before, and not after the water.
const SCENE_BEHIND: [u8; 8] = [0x8d, 0x46, 0xf5, 0x24, 0xdf, 0x40, 0x08, 0xf8];
/// Where the two registers are set, and the jump behind the test.
const GLASS_AROUND: [(usize, &[u8]); 3] = [
    (0x0020_4cc0, &[0x89, 0xd6]),
    (0x0020_4cd8, &[0x44, 0x89, 0xcf, 0x44, 0x89, 0xc5]),
    (0x0020_504e, &[0x0f, 0x84, 0xea, 0x02, 0x00, 0x00, 0x89, 0xe9, 0x89, 0xfa, 0x41, 0x89, 0xd8]),
];

unsafe fn glass(base: usize) -> Installed {
    // SAFETY: `install`'s promise; as long as the test it stands for, and it ends in the flag the next
    // jump reads.
    unsafe {
        for (at, code) in GLASS_AROUND {
            same(base + at, code)?;
        }
        patch(base + BLACK_BEHIND, &BLACK_BEHIND_CODE, &SCENE_BEHIND).map_err(|e| e.to_string())
    }
}

// --- phone ---

/// A script's look set by name, whole.
const SET: usize = 0x03c2_3680;
const SET_CODE: [u8; 48] = [
    0x48, 0x83, 0xec, 0x28, 0x89, 0xca, 0x48, 0x8d, 0x0d, 0x33, 0x32, 0xf2, 0x06, 0xe8, 0xae, 0xe9,
    0xa5, 0xfc, 0x89, 0x05, 0x6c, 0x84, 0xf2, 0x06, 0xc7, 0x05, 0x6a, 0x84, 0xf2, 0x06, 0xff, 0xff,
    0xff, 0xff, 0xb9, 0x03, 0x00, 0x00, 0x00, 0x48, 0x83, 0xc4, 0x28, 0xe9, 0x40, 0xa2, 0xf5, 0x01,
];
const SET_ENTRY: usize = 6;
/// The look cleared, whole.
const CLEAR: usize = 0x03c3_5f40;
const CLEAR_CODE: [u8; 44] = [
    0x48, 0xb8, 0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x80, 0x3f, 0xb9, 0x03, 0x00, 0x00, 0x00, 0x48,
    0x89, 0x05, 0xae, 0x5b, 0xf1, 0x06, 0xc7, 0x05, 0xac, 0x5b, 0xf1, 0x06, 0xff, 0xff, 0xff, 0xff,
    0xc6, 0x05, 0xb1, 0x5b, 0xf1, 0x06, 0x00, 0xe9, 0x84, 0x79, 0xf4, 0x01,
];
const CLEAR_ENTRY: usize = 10;
/// The exposure asked to jump, whole.
const ASK: usize = 0x05b7_d8f0;
const ASK_CODE: [u8; 7] = [
    0x89, 0x0d, 0x0a, 0xbf, 0xad, 0x01, 0xc3,
];
/// The frames the exposure still jumps for, and the look in place (-1: none).
const AT_ONCE: usize = 0x0765_9800;
const LOOK: usize = 0x0ab4_bb04;
/// The frames asked for, and the name of the phone's look.
const ASKED: u32 = 3;
const PHONES: u32 = 0x89fc_4a95;
const NO_LOOK: i32 = -1;

static BASE: AtomicUsize = AtomicUsize::new(0);
static TITLE_SET: AtomicUsize = AtomicUsize::new(0);
static TITLE_CLEAR: AtomicUsize = AtomicUsize::new(0);
static PHONE_LOOK: AtomicI32 = AtomicI32::new(NO_LOOK);

/// Runs `title`; where the look is the phone's, the count it asked for goes back to what it was.
fn eased<R>(at_once: &AtomicU32, phone: bool, title: impl FnOnce() -> R) -> R {
    let before = at_once.load(Ordering::Relaxed);
    let result = title();
    if phone {
        let _ = at_once.compare_exchange(ASKED, before, Ordering::Relaxed, Ordering::Relaxed);
    }
    result
}

fn is_phone(look: i32, phone: i32) -> bool {
    look != NO_LOOK && look == phone
}

fn at_once() -> &'static AtomicU32 {
    // SAFETY: a number of the title's in the mapped image, on four bytes.
    unsafe { AtomicU32::from_ptr((BASE.load(Ordering::Relaxed) + AT_ONCE) as *mut u32) }
}

fn look() -> i32 {
    // SAFETY: as in [`at_once`].
    unsafe { ((BASE.load(Ordering::Relaxed) + LOOK) as *const i32).read_volatile() }
}

extern "system" fn look_set(name: u32) -> u64 {
    // SAFETY: the title's function, stored as this was put in place.
    let title: extern "system" fn(u32) -> u64 = unsafe { std::mem::transmute(TITLE_SET.load(Ordering::Acquire)) };
    let phone = name == PHONES;
    let result = eased(at_once(), phone, || title(name));
    if phone {
        PHONE_LOOK.store(look(), Ordering::Relaxed);
    }
    result
}

extern "system" fn look_cleared() -> u64 {
    // SAFETY: as in [`look_set`].
    let title: extern "system" fn() -> u64 = unsafe { std::mem::transmute(TITLE_CLEAR.load(Ordering::Acquire)) };
    eased(at_once(), is_phone(look(), PHONE_LOOK.load(Ordering::Relaxed)), || title())
}

unsafe fn phone(base: usize) -> Installed {
    BASE.store(base, Ordering::Release);
    // SAFETY: `install`'s promise; both hooks have the signatures of the functions they stand before,
    // whose first instructions address nothing relative.
    unsafe {
        same(base + SET, &SET_CODE)?;
        same(base + CLEAR, &CLEAR_CODE)?;
        same(base + ASK, &ASK_CODE)?;
        detour(base + CLEAR, &CLEAR_CODE[..CLEAR_ENTRY], &[], look_cleared as *const () as usize, &TITLE_CLEAR)
            .map_err(|e| e.to_string())?;
        detour(base + SET, &SET_CODE[..SET_ENTRY], &[], look_set as *const () as usize, &TITLE_SET).map_err(|e| e.to_string())
    }
}

/// # Safety
/// `base` is the mapped title image and no title thread runs yet.
pub unsafe fn install(blake3_hex: &str, base: usize) {
    if !blake3_hex.to_ascii_lowercase().starts_with(KNOWN_BUILD) {
        return;
    }
    let value = std::env::var(SWITCH).ok();
    let (mut on, mut off) = (Vec::new(), Vec::new());
    for (name, place) in FAULTS {
        if !wanted(value.as_deref(), name) {
            off.push(name);
            continue;
        }
        // SAFETY: the caller's promise; each compares the title's code before it writes anything.
        match unsafe { place(base) } {
            Ok(()) => on.push(name),
            Err(why) => tracing::warn!("picture fault {name}: left as it is: {why}"),
        }
    }
    tracing::info!(on = on.join(","), off = off.join(","), "faults of the title's picture put right ({SWITCH}=0 leaves them)");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_code_goes_where_the_table_says() {
        let to = |at: usize, code: &[u8], i: usize| {
            (at + i + 4).wrapping_add_signed(i32::from_le_bytes(code[i..i + 4].try_into().unwrap()) as isize)
        };
        assert_eq!(most_turn(0x1000, 0x2000), Some([0xc5, 0x7a, 0x10, 0x25, 0xf8, 0x0f, 0, 0]));
        assert_eq!((TURN_CODE.len(), most_turn(0, 1 << 40)), (8, None));
        assert_eq!((to(SET, &SET_CODE, 20), to(SET, &SET_CODE, 44)), (LOOK, ASK));
        assert_eq!((to(CLEAR, &CLEAR_CODE, 18), to(CLEAR, &CLEAR_CODE, 40)), (LOOK, ASK));
        assert_eq!(to(ASK, &ASK_CODE, 2), AT_ONCE);
    }

    #[test]
    fn the_phone_leaves_the_exposure_as_it_was_and_nothing_else_does() {
        for (phone, before, title, after) in [(true, 0, ASKED, 0), (true, 2, ASKED, 2), (false, 0, ASKED, ASKED), (true, 0, 2, 2)] {
            let count = AtomicU32::new(before);
            eased(&count, phone, || count.store(title, Ordering::Relaxed));
            assert_eq!(count.load(Ordering::Relaxed), after, "{phone} {before} {title}");
        }
        assert!(is_phone(3553, 3553) && !is_phone(63, 3553) && !is_phone(NO_LOOK, NO_LOOK));
    }

    /// `code` in a page of the test's own, kept.
    fn page_of(code: &[u8]) -> usize {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc};
        // SAFETY: a page longer than the code.
        unsafe {
            let page = VirtualAlloc(std::ptr::null(), 0x1000, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE);
            assert!(!page.is_null());
            std::ptr::copy_nonoverlapping(code.as_ptr(), page.cast(), code.len());
            page as usize
        }
    }

    #[test]
    fn only_glass_after_the_water_keeps_the_scene_behind_it() {
        let run = |test: &[u8], pass: u32, after: bool| {
            // push rsi; push rdi; mov esi, ecx; mov edi, edx; the test; sete al; movzx eax, al; pop; pop; ret
            let code = [&[0x56, 0x57, 0x89, 0xCE, 0x89, 0xD7], test, &[0x0F, 0x94, 0xC0, 0x0F, 0xB6, 0xC0, 0x5F, 0x5E, 0xC3]].concat();
            // SAFETY: the code above.
            let f: extern "system" fn(u32, u32) -> u32 = unsafe { std::mem::transmute(page_of(&code)) };
            f(pass, 0xA5A5_A500 | u32::from(after)) != 0
        };
        for pass in [0x0C, 0x0E, 0x0B, 0x2B] {
            let glass = pass == 0x0B || pass == 0x2B;
            for after in [false, true] {
                assert_eq!(run(&BLACK_BEHIND_CODE, pass, after), glass);
                assert_eq!(run(&SCENE_BEHIND, pass, after), glass && !after, "{pass:#x} {after}");
            }
        }
    }

    /// Given the title's executable (`LARP_TITLE_EXE`, only read), places all four in a copy of its
    /// image that nothing runs.
    #[test]
    fn every_place_is_found_in_the_title() {
        let Some(base) = crate::crashguards::title_copy() else { return };
        for (name, place) in FAULTS {
            // SAFETY: an image of the title that nothing runs.
            assert_eq!(unsafe { place(base) }, Ok(()), "{name}");
        }
    }
}
