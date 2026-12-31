//! One-time hot-hash capture profiler and deterministic fixed-8 GiB manifest
//! packer for DirectStorage decompression caching (zero ongoing NVMe wear).
//!
//! Two complementary runtime roles:
//! - **Capture Mode (`LARP_DSTORAGE_HOT_PROFILE=1`):** Zero SSD store reads or
//!   writes. Tracks every eligible compressed request (`BCPack`, or plain
//!   `ZLIB >= 16 KiB`) across 16 shards by portable 128-bit [`HotKey`], while
//!   leaving the bounded RAM `inflate_cache` active so genuine RAM-spillover
//!   cycles (`ram_miss_inflates >= 2`) are distinguished from in-RAM repeats.
//!   Periodically checkpoints `hot_hashes.bin` and `hot_hashes_report.txt` every
//!   60 seconds and on clean shutdown via atomic temp-file rename.
//! - **Hot-Hash Active Mode (`HotManifest`):** Loads `hot_hashes.bin` once at
//!   startup into a lock-free `HashSet<u128>` (`manifest_hash` mixed into the
//!   store header so stale legacy stores reset once). Admits only manifest
//!   entries into the fixed 8 GiB store until complete or full, then locks
//!   permanently read-only.

use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{
    AtomicBool, AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::store;
use super::{BCPACK, MEMORY_SOURCE, Request, ZLIB};

pub(crate) const MANIFEST_MAGIC: [u8; 8] = *b"DLHOTHSH";
pub(crate) const MANIFEST_VERSION: u32 = 1;
pub(crate) const MANIFEST_HEADER_LEN: usize = 64;
pub(crate) const MANIFEST_FILE_NAME: &str = "hot_hashes.bin";
pub(crate) const REPORT_FILE_NAME: &str = "hot_hashes_report.txt";
pub(crate) const EMBEDDED_HOT_HASHES: &[u8] = include_bytes!("../../../assets/hot_hashes.bin");

/// Hard store cap: 8 GiB (`8,589,934,592` bytes).
pub(crate) const STORE_CAP_BYTES: u64 = 8 * 1024 * 1024 * 1024;
/// Default packer ceiling (`97%` of 8 GiB = `7.76 GiB` combined data + index).
/// Keeps `data.bin` safely beneath `store.rs`'s `98%` auto-lock cutoff while
/// guaranteeing total `data.bin + index.bin + hot_hashes.bin < 8.00 GiB`.
pub(crate) const DEFAULT_PACK_BUDGET_BYTES: u64 = (STORE_CAP_BYTES * 97) / 100;
/// Minimum plain-zlib asset size eligible for SSD caching; smaller chunks stay
/// exclusively in RAM `inflate_cache`.
pub(crate) const ZLIB_MIN_BYTES: u32 = 16 * 1024;
/// Sanity upper bound matching DirectStorage chunk ceilings.
pub(crate) const MAX_CHUNK_BYTES: u32 = 64 * 1024 * 1024;

const PROFILE_SHARDS: usize = 16;
const LOG_EVERY: Duration = Duration::from_secs(30);
const CHECKPOINT_EVERY: Duration = Duration::from_secs(60);

/// Fast identity hasher for pre-uniform 128-bit BLAKE3 [`HotKey`] hashes.
#[derive(Default)]
pub(crate) struct U128Hasher(u64);

impl Hasher for U128Hasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        if bytes.len() >= 8 {
            let mut arr = [0u8; 8];
            arr.copy_from_slice(&bytes[..8]);
            self.0 = u64::from_le_bytes(arr);
        } else {
            let mut h = 0xcbf2_9ce4_8422_2325u64;
            for &b in bytes {
                h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
            }
            self.0 = h;
        }
    }

    fn write_u128(&mut self, i: u128) {
        self.0 = i as u64;
    }
}

pub(crate) type HotKeySet = HashSet<u128, BuildHasherDefault<U128Hasher>>;
type ProfileMap = HashMap<u128, ProfileStat, BuildHasherDefault<U128Hasher>>;

/// Normalizes an archive path so [`HotKey`] values remain 100% portable across
/// install directories, drive letters, slash conventions, and launch PCs.
///
/// Strips any leading `\\?\` prefix, lowercases, normalizes `/` -> `\`, collapses
/// duplicate separators, and rewrites host paths rooted at `install_root` (`G:`
/// mount target) to the canonical `g:\...` console namespace.
pub(crate) fn normalize_archive_path(raw: &str, install_root: Option<&str>) -> String {
    let clean = |s: &str| -> String {
        let mut s = s.trim().replace('/', "\\");
        while let Some(rest) = s.strip_prefix("\\\\?\\") {
            s = rest.to_owned();
        }
        let mut lower = s.to_ascii_lowercase();
        while lower.contains("\\\\") {
            lower = lower.replace("\\\\", "\\");
        }
        if let Some(rest) = lower.strip_prefix(".\\") {
            lower = rest.to_owned();
        }
        lower
    };

    let mut path = clean(raw);
    if let Some(root) = install_root {
        let mut norm_root = clean(root);
        while norm_root.ends_with('\\') && norm_root.len() > 3 {
            norm_root.pop();
        }
        if !norm_root.is_empty() && path.starts_with(&norm_root) {
            let tail = &path[norm_root.len()..];
            if tail.is_empty() {
                path = "g:\\".to_owned();
            } else if tail.starts_with('\\') {
                path = format!("g:{tail}");
            }
        }
    }
    path
}

/// Precomputes the per-archive 256-bit portable prefix hash from normalized path
/// and exact archive byte size (deliberately excluding file `mtime` and host
/// install directory).
pub(crate) fn file_prefix_hash(raw_path: &str, install_root: Option<&str>, file_size: u64) -> ([u8; 32], u16) {
    let norm = normalize_archive_path(raw_path, install_root);
    let mut h = blake3::Hasher::new();
    h.update(b"DL_DSTORAGE_FILE_V1");
    h.update(&(norm.len() as u64).to_le_bytes());
    h.update(norm.as_bytes());
    h.update(&file_size.to_le_bytes());
    let path_len = raw_path.len().min(u16::MAX as usize) as u16;
    (*h.finalize().as_bytes(), path_len)
}

/// Computes the deterministic 128-bit [`HotKey`] for `(file_prefix_hash, request)`.
#[inline]
pub(crate) fn compute_hot_key(file_prefix: &[u8; 32], request: &Request) -> u128 {
    let decoding = request.options & (ZLIB | BCPACK);
    let intermediate = if decoding & ZLIB != 0 && decoding & BCPACK != 0 {
        request.intermediate_size
    } else {
        0
    };
    let mut h = blake3::Hasher::new();
    h.update(b"DL_DSTORAGE_REQ_V1");
    h.update(file_prefix);
    h.update(&request.offset.to_le_bytes());
    h.update(&request.source_size.to_le_bytes());
    h.update(&intermediate.to_le_bytes());
    h.update(&request.destination_size.to_le_bytes());
    h.update(&(decoding as u32).to_le_bytes());
    let digest = h.finalize();
    u128::from_le_bytes(digest.as_bytes()[..16].try_into().unwrap())
}

/// Returns `Some((hot_key, decoding))` when `request` from `file` is eligible
/// for disk caching (`BCPack`, or plain `ZLIB >= 16 KiB`, non-`MEMORY_SOURCE`,
/// and within `1..=64 MiB`).
#[inline]
pub(crate) fn candidate_key(file: &store::FileId, request: &Request, bc: u8) -> Option<(u128, u8)> {
    if request.options & MEMORY_SOURCE != 0 {
        return None;
    }
    let size = request.destination_size;
    if size == 0 || size > MAX_CHUNK_BYTES {
        return None;
    }
    let zlib = request.options & ZLIB != 0;
    let eligible = bc != 0 || (zlib && size >= ZLIB_MIN_BYTES);
    if !eligible {
        return None;
    }
    let decoding = (request.options & (ZLIB | BCPACK)) as u8;
    Some((file.hot_key(request), decoding))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ManifestSource {
    CacheDir,
    ExeDir,
    Embedded,
}

impl ManifestSource {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::CacheDir => "cache_dir",
            Self::ExeDir => "exe_dir",
            Self::Embedded => "embedded",
        }
    }
}

/// Immutable loaded `hot_hashes.bin` allowlist for fixed-8 GiB playback.
pub(crate) struct HotManifest {
    pub(crate) source: ManifestSource,
    pub(crate) manifest_hash: u128,
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) budget_bytes: u64,
    pub(crate) selected_disk_bytes: u64,
    pub(crate) entry_count: usize,
    pub(crate) hot_set: HotKeySet,
}

impl HotManifest {
    #[inline]
    pub(crate) fn contains(&self, hot_key: u128) -> bool {
        self.hot_set.contains(&hot_key)
    }

    pub(crate) fn from_bytes(bytes: &[u8], source: ManifestSource) -> Result<Self, String> {
        if bytes.len() < MANIFEST_HEADER_LEN {
            return Err(format!("truncated header ({} bytes)", bytes.len()));
        }
        let hdr: &[u8; MANIFEST_HEADER_LEN] = bytes[..MANIFEST_HEADER_LEN]
            .try_into()
            .map_err(|_| "bad header slice".to_owned())?;
        if hdr[0..8] != MANIFEST_MAGIC {
            return Err("invalid hot_hashes magic".to_owned());
        }
        let version = u32::from_le_bytes(hdr[8..12].try_into().unwrap());
        if version != MANIFEST_VERSION {
            return Err(format!("unsupported version {version}"));
        }
        let stored_crc = u32::from_le_bytes(hdr[20..24].try_into().unwrap());
        if stored_crc != manifest_header_crc(hdr) {
            return Err("header CRC mismatch".to_owned());
        }
        let entry_count = u32::from_le_bytes(hdr[16..20].try_into().unwrap()) as usize;
        let body_bytes = entry_count
            .checked_mul(16)
            .and_then(|n| MANIFEST_HEADER_LEN.checked_add(n))
            .ok_or_else(|| "entry count overflow".to_owned())?;
        if bytes.len() != body_bytes {
            return Err(format!(
                "length mismatch (expected {body_bytes}, found {})",
                bytes.len()
            ));
        }
        let budget_bytes = u64::from_le_bytes(hdr[24..32].try_into().unwrap());
        let selected_disk_bytes = u64::from_le_bytes(hdr[32..40].try_into().unwrap());
        let manifest_hash = u128::from_le_bytes(hdr[40..56].try_into().unwrap());

        let mut keys = Vec::with_capacity(entry_count);
        let mut prev: Option<u128> = None;
        for chunk in bytes[MANIFEST_HEADER_LEN..].chunks_exact(16) {
            let k = u128::from_le_bytes(chunk.try_into().unwrap());
            if let Some(p) = prev
                && k <= p
            {
                return Err("manifest body not strictly sorted".to_owned());
            }
            prev = Some(k);
            keys.push(k);
        }
        if manifest_body_hash(&keys) != manifest_hash {
            return Err("manifest body hash mismatch".to_owned());
        }
        let mut hot_set = HotKeySet::with_capacity_and_hasher(keys.len(), Default::default());
        hot_set.extend(keys);
        Ok(HotManifest {
            source,
            manifest_hash,
            budget_bytes,
            selected_disk_bytes,
            entry_count,
            hot_set,
        })
    }
}

fn manifest_body_hash(sorted_keys: &[u128]) -> u128 {
    let mut h = blake3::Hasher::new();
    h.update(b"DL_DSTORAGE_MANIFEST_V1");
    h.update(&(sorted_keys.len() as u64).to_le_bytes());
    for &k in sorted_keys {
        h.update(&k.to_le_bytes());
    }
    u128::from_le_bytes(h.finalize().as_bytes()[..16].try_into().unwrap())
}

fn manifest_header_crc(buf: &[u8; MANIFEST_HEADER_LEN]) -> u32 {
    let mut copy = *buf;
    copy[20..24].fill(0);
    zlib_rs::crc32::crc32(0, &copy)
}

/// Encodes a manifest into its compact 64-byte header + sorted `[u128]` body.
pub(crate) fn encode_manifest(
    keys: &[u128],
    budget_bytes: u64,
    selected_disk_bytes: u64,
) -> (Vec<u8>, u128) {
    let mut sorted = keys.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    let manifest_hash = manifest_body_hash(&sorted);
    let entry_count = u32::try_from(sorted.len()).unwrap_or(u32::MAX);
    let count = entry_count as usize;
    let mut hdr = [0u8; MANIFEST_HEADER_LEN];
    hdr[0..8].copy_from_slice(&MANIFEST_MAGIC);
    hdr[8..12].copy_from_slice(&MANIFEST_VERSION.to_le_bytes());
    hdr[12..16].copy_from_slice(&0u32.to_le_bytes());
    hdr[16..20].copy_from_slice(&entry_count.to_le_bytes());
    hdr[24..32].copy_from_slice(&budget_bytes.to_le_bytes());
    hdr[32..40].copy_from_slice(&selected_disk_bytes.to_le_bytes());
    hdr[40..56].copy_from_slice(&manifest_hash.to_le_bytes());
    let crc = manifest_header_crc(&hdr);
    hdr[20..24].copy_from_slice(&crc.to_le_bytes());

    let mut out = Vec::with_capacity(MANIFEST_HEADER_LEN + count * 16);
    out.extend_from_slice(&hdr);
    for &k in &sorted[..count] {
        out.extend_from_slice(&k.to_le_bytes());
    }
    (out, manifest_hash)
}

/// Parses and strictly validates a `hot_hashes.bin` payload.
#[cfg(test)]
pub(crate) fn decode_manifest(bytes: &[u8], _path: PathBuf) -> Result<HotManifest, String> {
    HotManifest::from_bytes(bytes, ManifestSource::CacheDir)
}

fn try_load_disk_manifest(path: PathBuf, source: ManifestSource) -> Option<HotManifest> {
    if !path.is_file() {
        return None;
    }
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(error) => {
            tracing::warn!(
                path = %path.display(),
                source = source.as_str(),
                %error,
                "dstorage hot-hash: failed reading external manifest; falling back"
            );
            return None;
        }
    };
    match HotManifest::from_bytes(&bytes, source) {
        Ok(manifest) => Some(manifest),
        Err(error) => {
            tracing::warn!(
                path = %path.display(),
                source = source.as_str(),
                %error,
                "dstorage hot-hash: ignoring corrupt external manifest; falling back"
            );
            None
        }
    }
}

/// Loads `hot_hashes.bin` with strict precedence:
/// 1. `<cache_dir>\hot_hashes.bin`
/// 2. `<exe_dir>\hot_hashes.bin`
/// 3. Built-in `EMBEDDED_HOT_HASHES`
pub(crate) fn load_manifest_with_dirs(
    cache_dir: Option<&Path>,
    exe_dir: Option<&Path>,
) -> HotManifest {
    if let Some(m) =
        cache_dir.and_then(|d| try_load_disk_manifest(d.join(MANIFEST_FILE_NAME), ManifestSource::CacheDir))
    {
        return m;
    }
    if let Some(m) =
        exe_dir.and_then(|d| try_load_disk_manifest(d.join(MANIFEST_FILE_NAME), ManifestSource::ExeDir))
    {
        return m;
    }
    HotManifest::from_bytes(EMBEDDED_HOT_HASHES, ManifestSource::Embedded)
        .expect("embedded hot_hashes.bin must be valid")
}

pub(crate) fn load_manifest_from_search(cache_dir: Option<&Path>) -> HotManifest {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    load_manifest_with_dirs(cache_dir, exe_dir.as_deref())
}

/// Atomically writes `hot_hashes.bin` via `hot_hashes.bin.tmp` -> `sync_all` -> rename.
pub(crate) fn write_atomic_bytes(target: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = target.with_file_name(format!(
        "{}.tmp",
        target.file_name().and_then(|s| s.to_str()).unwrap_or("hot_hashes")
    ));
    {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, target)?;
    Ok(())
}

/// Per-key telemetry collected in RAM during Capture Mode (`LARP_DSTORAGE_HOT_PROFILE=1`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ProfileStat {
    pub(crate) uncomp_bytes: u32,
    pub(crate) path_len: u16,
    pub(crate) decoding: u8,
    pub(crate) total_hits: u32,
    pub(crate) ram_miss_inflates: u32,
    pub(crate) total_inflate_cycles: u64,
}

#[derive(Clone, Copy, Debug)]
struct Candidate {
    hot_key: u128,
    disk_bytes: u64,
    saved_cycles: u64,
    band_a: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PackedSelection {
    pub(crate) selected_keys: Vec<u128>,
    pub(crate) selected_disk_bytes: u64,
    pub(crate) total_unique: usize,
    pub(crate) band_a_total: usize,
    pub(crate) band_b_total: usize,
    pub(crate) band_a_selected: usize,
    pub(crate) band_b_selected: usize,
    pub(crate) band_a_bytes: u64,
    pub(crate) band_b_bytes: u64,
    pub(crate) selected_saved_cycles: u64,
    pub(crate) est_cycle_coverage_pct: f64,
}

#[inline]
pub(crate) fn estimated_cycles_from_bytes(uncomp_bytes: u32, decoding: u8) -> u64 {
    let bytes = u64::from(uncomp_bytes).max(1);
    let has_bc = decoding & (BCPACK as u8) != 0;
    let has_z = decoding & (ZLIB as u8) != 0;
    let per_byte = match (has_z, has_bc) {
        (true, true) => 12u64,
        (false, true) => 8u64,
        _ => 4u64,
    };
    bytes.saturating_mul(per_byte)
}

/// Deterministic knapsack packer for the fixed 8 GiB DirectStorage cache.
///
/// 1. Excludes cold entries (`total_hits < 2`), tiny plain-`ZLIB` chunks
///    (`< 16 KiB`), and empty/oversized entries (`== 0 || > 64 MiB`).
/// 2. Ranks **Band A** (`ram_miss_inflates >= 2`, proven RAM spillovers) above
///    **Band B** (`ram_miss_inflates <= 1 && total_hits >= 2`, in-RAM repeats).
/// 3. Sorts each band descending by exact integer `saved_cycles / disk_bytes`
///    density (zero floating-point drift; deterministic tie-break by
///    `saved_cycles` desc then `hot_key` asc).
/// 4. Greedily packs entries up to `budget_bytes`.
pub(crate) fn pack_manifest_with_budget(
    entries: impl IntoIterator<Item = (u128, ProfileStat)>,
    budget_bytes: u64,
    total_ram_miss_cycles_observed: u64,
) -> PackedSelection {
    let mut total_unique = 0usize;
    let mut band_a = Vec::new();
    let mut band_b = Vec::new();
    let mut ram_miss_cycles_sum = 0u64;

    for (hot_key, st) in entries {
        total_unique += 1;
        ram_miss_cycles_sum = ram_miss_cycles_sum.saturating_add(st.total_inflate_cycles);
        if st.total_hits < 2 || st.uncomp_bytes == 0 || st.uncomp_bytes > MAX_CHUNK_BYTES {
            continue;
        }
        let has_bc = st.decoding & (BCPACK as u8) != 0;
        let has_z = st.decoding & (ZLIB as u8) != 0;
        if !has_bc && !(has_z && st.uncomp_bytes >= ZLIB_MIN_BYTES) {
            continue;
        }
        let disk_bytes = store::exact_on_disk_bytes(st.uncomp_bytes, st.path_len);
        if disk_bytes == 0 || disk_bytes > budget_bytes {
            continue;
        }
        let avg_cycles = if st.ram_miss_inflates > 0 && st.total_inflate_cycles > 0 {
            (st.total_inflate_cycles / u64::from(st.ram_miss_inflates)).max(1)
        } else {
            estimated_cycles_from_bytes(st.uncomp_bytes, st.decoding)
        };
        if st.ram_miss_inflates >= 2 {
            let saved = u64::from(st.ram_miss_inflates - 1).saturating_mul(avg_cycles);
            band_a.push(Candidate {
                hot_key,
                disk_bytes,
                saved_cycles: saved,
                band_a: true,
            });
        } else {
            let saved = u64::from(st.total_hits - 1).saturating_mul(avg_cycles);
            band_b.push(Candidate {
                hot_key,
                disk_bytes,
                saved_cycles: saved,
                band_a: false,
            });
        }
    }

    let cmp_desc = |a: &Candidate, b: &Candidate| {
        let lhs = u128::from(b.saved_cycles) * u128::from(a.disk_bytes);
        let rhs = u128::from(a.saved_cycles) * u128::from(b.disk_bytes);
        lhs.cmp(&rhs)
            .then_with(|| b.saved_cycles.cmp(&a.saved_cycles))
            .then_with(|| a.hot_key.cmp(&b.hot_key))
    };
    band_a.sort_unstable_by(cmp_desc);
    band_b.sort_unstable_by(cmp_desc);

    let band_a_total = band_a.len();
    let band_b_total = band_b.len();
    let mut selected_keys = Vec::new();
    let mut used_bytes = 0u64;
    let mut band_a_selected = 0usize;
    let mut band_b_selected = 0usize;
    let mut band_a_bytes = 0u64;
    let mut band_b_bytes = 0u64;
    let mut selected_saved_cycles = 0u64;

    for cand in band_a.into_iter().chain(band_b) {
        if used_bytes.saturating_add(cand.disk_bytes) <= budget_bytes {
            used_bytes += cand.disk_bytes;
            selected_keys.push(cand.hot_key);
            selected_saved_cycles = selected_saved_cycles.saturating_add(cand.saved_cycles);
            if cand.band_a {
                band_a_selected += 1;
                band_a_bytes += cand.disk_bytes;
            } else {
                band_b_selected += 1;
                band_b_bytes += cand.disk_bytes;
            }
        }
    }
    selected_keys.sort_unstable();

    let denom_cycles = total_ram_miss_cycles_observed.max(ram_miss_cycles_sum);
    let est_cycle_coverage_pct = if denom_cycles > 0 {
        // Clamp at 100.0 because Band B estimates include RAM-cached repeats.
        let band_a_saved_denom = denom_cycles;
        ((selected_saved_cycles as f64 / band_a_saved_denom as f64) * 100.0).min(100.0)
    } else {
        0.0
    };

    PackedSelection {
        selected_keys,
        selected_disk_bytes: used_bytes,
        total_unique,
        band_a_total,
        band_b_total,
        band_a_selected,
        band_b_selected,
        band_a_bytes,
        band_b_bytes,
        selected_saved_cycles,
        est_cycle_coverage_pct,
    }
}

/// 16-shard lock-striped profiler for Capture Mode (`LARP_DSTORAGE_HOT_PROFILE=1`).
pub(crate) struct HotProfiler {
    shards: [Mutex<ProfileMap>; PROFILE_SHARDS],
    total_requests: AtomicU64,
    total_decode_miss_cycles: AtomicU64,
    started_at: Instant,
}

impl HotProfiler {
    fn new() -> Self {
        Self {
            shards: std::array::from_fn(|_| Mutex::new(ProfileMap::default())),
            total_requests: AtomicU64::new(0),
            total_decode_miss_cycles: AtomicU64::new(0),
            started_at: Instant::now(),
        }
    }

    #[inline]
    pub(crate) fn record_entry_hit(&self, hot_key: u128, uncomp_bytes: u32, path_len: u16, decoding: u8) {
        self.total_requests.fetch_add(1, Relaxed);
        let shard = &self.shards[(hot_key as usize) & (PROFILE_SHARDS - 1)];
        let mut guard = shard.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .entry(hot_key)
            .and_modify(|st| {
                st.total_hits = st.total_hits.saturating_add(1);
            })
            .or_insert(ProfileStat {
                uncomp_bytes,
                path_len,
                decoding,
                total_hits: 1,
                ram_miss_inflates: 0,
                total_inflate_cycles: 0,
            });
    }

    #[inline]
    pub(crate) fn record_ram_miss_decode(
        &self,
        hot_key: u128,
        uncomp_bytes: u32,
        path_len: u16,
        decoding: u8,
        decode_cycles: u64,
    ) {
        self.total_decode_miss_cycles
            .fetch_add(decode_cycles, Relaxed);
        let shard = &self.shards[(hot_key as usize) & (PROFILE_SHARDS - 1)];
        let mut guard = shard.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .entry(hot_key)
            .and_modify(|st| {
                st.ram_miss_inflates = st.ram_miss_inflates.saturating_add(1);
                st.total_inflate_cycles = st.total_inflate_cycles.saturating_add(decode_cycles);
            })
            .or_insert(ProfileStat {
                uncomp_bytes,
                path_len,
                decoding,
                total_hits: 1,
                ram_miss_inflates: 1,
                total_inflate_cycles: decode_cycles,
            });
    }

    /// Snapshots shards sequentially (one shard lock held at a time) and packs
    /// the deterministic fixed-8 GiB manifest outside all shard locks.
    pub(crate) fn pack_snapshot(&self, budget_bytes: u64) -> (PackedSelection, u64, u64) {
        let total_reqs = self.total_requests.load(Relaxed);
        let miss_cycles = self.total_decode_miss_cycles.load(Relaxed);
        let mut all = Vec::new();
        for shard in &self.shards {
            let guard = shard.lock().unwrap_or_else(|e| e.into_inner());
            all.reserve(guard.len());
            for (&k, &st) in guard.iter() {
                all.push((k, st));
            }
        }
        let packed = pack_manifest_with_budget(all, budget_bytes, miss_cycles);
        (packed, total_reqs, miss_cycles)
    }

    /// Atomically writes `<dir>\hot_hashes.bin` and `<dir>\hot_hashes_report.txt`.
    pub(crate) fn export_to_dir(&self, dir: &Path) -> std::io::Result<PackedSelection> {
        let (packed, total_reqs, miss_cycles) = self.pack_snapshot(DEFAULT_PACK_BUDGET_BYTES);
        let (bin, manifest_hash) = encode_manifest(
            &packed.selected_keys,
            DEFAULT_PACK_BUDGET_BYTES,
            packed.selected_disk_bytes,
        );
        let bin_path = dir.join(MANIFEST_FILE_NAME);
        write_atomic_bytes(&bin_path, &bin)?;

        let secs = self.started_at.elapsed().as_secs_f64();
        let report = format!(
            "DarlingLucia DirectStorage Hot-Hash Capture Report\n\
             =====================================================\n\
             capture_duration_s      : {:.1}\n\
             total_requests_seen     : {}\n\
             unique_eligible_keys    : {}\n\
             band_a_ram_spillovers   : {} selected / {} total ({:.2} MiB)\n\
             band_b_in_ram_repeats   : {} selected / {} total ({:.2} MiB)\n\
             total_selected_keys     : {}\n\
             selected_disk_bytes     : {} ({:.2} MiB / 8192.00 MiB)\n\
             manifest_hash_128       : {:032x}\n\
             manifest_file_bytes     : {}\n\
             observed_miss_cycles    : {} ({:.2} Mcycles)\n\
             estimated_saved_cycles  : {} ({:.2} Mcycles)\n\
             est_cycle_coverage_pct  : {:.1}%\n",
            secs,
            total_reqs,
            packed.total_unique,
            packed.band_a_selected,
            packed.band_a_total,
            packed.band_a_bytes as f64 / (1024.0 * 1024.0),
            packed.band_b_selected,
            packed.band_b_total,
            packed.band_b_bytes as f64 / (1024.0 * 1024.0),
            packed.selected_keys.len(),
            packed.selected_disk_bytes,
            packed.selected_disk_bytes as f64 / (1024.0 * 1024.0),
            manifest_hash,
            bin.len(),
            miss_cycles,
            miss_cycles as f64 / 1e6,
            packed.selected_saved_cycles,
            packed.selected_saved_cycles as f64 / 1e6,
            packed.est_cycle_coverage_pct,
        );
        let report_path = dir.join(REPORT_FILE_NAME);
        write_atomic_bytes(&report_path, report.as_bytes())?;
        Ok(packed)
    }
}

static PROFILER: OnceLock<HotProfiler> = OnceLock::new();
static PROFILE_DIR: OnceLock<PathBuf> = OnceLock::new();
static CAPTURE_ON: OnceLock<bool> = OnceLock::new();
static WORKER_STARTED: std::sync::Once = std::sync::Once::new();
static SHUTDOWN: AtomicBool = AtomicBool::new(false);
static SHUTDOWN_LOCK: Mutex<()> = Mutex::new(());
static SHUTDOWN_CV: Condvar = Condvar::new();
static EXPORT_LOCK: Mutex<()> = Mutex::new(());

/// Whether `LARP_DSTORAGE_HOT_PROFILE=1` enabled zero-write hash-only Capture Mode.
pub(crate) fn is_capture_mode() -> bool {
    *CAPTURE_ON.get_or_init(|| {
        std::env::var("LARP_DSTORAGE_HOT_PROFILE").is_ok_and(|v| {
            matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true" | "yes")
        })
    })
}

/// Returns `Some(true|false)` if `LARP_DSTORAGE_HOT_HASH` is explicitly set in env.
pub(crate) fn env_override() -> Option<bool> {
    static OVERRIDE: OnceLock<Option<bool>> = OnceLock::new();
    *OVERRIDE.get_or_init(|| {
        let raw = std::env::var("LARP_DSTORAGE_HOT_HASH").ok()?;
        let norm = raw.trim().to_ascii_lowercase();
        match norm.as_str() {
            "0" | "off" | "false" | "no" => Some(false),
            "1" | "on" | "true" | "yes" => Some(true),
            _ => None,
        }
    })
}

pub(crate) fn start_capture(dir: PathBuf) {
    let _ = PROFILE_DIR.set(dir.clone());
    let profiler = PROFILER.get_or_init(HotProfiler::new);
    WORKER_STARTED.call_once(|| {
        tracing::info!(
            dir = %dir.display(),
            "dstorage: hot-hash Capture Mode active (LARP_DSTORAGE_HOT_PROFILE=1) — 0 SSD store reads/writes; checkpointing hot_hashes.bin every 60s + exit"
        );
        let _ = std::thread::Builder::new()
            .name("dstorage hot profile".into())
            .spawn(move || {
                #[cfg(windows)]
                {
                    use windows_sys::Win32::System::Threading::{
                        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
                    };
                    // SAFETY: lowers priority of this idle checkpoint thread only.
                    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) };
                }
                let mut last_write = Instant::now();
                let mut last_logged_reqs = 0u64;
                let mut last_written_reqs = 0u64;
                loop {
                    {
                        let guard = SHUTDOWN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
                        let (guard, _) = SHUTDOWN_CV
                            .wait_timeout_while(guard, LOG_EVERY, |_| !SHUTDOWN.load(Acquire))
                            .unwrap_or_else(|e| e.into_inner());
                        drop(guard);
                    }
                    if SHUTDOWN.load(Acquire) {
                        break;
                    }
                    let reqs = profiler.total_requests.load(Relaxed);
                    if reqs > last_logged_reqs {
                        last_logged_reqs = reqs;
                        if last_write.elapsed() >= CHECKPOINT_EVERY && reqs > last_written_reqs {
                            let _export = EXPORT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
                            match profiler.export_to_dir(&dir) {
                                Ok(packed) => {
                                    last_written_reqs = reqs;
                                    last_write = Instant::now();
                                    log_profile_progress(&packed);
                                }
                                Err(e) => tracing::warn!(%e, "hot_profile: checkpoint write failed"),
                            }
                        } else {
                            let (packed, _, _) = profiler.pack_snapshot(DEFAULT_PACK_BUDGET_BYTES);
                            log_profile_progress(&packed);
                        }
                    }
                }
            });
    });
}

fn log_profile_progress(packed: &PackedSelection) {
    tracing::info!(
        "hot_profile: unique={} band_a={} band_b={} selected={} selected_mb={:.1} est_cycle_coverage={:.1}%",
        packed.total_unique,
        packed.band_a_total,
        packed.band_b_total,
        packed.selected_keys.len(),
        packed.selected_disk_bytes as f64 / (1024.0 * 1024.0),
        packed.est_cycle_coverage_pct,
    );
}

#[inline]
pub(crate) fn record_entry_hit(hot_key: u128, uncomp_bytes: u32, path_len: u16, decoding: u8) {
    if let Some(p) = PROFILER.get() {
        p.record_entry_hit(hot_key, uncomp_bytes, path_len, decoding);
    }
}

#[inline]
pub(crate) fn record_ram_miss_decode(
    hot_key: u128,
    uncomp_bytes: u32,
    path_len: u16,
    decoding: u8,
    decode_cycles: u64,
) {
    if let Some(p) = PROFILER.get() {
        p.record_ram_miss_decode(hot_key, uncomp_bytes, path_len, decoding, decode_cycles);
    }
}

/// Flushes the final `hot_hashes.bin` + `hot_hashes_report.txt` on shutdown
/// cleanly and without deadlock.
pub(crate) fn shutdown_and_flush() {
    super::store::flush_meta_on_shutdown();
    if !is_capture_mode() {
        return;
    }
    SHUTDOWN.store(true, Release);
    SHUTDOWN_CV.notify_all();
    let Some(profiler) = PROFILER.get() else {
        return;
    };
    let Some(dir) = PROFILE_DIR.get() else {
        return;
    };
    let _export = EXPORT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    match profiler.export_to_dir(dir) {
        Ok(packed) => {
            log_profile_progress(&packed);
            tracing::info!(
                path = %dir.join(MANIFEST_FILE_NAME).display(),
                entries = packed.selected_keys.len(),
                mb = packed.selected_disk_bytes >> 20,
                "hot_profile: final manifest flushed on exit"
            );
        }
        Err(e) => {
            tracing::warn!(dir = %dir.display(), %e, "hot_profile: final exit flush failed");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_knapsack_excludes_cold_and_small_and_respects_8gb_cap() {
        let mut entries = Vec::new();
        // Cold (hits == 1): MUST be excluded even if huge cycle cost.
        entries.push((
            1u128,
            ProfileStat {
                uncomp_bytes: 512 * 1024,
                path_len: 16,
                decoding: BCPACK as u8,
                total_hits: 1,
                ram_miss_inflates: 1,
                total_inflate_cycles: 999_999_999,
            },
        ));
        // Small plain ZLIB (< 16 KiB): MUST be excluded.
        entries.push((
            2u128,
            ProfileStat {
                uncomp_bytes: 8 * 1024,
                path_len: 16,
                decoding: ZLIB as u8,
                total_hits: 100,
                ram_miss_inflates: 50,
                total_inflate_cycles: 500_000_000,
            },
        ));
        // Small BCPack (< 16 KiB): allowed (BCPack always eligible).
        entries.push((
            3u128,
            ProfileStat {
                uncomp_bytes: 8 * 1024,
                path_len: 16,
                decoding: BCPACK as u8,
                total_hits: 10,
                ram_miss_inflates: 3,
                total_inflate_cycles: 300_000,
            },
        ));
        // Band A vs Band B under tight budget: Band A strictly wins priority over Band B
        // even when Band B has higher raw density per byte.
        let size_a = 64 * 1024;
        let size_b = 64 * 1024;
        let cost_a = store::exact_on_disk_bytes(size_a, 16);
        let cost_b = store::exact_on_disk_bytes(size_b, 16);
        let cost_small_bc = store::exact_on_disk_bytes(8 * 1024, 16);
        entries.push((
            4u128,
            ProfileStat {
                uncomp_bytes: size_a,
                path_len: 16,
                decoding: ZLIB as u8,
                total_hits: 5,
                ram_miss_inflates: 2,
                total_inflate_cycles: 100_000,
            },
        ));
        entries.push((
            5u128,
            ProfileStat {
                uncomp_bytes: size_b,
                path_len: 16,
                decoding: ZLIB as u8,
                total_hits: 20,
                ram_miss_inflates: 1,
                total_inflate_cycles: 50_000_000,
            },
        ));

        // Budget fits Band A item #3 + Band A item #4, leaving Band B #5 out.
        let tight_budget = cost_small_bc + cost_a;
        let packed = pack_manifest_with_budget(entries.clone(), tight_budget, 50_400_000);
        assert_eq!(packed.selected_keys, vec![3u128, 4u128]);
        assert!(packed.selected_disk_bytes <= tight_budget);
        assert!(!packed.selected_keys.contains(&1u128));
        assert!(!packed.selected_keys.contains(&2u128));

        // Wider budget includes #5 too and runs deterministically.
        let wide = pack_manifest_with_budget(entries, tight_budget + cost_b, 50_400_000);
        assert_eq!(wide.selected_keys, vec![3u128, 4u128, 5u128]);
        assert!(wide.selected_disk_bytes <= tight_budget + cost_b);

        // Hard 8 GiB ceiling verification: ensure budget never allows exceeding 8 GiB.
        let huge_cost = store::exact_on_disk_bytes(32 * 1024 * 1024, 24);
        let mut flood = Vec::new();
        for i in 1..=300u128 {
            flood.push((
                i,
                ProfileStat {
                    uncomp_bytes: 32 * 1024 * 1024,
                    path_len: 24,
                    decoding: BCPACK as u8,
                    total_hits: 5,
                    ram_miss_inflates: 4,
                    total_inflate_cycles: 1_000_000 * i as u64,
                },
            ));
        }
        assert!(300 * huge_cost > DEFAULT_PACK_BUDGET_BYTES);
        let capped = pack_manifest_with_budget(flood, DEFAULT_PACK_BUDGET_BYTES, 1_000_000_000);
        assert!(capped.selected_disk_bytes <= DEFAULT_PACK_BUDGET_BYTES);
        assert!(capped.selected_disk_bytes < STORE_CAP_BYTES);
    }

    #[test]
    fn test_hot_key_portable_and_local_mtime_safe() {
        let mut req = Request {
            options: ZLIB | (3 << 1),
            destination: std::ptr::null_mut(),
            _page_offset: 0,
            destination_size: 131072,
            source: std::ptr::null(),
            offset: 0x4000_0000,
            source_size: 40960,
            intermediate_size: 65536,
            tag: 0,
            name: std::ptr::null(),
        };
        let (pref_g, _) = file_prefix_hash("G:\\pack\\archive0.bin", None, 123_456_789);
        let (pref_d, _) = file_prefix_hash(
            "D:\\Games\\MyTitle/pack//archive0.bin",
            Some("D:\\Games\\MyTitle"),
            123_456_789,
        );
        let (pref_e, _) = file_prefix_hash(
            "\\\\?\\E:\\Moved\\Build\\pack\\archive0.bin",
            Some("E:\\Moved\\Build\\"),
            123_456_789,
        );
        assert_eq!(pref_g, pref_d);
        assert_eq!(pref_g, pref_e);

        let hk1 = compute_hot_key(&pref_g, &req);
        let hk2 = compute_hot_key(&pref_e, &req);
        assert_eq!(hk1, hk2);

        // Changing intermediate size changes HotKey when both ZLIB and BCPack are active.
        req.intermediate_size += 1;
        let hk3 = compute_hot_key(&pref_g, &req);
        assert_ne!(hk1, hk3);

        // Local FileId::Key::of changes when mtime or size changes (even with identical path).
        let f_t7 = store::FileId::from_parts_for_test("G:\\pack\\archive0.bin", 123_456_789, 7, None);
        let f_t8 = store::FileId::from_parts_for_test("G:\\pack\\archive0.bin", 123_456_789, 8, None);
        let f_sz = store::FileId::from_parts_for_test("G:\\pack\\archive0.bin", 123_456_790, 7, None);
        assert_eq!(f_t7.hot_key(&req), f_t8.hot_key(&req), "HotKey ignores local mtime");
        assert_ne!(f_t7.hot_key(&req), f_sz.hot_key(&req), "HotKey tracks file size");
        assert_ne!(store::local_key_bytes_for_test(&f_t7, &req), store::local_key_bytes_for_test(&f_t8, &req), "local Key rejects stale mtime");
        assert_ne!(store::local_key_bytes_for_test(&f_t7, &req), store::local_key_bytes_for_test(&f_sz, &req), "local Key rejects changed size");
    }

    #[test]
    fn test_atomic_manifest_roundtrip() {
        let dir = std::env::temp_dir().join(format!("larp-hot-hash-manifest-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join(MANIFEST_FILE_NAME);

        let keys = vec![999u128, 11u128, 42u128, 11u128];
        let (encoded, hash) = encode_manifest(&keys, STORE_CAP_BYTES, 1_234_567);
        write_atomic_bytes(&target, &encoded).unwrap();
        assert!(!dir.join("hot_hashes.bin.tmp").exists(), "temp file must be renamed away");

        let raw = std::fs::read(&target).unwrap();
        let loaded = decode_manifest(&raw, target.clone()).unwrap();
        assert_eq!(loaded.entry_count, 3);
        assert_eq!(loaded.manifest_hash, hash);
        assert_eq!(loaded.budget_bytes, STORE_CAP_BYTES);
        assert_eq!(loaded.selected_disk_bytes, 1_234_567);
        assert!(loaded.contains(11));
        assert!(loaded.contains(42));
        assert!(loaded.contains(999));
        assert!(!loaded.contains(12));

        // Detect body tampering via manifest_hash check.
        let mut corrupt = raw.clone();
        corrupt[MANIFEST_HEADER_LEN] ^= 0xff;
        assert!(decode_manifest(&corrupt, target).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_embedded_hot_manifest_valid() {
        assert_eq!(EMBEDDED_HOT_HASHES.len(), 948_224);
        let manifest =
            HotManifest::from_bytes(EMBEDDED_HOT_HASHES, ManifestSource::Embedded)
                .expect("embedded hot_hashes.bin must parse cleanly");
        assert_eq!(manifest.source, ManifestSource::Embedded);
        assert_eq!(manifest.entry_count, 59_260);
        assert_eq!(manifest.hot_set.len(), 59_260);
        assert_eq!(manifest.manifest_hash, 0xd357_7556_7dd9_ec90_4db7_1887_d652_8f3d);
        assert!(manifest.selected_disk_bytes <= STORE_CAP_BYTES);
    }

    #[test]
    fn test_manifest_fallback_to_embedded_when_disk_missing_or_corrupt() {
        let dir = std::env::temp_dir().join(format!("larp-hot-fallback-{}", std::process::id()));
        let cache = dir.join("cache");
        let exe = dir.join("exe");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::create_dir_all(&exe).unwrap();

        // Missing in both cache & exe -> falls back to embedded.
        let m1 = load_manifest_with_dirs(Some(&cache), Some(&exe));
        assert_eq!(m1.source, ManifestSource::Embedded);
        assert_eq!(m1.entry_count, 59_260);

        // Corrupt/truncated in both cache & exe -> falls back cleanly to embedded.
        std::fs::write(cache.join(MANIFEST_FILE_NAME), b"DLHOTHSH_CORRUPT").unwrap();
        std::fs::write(exe.join(MANIFEST_FILE_NAME), vec![0u8; 32]).unwrap();
        let m2 = load_manifest_with_dirs(Some(&cache), Some(&exe));
        assert_eq!(m2.source, ManifestSource::Embedded);
        assert_eq!(m2.manifest_hash, 0xd357_7556_7dd9_ec90_4db7_1887_d652_8f3d);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_external_manifest_overrides_embedded() {
        let dir = std::env::temp_dir().join(format!("larp-hot-override-{}", std::process::id()));
        let cache = dir.join("cache");
        let exe = dir.join("exe");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::create_dir_all(&exe).unwrap();

        let (exe_bytes, exe_hash) = encode_manifest(&[111u128, 222u128], STORE_CAP_BYTES, 4096);
        write_atomic_bytes(&exe.join(MANIFEST_FILE_NAME), &exe_bytes).unwrap();
        let m_exe = load_manifest_with_dirs(Some(&cache), Some(&exe));
        assert_eq!(m_exe.source, ManifestSource::ExeDir);
        assert_eq!(m_exe.manifest_hash, exe_hash);
        assert_eq!(m_exe.entry_count, 2);

        let (cache_bytes, cache_hash) = encode_manifest(&[333u128], STORE_CAP_BYTES, 2048);
        write_atomic_bytes(&cache.join(MANIFEST_FILE_NAME), &cache_bytes).unwrap();
        let m_cache = load_manifest_with_dirs(Some(&cache), Some(&exe));
        assert_eq!(m_cache.source, ManifestSource::CacheDir);
        assert_eq!(m_cache.manifest_hash, cache_hash);
        assert_eq!(m_cache.entry_count, 1);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
