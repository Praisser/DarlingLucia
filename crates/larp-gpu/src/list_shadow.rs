//! Per-list COM state shadow, on by default (LARP_LIST_STATE_SHADOW=0 disables).
//! Reset on heap changes, list resets, and foreign recording.

use std::sync::OnceLock;

#[inline(always)]
pub(crate) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_LIST_STATE_SHADOW").as_deref() != Ok("0"))
}

#[derive(Debug, Clone)]
pub(crate) struct ListStateShadow {
    enabled: bool,
    pso: usize,
    topology: u32,
    ibv_va: u64,
    ibv_size: u32,
    ibv_fmt: u32,
    elided: u64,
}

impl Default for ListStateShadow {
    fn default() -> Self {
        Self::new()
    }
}

impl ListStateShadow {
    #[inline]
    pub(crate) fn new() -> Self {
        Self {
            enabled: enabled(),
            pso: 0,
            topology: u32::MAX,
            ibv_va: 0,
            ibv_size: 0,
            ibv_fmt: u32::MAX,
            elided: 0,
        }
    }

    #[inline(always)]
    pub(crate) fn invalidate(&mut self) {
        if !self.enabled {
            return;
        }
        self.pso = 0;
        self.topology = u32::MAX;
        self.ibv_va = 0;
        self.ibv_size = 0;
        self.ibv_fmt = u32::MAX;
    }

    /// Returns `true` if `ptr` is already bound and the COM call can be skipped.
    #[inline]
    pub(crate) fn is_redundant_pso(&mut self, ptr: usize) -> bool {
        if !self.enabled || ptr == 0 {
            self.pso = ptr;
            return false;
        }
        if self.pso == ptr {
            self.elided += 1;
            return true;
        }
        self.pso = ptr;
        false
    }

    #[inline]
    pub(crate) fn is_redundant_topology(&mut self, topo: u32) -> bool {
        if !self.enabled {
            self.topology = topo;
            return false;
        }
        if self.topology == topo {
            self.elided += 1;
            return true;
        }
        self.topology = topo;
        false
    }

    #[inline]
    pub(crate) fn is_redundant_ibv(&mut self, va: u64, size: u32, fmt: u32) -> bool {
        if !self.enabled {
            self.ibv_va = va;
            self.ibv_size = size;
            self.ibv_fmt = fmt;
            return false;
        }
        if self.ibv_va == va && self.ibv_size == size && self.ibv_fmt == fmt {
            self.elided += 1;
            return true;
        }
        self.ibv_va = va;
        self.ibv_size = size;
        self.ibv_fmt = fmt;
        false
    }

    #[allow(dead_code)]
    #[inline]
    pub(crate) fn elided(&self) -> u64 {
        self.elided
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lifecycle_shadow_never_carries_state_across_recordings() {
        for enabled in [false, true] {
            let mut s = ListStateShadow { enabled, ..Default::default() };
            for _ in 0..8 {
                assert!(!s.is_redundant_pso(7));
                assert!(!s.is_redundant_ibv(16, 32, 57));
                assert!(!s.is_redundant_topology(4));
                assert_eq!(s.is_redundant_pso(7), enabled);
                assert_eq!(s.is_redundant_topology(4), enabled);
                assert_eq!(s.is_redundant_ibv(16, 32, 57), enabled);
                assert!(!s.is_redundant_ibv(16, 64, 57));
                assert!(!s.is_redundant_ibv(16, 64, 42));
                assert!(!s.is_redundant_pso(0));
                assert!(!s.is_redundant_pso(7));
                s.invalidate();
            }
        }
    }

    #[test]
    fn shadow_elides_duplicates_and_resets_on_invalidate() {
        let mut s = ListStateShadow { enabled: true, ..ListStateShadow::new() };
        assert!(!s.is_redundant_pso(0x1000));
        assert!(s.is_redundant_pso(0x1000));
        assert!(!s.is_redundant_pso(0x2000));
        assert!(!s.is_redundant_topology(4));
        assert!(s.is_redundant_topology(4));
        assert!(!s.is_redundant_ibv(0x5000, 1024, 57));
        assert!(s.is_redundant_ibv(0x5000, 1024, 57));
        assert_eq!(s.elided(), 3);
        s.invalidate();
        assert!(!s.is_redundant_pso(0x2000));
        assert!(!s.is_redundant_topology(4));
        assert!(!s.is_redundant_ibv(0x5000, 1024, 57));

        // Disabled shadow ignores invalidate and never elides.
        let mut off = ListStateShadow { enabled: false, ..ListStateShadow::new() };
        assert!(!off.is_redundant_pso(0x1000));
        assert!(!off.is_redundant_pso(0x1000));
        off.invalidate();
        assert!(!off.is_redundant_pso(0x1000));

        // Compute PSO shares the hardware PSO slot and invalidates graphics PSO.
        assert!(!s.is_redundant_pso(0x300));
        assert!(!s.is_redundant_pso(0x2000));
        // Invalidate resets the PSO.
        s.invalidate();
        assert!(!s.is_redundant_pso(0x2000));
    }
}