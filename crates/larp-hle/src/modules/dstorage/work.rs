//! What the workers' requests cost in play, a line every five seconds while
//! requests run (`larp_loading_v1`): by how each was served, how many, their
//! destination bytes, the time from start to end and the processor time of
//! it. Two calls into the system a request. `again` says how many of the
//! inflated ones were inflated before in this run, and in the last minute.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Instant;

use super::stats::Served;
use super::{BCPACK, Request, ZLIB, store};

const KINDS: [&str; 6] = ["plain", "inflated", "unpacked", "stored", "ic_hit", "failed"];
/// Requests, destination bytes, elapsed us and processor cycles by kind.
static SUMS: [[AtomicU64; 4]; KINDS.len()] = [const { [const { AtomicU64::new(0) }; 4] }; KINDS.len()];
static HUD_BYTES: AtomicU64 = AtomicU64::new(0);
static HUD_AT: AtomicU64 = AtomicU64::new(0);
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

static FIRST: OnceLock<Instant> = OnceLock::new();

pub(super) fn seen_again_recently(request: &Request) -> bool {
    let Some(file) = super::file_id(request) else {
        return false;
    };
    let n = number(file.path_number(), request.offset);
    let now = FIRST.get().map_or(0, |t| t.elapsed().as_secs()).min(SECOND);
    let name = (n | (1 << SECOND_BITS)) & !SECOND;
    let old = MET[n as usize & (SLOTS - 1)].load(Relaxed);
    old & !SECOND == name && now.saturating_sub(old & SECOND) <= 60
}

fn note_again(request: &Request, now_ms: u64) {
    let Some(file) = super::file_id(request) else { return };
    let n = number(file.path_number(), request.offset);
    // The slot's place comes from the low bits, which the slot leaves out.
    let Some(ago) = met(&MET[n as usize & (SLOTS - 1)], n, now_ms / 1000) else { return };
    let bytes = u64::from(request.destination_size);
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
pub(super) fn cycles() -> u64 {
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
        Served::Failed => 5,
        Served::InflateCacheHit => 4,
        Served::Stored => 3,
        _ if options & BCPACK != 0 => 2,
        _ if options & ZLIB != 0 => 1,
        _ => 0,
    }
}

pub(super) fn finished(request: &Request, served: Served, started: Started) {
    let kind = kind(request.options, served);
    let sums = &SUMS[kind];
    let us = started.at.elapsed().as_micros() as u64;
    let add = [1, u64::from(request.destination_size), us, cycles().saturating_sub(started.cycles)];
    for (sum, n) in sums.iter().zip(add) {
        sum.fetch_add(n, Relaxed);
    }
    let now = FIRST.get_or_init(Instant::now).elapsed().as_millis() as u64;
    if larp_gpu::overlay::perf::visible() {
        HUD_BYTES.fetch_add(u64::from(request.destination_size), Relaxed);
        let prev_hud = HUD_AT.load(Relaxed);
        let dt_ms = now.saturating_sub(prev_hud);
        if dt_ms >= 250 && HUD_AT.compare_exchange(prev_hud, now, Relaxed, Relaxed).is_ok() {
            let bytes = HUD_BYTES.swap(0, Relaxed);
            let mbs = if dt_ms > 0 {
                (bytes as f64 / (1024.0 * 1024.0)) / (dt_ms as f64 * 0.001)
            } else {
                0.0
            } as f32;
            let hit_pct = super::inflate_cache::cumulative_hit_rate().unwrap_or(f32::NAN);
            let cache_mb = super::inflate_cache::target_mb();
            let (dw_active, dw_max, _) = super::burst_telemetry();
            larp_gpu::overlay::perf::publish_dstorage(mbs, hit_pct, cache_mb, dw_active, dw_max);
        }
    }
    if kind == 1 {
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
    let [ic_hits, ic_misses, ic_evictions, ic_flushes, ic_reused_bytes] = super::inflate_cache::take_stats();
    let ic_mb = super::inflate_cache::target_mb();
    let (dw_active, dw_max, burst_wakes) = super::burst_telemetry();
    let (entries, mb, writing) = store::size();
    let snap = store::telemetry();
    let mode_str = snap.mode.as_str();
    let hot_field = match snap.hot_progress {
        Some((stored, total)) => format!(" store_hot={stored}/{total}"),
        None => String::new(),
    };
    tracing::info!(
        "larp_loading_v1 span_ms={} (requests, KB, ms, Mcycles){line} again={again},{} again_in_a_minute={soon},{} ic={ic_hits},{ic_misses},{ic_evictions},{ic_flushes},{} ic_mb={ic_mb} dw={dw_active}/{dw_max} burst_wakes={burst_wakes} store_entries={entries} store_mb={mb} store_grows={writing} store_mode={mode_str}{hot_field} ram_first=true",
        now - said,
        again_bytes >> 10,
        soon_bytes >> 10,
        ic_reused_bytes >> 10,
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
        assert_eq!(kind(ZLIB, Served::InflateCacheHit), 4);
        assert_eq!(kind(ZLIB, Served::Failed), 5);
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
