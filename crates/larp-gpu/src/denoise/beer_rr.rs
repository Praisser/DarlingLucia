//! Beer RR (DLSS Ray Reconstruction) policy, scope tracking, and raw-reflection tapping.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

use super::BeerRrScope;

static RAW_REFLECTION: Mutex<Option<(usize, u64)>> = Mutex::new(None);
static GI_SEEN_FRAME: AtomicU64 = AtomicU64::new(0);
static TAPS: AtomicU64 = AtomicU64::new(0);
static SAID_RAW: AtomicBool = AtomicBool::new(false);

pub(crate) fn note_raw_reflection(resource: usize, frame: u64) {
    if resource == 0 {
        return;
    }
    *RAW_REFLECTION.lock().unwrap_or_else(|e| e.into_inner()) = Some((resource, frame));
    TAPS.fetch_add(1, Relaxed);
    if !SAID_RAW.swap(true, Relaxed) {
        tracing::info!(resource = format_args!("{resource:#x}"), "Beer RR: raw reflection radiance tapped before spatial filter");
    }
}

pub(crate) fn note_gi_pass(frame: u64) {
    GI_SEEN_FRAME.store(frame, Relaxed);
}

#[allow(dead_code)]
pub(crate) fn gi_active_for_scope(scope: BeerRrScope, now_frame: u64) -> bool {
    matches!(scope, BeerRrScope::ReflectionsGi | BeerRrScope::Full)
        && GI_SEEN_FRAME.load(Relaxed).saturating_add(4) >= now_frame
}

#[allow(dead_code)]
pub(crate) fn latest_raw_reflection(now_frame: u64) -> Option<usize> {
    let &(res, frame) = RAW_REFLECTION.lock().unwrap_or_else(|e| e.into_inner()).as_ref()?;
    (now_frame.saturating_sub(frame) <= 4).then_some(res)
}

pub(crate) fn release() {
    *RAW_REFLECTION.lock().unwrap_or_else(|e| e.into_inner()) = None;
    GI_SEEN_FRAME.store(0, Relaxed);
}

/// Returns `None` when Beer RR (DLSS-RR) can run on the current system/settings,
/// or a crisp user-facing explanation of why it is unavailable.
pub(crate) fn unavailability_reason() -> Option<String> {
    if !crate::dlss::rr_dll_present() {
        return Some("Requires NVIDIA RTX + DLSS + nvngx_dlssd.dll (missing in bin\\).".to_owned());
    }
    if crate::dlss::upscaler() != crate::dlss::DLSS {
        return Some("Requires DLSS upscaler active (switch Upscaler to DLSS).".to_owned());
    }
    if !crate::rt::active() {
        return Some("Requires Ray Tracing enabled.".to_owned());
    }
    if !crate::dlss::rr_available() {
        return Some("NGX SuperSamplingDenoising unavailable on current GPU/driver.".to_owned());
    }
    None
}
