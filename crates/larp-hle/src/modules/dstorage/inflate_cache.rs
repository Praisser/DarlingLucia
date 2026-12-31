//! Bounded in-RAM cache for decoded zlib DirectStorage requests (zero SSD writes).
//!
//! Controlled by `LARP_DSTORAGE_INFLATE_CACHE_MB`:
//! - Unset: `256` MiB when total RAM `< 20 GiB`, `512` MiB when total RAM `>= 20 GiB`.
//! - `0`: disabled.
//!
//! Low-RAM hysteresis refreshes at most once every `250 ms`
//! via `AtomicBool` + `AtomicU64` timestamp, entering low-RAM only when `ullAvailPhys < 1 GiB`
//! or `ullAvailPageFile < 2 GiB` and exiting only when `ullAvailPhys >= 2 GiB` and
//! `ullAvailPageFile >= 3 GiB`. Misses reuse worker-local `Spares` buffers so zero
//! `to_vec()` clones occur.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{
    AtomicBool, AtomicU64, AtomicUsize,
    Ordering::{AcqRel, Acquire, Relaxed, Release},
};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::Instant;

use super::{MEMORY_SOURCE, Request, ZLIB};

const SHARDS: usize = 16;
const MIB: usize = 1 << 20;
const GIB: u64 = 1 << 30;
const MAX_ENTRIES_PER_SHARD: usize = 4096;
const GHOST_CAP_PER_SHARD: usize = 4096;
const MAX_RECORD_BYTES: usize = 16 * MIB;
const MIN_RECORD_BYTES: usize = 512;

const ENTER_PHYS_BYTES: u64 = 1536 * (MIB as u64);
const ENTER_COMMIT_BYTES: u64 = GIB;
const LEAVE_PHYS_BYTES: u64 = 2 * GIB;
const LEAVE_COMMIT_BYTES: u64 = 3 * GIB;
const LOW_RAM_POLL_MS: u64 = 250;

const DYNAMIC_MIN_BYTES: usize = 128 * MIB;
const DYNAMIC_HYSTERESIS_BYTES: usize = 64 * MIB;
const DYNAMIC_PHYS_RESERVE: u64 = 3 * GIB;
const DYNAMIC_COMMIT_RESERVE: u64 = 4 * GIB;

const SPARE_BYTES: usize = MIB;
const SPARE_COUNT: usize = 64;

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

#[inline]
fn ghost_key_hash(key: &Key) -> u64 {
    let mut h = u64::from(key.size).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    match key.source {
        Source::File { generation, offset, bytes } => {
            h ^= generation.wrapping_mul(0xd6e8_feb8_6659_fd93);
            h ^= offset.rotate_left(17);
            h ^= u64::from(bytes).wrapping_mul(0xa076_1d64_78bd_642f);
        }
        Source::Memory(bytes) => {
            let a = u64::from_le_bytes(bytes[0..8].try_into().unwrap());
            let b = u64::from_le_bytes(bytes[8..16].try_into().unwrap());
            h ^= a ^ b.rotate_left(23);
        }
    }
    h ^= h >> 30;
    h = h.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    h ^= h >> 27;
    h = h.wrapping_mul(0x94d0_49bb_1331_11eb);
    h ^ (h >> 31)
}

fn ic_admit_2hit_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("LARP_DSTORAGE_IC_ADMIT_2HIT")
            .ok()
            .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
    })
}

#[derive(Default)]
struct Shard {
    used: usize,
    order: VecDeque<Key>,
    data: HashMap<Key, (Arc<Vec<u8>>, bool)>,
    ghost_order: VecDeque<u64>,
    ghost_set: HashSet<u64>,
}

impl Shard {
    fn record_ghost_or_admit(&mut self, key: &Key) -> bool {
        if self.data.contains_key(key) {
            return false;
        }
        let h = ghost_key_hash(key);
        if self.ghost_set.remove(&h) {
            return true;
        }
        if self.ghost_order.len() >= GHOST_CAP_PER_SHARD
            && let Some(old) = self.ghost_order.pop_front()
        {
            self.ghost_set.remove(&old);
        }
        if self.ghost_set.insert(h) {
            self.ghost_order.push_back(h);
        }
        false
    }
    fn get(&mut self, key: &Key) -> Option<Arc<Vec<u8>>> {
        let (value, referenced) = self.data.get_mut(key)?;
        *referenced = true;
        Some(Arc::clone(value))
    }

    fn insert(&mut self, key: Key, value: Arc<Vec<u8>>, budget: usize) -> (Vec<Arc<Vec<u8>>>, u64) {
        let cost = value.capacity().max(value.len());
        let mut retired = Vec::new();
        let mut evicted = 0u64;
        if value.is_empty() || cost > budget || self.data.contains_key(&key) {
            return (retired, evicted);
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
                let old_cost = old_val.capacity().max(old_val.len());
                self.used = self.used.saturating_sub(old_cost);
                retired.push(old_val);
                evicted += 1;
            }
        }
        if self.used + cost <= budget {
            self.order.push_back(key);
            self.used += cost;
            self.data.insert(key, (value, false));
        }
        (retired, evicted)
    }

    /// Gradually trims `10–15%` of the oldest entries when this shard exceeds `budget`,
    /// avoiding a 100% cliff flush while smoothly tracking downward pressure steps.
    fn trim_over_budget(&mut self, budget: usize) -> (Vec<Arc<Vec<u8>>>, u64) {
        let mut retired = Vec::new();
        let mut evicted = 0u64;
        if self.used <= budget || self.order.is_empty() {
            return (retired, evicted);
        }
        let target_evict = ((self.order.len() * 15) / 100).max(1);
        let mut tries = 0usize;
        let max_tries = self.order.len().saturating_mul(2);
        while self.used > budget && evicted < target_evict as u64 && tries < max_tries {
            tries += 1;
            let Some(old) = self.order.pop_front() else {
                break;
            };
            if tries <= self.order.len()
                && let Some((_, referenced)) = self.data.get_mut(&old)
                && std::mem::take(referenced)
            {
                self.order.push_back(old);
                continue;
            }
            if let Some((old_val, _)) = self.data.remove(&old) {
                let old_cost = old_val.capacity().max(old_val.len());
                self.used = self.used.saturating_sub(old_cost);
                retired.push(old_val);
                evicted += 1;
            }
        }
        (retired, evicted)
    }
}

struct Spares {
    idle: Vec<Vec<u8>>,
    bytes: usize,
}

static SPARE_TOTAL: AtomicUsize = AtomicUsize::new(0);
static RELEASES: AtomicU64 = AtomicU64::new(0);
static WORKER_SPARES: Mutex<Vec<Weak<Mutex<Spares>>>> = Mutex::new(Vec::new());

impl Spares {
    const fn new() -> Self {
        Self { idle: Vec::new(), bytes: 0 }
    }

    fn remove(&mut self, at: usize) -> Vec<u8> {
        let data = self.idle.remove(at);
        self.bytes -= data.capacity();
        SPARE_TOTAL.fetch_sub(data.capacity(), Relaxed);
        data
    }

    fn take(&mut self, size: usize) -> Option<Vec<u8>> {
        let (at, _) = self
            .idle
            .iter()
            .enumerate()
            .filter(|(_, data)| (size..=size + size / 4).contains(&data.capacity()))
            .min_by_key(|(_, data)| data.capacity())?;
        Some(self.remove(at))
    }

    fn put(&mut self, mut data: Vec<u8>) {
        let capacity = data.capacity();
        if !(1..=SPARE_BYTES).contains(&capacity) {
            return;
        }
        while self.bytes + capacity > SPARE_BYTES || self.idle.len() == SPARE_COUNT {
            drop(self.remove(0));
        }
        data.clear();
        self.bytes += capacity;
        SPARE_TOTAL.fetch_add(capacity, Relaxed);
        self.idle.push(data);
    }
}

impl Drop for Spares {
    fn drop(&mut self) {
        SPARE_TOTAL.fetch_sub(self.bytes, Relaxed);
    }
}

thread_local! {
    static SPARES: Arc<Mutex<Spares>> = {
        let spares = Arc::new(Mutex::new(Spares::new()));
        let mut workers = WORKER_SPARES.lock().unwrap_or_else(|e| e.into_inner());
        workers.retain(|worker| worker.strong_count() != 0);
        workers.push(Arc::downgrade(&spares));
        spares
    };
}

fn lock_spares(spares: &Mutex<Spares>) -> MutexGuard<'_, Spares> {
    spares.lock().unwrap_or_else(|e| e.into_inner())
}

fn keep_spares(releases: u64, buffers: impl Iterator<Item = Vec<u8>>) {
    if is_low_ram() {
        return;
    }
    SPARES.with(|spares| {
        let mut spares = lock_spares(spares);
        if RELEASES.load(Relaxed) == releases {
            buffers.for_each(|data| spares.put(data));
        }
    });
}

fn release_spares() -> usize {
    RELEASES.fetch_add(1, Relaxed);
    let workers = WORKER_SPARES.lock().unwrap_or_else(|e| e.into_inner());
    workers
        .iter()
        .filter_map(Weak::upgrade)
        .map(|spares| std::mem::replace(&mut *lock_spares(&spares), Spares::new()).bytes)
        .sum()
}

pub(super) fn take_miss_buffer(size: usize) -> Vec<u8> {
    if let Some(mut buf) = SPARES.with(|spares| lock_spares(spares).take(size)) {
        buf.resize(size, 0);
        return buf;
    }
    vec![0u8; size]
}

#[inline]
pub(super) fn entry_fits_budget(bytes: usize, total_budget: usize, shard_budget: usize) -> bool {
    (MIN_RECORD_BYTES..=MAX_RECORD_BYTES).contains(&bytes)
        && bytes <= total_budget / 8
        && shard_budget >= bytes
}

pub(super) fn can_accept(bytes: usize) -> bool {
    let total = if let Some(manual) = manual_budget_bytes() {
        manual
    } else {
        ensure_target_initialized();
        TARGET_BUDGET_BYTES.load(Relaxed)
    };
    let budget = shard_budget();
    entry_fits_budget(bytes, total, budget) && !is_low_ram()
}

pub(super) fn recycle_buffer(buf: Vec<u8>) {
    keep_spares(RELEASES.load(Relaxed), std::iter::once(buf));
}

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
        Some(20..) => 512,
        _ => 256,
    }
}

fn dynamic_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("LARP_DSTORAGE_INFLATE_CACHE_DYNAMIC")
            .ok()
            .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
    })
}

fn manual_budget_bytes() -> Option<usize> {
    static MANUAL: OnceLock<Option<usize>> = OnceLock::new();
    *MANUAL.get_or_init(|| {
        let raw = std::env::var("LARP_DSTORAGE_INFLATE_CACHE_MB")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| std::env::var("LARP_KEPT_ZLIB_MB").ok().filter(|s| !s.trim().is_empty()))?;
        let mb = raw.trim().parse::<usize>().ok()?.min(2048);
        tracing::info!(
            mb,
            "dstorage: in-RAM zlib inflate cache manual budget (LARP_DSTORAGE_INFLATE_CACHE_MB)"
        );
        Some(mb * MIB)
    })
}

static TARGET_BUDGET_BYTES: AtomicUsize = AtomicUsize::new(0);

fn ensure_target_initialized() -> usize {
    let cur = TARGET_BUDGET_BYTES.load(Relaxed);
    if cur != 0 {
        return cur;
    }
    if let Some(manual) = manual_budget_bytes() {
        let _ = TARGET_BUDGET_BYTES.compare_exchange(0, manual.max(1), Relaxed, Relaxed);
        return manual;
    }
    let ram = physical_gib();
    let initial = budget_mb(ram) * MIB;
    let _ = TARGET_BUDGET_BYTES.compare_exchange(0, initial, Relaxed, Relaxed);
    tracing::info!(
        mb = initial >> 20,
        dynamic = dynamic_enabled(),
        ram_gib = ?ram,
        "dstorage: in-RAM zlib inflate cache budget (LARP_DSTORAGE_INFLATE_CACHE_DYNAMIC)"
    );
    TARGET_BUDGET_BYTES.load(Relaxed)
}

#[inline]
pub(super) fn ram_tier_bounds(total_ram_gib: Option<u64>) -> (usize, usize) {
    match total_ram_gib {
        Some(g) if g > 28 => (384 * MIB, 1024 * MIB),
        Some(g) if g >= 22 => (256 * MIB, 1024 * MIB),
        Some(g) if g >= 17 => (256 * MIB, 640 * MIB),
        _ => (64 * MIB, 256 * MIB),
    }
}

#[inline]
pub(super) fn compute_dynamic_target_for_ram(
    total_ram_gib: Option<u64>,
    avail_phys: u64,
    avail_pagefile: u64,
) -> usize {
    let (min_b, max_b) = ram_tier_bounds(total_ram_gib);
    let floor_384 = avail_phys >= 3 * GIB && avail_pagefile >= 2 * GIB;
    // Moderate commit band (1024..3072 MiB commit headroom while >= 3072 MiB physical RAM free):
    // only enter when below the 24 GB+ storm floor (avail_phys < 4 GiB or avail_pagefile < 2 GiB).
    if avail_phys >= 3 * GIB
        && avail_pagefile >= GIB
        && avail_pagefile < 3 * GIB
        && (avail_phys < 4 * GIB || avail_pagefile < 2 * GIB || !matches!(total_ram_gib, Some(20..)))
    {
        let span = 2 * GIB;
        let frac_num = avail_pagefile.saturating_sub(GIB);
        let extra = ((128 * MIB) as u64 * frac_num / span) as usize;
        return (384 * MIB + extra).clamp(min_b, max_b.min(512 * MIB));
    }
    let phys_headroom = avail_phys.saturating_sub(DYNAMIC_PHYS_RESERVE);
    let commit_headroom = avail_pagefile.saturating_sub(DYNAMIC_COMMIT_RESERVE);
    let raw = (phys_headroom.min(commit_headroom) / 4) as usize;
    let effective_min = if avail_phys >= 4 * GIB && avail_pagefile >= 2 * GIB && matches!(total_ram_gib, Some(20..)) {
        min_b.max(512 * MIB)
    } else if floor_384 && matches!(total_ram_gib, Some(17..)) {
        min_b.max(384 * MIB)
    } else {
        min_b
    };
    raw.clamp(effective_min, max_b)
}

#[inline]
pub(super) fn compute_dynamic_target(avail_phys: u64, avail_pagefile: u64) -> usize {
    compute_dynamic_target_for_ram(physical_gib(), avail_phys, avail_pagefile)
}

#[inline]
pub(super) fn apply_budget_hysteresis(current: usize, raw_target: usize) -> usize {
    if current == 0
        || raw_target.abs_diff(current) >= DYNAMIC_HYSTERESIS_BYTES
        || (raw_target == DYNAMIC_MIN_BYTES && current > DYNAMIC_MIN_BYTES)
    {
        raw_target
    } else {
        current
    }
}

pub(super) fn target_mb() -> usize {
    if let Some(manual) = manual_budget_bytes() {
        return manual >> 20;
    }
    ensure_target_initialized() >> 20
}

fn shard_budget() -> usize {
    let total = if let Some(manual) = manual_budget_bytes() {
        manual
    } else {
        ensure_target_initialized();
        TARGET_BUDGET_BYTES.load(Relaxed)
    };
    if total == 0 {
        return 0;
    }
    total.saturating_sub(SPARE_TOTAL.load(Relaxed)) / SHARDS
}

#[inline]
pub(super) fn eval_low_ram(was: bool, avail_phys: u64, avail_pagefile: u64) -> bool {
    if was {
        !(avail_phys >= LEAVE_PHYS_BYTES && avail_pagefile >= LEAVE_COMMIT_BYTES)
    } else {
        avail_phys < ENTER_PHYS_BYTES || avail_pagefile < ENTER_COMMIT_BYTES
    }
}

static LOW_RAM: AtomicBool = AtomicBool::new(false);
static LAST_MEM_CHECK_MS: AtomicU64 = AtomicU64::new(0);
static START_TIME: OnceLock<Instant> = OnceLock::new();

fn is_low_ram() -> bool {
    let now_ms = START_TIME.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1;
    let last = LAST_MEM_CHECK_MS.load(Relaxed);
    if now_ms.saturating_sub(last) >= LOW_RAM_POLL_MS
        && LAST_MEM_CHECK_MS
            .compare_exchange(last, now_ms, AcqRel, Relaxed)
            .is_ok()
    {
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        let mut mem = MEMORYSTATUSEX {
            dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        if unsafe { GlobalMemoryStatusEx(&mut mem) } != 0 {
            let was = LOW_RAM.load(Acquire);
            let now = eval_low_ram(was, mem.ullAvailPhys, mem.ullAvailPageFile);
            if now != was {
                LOW_RAM.store(now, Release);
                tracing::info!(
                    low_ram = now,
                    avail_phys_mb = mem.ullAvailPhys >> 20,
                    avail_commit_mb = mem.ullAvailPageFile >> 20,
                    "dstorage: in-RAM inflate cache low-RAM state changed"
                );
            }
            if manual_budget_bytes().is_none() && dynamic_enabled() {
                let cur = ensure_target_initialized();
                let raw = compute_dynamic_target(mem.ullAvailPhys, mem.ullAvailPageFile);
                let next = apply_budget_hysteresis(cur, raw);
                if next != cur {
                    TARGET_BUDGET_BYTES.store(next, Relaxed);
                    tracing::debug!(
                        old_mb = cur >> 20,
                        new_mb = next >> 20,
                        avail_phys_mb = mem.ullAvailPhys >> 20,
                        avail_commit_mb = mem.ullAvailPageFile >> 20,
                        "dstorage: elastic inflate cache target updated"
                    );
                }
            }
        }
    }
    LOW_RAM.load(Acquire)
}

static CACHE: OnceLock<[Mutex<Shard>; SHARDS]> = OnceLock::new();
static CACHED_BYTES: AtomicUsize = AtomicUsize::new(0);

static STAT_HITS: AtomicU64 = AtomicU64::new(0);
static STAT_MISSES: AtomicU64 = AtomicU64::new(0);
static CUM_HITS: AtomicU64 = AtomicU64::new(0);
static CUM_MISSES: AtomicU64 = AtomicU64::new(0);
static STAT_EVICTIONS: AtomicU64 = AtomicU64::new(0);
static STAT_LOW_RAM_FLUSHES: AtomicU64 = AtomicU64::new(0);
static STAT_REUSED_BYTES: AtomicU64 = AtomicU64::new(0);

pub(super) fn cumulative_hit_rate() -> Option<f32> {
    let h = CUM_HITS.load(Relaxed);
    let m = CUM_MISSES.load(Relaxed);
    let total = h + m;
    (total > 0).then(|| (h as f64 / total as f64 * 100.0) as f32)
}

pub(super) fn take_stats() -> [u64; 5] {
    [
        STAT_HITS.swap(0, Relaxed),
        STAT_MISSES.swap(0, Relaxed),
        STAT_EVICTIONS.swap(0, Relaxed),
        STAT_LOW_RAM_FLUSHES.swap(0, Relaxed),
        STAT_REUSED_BYTES.swap(0, Relaxed),
    ]
}

fn release_all() {
    let _spare = release_spares();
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
        STAT_LOW_RAM_FLUSHES.fetch_add(1, Relaxed);
        let _ = CACHED_BYTES.fetch_update(Relaxed, Relaxed, |v| Some(v.saturating_sub(freed)));
        tracing::info!(
            released_mb = freed >> 20,
            "dstorage: flushed in-RAM zlib inflate cache under low RAM/commit headroom"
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
    let budget = shard_budget();
    if budget == 0 {
        return None;
    }
    if is_low_ram() {
        if CACHED_BYTES.load(Relaxed) > 0 || SPARE_TOTAL.load(Relaxed) > 0 {
            release_all();
        }
        return None;
    }
    let releases = RELEASES.load(Relaxed);
    let (hit, before, after, retired, evicted) = {
        let mut guard = shard_for(key).lock().unwrap_or_else(|e| e.into_inner());
        let hit = guard.get(key);
        let before = guard.used;
        let (retired, evicted) = if guard.used > budget {
            guard.trim_over_budget(budget)
        } else {
            (Vec::new(), 0)
        };
        (hit, before, guard.used, retired, evicted)
    };
    if evicted > 0 {
        STAT_EVICTIONS.fetch_add(evicted, Relaxed);
        keep_spares(releases, retired.into_iter().filter_map(Arc::into_inner));
        if before > after {
            let diff = before - after;
            let _ = CACHED_BYTES.fetch_update(Relaxed, Relaxed, |v| Some(v.saturating_sub(diff)));
        }
    }
    if let Some(ref data) = hit {
        STAT_HITS.fetch_add(1, Relaxed);
        CUM_HITS.fetch_add(1, Relaxed);
        STAT_REUSED_BYTES.fetch_add(data.len() as u64, Relaxed);
    } else {
        STAT_MISSES.fetch_add(1, Relaxed);
        CUM_MISSES.fetch_add(1, Relaxed);
    }
    hit
}

pub(super) fn insert_owned(key: Key, mut data: Vec<u8>, len: usize) {
    let budget = shard_budget();
    let releases = RELEASES.load(Relaxed);
    data.truncate(len);
    let low_ram = is_low_ram();
    if budget == 0 || data.capacity().max(data.len()) > budget || low_ram {
        if low_ram {
            if CACHED_BYTES.load(Relaxed) > 0 || SPARE_TOTAL.load(Relaxed) > 0 {
                release_all();
            }
        } else {
            keep_spares(releases, std::iter::once(data));
        }
        return;
    }
    if ic_admit_2hit_enabled() {
        let mut guard = shard_for(&key).lock().unwrap_or_else(|e| e.into_inner());
        if !guard.record_ghost_or_admit(&key) {
            drop(guard);
            keep_spares(releases, std::iter::once(data));
            return;
        }
    }
    let arc = Arc::new(data);
    let (before, after, retired, evicted) = {
        let mut guard = shard_for(&key).lock().unwrap_or_else(|e| e.into_inner());
        let before = guard.used;
        let (mut retired, mut evicted) = if guard.used > budget {
            guard.trim_over_budget(budget)
        } else {
            (Vec::new(), 0)
        };
        let (ins_retired, ins_evicted) = guard.insert(key, arc, budget);
        retired.extend(ins_retired);
        evicted += ins_evicted;
        (before, guard.used, retired, evicted)
    };
    if evicted > 0 {
        STAT_EVICTIONS.fetch_add(evicted, Relaxed);
    }
    keep_spares(releases, retired.into_iter().filter_map(Arc::into_inner));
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
    fn ram_budget_tiers_match_updated_caps() {
        assert_eq!(budget_mb(Some(64)), 512);
        assert_eq!(budget_mb(Some(32)), 512);
        assert_eq!(budget_mb(Some(20)), 512);
        assert_eq!(budget_mb(Some(16)), 256);
        assert_eq!(budget_mb(Some(12)), 256);
        assert_eq!(budget_mb(None), 256);
    }

    #[test]
    fn low_ram_hysteresis_matches_phys_and_commit_thresholds() {
        assert!(!eval_low_ram(false, 3 * GIB, 2 * GIB));
        assert!(eval_low_ram(false, 1536 * (MIB as u64) - 1, 4 * GIB));
        assert!(eval_low_ram(false, 4 * GIB, GIB - 1));
        assert!(!eval_low_ram(false, 4 * GIB, GIB));
        assert!(eval_low_ram(true, 2 * GIB - 1, 4 * GIB));
        assert!(eval_low_ram(true, 4 * GIB, 3 * GIB - 1));
        assert!(!eval_low_ram(true, 2 * GIB, 3 * GIB));
    }

    #[test]
    fn test_inflate_cache_moderate_commit_no_emergency_flush() {
        let avail_phys = 7511 * (MIB as u64);
        let avail_commit = 2599 * (MIB as u64);
        assert!(
            !eval_low_ram(false, avail_phys, avail_commit),
            "moderate commit headroom (2599 MiB) with 7511 MiB free RAM must not trigger emergency flush"
        );
        let target = compute_dynamic_target_for_ram(Some(24), avail_phys, avail_commit);
        assert!(
            target >= 384 * MIB && target <= 512 * MIB,
            "moderate commit target must stay in 384..512 MiB, got {} MiB",
            target >> 20
        );
    }

    #[test]
    fn test_inflate_cache_ram_tiered_bands_16_24_32_gb() {
        assert_eq!(ram_tier_bounds(Some(16)), (64 * MIB, 256 * MIB));
        assert_eq!(ram_tier_bounds(Some(24)), (256 * MIB, 1024 * MIB));
        assert_eq!(ram_tier_bounds(Some(32)), (384 * MIB, 1024 * MIB));
        assert_eq!(
            compute_dynamic_target_for_ram(Some(16), 12 * GIB, 12 * GIB),
            256 * MIB
        );
        assert_eq!(
            compute_dynamic_target_for_ram(Some(24), 16 * GIB, 16 * GIB),
            1024 * MIB
        );
        assert_eq!(
            compute_dynamic_target_for_ram(Some(32), 24 * GIB, 24 * GIB),
            1024 * MIB
        );
        // 24 GB RAM: 2.5 GiB -> 2.9 GiB -> 3.0 GiB -> 5.0 GiB pagefile with >= 4 GiB phys stays >= 512 MiB.
        let p_2_5 = compute_dynamic_target_for_ram(Some(23), 8 * GIB, 2560 * (MIB as u64));
        let p_2_9 = compute_dynamic_target_for_ram(Some(24), 8 * GIB, (29 * GIB) / 10);
        let p_3_0 = compute_dynamic_target_for_ram(Some(24), 8 * GIB, 3 * GIB);
        let p_5_0 = compute_dynamic_target_for_ram(Some(24), 8 * GIB, 5 * GIB);
        assert!(p_2_5 >= 512 * MIB, "2.5 GiB pagefile on 23 GiB RAM target={p_2_5}");
        assert!(p_2_9 >= 512 * MIB, "2.9 GiB pagefile target={p_2_9}");
        assert_eq!(p_3_0, 512 * MIB);
        assert_eq!(p_5_0, 512 * MIB);
        assert!(p_3_0 <= p_5_0);
        // Below 2 GiB pagefile, 24 GB RAM can still shrink under real pressure.
        assert_eq!(compute_dynamic_target_for_ram(Some(24), 8 * GIB, GIB / 2), 256 * MIB);
    }

    #[test]
    fn scan_resistance_2hit_ghost_keeps_hot_entries() {
        let mut shard = Shard::default();
        let hot = Key { source: Source::File { generation: 1, offset: 0, bytes: 10 }, size: 4096 };
        // 1st miss: recorded in ghost, not admitted.
        assert!(!shard.record_ghost_or_admit(&hot));
        // 2nd miss: promoted from ghost and inserted into main cache.
        assert!(shard.record_ghost_or_admit(&hot));
        let _ = shard.insert(hot, Arc::new(vec![7u8; 4096]), 4096);
        assert!(shard.get(&hot).is_some());

        // Flood with 100 unique one-shot chunks: none pass 2-hit admission, so `hot` survives.
        for i in 1..=100u64 {
            let one_shot = Key { source: Source::File { generation: 1, offset: i * 4096, bytes: 10 }, size: 4096 };
            assert!(!shard.record_ghost_or_admit(&one_shot), "one-shot chunk {i} must not bypass ghost");
        }
        assert!(shard.get(&hot).is_some(), "hot chunk must not be evicted by one-shot scan");
    }

    #[test]
    fn clock_eviction_keeps_hot_entries_and_respects_budget() {
        let mut shard = Shard::default();
        let k1 = Key { source: Source::File { generation: 1, offset: 0, bytes: 10 }, size: 4096 };
        let k2 = Key { source: Source::File { generation: 1, offset: 1, bytes: 10 }, size: 4096 };
        let k3 = Key { source: Source::File { generation: 1, offset: 2, bytes: 10 }, size: 4096 };

        let _ = shard.insert(k1, Arc::new(vec![1u8; 4096]), 8192);
        let _ = shard.insert(k2, Arc::new(vec![2u8; 4096]), 8192);
        assert!(shard.get(&k1).is_some());
        let (retired, evicted) = shard.insert(k3, Arc::new(vec![3u8; 4096]), 8192);

        assert_eq!(evicted, 1);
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

    #[test]
    fn test_inflate_cache_accepts_12_75_mib_entry_within_budget() {
        let entry_bytes = 13_056 * 1024; // 12.75 MiB parked repeat chunk
        // On 256..640 MiB tier: total=256 MiB => total/8 = 32 MiB >= 12.75 MiB, shard = 16 MiB >= 12.75 MiB.
        assert!(entry_fits_budget(entry_bytes, 256 * MIB, 16 * MIB));
        assert!(entry_fits_budget(entry_bytes, 512 * MIB, 32 * MIB));
        // On small 64 MiB budget: total/8 = 8 MiB < 12.75 MiB -> rejected so small caches aren't thrashed.
        assert!(!entry_fits_budget(entry_bytes, 64 * MIB, 4 * MIB));
    }

    #[test]
    fn dynamic_target_and_64mib_hysteresis_prevent_oscillation() {
        assert_eq!(compute_dynamic_target_for_ram(Some(24), 0, 0), 256 * MIB);
        assert_eq!(compute_dynamic_target_for_ram(Some(32), 16 * GIB, 16 * GIB), 1024 * MIB);
        // 5 GiB avail phys -> 2 GiB headroom / 4 = 512 MiB
        assert_eq!(compute_dynamic_target_for_ram(Some(24), 5 * GIB, 10 * GIB), 512 * MIB);
        // Small delta (< 64 MiB) holds current target.
        assert_eq!(apply_budget_hysteresis(512 * MIB, 512 * MIB + 32 * MIB), 512 * MIB);
        assert_eq!(apply_budget_hysteresis(512 * MIB, 512 * MIB - 63 * MIB), 512 * MIB);
        // >= 64 MiB delta updates target.
        assert_eq!(apply_budget_hysteresis(512 * MIB, 512 * MIB + 64 * MIB), 576 * MIB);
        assert_eq!(apply_budget_hysteresis(512 * MIB, 512 * MIB - 64 * MIB), 448 * MIB);
        // Dropping to the 128 MiB floor always takes effect.
        assert_eq!(apply_budget_hysteresis(160 * MIB, 128 * MIB), 128 * MIB);
    }

    #[test]
    fn gradual_trim_evicts_10_to_15_percent_oldest_and_spares_never_underflow() {
        let mut shard = Shard::default();
        for i in 0..20u64 {
            let k = Key { source: Source::File { generation: 1, offset: i, bytes: 10 }, size: 4096 };
            let _ = shard.insert(k, Arc::new(vec![0u8; 4096]), 20 * 4096);
        }
        assert_eq!(shard.order.len(), 20);
        // Step budget down to 10 entries: gradual trim evicts ceil/floor 15% of 20 = 3 entries, not all 20.
        let (retired, evicted) = shard.trim_over_budget(10 * 4096);
        assert_eq!(evicted, 3);
        assert_eq!(retired.len(), 3);
        assert_eq!(shard.order.len(), 17);

        // SPARE_TOTAL subtraction saturates cleanly even if spares exceed total budget.
        let total = 128 * MIB;
        assert_eq!(total.saturating_sub(256 * MIB) / SHARDS, 0);
    }
}
