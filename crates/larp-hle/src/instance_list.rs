//! Keeps the title's visible-object instance list within its fixed capacity.
//!
//! The title appends to a fixed array of 47,500 records (32 bytes each) and a
//! companion array of 5,500 batches (16 bytes each) without bounds checking.
//! Overflowing either array overwrites the list's own next-record pointer.
//!
//! `LARP_INSTANCE_LIST_GUARD=0` disables this guard cleanly.

use std::sync::OnceLock;
use std::sync::atomic::{
    AtomicU32, AtomicU64, AtomicUsize,
    Ordering::{Acquire, Relaxed, SeqCst},
};
use std::time::Instant;

const KNOWN_BUILD: &str = "b99f876b74d4a77f";
const SWITCH: &str = "LARP_INSTANCE_LIST_GUARD";
const LINE_EVERY_MS: u64 = 30_000;

#[derive(Clone, Copy)]
struct InstanceList {
    add_rva: usize,
    add_entry: &'static [u8],
    add_batch_rva: usize,
    add_batch_entry: &'static [u8],
    scan_next_at: usize,
    records: usize,
    next: usize,
    batches: usize,
    batches_used: usize,
}

impl InstanceList {
    const RECORD: usize = 32;

    const fn most_records(&self) -> usize {
        (self.next - self.records) / Self::RECORD
    }

    const fn most_batches(&self) -> usize {
        (self.batches_used - self.batches) / 16
    }
}

const RETAIL_LIST: InstanceList = InstanceList {
    add_rva: 0x25e_6310,
    add_entry: &[0x56, 0x57, 0x53, 0xb8, 0x20, 0x00, 0x00, 0x00],
    add_batch_rva: 0x4f2_aad0,
    add_batch_entry: &[0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x20],
    scan_next_at: 0x2_8578,
    records: 0x940_bff0,
    next: 0x957_f170,
    batches: 0x93f_6820,
    batches_used: 0x940_bfe0,
};

fn wanted(value: Option<&str>) -> bool {
    !matches!(
        value.map(str::trim).map(str::to_ascii_lowercase).as_deref(),
        Some("0" | "off" | "false" | "no")
    )
}

static TABLE: OnceLock<(InstanceList, usize)> = OnceLock::new();
static ADD: AtomicUsize = AtomicUsize::new(0);
static ADD_BATCH: AtomicUsize = AtomicUsize::new(0);
static RECORDS: AtomicUsize = AtomicUsize::new(0);
static BATCHES: AtomicUsize = AtomicUsize::new(0);
static LEFT_OUT: AtomicU64 = AtomicU64::new(0);
static LAST_LINE: AtomicU64 = AtomicU64::new(0);
static START: OnceLock<Instant> = OnceLock::new();

struct Claim<'a> {
    under_way: &'a AtomicUsize,
    places: usize,
}

impl<'a> Claim<'a> {
    fn take(
        under_way: &'a AtomicUsize,
        most: usize,
        wanted: usize,
        used: impl Fn() -> usize,
    ) -> Option<Self> {
        let mut places = wanted;
        while places != 0 {
            let others = under_way.fetch_add(places, SeqCst);
            let claim = Self { under_way, places };
            let free = most.saturating_sub(used().saturating_add(others));
            if free >= places {
                return Some(claim);
            }
            drop(claim);
            places = free;
        }
        None
    }
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        self.under_way.fetch_sub(self.places, SeqCst);
    }
}

fn records(t: &InstanceList, base: usize, next: usize) -> usize {
    match next.checked_sub(base + t.records) {
        Some(bytes) if bytes.is_multiple_of(InstanceList::RECORD) => bytes / InstanceList::RECORD,
        _ => t.most_records(),
    }
}

fn claim_records(t: &InstanceList, base: usize, wanted: usize) -> Option<Claim<'static>> {
    Claim::take(&RECORDS, t.most_records(), wanted, || {
        // SAFETY: title pointer in the mapped image, aligned and updated atomically.
        records(t, base, unsafe { AtomicUsize::from_ptr((base + t.next) as *mut usize) }.load(SeqCst))
    })
}

fn claim_batch(t: &InstanceList, base: usize) -> Option<Claim<'static>> {
    Claim::take(&BATCHES, t.most_batches(), 1, || {
        // SAFETY: title counter in the mapped image, aligned and updated atomically.
        unsafe { AtomicU32::from_ptr((base + t.batches_used) as *mut u32) }.load(SeqCst) as usize
    })
}

fn left_out(count: usize) {
    let n = LEFT_OUT.fetch_add(count as u64, Relaxed) + count as u64;
    let now = START.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1;
    let last = LAST_LINE.load(Relaxed);
    if (last == 0 || now >= last + LINE_EVERY_MS)
        && LAST_LINE.compare_exchange(last, now, Relaxed, Relaxed).is_ok()
    {
        tracing::warn!(
            "instance list guard: visible object list is full; {n} records left out so far ({SWITCH}=0 disables)"
        );
    }
}

extern "system" fn add(object: usize) -> usize {
    let Some((t, base)) = TABLE.get() else { return 0 };
    let Some(_claim) = claim_records(t, *base, 1) else {
        left_out(1);
        return 0;
    };
    // SAFETY: original function stored before the detour could execute.
    let original: extern "system" fn(usize) -> usize = unsafe { std::mem::transmute(ADD.load(Acquire)) };
    original(object)
}

extern "system" fn add_batch(job: *const usize, batch: *mut u32) -> usize {
    // SAFETY: original function stored before the detour could execute.
    let original: extern "system" fn(*const usize, *mut u32) -> usize =
        unsafe { std::mem::transmute(ADD_BATCH.load(Acquire)) };
    let Some((t, base)) = TABLE.get() else { return original(job, batch) };
    // SAFETY: job and batch pointers belong to the calling visibility job.
    let (next_at, found) = unsafe { (*((*job + t.scan_next_at) as *const usize), *batch.add(1)) };
    if next_at != base + t.next || found == 0 {
        return original(job, batch);
    }
    let claims = claim_batch(t, *base)
        .and_then(|b| Some((b, claim_records(t, *base, found as usize)?)));
    let kept = claims.as_ref().map_or(0, |(_, r)| r.places as u32);
    if kept < found {
        left_out((found - kept) as usize);
        // SAFETY: batch count owned by this call; clamping prevents overflow.
        unsafe { *batch.add(1) = kept };
    }
    original(job, batch)
}

/// Installs the visible-object instance list bounds guard on the supported build.
///
/// # Safety
/// `base` is the mapped title image and no title thread runs yet.
pub unsafe fn install(blake3_hex: &str, base: usize) {
    if !blake3_hex.to_ascii_lowercase().starts_with(KNOWN_BUILD) {
        return;
    }
    if !wanted(std::env::var(SWITCH).ok().as_deref()) {
        tracing::info!("instance list guard: off ({SWITCH}=0)");
        return;
    }
    let t = RETAIL_LIST;
    let places = [
        (t.add_rva, t.add_entry, add as *const () as usize, &ADD),
        (t.add_batch_rva, t.add_batch_entry, add_batch as *const () as usize, &ADD_BATCH),
    ];
    for (rva, entry, ..) in places {
        // SAFETY: mapped image checked by caller hash.
        let got = unsafe { std::slice::from_raw_parts((base + rva) as *const u8, entry.len()) };
        if got != entry {
            tracing::warn!(
                "instance list guard: image differs at title+{rva:#x}; not installed"
            );
            return;
        }
    }
    let _ = TABLE.set((t, base));
    for (rva, entry, hook, original) in places {
        // SAFETY: entries verified above, whole non-RIP-relative instructions, no title threads running.
        if let Err(e) = unsafe { larp_loader::detour(base + rva, entry, &[], hook, original) } {
            tracing::warn!("instance list guard: failed at title+{rva:#x}: {e}");
            return;
        }
    }
    tracing::info!(
        records = t.most_records(),
        batches = t.most_batches(),
        "instance list guard: installed ({SWITCH}=0 disables)"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retail_capacities_match_expected_limits() {
        assert_eq!(RETAIL_LIST.most_records(), 47_500);
        assert_eq!(RETAIL_LIST.most_batches(), 5_500);
    }

    #[test]
    fn only_a_no_turns_the_guard_off() {
        assert!(wanted(None) && wanted(Some("1")) && wanted(Some("")));
        assert!(!wanted(Some("0")) && !wanted(Some(" OFF ")) && !wanted(Some("no")));
    }

    #[test]
    fn invalid_next_pointer_counts_as_full() {
        const BASE: usize = 0x7ffd_1ea4_0000;
        let first = BASE + RETAIL_LIST.records;
        assert_eq!(records(&RETAIL_LIST, BASE, first), 0);
        assert_eq!(records(&RETAIL_LIST, BASE, first + 96), 3);
        assert_eq!(records(&RETAIL_LIST, BASE, BASE + RETAIL_LIST.next), 47_500);
        for next in [0, 0x2_6728_2200, first - 32, first + 1, BASE + RETAIL_LIST.next + 32, usize::MAX] {
            assert!(records(&RETAIL_LIST, BASE, next) >= 47_500, "{next:#x}");
        }
    }

    #[test]
    fn claim_takes_remaining_and_releases_on_drop() {
        let under_way = AtomicUsize::new(0);
        let take = |w, used| Claim::take(&under_way, 100, w, move || used);
        assert_eq!(take(20, 80).map(|c| c.places), Some(20));
        assert_eq!(take(20, 81).map(|c| c.places), Some(19));
        assert!(take(20, 100).is_none());
        let first = take(20, 70).unwrap();
        let second = take(20, 70).unwrap();
        assert_eq!((first.places, second.places), (20, 10));
        assert!(take(1, 70).is_none());
        drop((first, second));
        assert_eq!(under_way.load(Relaxed), 0);
    }
}
