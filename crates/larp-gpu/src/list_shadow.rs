//! Per-`HostList` D3D12 COM state shadow cache (`LARP_LIST_STATE_SHADOW=1`, default ON, `=0` disables).
//! Any external raw `ID3D12GraphicsCommandList` access via [`HostList::raw`]
//! unconditionally invalidates this shadow before returning the native list.
//! Elides strictly identical `SetPipelineState`, `IASetPrimitiveTopology`, `IASetIndexBuffer`,
//! and `Set{Graphics,Compute}RootSignature` COM calls while invalidating on `reset()` /
//! `ExecuteIndirect` / `HostList::raw()` escape hatches.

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
    root_sig_gfx: usize,
    root_sig_cmp: usize,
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
            root_sig_gfx: 0,
            root_sig_cmp: 0,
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
        self.root_sig_gfx = 0;
        self.root_sig_cmp = 0;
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
    pub(crate) fn is_redundant_gfx_root_sig(&mut self, ptr: usize) -> bool {
        if !self.enabled || ptr == 0 {
            self.root_sig_gfx = ptr;
            return false;
        }
        if self.root_sig_gfx == ptr {
            self.elided += 1;
            return true;
        }
        self.root_sig_gfx = ptr;
        false
    }

    #[inline]
    pub(crate) fn is_redundant_cmp_root_sig(&mut self, ptr: usize) -> bool {
        if !self.enabled || ptr == 0 {
            self.root_sig_cmp = ptr;
            return false;
        }
        if self.root_sig_cmp == ptr {
            self.elided += 1;
            return true;
        }
        self.root_sig_cmp = ptr;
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

        // Graphics & compute root signatures and shared PSO slot semantics.
        assert!(!s.is_redundant_gfx_root_sig(0x100));
        assert!(s.is_redundant_gfx_root_sig(0x100));
        assert!(!s.is_redundant_cmp_root_sig(0x400));
        assert!(s.is_redundant_cmp_root_sig(0x400));
        // Compute PSO shares the hardware PSO slot and invalidates graphics PSO.
        assert!(!s.is_redundant_pso(0x300));
        assert!(!s.is_redundant_pso(0x2000));
        // Invalidate resets both root signatures and PSO.
        s.invalidate();
        assert!(!s.is_redundant_gfx_root_sig(0x100));
        assert!(!s.is_redundant_cmp_root_sig(0x400));
        assert!(!s.is_redundant_pso(0x2000));
    }
}