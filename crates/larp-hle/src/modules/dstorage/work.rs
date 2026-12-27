//! What the workers' requests cost in play, a line every five seconds while
//! requests run (`larp_loading_v1`): by how each was served, how many, their
//! destination bytes, the time from start to end and the processor time of
//! it. Two calls into the system a request. `again` says how many of the
//! zlib ones (`inflated` and `kept`) were met before in this run, and in the
//! last minute; `again_within_mb` how many KB of them came back before that
//! many MB of others had been asked for, which is about what a memory of that
//! size would hold at least.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
use std::time::Instant;

use super::stats::Served;
use super::{BCPACK, Request, ZLIB, kept, store};

const KINDS: [&str; 6] = ["plain", "inflated", "unpacked", "stored", "failed", "kept"];
/// Requests, destination bytes, elapsed us and processor cycles by kind.
static SUMS: [[AtomicU64; 4]; KINDS.len()] = [const { [const { AtomicU64::new(0) }; 4] }; KINDS.len()];
/// When the last line was printed, in ms since the first request.
static SAID: AtomicU64 = AtomicU64::new(0);
const EVERY_MS: u64 = 5_000;

/// The inflated requests met last, by place in their files: each slot holds
/// the upper bits of one's number and the second it was met in ([`met`]).
const SLOTS: usize = 1 << 20;
static MET: [AtomicU64; SLOTS] = [const { AtomicU64::new(0) }; SLOTS];
/// Of the inflated ones: requests and bytes met before, and of those the
/// ones met in the last minute.
static AGAIN: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
/// MB of zlib requests met so far in all, and when each slot's was met last.
static VOLUME: AtomicU64 = AtomicU64::new(0);
static MET_AT: [AtomicU32; SLOTS] = [const { AtomicU32::new(0) }; SLOTS];
/// Sizes of memory in MB, and the bytes that came back within each.
const WITHIN: [u64; 4] = [64, 192, 384, 768];
static WITHIN_BYTES: [AtomicU64; WITHIN.len()] = [const { AtomicU64::new(0) }; WITHIN.len()];
/// Bits of a slot that hold the second.
const SECOND_BITS: u32 = 16;
const SECOND: u64 = (1 << SECOND_BITS) - 1;

/// The number of the request at `offset` in the file numbered `path`.
fn number(path: u64, offset: u64) -> u64 {
    let mut n = path ^ offset.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    n = (n ^ (n >> 32)).wrapping_mul(0xd6e8_feb8_6659_fd93);
    n ^ (n >> 32)
}

/// Notes request `n` at second `now` in its slot. How many seconds ago it was
/// met last, if the slot still knows it: one that shares a slot takes it
/// over, so this counts too few and never too many.
fn met(slot: &AtomicU64, n: u64, now: u64) -> Option<u64> {
    let now = now.min(SECOND);
    // Never 0, which is a slot not used yet.
    let name = (n | (1 << SECOND_BITS)) & !SECOND;
    let old = slot.swap(name | now, Relaxed);
    (old & !SECOND == name).then(|| now.saturating_sub(old & SECOND))
}

fn note_again(request: &Request, now_ms: u64) {
    let Some(file) = super::file_id(request) else { return };
    let n = number(file.path_number(), request.offset);
    let bytes = u64::from(request.destination_size);
    let volume = VOLUME.fetch_add(bytes, Relaxed) >> 20;
    // The slot's place comes from the low bits, which the slot leaves out.
    let slot = n as usize & (SLOTS - 1);
    let before = u64::from(MET_AT[slot].swap(volume as u32, Relaxed));
    let Some(ago) = met(&MET[slot], n, now_ms / 1000) else { return };
    for (mb, sum) in WITHIN.iter().zip(&WITHIN_BYTES) {
        if volume.saturating_sub(before) < *mb {
            sum.fetch_add(bytes, Relaxed);
        }
    }
    AGAIN[0].fetch_add(1, Relaxed);
    AGAIN[1].fetch_add(bytes, Relaxed);
    if ago <= 60 {
        AGAIN[2].fetch_add(1, Relaxed);
        AGAIN[3].fetch_add(bytes, Relaxed);
    }
}

/// A request a worker has started.
pub(super) struct Started {
    at: Instant,
    cycles: u64,
}

/// Cycles this thread has run for, at the clock's fixed rate.
fn cycles() -> u64 {
    use windows_sys::Win32::System::Threading::GetCurrentThread;
    use windows_sys::Win32::System::WindowsProgramming::QueryThreadCycleTime;
    let mut now = 0u64;
    // SAFETY: this thread's pseudo-handle and a valid out pointer.
    unsafe { QueryThreadCycleTime(GetCurrentThread(), &mut now) };
    now
}

pub(super) fn started() -> Started {
    Started { at: Instant::now(), cycles: cycles() }
}

/// The place in [`KINDS`] of a request with `options`, `served` so.
fn kind(options: u64, served: Served) -> usize {
    match served {
        Served::Failed => 4,
        Served::Stored => 3,
        Served::Kept => 5,
        _ if options & BCPACK != 0 => 2,
        _ if options & ZLIB != 0 => 1,
        _ => 0,
    }
}

pub(super) fn finished(request: &Request, served: Served, started: Started) {
    static FIRST: OnceLock<Instant> = OnceLock::new();
    let kind = kind(request.options, served);
    let sums = &SUMS[kind];
    let us = started.at.elapsed().as_micros() as u64;
    let add = [1, u64::from(request.destination_size), us, cycles().saturating_sub(started.cycles)];
    for (sum, n) in sums.iter().zip(add) {
        sum.fetch_add(n, Relaxed);
    }
    let now = FIRST.get_or_init(Instant::now).elapsed().as_millis() as u64;
    if kind == 1 || kind == 5 {
        note_again(request, now);
    }
    let said = SAID.load(Relaxed);
    if now - said.min(now) < EVERY_MS || SAID.compare_exchange(said, now, Relaxed, Relaxed).is_err() {
        return;
    }
    let mut line = String::new();
    for (name, sums) in KINDS.iter().zip(&SUMS) {
        let [n, bytes, us, cycles] = sums.each_ref().map(|s| s.swap(0, Relaxed));
        line += &format!(" {name}={n},{},{},{}", bytes >> 10, us / 1000, cycles / 1_000_000);
    }
    let [again, again_bytes, soon, soon_bytes] = AGAIN.each_ref().map(|s| s.swap(0, Relaxed));
    let mut within = String::new();
    for (mb, sum) in WITHIN.iter().zip(&WITHIN_BYTES) {
        within += &format!("{}{mb}:{}", if within.is_empty() { "" } else { "," }, sum.swap(0, Relaxed) >> 10);
    }
    let (kept_mb, kept_limit_mb) = kept::size_mb();
    let (entries, mb, writing) = store::size();
    tracing::info!(
        "larp_loading_v1 span_ms={} (requests, KB, ms, Mcycles){line} again={again},{} again_in_a_minute={soon},{} store_entries={entries} store_mb={mb} store_grows={writing} again_within_mb={within} kept_mb={kept_mb} kept_limit_mb={kept_limit_mb}",
        now - said,
        again_bytes >> 10,
        soon_bytes >> 10,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_counts_once_by_how_it_was_served() {
        assert_eq!(kind(0, Served::Plain), 0);
        assert_eq!(kind(ZLIB, Served::Decoded), 1);
        assert_eq!(kind(ZLIB | (7 << 1), Served::Decoded), 2);
        assert_eq!(kind(ZLIB | (7 << 1), Served::Stored), 3);
        assert_eq!(kind(ZLIB, Served::Failed), 4);
        assert_eq!(kind(ZLIB, Served::Kept), 5);
    }

    #[test]
    fn a_request_met_before_says_how_long_ago() {
        let slot = AtomicU64::new(0);
        let (one, other) = (number(7, 4096), number(7, 8192));
        assert_ne!(one & !SECOND, other & !SECOND);
        assert_eq!(met(&slot, one, 0), None);
        assert_eq!(met(&slot, one, 45), Some(45));
        assert_eq!(met(&slot, other, 50), None);
        assert_eq!(met(&slot, one, 60), None);
    }
}
