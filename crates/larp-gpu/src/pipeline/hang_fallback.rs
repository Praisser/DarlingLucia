//! Last-64 submitted shader/pipeline ring buffer for `DXGI_ERROR_DEVICE_REMOVED`
//! triage (`hang-fallback.txt` + `LARP_HANG_FALLBACK`).

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

const RING_LEN: usize = 64;

struct Ring {
    hashes: [u64; RING_LEN],
    cursor: usize,
    count: usize,
}

impl Ring {
    const fn new() -> Self {
        Self {
            hashes: [0; RING_LEN],
            cursor: 0,
            count: 0,
        }
    }

    fn push(&mut self, hash: u64) {
        if hash == 0 {
            return;
        }
        self.hashes[self.cursor] = hash;
        self.cursor = (self.cursor + 1) % RING_LEN;
        if self.count < RING_LEN {
            self.count += 1;
        }
    }

    fn snapshot(&self) -> Vec<u64> {
        let mut out = Vec::with_capacity(self.count);
        let start = if self.count < RING_LEN {
            0
        } else {
            self.cursor
        };
        for i in 0..self.count {
            let idx = (start + i) % RING_LEN;
            out.push(self.hashes[idx]);
        }
        out
    }
}

static RING: Mutex<Ring> = Mutex::new(Ring::new());
static CACHE_DIR: OnceLock<PathBuf> = OnceLock::new();
static ARMED: AtomicBool = AtomicBool::new(false);
static FALLBACK_HASHES: OnceLock<HashSet<u64>> = OnceLock::new();

pub(crate) fn init(cache_dir: Option<&Path>) {
    let Some(dir) = cache_dir
        .map(Path::to_path_buf)
        .or_else(super::crashed::default_cache_dir)
    else {
        return;
    };
    let _ = CACHE_DIR.set(dir.clone());
    let arm_path = dir.join("hang-fallback.arm");
    let armed_on_disk = arm_path.exists();
    if armed_on_disk {
        let _ = fs::remove_file(&arm_path);
    }
    let env_on = larp_core::switch::on("LARP_HANG_FALLBACK");
    if env_on || armed_on_disk {
        ARMED.store(true, Ordering::Release);
        let txt = dir.join("hang-fallback.txt");
        let mut set = HashSet::new();
        if let Ok(contents) = fs::read_to_string(&txt) {
            for line in contents.lines() {
                let t = line.trim();
                if t.is_empty() || t.starts_with('#') {
                    continue;
                }
                if let Ok(h) = u64::from_str_radix(t.trim_start_matches("0x"), 16) {
                    set.insert(h);
                }
            }
        }
        if !set.is_empty() {
            tracing::info!(
                count = set.len(),
                auto_armed = armed_on_disk,
                "hang fallback: armed with suspect shader hashes from previous device removal"
            );
        }
        let _ = FALLBACK_HASHES.set(set);
    }
}

#[allow(dead_code)]
pub(crate) fn is_armed() -> bool {
    ARMED.load(Ordering::Acquire)
}

#[allow(dead_code)]
pub(crate) fn is_suspect(hash: u64) -> bool {
    FALLBACK_HASHES
        .get()
        .is_some_and(|set| set.contains(&hash))
}

pub(crate) fn record_submitted(hash: u64) {
    if let Ok(mut ring) = RING.lock() {
        ring.push(hash);
    }
}

pub(crate) fn on_device_removed() {
    let Some(dir) = CACHE_DIR.get() else {
        return;
    };
    let snapshot = RING
        .lock()
        .map(|r| r.snapshot())
        .unwrap_or_default();
    if snapshot.is_empty() {
        return;
    }
    let _ = fs::create_dir_all(dir);
    let txt_path = dir.join("hang-fallback.txt");
    let mut body = String::from("# Last 64 submitted pipeline hashes before DXGI_ERROR_DEVICE_REMOVED\n");
    for h in &snapshot {
        body.push_str(&format!("0x{h:016x}\n"));
    }
    let _ = fs::write(&txt_path, body);
    let _ = fs::write(dir.join("hang-fallback.arm"), b"1");
    tracing::warn!(
        count = snapshot.len(),
        path = %txt_path.display(),
        "hang fallback: wrote hang-fallback.txt and armed single-run fallback"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_wraps_at_64_and_preserves_order() {
        let mut ring = Ring::new();
        for i in 1..=80u64 {
            ring.push(i);
        }
        let snap = ring.snapshot();
        assert_eq!(snap.len(), 64);
        assert_eq!(snap[0], 17);
        assert_eq!(snap[63], 80);
    }
}
