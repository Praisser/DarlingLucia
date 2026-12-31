//! The decoded-result store: the bytes a BCPack request with a file source
//! decoded to, kept across runs so that the same request again is a read
//! of the store and a copy, with no inflate and no BCPack decode.
//!
//! An entry is keyed by what decides its bytes: the file as the title
//! opened it (its path, size and modification time), the source offset and
//! size, the size between the zlib and BCPack stages (with zlib), the
//! options' decoding bits and the destination size. A request from a
//! memory source is never served, and a decode that failed is never
//! stored.
//!
//! `data.bin` is written as a ring buffer bounded by `LARP_DSTORAGE_CACHE_GB`
//! (default 8 GiB): once a record would cross the cap it wraps to the start
//! after evicting overlapping index entries and atomically rewriting
//! `index.bin`. Growth is also skipped while the cache drive has under 20 GiB
//! free. Entries are written asynchronously from a bounded queue ([`QUEUE_BYTES`]).

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fs::OpenOptions;
use std::hash::{BuildHasherDefault, Hasher};
use std::io::{BufWriter, Write};
use std::os::windows::fs::{FileExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering::{Acquire, Relaxed, Release}};
use std::sync::{Condvar, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use super::{BCPACK, MEMORY_SOURCE, Request, ZLIB};

/// `LARP_DSTORAGE_CACHE_CHECK=1`, diagnostics builds: a hit is decoded
/// as well and the two compared.
pub(crate) fn check() -> bool {
    static CHECK: OnceLock<bool> = OnceLock::new();
    cfg!(feature = "diagnostics")
        && *CHECK.get_or_init(|| std::env::var_os("LARP_DSTORAGE_CACHE_CHECK").is_some_and(|v| v == "1"))
}

/// `LARP_DSTORAGE_HIT_DIRECT` (on unless `0`): a hit targeting a transient
/// [`Destination::Buffer`] reads directly into the destination and verifies CRC in place.
pub(crate) fn direct() -> bool {
    static DIRECT: OnceLock<bool> = OnceLock::new();
    *DIRECT.get_or_init(|| std::env::var_os("LARP_DSTORAGE_HIT_DIRECT").is_none_or(|v| v != "0"))
}

const MAGIC: &[u8; 16] = b"larp dstorage\0\0\0";
/// The layout of the two files (2: ring-buffer wrap + replayed index).
const FORMAT: u32 = 2;
/// Magic and identity.
const HEADER: u64 = 48;
const KEY: usize = 48;
/// Key, data offset, path length, decoded length, decoded CRC, own CRC.
const INDEX_RECORD: usize = KEY + 8 + 4 + 4 + 4 + 4;
const RECORD_MAGIC: u32 = u32::from_le_bytes(*b"LDSR");
/// Magic, path length, key.
const RECORD_HEAD: usize = 4 + 4 + KEY;
/// Decoded bytes waiting for the writer.
const QUEUE_BYTES: u64 = 64 << 20;
const ZLIB_STORE_MIN_BYTES: u32 = 16 * 1024;
const DEFAULT_CAP_GB: u64 = 8;
/// Sane hard bounds for `LARP_DSTORAGE_STORE_CAP_GB` / `LARP_DSTORAGE_CACHE_GB`
/// (`0` / `off` / `false` / `no` still disable the store).
const MIN_CAP_GB: u64 = 1;
const MAX_CAP_GB: u64 = 128;
/// Trigger atomic quiescent compaction once `data_len` reaches 95% of `cap`.
const COMPACT_TRIGGER_PCT: u64 = 95;
/// Compact down to ~75% of `cap`, keeping hot (`freq > 0`) + most recent entries.
const COMPACT_TARGET_PCT: u64 = 75;
/// Fixed SR-S3-FIFO metadata table: 524,288 x 1-byte slots = 512 KiB RAM total
/// (2-bit saturating hit frequency + 6-bit non-wrapping recency epoch stamp).
const META_SLOTS: usize = 1 << 19;
const FREQ_MASK: u8 = 0x03;
const STAMP_SHIFT: u32 = 2;
const STAMP_MAX: u8 = 0x3F;
const STAMP_HALVED_EPOCH: u8 = 32;
const WATERMARK_STEP: u64 = 4096;
const META_FLUSH_INTERVAL: Duration = Duration::from_secs(60);
const META_MAGIC: &[u8; 16] = b"larp dsmeta\0\0\0\0\0";
const META_VERSION: u32 = 1;
const META_HEADER_BYTES: usize = 16 + 4 + HEADER as usize + 4;
const META_FILE_BYTES: usize = META_HEADER_BYTES + META_SLOTS + 4;
const COMMIT_MAGIC: &[u8; 8] = b"LDSCMT01";
const COMMIT_BYTES: usize = 8 + 8 + 8 + 8 + 4;
const DATA_TMP: &str = "data.tmp";
const INDEX_TMP: &str = "index.tmp";
const META_TMP: &str = "meta.tmp";
const META_FILE: &str = "meta.bin";
const COMMIT_TMP: &str = "compact.commit.tmp";
const COMMIT_FILE: &str = "compact.commit";
/// Minimum store cap required to enable multi-MiB hysteresis eviction windows
/// (smaller caps in unit tests preserve exact single-record wrap semantics).
const HYSTERESIS_MIN_CAP: u64 = 32 << 20;
/// Minimum interval between full `rewrite_index` disk syncs during ring wraps.
const REWRITE_MIN_INTERVAL: Duration = Duration::from_secs(60);
/// Frame-time threshold above which background ring overwrites throttle (`42 ms`).
const HOT_FRAME_US: u64 = 42_000;
/// Refuse growing `data.bin` when free disk space drops below 20 GiB.
const MIN_FREE: u64 = 20 << 30;
const ROOM_EVERY: Duration = Duration::from_secs(5);
/// Maximum retained thread-local record buffer size in [`Wanted::read`].
const MAX_RETAINED_RECORD: usize = 4 << 20;

fn parse_bool_default_on(raw: Option<&str>) -> bool {
    !raw.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
}

fn dstorage_evict_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| parse_bool_default_on(std::env::var("LARP_DSTORAGE_EVICT").ok().as_deref()))
}

fn compact_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| match std::env::var("LARP_DSTORAGE_STORE_COMPACT").ok() {
        Some(v) if !v.trim().is_empty() => parse_bool_default_on(Some(v.as_str())),
        // Ring-buffer turnover keeps the store fresh in-place without a 6 GB startup rewrite.
        _ => write_mode() != WriteMode::Always,
    })
}

#[inline]
fn should_compact(data_len: u64, cap: u64) -> bool {
    cap > HEADER && data_len >= cap.saturating_mul(COMPACT_TRIGGER_PCT) / 100
}

#[inline]
fn compact_target_bytes(cap: u64) -> u64 {
    cap.saturating_mul(COMPACT_TARGET_PCT) / 100
}

/// Fixed-size SR-S3-FIFO metadata table (`512 KiB` RAM total regardless of cap):
/// each `AtomicU8` slot packs a 2-bit saturating hit counter (`0..=3`, low bits)
/// and a 6-bit monotonic recency epoch stamp (`0..=63`, high bits).
struct SrS3FifoMeta {
    slots: Box<[AtomicU8]>,
    epoch: AtomicU8,
    ops: AtomicU64,
    dirty: AtomicBool,
    age_lock: Mutex<()>,
    flush_lock: Mutex<()>,
}

impl SrS3FifoMeta {
    fn new() -> Self {
        let slots: Vec<AtomicU8> = (0..META_SLOTS).map(|_| AtomicU8::new(0)).collect();
        Self {
            slots: slots.into_boxed_slice(),
            epoch: AtomicU8::new(1),
            ops: AtomicU64::new(0),
            dirty: AtomicBool::new(false),
            age_lock: Mutex::new(()),
            flush_lock: Mutex::new(()),
        }
    }

    #[cfg(test)]
    fn ram_bytes() -> usize {
        std::mem::size_of::<Self>() + META_SLOTS * std::mem::size_of::<AtomicU8>()
    }

    #[inline]
    fn slot_index(hash: u64) -> usize {
        ((hash ^ (hash >> 32)) as usize) & (META_SLOTS - 1)
    }

    #[inline]
    fn pack(freq: u8, stamp: u8) -> u8 {
        ((stamp & STAMP_MAX) << STAMP_SHIFT) | (freq & FREQ_MASK)
    }

    #[inline]
    fn unpack(val: u8) -> (u8, u8) {
        (val & FREQ_MASK, val >> STAMP_SHIFT)
    }

    #[inline]
    fn is_dirty(&self) -> bool {
        self.dirty.load(Acquire)
    }

    #[inline]
    fn current_epoch(&self) -> u8 {
        self.epoch.load(Relaxed).clamp(1, STAMP_MAX)
    }

    #[inline]
    fn entry_meta(&self, hash: u64) -> (u8, u8) {
        Self::unpack(self.slots[Self::slot_index(hash)].load(Relaxed))
    }

    /// Records a newly appended entry: updates recency stamp while preserving
    /// any existing `freq` (so cold inserts start at `freq == 0` unless hit).
    fn record_insert(&self, hash: u64) {
        let stamp = self.current_epoch();
        let slot = &self.slots[Self::slot_index(hash)];
        let _ = slot.fetch_update(Relaxed, Relaxed, |old| {
            let (freq, old_stamp) = Self::unpack(old);
            (old_stamp != stamp).then_some(Self::pack(freq, stamp))
        });
        self.dirty.store(true, Release);
        self.maybe_advance_epoch();
    }

    /// Records a verified cache hit: increments 2-bit `freq` saturating at `3`
    /// and stamps the slot with the current recency epoch.
    fn record_hit(&self, hash: u64) {
        let stamp = self.current_epoch();
        let slot = &self.slots[Self::slot_index(hash)];
        let _ = slot.fetch_update(Relaxed, Relaxed, |old| {
            let (freq, old_stamp) = Self::unpack(old);
            let next_freq = freq.saturating_add(1).min(FREQ_MASK);
            (next_freq != freq || old_stamp != stamp).then_some(Self::pack(next_freq, stamp))
        });
        self.dirty.store(true, Release);
        self.maybe_advance_epoch();
    }

    fn maybe_advance_epoch(&self) {
        let ops = self.ops.fetch_add(1, Relaxed) + 1;
        if !ops.is_multiple_of(WATERMARK_STEP) {
            return;
        }
        let Ok(_guard) = self.age_lock.try_lock() else {
            return;
        };
        let ep = self.current_epoch();
        if ep < STAMP_MAX {
            self.epoch.store(ep + 1, Release);
            self.dirty.store(true, Release);
            return;
        }
        // Monotonic halving avoids 6-bit stamp wrap aliasing while preserving relative recency.
        for slot in &*self.slots {
            let _ = slot.fetch_update(Relaxed, Relaxed, |old| {
                let (freq, stamp) = Self::unpack(old);
                let next_stamp = stamp >> 1;
                (next_stamp != stamp).then_some(Self::pack(freq, next_stamp))
            });
        }
        self.epoch.store(STAMP_HALVED_EPOCH, Release);
        self.dirty.store(true, Release);
    }

    #[inline]
    fn aged_slot(val: u8, cur_epoch: u8) -> u8 {
        let (freq, stamp) = Self::unpack(val);
        let next_freq = if stamp < cur_epoch {
            freq.saturating_sub(1)
        } else {
            freq
        };
        let next_stamp = if cur_epoch >= STAMP_MAX {
            stamp >> 1
        } else {
            stamp
        };
        Self::pack(next_freq, next_stamp)
    }

    #[inline]
    fn next_epoch_after(cur_epoch: u8) -> u8 {
        if cur_epoch >= STAMP_MAX {
            STAMP_HALVED_EPOCH
        } else {
            cur_epoch.saturating_add(1)
        }
    }

    /// Applies gentle epoch-based aging in RAM after a compacted snapshot has
    /// been atomically committed to disk.
    fn apply_compaction_aging(&self, cur_epoch: u8) {
        let _guard = self.age_lock.lock().unwrap_or_else(|e| e.into_inner());
        for slot in &*self.slots {
            let _ = slot.fetch_update(Relaxed, Relaxed, |old| {
                let next = Self::aged_slot(old, cur_epoch);
                (next != old).then_some(next)
            });
        }
        self.epoch.store(Self::next_epoch_after(cur_epoch), Release);
        self.dirty.store(false, Release);
    }

    fn write_tmp(
        &self,
        dir: &Path,
        header_id: &[u8; HEADER as usize],
        aged_for_epoch: Option<u8>,
    ) -> std::io::Result<u64> {
        let tmp = dir.join(META_TMP);
        let write_res = (|| -> std::io::Result<()> {
            let file = std::fs::File::create(&tmp)?;
            let mut w = BufWriter::with_capacity(64 * 1024, file);
            let saved_epoch = aged_for_epoch.map_or_else(|| self.current_epoch(), Self::next_epoch_after);
            let mut head = [0u8; META_HEADER_BYTES];
            head[..16].copy_from_slice(META_MAGIC);
            head[16..20].copy_from_slice(&META_VERSION.to_le_bytes());
            head[20..20 + HEADER as usize].copy_from_slice(header_id);
            head[20 + HEADER as usize] = saved_epoch;
            let mut crc = zlib_rs::crc32::crc32(0, &head);
            w.write_all(&head)?;

            let mut chunk = [0u8; 8192];
            for group in self.slots.chunks(chunk.len()) {
                for (dst, slot) in chunk[..group.len()].iter_mut().zip(group) {
                    let v = slot.load(Relaxed);
                    *dst = aged_for_epoch.map_or(v, |ep| Self::aged_slot(v, ep));
                }
                let slice = &chunk[..group.len()];
                crc = zlib_rs::crc32::crc32(crc, slice);
                w.write_all(slice)?;
            }
            w.write_all(&crc.to_le_bytes())?;
            w.flush()?;
            w.get_ref().sync_all()
        })();
        if let Err(err) = write_res {
            let _ = std::fs::remove_file(&tmp);
            return Err(err);
        }
        Ok(META_FILE_BYTES as u64)
    }

    fn save_to_dir(&self, dir: &Path, header_id: &[u8; HEADER as usize]) -> std::io::Result<()> {
        let _flush = self.flush_lock.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = dir.join(META_TMP);
        let dst = dir.join(META_FILE);
        self.write_tmp(dir, header_id, None)?;
        if let Err(err) = std::fs::rename(&tmp, &dst) {
            let _ = std::fs::remove_file(&tmp);
            return Err(err);
        }
        self.dirty.store(false, Release);
        Ok(())
    }

    fn load_from_dir(&self, dir: &Path, header_id: &[u8; HEADER as usize]) -> bool {
        let path = dir.join(META_FILE);
        let Ok(file) = std::fs::File::open(&path) else {
            return false;
        };
        let Ok(len) = file.metadata().map(|m| m.len()) else {
            return false;
        };
        if len != META_FILE_BYTES as u64 {
            return false;
        }
        let mut head = [0u8; META_HEADER_BYTES];
        if read_all_at(&file, &mut head, 0).is_err() {
            return false;
        }
        if &head[..16] != META_MAGIC
            || u32::from_le_bytes(head[16..20].try_into().unwrap_or_default()) != META_VERSION
            || &head[20..20 + HEADER as usize] != header_id
        {
            return false;
        }
        let loaded_epoch = head[20 + HEADER as usize].clamp(1, STAMP_MAX);
        let mut crc = zlib_rs::crc32::crc32(0, &head);
        let mut chunk = [0u8; 8192];
        let mut pos = META_HEADER_BYTES as u64;
        for group in self.slots.chunks(chunk.len()) {
            let slice = &mut chunk[..group.len()];
            if read_all_at(&file, slice, pos).is_err() {
                return false;
            }
            crc = zlib_rs::crc32::crc32(crc, slice);
            pos += slice.len() as u64;
        }
        let mut tail = [0u8; 4];
        if read_all_at(&file, &mut tail, pos).is_err() || u32::from_le_bytes(tail) != crc {
            return false;
        }
        // Second pass only after full CRC check passes so corrupt metadata never pollutes slots.
        pos = META_HEADER_BYTES as u64;
        for group in self.slots.chunks(chunk.len()) {
            let slice = &mut chunk[..group.len()];
            if read_all_at(&file, slice, pos).is_err() {
                return false;
            }
            for (slot, &b) in group.iter().zip(slice.iter()) {
                slot.store(b, Relaxed);
            }
            pos += slice.len() as u64;
        }
        self.epoch.store(loaded_epoch, Release);
        self.dirty.store(false, Release);
        true
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CommitMarker {
    data_len: u64,
    index_len: u64,
    meta_len: u64,
}

impl CommitMarker {
    fn encode(self) -> [u8; COMMIT_BYTES] {
        let mut out = [0u8; COMMIT_BYTES];
        out[..8].copy_from_slice(COMMIT_MAGIC);
        out[8..16].copy_from_slice(&self.data_len.to_le_bytes());
        out[16..24].copy_from_slice(&self.index_len.to_le_bytes());
        out[24..32].copy_from_slice(&self.meta_len.to_le_bytes());
        let crc = zlib_rs::crc32::crc32(0, &out[..COMMIT_BYTES - 4]);
        out[COMMIT_BYTES - 4..].copy_from_slice(&crc.to_le_bytes());
        out
    }

    fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != COMMIT_BYTES || &bytes[..8] != COMMIT_MAGIC {
            return None;
        }
        let stored_crc = u32::from_le_bytes(bytes[COMMIT_BYTES - 4..].try_into().ok()?);
        if zlib_rs::crc32::crc32(0, &bytes[..COMMIT_BYTES - 4]) != stored_crc {
            return None;
        }
        Some(Self {
            data_len: u64::from_le_bytes(bytes[8..16].try_into().ok()?),
            index_len: u64::from_le_bytes(bytes[16..24].try_into().ok()?),
            meta_len: u64::from_le_bytes(bytes[24..32].try_into().ok()?),
        })
    }

    fn write_to_dir(self, dir: &Path) -> std::io::Result<()> {
        let tmp = dir.join(COMMIT_TMP);
        let dst = dir.join(COMMIT_FILE);
        let res = std::fs::File::create(&tmp).and_then(|mut f| {
            f.write_all(&self.encode())?;
            f.sync_all()
        });
        if let Err(err) = res {
            let _ = std::fs::remove_file(&tmp);
            return Err(err);
        }
        if let Err(err) = std::fs::rename(&tmp, &dst) {
            let _ = std::fs::remove_file(&tmp);
            return Err(err);
        }
        Ok(())
    }
}

fn file_len_if_exists(path: &Path) -> Option<u64> {
    std::fs::metadata(path).ok().map(|m| m.len())
}

fn cleanup_stray_compact_temps(dir: &Path) {
    for name in [DATA_TMP, INDEX_TMP, META_TMP, COMMIT_TMP, COMMIT_FILE] {
        let _ = std::fs::remove_file(dir.join(name));
    }
}

/// Completes any two-file compaction interrupted after `compact.commit` was
/// durably written, or discards stray `.tmp` files from an earlier aborted run.
/// Must only run at a quiescent boundary (startup before workers open files).
fn recover_pending_compact(dir: &Path) -> std::io::Result<()> {
    let commit_path = dir.join(COMMIT_FILE);
    let data_tmp = dir.join(DATA_TMP);
    let index_tmp = dir.join(INDEX_TMP);
    let meta_tmp = dir.join(META_TMP);
    let data_live = dir.join("data.bin");
    let index_live = dir.join("index.bin");
    let meta_live = dir.join(META_FILE);

    let marker = std::fs::read(&commit_path).ok().and_then(|b| CommitMarker::decode(&b));
    let Some(commit) = marker else {
        cleanup_stray_compact_temps(dir);
        return Ok(());
    };
    let _ = std::fs::remove_file(dir.join(COMMIT_TMP));

    let data_tmp_ok = file_len_if_exists(&data_tmp) == Some(commit.data_len);
    let index_tmp_ok = file_len_if_exists(&index_tmp) == Some(commit.index_len);
    let data_live_ok = file_len_if_exists(&data_live) == Some(commit.data_len);
    let index_live_ok = file_len_if_exists(&index_live) == Some(commit.index_len);

    if data_tmp_ok && index_tmp_ok {
        std::fs::rename(&data_tmp, &data_live)?;
        std::fs::rename(&index_tmp, &index_live)?;
    } else if !data_tmp_ok && index_tmp_ok && data_live_ok {
        std::fs::rename(&index_tmp, &index_live)?;
    } else if data_tmp_ok && !index_tmp_ok && index_live_ok {
        std::fs::rename(&data_tmp, &data_live)?;
    } else {
        // Never apply a single mismatched half of a compaction pair.
        cleanup_stray_compact_temps(dir);
        return Ok(());
    }

    if commit.meta_len > 0 && file_len_if_exists(&meta_tmp) == Some(commit.meta_len) {
        let _ = std::fs::rename(&meta_tmp, &meta_live);
    } else {
        let _ = std::fs::remove_file(&meta_tmp);
    }
    let _ = std::fs::remove_file(&commit_path);
    tracing::info!(
        dir = %dir.display(),
        data_mb = commit.data_len >> 20,
        "dstorage store: recovered pending atomic compaction cleanly"
    );
    Ok(())
}

/// Selects entries to survive compaction up to `target_bytes`:
/// hot entries (`freq > 0`) first ordered by `(freq DESC, stamp DESC, offset DESC)`,
/// then cold entries (`freq == 0`) ordered by `(stamp DESC, offset DESC)`.
/// Returned survivors are sorted by original `offset ASC` for sequential disk reads.
fn select_compaction_survivors(map: &IndexMap, meta: &SrS3FifoMeta, target_bytes: u64) -> Vec<(u64, Loc)> {
    let mut ranked: Vec<(bool, u8, u8, u64, Loc)> = Vec::with_capacity(map.len());
    for (&hash, &loc) in map {
        let (freq, stamp) = meta.entry_meta(hash);
        ranked.push((freq > 0, freq, stamp, hash, loc));
    }
    ranked.sort_unstable_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| b.2.cmp(&a.2))
            .then_with(|| b.4.offset.cmp(&a.4.offset))
    });
    let mut used = HEADER;
    let mut kept = Vec::with_capacity(ranked.len());
    for (_, _, _, hash, loc) in ranked {
        let len = loc.record_len();
        if used.saturating_add(len) <= target_bytes {
            used = used.saturating_add(len);
            kept.push((hash, loc));
        }
    }
    kept.sort_unstable_by_key(|(_, loc)| loc.offset);
    kept
}

fn hysteresis_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_DSTORAGE_STORE_HYSTERESIS").as_deref() != Ok("0"))
}

fn throttle_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_DSTORAGE_STORE_THROTTLE").as_deref() != Ok("0"))
}

fn hysteresis_window(cap: u64) -> u64 {
    if cap < HYSTERESIS_MIN_CAP || !hysteresis_on() {
        0
    } else {
        (cap / 16).clamp(16 << 20, 128 << 20)
    }
}

/// Non-cryptographic hasher for `u64` FNV keys in [`Store::index`].
#[derive(Default)]
struct U64Hasher(u64);

impl Hasher for U64Hasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.write_u64(u64::from(b));
        }
    }

    fn write_u64(&mut self, x: u64) {
        let h = (self.0 ^ x ^ (x >> 32)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        self.0 = h ^ (h >> 29);
    }
}

type IndexMap = HashMap<u64, Loc, BuildHasherDefault<U64Hasher>>;

const FILE_SHARE_READ: u32 = 1;
const FILE_SHARE_WRITE: u32 = 2;

/// Not opened yet, being read, serving, or failed to open (nothing served
/// or stored).
const OFF: u8 = 0;
const LOADING: u8 = 1;
const READY: u8 = 2;
const FAILED: u8 = 3;
static STATE: AtomicU8 = AtomicU8::new(OFF);
/// Cleared when a write fails or store completes: nothing more is stored.
static WRITING: AtomicBool = AtomicBool::new(true);
static RUNTIME_ENABLED: AtomicBool = AtomicBool::new(false);
static STORE_LOCKED_READ_ONLY: AtomicBool = AtomicBool::new(false);
static MISSING_MANIFEST: AtomicBool = AtomicBool::new(false);
static LEGACY_FALLBACK: AtomicBool = AtomicBool::new(false);
static NEEDS_RESTART: AtomicBool = AtomicBool::new(false);
static INITIALIZED: AtomicBool = AtomicBool::new(false);
static PENDING: AtomicU64 = AtomicU64::new(0);

// Counts since the last report (the last two are the store's size).
static HITS: AtomicU64 = AtomicU64::new(0);
static HIT_BYTES: AtomicU64 = AtomicU64::new(0);
static MISSES: AtomicU64 = AtomicU64::new(0);
static BAD: AtomicU64 = AtomicU64::new(0);
static MEMORY: AtomicU64 = AtomicU64::new(0);
static UNREADY: AtomicU64 = AtomicU64::new(0);
static UNKNOWN_FILE: AtomicU64 = AtomicU64::new(0);
static STORED: AtomicU64 = AtomicU64::new(0);
static STORED_BYTES: AtomicU64 = AtomicU64::new(0);
static DUPLICATES: AtomicU64 = AtomicU64::new(0);
static DROPPED: AtomicU64 = AtomicU64::new(0);
static OVER_CAP: AtomicU64 = AtomicU64::new(0);
static NO_ROOM: AtomicU64 = AtomicU64::new(0);
static EVICTED: AtomicU64 = AtomicU64::new(0);
static TURNS: AtomicU64 = AtomicU64::new(0);
static CHECKED: AtomicU64 = AtomicU64::new(0);
static DIFFERENT: AtomicU64 = AtomicU64::new(0);
static ENTRIES: AtomicU64 = AtomicU64::new(0);
static DATA_END: AtomicU64 = AtomicU64::new(0);

struct Store {
    data: PathBuf,
    cap: u64,
    /// By the hash of the key: where the entry's data record is.
    index: RwLock<IndexMap>,
    /// Fixed 512 KiB SR-S3-FIFO hit-frequency + recency metadata table.
    meta: SrS3FifoMeta,
    queue: Mutex<VecDeque<Entry>>,
    wake: Condvar,
}

/// Where an entry's data record is (its key kept for rewriting the index).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Loc {
    key: Key,
    offset: u64,
    path_len: u32,
    len: u32,
    crc: u32,
}

impl Loc {
    fn record_len(&self) -> u64 {
        (RECORD_HEAD + self.path_len as usize + self.len as usize) as u64
    }

    /// The decoded bytes' length.
    pub(crate) fn decoded_len(&self) -> usize {
        self.len as usize
    }

    /// Its index record.
    fn index_record(&self) -> Vec<u8> {
        let mut record = Vec::with_capacity(INDEX_RECORD);
        record.extend_from_slice(&self.key.0);
        record.extend_from_slice(&self.offset.to_le_bytes());
        for word in [self.path_len, self.len, self.crc] {
            record.extend_from_slice(&word.to_le_bytes());
        }
        record.extend_from_slice(&zlib_rs::crc32::crc32(0, &record).to_le_bytes());
        record
    }
}

/// Lets go of the entries whose data records meet `[at, end)` (about to be
/// written over).
fn evict(map: &mut IndexMap, by_off: &mut BTreeMap<u64, u64>, at: u64, end: u64) {
    let before = by_off.range(..at).next_back().map(|(&o, &h)| (o, h));
    let inside: Vec<(u64, u64)> = by_off.range(at..end).map(|(&o, &h)| (o, h)).collect();
    for (offset, hash) in before.into_iter().chain(inside) {
        match map.get(&hash).filter(|l| l.offset == offset).map(|l| offset + l.record_len()) {
            Some(reach) if reach > at => {
                map.remove(&hash);
                by_off.remove(&offset);
                EVICTED.fetch_add(1, Relaxed);
            }
            Some(_) => {}
            None => {
                by_off.remove(&offset);
            }
        }
    }
}

struct Entry {
    key: Key,
    path: Box<str>,
    bytes: Kept,
}

static STORE: OnceLock<Store> = OnceLock::new();
static STORE_DIR: OnceLock<PathBuf> = OnceLock::new();
static HOT_MANIFEST: OnceLock<super::hot_hash::HotManifest> = OnceLock::new();
static START_ONCE: Mutex<()> = Mutex::new(());
static THREAD_SPAWNED: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StoreMode {
    Off,
    Capture,
    HotFill,
    HotLocked,
    LegacyReadOnly,
}

impl StoreMode {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Capture => "capture",
            Self::HotFill => "hot_fill",
            Self::HotLocked => "hot_locked",
            Self::LegacyReadOnly => "legacy_ro",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct StoreTelemetry {
    pub(crate) mode: StoreMode,
    pub(crate) hot_progress: Option<(u64, u64)>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct DiskCacheUiState {
    pub(crate) enabled: bool,
    pub(crate) capture_mode: bool,
    pub(crate) locked_by_env: Option<bool>,
    pub(crate) missing_manifest: bool,
    pub(crate) needs_restart: bool,
    pub(crate) legacy_ro: bool,
    pub(crate) locked_read_only: bool,
    pub(crate) stored: u64,
    pub(crate) manifest_total: u64,
    pub(crate) store_mb: u64,
}

#[inline]
pub(crate) fn exact_on_disk_bytes(uncomp_bytes: u32, path_len: u16) -> u64 {
    (RECORD_HEAD as u64)
        .saturating_add(u64::from(path_len))
        .saturating_add(u64::from(uncomp_bytes))
        .saturating_add(INDEX_RECORD as u64)
}

#[derive(Clone, Copy)]
enum StoreKind {
    HotHash(u128),
    #[allow(dead_code)]
    LegacyReadOnly,
}

pub(crate) fn telemetry() -> StoreTelemetry {
    if super::hot_hash::is_capture_mode() {
        return StoreTelemetry {
            mode: StoreMode::Capture,
            hot_progress: None,
        };
    }
    if !RUNTIME_ENABLED.load(Acquire) {
        return StoreTelemetry {
            mode: StoreMode::Off,
            hot_progress: None,
        };
    }
    if let Some(manifest) = HOT_MANIFEST.get() {
        let stored = ENTRIES.load(Relaxed);
        let total = manifest.entry_count as u64;
        let locked = STORE_LOCKED_READ_ONLY.load(Acquire) || !WRITING.load(Acquire);
        return StoreTelemetry {
            mode: if locked { StoreMode::HotLocked } else { StoreMode::HotFill },
            hot_progress: Some((stored, total)),
        };
    }
    if LEGACY_FALLBACK.load(Acquire) {
        return StoreTelemetry {
            mode: StoreMode::LegacyReadOnly,
            hot_progress: None,
        };
    }
    StoreTelemetry {
        mode: StoreMode::Off,
        hot_progress: None,
    }
}

pub(crate) fn ui_state() -> DiskCacheUiState {
    let manifest_total = HOT_MANIFEST.get().map_or(0, |m| m.entry_count as u64);
    DiskCacheUiState {
        enabled: RUNTIME_ENABLED.load(Acquire) && HOT_MANIFEST.get().is_some(),
        capture_mode: super::hot_hash::is_capture_mode(),
        locked_by_env: super::hot_hash::env_override(),
        missing_manifest: MISSING_MANIFEST.load(Acquire),
        needs_restart: NEEDS_RESTART.load(Acquire),
        legacy_ro: LEGACY_FALLBACK.load(Acquire),
        locked_read_only: STORE_LOCKED_READ_ONLY.load(Acquire),
        stored: ENTRIES.load(Relaxed),
        manifest_total,
        store_mb: DATA_END.load(Relaxed) >> 20,
    }
}

/// Evaluates whether a hot-hash store has written all manifest entries or
/// crossed the 98% safety watermark and should permanently lock read-only.
/// When `compact_enabled` is true, crossing 98% pauses writes without
/// permanently locking so quiescent startup compaction can recover space; when
/// `dynamic_again` is also true, exceeding `manifest_entries` likewise avoids
/// permanently blocking compaction recovery.
#[inline]
pub(crate) fn should_lock_hot_hash_with(
    stored_entries: u64,
    manifest_entries: usize,
    data_len: u64,
    cap: u64,
    compact_enabled: bool,
    dynamic_again: bool,
) -> bool {
    if compact_enabled && dynamic_again {
        return false;
    }
    let manifest_complete = manifest_entries > 0 && stored_entries >= manifest_entries as u64;
    if compact_enabled {
        manifest_complete
    } else {
        manifest_complete || data_len >= cap.saturating_mul(98) / 100
    }
}

/// Evaluates whether a hot-hash store has written all manifest entries or
/// crossed the 98% fixed-8 GiB safety watermark and should lock read-only.
#[cfg(test)]
#[inline]
pub(crate) fn should_lock_hot_hash(
    stored_entries: u64,
    manifest_entries: usize,
    data_len: u64,
    cap: u64,
) -> bool {
    should_lock_hot_hash_with(stored_entries, manifest_entries, data_len, cap, false, false)
}

fn store_dynamic_again_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("LARP_DSTORAGE_STORE_DYNAMIC_AGAIN")
            .ok()
            .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
    })
}

#[inline]
pub(crate) fn should_admit_hot_write_with(
    hot_key: Option<u128>,
    manifest: Option<&super::hot_hash::HotManifest>,
    writing: bool,
    locked_ro: bool,
    runtime_enabled: bool,
    dynamic_again: bool,
    under_cap: bool,
) -> bool {
    if !writing || locked_ro || !runtime_enabled {
        return false;
    }
    match manifest {
        Some(m) => {
            hot_key.is_some_and(|hk| m.contains(hk)) || (dynamic_again && under_cap)
        }
        None => true,
    }
}

#[cfg(test)]
#[inline]
pub(crate) fn should_admit_hot_write(
    hot_key: Option<u128>,
    manifest: Option<&super::hot_hash::HotManifest>,
    writing: bool,
    locked_ro: bool,
    runtime_enabled: bool,
) -> bool {
    should_admit_hot_write_with(
        hot_key,
        manifest,
        writing,
        locked_ro,
        runtime_enabled,
        false,
        true,
    )
}

fn check_and_lock_hot_hash(store: &Store, entries: u64, data_len: u64) -> bool {
    let Some(manifest) = HOT_MANIFEST.get() else {
        return false;
    };
    if !should_lock_hot_hash_with(
        entries,
        manifest.entry_count,
        data_len,
        store.cap,
        compact_on() || write_mode() == WriteMode::Always,
        store_dynamic_again_enabled(),
    ) {
        return false;
    }
    stop_writing_with(store, &WRITING);
    STORE_LOCKED_READ_ONLY.store(true, Release);
    static LOCKED_ONCE: std::sync::Once = std::sync::Once::new();
    LOCKED_ONCE.call_once(|| {
        tracing::info!(
            stored = entries,
            total = manifest.entry_count,
            mb = data_len >> 20,
            cap_gb = store.cap >> 30,
            "dstorage store: hot-hash store complete — permanently locked read-only"
        );
    });
    true
}

/// Plain-zlib disk caching (`LARP_DSTORAGE_STORE_ZLIB=1` to opt in; default OFF
/// so fast on-the-fly `libdeflate` does not bloat `data.bin` or thrash disk/RAM
/// on 16 GiB hosts).
fn store_zlib_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var("LARP_DSTORAGE_STORE_ZLIB").is_ok_and(|v| {
            matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true" | "yes")
        })
    })
}

/// Parses `LARP_DSTORAGE_STORE_CAP_GB` / `LARP_DSTORAGE_CACHE_GB` into a byte
/// cap clamped to `1..=128 GiB`, or `None` when disabled (`0`, `off`, `false`,
/// `no`, case-insensitive). Empty or unparseable values fall back to `8 GiB`.
fn parse_cap_bytes(raw: Option<&str>) -> Option<u64> {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Some(DEFAULT_CAP_GB << 30);
    };
    if matches!(trimmed.to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no") {
        return None;
    }
    let gb = match trimmed.parse::<u64>() {
        Ok(0) => return None,
        Ok(n) => n.clamp(MIN_CAP_GB, MAX_CAP_GB),
        Err(_) => DEFAULT_CAP_GB,
    };
    Some(gb << 30)
}

fn configured_cap_bytes() -> Option<u64> {
    let raw = std::env::var("LARP_DSTORAGE_STORE_CAP_GB")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| std::env::var("LARP_DSTORAGE_CACHE_GB").ok());
    parse_cap_bytes(raw.as_deref())
}

/// Persists dirty SR-S3-FIFO hit-frequency metadata on clean shutdown so the
/// next startup compaction retains hot entries across restarts.
pub(crate) fn flush_meta_on_shutdown() {
    if super::hot_hash::is_capture_mode() || !RUNTIME_ENABLED.load(Acquire) {
        return;
    }
    let (Some(store), Some(dir)) = (STORE.get(), STORE_DIR.get()) else {
        return;
    };
    if STATE.load(Acquire) != READY || !store.meta.is_dirty() {
        return;
    }
    let hdr = header();
    if let Err(error) = store.meta.save_to_dir(dir, &hdr) {
        tracing::debug!(%error, "dstorage store: failed to persist SR-S3-FIFO metadata on shutdown");
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WriteMode {
    GrowOnly,
    Always,
    Off,
}

const DEFAULT_SESSION_WRITE_CAP_GB: u64 = 12;
static SESSION_WRITTEN_BYTES: AtomicU64 = AtomicU64::new(0);

fn store_turn_on() -> bool {
    parse_bool_default_on(std::env::var("LARP_OPT_STORE_TURN").ok().as_deref())
}

fn parse_session_write_cap_bytes(raw: Option<&str>) -> u64 {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None => DEFAULT_SESSION_WRITE_CAP_GB << 30,
        Some(s) if matches!(s.to_ascii_lowercase().as_str(), "0" | "off" | "unlimited") => 0,
        Some(s) => s
            .parse::<u64>()
            .map_or(DEFAULT_SESSION_WRITE_CAP_GB << 30, |gb| gb.saturating_mul(1u64 << 30)),
    }
}

fn session_write_cap_bytes() -> u64 {
    static CAP: OnceLock<u64> = OnceLock::new();
    *CAP.get_or_init(|| parse_session_write_cap_bytes(std::env::var("LARP_OPT_STORE_WRITE_GB").ok().as_deref()))
}

fn parse_write_mode_with(raw: Option<&str>, turn_default: bool) -> WriteMode {
    match raw.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Some("1" | "always" | "wrap") => WriteMode::Always,
        Some("0" | "off" | "readonly" | "read_only") => WriteMode::Off,
        Some("grow" | "grow_only") => WriteMode::GrowOnly,
        _ if turn_default => WriteMode::Always,
        _ => WriteMode::GrowOnly,
    }
}

fn write_mode() -> WriteMode {
    static MODE: OnceLock<WriteMode> = OnceLock::new();
    *MODE.get_or_init(|| {
        parse_write_mode_with(
            std::env::var("LARP_DSTORAGE_STORE_WRITES").ok().as_deref(),
            store_turn_on(),
        )
    })
}

/// Disables further writes and drops any queued entries under `store.queue`'s
/// lock so no racing producer can push an entry after the queue is cleared.
fn stop_writing_with(store: &Store, writing: &AtomicBool) {
    let mut queue = store.queue.lock().unwrap_or_else(|e| e.into_inner());
    writing.store(false, Release);
    queue.clear();
}

/// Marks store startup as failed, disables writes, and drains any entries
/// queued while `STATE == LOADING` so their decoded buffers are not leaked
/// for the rest of the process lifetime.
fn fail_open_with(store: &Store, state: &AtomicU8, writing: &AtomicBool) {
    state.store(FAILED, Release);
    stop_writing_with(store, writing);
}

/// Enqueues `entry` if writing is still enabled under `store.queue`'s lock.
/// Returns `false` (dropping `entry` immediately) once `stop_writing_with`
/// has disabled writes.
fn enqueue_entry(store: &Store, writing: &AtomicBool, entry: Entry) -> bool {
    let mut queue = store.queue.lock().unwrap_or_else(|e| e.into_inner());
    if !writing.load(Acquire) {
        return false;
    }
    queue.push_back(entry);
    drop(queue);
    store.wake.notify_one();
    true
}

/// Configures the cache directory without opening store files prematurely.
/// In Capture Mode (`LARP_DSTORAGE_HOT_PROFILE=1`), starts zero-SSD-I/O
/// profiling immediately. Otherwise waits for [`init_from_settings`] (with a
/// lazy fallback via [`ensure_initialized`]).
pub(crate) fn configure_dir(dir: PathBuf) {
    let _ = STORE_DIR.set(dir.clone());
    if super::hot_hash::is_capture_mode() {
        INITIALIZED.store(true, Release);
        RUNTIME_ENABLED.store(false, Release);
        super::hot_hash::start_capture(dir);
    }
}

pub(crate) fn ensure_initialized() {
    if !INITIALIZED.load(Acquire) && STORE_DIR.get().is_some() {
        init_from_settings(None);
    }
}

/// Resolves startup disk-cache mode once `settings::load` has read `menu_style.ini`:
/// - `Capture`: `0` store reads/writes; collects hot keys in RAM.
/// - `Off`: `0` store reads/writes; `data.bin`/`index.bin` are never opened.
/// - `HotHash`: loads `hot_hashes.bin`, resets stale legacy store once on header
///   mismatch, populates up to 8 GiB, then locks permanently read-only.
/// - `LegacyReadOnly`: zero-write fallback if `dstorage_disk_cache` is unset, no
///   `hot_hashes.bin` exists, and a legacy `data.bin` already exists on disk.
pub(crate) fn init_from_settings(saved: Option<&str>) {
    let _guard = START_ONCE.lock().unwrap_or_else(|e| e.into_inner());
    if INITIALIZED.swap(true, std::sync::atomic::Ordering::AcqRel) {
        return;
    }
    let dir = STORE_DIR.get().cloned();
    if super::hot_hash::is_capture_mode() {
        if let Some(d) = dir {
            super::hot_hash::start_capture(d);
        }
        RUNTIME_ENABLED.store(false, Release);
        return;
    }
    if configured_cap_bytes().is_none() {
        tracing::info!("dstorage store: disabled (LARP_DSTORAGE_STORE_CAP_GB / LARP_DSTORAGE_CACHE_GB)");
        RUNTIME_ENABLED.store(false, Release);
        return;
    }
    let env_hot = super::hot_hash::env_override();
    if env_hot == Some(false) {
        tracing::info!("dstorage store: disabled by LARP_DSTORAGE_HOT_HASH=0 (zero SSD I/O)");
        RUNTIME_ENABLED.store(false, Release);
        return;
    }
    if saved == Some("off") && env_hot != Some(true) {
        tracing::info!("dstorage store: off via settings (zero SSD I/O)");
        RUNTIME_ENABLED.store(false, Release);
        return;
    }

    let manifest = super::hot_hash::load_manifest_from_search(dir.as_deref());
    let mh = manifest.manifest_hash;
    tracing::info!(
        source = manifest.source.as_str(),
        entries = manifest.entry_count,
        hash = format_args!("{mh:032x}"),
        budget_mb = manifest.selected_disk_bytes >> 20,
        "dstorage hot-hash: loaded manifest"
    );
    let _ = HOT_MANIFEST.set(manifest);
    RUNTIME_ENABLED.store(true, Release);
    MISSING_MANIFEST.store(false, Release);
    if let Some(d) = dir {
        spawn_store(d, StoreKind::HotHash(mh));
    }
}

/// Live `NOW` runtime toggle wired from `F1/F10 -> MEMORY`.
pub(crate) fn set_disk_cache_enabled(enabled: bool) -> Result<(), &'static str> {
    if super::hot_hash::is_capture_mode() {
        return Err("Capture profile active (LARP_DSTORAGE_HOT_PROFILE=1)");
    }
    if super::hot_hash::env_override() == Some(false) {
        return Err("Locked Off by LARP_DSTORAGE_HOT_HASH=0");
    }
    if !enabled {
        RUNTIME_ENABLED.store(false, Release);
        NEEDS_RESTART.store(false, Release);
        tracing::info!("dstorage store: switched Off at runtime (zero SSD I/O)");
        return Ok(());
    }
    if HOT_MANIFEST.get().is_some() {
        MISSING_MANIFEST.store(false, Release);
        RUNTIME_ENABLED.store(true, Release);
        tracing::info!("dstorage store: Hot-Hash 8 GB resumed at runtime");
        return Ok(());
    }
    let _guard = START_ONCE.lock().unwrap_or_else(|e| e.into_inner());
    if HOT_MANIFEST.get().is_some() {
        MISSING_MANIFEST.store(false, Release);
        RUNTIME_ENABLED.store(true, Release);
        return Ok(());
    }
    let dir = STORE_DIR.get().cloned();
    if LEGACY_FALLBACK.load(Acquire) {
        NEEDS_RESTART.store(true, Release);
        return Err("needs_restart");
    }
    let manifest = super::hot_hash::load_manifest_from_search(dir.as_deref());
    let mh = manifest.manifest_hash;
    tracing::info!(
        source = manifest.source.as_str(),
        entries = manifest.entry_count,
        hash = format_args!("{mh:032x}"),
        budget_mb = manifest.selected_disk_bytes >> 20,
        "dstorage hot-hash: loaded manifest"
    );
    let _ = HOT_MANIFEST.set(manifest);
    MISSING_MANIFEST.store(false, Release);
    RUNTIME_ENABLED.store(true, Release);
    if let Some(d) = dir {
        spawn_store(d, StoreKind::HotHash(mh));
    }
    tracing::info!("dstorage store: Hot-Hash 8 GB enabled live");
    Ok(())
}

fn spawn_store(dir: PathBuf, kind: StoreKind) {
    if THREAD_SPAWNED.swap(true, std::sync::atomic::Ordering::AcqRel) {
        return;
    }
    let cap = configured_cap_bytes().unwrap_or(DEFAULT_CAP_GB << 30);
    let store = Store {
        data: dir.join("data.bin"),
        cap,
        index: RwLock::new(IndexMap::default()),
        meta: SrS3FifoMeta::new(),
        queue: Mutex::new(VecDeque::new()),
        wake: Condvar::new(),
    };
    if STORE.set(store).is_err() {
        return;
    }
    STATE.store(LOADING, Relaxed);
    let started = std::thread::Builder::new()
        .name("dstorage store".into())
        .spawn(move || {
            let low_prio = match std::env::var("LARP_DSTORAGE_LOW_IO_PRIO")
                .ok()
                .map(|v| v.trim().to_ascii_lowercase())
                .as_deref()
            {
                Some("0" | "off" | "false" | "no") => false,
                Some("1" | "on" | "true" | "yes") => true,
                _ => std::thread::available_parallelism().map_or(12, |n| n.get()) <= 12,
            };
            if low_prio {
                use windows_sys::Win32::System::Threading::{
                    GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
                };
                // SAFETY: this thread's own priority.
                unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) };
            }
            let Some(store) = STORE.get() else { return };
            let header_bytes = match kind {
                StoreKind::HotHash(mh) => header_for(Some(mh)),
                StoreKind::LegacyReadOnly => header(),
            };
            match load_with(store, &dir, header_bytes) {
                Ok(mut files) => {
                    match kind {
                        StoreKind::LegacyReadOnly => {
                            stop_writing_with(store, &WRITING);
                            STORE_LOCKED_READ_ONLY.store(true, Release);
                            STATE.store(READY, Release);
                            return;
                        }
                        StoreKind::HotHash(_) => {
                            grow_from_the_end(&mut files);
                            let stored = ENTRIES.load(Relaxed);
                            let total = HOT_MANIFEST.get().map_or(0, |m| m.entry_count);
                            if write_mode() == WriteMode::Off {
                                stop_writing_with(store, &WRITING);
                                STORE_LOCKED_READ_ONLY.store(true, Release);
                                STATE.store(READY, Release);
                                if stored == 0 {
                                    tracing::warn!(
                                        total,
                                        "dstorage store: Hot-Hash 8 GB writes are blocked by LARP_DSTORAGE_STORE_WRITES=0 (stored=0/{total}); remove LARP_DSTORAGE_STORE_WRITES=0 to populate the one-time 8 GB cache"
                                    );
                                } else {
                                    tracing::info!(
                                        stored,
                                        total,
                                        mb = files.data_len >> 20,
                                        "dstorage store: read-only via LARP_DSTORAGE_STORE_WRITES=0"
                                    );
                                }
                                return;
                            }
                            if check_and_lock_hot_hash(store, stored, files.data_len) {
                                stop_writing_with(store, &WRITING);
                                STORE_LOCKED_READ_ONLY.store(true, Release);
                                STATE.store(READY, Release);
                                return;
                            }
                        }
                    }
                    STATE.store(READY, Release);
                    write(store, files);
                }
                Err(error) => {
                    fail_open_with(store, &STATE, &WRITING);
                    tracing::warn!(dir = %dir.display(), %error, "dstorage store: cannot be opened; nothing is stored or served");
                }
            }
        });
    if started.is_err() {
        if let Some(store) = STORE.get() {
            fail_open_with(store, &STATE, &WRITING);
        } else {
            STATE.store(FAILED, Release);
            WRITING.store(false, Release);
        }
    }
}

/// Legacy test/direct entry point opening a store with default settings.
#[allow(dead_code)]
pub(crate) fn open(dir: PathBuf) {
    configure_dir(dir);
    init_from_settings(None);
}

/// The store's identity: its format and the decoder (its source and
/// tables), which fix an entry's bytes. A change to what a key means or
/// to the stages before the decoder (`super::unpacked_source`) raises
/// [`FORMAT`].
fn identity_for(manifest_hash: Option<u128>) -> [u8; 32] {
    let mut hash = blake3::Hasher::new();
    hash.update(&FORMAT.to_le_bytes());
    for part in larp_formats::bcpack::IDENTITY {
        hash.update(&(part.len() as u64).to_le_bytes());
        hash.update(part);
    }
    // the A/B switch changes what the decoder writes for BC7
    hash.update(&[u8::from(larp_formats::bcpack::old_bc7_reading())]);
    if let Some(mh) = manifest_hash {
        hash.update(b"DL_HOTHASH_MANIFEST_V1");
        hash.update(&mh.to_le_bytes());
    }
    *hash.finalize().as_bytes()
}

/// The open data and index files, where the next record goes, and the
/// data records by their start.
struct Files {
    dir: PathBuf,
    header: [u8; HEADER as usize],
    data: std::fs::File,
    /// `None` after the index could not be opened again (nothing more is stored).
    index: Option<std::fs::File>,
    /// Where the next data record goes (the end of the last one written).
    head: u64,
    data_len: u64,
    index_end: u64,
    by_off: BTreeMap<u64, u64>,
    /// Cached free-space check for the drive holding `dir`.
    room: Option<(Instant, bool)>,
    /// End offset of the pre-evicted hysteresis window ahead of `head` (0: none).
    cleared_until: u64,
    /// Last full `rewrite_index` sync timestamp (prevents repeated `sync_all()` bursts).
    last_rewrite: Option<Instant>,
    /// Reusable record header buffer avoiding per-write `Vec` heap allocations.
    head_buf: Vec<u8>,
    #[cfg(test)]
    bad_records: u64,
    #[cfg(test)]
    torn_index_bytes: u64,
}

impl Files {
    /// Whether `data.bin`'s drive has at least [`MIN_FREE`] free bytes.
    fn room(&mut self) -> bool {
        match self.room {
            Some((at, room)) if at.elapsed() < ROOM_EVERY => room,
            _ => {
                let room = free_bytes(&self.dir).is_none_or(|free| free >= MIN_FREE);
                self.room = Some((Instant::now(), room));
                room
            }
        }
    }
}

fn free_bytes(dir: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let wide: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0u64;
    // SAFETY: NUL-terminated path and valid out pointer.
    (unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) } != 0)
        .then_some(free)
}

fn read_all_at(file: &std::fs::File, mut out: &mut [u8], mut at: u64) -> std::io::Result<()> {
    while !out.is_empty() {
        match file.seek_read(out, at)? {
            0 => return Err(std::io::ErrorKind::UnexpectedEof.into()),
            n => {
                out = &mut out[n..];
                at += n as u64;
            }
        }
    }
    Ok(())
}

fn write_all_at(file: &std::fs::File, mut bytes: &[u8], mut at: u64) -> std::io::Result<()> {
    while !bytes.is_empty() {
        match file.seek_write(bytes, at)? {
            0 => return Err(std::io::ErrorKind::WriteZero.into()),
            n => {
                bytes = &bytes[n..];
                at += n as u64;
            }
        }
    }
    Ok(())
}

fn header_for(manifest_hash: Option<u128>) -> [u8; HEADER as usize] {
    let mut header = [0u8; HEADER as usize];
    header[..16].copy_from_slice(MAGIC);
    header[16..].copy_from_slice(&identity_for(manifest_hash));
    header
}

fn header() -> [u8; HEADER as usize] {
    header_for(HOT_MANIFEST.get().map(|m| m.manifest_hash))
}

fn open_file(path: &Path) -> std::io::Result<std::fs::File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        // A second process does not write the same store.
        .share_mode(FILE_SHARE_READ)
        .open(path)
}

/// Opens the two files (emptied if another identity made them), recovers any
/// interrupted atomic compaction, replays the index in order, and compacts
/// atomically at startup when `compact_enabled` and `data_len >= 95%` of `cap`.
#[cfg(test)]
fn load(store: &Store, dir: &Path) -> std::io::Result<Files> {
    load_with_options(store, dir, header(), compact_on())
}

fn load_with(store: &Store, dir: &Path, header: [u8; HEADER as usize]) -> std::io::Result<Files> {
    load_with_options(store, dir, header, compact_on())
}

fn load_with_options(
    store: &Store,
    dir: &Path,
    header: [u8; HEADER as usize],
    compact_enabled: bool,
) -> std::io::Result<Files> {
    recover_pending_compact(dir)?;
    let (data, index) = (open_file(&dir.join("data.bin"))?, open_file(&dir.join("index.bin"))?);
    let ours = |file: &std::fs::File| {
        let mut found = [0u8; HEADER as usize];
        read_all_at(file, &mut found, 0).is_ok() && found == header
    };
    let mut files = Files {
        dir: dir.to_path_buf(),
        header,
        data,
        index: None,
        head: HEADER,
        data_len: HEADER,
        index_end: HEADER,
        by_off: BTreeMap::new(),
        room: None,
        cleared_until: 0,
        last_rewrite: None,
        head_buf: Vec::new(),
        #[cfg(test)]
        bad_records: 0,
        #[cfg(test)]
        torn_index_bytes: 0,
    };
    if !(ours(&files.data) && ours(&index)) {
        let had = files.data.metadata()?.len();
        files.data.set_len(0)?;
        index.set_len(0)?;
        let _ = std::fs::remove_file(dir.join(META_FILE));
        write_all_at(&files.data, &header, 0)?;
        write_all_at(&index, &header, 0)?;
        files.index = Some(index);
        tracing::info!(
            dir = %dir.display(),
            emptied_mb = had >> 20,
            "dstorage store: new (another decoder, format or none before)"
        );
        return Ok(files);
    }
    let data_len = files.data.metadata()?.len();
    let index_len = index.metadata()?.len();
    let whole = (index_len - HEADER) as usize / INDEX_RECORD;
    let mut records = vec![0u8; whole * INDEX_RECORD];
    read_all_at(&index, &mut records, HEADER)?;
    let mut map = IndexMap::with_capacity_and_hasher(whole, Default::default());
    let mut bad = 0u64;
    for record in records.chunks_exact(INDEX_RECORD) {
        let word = |at: usize| u32::from_le_bytes(record[at..at + 4].try_into().unwrap_or_default());
        let own = word(INDEX_RECORD - 4);
        let loc = Loc {
            key: Key(record[..KEY].try_into().unwrap_or([0; KEY])),
            offset: u64::from_le_bytes(record[KEY..KEY + 8].try_into().unwrap_or_default()),
            path_len: word(KEY + 8),
            len: word(KEY + 12),
            crc: word(KEY + 16),
        };
        let end = loc.offset.saturating_add(loc.record_len());
        if zlib_rs::crc32::crc32(0, &record[..INDEX_RECORD - 4]) != own
            || loc.offset < HEADER
            || end > data_len.min(store.cap)
        {
            bad += 1;
            continue;
        }
        // Replayed in order: a record drops those whose data it overwrote,
        // and a later record of a key wins.
        let hash = loc.key.hash();
        evict(&mut map, &mut files.by_off, loc.offset, end);
        map.insert(hash, loc);
        files.by_off.insert(loc.offset, hash);
        files.head = end;
    }
    EVICTED.store(0, Relaxed);
    files.index_end = HEADER + (whole * INDEX_RECORD) as u64;
    let torn_index_bytes = index_len - files.index_end;
    if index_len > files.index_end {
        index.set_len(files.index_end)?;
    }
    files.data_len = map.values().map(|l| l.offset + l.record_len()).max().unwrap_or(HEADER);
    if data_len > files.data_len {
        files.data.set_len(files.data_len)?;
    }
    files.index = Some(index);
    #[cfg(test)]
    {
        files.bad_records = bad;
        files.torn_index_bytes = torn_index_bytes;
    }
    let _ = store.meta.load_from_dir(dir, &header);
    if compact_enabled && should_compact(files.data_len, store.cap) {
        files = compact_on_load(store, files, &mut map, &header)?;
    }
    ENTRIES.store(map.len() as u64, Relaxed);
    DATA_END.store(files.data_len, Relaxed);
    tracing::info!(
        dir = %dir.display(),
        entries = map.len(),
        mb = files.data_len >> 20,
        cap_gb = store.cap >> 30,
        bad_records = bad,
        torn_index_bytes,
        unindexed_data_bytes = data_len.saturating_sub(files.data_len),
        "dstorage store: read"
    );
    *store.index.write().unwrap_or_else(|e| e.into_inner()) = map;
    Ok(files)
}

/// Atomically compacts `data.bin` + `index.bin` at the quiescent startup
/// boundary (zero concurrent workers or thread-local readers open).
/// Writes verified survivors to `.tmp` files, commits `compact.commit`, drops
/// the live handles, swaps both files via rename, and never overwrites live
/// offsets in place.
fn compact_on_load(
    store: &Store,
    files: Files,
    map: &mut IndexMap,
    header: &[u8; HEADER as usize],
) -> std::io::Result<Files> {
    let target = compact_target_bytes(store.cap);
    let safety = (1u64 << 30).min(store.cap);
    let index_est = (map.len() as u64).saturating_mul(INDEX_RECORD as u64).saturating_add(HEADER);
    let need = target.saturating_add(index_est).saturating_add(safety);
    if let Some(free) = free_bytes(&files.dir)
        && free < need
    {
        tracing::warn!(
            dir = %files.dir.display(),
            free_mb = free >> 20,
            need_mb = need >> 20,
            "dstorage store: skipping startup compaction (insufficient free disk space)"
        );
        return Ok(files);
    }
    let before_entries = map.len();
    let before_bytes = files.data_len;
    let survivors = select_compaction_survivors(map, &store.meta, target);
    let data_tmp = files.dir.join(DATA_TMP);
    let index_tmp = files.dir.join(INDEX_TMP);
    let meta_tmp = files.dir.join(META_TMP);
    let cur_epoch = store.meta.current_epoch();

    let mut new_map = IndexMap::with_capacity_and_hasher(survivors.len(), Default::default());
    let mut new_by_off = BTreeMap::new();
    let mut new_data_len = HEADER;
    let mut new_index_len = HEADER;
    let mut skipped_bad = 0u64;

    let write_pair = (|| -> std::io::Result<()> {
        let mut dw = BufWriter::with_capacity(1 << 20, std::fs::File::create(&data_tmp)?);
        let mut iw = BufWriter::with_capacity(256 * 1024, std::fs::File::create(&index_tmp)?);
        dw.write_all(header)?;
        iw.write_all(header)?;
        let mut scratch = Vec::new();
        for &(hash, loc) in &survivors {
            let rec_len = loc.record_len() as usize;
            let head_len = RECORD_HEAD + loc.path_len as usize;
            if scratch.len() < rec_len {
                scratch.resize(rec_len, 0);
            }
            let buf = &mut scratch[..rec_len];
            if read_all_at(&files.data, buf, loc.offset).is_err()
                || buf[..4] != RECORD_MAGIC.to_le_bytes()
                || buf[4..8] != loc.path_len.to_le_bytes()
                || buf[8..RECORD_HEAD] != loc.key.0
                || zlib_rs::crc32::crc32(0, &buf[head_len..rec_len]) != loc.crc
            {
                skipped_bad += 1;
                continue;
            }
            let new_loc = Loc {
                offset: new_data_len,
                ..loc
            };
            dw.write_all(buf)?;
            iw.write_all(&new_loc.index_record())?;
            new_data_len = new_data_len.saturating_add(rec_len as u64);
            new_index_len = new_index_len.saturating_add(INDEX_RECORD as u64);
            new_map.insert(hash, new_loc);
            new_by_off.insert(new_loc.offset, hash);
        }
        dw.flush()?;
        dw.get_ref().sync_all()?;
        iw.flush()?;
        iw.get_ref().sync_all()?;
        Ok(())
    })();

    if let Err(error) = write_pair {
        cleanup_stray_compact_temps(&files.dir);
        tracing::warn!(%error, "dstorage store: compaction write failed; keeping original store untouched");
        return Ok(files);
    }

    if new_map.len() == before_entries && new_data_len >= before_bytes {
        cleanup_stray_compact_temps(&files.dir);
        return Ok(files);
    }

    let meta_len = store.meta.write_tmp(&files.dir, header, Some(cur_epoch)).unwrap_or(0);
    let commit = CommitMarker {
        data_len: new_data_len,
        index_len: new_index_len,
        meta_len,
    };
    if let Err(error) = commit.write_to_dir(&files.dir) {
        cleanup_stray_compact_temps(&files.dir);
        tracing::warn!(%error, "dstorage store: failed to write compact.commit; keeping original store untouched");
        return Ok(files);
    }

    // Close live handles cleanly before replacing them on Windows.
    let dir = files.dir;
    let file_header = files.header;
    let room = files.room;
    let last_rewrite = files.last_rewrite;
    let head_buf = files.head_buf;
    let old_head = files.head;
    let old_data_len = files.data_len;
    let old_index_end = files.index_end;
    let old_by_off = files.by_off;
    let old_cleared_until = files.cleared_until;
    #[cfg(test)]
    let (old_bad, old_torn) = (files.bad_records, files.torn_index_bytes);
    drop(files.data);
    drop(files.index);

    let data_live = dir.join("data.bin");
    let index_live = dir.join("index.bin");
    if let Err(error) = std::fs::rename(&data_tmp, &data_live) {
        cleanup_stray_compact_temps(&dir);
        tracing::warn!(%error, "dstorage store: data.tmp rename failed; keeping original store untouched");
        return Ok(Files {
            dir,
            header: file_header,
            data: open_file(&data_live)?,
            index: Some(open_file(&index_live)?),
            head: old_head,
            data_len: old_data_len,
            index_end: old_index_end,
            by_off: old_by_off,
            room,
            cleared_until: old_cleared_until,
            last_rewrite,
            head_buf,
            #[cfg(test)]
            bad_records: old_bad,
            #[cfg(test)]
            torn_index_bytes: old_torn,
        });
    }
    // Past this point `data.bin` is compacted: keep `compact.commit` + `index.tmp` on error
    // so the next startup finishes the rename rather than serving mismatched files.
    std::fs::rename(&index_tmp, &index_live)?;
    if meta_len > 0 {
        let _ = std::fs::rename(&meta_tmp, dir.join(META_FILE));
    }
    let _ = std::fs::remove_file(dir.join(COMMIT_FILE));
    store.meta.apply_compaction_aging(cur_epoch);

    let new_files = Files {
        dir,
        header: file_header,
        data: open_file(&data_live)?,
        index: Some(open_file(&index_live)?),
        head: new_data_len,
        data_len: new_data_len,
        index_end: new_index_len,
        by_off: new_by_off,
        room,
        cleared_until: 0,
        last_rewrite,
        head_buf,
        #[cfg(test)]
        bad_records: 0,
        #[cfg(test)]
        torn_index_bytes: 0,
    };
    *map = new_map;
    tracing::info!(
        dir = %new_files.dir.display(),
        before_entries,
        after_entries = map.len(),
        before_mb = before_bytes >> 20,
        after_mb = new_data_len >> 20,
        target_mb = target >> 20,
        skipped_bad,
        "dstorage store: compacted atomically at startup"
    );
    Ok(new_files)
}

/// Where a store that only grows writes next: past all its entries. The last
/// record is not always the furthest one: a store that wrapped before, or
/// whose cap was raised since, would be written over from the middle.
fn grow_from_the_end(files: &mut Files) {
    files.head = files.data_len;
    files.cleared_until = 0;
}

/// Entries, MB of data, and whether more is stored.
pub(super) fn size() -> (u64, u64, bool) {
    (ENTRIES.load(Relaxed), DATA_END.load(Relaxed) >> 20, STATE.load(Relaxed) == READY && WRITING.load(Relaxed))
}

/// Writes `index.bin` anew with live entries: aside to `index.tmp`, then
/// renamed over `index.bin` so older runs never see an unbounded index file.
fn rewrite_index(store: &Store, files: &mut Files) -> std::io::Result<()> {
    let mut bytes = header().to_vec();
    for loc in store.index.read().unwrap_or_else(|e| e.into_inner()).values() {
        bytes.extend_from_slice(&loc.index_record());
    }
    let tmp = files.dir.join("index.tmp");
    let written = std::fs::File::create(&tmp).and_then(|mut f| {
        std::io::Write::write_all(&mut f, &bytes)?;
        f.sync_all()
    });
    drop(files.index.take());
    let renamed = written.and_then(|()| std::fs::rename(&tmp, files.dir.join("index.bin")));
    let index = open_file(&files.dir.join("index.bin"))?;
    if renamed.is_ok() {
        files.index_end = bytes.len() as u64;
    }
    files.index = Some(index);
    renamed
}

/// The writer: drains queued entries in small batches and yields during hot
/// gameplay frames once the ring buffer is full so disk writes never stall reads.
struct HotFillStormThrottle {
    win_start: Instant,
    win_bytes: u64,
    sec_start: Instant,
    sec_entries: u32,
    sec_bytes: u64,
}

impl HotFillStormThrottle {
    const STORM_5S_THRESHOLD: u64 = 300 * (1 << 20);
    const MAX_ENTRIES_PER_SEC: u32 = 16;
    const MAX_BYTES_PER_SEC: u64 = 4 * (1 << 20);

    fn new(now: Instant) -> Self {
        Self {
            win_start: now,
            win_bytes: 0,
            sec_start: now,
            sec_entries: 0,
            sec_bytes: 0,
        }
    }

    fn allow_write(&mut self, now: Instant, bytes: u64) -> bool {
        if now.duration_since(self.win_start) >= Duration::from_secs(5) {
            self.win_start = now;
            self.win_bytes = 0;
        }
        self.win_bytes = self.win_bytes.saturating_add(bytes);
        if self.win_bytes <= Self::STORM_5S_THRESHOLD {
            return true;
        }
        if now.duration_since(self.sec_start) >= Duration::from_secs(1) {
            self.sec_start = now;
            self.sec_entries = 0;
            self.sec_bytes = 0;
        }
        if self.sec_entries >= Self::MAX_ENTRIES_PER_SEC
            || self.sec_bytes.saturating_add(bytes) > Self::MAX_BYTES_PER_SEC
        {
            return false;
        }
        self.sec_entries += 1;
        self.sec_bytes = self.sec_bytes.saturating_add(bytes);
        true
    }
}

fn write(store: &Store, mut files: Files) {
    let mut batch: Vec<Entry> = Vec::with_capacity(16);
    let mut storm = HotFillStormThrottle::new(Instant::now());
    let mut last_meta_flush = Instant::now();
    loop {
        batch.clear();
        {
            let mut queue = store.queue.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if let Some(entry) = queue.pop_front() {
                    batch.push(entry);
                    let mut bytes = batch[0].bytes.0.len();
                    while batch.len() < 16 && bytes < (4 << 20) {
                        let Some(next) = queue.pop_front() else { break };
                        bytes += next.bytes.0.len();
                        batch.push(next);
                    }
                    break;
                }
                if !WRITING.load(Acquire) {
                    if store.meta.is_dirty() {
                        let _ = store.meta.save_to_dir(&files.dir, &files.header);
                    }
                    return;
                }
                let (next_q, timeout) = store
                    .wake
                    .wait_timeout(queue, META_FLUSH_INTERVAL)
                    .unwrap_or_else(|e| e.into_inner());
                queue = next_q;
                if timeout.timed_out()
                    && queue.is_empty()
                    && store.meta.is_dirty()
                    && last_meta_flush.elapsed() >= META_FLUSH_INTERVAL
                {
                    drop(queue);
                    if let Err(error) = store.meta.save_to_dir(&files.dir, &files.header) {
                        tracing::debug!(%error, "dstorage store: periodic SR-S3-FIFO metadata flush failed");
                    }
                    last_meta_flush = Instant::now();
                    queue = store.queue.lock().unwrap_or_else(|e| e.into_inner());
                }
            }
        }
        if throttle_on()
            && files.data_len >= store.cap
            && larp_gpu::frame::last_frame_us() >= HOT_FRAME_US
        {
            std::thread::sleep(Duration::from_millis(2));
        }
        let is_hot_fill = HOT_MANIFEST.get().is_some();
        let mode = if is_hot_fill {
            WriteMode::GrowOnly
        } else {
            write_mode()
        };
        for entry in &batch {
            if is_hot_fill && !storm.allow_write(Instant::now(), entry.bytes.0.len() as u64) {
                continue;
            }
            if let Err(error) = write_one_with(store, &mut files, entry, mode) {
                tracing::warn!(%error, "dstorage store: a write failed; nothing more is stored in this run");
                stop_writing_with(store, &WRITING);
                if store.meta.is_dirty() {
                    let _ = store.meta.save_to_dir(&files.dir, &files.header);
                }
                return;
            }
            if check_and_lock_hot_hash(store, ENTRIES.load(Relaxed), files.data_len) {
                if store.meta.is_dirty() {
                    let _ = store.meta.save_to_dir(&files.dir, &files.header);
                }
                return;
            }
            if !WRITING.load(Acquire) {
                if store.meta.is_dirty() {
                    let _ = store.meta.save_to_dir(&files.dir, &files.header);
                }
                return;
            }
        }
        if store.meta.is_dirty() && last_meta_flush.elapsed() >= META_FLUSH_INTERVAL {
            if let Err(error) = store.meta.save_to_dir(&files.dir, &files.header) {
                tracing::debug!(%error, "dstorage store: periodic SR-S3-FIFO metadata flush failed");
            }
            last_meta_flush = Instant::now();
        }
    }
}

#[cfg(test)]
fn write_one(store: &Store, files: &mut Files, entry: &Entry) -> std::io::Result<()> {
    write_one_with(store, files, entry, WriteMode::Always)
}

/// Stores one entry not already stored: writes at `files.head` or wraps back
/// to `HEADER` past `store.cap`, evicting in hysteresis windows on full stores
/// to eliminate per-record `index.write()` lock contention. In [`WriteMode::GrowOnly`],
/// hitting `store.cap` switches cleanly to read-only without evicting or wrapping.
fn write_one_with(
    store: &Store,
    files: &mut Files,
    entry: &Entry,
    mode: WriteMode,
) -> std::io::Result<()> {
    let hash = entry.key.hash();
    if store.index.read().unwrap_or_else(|e| e.into_inner()).contains_key(&hash) {
        DUPLICATES.fetch_add(1, Relaxed);
        return Ok(());
    }
    let bytes = &entry.bytes.0;
    let mut loc = Loc {
        key: entry.key,
        offset: 0,
        path_len: entry.path.len() as u32,
        len: bytes.len() as u32,
        crc: zlib_rs::crc32::crc32(0, bytes),
    };
    let len = loc.record_len();
    if HEADER + len > store.cap {
        OVER_CAP.fetch_add(1, Relaxed);
        return Ok(());
    }
    let write_cap = session_write_cap_bytes();
    if mode == WriteMode::Always
        && write_cap > 0
        && SESSION_WRITTEN_BYTES.load(Relaxed).saturating_add(len) > write_cap
    {
        stop_writing_with(store, &WRITING);
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            tracing::info!(
                written_mb = SESSION_WRITTEN_BYTES.load(Relaxed) >> 20,
                cap_gb = write_cap >> 30,
                "dstorage store: reached per-session write limit; switched to read-only (SSD protection)"
            );
        });
        return Ok(());
    }
    let turn = files.head + len > store.cap;
    if turn && mode == WriteMode::GrowOnly {
        stop_writing_with(store, &WRITING);
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            tracing::info!(
                mb = files.data_len >> 20,
                cap_gb = store.cap >> 30,
                "dstorage store: reached cap in grow_only mode; switched to read-only (zero evictions, zero disk writes)"
            );
        });
        return Ok(());
    }
    loc.offset = if turn { HEADER } else { files.head };
    let end = loc.offset + len;
    if end > files.data_len && !files.room() {
        NO_ROOM.fetch_add(1, Relaxed);
        return Ok(());
    }
    if turn {
        files.cleared_until = 0;
    }
    let window = hysteresis_window(store.cap);
    let need_evict = end > files.cleared_until;
    if need_evict {
        let evict_end = if window > 0 && files.data_len >= store.cap {
            end.max(loc.offset.saturating_add(window)).min(store.cap)
        } else {
            end
        };
        let mut index = store.index.write().unwrap_or_else(|e| e.into_inner());
        evict(&mut index, &mut files.by_off, loc.offset, evict_end);
        ENTRIES.store(index.len() as u64, Relaxed);
        files.cleared_until = evict_end;
    }
    if turn {
        TURNS.fetch_add(1, Relaxed);
        let should_rewrite = window == 0
            || files.last_rewrite.is_none_or(|t| t.elapsed() >= REWRITE_MIN_INTERVAL);
        if should_rewrite {
            if let Err(error) = rewrite_index(store, files) {
                tracing::debug!(%error, "dstorage store: the index was not written anew; it is replayed whole next start");
            } else {
                files.last_rewrite = Some(Instant::now());
            }
        }
    }
    let Some(index_file) = &files.index else {
        return Err(std::io::ErrorKind::NotFound.into());
    };
    files.head_buf.clear();
    files.head_buf.reserve(RECORD_HEAD + entry.path.len());
    files.head_buf.extend_from_slice(&RECORD_MAGIC.to_le_bytes());
    files.head_buf.extend_from_slice(&loc.path_len.to_le_bytes());
    files.head_buf.extend_from_slice(&entry.key.0);
    files.head_buf.extend_from_slice(entry.path.as_bytes());
    write_all_at(&files.data, &files.head_buf, loc.offset)?;
    write_all_at(&files.data, bytes, loc.offset + files.head_buf.len() as u64)?;
    write_all_at(index_file, &loc.index_record(), files.index_end)?;
    SESSION_WRITTEN_BYTES.fetch_add(len, Relaxed);
    files.head = end;
    files.data_len = files.data_len.max(end);
    files.index_end += INDEX_RECORD as u64;
    files.by_off.insert(loc.offset, hash);
    let entries = {
        let mut index = store.index.write().unwrap_or_else(|e| e.into_inner());
        index.insert(hash, loc);
        index.len()
    };
    store.meta.record_insert(hash);
    STORED.fetch_add(1, Relaxed);
    STORED_BYTES.fetch_add(u64::from(loc.len), Relaxed);
    ENTRIES.store(entries as u64, Relaxed);
    DATA_END.store(files.data_len, Relaxed);
    Ok(())
}

/// A file the title opened, as the store tells it apart: its path as the
/// title gave it (lower case), its size and its modification time.
pub(crate) struct FileId {
    path: Box<str>,
    path_hash: u64,
    hot_file_hash: [u8; 32],
    size: u64,
    time: u64,
}

impl FileId {
    /// A number for its path ([`super::work`]).
    pub(super) fn path_number(&self) -> u64 {
        self.path_hash
    }

    #[inline]
    pub(crate) fn path_len_u16(&self) -> u16 {
        self.path.len().min(u16::MAX as usize) as u16
    }

    #[inline]
    pub(crate) fn hot_key(&self, request: &Request) -> u128 {
        super::hot_hash::compute_hot_key(&self.hot_file_hash, request)
    }

    pub(crate) fn of(path: &str, file: &std::fs::File) -> Option<FileId> {
        let meta = file.metadata().ok()?;
        let root = crate::modules::files::drive_root('G');
        Some(Self::from_parts(path, meta.file_size(), meta.last_write_time(), root.as_deref()))
    }

    pub(crate) fn from_parts(
        raw_path: &str,
        size: u64,
        time: u64,
        install_root: Option<&str>,
    ) -> FileId {
        let path: Box<str> = raw_path.to_lowercase().into();
        let (hot_file_hash, _) = super::hot_hash::file_prefix_hash(raw_path, install_root, size);
        FileId {
            path_hash: fnv(path.as_bytes()),
            path,
            hot_file_hash,
            size,
            time,
        }
    }

    #[cfg(test)]
    pub(crate) fn from_parts_for_test(
        raw_path: &str,
        size: u64,
        time: u64,
        install_root: Option<&str>,
    ) -> FileId {
        Self::from_parts(raw_path, size, time, install_root)
    }
}

#[cfg(test)]
pub(crate) fn local_key_bytes_for_test(file: &FileId, request: &Request) -> [u8; KEY] {
    Key::of(file, request).0
}

fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
}

/// What decides a request's decoded bytes.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct Key([u8; KEY]);

impl Key {
    pub(super) fn of(file: &FileId, request: &Request) -> Key {
        let mut key = [0u8; KEY];
        let decoding = request.options & (ZLIB | BCPACK);
        let intermediate = if decoding & ZLIB != 0 && decoding & BCPACK != 0 {
            request.intermediate_size
        } else {
            0
        };
        let words = [file.path_hash, file.size, file.time, request.offset];
        for (i, w) in words.iter().enumerate() {
            key[i * 8..i * 8 + 8].copy_from_slice(&w.to_le_bytes());
        }
        let small = [request.source_size, intermediate, request.destination_size, decoding as u32];
        for (i, w) in small.iter().enumerate() {
            key[32 + i * 4..36 + i * 4].copy_from_slice(&w.to_le_bytes());
        }
        Key(key)
    }

    fn hash(&self) -> u64 {
        fnv(&self.0)
    }
}

/// A request the store could serve or keep.
pub(crate) struct Wanted<'a> {
    key: Key,
    hot_key: Option<u128>,
    file: &'a FileId,
    dynamic_again: bool,
}

/// The store's interest in a request: a BCPack request (with or without
/// zlib) or a plain-zlib request >= 16 KiB from a file the store can tell apart.
pub(crate) fn wanted<'a>(
    request: &Request,
    file: Option<&'a FileId>,
    hot_key: Option<u128>,
) -> Option<Wanted<'a>> {
    if super::hot_hash::is_capture_mode() || !RUNTIME_ENABLED.load(Acquire) {
        return None;
    }
    let hot_mode = HOT_MANIFEST.get().is_some();
    let bcpack = request.options & BCPACK != 0;
    let plain_zlib = !bcpack
        && request.options & ZLIB != 0
        && request.destination_size >= ZLIB_STORE_MIN_BYTES
        && (hot_mode || store_zlib_enabled());
    if !bcpack && !plain_zlib {
        return None;
    }
    match STATE.load(Relaxed) {
        LOADING | READY => {}
        _ => return None,
    }
    if request.options & MEMORY_SOURCE != 0 {
        MEMORY.fetch_add(1, Relaxed);
        return None;
    }
    let Some(file) = file else {
        UNKNOWN_FILE.fetch_add(1, Relaxed);
        return None;
    };
    let dynamic_again = store_dynamic_again_enabled()
        && HOT_MANIFEST.get().is_some()
        && super::work::seen_again_recently(request);
    Some(Wanted {
        key: Key::of(file, request),
        hot_key,
        file,
        dynamic_again,
    })
}

thread_local! {
    static RECORD_SCRATCH: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn take_record_scratch(len: usize) -> Vec<u8> {
    let mut record = RECORD_SCRATCH
        .try_with(|cell| cell.try_borrow_mut().map(|mut b| std::mem::take(&mut *b)).unwrap_or_default())
        .unwrap_or_default();
    if record.len() < len {
        if len <= MAX_RETAINED_RECORD && record.capacity() < len {
            let target = len.next_power_of_two().min(MAX_RETAINED_RECORD);
            let extra = target - record.len();
            record.reserve_exact(extra);
        }
        record.resize(len, 0);
    }
    record
}

/// A stored result read back: the data record, the decoded bytes at its end.
pub(crate) struct Stored {
    record: Vec<u8>,
    start: usize,
    end: usize,
}

impl Stored {
    pub(crate) fn bytes(&self) -> &[u8] {
        &self.record[self.start..self.end]
    }
}

impl Drop for Stored {
    fn drop(&mut self) {
        let mut buf = std::mem::take(&mut self.record);
        if buf.capacity() > MAX_RETAINED_RECORD {
            buf.clear();
            buf.shrink_to(MAX_RETAINED_RECORD);
        }
        let _ = RECORD_SCRATCH.try_with(|cell| {
            if let Ok(mut slot) = cell.try_borrow_mut()
                && (slot.is_empty() || slot.capacity() < buf.capacity())
            {
                *slot = buf;
            }
        });
    }
}

/// Why a stored result was not served: this thread has no handle on the
/// data file, or the record did not check (dropped from the index).
enum Unread {
    NoReader,
    Bad,
}

/// Decoded bytes held for the writer; their room in its queue is given
/// back when they are dropped.
pub(crate) struct Kept(Vec<u8>);

impl Drop for Kept {
    fn drop(&mut self) {
        PENDING.fetch_sub(self.0.len() as u64, Relaxed);
    }
}

impl Wanted<'_> {
    /// Where the stored result is, if present (a miss costs no file read).
    pub(crate) fn find(&self) -> Option<Loc> {
        if STATE.load(Relaxed) != READY {
            UNREADY.fetch_add(1, Relaxed);
            return None;
        }
        let store = STORE.get()?;
        let found = store.index.read().unwrap_or_else(|e| e.into_inner()).get(&self.key.hash()).copied();
        if found.is_none() {
            MISSES.fetch_add(1, Relaxed);
        }
        found
    }

    /// Reads and validates the result at `loc`.
    pub(crate) fn fetch(&self, loc: Loc) -> Option<Stored> {
        let store = STORE.get()?;
        self.counted(store, loc, self.read(store, loc))
    }

    /// Reads the result at `loc` directly into `out`, verifying its CRC in place.
    pub(crate) fn fetch_into(&self, loc: Loc, out: &mut [u8]) -> Option<usize> {
        let store = STORE.get()?;
        self.counted(store, loc, self.read_into(store, loc, out))
    }

    fn counted<T>(&self, store: &Store, loc: Loc, read: Result<T, Unread>) -> Option<T> {
        match read {
            Ok(t) => {
                store.meta.record_hit(self.key.hash());
                HITS.fetch_add(1, Relaxed);
                HIT_BYTES.fetch_add(u64::from(loc.len), Relaxed);
                Some(t)
            }
            Err(Unread::NoReader) => {
                UNREADY.fetch_add(1, Relaxed);
                None
            }
            Err(Unread::Bad) => {
                BAD.fetch_add(1, Relaxed);
                let hash = self.key.hash();
                let mut index = store.index.write().unwrap_or_else(|e| e.into_inner());
                if index.get(&hash) == Some(&loc) {
                    index.remove(&hash);
                }
                None
            }
        }
    }

    /// Runs `f` with this thread's handle on `store.data`.
    fn with_reader<T>(store: &Store, f: impl FnOnce(&std::fs::File) -> T) -> Option<T> {
        thread_local! {
            static READER: std::cell::RefCell<Option<(PathBuf, std::fs::File)>> = const { std::cell::RefCell::new(None) };
        }
        READER.with_borrow_mut(|reader| {
            if reader.as_ref().is_none_or(|(path, _)| *path != store.data) {
                *reader = OpenOptions::new()
                    .read(true)
                    .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                    .open(&store.data)
                    .ok()
                    .map(|file| (store.data.clone(), file));
            }
            reader.as_ref().map(|(_, file)| f(file))
        })
    }

    /// Verifies record header bytes (magic, path length, key, path).
    fn head_is_mine(&self, head: &[u8], loc: Loc) -> bool {
        head.len() == RECORD_HEAD + loc.path_len as usize
            && head[..4] == RECORD_MAGIC.to_le_bytes()
            && head[4..8] == loc.path_len.to_le_bytes()
            && head[8..RECORD_HEAD] == self.key.0
            && head[RECORD_HEAD..] == *self.file.path.as_bytes()
    }

    /// Reads and checks the record at `loc` using retained thread-local scratch.
    fn read(&self, store: &Store, loc: Loc) -> Result<Stored, Unread> {
        let len = loc.record_len() as usize;
        let start = RECORD_HEAD + loc.path_len as usize;
        let mut stored = Stored {
            record: take_record_scratch(len),
            start,
            end: len,
        };
        let record = &mut stored.record[..len];
        let read = Self::with_reader(store, |f| read_all_at(f, record, loc.offset).is_ok()).ok_or(Unread::NoReader)?;
        let ok = read && self.head_is_mine(&record[..start], loc) && zlib_rs::crc32::crc32(0, &record[start..]) == loc.crc;
        if ok { Ok(stored) } else { Err(Unread::Bad) }
    }

    /// Reads record `loc` decoded bytes directly into `out` and verifies header + CRC.
    fn read_into(&self, store: &Store, loc: Loc, out: &mut [u8]) -> Result<usize, Unread> {
        let n = loc.len as usize;
        let out = out.get_mut(..n).ok_or(Unread::NoReader)?;
        let head_len = RECORD_HEAD + loc.path_len as usize;
        let mut stack_head = [0u8; 320];
        let mut heap_head = Vec::new();
        let head: &mut [u8] = if head_len <= stack_head.len() {
            &mut stack_head[..head_len]
        } else {
            heap_head.resize(head_len, 0);
            &mut heap_head
        };
        let body = loc.offset + head_len as u64;
        let read = Self::with_reader(store, |f| {
            read_all_at(f, head, loc.offset).is_ok() && read_all_at(f, out, body).is_ok()
        })
        .ok_or(Unread::NoReader)?;
        let ok = read && self.head_is_mine(head, loc) && zlib_rs::crc32::crc32(0, out) == loc.crc;
        if ok { Ok(n) } else { Err(Unread::Bad) }
    }

    #[inline]
    pub(crate) fn wants_write(&self) -> bool {
        let under_cap = dstorage_evict_on()
            || STORE
                .get()
                .is_some_and(|s| DATA_END.load(Relaxed) < s.cap.saturating_mul(98) / 100);
        should_admit_hot_write_with(
            self.hot_key,
            HOT_MANIFEST.get(),
            WRITING.load(Acquire),
            STORE_LOCKED_READ_ONLY.load(Acquire),
            RUNTIME_ENABLED.load(Acquire),
            self.dynamic_again,
            under_cap,
        ) && STATE.load(Acquire) != FAILED
    }

    /// A copy of `bytes` for the writer, if admissible and its queue has room.
    pub(crate) fn keep(&self, bytes: &[u8]) -> Option<Kept> {
        if !self.wants_write() {
            return None;
        }
        let n = bytes.len() as u64;
        if PENDING.fetch_add(n, Relaxed) + n > QUEUE_BYTES {
            PENDING.fetch_sub(n, Relaxed);
            DROPPED.fetch_add(1, Relaxed);
            return None;
        }
        Some(Kept(bytes.to_vec()))
    }

    /// Hands a request's decoded bytes (its decode and destination done) to
    /// the writer.
    pub(crate) fn put(self, bytes: Kept) {
        let Some(store) = STORE.get() else { return };
        let entry = Entry {
            key: self.key,
            path: self.file.path.clone(),
            bytes,
        };
        let _ = enqueue_entry(store, &WRITING, entry);
    }

    /// The check's result: the stored bytes against a decode of the same
    /// request (`None`: the decode failed). The first mismatches are said.
    pub(crate) fn checked(&self, request: &Request, stored: &[u8], decoded: Option<&[u8]>) {
        CHECKED.fetch_add(1, Relaxed);
        if decoded == Some(stored) {
            return;
        }
        let n = DIFFERENT.fetch_add(1, Relaxed) + 1;
        if n <= 8 || n.is_power_of_two() {
            let first = decoded.map(|d| d.iter().zip(stored).position(|(a, b)| a != b));
            tracing::warn!(
                mismatches = n,
                path = &*self.file.path,
                offset = request.offset,
                source_size = request.source_size,
                destination_size = request.destination_size,
                options = format_args!("{:#x}", request.options),
                stored = stored.len(),
                decoded = ?decoded.map(<[u8]>::len),
                first_difference = ?first,
                "dstorage store: a stored result differs from its decode"
            );
        }
    }
}

/// The store's line of the diagnostics report.
#[cfg(feature = "diagnostics")]
pub(crate) fn report() {
    let take = |a: &AtomicU64| a.swap(0, Relaxed);
    let state = match STATE.load(Relaxed) {
        OFF => "off",
        LOADING => "being read",
        READY if !WRITING.load(Relaxed) => "on, not writing",
        READY => "on",
        _ => "failed",
    };
    let mb = |b: u64| b as f64 / 1e6;
    tracing::debug!(
        "dstorage store ({state}): BCPack requests served {} ({:.1} MB), not found {}, bad entries {}, \
         not looked up: memory source {}, store not read yet {}, file not known {}; stored {} ({:.1} MB), \
         already stored {}, not stored: writer's queue full {}, larger than the store {}, drive under 20 GB \
         free {}; written over {} (turns to the start {}); in the store {} entries, {:.2} GB of data; checked {}, \
         different {}",
        take(&HITS),
        mb(take(&HIT_BYTES)),
        take(&MISSES),
        take(&BAD),
        take(&MEMORY),
        take(&UNREADY),
        take(&UNKNOWN_FILE),
        take(&STORED),
        mb(take(&STORED_BYTES)),
        take(&DUPLICATES),
        take(&DROPPED),
        take(&OVER_CAP),
        take(&NO_ROOM),
        take(&EVICTED),
        take(&TURNS),
        ENTRIES.load(Relaxed),
        DATA_END.load(Relaxed) as f64 / 1e9,
        take(&CHECKED),
        take(&DIFFERENT),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn u64_hasher_index_map_roundtrip() {
        let mut map = IndexMap::default();
        let loc = Loc {
            key: Key([0; KEY]),
            offset: 48,
            path_len: 10,
            len: 64,
            crc: 0x1234_5678,
        };
        let k1 = fnv(b"alpha");
        let k2 = fnv(b"beta");
        map.insert(k1, loc);
        assert_eq!(map.get(&k1).copied().map(|l| l.offset), Some(48));
        assert!(!map.contains_key(&k2));
    }

    #[test]
    fn record_scratch_reuses_buffer_and_caps_at_four_mib() {
        RECORD_SCRATCH.with(|c| c.borrow_mut().clear());
        {
            let s = Stored {
                record: take_record_scratch(1024),
                start: 16,
                end: 1024,
            };
            assert_eq!(s.bytes().len(), 1008);
        }
        let retained_cap = RECORD_SCRATCH.with(|c| c.borrow().capacity());
        assert!((1024..=MAX_RETAINED_RECORD).contains(&retained_cap));

        // Oversized read (> 4 MiB) is shrunk back down to MAX_RETAINED_RECORD on drop.
        {
            let big = MAX_RETAINED_RECORD + (2 << 20);
            let s = Stored {
                record: take_record_scratch(big),
                start: 16,
                end: big,
            };
            assert!(s.record.capacity() >= big);
        }
        let after_spike_cap = RECORD_SCRATCH.with(|c| c.borrow().capacity());
        assert!(after_spike_cap <= MAX_RETAINED_RECORD);
    }

    #[test]
    fn dynamic_again_admits_repeat_non_manifest_chunk_until_cap() {
        let (raw, _) = super::super::hot_hash::encode_manifest(&[0x1111u128], 64 << 20, 4096);
        let manifest = super::super::hot_hash::decode_manifest(&raw, PathBuf::from("test.bin")).unwrap();
        let miss = Some(0x9999u128);
        // 1st inflate (dynamic_again=false): non-manifest chunk is rejected.
        assert!(!should_admit_hot_write_with(
            miss,
            Some(&manifest),
            true,
            false,
            true,
            false,
            true,
        ));
        // 2nd inflate (dynamic_again=true) while under cap: admitted.
        assert!(should_admit_hot_write_with(
            miss,
            Some(&manifest),
            true,
            false,
            true,
            true,
            true,
        ));
        // 2nd inflate once cap is reached (under_cap=false): rejected.
        assert!(!should_admit_hot_write_with(
            miss,
            Some(&manifest),
            true,
            false,
            true,
            true,
            false,
        ));
    }

    fn store_in(dir: &Path, cap: u64) -> Store {
        Store {
            data: dir.join("data.bin"),
            cap,
            index: RwLock::new(IndexMap::default()),
            meta: SrS3FifoMeta::new(),
            queue: Mutex::new(VecDeque::new()),
            wake: Condvar::new(),
        }
    }

    fn test_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("larp-store-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn test_file() -> FileId {
        FileId::from_parts("x:\\pack\\one.rpf", 1 << 20, 7, None)
    }

    fn test_request(offset: u64, size: u32) -> Request {
        Request {
            options: ZLIB | (7 << 1),
            destination: std::ptr::null_mut(),
            _page_offset: 0,
            destination_size: size,
            source: std::ptr::null(),
            offset,
            source_size: 100,
            intermediate_size: 200,
            tag: 0,
            name: std::ptr::null(),
        }
    }

    fn test_bytes(seed: u64, n: usize) -> Vec<u8> {
        (0..n).map(|i| (i as u64).wrapping_mul(seed | 1).wrapping_add(seed >> 3) as u8).collect()
    }

    fn put_entry(store: &Store, files: &mut Files, file: &FileId, offset: u64, data: &[u8]) {
        PENDING.fetch_add(data.len() as u64, Relaxed);
        let entry = Entry {
            key: Key::of(file, &test_request(offset, data.len() as u32)),
            path: file.path.clone(),
            bytes: Kept(data.to_vec()),
        };
        write_one(store, files, &entry).unwrap();
    }

    fn get_entry(store: &Store, file: &FileId, offset: u64, n: u32) -> Option<Vec<u8>> {
        let wanted = Wanted { key: Key::of(file, &test_request(offset, n)), hot_key: None, file, dynamic_again: false };
        let loc = store.index.read().unwrap().get(&wanted.key.hash()).copied()?;
        let copied = wanted.read(store, loc).ok().map(|s| s.bytes().to_vec());
        let mut direct = vec![0xee; loc.decoded_len() + 3];
        let into = wanted.read_into(store, loc, &mut direct).ok().map(|n| direct[..n].to_vec());
        assert_eq!(copied, into, "the direct read gives the copy's bytes");
        assert!(direct[loc.decoded_len()..].iter().all(|&b| b == 0xee), "nothing past the entry");
        copied
    }

    fn reopen(dir: &Path, cap: u64) -> (Store, Files) {
        let store = store_in(dir, cap);
        let files = load(&store, dir).unwrap();
        (store, files)
    }

    #[test]
    fn results_come_back_across_runs_and_damage_is_a_miss() {
        let dir = test_dir("round");
        let f = test_file();
        let (a, b) = (test_bytes(3, 3000), test_bytes(5, 2000));
        {
            let (store, mut files) = reopen(&dir, 1 << 20);
            put_entry(&store, &mut files, &f, 0, &a);
            put_entry(&store, &mut files, &f, 4096, &b);
            assert_eq!(get_entry(&store, &f, 0, 3000), Some(a.clone()));
            assert_eq!(get_entry(&store, &f, 4096, 2000), Some(b.clone()));
            assert_eq!(get_entry(&store, &f, 8192, 2000), None, "never stored");
        }
        let (store, files) = reopen(&dir, 1 << 20);
        assert_eq!(store.index.read().unwrap().len(), 2);
        assert_eq!(get_entry(&store, &f, 0, 3000), Some(a.clone()));
        let newer = FileId { time: 8, ..test_file() };
        assert_eq!(get_entry(&store, &newer, 0, 3000), None);
        let at = store.index.read().unwrap().values().find(|l| l.len == 2000).unwrap().offset;
        write_all_at(&files.data, &[0xff], at + RECORD_HEAD as u64 + f.path.len() as u64 + 10).unwrap();
        assert_eq!(get_entry(&store, &f, 4096, 2000), None);
        drop((store, files));
        let index = std::fs::OpenOptions::new().write(true).open(dir.join("index.bin")).unwrap();
        write_all_at(&index, &[0x55], HEADER + 3).unwrap();
        write_all_at(&index, &[1, 2, 3], HEADER + 2 * INDEX_RECORD as u64).unwrap();
        drop(index);
        let (store, files) = reopen(&dir, 1 << 20);
        assert_eq!(store.index.read().unwrap().len(), 1);
        assert_eq!(files.index_end, HEADER + 2 * INDEX_RECORD as u64);
        assert_eq!(get_entry(&store, &f, 0, 3000), None);
        drop((store, files));
        std::fs::write(dir.join("index.bin"), b"junk").unwrap();
        let (store, mut files) = reopen(&dir, 1 << 20);
        assert!(store.index.read().unwrap().is_empty());
        put_entry(&store, &mut files, &f, 0, &a);
        assert_eq!(get_entry(&store, &f, 0, 3000), Some(a));
        drop((store, files));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn writing_round_lets_go_of_what_it_overwrites() {
        let dir = test_dir("round-cap");
        let f = test_file();
        let n = 1000usize;
        let record = (RECORD_HEAD + f.path.len() + n) as u64;
        let cap = HEADER + 3 * record + 10;
        let data: Vec<Vec<u8>> = (0..6).map(|i| test_bytes(i + 11, n)).collect();
        {
            let (store, mut files) = reopen(&dir, cap);
            for (i, d) in data.iter().enumerate().take(4) {
                put_entry(&store, &mut files, &f, i as u64 * 4096, d);
            }
            assert_eq!(files.head, HEADER + record);
            assert_eq!(get_entry(&store, &f, 0, n as u32), None);
            for i in 1..4 {
                assert_eq!(get_entry(&store, &f, i * 4096, n as u32).as_ref(), Some(&data[i as usize]));
            }
            assert!(files.data_len <= cap);
            assert_eq!(files.index_end, HEADER + 3 * INDEX_RECORD as u64);
        }
        let (store, mut files) = reopen(&dir, cap);
        assert_eq!(store.index.read().unwrap().len(), 3);
        assert_eq!(files.head, HEADER + record);
        put_entry(&store, &mut files, &f, 4 * 4096, &data[4]);
        assert_eq!(get_entry(&store, &f, 4096, n as u32), None);
        assert_eq!(get_entry(&store, &f, 4 * 4096, n as u32).as_ref(), Some(&data[4]));
        drop((store, files));
        let (store, files) = reopen(&dir, HEADER + 2 * record + 10);
        assert_eq!(store.index.read().unwrap().len(), 2);
        assert!(files.data_len <= HEADER + 2 * record);
        drop((store, files));
        let (store, mut files) = reopen(&dir, HEADER + record - 1);
        put_entry(&store, &mut files, &f, 9 * 4096, &data[5]);
        assert_eq!(get_entry(&store, &f, 9 * 4096, n as u32), None);
        drop((store, files));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cache_cap_parsing_honors_disable_values() {
        assert_eq!(parse_cap_bytes(None), Some(DEFAULT_CAP_GB << 30));
        assert_eq!(parse_cap_bytes(Some("")), Some(DEFAULT_CAP_GB << 30));
        assert_eq!(parse_cap_bytes(Some("   ")), Some(DEFAULT_CAP_GB << 30));
        assert_eq!(parse_cap_bytes(Some("invalid")), Some(DEFAULT_CAP_GB << 30));

        for off in ["0", " 0 ", "00", "off", "OFF", " Off ", "false", "False", "no", " NO "] {
            assert_eq!(parse_cap_bytes(Some(off)), None, "{off:?}");
        }

        assert_eq!(parse_cap_bytes(Some("1")), Some(1 << 30));
        assert_eq!(parse_cap_bytes(Some(" 16 ")), Some(16 << 30));
        assert_eq!(parse_cap_bytes(Some("128")), Some(MAX_CAP_GB << 30));
        assert_eq!(parse_cap_bytes(Some("256")), Some(MAX_CAP_GB << 30));
        assert_eq!(parse_cap_bytes(Some("-4")), Some(DEFAULT_CAP_GB << 30));
        assert_eq!(parse_cap_bytes(Some(&u64::MAX.to_string())), Some(MAX_CAP_GB << 30));
    }

    #[test]
    fn evicting_takes_the_overlapping_and_the_stale() {
        let loc = |offset: u64, len: u32| Loc { key: Key([offset as u8; KEY]), offset, path_len: 0, len, crc: 0 };
        let mut map = IndexMap::default();
        let mut by_off = BTreeMap::new();
        for (h, at) in [(1u64, 100u64), (2, 200), (3, 300)] {
            map.insert(h, loc(at, 40));
            by_off.insert(at, h);
        }
        by_off.insert(500, 9);
        evict(&mut map, &mut by_off, 150, 210);
        assert_eq!(map.keys().copied().collect::<Vec<_>>(), [3]);
        evict(&mut map, &mut by_off, 450, 600);
        assert!(!by_off.contains_key(&500) && map.contains_key(&3));
        evict(&mut map, &mut by_off, 0, 300);
        assert!(map.contains_key(&3));
    }

    #[test]
    fn failed_open_drains_queued_entries_and_rejects_late_puts() {
        let store = Store {
            data: PathBuf::from("data.bin"),
            cap: 64 << 20,
            index: RwLock::new(IndexMap::default()),
            meta: SrS3FifoMeta::new(),
            queue: Mutex::new(VecDeque::new()),
            wake: Condvar::new(),
        };
        let state = AtomicU8::new(LOADING);
        let writing = AtomicBool::new(true);
        let mk = |i: u64, n: usize| {
            PENDING.fetch_add(n as u64, Relaxed);
            Entry {
                key: Key([i as u8; KEY]),
                path: Box::from("G:\\data\\stream.rpf"),
                bytes: Kept(vec![0xAB; n]),
            }
        };

        for i in 0..3u64 {
            assert!(enqueue_entry(&store, &writing, mk(i, 4096)));
        }
        assert_eq!(store.queue.lock().unwrap().len(), 3);

        fail_open_with(&store, &state, &writing);
        assert_eq!(state.load(Acquire), FAILED);
        assert!(!writing.load(Acquire));
        assert!(store.queue.lock().unwrap().is_empty());

        assert!(!enqueue_entry(&store, &writing, mk(9, 8192)));
        assert!(store.queue.lock().unwrap().is_empty());
    }

    #[test]
    fn concurrent_enqueue_and_fail_open_never_leaves_orphaned_entries() {
        let store = Store {
            data: PathBuf::from("data.bin"),
            cap: 64 << 20,
            index: RwLock::new(IndexMap::default()),
            meta: SrS3FifoMeta::new(),
            queue: Mutex::new(VecDeque::new()),
            wake: Condvar::new(),
        };
        let state = AtomicU8::new(LOADING);
        let writing = AtomicBool::new(true);

        std::thread::scope(|s| {
            for t in 0..4u64 {
                let store = &store;
                let writing = &writing;
                s.spawn(move || {
                    for i in 0..64u64 {
                        PENDING.fetch_add(512, Relaxed);
                        let entry = Entry {
                            key: Key([((t << 4) ^ i) as u8; KEY]),
                            path: Box::from("G:\\data\\race.rpf"),
                            bytes: Kept(vec![t as u8; 512]),
                        };
                        let _ = enqueue_entry(store, writing, entry);
                    }
                });
            }
            s.spawn(|| {
                std::thread::yield_now();
                fail_open_with(&store, &state, &writing);
            });
        });

        assert_eq!(state.load(Acquire), FAILED);
        assert!(!writing.load(Acquire));
        assert!(store.queue.lock().unwrap().is_empty());
    }

    #[test]
    fn a_wrapped_store_with_a_higher_cap_grows_without_evicting() {
        let dir = test_dir("raised-cap");
        let n = 4096usize;
        let f = test_file();
        let record = Loc {
            key: Key::of(&f, &test_request(0, n as u32)),
            offset: 0,
            path_len: f.path.len() as u32,
            len: n as u32,
            crc: 0,
        }
        .record_len();
        let bytes: Vec<Vec<u8>> = (1..=4).map(|i| test_bytes(i, n)).collect();
        // Room for two: the third is written over the first.
        let (store, mut files) = reopen(&dir, HEADER + 2 * record);
        for (i, d) in bytes[..3].iter().enumerate() {
            put_entry(&store, &mut files, &f, i as u64 * 4096, d);
        }
        assert_eq!(get_entry(&store, &f, 0, n as u32), None);
        drop((store, files));

        let (store, mut files) = reopen(&dir, HEADER + 4 * record);
        assert!(files.head < files.data_len, "the last record is not the furthest");
        grow_from_the_end(&mut files);
        put_entry(&store, &mut files, &f, 3 * 4096, &bytes[3]);
        for i in 1..4 {
            assert_eq!(get_entry(&store, &f, i as u64 * 4096, n as u32).as_deref(), Some(bytes[i].as_slice()));
        }
        drop((store, files));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn grow_only_switches_read_only_at_cap_without_evicting() {
        let dir = std::env::temp_dir().join(format!("larp-store-grow-only-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        let n = 4096;
        let f = test_file();
        let record = Loc {
            key: Key::of(&f, &test_request(0, n as u32)),
            offset: 0,
            path_len: f.path.len() as u32,
            len: n as u32,
            crc: 0,
        }
        .record_len();
        let cap = HEADER + 2 * record;
        let (store, mut files) = reopen(&dir, cap);
        let d0 = vec![0x11u8; n];
        let d1 = vec![0x22u8; n];
        let d2 = vec![0x33u8; n];

        let mk_entry = |off: u64, data: &[u8]| Entry {
            key: Key::of(&f, &test_request(off, n as u32)),
            path: f.path.clone(),
            bytes: Kept(data.to_vec()),
        };

        let writing = AtomicBool::new(true);
        write_one_with(&store, &mut files, &mk_entry(0, &d0), WriteMode::GrowOnly).unwrap();
        write_one_with(&store, &mut files, &mk_entry(4096, &d1), WriteMode::GrowOnly).unwrap();
        assert_eq!(store.index.read().unwrap().len(), 2);

        // Third record would wrap past cap: GrowOnly must stop writing without evicting d0 or d1.
        let head = files.head;
        assert!(enqueue_entry(&store, &writing, mk_entry(8192, &d2)));
        let popped = store.queue.lock().unwrap().pop_front().unwrap();
        write_one_with(&store, &mut files, &popped, WriteMode::GrowOnly).unwrap();
        assert_eq!(store.index.read().unwrap().len(), 2);
        assert_eq!(files.head, head, "a full store must not wrap");
        assert_eq!(get_entry(&store, &f, 0, n as u32).as_deref(), Some(d0.as_slice()));
        assert_eq!(get_entry(&store, &f, 4096, n as u32).as_deref(), Some(d1.as_slice()));
        assert_eq!(get_entry(&store, &f, 8192, n as u32), None);
        drop((store, files));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_hot_hash_auto_locks_read_only() {
        let dir = test_dir("hot-auto-lock");
        let f = test_file();
        let n = 2048usize;
        let req0 = test_request(0, n as u32);
        let req1 = test_request(4096, n as u32);
        let req_miss = test_request(8192, n as u32);
        let hk0 = f.hot_key(&req0);
        let hk1 = f.hot_key(&req1);
        let hk_miss = f.hot_key(&req_miss);

        let (raw, manifest_hash) = super::super::hot_hash::encode_manifest(&[hk0, hk1], 64 << 20, 8192);
        let manifest = super::super::hot_hash::decode_manifest(&raw, dir.join("hot_hashes.bin")).unwrap();
        let store = store_in(&dir, 64 << 20);
        let mut files = load_with(&store, &dir, header_for(Some(manifest_hash))).unwrap();
        let d0 = test_bytes(1, n);
        let d1 = test_bytes(2, n);
        let d_miss = test_bytes(3, n);

        // Non-manifest entry must be rejected before any write or queue copy.
        assert!(!should_admit_hot_write(Some(hk_miss), Some(&manifest), true, false, true));

        // Write the two manifest entries.
        let mut locked_ro = false;
        let writing = AtomicBool::new(true);
        for (req, data) in [(req0, &d0), (req1, &d1)] {
            let hk = f.hot_key(&req);
            assert!(should_admit_hot_write(Some(hk), Some(&manifest), writing.load(Acquire), locked_ro, true));
            PENDING.fetch_add(data.len() as u64, Relaxed);
            let entry = Entry {
                key: Key::of(&f, &req),
                path: f.path.clone(),
                bytes: Kept(data.to_vec()),
            };
            write_one_with(&store, &mut files, &entry, WriteMode::GrowOnly).unwrap();
            let count = store.index.read().unwrap().len() as u64;
            if should_lock_hot_hash(count, manifest.entry_count, files.data_len, store.cap) {
                stop_writing_with(&store, &writing);
                locked_ro = true;
            }
        }
        assert!(locked_ro, "completing all manifest entries must lock read-only");
        assert!(!writing.load(Acquire));

        let head_before = files.head;
        let data_len_before = files.data_len;
        // Subsequent miss performs zero SSD writes.
        assert!(!should_admit_hot_write(Some(hk_miss), Some(&manifest), writing.load(Acquire), locked_ro, true));
        assert!(!should_admit_hot_write(Some(hk0), Some(&manifest), writing.load(Acquire), locked_ro, true));
        assert_eq!(d_miss.len(), n);
        assert_eq!(files.head, head_before);
        assert_eq!(files.data_len, data_len_before);
        assert_eq!(get_entry(&store, &f, 0, n as u32).as_deref(), Some(d0.as_slice()));
        assert_eq!(get_entry(&store, &f, 4096, n as u32).as_deref(), Some(d1.as_slice()));
        drop((store, files));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_hot_fill_storm_throttle_caps_writes_above_300_mib() {
        let t0 = Instant::now();
        let mut storm = HotFillStormThrottle::new(t0);
        // Under 300 MiB in 5s: writes allowed freely.
        assert!(storm.allow_write(t0, 250 * (1 << 20)));
        assert!(storm.allow_write(t0, 1 << 20));
        // Push over 300 MiB in 5s: enters storm mode and rejects > 4 MiB/s burst.
        assert!(!storm.allow_write(t0, 60 * (1 << 20)));
        // 60 MiB already exceeded 4 MiB/s? Note allow_write checked win_bytes > 300 MiB AFTER adding,
        // so it entered storm mode and counted 60 MiB > 4 MiB, returning false.
        // Next 1s window allows up to 16 entries / 4 MiB:
        let t1 = t0 + Duration::from_secs(1);
        for _ in 0..16 {
            assert!(storm.allow_write(t1, 64 * 1024));
        }
        assert!(!storm.allow_write(t1, 64 * 1024), "17th entry in 1s must be throttled");
        // Next 1s window resets per-second cap, and > 4 MiB single-second burst is rejected:
        let t2 = t1 + Duration::from_secs(1);
        assert!(storm.allow_write(t2, 3 * (1 << 20)));
        assert!(!storm.allow_write(t2, 2 * (1 << 20)), "exceeding 4 MiB/s must be throttled");
    }

    #[test]
    fn compaction_drops_cold_and_retains_hot_up_to_target() {
        let dir = test_dir("compact-hot");
        let f = test_file();
        let n = 4096usize;
        let rec_len = Loc {
            key: Key::of(&f, &test_request(0, n as u32)),
            offset: 0,
            path_len: f.path.len() as u32,
            len: n as u32,
            crc: 0,
        }
        .record_len();
        // 20 records fills ~99.9% (>= 95% trigger); 75% target fits HEADER + 15 records cleanly.
        let cap = 20 * rec_len + 2 * HEADER;
        let payloads: Vec<Vec<u8>> = (0..20).map(|i| test_bytes(i as u64 + 1, n)).collect();
        let hdr = header_for(None);
        {
            let store = store_in(&dir, cap);
            let mut files = load_with_options(&store, &dir, hdr, false).unwrap();
            for (i, data) in payloads.iter().enumerate() {
                PENDING.fetch_add(data.len() as u64, Relaxed);
                let entry = Entry {
                    key: Key::of(&f, &test_request(i as u64 * 4096, n as u32)),
                    path: f.path.clone(),
                    bytes: Kept(data.clone()),
                };
                write_one_with(&store, &mut files, &entry, WriteMode::GrowOnly).unwrap();
            }
            assert_eq!(store.index.read().unwrap().len(), 20);
            assert!(should_compact(files.data_len, cap));
            // Mark oldest entries 0..4 as hot (multi-hit freq = 2..=3); leave 4..20 cold (freq = 0).
            for i in 0..4u64 {
                let h = Key::of(&f, &test_request(i * 4096, n as u32)).hash();
                store.meta.record_hit(h);
                store.meta.record_hit(h);
                if i == 0 {
                    store.meta.record_hit(h);
                }
                assert!(store.meta.entry_meta(h).0 >= 2);
            }
            store.meta.save_to_dir(&dir, &hdr).unwrap();
        }

        let store = store_in(&dir, cap);
        let files = load_with_options(&store, &dir, hdr, true).unwrap();
        assert_eq!(files.bad_records, 0);
        assert_eq!(files.torn_index_bytes, 0);
        assert!(files.data_len <= compact_target_bytes(cap), "compacted data must stay within 75% target");
        assert_eq!(store.index.read().unwrap().len(), 15);
        // All hot multi-hit entries survive despite being the oldest offsets.
        for (i, expected) in payloads.iter().enumerate().take(4) {
            assert_eq!(
                get_entry(&store, &f, i as u64 * 4096, n as u32).as_deref(),
                Some(expected.as_slice()),
                "hot entry {i} must survive compaction"
            );
        }
        // Oldest cold entries (4..9) were evicted; newest 11 cold entries (9..20) remain.
        for i in 4..9usize {
            assert_eq!(
                get_entry(&store, &f, i as u64 * 4096, n as u32),
                None,
                "cold old entry {i} should be dropped"
            );
        }
        for (i, expected) in payloads.iter().enumerate().skip(9) {
            assert_eq!(
                get_entry(&store, &f, i as u64 * 4096, n as u32).as_deref(),
                Some(expected.as_slice()),
                "recent cold entry {i} should fill remaining 75% slack"
            );
        }
        drop((store, files));
        // Reopening a compacted store reports bad_records=0 and torn_index_bytes=0.
        let store = store_in(&dir, cap);
        let files = load_with_options(&store, &dir, hdr, true).unwrap();
        assert_eq!(files.bad_records, 0);
        assert_eq!(files.torn_index_bytes, 0);
        assert_eq!(store.index.read().unwrap().len(), 15);
        drop((store, files));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn compaction_survives_interrupted_tmp_crash_cleanly() {
        let dir = test_dir("compact-crash");
        let f = test_file();
        let n = 1024usize;
        let hdr = header_for(None);
        let payloads: Vec<Vec<u8>> = (0..3).map(|i| test_bytes(i + 21, n)).collect();
        {
            let store = store_in(&dir, 1 << 20);
            let mut files = load_with_options(&store, &dir, hdr, false).unwrap();
            for (i, data) in payloads.iter().enumerate() {
                put_entry(&store, &mut files, &f, i as u64 * 4096, data);
            }
        }

        // Case A: crash before compact.commit exists (stray partial .tmp files).
        std::fs::write(dir.join(DATA_TMP), b"partial data").unwrap();
        std::fs::write(dir.join(INDEX_TMP), b"partial idx").unwrap();
        std::fs::write(dir.join(META_TMP), b"partial meta").unwrap();
        std::fs::write(dir.join(COMMIT_TMP), b"partial commit").unwrap();
        {
            let store = store_in(&dir, 1 << 20);
            let files = load_with_options(&store, &dir, hdr, true).unwrap();
            assert_eq!(files.bad_records, 0);
            assert_eq!(files.torn_index_bytes, 0);
            assert_eq!(store.index.read().unwrap().len(), 3);
            for (i, expected) in payloads.iter().enumerate() {
                assert_eq!(get_entry(&store, &f, i as u64 * 4096, n as u32).as_deref(), Some(expected.as_slice()));
            }
            for stray in [DATA_TMP, INDEX_TMP, META_TMP, COMMIT_TMP, COMMIT_FILE] {
                assert!(!dir.join(stray).exists(), "{stray} must be removed on recovery");
            }
        }

        // Case B: corrupt compact.commit marker is ignored without touching live store.
        std::fs::write(dir.join(COMMIT_FILE), b"corrupt marker bytes").unwrap();
        std::fs::write(dir.join(INDEX_TMP), b"wrong index").unwrap();
        {
            let store = store_in(&dir, 1 << 20);
            let files = load_with_options(&store, &dir, hdr, true).unwrap();
            assert_eq!(files.bad_records, 0);
            assert_eq!(files.torn_index_bytes, 0);
            assert_eq!(store.index.read().unwrap().len(), 3);
            assert!(!dir.join(COMMIT_FILE).exists());
            assert!(!dir.join(INDEX_TMP).exists());
        }

        // Case C: crash after data.tmp -> data.bin rename, before index.tmp -> index.bin rename.
        // Use a fresh directory because Case A's get_entry() keeps a thread-local READER handle
        // open on `dir/data.bin` for the lifetime of this test thread.
        let crash_c_dir = test_dir("compact-crash-c");
        {
            let store = store_in(&crash_c_dir, 1 << 20);
            let mut files = load_with_options(&store, &crash_c_dir, hdr, false).unwrap();
            for (i, data) in payloads.iter().enumerate() {
                put_entry(&store, &mut files, &f, i as u64 * 4096, data);
            }
        }
        let staged_dir = test_dir("compact-crash-staged");
        let kept = test_bytes(99, n);
        let (staged_data_len, staged_index_len) = {
            let store = store_in(&staged_dir, 1 << 20);
            let mut files = load_with_options(&store, &staged_dir, hdr, false).unwrap();
            put_entry(&store, &mut files, &f, 7 * 4096, &kept);
            (files.data_len, files.index_end)
        };
        std::fs::rename(staged_dir.join("data.bin"), crash_c_dir.join("data.bin")).unwrap();
        std::fs::rename(staged_dir.join("index.bin"), crash_c_dir.join(INDEX_TMP)).unwrap();
        CommitMarker {
            data_len: staged_data_len,
            index_len: staged_index_len,
            meta_len: 0,
        }
        .write_to_dir(&crash_c_dir)
        .unwrap();
        {
            let store = store_in(&crash_c_dir, 1 << 20);
            let files = load_with_options(&store, &crash_c_dir, hdr, true).unwrap();
            assert_eq!(files.bad_records, 0);
            assert_eq!(files.torn_index_bytes, 0);
            assert_eq!(store.index.read().unwrap().len(), 1);
            assert_eq!(get_entry(&store, &f, 7 * 4096, n as u32).as_deref(), Some(kept.as_slice()));
            assert!(!crash_c_dir.join(COMMIT_FILE).exists());
            assert!(!crash_c_dir.join(INDEX_TMP).exists());
        }
        let _ = std::fs::remove_dir_all(&staged_dir);
        let _ = std::fs::remove_dir_all(&crash_c_dir);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn compaction_respects_compact_disabled_and_hot_lock_recovery() {
        assert!(parse_bool_default_on(None));
        for on in ["1", "on", "true", "yes"] {
            assert!(parse_bool_default_on(Some(on)), "{on}");
        }
        for off in ["0", " 0 ", "off", "OFF", "false", "no"] {
            assert!(!parse_bool_default_on(Some(off)), "{off}");
        }

        // Compaction enabled must not permanently lock on 98% watermark (or manifest count with dynamic_again).
        assert!(should_lock_hot_hash_with(10, 10, 99, 100, false, false));
        assert!(should_lock_hot_hash_with(5, 10, 98, 100, false, false));
        assert!(!should_lock_hot_hash_with(5, 10, 98, 100, true, false));
        assert!(should_lock_hot_hash_with(10, 10, 50, 100, true, false));
        assert!(!should_lock_hot_hash_with(15, 10, 99, 100, true, true));

        let dir = test_dir("compact-disabled");
        let f = test_file();
        let n = 2048usize;
        let rec_len = Loc {
            key: Key::of(&f, &test_request(0, n as u32)),
            offset: 0,
            path_len: f.path.len() as u32,
            len: n as u32,
            crc: 0,
        }
        .record_len();
        let cap = HEADER + 10 * rec_len;
        let hdr = header_for(None);
        let before_len = {
            let store = store_in(&dir, cap);
            let mut files = load_with_options(&store, &dir, hdr, false).unwrap();
            for i in 0..10u64 {
                put_entry(&store, &mut files, &f, i * 4096, &test_bytes(i + 1, n));
            }
            files.data_len
        };
        let store = store_in(&dir, cap);
        let files = load_with_options(&store, &dir, hdr, false).unwrap();
        assert_eq!(files.data_len, before_len, "LARP_DSTORAGE_STORE_COMPACT=0 must skip compaction");
        assert_eq!(store.index.read().unwrap().len(), 10);
        assert_eq!(files.bad_records, 0);
        assert_eq!(files.torn_index_bytes, 0);
        drop((store, files));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sr_s3_fifo_meta_footprint_roundtrip_and_aging() {
        assert!(SrS3FifoMeta::ram_bytes() < (1 << 20), "SR-S3-FIFO metadata must stay under 1 MiB RAM");
        let dir = test_dir("meta-roundtrip");
        let hdr = header_for(None);
        let other_hdr = header_for(Some(0xDEAD_BEEF));
        let h_hot = fnv(b"hot-entry");
        let h_cold = fnv(b"cold-entry");

        let meta = SrS3FifoMeta::new();
        meta.record_insert(h_cold);
        assert_eq!(meta.entry_meta(h_cold).0, 0, "fresh insert stays freq=0");
        meta.record_hit(h_hot);
        meta.record_hit(h_hot);
        meta.record_hit(h_hot);
        meta.record_hit(h_hot);
        assert_eq!(meta.entry_meta(h_hot).0, 3, "2-bit freq saturates at 3");
        meta.save_to_dir(&dir, &hdr).unwrap();

        let reloaded = SrS3FifoMeta::new();
        assert!(!reloaded.load_from_dir(&dir, &other_hdr), "mismatched header must reject stale meta.bin");
        assert!(reloaded.load_from_dir(&dir, &hdr));
        assert_eq!(reloaded.entry_meta(h_hot).0, 3);
        assert_eq!(reloaded.entry_meta(h_cold).0, 0);

        // Epoch aging: entries from current epoch keep freq; older epoch decays by 1 after advance.
        let ep1 = reloaded.current_epoch();
        reloaded.apply_compaction_aging(ep1);
        assert_eq!(reloaded.current_epoch(), ep1 + 1);
        assert_eq!(reloaded.entry_meta(h_hot).0, 3);
        let ep2 = reloaded.current_epoch();
        reloaded.apply_compaction_aging(ep2);
        assert_eq!(reloaded.entry_meta(h_hot).0, 2);

        // Halving at STAMP_MAX avoids wrap aliasing.
        reloaded.epoch.store(STAMP_MAX, Release);
        reloaded.slots[SrS3FifoMeta::slot_index(h_hot)].store(SrS3FifoMeta::pack(2, STAMP_MAX), Relaxed);
        reloaded.apply_compaction_aging(STAMP_MAX);
        assert_eq!(reloaded.current_epoch(), STAMP_HALVED_EPOCH);
        assert_eq!(reloaded.entry_meta(h_hot), (2, STAMP_MAX >> 1));

        // Corrupt CRC must be rejected cleanly.
        let mut raw = std::fs::read(dir.join(META_FILE)).unwrap();
        let last = raw.len() - 1;
        raw[last] ^= 0xFF;
        std::fs::write(dir.join(META_FILE), raw).unwrap();
        assert!(!SrS3FifoMeta::new().load_from_dir(&dir, &hdr));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
