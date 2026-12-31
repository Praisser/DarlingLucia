//! Places where the title ends itself on something that can happen in play, on
//! the supported build: a pool with nothing left, a model or a type that is not
//! there, a script whose object is gone.
//!
//! Each guard gives the answer the title's own code has a way for, a few
//! instructions before the crash, and nothing else changes: where the crash
//! would not have been, the title runs as it was. Each one counts how often it
//! was needed, and a thread of ours says it in the log.
//!
//! - `elements`: taking an element from a full pool runs into an `int3`
//!   (`+0xc32642`). It now returns "none", as it does for an unknown key; all
//!   four callers test for that.
//! - `records`: with all 48-byte render records in use the title writes a new
//!   one through a null pointer (`+0x4f3fc13`). The caller now gets the title's
//!   own record for "none", which it never gives back. That draw may lack
//!   textures for a moment.
//! - `model`: asked whether "no model" is loaded, the title reads 16 GB past a
//!   table (`+0x4e68581`). The answer is now "not loaded".
//! - `type`: an entry whose type is in none of three tables: the first two are
//!   tested for that, the third is not (`+0x56edab`). The answer is now 255.
//! - `search`: a search among entities reads through a model that is not there
//!   (`+0x4aad563`). It now ends with the search's own "no match".
//! - `jobs`: a frame's parallel jobs take their contexts from a pool made at
//!   start; with none left the title runs into an `int3` (`+0x8f67e7`). The pool
//!   is made larger.
//! - `sets`: a set of records keeps its size in 16 bits, and grows to about
//!   twice its size. A full one of 32 KB can so get a size that wraps, and is
//!   then written far outside its memory. It now grows to what 16 bits hold, and
//!   where that is not enough the oldest records of the one kind that is never
//!   tidied up are dropped.
//! - `cars`: a vehicle keeps a list of places near it, which grows by one a frame
//!   and is emptied only by its next update. In the pause menu there is none, and
//!   the first one after it writes a number or more for each place to an array of
//!   256 on its stack with no look at its end (`+0x51ece50`, `+0x51ecf79`), over
//!   its way back. A list as long as that array takes is now thinned to its latest
//!   places that differ before one is added.
//! - `pieces`: a piece of the map takes a 192-byte record as its part of the map
//!   is loaded, from a pool of 55,000 made at start; with none left the title
//!   runs into an `int3` (`+0x5248f91`). A long drive uses more and more of them.
//!   The pool is made twice as large, and the heap it lies in larger by as much.
//! - `scripts`: see `larp_loader::script_guard`.
//! - `reads`: see `larp_loader::script_reads`.
//! - `frames`: see `larp_loader::frame_pool_wait`.
//! - `slots`: see [`slots`](mod@slots).
//! - `halves`: what was fixed to an object that breaks in two goes over to its
//!   other half. The title asks the first half's skeleton for the bone's name by
//!   its number, and the skeleton, put together anew as the object broke, may
//!   have fewer: the read walks on into a piece that is gone (`+0x4da10d5`). The
//!   number is compared with the count now; one with no bone gets a bone of name
//!   0, and a half with no skeleton knows no bone.
//! - `listing`: a search by number in the table of what a frame draws goes round
//!   for ever where the number is not in it (`+0x50eb750`), and the title ends
//!   itself 30 s later. It leaves by its own way out at a group with a place never
//!   used, which is the table's end for that number.
//! - `ending`: as a session ends, a pool of the scripts' objects with some left in
//!   it is a stop for a debugger (`+0x3dde8ad`), a no-op now: the title takes the
//!   pool down behind it all the same.
//! - `shader`: as a graphics option changes, the title frees a shader that a frame
//!   put together before still draws with (`+0x5387667`). The old one stays, some
//!   kilobytes for each change.
//! - `uploads`: a job that goes round a list of queues asks a count that all threads
//!   share whether to go on, and can go on with an empty list, over the end of its
//!   stack (`+0x53feb7b`). It goes by its own list now.
//! - `request`: a request looked at once more after its lock was waited for may be
//!   empty by then (`+0x1ec8c3d`). It is passed over, as one that is empty from the
//!   start.
//!
//! `LARP_CRASH_GUARDS=0` turns all of them off; a list of names (`jobs,sets`)
//! turns off those. RVAs are from the preferred base `0x140000000`; the image's
//! BLAKE3 hash is checked, and the bytes of each site before anything is written.

use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use larp_loader::{call_site, call_stub, detour, patch};

mod more;
mod slots;

/// The first 16 hex digits of the supported build's BLAKE3 hash.
pub(crate) const KNOWN_BUILD: &str = "b99f876b74d4a77f";
const SWITCH: &str = "LARP_CRASH_GUARDS";

pub(crate) type Installed = Result<(), String>;

/// A guard: its name in the switch, what it did, for the log, and how often.
struct Guard {
    name: &'static str,
    said: &'static str,
    times: AtomicU64,
    install: unsafe fn(usize) -> Installed,
}

const fn guard(name: &'static str, said: &'static str, install: unsafe fn(usize) -> Installed) -> Guard {
    Guard { name, said, times: AtomicU64::new(0), install }
}

const ELEMENTS: usize = 0;
const RECORDS: usize = 1;
const MODEL: usize = 2;
const TYPE: usize = 3;
const SEARCH: usize = 4;
const SETS: usize = 6;
const CARS: usize = 8;
const SLOTS: usize = 12;
const HALVES: usize = 13;
const LISTING: usize = 14;
static GUARDS: [Guard; 19] = [
    guard("elements", "a full pool gave no element", elements),
    guard("records", "all render records were in use; those draws may have lacked textures for a moment", records),
    guard("model", "\"no model\" was answered as not loaded", model),
    guard("type", "an entry in no table was answered as having no type", kind),
    guard("search", "a search among entities without a model ended with no match", search),
    guard("jobs", "", jobs),
    guard("sets", "a set of records was kept below 64 KB; its oldest may have been dropped", sets),
    guard("scripts", "", scripts),
    guard("cars", "a vehicle's list of places was full and was thinned to the latest", cars),
    guard("pieces", "", pieces),
    guard("reads", "", reads),
    guard("frames", "", frames),
    guard("slots", "all slots for batches of jobs were in use; one was waited for or made", slots::slots),
    guard("halves", "a thing was fixed to a bone that is gone since its object broke", more::halves),
    guard("listing", "a search for something no longer drawn was ended", more::listing),
    guard("ending", "", more::ending),
    guard("shader", "", more::shader),
    guard("uploads", "", more::uploads),
    guard("request", "", more::request),
];

fn met(guard: usize) {
    GUARDS[guard].times.fetch_add(1, Ordering::Relaxed);
}

/// `mov rax, <the guard's count>; lock inc qword [rax]`.
fn count(code: &mut Vec<u8>, guard: usize) {
    code.extend([0x48, 0xb8]);
    code.extend((GUARDS[guard].times.as_ptr() as u64).to_le_bytes());
    code.extend([0xf0, 0x48, 0xff, 0x00]);
}

/// `add qword [rsp], n; ret`: back into the title `n` bytes past the call.
fn return_past(code: &mut Vec<u8>, n: i32) {
    code.extend([0x48, 0x81, 0x04, 0x24]);
    code.extend(n.to_le_bytes());
    code.push(0xc3);
}

/// How far past the return address of a call placed at `site` `to` lies.
const fn past(site: usize, to: usize) -> i32 {
    to as i32 - (site as i32 + 5)
}

/// Whether the title has `want` at `at`.
///
/// # Safety
/// `at` is in the mapped title image.
pub(crate) unsafe fn same(at: usize, want: &[u8]) -> Installed {
    // SAFETY: the caller's promise.
    if unsafe { std::slice::from_raw_parts(at as *const u8, want.len()) } == want {
        Ok(())
    } else {
        Err(format!("not the code expected at {at:#x}"))
    }
}

// --- elements ---

/// `xor edi, edi; jmp +0xc326e8`: the way out with nothing. `rcx` is the key
/// that was asked for, 0, or, from the trap, the pool.
const ELEMENT_NONE: usize = 0x00c3_263b;
const ELEMENT_NONE_OLD: [u8; 7] = [0x31, 0xff, 0xe9, 0xa6, 0x00, 0x00, 0x00];
const ELEMENT_OUT: usize = 0x00c3_26e8;
/// `int3; xor edi, edi`, which only the two tests of the pool jump to.
const ELEMENT_TRAP: usize = 0x00c3_2642;
const ELEMENT_TRAP_OLD: [u8; 3] = [0xcc, 0x31, 0xff];
/// `jmp ELEMENT_NONE`.
const ELEMENT_TRAP_NEW: [u8; 3] = [0xeb, 0xf7, 0xcc];

fn element_stub() -> Vec<u8> {
    let mut none = Vec::new();
    count(&mut none, ELEMENTS);
    // test rcx, rcx; jz past the count
    let mut code = vec![0x48, 0x85, 0xc9, 0x74, none.len() as u8];
    code.extend(none);
    code.extend([0x31, 0xff]); // xor edi, edi
    return_past(&mut code, past(ELEMENT_NONE, ELEMENT_OUT));
    code
}

unsafe fn elements(base: usize) -> Installed {
    // SAFETY: `install`'s promise. The trap is left alone unless the way out it
    // is to take is in place; the stub uses rax, which the title sets there.
    unsafe {
        same(base + ELEMENT_TRAP, &ELEMENT_TRAP_OLD)?;
        call_stub(base + ELEMENT_NONE, &ELEMENT_NONE_OLD, &element_stub()).map_err(|e| e.to_string())?;
        patch(base + ELEMENT_TRAP, &ELEMENT_TRAP_OLD, &ELEMENT_TRAP_NEW).map_err(|e| e.to_string())
    }
}

// --- records ---

/// `mov [rsi], eax; mov rax, rdi`: the index goes to the caller, the record
/// (`rdi`, null when there was none) will be returned after it is filled in.
const RECORD_TAKEN: usize = 0x04f3_fc06;
const RECORD_TAKEN_OLD: [u8; 5] = [0x89, 0x06, 0x48, 0x89, 0xf8];
/// The index of the title's record for "none", taken once at start. Before it
/// gives a record back the title compares with this one and keeps it.
const RECORD_NONE: usize = 0x06ba_7c30;
const RECORD_GIVE_BACK: usize = 0x04f3_f669;
const RECORD_GIVE_BACK_CODE: [u8; 8] = [0x3b, 0x05, 0xc1, 0x85, 0xc6, 0x01, 0x74, 0x07];

/// Where a thread writes a record that is in no pool: the title and its caller
/// fill in 48 bytes, which nothing reads.
#[repr(align(64))]
struct Scratch(UnsafeCell<[u8; 64]>);

thread_local! {
    static SCRATCH: Scratch = const { Scratch(UnsafeCell::new([0; 64])) };
}

extern "system" fn no_record() -> *mut u8 {
    met(RECORDS);
    SCRATCH.with(|s| s.0.get().cast())
}

fn record_stub(none: usize) -> Vec<u8> {
    let mut empty = vec![0x48, 0x83, 0xec, 0x28, 0x48, 0xb8]; // sub rsp, 28h; mov rax, no_record
    empty.extend((no_record as *const () as u64).to_le_bytes());
    // call rax; add rsp, 28h; mov rdi, rax; mov rcx, none
    empty.extend([0xff, 0xd0, 0x48, 0x83, 0xc4, 0x28, 0x48, 0x89, 0xc7, 0x48, 0xb9]);
    empty.extend((none as u64).to_le_bytes());
    empty.extend([0x8b, 0x01]); // mov eax, [rcx]
    let mut code = vec![0x48, 0x85, 0xff, 0x75, empty.len() as u8]; // test rdi, rdi; jnz past it
    code.extend(empty);
    code.extend(RECORD_TAKEN_OLD);
    code.push(0xc3);
    code
}

unsafe fn records(base: usize) -> Installed {
    // SAFETY: `install`'s promise. The function's last lines, with the stack
    // aligned as for a call: after them it only loads ymm0, stores it through
    // rdi and returns rax.
    unsafe {
        same(base + RECORD_GIVE_BACK, &RECORD_GIVE_BACK_CODE)?;
        call_stub(base + RECORD_TAKEN, &RECORD_TAKEN_OLD, &record_stub(base + RECORD_NONE))
            .map_err(|e| e.to_string())
    }
}

// --- model ---

/// `mov eax, -1; jmp +0x4e68576`: the branch for "no model", back to the read
/// of the table.
const MODEL_NONE: usize = 0x04e6_85c1;
const MODEL_NONE_OLD: [u8; 7] = [0xb8, 0xff, 0xff, 0xff, 0xff, 0xeb, 0xae];
/// `mov eax, ebx; add rsp, 28h; pop rbx; pop rsi; ret`.
const MODEL_OUT: usize = 0x04e6_8593;
const MODEL_OUT_CODE: [u8; 9] = [0x89, 0xd8, 0x48, 0x83, 0xc4, 0x28, 0x5b, 0x5e, 0xc3];

fn model_stub() -> Vec<u8> {
    let mut code = Vec::new();
    count(&mut code, MODEL);
    code.extend([0x31, 0xdb]); // xor ebx, ebx: not loaded
    return_past(&mut code, past(MODEL_NONE, MODEL_OUT));
    code
}

unsafe fn model(base: usize) -> Installed {
    // SAFETY: `install`'s promise; one branch enters the two instructions, at
    // the first, and the way out reads ebx alone.
    unsafe {
        same(base + MODEL_OUT, &MODEL_OUT_CODE)?;
        call_stub(base + MODEL_NONE, &MODEL_NONE_OLD, &model_stub()).map_err(|e| e.to_string())
    }
}

// --- type ---

/// The call that asks the third table, and `mov al, [rax+0eh]` behind it.
const TYPE_ASK: usize = 0x0056_eda6;
const TYPE_ASK_CODE: [u8; 8] = [0xe8, 0x75, 0xe4, 0x35, 0x02, 0x8a, 0x40, 0x0e];
const TYPE_ASK_CALL: [u8; 5] = [0xe8, 0x75, 0xe4, 0x35, 0x02];
const TYPE_THIRD: usize = 0x028c_d220;
/// An entry whose type byte is 255: no type.
static NO_TYPE: [u8; 16] = [0xff; 16];
static ASK_THIRD: AtomicUsize = AtomicUsize::new(0);

extern "system" fn ask_third(table: usize, which: u32) -> *const u8 {
    // SAFETY: the title's own function, stored before the call was aimed here,
    // with its own arguments.
    let original: extern "system" fn(usize, u32) -> *const u8 =
        unsafe { std::mem::transmute(ASK_THIRD.load(Ordering::Acquire)) };
    let entry = original(table, which);
    if entry.is_null() {
        met(TYPE);
        return NO_TYPE.as_ptr();
    }
    entry
}

unsafe fn kind(base: usize) -> Installed {
    ASK_THIRD.store(base + TYPE_THIRD, Ordering::Release);
    // SAFETY: `install`'s promise; the function has the signature of the one
    // the title called and is never freed.
    unsafe {
        same(base + TYPE_ASK, &TYPE_ASK_CODE)?;
        call_site(base + TYPE_ASK, &TYPE_ASK_CALL, ask_third as *const () as usize).map_err(|e| e.to_string())
    }
}

// --- search ---

/// `mov rcx, [r14+8]; call +0x4db6280`: the head of the search's loop, `r14` the
/// model.
const SEARCH_LOOP: usize = 0x04aa_d563;
const SEARCH_LOOP_OLD: [u8; 9] = [0x49, 0x8b, 0x4e, 0x08, 0xe8, 0x14, 0x8d, 0x30, 0x00];
const SEARCH_COUNT: usize = 0x04db_6280;
/// `xor ebp, ebp; mov eax, ebp; add rsp, 78h; pop rbx`: no match.
const SEARCH_OUT: usize = 0x04aa_d5e9;
const SEARCH_OUT_CODE: [u8; 9] = [0x31, 0xed, 0x89, 0xe8, 0x48, 0x83, 0xc4, 0x78, 0x5b];

fn search_stub(called: usize) -> Vec<u8> {
    // mov rcx, [r14+8]; jmp [rip]: the function returns where the call would have.
    let mut there = vec![0x49, 0x8b, 0x4e, 0x08, 0xff, 0x25, 0, 0, 0, 0];
    there.extend((called as u64).to_le_bytes());
    let mut code = vec![0x4d, 0x85, 0xf6, 0x74, there.len() as u8]; // test r14, r14; jz past it
    code.extend(there);
    count(&mut code, SEARCH);
    return_past(&mut code, past(SEARCH_LOOP, SEARCH_OUT));
    code
}

unsafe fn search(base: usize) -> Installed {
    // SAFETY: `install`'s promise; the loop's jump enters at the first of the
    // two instructions, and the way out sets every register it uses.
    unsafe {
        same(base + SEARCH_OUT, &SEARCH_OUT_CODE)?;
        call_stub(base + SEARCH_LOOP, &SEARCH_LOOP_OLD, &search_stub(base + SEARCH_COUNT)).map_err(|e| e.to_string())
    }
}

// --- jobs ---

/// The one call that looks up how many contexts the pool gets, and the size of
/// one that is passed on with it.
const JOBS_COUNT: usize = 0x05ad_a160;
const JOBS_COUNT_CALL: [u8; 5] = [0xe8, 0xdb, 0x4d, 0x5f, 0xff];
const JOBS_SIZE: usize = 0x05ad_a194;
const JOBS_SIZE_CODE: [u8; 6] = [0x41, 0xb8, 0x60, 0x96, 0x00, 0x00];
const JOBS_LOOKUP: usize = 0x050c_ef40;
const JOB_BYTES: u64 = 0x9660;
/// How many times the title's own count, at most, and never more than this.
const JOBS_TIMES: u32 = 4;
const JOBS_MOST: u32 = 4096;
static LOOK_UP: AtomicUsize = AtomicUsize::new(0);

/// The count the pool is made with: the title's, times [`JOBS_TIMES`] as far as
/// the memory added stays under 32 MB, or 128 MB with 24 GB of RAM or more.
fn more_jobs(title: u32, ram_gib: Option<u64>) -> u32 {
    let room = if ram_gib.is_some_and(|g| g >= 23) { 128 << 20 } else { 32 << 20 };
    let wanted = title.saturating_mul(JOBS_TIMES).min(JOBS_MOST);
    wanted.min(title.saturating_add((room / JOB_BYTES) as u32)).max(title)
}

extern "system" fn jobs_looked_up(table: usize, buckets: u32, name: u32, otherwise: u32) -> u32 {
    // SAFETY: the title's own lookup, stored before the call was aimed here,
    // with its own arguments.
    let original: extern "system" fn(usize, u32, u32, u32) -> u32 =
        unsafe { std::mem::transmute(LOOK_UP.load(Ordering::Acquire)) };
    let title = original(table, buckets, name, otherwise);
    let made = more_jobs(title, crate::modules::dstorage::total_ram_gib());
    tracing::info!(
        title,
        made,
        added_mb = (u64::from(made - title) * JOB_BYTES) >> 20,
        "crash guards: the pool of job contexts is made larger"
    );
    made
}

unsafe fn jobs(base: usize) -> Installed {
    LOOK_UP.store(base + JOBS_LOOKUP, Ordering::Release);
    // SAFETY: `install`'s promise; as for `kind`.
    unsafe {
        same(base + JOBS_SIZE, &JOBS_SIZE_CODE)?;
        call_site(base + JOBS_COUNT, &JOBS_COUNT_CALL, jobs_looked_up as *const () as usize).map_err(|e| e.to_string())
    }
}

// --- sets ---

/// Makes room in a set for so many bytes more: every record added, and every set
/// put into another, comes through here. At a full set the title itself drops
/// and tidies up here, so no caller keeps a record's address across it.
const SET_GROW: usize = 0x04da_2e30;
const SET_GROW_CODE: [u8; 18] = [
    0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x20, 0x0f, 0xb7, 0x69, 0x26, 0x0f, 0xb7,
    0x41, 0x28,
];
/// Its five pushes and the frame's allocation.
const SET_GROW_ENTRY: usize = 10;
/// Its one call of the function that picks the new size, from the old one and
/// the bytes needed: twice the old one and 512, or the bytes needed if more.
const SET_SIZE: usize = 0x04da_2e6b;
const SET_SIZE_CALL: [u8; 5] = [0xe8, 0x30, 0x01, 0x00, 0x00];
const SET_BIGGER: usize = 0x04da_2fa0;
const SET_BIGGER_CODE: [u8; 14] =
    [0x56, 0x48, 0x83, 0xec, 0x20, 0x89, 0xd6, 0xe8, 0x14, 0x00, 0x00, 0x00, 0x39, 0xf0];
/// The title's own way to drop one record, and to tidy a set up after it.
const SET_DROP: usize = 0x04e4_e790;
const SET_DROP_CODE: [u8; 16] =
    [0x56, 0x48, 0x83, 0xec, 0x20, 0x0f, 0xb7, 0x41, 0x0c, 0xa9, 0x00, 0x10, 0x00, 0x00, 0x75, 0x1a];
const SET_TIDY: usize = 0x0529_6600;
const SET_TIDY_CODE: [u8; 16] =
    [0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x18];
/// The set's size stored in 16 bits: `mov [r14+8], rbx; mov [r14+28h], di`.
const SET_GROWN: usize = 0x04da_2eac;
const SET_GROWN_CODE: [u8; 9] = [0x49, 0x89, 0x5e, 0x08, 0x66, 0x41, 0x89, 0x7e, 0x28];

const SET_KIND: u8 = 0x1a;
/// No set gets larger than this (the title tidies one up to a multiple of 256
/// above what is in it, and 0x10000 does not fit), and what a set that would is
/// brought down to.
const SET_FULL: u32 = 0xff00;
const SET_KEEP: u32 = 0x8000;
static SET_GROW_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static TITLE: AtomicUsize = AtomicUsize::new(0);

/// A record of a set: its address, its size and its kind (0: dropped).
type Record = (usize, u8, u8);

/// The records in `bytes`, newest first, mapped at `at`; `None` if they do not
/// fill it exactly, as the title's always do.
fn records_in(bytes: &[u8], at: usize, count: u16) -> Option<Vec<Record>> {
    let mut found = Vec::with_capacity(usize::from(count));
    let mut pos = 0;
    for _ in 0..count {
        let head = bytes.get(pos..pos + 16)?;
        let (size, kind) = (head[14], head[15]);
        if size < 16 {
            return None;
        }
        found.push((at + pos, size, kind));
        pos += usize::from(size);
    }
    (pos == bytes.len()).then_some(found)
}

/// The size a set gets: the title's choice, or [`SET_FULL`] where that is less
/// and enough.
fn within(title: u32, needed: u32) -> u32 {
    if needed <= SET_FULL { title.min(SET_FULL) } else { title }
}

/// The oldest records of [`SET_KIND`] to drop so that a set that would grow past
/// [`SET_FULL`] with `more` bytes comes down to [`SET_KEEP`], or lower if those
/// need it. None while there is room.
fn to_drop(records: &[Record], more: u32) -> Vec<usize> {
    let mut live: u32 = records.iter().filter(|r| r.2 != 0).map(|r| u32::from(r.1)).sum();
    if live.saturating_add(more) <= SET_FULL {
        return Vec::new();
    }
    let keep = SET_KEEP.min(SET_FULL.saturating_sub(more));
    let mut drop = Vec::new();
    for &(at, size, kind) in records.iter().rev() {
        if live <= keep {
            break;
        }
        if kind == SET_KIND {
            drop.push(at);
            live -= u32::from(size);
        }
    }
    drop
}

/// # Safety
/// `set` is one the title is adding to on this thread.
unsafe fn make_room(set: usize, more: u32) {
    // SAFETY: the caller's promise; the set's records are the last `used` of
    // the `size` bytes at its pointer.
    let (records, count) = unsafe {
        let half = |offset: usize| ((set + offset) as *const u16).read_unaligned();
        let (count, used, size) = (half(0x24), usize::from(half(0x26)), usize::from(half(0x28)));
        let start = ((set + 8) as *const usize).read_unaligned();
        if start == 0 || used > size {
            return;
        }
        let at = start + size - used;
        (records_in(std::slice::from_raw_parts(at as *const u8, used), at, count), count)
    };
    let Some(records) = records else { return };
    let drop = to_drop(&records, more);
    if drop.is_empty() {
        return;
    }
    let title = TITLE.load(Ordering::Acquire);
    type One = extern "system" fn(usize);
    // SAFETY: the title's own functions, whose code was compared, on the thread
    // that has the set: each record is one of the set's, and still there.
    unsafe {
        let drop_one: One = std::mem::transmute::<usize, One>(title + SET_DROP);
        let tidy: One = std::mem::transmute::<usize, One>(title + SET_TIDY);
        for &record in &drop {
            drop_one(record);
        }
        tidy(set);
    }
    met(SETS);
    tracing::debug!(count, dropped = drop.len(), "crash guards: a set of records near 64 KB");
}

extern "system" fn set_grown(set: usize, more: u32) -> usize {
    // SAFETY: the title's function as it was, with its own arguments; the set
    // is the one it is about to read the same field of.
    unsafe {
        if u32::from(((set + 0x26) as *const u16).read_unaligned()).saturating_add(more) > SET_FULL {
            make_room(set, more);
        }
        let original: extern "system" fn(usize, u32) -> usize =
            std::mem::transmute(SET_GROW_ORIGINAL.load(Ordering::Acquire));
        original(set, more)
    }
}

extern "system" fn set_size(old: u32, needed: u32) -> u32 {
    // SAFETY: the title's own function, whose code was compared, with its own
    // arguments; `TITLE` was stored before the call was aimed here.
    let bigger: extern "system" fn(u32, u32) -> u32 =
        unsafe { std::mem::transmute(TITLE.load(Ordering::Acquire) + SET_BIGGER) };
    let title = bigger(old, needed);
    let size = within(title, needed);
    if size != title {
        met(SETS);
    }
    size
}

unsafe fn sets(base: usize) -> Installed {
    TITLE.store(base, Ordering::Release);
    // SAFETY: `install`'s promise; whole instructions with nothing relative in
    // them, and both functions take two arguments, in registers. Without the
    // second hook the first still does its part.
    unsafe {
        same(base + SET_GROW, &SET_GROW_CODE)?;
        same(base + SET_BIGGER, &SET_BIGGER_CODE)?;
        same(base + SET_DROP, &SET_DROP_CODE)?;
        same(base + SET_TIDY, &SET_TIDY_CODE)?;
        same(base + SET_GROWN, &SET_GROWN_CODE)?;
        call_site(base + SET_SIZE, &SET_SIZE_CALL, set_size as *const () as usize).map_err(|e| e.to_string())?;
        detour(
            base + SET_GROW,
            &SET_GROW_CODE[..SET_GROW_ENTRY],
            &[],
            set_grown as *const () as usize,
            &SET_GROW_ORIGINAL,
        )
        .map_err(|e| e.to_string())
    }
}

// --- cars ---

/// `mov eax, [rbp+4cch]; cmp eax, [rbp+4c8h]` before a place is added: `rbp` the
/// vehicle's part, the list's length and its room. Where they are the same the
/// title makes more room.
const CAR_ADD: usize = 0x0314_bc94;
const CAR_ADD_OLD: [u8; 12] = [0x8b, 0x85, 0xcc, 0x04, 0x00, 0x00, 0x3b, 0x85, 0xc8, 0x04, 0x00, 0x00];
/// The place stored: 16 bytes, a float and a byte, 32 bytes apart.
const CAR_STORE: usize = 0x0314_bf71;
const CAR_STORE_CODE: [u8; 19] = [
    0x48, 0xc1, 0xe0, 0x05, 0xc5, 0xf8, 0x29, 0x3c, 0x07, 0xc5, 0xfa, 0x11, 0x74, 0x07, 0x10, 0x88,
    0x4c, 0x07, 0x14,
];
/// In the vehicle's update: `mov qword [rsp+1b8h], 100h`, its array's room.
const CAR_ARRAY: usize = 0x03d4_3ce7;
const CAR_ARRAY_CODE: [u8; 12] = [0x48, 0xc7, 0x84, 0x24, 0xb8, 0x01, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00];
/// The length and the address of the list in the vehicle's part.
const CAR_COUNT: usize = 0x4cc;
const CAR_PLACES: usize = 0x4d0;
/// The most places the update has room for beside the vehicle's own: a number for
/// the first camera and one for each of the six others there can be.
const CAR_MOST: usize = 0x100 / (1 + 6) - 1;

/// A place in the list, and how much of it the title writes.
type Place = [u8; 32];
const PLACE_WRITTEN: usize = 21;

/// Moves the latest places that differ to the front, in their order and fewer
/// than [`CAR_MOST`], and says how many they are.
fn latest_places(places: &mut [Place]) -> usize {
    let mut kept = [[0u8; 32]; CAR_MOST - 1];
    let mut n = 0;
    for place in places.iter().rev() {
        if n == kept.len() {
            break;
        }
        if kept[..n].iter().all(|k| k[..PLACE_WRITTEN] != place[..PLACE_WRITTEN]) {
            kept[n] = *place;
            n += 1;
        }
    }
    kept[..n].reverse();
    places[..n].copy_from_slice(&kept[..n]);
    n
}

/// Thins the list of the vehicle's part `car`, which is full, and says how long it
/// is then.
extern "system" fn car_places(car: usize) -> u32 {
    // SAFETY: the title's own fields, in the hands of the thread that is about to
    // add to the list; it has as many places as it says.
    unsafe {
        let count = (car + CAR_COUNT) as *mut u32;
        let places = ((car + CAR_PLACES) as *const *mut Place).read_unaligned();
        let before = count.read_unaligned();
        if places.is_null() {
            return before;
        }
        let after = latest_places(std::slice::from_raw_parts_mut(places, before as usize)) as u32;
        count.write_unaligned(after);
        met(CARS);
        after
    }
}

fn car_stub() -> Vec<u8> {
    let mut full = vec![0x52, 0x48, 0x83, 0xec, 0x20, 0x48, 0x89, 0xe9, 0x48, 0xb8]; // push rdx; sub rsp, 20h; mov rcx, rbp; mov rax, car_places
    full.extend((car_places as *const () as u64).to_le_bytes());
    full.extend([0xff, 0xd0, 0x48, 0x83, 0xc4, 0x20, 0x5a]); // call rax; add rsp, 20h; pop rdx
    let mut code = CAR_ADD_OLD[..6].to_vec();
    code.extend([0x83, 0xf8, CAR_MOST as u8, 0x72, full.len() as u8]); // cmp eax, CAR_MOST; jb past it
    code.extend(full);
    code.extend(&CAR_ADD_OLD[6..]);
    code.push(0xc3);
    code
}

unsafe fn cars(base: usize) -> Installed {
    // SAFETY: `install`'s promise; the one jump near goes to the instruction before
    // the two. Both ways on from here set every register a call may change but rax
    // and rdx, and the stack is aligned as for a call.
    unsafe {
        same(base + CAR_STORE, &CAR_STORE_CODE)?;
        same(base + CAR_ARRAY, &CAR_ARRAY_CODE)?;
        call_stub(base + CAR_ADD, &CAR_ADD_OLD, &car_stub()).map_err(|e| e.to_string())
    }
}

// --- pieces ---

/// The one call that looks up how many records the pool of map pieces gets, the
/// name it looks up before it, and the size of one behind it.
const PIECES_COUNT: usize = 0x05ab_b940;
const PIECES_COUNT_CALL: [u8; 5] = [0xe8, 0xfb, 0x35, 0x61, 0xff];
const PIECES_NAME: usize = 0x05ab_b92d;
const PIECES_NAME_CODE: [u8; 6] = [0x41, 0xb8, 0xe3, 0x75, 0xfc, 0x1e];
const PIECES_SIZE: usize = 0x05ab_b974;
const PIECES_SIZE_CODE: [u8; 6] = [0x41, 0xb8, 0xc0, 0x00, 0x00, 0x00];
/// A record, and its place in the pool's list of free ones.
const PIECE_BYTES: u64 = 0xc0 + 4;
/// The list numbers the records in 17 bits, of which 0x1fffe says "none left".
const PIECES_MOST: u32 = 0x1_fff0;
/// How many records are added, at most: what the title asks for itself.
const PIECES_ADDED: u32 = 55_000;
/// The size of the heap the pool is made in, for each console, in the title's
/// table: on the smaller one the title leaves little of it free.
const PIECES_HEAPS: [(usize, u64); 2] = [(0x0618_6280, 258 << 20), (0x0618_62d0, 596 << 20)];
const PIECES_ROOM: u64 = 11 << 20;
const _: () = assert!(PIECES_ADDED as u64 * PIECE_BYTES <= PIECES_ROOM);
static PIECES_LOOK_UP: AtomicUsize = AtomicUsize::new(0);

/// The count the pool is made with: twice the title's, within the room made.
fn more_pieces(title: u32) -> u32 {
    title.saturating_add(title.min(PIECES_ADDED)).min(PIECES_MOST).max(title)
}

extern "system" fn pieces_looked_up(table: usize, buckets: u32, name: u32, otherwise: u32) -> u32 {
    // SAFETY: the title's own lookup, stored before the call was aimed here,
    // with its own arguments.
    let original: extern "system" fn(usize, u32, u32, u32) -> u32 =
        unsafe { std::mem::transmute(PIECES_LOOK_UP.load(Ordering::Acquire)) };
    let title = original(table, buckets, name, otherwise);
    let made = more_pieces(title);
    tracing::info!(title, made, "crash guards: the pool of the map pieces' records is made larger");
    made
}

unsafe fn pieces(base: usize) -> Installed {
    PIECES_LOOK_UP.store(base + JOBS_LOOKUP, Ordering::Release);
    // SAFETY: `install`'s promise; as for `kind`. All is compared before the
    // first write, and the heaps are larger before the pool is.
    unsafe {
        same(base + PIECES_NAME, &PIECES_NAME_CODE)?;
        same(base + PIECES_COUNT, &PIECES_COUNT_CALL)?;
        same(base + PIECES_SIZE, &PIECES_SIZE_CODE)?;
        for (at, bytes) in PIECES_HEAPS {
            same(base + at, &bytes.to_le_bytes())?;
        }
        for (at, bytes) in PIECES_HEAPS {
            patch(base + at, &bytes.to_le_bytes(), &(bytes + PIECES_ROOM).to_le_bytes()).map_err(|e| e.to_string())?;
        }
        call_site(base + PIECES_COUNT, &PIECES_COUNT_CALL, pieces_looked_up as *const () as usize)
            .map_err(|e| e.to_string())
    }
}

// --- scripts ---

unsafe fn scripts(base: usize) -> Installed {
    if larp_loader::script_guard(base) { Ok(()) } else { Err("not the code expected".into()) }
}

// --- reads, frames ---

unsafe fn reads(base: usize) -> Installed {
    if larp_loader::script_reads(base) { Ok(()) } else { Err("not the code expected".into()) }
}

unsafe fn frames(base: usize) -> Installed {
    if larp_loader::frame_pool_wait(base) { Ok(()) } else { Err("not the code expected".into()) }
}

/// Whether the guard `name` is to be placed, by the switch's value.
pub(crate) fn wanted(value: Option<&str>, name: &str) -> bool {
    let Some(value) = value.map(str::trim) else { return true };
    let off = |v: &str| ["0", "off", "false", "no"].iter().any(|o| v.eq_ignore_ascii_case(o));
    !off(value) && !value.split(',').any(|v| v.trim().eq_ignore_ascii_case(name))
}

/// Whether a count is to be said: the first time, and each time it doubled.
fn due(said: u64, now: u64) -> bool {
    now > said && now >= said.saturating_mul(2)
}

/// Says in the log what the guards did, for as long as the game runs.
fn tell() {
    let mut said = [0u64; GUARDS.len()];
    let mut scripts_said = [0u64; 6];
    let (mut reads_said, mut frames_said) = (0u64, 0u64);
    loop {
        std::thread::sleep(Duration::from_secs(2));
        for (guard, said) in GUARDS.iter().zip(&mut said) {
            let times = guard.times.load(Ordering::Relaxed);
            if due(*said, times) {
                *said = times;
                tracing::warn!(times, "crash guard {}: {}; the game goes on", guard.name, guard.said);
            }
        }
        for (seen, said) in larp_loader::script_guard_seen().iter().zip(&mut scripts_said) {
            if due(*said, seen.times) {
                *said = seen.times;
                tracing::warn!(
                    times = seen.times,
                    script = format_args!("{:#010x}", seen.script),
                    at = format_args!("{:#x}", seen.at),
                    "crash guard scripts: {}; if the mission is stuck, load an earlier save",
                    seen.what
                );
            }
        }
        let (times, at) = larp_loader::script_reads_seen();
        if due(reads_said, times) {
            reads_said = times;
            tracing::warn!(
                times,
                at = format_args!("{at:#x}"),
                "crash guard reads: a read through nothing gave 0; if something in the mission does not go on, load an earlier save"
            );
        }
        let times = larp_loader::frame_pool_waits();
        if due(frames_said, times) {
            frames_said = times;
            tracing::warn!(times, "crash guard frames: a thread asked a frame pool for room before it was set up, and waited");
        }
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
    for guard in &GUARDS {
        if !wanted(value.as_deref(), guard.name) {
            off.push(guard.name);
            continue;
        }
        // SAFETY: the caller's promise; each compares the title's code before
        // it writes anything.
        match unsafe { (guard.install)(base) } {
            Ok(()) => on.push(guard.name),
            Err(why) => tracing::warn!("crash guard {}: left out: {why}", guard.name),
        }
    }
    tracing::info!(on = on.join(","), off = off.join(","), "crash guards ({SWITCH}=0 turns them off)");
    if !on.is_empty()
        && let Err(e) = std::thread::Builder::new().name("larp guards".into()).stack_size(256 << 10).spawn(tell)
    {
        tracing::warn!("crash guards: what they do will not be in the log: {e}");
    }
}

/// For tests, given the title's executable (`LARP_TITLE_EXE`, only read): where a copy of its image is
/// that nothing runs, its sections where they load. Kept for as long as the tests run.
#[cfg(test)]
pub(crate) fn title_copy() -> Option<usize> {
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
    let file = std::fs::read(std::env::var_os("LARP_TITLE_EXE")?).expect("LARP_TITLE_EXE is read");
    let u16_at = |at: usize| u16::from_le_bytes(file[at..at + 2].try_into().unwrap()) as usize;
    let u32_at = |at: usize| u32::from_le_bytes(file[at..at + 4].try_into().unwrap()) as usize;
    let header = u32_at(0x3c);
    let size = u32_at(header + 24 + 56);
    // SAFETY: memory of our own for the sections.
    let base = unsafe { VirtualAlloc(std::ptr::null(), size, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) } as *mut u8;
    assert!(!base.is_null());
    let sections = header + 24 + u16_at(header + 20);
    for section in (0..u16_at(header + 6)).map(|i| sections + i * 40) {
        let (at, len, from) = (u32_at(section + 12), u32_at(section + 16), u32_at(section + 20));
        assert!(from + len <= file.len() && at + len <= size);
        // SAFETY: within the file and within the memory, as checked.
        unsafe { std::ptr::copy_nonoverlapping(file.as_ptr().add(from), base.add(at), len) };
    }
    Some(base as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_turns_off_all_or_those_named() {
        assert!(wanted(None, "jobs"));
        assert!(wanted(Some(""), "jobs"));
        assert!(wanted(Some("1"), "jobs"));
        assert!(!wanted(Some(" 0 "), "jobs"));
        assert!(!wanted(Some("OFF"), "jobs"));
        assert!(!wanted(Some("sets, Jobs"), "jobs"));
        assert!(wanted(Some("sets, jobs"), "model"));
    }

    /// Given the title's executable, places every guard in a copy of its image: each finds the code it
    /// was written for.
    #[test]
    fn every_guard_finds_its_code_in_the_title() {
        let Some(base) = title_copy() else { return };
        for guard in &GUARDS {
            // SAFETY: an image of the title that nothing runs.
            assert_eq!(unsafe { (guard.install)(base) }, Ok(()), "{}", guard.name);
        }
    }

    #[test]
    fn a_count_is_said_first_and_when_it_doubled() {
        assert!(!due(0, 0));
        assert!(due(0, 1));
        assert!(!due(4, 7));
        assert!(due(4, 8));
        assert!(!due(8, 8));
    }

    #[test]
    fn the_stubs_fit_and_go_back_where_they_should() {
        for code in [element_stub(), record_stub(0x1234), model_stub(), search_stub(0x5678), car_stub()] {
            assert!(code.len() <= 48, "{}", code.len());
            assert_eq!(code.last(), Some(&0xc3));
        }
        assert_eq!(past(ELEMENT_NONE, ELEMENT_OUT), 0xa8);
        assert_eq!(past(MODEL_NONE, MODEL_OUT), -0x33);
        assert_eq!(past(SEARCH_LOOP, SEARCH_OUT), 0x81);
        // The trap's short jump: from behind its two bytes to the way out.
        assert_eq!(ELEMENT_TRAP as i64 + 2 + i64::from(ELEMENT_TRAP_NEW[1] as i8), ELEMENT_NONE as i64);
    }

    #[test]
    fn the_job_pool_grows_within_its_memory() {
        assert_eq!(more_jobs(100, Some(16)), 400);
        assert_eq!(more_jobs(1000, Some(15)), 1000 + ((32u64 << 20) / JOB_BYTES) as u32);
        assert_eq!(more_jobs(1000, Some(32)), 4000);
        assert_eq!(more_jobs(1000, None), more_jobs(1000, Some(8)));
        assert_eq!(more_jobs(5000, Some(64)), 5000);
        assert_eq!(more_jobs(0, Some(64)), 0);
    }

    #[test]
    fn the_pool_of_map_pieces_doubles_within_its_heap_and_its_numbers() {
        assert_eq!(more_pieces(55_000), 110_000);
        assert_eq!(more_pieces(0), 0);
        assert_eq!(more_pieces(100_000), PIECES_MOST);
        assert_eq!(more_pieces(PIECES_MOST + 5), PIECES_MOST + 5);
        const { assert!(PIECES_MOST < 0x1_fffe) };
    }

    #[test]
    fn a_full_list_of_places_keeps_the_latest_that_differ() {
        // The vehicle's own place and a full list, with the most cameras.
        const { assert!(CAR_MOST == 35 && (1 + CAR_MOST) * 7 <= 0x100) };
        let place = |n: u32| {
            let mut p = [0u8; 32];
            p[..4].copy_from_slice(&n.to_le_bytes());
            p
        };
        // A pause: the same place again and again, with leftovers behind what is written.
        let mut paused = vec![place(7); 500];
        paused[499][30] = 1;
        assert_eq!(latest_places(&mut paused), 1);
        assert_eq!(paused[0][..PLACE_WRITTEN], place(7)[..PLACE_WRITTEN]);
        let mut moving: Vec<Place> = (0..500).map(place).collect();
        assert_eq!(latest_places(&mut moving), CAR_MOST - 1);
        assert!(moving[..CAR_MOST - 1].iter().zip(500 - 34..).all(|(p, n)| *p == place(n)));
        // As the title has it in memory: the length and the address are written and read there.
        let mut list = vec![place(3); 35];
        let mut car = vec![0u8; 0x4d8];
        car[CAR_COUNT..CAR_COUNT + 4].copy_from_slice(&35u32.to_le_bytes());
        car[CAR_PLACES..].copy_from_slice(&(list.as_mut_ptr() as u64).to_le_bytes());
        assert_eq!(car_places(car.as_mut_ptr() as usize), 1);
        assert_eq!(car[CAR_COUNT..CAR_COUNT + 4], 1u32.to_le_bytes());
    }

    #[test]
    fn a_set_grows_to_what_its_size_can_say() {
        assert_eq!(within(0x5000, 0x4030), 0x5000);
        assert_eq!(within(0x1_0600, 0x8230), SET_FULL);
        assert_eq!(within(0x1_0600, SET_FULL), SET_FULL);
        // Not enough: as the title has it.
        assert_eq!(within(0x1_ff00, SET_FULL + 1), 0x1_ff00);
    }

    #[test]
    fn a_full_set_drops_its_oldest_of_the_one_kind() {
        let mut bytes = Vec::new();
        let mut add = |size: u8, kind: u8| {
            let mut r = vec![0; usize::from(size)];
            (r[14], r[15]) = (size, kind);
            bytes.extend(r);
        };
        for i in 0..1360 {
            add(0x30, if i == 1359 { 5 } else { SET_KIND });
        }
        let records = records_in(&bytes, 0x1000, 1360).unwrap();
        let drop = to_drop(&records, 0x30);
        // The last, the oldest, is of another kind and stays.
        assert_eq!(drop[0], 0x1000 + 1358 * 0x30);
        assert_eq!((1360 - drop.len()) * 0x30, 0x7fe0);
        assert!(to_drop(&records[1..], 0x30).is_empty());
        // Another set put into this one: down to where both fit.
        let drop = to_drop(&records, 0xc000);
        assert!((1360 - drop.len()) * 0x30 + 0xc000 <= SET_FULL as usize);
        assert!(records_in(&bytes[..100], 0, 3).is_none());
        assert!(records_in(&bytes, 0, 1359).is_none());
    }
}
