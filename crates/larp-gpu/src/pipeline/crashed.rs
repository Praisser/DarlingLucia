//! Persistent PSO crash quarantine (`compiling.slots` + `crashed.txt`).
//!
//! Tracks in-flight driver PSO compilations in a 64-slot × 128-byte
//! memory-mapped file (`compiling.slots`). If the driver compiler crashes
//! (hard crash or SEH-caught exception), the offending `(key_hash, stage_flags)`
//! is persisted to `crashed.txt` keyed by driver/build identity so subsequent
//! launches skip the crashing pipeline instead of looping.

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub const SLOT_COUNT: usize = 64;
pub const SLOT_FREE: u32 = 0;
pub const SLOT_COMPILING: u32 = 1;
pub const SLOT_CRASHED: u32 = 2;

#[repr(C)]
pub struct CompileSlot {
    pub state: AtomicU32,
    pub tid: u32,
    pub key_hash: u64,
    pub stage_flags: u32,
    pub reserved: [u8; 108],
}

const _: () = assert!(size_of::<CompileSlot>() == 128);

#[repr(C)]
struct SlotsFile {
    slots: [CompileSlot; SLOT_COUNT],
}

const _: () = assert!(size_of::<SlotsFile>() == SLOT_COUNT * 128);

struct SlotRegion {
    ptr: *mut SlotsFile,
    #[cfg(windows)]
    _mapping: usize,
    _file: File,
}

// SAFETY: SlotsFile is synchronized via atomic `state` transitions (0 -> 1 -> 2/0)
// and per-slot ownership by the claiming thread.
unsafe impl Send for SlotRegion {}
unsafe impl Sync for SlotRegion {}

struct State {
    cache_dir: PathBuf,
    identity: String,
    quarantined: Mutex<HashSet<u64>>,
    slots: Option<SlotRegion>,
}

static STATE: OnceLock<State> = OnceLock::new();
static INITIALIZED: AtomicBool = AtomicBool::new(false);

fn current_tid() -> u32 {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetCurrentThreadId() -> u32;
        }
        unsafe { GetCurrentThreadId() }
    }
    #[cfg(not(windows))]
    {
        0
    }
}

pub(crate) fn default_cache_dir() -> Option<PathBuf> {
    if let Ok(dir) = std::env::var("LARP_CACHE_DIR")
        && !dir.trim().is_empty()
    {
        return Some(PathBuf::from(dir));
    }
    std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("DarlingLucia").join("Cache"))
}

fn open_slots_region(path: &Path) -> Option<SlotRegion> {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .ok()?;
    let target_len = size_of::<SlotsFile>() as u64;
    if file.metadata().ok()?.len() < target_len {
        file.set_len(target_len).ok()?;
    }
    #[cfg(windows)]
    {
        use std::ffi::c_void;
        use std::os::windows::io::AsRawHandle;

        const PAGE_READWRITE: u32 = 0x04;
        const FILE_MAP_ALL_ACCESS: u32 = 0x000F_001F;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn CreateFileMappingW(
                file: *mut c_void,
                attrs: *const c_void,
                protect: u32,
                max_high: u32,
                max_low: u32,
                name: *const u16,
            ) -> *mut c_void;
            fn MapViewOfFile(
                mapping: *mut c_void,
                access: u32,
                off_high: u32,
                off_low: u32,
                bytes: usize,
            ) -> *mut c_void;
            fn CloseHandle(handle: *mut c_void) -> i32;
        }

        let handle = file.as_raw_handle();
        let mapping = unsafe {
            CreateFileMappingW(
                handle,
                std::ptr::null(),
                PAGE_READWRITE,
                0,
                target_len as u32,
                std::ptr::null(),
            )
        };
        if mapping.is_null() {
            return None;
        }
        let view = unsafe { MapViewOfFile(mapping, FILE_MAP_ALL_ACCESS, 0, 0, target_len as usize) };
        if view.is_null() {
            unsafe {
                let _ = CloseHandle(mapping);
            }
            return None;
        }
        Some(SlotRegion {
            ptr: view.cast::<SlotsFile>(),
            _mapping: mapping as usize,
            _file: file,
        })
    }
    #[cfg(not(windows))]
    {
        let _ = file;
        None
    }
}

fn parse_crashed_txt(contents: &str, expected_identity: &str) -> (bool, HashSet<u64>) {
    let mut set = HashSet::new();
    let mut lines = contents.lines();
    let Some(header) = lines.next() else {
        return (false, set);
    };
    let header_id = header.strip_prefix("# identity=").unwrap_or("");
    if header_id != expected_identity {
        return (false, set);
    }
    for line in lines {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let hex_part = trimmed.split_whitespace().next().unwrap_or("");
        if let Ok(h) = u64::from_str_radix(hex_part.trim_start_matches("0x"), 16) {
            set.insert(h);
        }
    }
    (true, set)
}

fn append_crashed_entries(path: &Path, identity: &str, entries: &[(u64, u32)], reset: bool) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let need_header = reset || !path.exists() || fs::metadata(path).map_or(true, |m| m.len() == 0);
    let Ok(mut f) = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(reset)
        .append(!reset)
        .open(path)
    else {
        return;
    };
    if need_header {
        let _ = writeln!(f, "# identity={identity}");
    }
    for &(hash, stages) in entries {
        let _ = writeln!(f, "0x{hash:016x} stages=0x{stages:08x}");
    }
}

/// Initializes the persistent PSO crash quarantine from `cache_dir` and
/// ingests any left-over `COMPILING`/`CRASHED` slots from a previous crashed run.
pub(crate) fn init(cache_dir: Option<&Path>, identity_header: &str) {
    if INITIALIZED.swap(true, Ordering::AcqRel) {
        return;
    }
    let Some(dir) = cache_dir.map(Path::to_path_buf).or_else(default_cache_dir) else {
        return;
    };
    let slots_path = dir.join("compiling.slots");
    let crashed_path = dir.join("crashed.txt");
    let region = open_slots_region(&slots_path);

    let mut quarantined = HashSet::new();
    let mut reset_file = false;
    if let Ok(contents) = fs::read_to_string(&crashed_path) {
        let (valid_id, existing) = parse_crashed_txt(&contents, identity_header);
        if valid_id {
            quarantined = existing;
        } else {
            reset_file = true;
            tracing::info!(
                identity = identity_header,
                "pso quarantine: driver/build identity changed, clearing previous crashed.txt to retest"
            );
        }
    }

    let mut newly_crashed = Vec::new();
    if let Some(ref reg) = region {
        let slots = unsafe { &(*reg.ptr).slots };
        for slot in slots {
            let st = slot.state.load(Ordering::Acquire);
            if st == SLOT_COMPILING || st == SLOT_CRASHED {
                if slot.key_hash != 0 && quarantined.insert(slot.key_hash) {
                    newly_crashed.push((slot.key_hash, slot.stage_flags));
                }
                slot.state.store(SLOT_FREE, Ordering::Release);
            }
        }
    }

    if reset_file || !newly_crashed.is_empty() {
        let all: Vec<(u64, u32)> = newly_crashed.clone();
        if reset_file && all.is_empty() {
            append_crashed_entries(&crashed_path, identity_header, &[], true);
        } else {
            append_crashed_entries(&crashed_path, identity_header, &all, reset_file);
        }
        if !newly_crashed.is_empty() {
            tracing::warn!(
                count = newly_crashed.len(),
                total = quarantined.len(),
                "pso quarantine: ingested crashed compilations from previous run into crashed.txt"
            );
        }
    } else if !quarantined.is_empty() {
        tracing::info!(
            count = quarantined.len(),
            "pso quarantine: loaded quarantined pipeline keys from crashed.txt"
        );
    }

    let _ = STATE.set(State {
        cache_dir: dir,
        identity: identity_header.to_owned(),
        quarantined: Mutex::new(quarantined),
        slots: region,
    });
}

pub(crate) fn is_quarantined(key_hash: u64) -> bool {
    let Some(st) = STATE.get() else {
        return false;
    };
    st.quarantined
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&key_hash)
}

/// Marks any active `COMPILING` slot belonging to `tid` as `CRASHED`.
pub(crate) fn mark_tid_crashed(tid: u32) {
    let Some(st) = STATE.get() else {
        return;
    };
    let Some(ref reg) = st.slots else {
        return;
    };
    let slots = unsafe { &(*reg.ptr).slots };
    let mut newly = Vec::new();
    for slot in slots {
        if slot.state.load(Ordering::Acquire) == SLOT_COMPILING && slot.tid == tid {
            slot.state.store(SLOT_CRASHED, Ordering::Release);
            if slot.key_hash != 0 {
                let mut q = st.quarantined.lock().unwrap_or_else(|e| e.into_inner());
                if q.insert(slot.key_hash) {
                    newly.push((slot.key_hash, slot.stage_flags));
                }
            }
        }
    }
    if !newly.is_empty() {
        let crashed_path = st.cache_dir.join("crashed.txt");
        append_crashed_entries(&crashed_path, &st.identity, &newly, false);
    }
}

/// Records an SEH-caught or fatal pipeline compile failure directly.
pub(crate) fn record_current_thread_crash(key_hash: u64, stage_flags: u32) {
    mark_tid_crashed(current_tid());
    let Some(st) = STATE.get() else {
        return;
    };
    let inserted = {
        let mut q = st.quarantined.lock().unwrap_or_else(|e| e.into_inner());
        q.insert(key_hash)
    };
    if inserted {
        let crashed_path = st.cache_dir.join("crashed.txt");
        append_crashed_entries(&crashed_path, &st.identity, &[(key_hash, stage_flags)], false);
    }
}

/// RAII guard for a single D3D12 PSO compilation in `compiling.slots`.
pub(crate) struct CompileGuard {
    slot_idx: Option<usize>,
}

impl CompileGuard {
    pub(crate) fn enter(key_hash: u64, stage_flags: u32) -> Self {
        let Some(st) = STATE.get() else {
            return Self { slot_idx: None };
        };
        let Some(ref reg) = st.slots else {
            return Self { slot_idx: None };
        };
        let slots = unsafe { &(*reg.ptr).slots };
        let tid = current_tid();
        for (idx, slot) in slots.iter().enumerate() {
            if slot
                .state
                .compare_exchange(SLOT_FREE, SLOT_COMPILING, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                // Write metadata after claiming; state is COMPILING so if we crash
                // after this point, the key_hash is recorded.
                unsafe {
                    let s = &mut *(&raw const *slot as *mut CompileSlot);
                    s.tid = tid;
                    s.key_hash = key_hash;
                    s.stage_flags = stage_flags;
                }
                std::sync::atomic::fence(Ordering::Release);
                return Self {
                    slot_idx: Some(idx),
                };
            }
        }
        Self { slot_idx: None }
    }
}

impl Drop for CompileGuard {
    fn drop(&mut self) {
        let Some(idx) = self.slot_idx else {
            return;
        };
        let Some(st) = STATE.get() else {
            return;
        };
        let Some(ref reg) = st.slots else {
            return;
        };
        let slot = unsafe { &(*reg.ptr).slots[idx] };
        // Only clear FREE if still COMPILING (keep CRASHED if SEH/VEH marked it).
        let _ = slot.state.compare_exchange(
            SLOT_COMPILING,
            SLOT_FREE,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }
}

pub(crate) fn key_hash_of(name: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in name.as_bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x1000_0000_01b3);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compile_slot_layout_and_parse_identity() {
        assert_eq!(size_of::<CompileSlot>(), 128);
        let sample = "# identity=drv1:v5\n0x0000000000001234 stages=0x00000003\n";
        let (ok, set) = parse_crashed_txt(sample, "drv1:v5");
        assert!(ok);
        assert!(set.contains(&0x1234));
        let (ok2, set2) = parse_crashed_txt(sample, "drv2:v5");
        assert!(!ok2);
        assert!(set2.is_empty());
    }
}
