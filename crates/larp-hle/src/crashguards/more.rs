//! Six more of the [guards](super): `halves`, `listing`, `ending`, `shader`, `uploads`, `request`.
//! What each is for stands at the top of the module above. Adapted from another GPL-3.0-or-later
//! project.

use std::sync::atomic::{AtomicUsize, Ordering};

use larp_loader::{call_site, jmp_site, patch};

use super::{HALVES, Installed, LISTING, met, same};

// --- halves ---

/// `(skeleton, number, out) -> the bone's record`, whole, and its one call by a thing that goes over to
/// the other half of what broke.
const BONE: usize = 0x04da_1090;
const BONE_CODE: [u8; 81] = [
    0x41, 0xc7, 0x00, 0x00, 0x00, 0x00, 0x00, 0x45, 0x31, 0xc9, 0x4c, 0x8b, 0x59, 0x18, 0x41, 0x0f,
    0xb7, 0x43, 0x6c, 0x39, 0xd0, 0x7f, 0x1b, 0x41, 0xba, 0x04, 0x00, 0x00, 0x00, 0x4e, 0x8b, 0x1c,
    0xd1, 0x41, 0x01, 0xc1, 0x29, 0xc2, 0x49, 0xff, 0xc2, 0x41, 0x0f, 0xb7, 0x43, 0x6c, 0x39, 0xc2,
    0x7d, 0xeb, 0x49, 0x8b, 0x4b, 0x28, 0x48, 0x63, 0xc2, 0x48, 0x8d, 0x14, 0x80, 0x48, 0xc1, 0xe2,
    0x04, 0x48, 0x8d, 0x04, 0x11, 0x0f, 0xb7, 0x4c, 0x11, 0x4e, 0x44, 0x01, 0xc9, 0x41, 0x89, 0x08,
    0xc3,
];
const BONE_CALL: usize = 0x0131_a8fa;
const BONE_CALL_OLD: [u8; 5] = [0xe8, 0x91, 0x67, 0xa8, 0x03];
/// `(skeleton, out, name) -> found`, whole, and the call that follows the one above.
const NAMED: usize = 0x0006_e840;
const NAMED_CODE: [u8; 52] = [
    0x56, 0x48, 0x83, 0xec, 0x30, 0x44, 0x89, 0xc0, 0x48, 0x89, 0xd6, 0x4c, 0x8d, 0x44, 0x24, 0x2c,
    0x89, 0xc2, 0xe8, 0x89, 0x5e, 0x00, 0x00, 0x84, 0xc0, 0x74, 0x0b, 0x8b, 0x44, 0x24, 0x2c, 0x89,
    0x46, 0x04, 0xb0, 0x01, 0xeb, 0x06, 0x31, 0xc0, 0xc6, 0x46, 0x04, 0x00, 0x88, 0x06, 0x48, 0x83,
    0xc4, 0x30, 0x5e, 0xc3,
];
const NAMED_CALL: usize = 0x0131_a940;
const NAMED_CALL_OLD: [u8; 5] = [0xe8, 0xfb, 0x3e, 0xd5, 0xfe];

/// In a skeleton: how many pieces, their addresses, how many bones; in a piece: its bones' records, how
/// many.
const PIECES_AT: usize = 0x14;
const PIECE_AT: usize = 0x18;
const BONES_AT: usize = 0x1d4;
const PIECE_RECORDS_AT: usize = 0x28;
const PIECE_BONES_AT: usize = 0x6c;
const MOST_PIECES: u32 = 48;

/// A bone's record, 80 bytes, its name (at 1ch) 0: no bone's.
#[repr(C, align(16))]
struct NoBone([u8; 80]);
static NO_BONE: NoBone = NoBone([0; 80]);

type Bone = unsafe extern "system" fn(*const u8, i32, *mut u32) -> *const u8;
type Named = unsafe extern "system" fn(*const u8, *mut u8, u32) -> u8;
static BONE_AT: AtomicUsize = AtomicUsize::new(0);
static NAMED_AT: AtomicUsize = AtomicUsize::new(0);

/// Whether the skeleton has a bone of this number.
///
/// # Safety
/// `skeleton` is null or one of the title's, its pieces there up to its count.
unsafe fn has_bone(skeleton: *const u8, number: i32) -> bool {
    if skeleton.is_null() {
        return false;
    }
    // SAFETY: the caller's promise.
    unsafe {
        let pieces = skeleton.add(PIECES_AT).cast::<u32>().read();
        let bones = skeleton.add(BONES_AT).cast::<i32>().read();
        if !(1..=MOST_PIECES).contains(&pieces) || !(0..bones).contains(&number) {
            return false;
        }
        let mut left = number as u32;
        for i in 0..pieces as usize {
            let piece = skeleton.add(PIECE_AT + 8 * i).cast::<*const u8>().read();
            if piece.is_null() {
                return false;
            }
            let here = u32::from(piece.add(PIECE_BONES_AT).cast::<u16>().read());
            if left < here {
                return !piece.add(PIECE_RECORDS_AT).cast::<*const u8>().read().is_null();
            }
            left -= here;
        }
    }
    false
}

/// In place of the question to the first half.
///
/// # Safety
/// Called by the title alone, with the arguments of the function it stands for.
unsafe extern "system" fn bone(skeleton: *const u8, number: i32, out: *mut u32) -> *const u8 {
    // SAFETY: the caller's promise; the title's function, stored before this was put in place.
    unsafe {
        if has_bone(skeleton, number) {
            return std::mem::transmute::<usize, Bone>(BONE_AT.load(Ordering::Acquire))(skeleton, number, out);
        }
        out.write(0);
    }
    met(HALVES);
    NO_BONE.0.as_ptr()
}

/// In place of the question to the other half.
///
/// # Safety
/// As [`bone`].
unsafe extern "system" fn named(skeleton: *const u8, out: *mut u8, name: u32) -> u8 {
    // SAFETY: as in [`bone`]; not found is said as the title's function says it.
    unsafe {
        if !skeleton.is_null() {
            return std::mem::transmute::<usize, Named>(NAMED_AT.load(Ordering::Acquire))(skeleton, out, name);
        }
        out.write(0);
        out.add(4).write(0);
    }
    met(HALVES);
    0
}

pub(super) unsafe fn halves(base: usize) -> Installed {
    BONE_AT.store(base + BONE, Ordering::Release);
    NAMED_AT.store(base + NAMED, Ordering::Release);
    // SAFETY: `install`'s promise; both have the signatures of the functions they stand for, and
    // either is good without the other.
    unsafe {
        same(base + BONE, &BONE_CODE)?;
        same(base + NAMED, &NAMED_CODE)?;
        call_site(base + BONE_CALL, &BONE_CALL_OLD, bone as *const () as usize).map_err(|e| e.to_string())?;
        call_site(base + NAMED_CALL, &NAMED_CALL_OLD, named as *const () as usize).map_err(|e| e.to_string())
    }
}

// --- listing ---

/// The search's look at a group (its number in `eax`, the groups at `rdx`), up to the test of its places.
const LOOK: usize = 0x050e_b80f;
const LOOK_CODE: [u8; 36] = [
    0x44, 0x21, 0xd0, 0x48, 0x8d, 0x1c, 0xc0, 0x48, 0xc1, 0xe3, 0x04, 0xc5, 0xf9, 0x74, 0x0c, 0x1a,
    0xc5, 0x79, 0xd7, 0xd9, 0x45, 0x85, 0xdb, 0x0f, 0x84, 0xa5, 0x01, 0x00, 0x00, 0x48, 0x01, 0xd3,
    0x45, 0x0f, 0xb7, 0xf3,
];
/// Its way out: the frame taken down, the registers given back, `ret`.
const LEAVE: usize = 0x050e_b910;
const LEAVE_CODE: [u8; 17] = [
    0x48, 0x83, 0xc4, 0x28, 0x5b, 0x5d, 0x5f, 0x5e, 0x41, 0x5c, 0x41, 0x5d, 0x41, 0x5e, 0x41, 0x5f,
    0xc3,
];
/// `inc eax`, and the jump back to the look.
const NEXT: usize = 0x050e_b9d1;
const NEXT_CODE: [u8; 7] = [0xff, 0xc0, 0xe9, 0x37, 0xfe, 0xff, 0xff];
const NEXT_JUMP: usize = NEXT + 2;
const NEXT_JUMP_OLD: [u8; 5] = [0xe9, 0x37, 0xfe, 0xff, 0xff];
static LOOK_AT: AtomicUsize = AtomicUsize::new(0);
static LEAVE_AT: AtomicUsize = AtomicUsize::new(0);

extern "system" fn ended() {
    met(LISTING);
}

/// In place of the jump back to the look: `eax` is the next group's number (the one looked at is the one
/// before), the groups are at `rdx`, 144 bytes each, the first 16 the marks of its places; 80h is a place
/// never used. The look makes `rbx`, `r11`, `xmm1` and the flags anew. The way out uses none of the
/// registers a call may change, and the search calls from this frame itself, so it is aligned and has
/// room for the callee.
#[unsafe(naked)]
unsafe extern "system" fn next_group() {
    core::arch::naked_asm!(
        "lea ebx, [rax - 1]",
        "lea rbx, [rbx + rbx*8]",
        "shl rbx, 4",
        "vmovdqu xmm1, xmmword ptr [rdx + rbx]",
        "vpsignb xmm1, xmm1, xmm1", // The absolute value: 80h alone keeps its top bit.
        "vpmovmskb r11d, xmm1",
        "test r11d, r11d",
        "jnz 2f",
        "jmp qword ptr [rip + {look}]",
        "2:",
        "call {ended}",
        "jmp qword ptr [rip + {leave}]",
        look = sym LOOK_AT,
        leave = sym LEAVE_AT,
        ended = sym ended,
    )
}

pub(super) unsafe fn listing(base: usize) -> Installed {
    LOOK_AT.store(base + LOOK, Ordering::Release);
    LEAVE_AT.store(base + LEAVE, Ordering::Release);
    // SAFETY: `install`'s promise; the code goes on where the jump went or by the function's own way out.
    unsafe {
        same(base + LOOK, &LOOK_CODE)?;
        same(base + LEAVE, &LEAVE_CODE)?;
        same(base + NEXT, &NEXT_CODE)?;
        jmp_site(base + NEXT_JUMP, &NEXT_JUMP_OLD, next_group as *const () as usize).map_err(|e| e.to_string())
    }
}

// --- ending ---

/// The pool's marks cleared, the stop, and the pool taken down.
const END: usize = 0x03dd_e89c;
const END_CODE: [u8; 24] = [
    0x83, 0x7e, 0x2c, 0x00, 0x74, 0x0b, 0x49, 0xc1, 0xe0, 0x02, 0x31, 0xd2, 0xe8, 0xd3, 0x1c, 0x16,
    0x02, 0xcc, 0x8b, 0x3e, 0x85, 0xff, 0x74, 0x46,
];
const END_STOP: usize = 0x03dd_e8ad;

pub(super) unsafe fn ending(base: usize) -> Installed {
    // SAFETY: `install`'s promise; a no-op for a one-byte stop.
    unsafe {
        same(base + END, &END_CODE)?;
        patch(base + END_STOP, &[0xcc], &[0x90]).map_err(|e| e.to_string())
    }
}

// --- shader ---

/// The shader freed: `mov rcx, rsi; call` (emptied), `mov edx, 40h; mov rcx, rsi; call` (its bytes
/// given back).
const SHADER_FREED: usize = 0x0328_f9a1;
const SHADER_FREED_CODE: [u8; 21] = [
    0x48, 0x89, 0xf1, 0xe8, 0x87, 0x06, 0xd2, 0x01, 0xba, 0x40, 0x00, 0x00, 0x00, 0x48, 0x89, 0xf1,
    0xe8, 0x7a, 0xc7, 0xb0, 0x01,
];
/// Past both calls, to where the pointer is set to nothing.
const SHADER_KEPT: [u8; 2] = [0xeb, 0x13];

pub(super) unsafe fn shader(base: usize) -> Installed {
    // SAFETY: `install`'s promise; a jump over whole instructions whose only effects are the two calls'.
    unsafe {
        same(base + SHADER_FREED, &SHADER_FREED_CODE)?;
        patch(base + SHADER_FREED, &SHADER_FREED_CODE[..2], &SHADER_KEPT).map_err(|e| e.to_string())
    }
}

// --- uploads ---

/// A queue is out and the list one shorter: `mov eax, [rsi+4]; dec eax; mov [rsi+4], eax; jmp` on. The
/// job's end is right behind.
const LIST_ON: usize = 0x053f_eb7b;
const LIST_ON_CODE: [u8; 10] = [
    0x8b, 0x46, 0x04, 0xff, 0xc8, 0x89, 0x46, 0x04, 0xeb, 0xaf,
];
/// `dec dword [rsi+4]; mov eax, [rsi+4]; jnz` on; a no-op.
const LIST_ENDS: [u8; 10] = [0xff, 0x4e, 0x04, 0x8b, 0x46, 0x04, 0x75, 0xb1, 0x66, 0x90];

pub(super) unsafe fn uploads(base: usize) -> Installed {
    // SAFETY: `install`'s promise; as many bytes, and the end is what follows them.
    unsafe { patch(base + LIST_ON, &LIST_ON_CODE, &LIST_ENDS).map_err(|e| e.to_string()) }
}

// --- request ---

/// What a request holds read for the last time: `mov rax, [rdi+10h]; mov r12, 0ffffffff00000000h;
/// cmp byte [rax+28h], 0; js next`.
const REQUEST_READ: usize = 0x01ec_8c2f;
const REQUEST_READ_CODE: [u8; 24] = [
    0x48, 0x8b, 0x47, 0x10, 0x49, 0xbc, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x80, 0x78,
    0x28, 0x00, 0x0f, 0x88, 0x0c, 0x01, 0x00, 0x00,
];
/// The same, nothing passed over too: `mov rax, [rdi+10h]; imul r12, rbp, -1; dec rax`, `js` to the last
/// jump, `cmp byte [rax+29h], 0; js next`. (`rbp` is 100000000h on every way to here; nothing less one has the
/// sign the jump goes by.)
const REQUEST_ASKED: [u8; 24] = [
    0x48, 0x8b, 0x47, 0x10, 0x4c, 0x6b, 0xe5, 0xff, 0x48, 0xff, 0xc8, 0x78, 0x04, 0x80, 0x78, 0x29,
    0x00, 0x0f, 0x88, 0x0d, 0x01, 0x00, 0x00, 0x90,
];

pub(super) unsafe fn request(base: usize) -> Installed {
    // SAFETY: `install`'s promise; as many bytes, which leave `r12` as it was and `rax` unread behind.
    unsafe { patch(base + REQUEST_READ, &REQUEST_READ_CODE, &REQUEST_ASKED).map_err(|e| e.to_string()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_code_goes_where_the_table_says() {
        let to = |at: usize, code: &[u8]| (at + 5).wrapping_add_signed(i32::from_le_bytes(code[1..5].try_into().unwrap()) as isize);
        assert_eq!(to(BONE_CALL, &BONE_CALL_OLD), BONE);
        assert_eq!(to(NAMED_CALL, &NAMED_CALL_OLD), NAMED);
        assert_eq!(to(NEXT_JUMP, &NEXT_JUMP_OLD), LOOK);
        assert_eq!(NEXT_CODE[2..], NEXT_JUMP_OLD);
        assert_eq!(END_CODE[END_STOP - END], 0xcc);
        assert_eq!((BONE_CODE.last(), NAMED_CODE.last(), LEAVE_CODE.last()), (Some(&0xc3), Some(&0xc3), Some(&0xc3)));
    }

    #[test]
    fn a_bone_is_there_only_within_the_counts() {
        let piece = |bones: u16, records: usize| {
            let mut p = [0u64; 16];
            p[PIECE_RECORDS_AT / 8] = records as u64;
            // SAFETY: within the array.
            unsafe { p.as_mut_ptr().cast::<u8>().add(PIECE_BONES_AT).cast::<u16>().write(bones) };
            p
        };
        let (a, b, unread) = (piece(3, 1), piece(2, 1), piece(4, 0));
        let skeleton = |pieces: u32, bones: i32| {
            let mut s = [0u64; 64];
            for (i, p) in [&a, &b, &unread].into_iter().enumerate() {
                s[PIECE_AT / 8 + i] = p.as_ptr() as u64;
            }
            // SAFETY: within the array.
            unsafe {
                s.as_mut_ptr().cast::<u8>().add(PIECES_AT).cast::<u32>().write(pieces);
                s.as_mut_ptr().cast::<u8>().add(BONES_AT).cast::<i32>().write(bones);
            }
            s
        };
        // SAFETY: skeletons made here.
        let has = |s: &[u64; 64], n: i32| unsafe { super::has_bone(s.as_ptr().cast(), n) };
        let two = skeleton(2, 5);
        assert_eq!([-1, 0, 2, 3, 4, 5, 900].map(|n| has(&two, n)), [false, true, true, true, true, false, false]);
        assert!(!has(&skeleton(1, 5), 3), "the piece it was in is given back");
        assert!(!has(&skeleton(0, 5), 0) && !has(&skeleton(49, 5), 0));
        assert!(!has(&skeleton(3, 9), 5), "a piece with no records");
        // SAFETY: null is allowed; `out` is there.
        unsafe {
            assert!(!super::has_bone(std::ptr::null(), 0));
            let mut out = 7u32;
            assert_eq!(bone(std::ptr::null(), 0, &mut out).add(0x1C).cast::<u32>().read(), 0);
            assert_eq!(out, 0);
            let mut found = [9u8; 8];
            assert_eq!((named(std::ptr::null(), found.as_mut_ptr(), 1), found[0], found[4]), (0, 0, 0));
        }
    }

    /// A group of the title's: 16 marks, then 16 numbers with what goes with each.
    #[repr(C, align(16))]
    #[derive(Clone, Copy)]
    struct Group([u8; 16], [u64; 16]);

    /// Goes to [`next_group`] as the search does, by a jump from an aligned frame with room for a callee.
    /// What comes back by the look is `eax`; by the way out, 8000_0000h.
    fn from_the_jump(next: u32, groups: &[Group]) -> u32 {
        let group: u32;
        // SAFETY: the code reads the groups, may call [`ended`], and comes back to the label by `r15`; `rbx`
        // and `rsp` are given back, the registers a call may change are named.
        unsafe {
            std::arch::asm!(
                "mov r12, rbx",
                "mov r14, rsp",
                "and rsp, -16",
                "sub rsp, 0x40",
                "lea r15, [rip + 2f]",
                "jmp r13",
                "2:",
                "mov rsp, r14",
                "mov rbx, r12",
                inout("eax") next => group,
                in("rdx") groups.as_ptr(),
                in("r13") next_group as *const () as usize,
                out("r12") _,
                out("r14") _,
                out("r15") _,
                clobber_abi("system"),
            );
        }
        group
    }

    #[test]
    fn a_group_with_a_place_never_used_is_the_end() {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc};
        // SAFETY: a page of the test's own, kept: `jmp r15`, and `mov eax, 80000000h; jmp r15`.
        let page = unsafe {
            let page = VirtualAlloc(std::ptr::null(), 0x1000, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE) as *mut u8;
            assert!(!page.is_null());
            let (look, leave) = ([0x41u8, 0xFF, 0xE7], [0xB8u8, 0, 0, 0, 0x80, 0x41, 0xFF, 0xE7]);
            std::ptr::copy_nonoverlapping(look.as_ptr(), page, look.len());
            std::ptr::copy_nonoverlapping(leave.as_ptr(), page.add(0x10), leave.len());
            page as usize
        };
        LOOK_AT.store(page, Ordering::Relaxed);
        LEAVE_AT.store(page + 0x10, Ordering::Relaxed);
        let full = Group([0x11; 16], [0; 16]);
        let (mut given_back, mut ends) = (full, full);
        given_back.0[3] = 0xFE;
        ends.0[15] = 0x80;
        let groups = [full, given_back, ends, full];
        assert_eq!([1, 2, 3, 4].map(|next| from_the_jump(next, &groups)), [1, 2, 1 << 31, 4]);
        assert_eq!(super::super::GUARDS[LISTING].times.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn the_shaders_jump_ends_behind_the_calls() {
        assert_eq!((SHADER_KEPT[0], 2 + usize::from(SHADER_KEPT[1])), (0xEB, SHADER_FREED_CODE.len()));
    }

    mod upload_list {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc, VirtualFree};

        /// Runs the bytes on a list of `count`: whether they go on, with how many, and what the list says then.
        fn run(bytes: &[u8], count: u32) -> (bool, u32, u32) {
            const FROM: usize = 0x60;
            // push rsi; mov rsi, rcx; jmp to the bytes
            let mut code = vec![0x56, 0x48, 0x89, 0xCE, 0xEB, (FROM - 6) as u8];
            // On (0x47 before the bytes, as in the title): bts rax, 32; pop rsi; ret
            code.resize(FROM - 0x47, 0xCC);
            code.extend([0x48, 0x0F, 0xBA, 0xE8, 0x20, 0x5E, 0xC3]);
            code.resize(FROM, 0xCC);
            code.extend(bytes);
            // The end: pop rsi; ret
            code.extend([0x5E, 0xC3]);
            let mut list = [64, count];
            // SAFETY: a page of our own with the code above, which keeps the registers a function has to keep.
            let said = unsafe {
                let page = VirtualAlloc(std::ptr::null(), code.len(), MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE);
                assert!(!page.is_null());
                page.cast::<u8>().copy_from_nonoverlapping(code.as_ptr(), code.len());
                let f: extern "system" fn(*mut [u32; 2]) -> u64 = std::mem::transmute(page);
                let said = f(&mut list);
                VirtualFree(page, 0, MEM_RELEASE);
                said
            };
            assert_eq!(list[0], 64);
            (said >> 32 == 1, said as u32, list[1])
        }

        #[test]
        fn a_list_ends_when_the_last_is_out() {
            for count in [64, 3, 2] {
                assert_eq!(run(&super::super::LIST_ON_CODE, count), (true, count - 1, count - 1));
                assert_eq!(run(&super::super::LIST_ENDS, count), (true, count - 1, count - 1));
            }
            assert_eq!(run(&super::super::LIST_ON_CODE, 1), (true, 0, 0), "the mistake");
            assert_eq!(run(&super::super::LIST_ENDS, 1), (false, 0, 0));
        }
    }

    mod request {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc, VirtualFree};

        /// Runs the bytes on a request: whether they passed over it, and what r12 has after them.
        fn run(bytes: &[u8], request: &[usize; 3]) -> (bool, u64) {
            // push rdi; push rbp; push r12; mov rdi, rcx; mov rbp, 100000000h
            let mut code = vec![0x57, 0x55, 0x41, 0x54, 0x48, 0x89, 0xCF, 0x48, 0xBD, 0, 0, 0, 0, 1, 0, 0, 0];
            code.extend(bytes);
            // xor ecx, ecx; the end: mov [rdx], r12; mov eax, ecx; pop r12; pop rbp; pop rdi; ret
            let end = [0x4C, 0x89, 0x22, 0x89, 0xC8, 0x41, 0x5C, 0x5D, 0x5F, 0xC3];
            let next = code.len() + 0x10C;
            code.extend([0x31, 0xC9]);
            code.extend(end);
            code.resize(next, 0xCC);
            // next: mov ecx, 1; the end
            code.extend([0xB9, 1, 0, 0, 0]);
            code.extend(end);
            let mut mask = 0;
            // SAFETY: a page of our own with the code above, which keeps the registers a function has to keep.
            let passed = unsafe {
                let page = VirtualAlloc(std::ptr::null(), code.len(), MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE);
                assert!(!page.is_null());
                page.cast::<u8>().copy_from_nonoverlapping(code.as_ptr(), code.len());
                let f: extern "system" fn(*const [usize; 3], *mut u64) -> u32 = std::mem::transmute(page);
                let passed = f(request, &mut mask);
                VirtualFree(page, 0, MEM_RELEASE);
                passed
            };
            (passed == 1, mask)
        }

        #[test]
        fn an_emptied_request_is_passed_over_and_the_others_go_as_before() {
            const MASK: u64 = 0xFFFF_FFFF_0000_0000;
            let mut held = [0u8; 64];
            for (state, passes) in [(0u8, false), (1, false), (0x7F, false), (0x80, true), (0xFF, true)] {
                held[0x28] = state;
                // (The bytes beside it say the other thing.)
                (held[0x27], held[0x29]) = (!state, !state);
                let request = [0, 0, held.as_ptr() as usize];
                assert_eq!(run(&super::super::REQUEST_READ_CODE, &request), (passes, MASK), "the title's own, {state:#x}");
                assert_eq!(run(&super::super::REQUEST_ASKED, &request), (passes, MASK), "{state:#x}");
            }
            assert_eq!(run(&super::super::REQUEST_ASKED, &[0, 0, 0]), (true, MASK));
        }
    }
}
