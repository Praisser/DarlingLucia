//! Bounded in-RAM cache for decoded zlib DirectStorage requests (zero SSD writes).
//!
//! Controlled by `LARP_DSTORAGE_INFLATE_CACHE_MB`:
//! - Unset: `128` MiB on 16–19 GiB RAM, `256` MiB on 20–31 GiB RAM, `512` MiB on 32+ GiB RAM, `0` below 16 GiB.
//! - `0`: disabled.
//!
//! Under RAM pressure (`GlobalMemoryStatusEx` `< 2 GiB` available or `>= 90%` memory load),
//! the cache flushes all retained entries and skips new insertions.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};

use super::{MEMORY_SOURCE, Request, ZLIB};

const SHARDS: usize = 16;
const MIB: usize = 1 << 20;
const MAX_ENTRIES_PER_SHARD: usize = 4096;
const MAX_RECORD_BYTES: usize = 4 * MIB;
const MIN_RECORD_BYTES: usize = 4096;
const LOW_AVAIL_BYTES: u64 = 2 << 30;
const HIGH_MEM_LOAD_PCT: u32 = 90;

static NEXT_FILE_GEN: AtomicU64 = AtomicU64::new(1);

pub(super) fn next_file_generation() -> u64 {
    NEXT_FILE_GEN.fetch_add(1, Relaxed)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Source {
    File { generation: u64, offset: u64, bytes: u32 },
    Memory([u8; 32]),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct Key {
    pub(super) source: Source,
    pub(super) size: u32,
}

#[derive(Default)]
struct Shard {
    used: usize,
    order: VecDeque<Key>,
    data: HashMap<Key, (Arc<Vec<u8>>, bool)>,
}

impl Shard {
    fn get(&mut self, key: &Key) -> Option<Arc<Vec<u8>>> {
        let (value, referenced) = self.data.get_mut(key)?;
        *referenced = true;
        Some(Arc::clone(value))
    }

    fn insert(&mut self, key: Key, value: Arc<Vec<u8>>, budget: usize) -> Vec<Arc<Vec<u8>>> {
        let cost = value.len();
        let mut retired = Vec::new();
        if cost == 0 || cost > budget || self.data.contains_key(&key) {
            return retired;
        }
        while self.used + cost > budget || self.order.len() >= MAX_ENTRIES_PER_SHARD {
            let Some(old) = self.order.pop_front() else {
                break;
            };
            if let Some((_, referenced)) = self.data.get_mut(&old)
                && std::mem::take(referenced)
            {
                self.order.push_back(old);
                continue;
            }
            if let Some((old_val, _)) = self.data.remove(&old) {
                self.used = self.used.saturating_sub(old_val.len());
                retired.push(old_val);
            }
        }
        if self.used + cost <= budget {
            self.order.push_back(key);
            self.used += cost;
            self.data.insert(key, (value, false));
        }
        retired
    }
}

static CACHE: OnceLock<[Mutex<Shard>; SHARDS]> = OnceLock::new();
static CACHED_BYTES: AtomicUsize = AtomicUsize::new(0);

fn physical_gib() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut mem = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    (unsafe { GlobalMemoryStatusEx(&mut mem) } != 0).then_some(mem.ullTotalPhys >> 30)
}

pub(super) fn budget_mb(ram_gib: Option<u64>) -> usize {
    match ram_gib {
        Some(32..) => 512,
        Some(20..) => 256,
        Some(16..) => 128,
        _ => 0,
    }
}

fn shard_budget() -> usize {
    static SHARD_BYTES: OnceLock<usize> = OnceLock::new();
    *SHARD_BYTES.get_or_init(|| {
        let mb = std::env::var("LARP_DSTORAGE_INFLATE_CACHE_MB")
            .ok()
            .and_then(|s| s.trim().parse::<usize>().ok())
            .unwrap_or_else(|| budget_mb(physical_gib()))
            .min(2048);
        tracing::info!(
            mb,
            "dstorage: in-RAM zlib inflate cache budget (LARP_DSTORAGE_INFLATE_CACHE_MB)"
        );
        mb * MIB / SHARDS
    })
}

fn is_low_ram() -> bool {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut mem = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    if unsafe { GlobalMemoryStatusEx(&mut mem) } == 0 {
        return false;
    }
    mem.ullAvailPhys < LOW_AVAIL_BYTES || mem.dwMemoryLoad >= HIGH_MEM_LOAD_PCT
}

fn release_all() {
    let Some(shards) = CACHE.get() else {
        return;
    };
    let mut freed = 0usize;
    for shard in shards {
        let old = {
            let mut guard = shard.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *guard)
        };
        freed += old.used;
        drop(old);
    }
    if freed > 0 {
        let _ = CACHED_BYTES.fetch_update(Relaxed, Relaxed, |v| Some(v.saturating_sub(freed)));
        tracing::info!(
            released_mb = freed >> 20,
            "dstorage: flushed in-RAM zlib inflate cache under RAM pressure"
        );
    }
}

fn shard_for(key: &Key) -> &'static Mutex<Shard> {
    let shards = CACHE.get_or_init(|| std::array::from_fn(|_| Mutex::default()));
    let seed = match key.source {
        Source::File { generation, offset, .. } => {
            offset ^ generation.wrapping_mul(0x9e37_79b9_7f4a_7c15)
        }
        Source::Memory(bytes) => u64::from_le_bytes(bytes[..8].try_into().unwrap()),
    };
    &shards[(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 60) as usize]
}

pub(super) fn build_key(request: &Request, file_generation: u64) -> Option<Key> {
    if request.options & !MEMORY_SOURCE != ZLIB {
        return None;
    }
    let size = request.destination_size as usize;
    if !(MIN_RECORD_BYTES..=MAX_RECORD_BYTES).contains(&size)
        || request.source_size == 0
        || request.source.is_null()
    {
        return None;
    }
    let source = if request.options & MEMORY_SOURCE != 0 {
        let bytes = unsafe {
            std::slice::from_raw_parts(request.source.cast::<u8>(), request.source_size as usize)
        };
        Source::Memory(*blake3::hash(bytes).as_bytes())
    } else {
        Source::File {
            generation: file_generation,
            offset: request.offset,
            bytes: request.source_size,
        }
    };
    Some(Key { source, size: request.destination_size })
}

pub(super) fn lookup(key: &Key) -> Option<Arc<Vec<u8>>> {
    if shard_budget() == 0 {
        return None;
    }
    if is_low_ram() {
        release_all();
        return None;
    }
    let shard = shard_for(key);
    shard.lock().unwrap_or_else(|e| e.into_inner()).get(key)
}

pub(super) fn insert(key: Key, data: &[u8]) {
    let budget = shard_budget();
    if budget == 0 || data.len() > budget {
        return;
    }
    if is_low_ram() {
        release_all();
        return;
    }
    let arc = Arc::new(data.to_vec());
    let (before, after, retired) = {
        let mut guard = shard_for(&key).lock().unwrap_or_else(|e| e.into_inner());
        let before = guard.used;
        let retired = guard.insert(key, arc, budget);
        (before, guard.used, retired)
    };
    drop(retired);
    if after > before {
        CACHED_BYTES.fetch_add(after - before, Relaxed);
    } else if before > after {
        let diff = before - after;
        let _ = CACHED_BYTES.fetch_update(Relaxed, Relaxed, |v| Some(v.saturating_sub(diff)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ram_budget_tiers_match_conservative_caps() {
        assert_eq!(budget_mb(Some(64)), 512);
        assert_eq!(budget_mb(Some(32)), 512);
        assert_eq!(budget_mb(Some(24)), 256);
        assert_eq!(budget_mb(Some(20)), 256);
        assert_eq!(budget_mb(Some(16)), 128);
        assert_eq!(budget_mb(Some(15)), 0);
        assert_eq!(budget_mb(None), 0);
    }

    #[test]
    fn clock_eviction_keeps_hot_entries_and_respects_budget() {
        let mut shard = Shard::default();
        let k1 = Key { source: Source::File { generation: 1, offset: 0, bytes: 10 }, size: 4096 };
        let k2 = Key { source: Source::File { generation: 1, offset: 1, bytes: 10 }, size: 4096 };
        let k3 = Key { source: Source::File { generation: 1, offset: 2, bytes: 10 }, size: 4096 };

        let _ = shard.insert(k1, Arc::new(vec![1u8; 4096]), 8192);
        let _ = shard.insert(k2, Arc::new(vec![2u8; 4096]), 8192);
        assert!(shard.get(&k1).is_some()); // marks k1 referenced
        let retired = shard.insert(k3, Arc::new(vec![3u8; 4096]), 8192);

        assert_eq!(retired.len(), 1);
        assert!(shard.get(&k1).is_some(), "hot k1 should survive CLOCK sweep");
        assert!(shard.get(&k2).is_none(), "unreferenced k2 should be evicted");
        assert!(shard.get(&k3).is_some(), "newly inserted k3 should be present");
        assert_eq!(shard.used, 8192);
    }

    #[test]
    fn build_key_requires_pure_zlib_and_distinguishes_sources() {
        let mut buf_a = [1u8; 64];
        let mut buf_b = [2u8; 64];
        let req_a = Request {
            options: ZLIB | MEMORY_SOURCE,
            source: buf_a.as_mut_ptr().cast(),
            offset: 0,
            source_size: buf_a.len() as u32,
            destination: std::ptr::null_mut(),
            _page_offset: 0,
            destination_size: 8192,
            intermediate_size: 0,
            name: std::ptr::null(),
            tag: 0,
        };
        let req_b = Request { source: buf_b.as_mut_ptr().cast(), ..req_a };
        let ka = build_key(&req_a, 0).expect("pure zlib memory request");
        let kb = build_key(&req_b, 0).expect("pure zlib memory request");
        assert_ne!(ka, kb);

        let req_bcpack = Request { options: ZLIB | (1 << 1), ..req_a };
        assert!(build_key(&req_bcpack, 0).is_none());
    }
}
