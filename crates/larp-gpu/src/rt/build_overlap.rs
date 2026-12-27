//! Range-based barrier overlap between BLAS/TLAS builds (`LARP_RT_BUILD_OVERLAP`, default ON).
//!
//! Tracks destination and scratch byte intervals written by in-flight acceleration structure
//! builds in a batch and emits a UAV barrier only when ranges overlap, when transitioning from
//! bottom-level to top-level builds, or when `LARP_RT_MAX_BATCH` is reached.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::sync::OnceLock;

pub(super) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        crate::perf_flags::parse_default_on_flag(
            std::env::var_os("LARP_RT_BUILD_OVERLAP").as_deref().map(OsStr::new),
        )
    })
}

pub(super) fn max_batch() -> u32 {
    static MOST: OnceLock<u32> = OnceLock::new();
    *MOST.get_or_init(|| batch_of(std::env::var("LARP_RT_MAX_BATCH").ok().as_deref(), 0))
}

fn batch_of(value: Option<&str>, default: u32) -> u32 {
    value.and_then(|v| v.trim().parse().ok()).unwrap_or(default)
}

#[derive(Default)]
struct Ranges(BTreeMap<u64, u64>);

impl Ranges {
    fn overlaps(&self, at: u64, bytes: u64) -> bool {
        bytes != 0
            && self
                .0
                .range(..at.saturating_add(bytes))
                .next_back()
                .is_some_and(|(_, &end)| end > at)
    }

    fn insert(&mut self, at: u64, bytes: u64) {
        if bytes != 0 {
            let end = at.saturating_add(bytes);
            if let Some(prev) = self.0.get_mut(&at) {
                *prev = (*prev).max(end);
            } else {
                self.0.insert(at, end);
            }
        }
    }
}

#[derive(Default)]
pub(super) struct HazardTracker {
    gpu: Ranges,
    saw_bottom: bool,
    run_builds: u32,
}

impl HazardTracker {
    /// Returns `true` if a UAV barrier must be emitted before building `(top, dest, dest_bytes, scratch, scratch_bytes)`.
    pub(super) fn needs_barrier(
        &mut self,
        overlap: bool,
        most: u32,
        top: bool,
        dest: u64,
        dest_bytes: u64,
        scratch: u64,
        scratch_bytes: u64,
    ) -> bool {
        let bottom_to_top = top && self.saw_bottom;
        let full = most != 0 && self.run_builds >= most;
        let hazard = if overlap {
            self.gpu.overlaps(dest, dest_bytes) || self.gpu.overlaps(scratch, scratch_bytes)
        } else {
            self.run_builds > 0
        };
        let wait = bottom_to_top || full || hazard;
        if wait {
            self.gpu = Ranges::default();
            self.saw_bottom = false;
            self.run_builds = 0;
        }
        self.gpu.insert(dest, dest_bytes);
        self.gpu.insert(scratch, scratch_bytes);
        if !top {
            self.saw_bottom = true;
        }
        self.run_builds += 1;
        wait
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_overlapping_bottom_builds_skip_barriers_until_hazard_or_top() {
        let mut t = HazardTracker::default();
        assert!(!t.needs_barrier(true, 0, false, 0x1000, 256, 0x10000, 512));
        assert!(!t.needs_barrier(true, 0, false, 0x2000, 256, 0x11000, 512));
        // Scratch overlap triggers barrier
        assert!(t.needs_barrier(true, 0, false, 0x3000, 256, 0x11100, 512));
        // Bottom -> top transition triggers barrier
        assert!(t.needs_barrier(true, 0, true, 0x4000, 256, 0x12000, 512));
    }

    #[test]
    fn max_batch_and_disabled_overlap_emit_barriers_as_configured() {
        let mut t = HazardTracker::default();
        assert!(!t.needs_barrier(true, 2, false, 0x1000, 256, 0x10000, 256));
        assert!(!t.needs_barrier(true, 2, false, 0x2000, 256, 0x11000, 256));
        assert!(t.needs_barrier(true, 2, false, 0x3000, 256, 0x12000, 256));

        let mut serial = HazardTracker::default();
        assert!(!serial.needs_barrier(false, 0, false, 0x1000, 256, 0x10000, 256));
        assert!(serial.needs_barrier(false, 0, false, 0x2000, 256, 0x11000, 256));
    }

    #[test]
    fn batch_parsing_uses_default_on_invalid() {
        assert_eq!(batch_of(None, 4), 4);
        assert_eq!(batch_of(Some(" 8 "), 4), 8);
        assert_eq!(batch_of(Some("0"), 4), 0);
        assert_eq!(batch_of(Some("-1"), 4), 4);
    }
}
