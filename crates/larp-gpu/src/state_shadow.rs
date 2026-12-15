//! Intra-frame `HostList` D3D12 recording state shadow (`LARP_HOST_STATE_SHADOW`)
//! and barrier coalescing toggle (`LARP_BARRIER_COALESCE`).
//!
//! Strictly intra-frame: every `HostList::reset`, `HostList::clear`, or `ClearState`
//! clears all shadowed state. Root descriptor table caches are invalidated on
//! `SetDescriptorHeaps` AND on the corresponding `Set*RootSignature`.

use std::sync::OnceLock;

/// Whether intra-frame `HostList` D3D12 state shadowing is enabled
/// (`LARP_HOST_STATE_SHADOW`, default ON; `0`/`off`/`false`/`no` disables).
pub(crate) fn shadow_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("LARP_HOST_STATE_SHADOW")
            .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
    })
}

/// Whether `HostList` barrier batching/coalescing is enabled
/// (`LARP_BARRIER_COALESCE`, default ON; `0`/`off`/`false`/`no` disables).
pub(crate) fn barrier_coalesce_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("LARP_BARRIER_COALESCE")
            .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
    })
}

const MAX_ROOT_PARAMS: usize = 64;
const MAX_VB_SLOTS: usize = 32;

/// Intra-frame shadow of D3D12 command-list state on a single `HostList`.
#[derive(Debug)]
pub(crate) struct StateShadow {
    gfx_root_sig: usize,
    cmp_root_sig: usize,
    gfx_tables: [Option<u64>; MAX_ROOT_PARAMS],
    cmp_tables: [Option<u64>; MAX_ROOT_PARAMS],
    heaps: Option<[usize; 2]>,
    vbvs: [Option<(u64, u32, u32)>; MAX_VB_SLOTS],
    ibv: Option<(u64, u32, u32)>,
    viewports: Option<Vec<[u32; 6]>>,
    scissors: Option<Vec<[i32; 4]>>,
    blend_factor: Option<Option<[u32; 4]>>,
    stencil_ref: Option<u32>,
}

impl StateShadow {
    pub(crate) const fn new() -> Self {
        Self {
            gfx_root_sig: 0,
            cmp_root_sig: 0,
            gfx_tables: [None; MAX_ROOT_PARAMS],
            cmp_tables: [None; MAX_ROOT_PARAMS],
            heaps: None,
            vbvs: [None; MAX_VB_SLOTS],
            ibv: None,
            viewports: None,
            scissors: None,
            blend_factor: None,
            stencil_ref: None,
        }
    }

    /// Clears all shadowed state (called on `HostList::reset`, `HostList::clear`, `ClearState`).
    pub(crate) fn reset(&mut self) {
        self.gfx_root_sig = 0;
        self.cmp_root_sig = 0;
        self.gfx_tables = [None; MAX_ROOT_PARAMS];
        self.cmp_tables = [None; MAX_ROOT_PARAMS];
        self.heaps = None;
        self.vbvs = [None; MAX_VB_SLOTS];
        self.ibv = None;
        self.viewports = None;
        self.scissors = None;
        self.blend_factor = None;
        self.stencil_ref = None;
    }

    /// Records `SetDescriptorHeaps`. Returns `true` if the host call must be emitted.
    /// Always clears both graphics and compute root signatures and root descriptor table caches when heaps change.
    pub(crate) fn set_heaps(&mut self, heaps: [usize; 2]) -> bool {
        if self.heaps == Some(heaps) {
            return false;
        }
        self.heaps = Some(heaps);
        self.gfx_root_sig = 0;
        self.cmp_root_sig = 0;
        self.gfx_tables = [None; MAX_ROOT_PARAMS];
        self.cmp_tables = [None; MAX_ROOT_PARAMS];
        true
    }

    /// Invalidates cached heaps, root signatures, and root descriptor tables
    /// (e.g. when a foreign/internal pass changes heaps).
    pub(crate) fn invalidate_heaps_and_tables(&mut self) {
        self.heaps = None;
        self.gfx_root_sig = 0;
        self.cmp_root_sig = 0;
        self.gfx_tables = [None; MAX_ROOT_PARAMS];
        self.cmp_tables = [None; MAX_ROOT_PARAMS];
    }

    /// Invalidates compute root signature and compute root descriptor tables
    /// (e.g. after an internal compute pass ran directly on `list.list`).
    pub(crate) fn invalidate_compute(&mut self) {
        self.cmp_root_sig = 0;
        self.cmp_tables = [None; MAX_ROOT_PARAMS];
    }

    /// Records `Set*RootSignature`. Returns `true` if the host call must be emitted.
    /// Always clears the corresponding pipeline's cached root descriptor tables on change.
    pub(crate) fn set_root_sig(&mut self, compute: bool, ptr: usize) -> bool {
        let cur = if compute { &mut self.cmp_root_sig } else { &mut self.gfx_root_sig };
        if *cur == ptr {
            return false;
        }
        *cur = ptr;
        if compute {
            self.cmp_tables = [None; MAX_ROOT_PARAMS];
        } else {
            self.gfx_tables = [None; MAX_ROOT_PARAMS];
        }
        true
    }

    /// Records `Set*RootDescriptorTable`. Returns `true` if the host call must be emitted.
    pub(crate) fn set_root_table(&mut self, compute: bool, param: u32, gpu_ptr: u64) -> bool {
        let idx = param as usize;
        if idx >= MAX_ROOT_PARAMS {
            return true;
        }
        let tables = if compute { &mut self.cmp_tables } else { &mut self.gfx_tables };
        if tables[idx] == Some(gpu_ptr) {
            return false;
        }
        tables[idx] = Some(gpu_ptr);
        true
    }

    /// Records `IASetVertexBuffers(start_slot, views)`. Returns `true` if the host call must be emitted.
    /// Validates the full slot range `[start_slot, start_slot + views.len())`.
    pub(crate) fn set_vbvs(&mut self, start_slot: u32, views: &[(u64, u32, u32)]) -> bool {
        let start = start_slot as usize;
        if views.is_empty() {
            return false;
        }
        if start + views.len() > MAX_VB_SLOTS {
            return true;
        }
        let mut same = true;
        for (i, &v) in views.iter().enumerate() {
            if self.vbvs[start + i] != Some(v) {
                same = false;
                break;
            }
        }
        if same {
            return false;
        }
        for (i, &v) in views.iter().enumerate() {
            self.vbvs[start + i] = Some(v);
        }
        true
    }

    /// Records `IASetIndexBuffer`. Returns `true` if the host call must be emitted.
    pub(crate) fn set_ibv(&mut self, va: u64, size: u32, format_raw: u32) -> bool {
        let val = (va, size, format_raw);
        if self.ibv == Some(val) {
            return false;
        }
        self.ibv = Some(val);
        true
    }

    /// Records `RSSetViewports` comparing every float field via `f32::to_bits()` and slice length.
    pub(crate) fn set_viewports(&mut self, viewports: &[[u32; 6]]) -> bool {
        if let Some(prev) = self.viewports.as_deref()
            && prev == viewports
        {
            return false;
        }
        let dst = self.viewports.get_or_insert_with(Vec::new);
        dst.clear();
        dst.extend_from_slice(viewports);
        true
    }

    /// Records `RSSetScissorRects`. Returns `true` if the host call must be emitted.
    pub(crate) fn set_scissors(&mut self, rects: &[[i32; 4]]) -> bool {
        if let Some(prev) = self.scissors.as_deref()
            && prev == rects
        {
            return false;
        }
        let dst = self.scissors.get_or_insert_with(Vec::new);
        dst.clear();
        dst.extend_from_slice(rects);
        true
    }

    /// Records `OMSetBlendFactor` comparing floats via `f32::to_bits()`.
    pub(crate) fn set_blend_factor(&mut self, factor: Option<[u32; 4]>) -> bool {
        if self.blend_factor == Some(factor) {
            return false;
        }
        self.blend_factor = Some(factor);
        true
    }

    /// Records `OMSetStencilRef`. Returns `true` if the host call must be emitted.
    pub(crate) fn set_stencil_ref(&mut self, reference: u32) -> bool {
        if self.stencil_ref == Some(reference) {
            return false;
        }
        self.stencil_ref = Some(reference);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::StateShadow;

    #[test]
    fn root_sig_and_heap_changes_invalidate_tables() {
        let mut s = StateShadow::new();
        assert!(s.set_root_sig(false, 0x100));
        assert!(!s.set_root_sig(false, 0x100));
        assert!(s.set_root_table(false, 2, 0x2000));
        assert!(!s.set_root_table(false, 2, 0x2000));
        assert!(s.set_root_sig(true, 0x300));
        assert!(s.set_root_table(true, 1, 0x4000));
        assert!(!s.set_root_table(true, 1, 0x4000));

        // Changing graphics root sig clears only graphics tables.
        assert!(s.set_root_sig(false, 0x101));
        assert!(s.set_root_table(false, 2, 0x2000));
        assert!(!s.set_root_table(true, 1, 0x4000));

        // Changing descriptor heaps clears BOTH root signatures and graphics/compute tables.
        assert!(s.set_heaps([0xAAA, 0]));
        assert!(!s.set_heaps([0xAAA, 0]));
        assert!(s.set_root_sig(false, 0x101));
        assert!(s.set_root_sig(true, 0x300));
        assert!(s.set_root_table(false, 2, 0x2000));
        assert!(s.set_root_table(true, 1, 0x4000));

        // Invalidating compute clears only compute root sig and tables.
        assert!(!s.set_root_table(false, 2, 0x2000));
        assert!(!s.set_root_table(true, 1, 0x4000));
        s.invalidate_compute();
        assert!(s.set_root_sig(true, 0x300));
        assert!(s.set_root_table(true, 1, 0x4000));
        assert!(!s.set_root_table(false, 2, 0x2000));

        // Reset clears everything.
        s.reset();
        assert!(s.set_root_sig(false, 0x101));
        assert!(s.set_heaps([0xAAA, 0]));
    }

    #[test]
    fn multi_slot_vbv_ibv_and_viewport_bits() {
        let mut s = StateShadow::new();
        let v0 = (0x1000, 64, 16);
        let v1 = (0x2000, 128, 32);
        assert!(s.set_vbvs(0, &[v0, v1]));
        assert!(!s.set_vbvs(0, &[v0, v1]));
        // Changing slot 1 must emit even though slot 0 is identical.
        let v1b = (0x2000, 128, 36);
        assert!(s.set_vbvs(0, &[v0, v1b]));
        assert!(!s.set_vbvs(1, &[v1b]));

        assert!(s.set_ibv(0x5000, 256, 57));
        assert!(!s.set_ibv(0x5000, 256, 57));
        assert!(s.set_ibv(0x5000, 256, 42));

        // Distinguish +0.0 vs -0.0 and slice length for viewports.
        let pos_zero = [0.0f32.to_bits(), 0, 100.0f32.to_bits(), 100.0f32.to_bits(), 0, 1.0f32.to_bits()];
        let neg_zero = [(-0.0f32).to_bits(), 0, 100.0f32.to_bits(), 100.0f32.to_bits(), 0, 1.0f32.to_bits()];
        assert!(s.set_viewports(&[pos_zero]));
        assert!(!s.set_viewports(&[pos_zero]));
        assert!(s.set_viewports(&[neg_zero]));
        assert!(s.set_viewports(&[neg_zero, pos_zero]));
        assert!(!s.set_viewports(&[neg_zero, pos_zero]));

        assert!(s.set_blend_factor(Some([1.0f32.to_bits(); 4])));
        assert!(!s.set_blend_factor(Some([1.0f32.to_bits(); 4])));
        assert!(s.set_stencil_ref(7));
        assert!(!s.set_stencil_ref(7));
        s.reset();
        assert!(s.set_stencil_ref(7));
    }
}
