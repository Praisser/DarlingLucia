//! Unpacked zlib requests kept in memory for a short while (`LARP_KEPT_ZLIB_MB`).
//! In play about half of what is inflated was inflated before, most of it
//! within the last minute: the title lets go of data and asks for it again.
//! Such a request is copied from here in place of a read and an inflate.
//! BCPack requests have the store on the disk ([`super::store`]).
//!
//! The memory is the title's before it is ours. Several times a second the
//! free memory is looked at: with little of it nothing more is kept, with less
//! what is kept is given back in steps. The lower mark lies where the pipeline
//! guard clears (`larp_gpu`'s, 1.5 GiB while loading), so what is kept here
//! never holds that guard.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Instant;

use super::store::Key;
use super::{Request, ZLIB};

const MIB: u64 = 1 << 20;
/// Requests of these unpacked sizes are kept: a smaller one costs about as
/// much to look up as to inflate, a larger one pushes out too many others.
const SIZES: std::ops::RangeInclusive<u32> = 4 << 10..=4 << 20;
/// Free memory above which more is kept, and below which it is given back.
const GROW_ABOVE: u64 = 1600 * MIB;
const GIVE_BACK_BELOW: u64 = 1536 * MIB;
/// The same for what Windows can still commit.
const GROW_ABOVE_COMMIT: u64 = 4096 * MIB;
const GIVE_BACK_BELOW_COMMIT: u64 = 2048 * MIB;
/// Below this what is left goes at once.
const LEAST: u64 = 16 * MIB;
const LOOK_EVERY_MS: u64 = 200;

/// The host's memory in bytes.
#[derive(Clone, Copy)]
struct Memory {
    total: u64,
    free: u64,
    commit: u64,
}

fn memory() -> Option<Memory> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut m = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: a sized structure the call fills in.
    (unsafe { GlobalMemoryStatusEx(&mut m) } != 0).then_some(Memory {
        total: m.ullTotalPhys,
        free: m.ullAvailPhys,
        commit: m.ullAvailPageFile,
    })
}

/// What is kept at most, in MiB, by the memory Windows reports (a PC of
/// 16 GB reports a little less).
fn auto_mb(total: Option<u64>) -> u64 {
    match total.map_or(0, |t| t / MIB) {
        0..15_360 => 0,
        15_360..=32_768 => 192,
        32_769..49_152 => 512,
        _ => 768,
    }
}

/// `LARP_KEPT_ZLIB_MB` as asked, else by the host's memory; in bytes.
fn most_of(asked: Option<&str>, total: Option<u64>) -> u64 {
    let mb = match asked.map(str::trim) {
        Some("off") => 0,
        Some(text) => text.parse::<u64>().map_or_else(|_| auto_mb(total), |mb| mb.min(2048)),
        None => auto_mb(total),
    };
    mb * MIB
}

fn most() -> u64 {
    static MOST: OnceLock<u64> = OnceLock::new();
    *MOST.get_or_init(|| {
        let asked = std::env::var("LARP_KEPT_ZLIB_MB").ok();
        let most = most_of(asked.as_deref(), memory().map(|m| m.total));
        tracing::info!(most_mb = most / MIB, "dstorage: unpacked zlib requests kept in memory (LARP_KEPT_ZLIB_MB)");
        most
    })
}

/// How much may be kept from now on, `used` being kept.
fn allowed(used: u64, most: u64, m: Option<Memory>) -> u64 {
    // Not known: as if there were little.
    let Some(m) = m else { return used.min(most) };
    if m.free < GIVE_BACK_BELOW || m.commit < GIVE_BACK_BELOW_COMMIT {
        let half = used / 2;
        return if half < LEAST { 0 } else { half.min(most) };
    }
    if m.free > GROW_ABOVE && m.commit > GROW_ABOVE_COMMIT {
        // No further than the free memory reaches.
        return most.min(used + (m.free - GROW_ABOVE));
    }
    used.min(most)
}

struct Entry {
    data: Arc<Vec<u8>>,
    /// Asked for again since it was last passed over.
    again: bool,
}

/// What is kept, oldest first in `order` (each key once).
#[derive(Default)]
struct Kept {
    used: u64,
    limit: u64,
    order: VecDeque<Key>,
    entries: HashMap<Key, Entry>,
}

impl Kept {
    fn find(&mut self, key: &Key) -> Option<Arc<Vec<u8>>> {
        let entry = self.entries.get_mut(key)?;
        entry.again = true;
        Some(entry.data.clone())
    }

    /// Lets go of the oldest until `room` more bytes fit; one asked for again
    /// goes to the back of the row once. What went is in `gone`, for the
    /// caller to free after the lock.
    fn make_room(&mut self, room: u64, gone: &mut Vec<Arc<Vec<u8>>>) {
        while self.used + room > self.limit {
            let Some(key) = self.order.pop_front() else { return };
            let Some(entry) = self.entries.get_mut(&key) else { continue };
            if std::mem::take(&mut entry.again) {
                self.order.push_back(key);
                continue;
            }
            if let Some(entry) = self.entries.remove(&key) {
                self.used -= entry.data.capacity() as u64;
                gone.push(entry.data);
            }
        }
    }

    fn put(&mut self, key: Key, data: Vec<u8>, gone: &mut Vec<Arc<Vec<u8>>>) {
        let bytes = data.capacity() as u64;
        // (Two workers may unpack the same request at once.)
        if bytes > self.limit || self.entries.contains_key(&key) {
            return;
        }
        self.make_room(bytes, gone);
        self.used += bytes;
        self.order.push_back(key);
        self.entries.insert(key, Entry { data: Arc::new(data), again: false });
    }
}

fn kept() -> MutexGuard<'static, Kept> {
    static KEPT: OnceLock<Mutex<Kept>> = OnceLock::new();
    KEPT.get_or_init(Mutex::default).lock().unwrap_or_else(|e| e.into_inner())
}

/// Bytes kept and allowed now, for the report.
static USED: AtomicU64 = AtomicU64::new(0);
static LIMIT: AtomicU64 = AtomicU64::new(0);

pub(super) fn size_mb() -> (u64, u64) {
    (USED.load(Relaxed) / MIB, LIMIT.load(Relaxed) / MIB)
}

/// Looks at the free memory when it is time to, and lets go of what is more
/// than may be kept.
fn look() {
    static FIRST: OnceLock<Instant> = OnceLock::new();
    /// When it is next time, in ms since the first look.
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let now = FIRST.get_or_init(Instant::now).elapsed().as_millis() as u64;
    let next = NEXT.load(Relaxed);
    if now < next || NEXT.compare_exchange(next, now + LOOK_EVERY_MS, Relaxed, Relaxed).is_err() {
        return;
    }
    let memory = memory();
    let mut gone = Vec::new();
    let mut kept = kept();
    kept.limit = allowed(kept.used, most(), memory);
    kept.make_room(0, &mut gone);
    USED.store(kept.used, Relaxed);
    LIMIT.store(kept.limit, Relaxed);
    drop(kept);
    drop(gone);
}

/// The name a request is kept by, if it is one to keep: plain zlib from a
/// file. (Memory the title reads from may hold other bytes by the next time;
/// a file is told apart by its path, size and time, as in the store.)
pub(super) fn key(request: &Request) -> Option<Key> {
    if request.options != ZLIB || !SIZES.contains(&request.destination_size) || most() == 0 {
        return None;
    }
    let key = Key::of(super::file_id(request)?, request);
    look();
    Some(key)
}

pub(super) fn find(key: &Key) -> Option<Arc<Vec<u8>>> {
    kept().find(key)
}

/// A copy of `unpacked` to keep; none if there is no memory for it.
pub(super) fn copy(unpacked: &[u8]) -> Option<Vec<u8>> {
    if unpacked.len() as u64 > LIMIT.load(Relaxed) {
        return None;
    }
    let mut data = Vec::new();
    data.try_reserve_exact(unpacked.len()).ok()?;
    data.extend_from_slice(unpacked);
    Some(data)
}

pub(super) fn put(key: Key, data: Vec<u8>) {
    let mut gone = Vec::new();
    let mut kept = kept();
    kept.put(key, data, &mut gone);
    USED.store(kept.used, Relaxed);
    drop(kept);
    drop(gone);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keep(kept: &mut Kept, n: u8, bytes: usize) -> usize {
        let mut gone = Vec::new();
        kept.put(Key::for_test(n), vec![n; bytes], &mut gone);
        gone.len()
    }

    fn holds(kept: &Kept, n: u8) -> bool {
        kept.entries.contains_key(&Key::for_test(n))
    }

    #[test]
    fn the_oldest_goes_first_and_one_asked_for_again_stays_a_round() {
        let mut kept = Kept { limit: 30, ..Default::default() };
        for n in 0..3 {
            assert_eq!(keep(&mut kept, n, 10), 0);
        }
        assert_eq!(kept.find(&Key::for_test(0)).unwrap().as_slice(), &[0; 10]);
        assert_eq!(keep(&mut kept, 3, 10), 1);
        assert!(holds(&kept, 0) && !holds(&kept, 1) && holds(&kept, 2) && holds(&kept, 3));
        assert_eq!(keep(&mut kept, 4, 20), 2);
        assert_eq!((kept.used, kept.order.len(), kept.entries.len()), (30, 2, 2));
        assert!(!holds(&kept, 0) && holds(&kept, 3) && holds(&kept, 4));
    }

    #[test]
    fn one_too_large_or_kept_already_changes_nothing() {
        let mut kept = Kept { limit: 30, ..Default::default() };
        keep(&mut kept, 1, 10);
        assert_eq!(keep(&mut kept, 2, 31), 0);
        assert_eq!(keep(&mut kept, 1, 10), 0);
        assert_eq!((kept.used, kept.order.len(), kept.entries.len()), (10, 1, 1));
    }

    #[test]
    fn a_lower_limit_lets_go_even_of_what_was_asked_for_again() {
        let mut kept = Kept { limit: 30, ..Default::default() };
        for n in 0..3 {
            keep(&mut kept, n, 10);
            kept.find(&Key::for_test(n));
        }
        kept.limit = 0;
        let mut gone = Vec::new();
        kept.make_room(0, &mut gone);
        assert_eq!((gone.len(), kept.used, kept.order.len(), kept.entries.len()), (3, 0, 0, 0));
    }

    #[test]
    fn memory_is_given_back_before_it_runs_out() {
        let most = 192 * MIB;
        let at = |free: u64, commit: u64| Some(Memory { total: 0, free: free * MIB, commit: commit * MIB });
        assert_eq!(allowed(0, most, at(4000, 9000)), most);
        assert_eq!(allowed(50 * MIB, most, at(1650, 9000)), 100 * MIB);
        assert_eq!(allowed(50 * MIB, most, at(1550, 9000)), 50 * MIB);
        assert_eq!(allowed(100 * MIB, most, at(1500, 9000)), 50 * MIB);
        assert_eq!(allowed(20 * MIB, most, at(1500, 9000)), 0);
        assert_eq!(allowed(50 * MIB, most, at(4000, 3000)), 50 * MIB);
        assert_eq!(allowed(100 * MIB, most, at(4000, 1000)), 50 * MIB);
        assert_eq!(allowed(50 * MIB, most, None), 50 * MIB);
    }

    #[test]
    fn the_size_follows_the_memory_unless_asked_for() {
        let gib = |n: u64| Some(n * 1024 * MIB);
        assert_eq!(most_of(None, None), 0);
        assert_eq!(most_of(None, gib(12)), 0);
        assert_eq!(most_of(None, Some(15_604 * MIB)), 192 * MIB);
        assert_eq!(most_of(None, gib(32)), 192 * MIB);
        assert_eq!(most_of(None, gib(40)), 512 * MIB);
        assert_eq!(most_of(None, gib(64)), 768 * MIB);
        assert_eq!(most_of(Some("0"), gib(64)), 0);
        assert_eq!(most_of(Some("off"), gib(64)), 0);
        assert_eq!(most_of(Some(" 256 "), gib(12)), 256 * MIB);
        assert_eq!(most_of(Some("9999"), gib(64)), 2048 * MIB);
        assert_eq!(most_of(Some("auto"), gib(16)), 192 * MIB);
    }
}
