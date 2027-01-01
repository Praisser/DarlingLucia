//! Clean-room 30-present startup crash guard (`tried_settings.ini`).
//!
//! Marks a newly selected upscaler / Frame Generation / resolution choice
//! before native library initialization and clears the mark after
//! [`REQUIRED_PRESENTS`] successful presents. If the process terminates before
//! the mark clears, the next launch automatically reverts to the last
//! known-good choice.
//!
//! Controlled by `LARP_TRIED_SETTINGS_GUARD` (default `1`; `0`/`off` disables).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::OnceLock;

/// Number of successful presents with the new configuration required before
/// promoting it to known-good and removing the pending mark.
pub const REQUIRED_PRESENTS: u32 = 30;

const FILE_NAME: &str = "tried_settings.ini";

static PRESENTS: AtomicU32 = AtomicU32::new(0);
static PENDING: AtomicBool = AtomicBool::new(false);

/// Returns whether the 30-present crash guard is enabled (`LARP_TRIED_SETTINGS_GUARD`, default ON).
pub fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("LARP_TRIED_SETTINGS_GUARD")
            .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
    })
}

/// Returns the `tried_settings.ini` path beside `settings_path`.
pub fn marker_path(settings_path: &Path) -> PathBuf {
    settings_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(FILE_NAME)
}

/// Checks if a pending mark survived from a crashed previous run.
///
/// If present, returns the saved `group = value` entries and removes the mark
/// file so the caller can revert to the last known-good configuration.
pub fn take_crashed_mark(settings_path: &Path) -> Option<String> {
    if !enabled() {
        return None;
    }
    let path = marker_path(settings_path);
    let text = std::fs::read_to_string(&path).ok()?;
    let _ = std::fs::remove_file(&path);
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// Writes a pending trial mark before initializing a risky graphics option.
pub fn begin_trial(settings_path: &Path, label: &str) -> std::io::Result<()> {
    if !enabled() {
        return Ok(());
    }
    let path = marker_path(settings_path);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("ini.new");
    std::fs::write(&tmp, format!("pending = {label}\n"))?;
    std::fs::rename(&tmp, &path)?;
    PRESENTS.store(0, Relaxed);
    PENDING.store(true, Relaxed);
    Ok(())
}

/// Records one successful present; clears the pending mark once
/// [`REQUIRED_PRESENTS`] presents have succeeded.
pub fn note_present(settings_path: &Path) -> bool {
    if !PENDING.load(Relaxed) {
        return false;
    }
    let count = PRESENTS.fetch_add(1, Relaxed) + 1;
    if count >= REQUIRED_PRESENTS {
        clear_trial(settings_path);
        return true;
    }
    false
}

/// Clears any pending trial mark on clean exit or after promotion.
pub fn clear_trial(settings_path: &Path) {
    if PENDING.swap(false, Relaxed) {
        PRESENTS.store(0, Relaxed);
        let _ = std::fs::remove_file(marker_path(settings_path));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trial_guard_clears_after_30_presents_and_detects_crash() {
        let dir = std::env::temp_dir().join(format!("larp-tried-guard-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let settings = dir.join("settings.ini");

        assert!(take_crashed_mark(&settings).is_none());
        begin_trial(&settings, "upscaler=dlss,mode=balanced").unwrap();
        assert!(marker_path(&settings).exists());

        for _ in 0..(REQUIRED_PRESENTS - 1) {
            assert!(!note_present(&settings));
            assert!(marker_path(&settings).exists());
        }
        assert!(note_present(&settings));
        assert!(!marker_path(&settings).exists());

        // Simulate crash before 30 presents.
        begin_trial(&settings, "fg=dlss").unwrap();
        let crashed = take_crashed_mark(&settings);
        assert_eq!(crashed.as_deref(), Some("pending = fg=dlss"));
        assert!(!marker_path(&settings).exists());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
