//! Deterministic, superset-only 4-tier Mesh Shader output pruning (`LARP_MESH_PRUNE`).
//!
//! When a translated Mesh Shader's unpruned output payload exceeds D3D12's
//! 32 KiB limit (`container::MESH_OUTPUT_LIMIT`), pruning unused non-SV
//! output rows to match the paired Pixel Shader's consumed row masks restores
//! Ampere SM 8.6 occupancy (> 1 TG/SM) and avoids oversized output allocations.
//!
//! Safety invariants:
//! 1. **Superset-only 4-tier quantization:** `quantize_prune_tier` maps any
//!    `(ms_vtx, ms_prim, ps_vtx, ps_prim)` to at most 4 discrete tiers per MS
//!    hash (Tier 0: minimal, Tier 1: low 4 rows, Tier 2: low 12 rows, Tier 3:
//!    full unpruned). Quantization may ONLY widen kept rows, NEVER drop a row
//!    the Pixel Shader reads.
//! 2. **Hard invariant:** `(kept_vtx & ps_vtx) == ps_vtx` and
//!    `(kept_prim & ps_prim) == ps_prim` always.
//! 3. **Deterministic keys:** `prune_key(ms_hash, tier)` gives stable shader
//!    cache / blob / warm-manifest keys with zero worker races.

use std::cell::RefCell;
use std::sync::OnceLock;

use super::container::{SigElement, mesh_output_bytes};

/// Default minimum mesh-shader output payload size (bytes) eligible for pruning.
pub const DEFAULT_MESH_PRUNE_MIN_BYTES: u64 = 4096;

/// Maximum discrete prune tiers per mesh shader hash.
pub const MAX_PRUNE_TIERS: u8 = 4;

/// Non-SV row masks for each quantization tier (Tier 3 = full MS mask).
const TIER_MASKS: [u64; 3] = [
    0x0000, // Tier 0: SV/position-only
    0x000F, // Tier 1: basic UV/normal subset (rows 0..4)
    0x0FFF, // Tier 2: extended attributes (rows 0..12)
];

const OUTPUT_STORES: [i64; 2] = [5, 171];
const PRIMITIVE_STORES: [i64; 1] = [172];
const INPUT_READS: [i64; 5] = [4, 87, 88, 89, 137];

/// Bitmask of kept non-SV output/input rows passed to shader translation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct OutputPruneMask {
    pub kept_vtx_mask: u64,
    pub kept_prim_mask: u64,
}

thread_local! {
    static PRUNE: RefCell<Option<OutputPruneMask>> = const { RefCell::new(None) };
}

/// Runs `f` with an active mesh-output prune mask on the current thread.
pub fn with_pruned_outputs<T>(mask: Option<OutputPruneMask>, f: impl FnOnce() -> T) -> T {
    struct Restore(Option<OutputPruneMask>);
    impl Drop for Restore {
        fn drop(&mut self) {
            PRUNE.set(self.0);
        }
    }
    let _restore = Restore(PRUNE.replace(mask));
    f()
}

pub(crate) fn pruned_outputs() -> Option<OutputPruneMask> {
    PRUNE.with_borrow(|m| *m)
}

/// Returns whether `LARP_MESH_PRUNE` is enabled (default ON).
pub fn mesh_prune_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let off = std::env::var("LARP_MESH_PRUNE").is_ok_and(|v| {
            let v = v.trim();
            v == "0" || v.eq_ignore_ascii_case("off") || v.eq_ignore_ascii_case("false")
        });
        !off
    })
}

/// Returns the minimum mesh-shader output payload size (bytes) eligible for pruning,
/// configurable via `LARP_MESH_PRUNE_MIN_BYTES` (default `4096`; `0` prunes all eligible).
pub fn mesh_prune_min_bytes() -> u64 {
    static MIN: OnceLock<u64> = OnceLock::new();
    *MIN.get_or_init(|| {
        std::env::var("LARP_MESH_PRUNE_MIN_BYTES")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(DEFAULT_MESH_PRUNE_MIN_BYTES)
    })
}

/// Pure deterministic 4-tier superset-only quantization.
///
/// Returns `(tier, kept_vtx_mask, kept_prim_mask)`. Guarantees:
/// - `tier < MAX_PRUNE_TIERS`
/// - `(kept_vtx_mask & ps_vtx_mask) == ps_vtx_mask`
/// - `(kept_prim_mask & ps_prim_mask) == ps_prim_mask`
/// - `kept_vtx_mask & !ms_vtx_mask == 0` (when `ps_vtx_mask` is a subset of `ms_vtx_mask`)
#[inline]
pub fn quantize_prune_tier(
    ms_vtx_mask: u64,
    ms_prim_mask: u64,
    ps_vtx_mask: u64,
    ps_prim_mask: u64,
) -> (u8, u64, u64) {
    let need_vtx = ps_vtx_mask;
    let need_prim = ps_prim_mask;
    for (tier, &cap) in TIER_MASKS.iter().enumerate() {
        let vtx_fits = (need_vtx & !cap) == 0;
        let prim_fits = (need_prim & !cap) == 0;
        if vtx_fits && prim_fits {
            let kept_vtx = (ms_vtx_mask & cap) | need_vtx;
            let kept_prim = (ms_prim_mask & cap) | need_prim;
            debug_assert_eq!(kept_vtx & ps_vtx_mask, ps_vtx_mask);
            debug_assert_eq!(kept_prim & ps_prim_mask, ps_prim_mask);
            return (tier as u8, kept_vtx, kept_prim);
        }
    }
    let kept_vtx = ms_vtx_mask | need_vtx;
    let kept_prim = ms_prim_mask | need_prim;
    debug_assert_eq!(kept_vtx & ps_vtx_mask, ps_vtx_mask);
    debug_assert_eq!(kept_prim & ps_prim_mask, ps_prim_mask);
    (3, kept_vtx, kept_prim)
}

/// Deterministic FNV-1a key identifying `(ms_hash, tier)` for cache/manifest persistence.
#[inline]
pub fn prune_key(ms_hash: &str, tier: u8) -> u64 {
    debug_assert!(tier < MAX_PRUNE_TIERS);
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in ms_hash.as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h ^= u64::from(tier) | 0x5000;
    h.wrapping_mul(0x0100_0000_01b3)
}

/// Safety gate deciding whether a Mesh Shader may be pruned.
///
/// Rejects embedded replacements, dynamic output indexing, clip/cull distances,
/// and statically unknown Pixel Shader input masks.
#[inline]
pub fn eligible_for_prune(
    is_replaced: bool,
    dynamic_outputs: bool,
    uses_clip_or_cull: bool,
    ps_mask_known: bool,
) -> bool {
    mesh_prune_enabled()
        && !is_replaced
        && !dynamic_outputs
        && !uses_clip_or_cull
        && ps_mask_known
}

#[inline]
fn is_clip_or_cull(e: &SigElement) -> bool {
    matches!(e.kind, 6 | 7)
}

#[inline]
fn keep_element(e: &SigElement, kept_mask: u64) -> bool {
    e.kind != 0 || e.row.is_none_or(|r| r < 64 && (kept_mask & (1u64 << r)) != 0)
}

/// Filters non-SV signature elements according to `kept_mask`, always preserving
/// system-value elements (`e.kind != 0`). Returns `(kept_elements, dropped_count)`.
pub(crate) fn filter_signature(elements: &[SigElement], kept_mask: u64) -> (Vec<SigElement>, usize) {
    let mut out = Vec::with_capacity(elements.len());
    let mut dropped = 0usize;
    for e in elements {
        if keep_element(e, kept_mask) {
            out.push(e.clone());
        } else {
            dropped += 1;
        }
    }
    (out, dropped)
}

fn new_ids(elements: &[SigElement], kept_mask: u64, only_unused: bool) -> Vec<Option<u32>> {
    let mut next = 0u32;
    elements
        .iter()
        .map(|e| {
            let keep = keep_element(e, kept_mask) || (only_unused && e.usage != 0);
            keep.then(|| {
                let id = next;
                next += 1;
                id
            })
        })
        .collect()
}

fn apply_map(list: &mut Vec<SigElement>, map: &[Option<u32>]) {
    let mut ids = map.iter();
    list.retain(|_| ids.next().is_some_and(Option::is_some));
}

pub(crate) fn can_prune_mesh(
    outputs: &[SigElement],
    prims: &[SigElement],
    mesh: Option<super::shader::Mesh>,
) -> bool {
    mesh.is_some()
        && !outputs.iter().any(is_clip_or_cull)
        && !prims.iter().any(is_clip_or_cull)
        && outputs.iter().all(|e| e.kind != 0 || e.row.is_none_or(|r| r < 64))
        && prims.iter().all(|e| e.kind != 0 || e.row.is_none_or(|r| r < 64))
}

/// Computes `(ms_vtx_mask, ms_prim_mask, ms_output_bytes, ms_prune_eligible)` for a Mesh Shader.
pub(crate) fn ms_output_info(
    outputs: &[SigElement],
    prims: &[SigElement],
    mesh: Option<super::shader::Mesh>,
) -> (u64, u64, u64, bool) {
    let Some(m) = mesh else {
        return (0, 0, 0, false);
    };
    let bytes = mesh_output_bytes(outputs, prims, m.max_vertices, m.max_primitives);
    let eligible = can_prune_mesh(outputs, prims, Some(m));
    (row_mask(outputs), row_mask(prims), bytes, eligible)
}

/// Computes `(ps_consumed_vtx, ps_consumed_prim, ps_mask_known)` for a Pixel Shader.
///
/// `interp == 1` (`nointerpolation`) may originate from either `OSG1` or `PSG1`,
/// so its row bit is conservatively set in both masks.
pub(crate) fn ps_consumed_masks(inputs: &[SigElement], is_pixel: bool) -> (u64, u64, bool) {
    if !is_pixel {
        return (0, 0, false);
    }
    let mut vtx = 0u64;
    let mut prim = 0u64;
    for e in inputs {
        if is_clip_or_cull(e) {
            return (0, 0, false);
        }
        if e.kind == 0 && e.usage != 0 {
            let Some(r) = e.row else {
                return (0, 0, false);
            };
            if r >= 64 {
                return (0, 0, false);
            }
            let bit = 1u64 << r;
            if e.interp == 1 {
                vtx |= bit;
                prim |= bit;
            } else {
                vtx |= bit;
            }
        }
    }
    (vtx, prim, true)
}

/// Applies the active thread-local [`OutputPruneMask`] to `s` before `Shader::finish()`
/// runs optimisation/DCE and signature emission.
pub(crate) fn leave_out(s: &mut super::shader::Shader) -> Result<usize, &'static str> {
    let Some(mask) = pruned_outputs() else {
        return Ok(0);
    };
    if s.pixel {
        if s.inputs.iter().any(is_clip_or_cull) {
            return Ok(0);
        }
        let combined = mask.kept_vtx_mask | mask.kept_prim_mask;
        let map = new_ids(&s.inputs, combined, true);
        if map.iter().all(Option::is_some) {
            return Ok(0);
        }
        let dropped = map.iter().filter(|m| m.is_none()).count();
        s.m.renumber_sig_ids(&INPUT_READS, &map, false)?;
        apply_map(&mut s.inputs, &map);
        return Ok(dropped);
    }
    let Some(m) = s.mesh else {
        return Ok(0);
    };
    if !can_prune_mesh(&s.outputs, &s.prims, Some(m)) {
        return Ok(0);
    }
    if mesh_output_bytes(&s.outputs, &s.prims, m.max_vertices, m.max_primitives) < mesh_prune_min_bytes() {
        return Ok(0);
    }
    let v_map = new_ids(&s.outputs, mask.kept_vtx_mask, false);
    let p_map = new_ids(&s.prims, mask.kept_prim_mask, false);
    let dropped_v = v_map.iter().filter(|x| x.is_none()).count();
    let dropped_p = p_map.iter().filter(|x| x.is_none()).count();
    if dropped_v == 0 && dropped_p == 0 {
        return Ok(0);
    }
    if dropped_v > 0 {
        s.m.renumber_sig_ids(&OUTPUT_STORES, &v_map, true)?;
    }
    if dropped_p > 0 {
        s.m.renumber_sig_ids(&PRIMITIVE_STORES, &p_map, true)?;
    }
    // Both validations succeeded; commit the signature reductions.
    if dropped_v > 0 {
        apply_map(&mut s.outputs, &v_map);
    }
    if dropped_p > 0 {
        apply_map(&mut s.prims, &p_map);
    }
    Ok(dropped_v + dropped_p)
}

fn row_mask(elements: &[SigElement]) -> u64 {
    let mut mask = 0u64;
    for e in elements {
        if e.kind == 0
            && let Some(r) = e.row
            && r < 64
        {
            mask |= 1u64 << r;
        }
    }
    mask
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dxbc::{Container, FourCC};
    use crate::emit::bitcode::{Attr, Bin};
    use crate::emit::shader::{Mesh, Shader};

    fn sig(name: &str, index: u32, kind: u8, interp: u8, row: u32, cols: u8) -> SigElement {
        SigElement {
            name: name.to_string(),
            index,
            kind,
            comp: 9,
            interp,
            row: Some(row),
            col: 0,
            cols,
            usage: (1u8 << cols) - 1,
            half: false,
        }
    }

    #[test]
    fn quantize_prune_tier_is_superset_and_bounded() {
        let ms_vtx = 0xFFFF_FFFF;
        let ms_prim = 0xFF;

        // Tier 0: PS reads no non-SV rows.
        let (t0, kv0, kp0) = quantize_prune_tier(ms_vtx, ms_prim, 0, 0);
        assert_eq!(t0, 0);
        assert_eq!((kv0, kp0), (0, 0));

        // Tier 1: PS reads row 2 (within 0x000F).
        let (t1, kv1, kp1) = quantize_prune_tier(ms_vtx, ms_prim, 1 << 2, 0);
        assert_eq!(t1, 1);
        assert_eq!(kv1 & (1 << 2), 1 << 2);
        assert_eq!(kp1, 0x0F);

        // Tier 2: PS reads row 7 (within 0x0FFF).
        let (t2, kv2, kp2) = quantize_prune_tier(ms_vtx, ms_prim, 1 << 7, 1 << 5);
        assert_eq!(t2, 2);
        assert_eq!(kv2 & (1 << 7), 1 << 7);
        assert_eq!(kp2 & (1 << 5), 1 << 5);

        // Tier 3: PS reads row 14 (outside 0x0FFF -> full MS mask).
        let (t3, kv3, kp3) = quantize_prune_tier(ms_vtx, ms_prim, 1 << 14, 0);
        assert_eq!(t3, 3);
        assert_eq!(kv3, ms_vtx);
        assert_eq!(kp3, ms_prim);
    }

    #[test]
    fn prune_key_distinguishes_tiers_deterministically() {
        let k0 = prune_key("deadbeef12345678", 0);
        let k1 = prune_key("deadbeef12345678", 1);
        let k2 = prune_key("deadbeef12345678", 2);
        let k3 = prune_key("deadbeef12345678", 3);
        assert_eq!(k0, prune_key("deadbeef12345678", 0));
        assert_ne!(k0, k1);
        assert_ne!(k1, k2);
        assert_ne!(k2, k3);
    }

    #[test]
    fn eligible_for_prune_enforces_all_safety_bailouts() {
        assert!(!eligible_for_prune(true, false, false, true));
        assert!(!eligible_for_prune(false, true, false, true));
        assert!(!eligible_for_prune(false, false, true, true));
        assert!(!eligible_for_prune(false, false, false, false));
        if mesh_prune_enabled() {
            assert!(eligible_for_prune(false, false, false, true));
        }
    }

    #[test]
    fn real_mesh_leave_out_and_dce_shrinks_dxil_and_preserves_ps_rows() {
        let build_mesh = |prune: Option<OutputPruneMask>| -> Vec<u8> {
            let mut s = Shader::new(false);
            s.threads = Some([32, 1, 1]);
            // 128 vertices * 6 vec4s (24 scalars * 4B = 12,288B) + 64 prims * 1 vec4 (1,024B)
            // = 13,312 B (strictly between 4 KiB threshold and 32 KiB D3D12 limit).
            s.mesh = Some(Mesh {
                max_vertices: 128,
                max_primitives: 64,
                topology: 2,
            });
            s.outputs.push(sig("SV_Position", 0, 3, 4, 0, 4));
            for r in 1..=5u32 {
                s.outputs.push(sig("TEXCOORD", r - 1, 0, 2, r, 4));
            }
            s.prims.push(sig("COLOR", 0, 0, 1, 0, 4));

            let b = s.entry;
            let zero_i = s.m.i32(0);
            let one_i = s.m.i32(1);
            let two_i = s.m.i32(2);
            let v128 = s.m.i32(128);
            let p64 = s.m.i32(64);
            s.op(b, "setMeshOutputCounts", Attr::NoUnwind, s.t.void, 168, &[v128, p64]);
            s.op(b, "emitIndices", Attr::NoUnwind, s.t.void, 169, &[zero_i, zero_i, one_i, two_i]);

            let tid = s.op(b, "threadIdInGroup.i32", Attr::ReadNone, s.t.i32, 95, &[zero_i]);
            let base = s.m.cast(b, crate::emit::bitcode::Cast::SiToFp, tid, s.t.f32);
            let scale = s.m.f32(2.5f32.to_bits());
            let bias = s.m.f32(1.25f32.to_bits());
            for sig_id in 0..s.outputs.len() as u32 {
                // Distinct dead arithmetic chain per row so DCE eliminates pruned rows' math.
                let mul = s.m.bin(b, Bin::Mul, base, scale);
                let val = s.m.bin(b, Bin::Add, mul, bias);
                let sid = s.m.i32(sig_id);
                for c in 0..4u8 {
                    let col = s.m.i8(c);
                    s.op(
                        b,
                        "storeVertexOutput.f32",
                        Attr::NoUnwind,
                        s.t.void,
                        171,
                        &[sid, zero_i, col, val, tid],
                    );
                }
            }
            let pid = s.m.i32(0);
            for c in 0..4u8 {
                let col = s.m.i8(c);
                s.op(
                    b,
                    "storePrimitiveOutput.f32",
                    Attr::NoUnwind,
                    s.t.void,
                    172,
                    &[pid, zero_i, col, base, one_i],
                );
            }
            s.m.terminate(b, crate::emit::bitcode::Term::Ret);

            with_pruned_outputs(prune, || {
                leave_out(&mut s).expect("leave_out should succeed");
            });
            s.finish()
        };

        let unpruned_dxil = build_mesh(None);
        // PS consumes row 1 and row 3 only -> quantize_prune_tier keeps rows 0..4 (0x000F)
        let ps_consumed_vtx = (1u64 << 1) | (1u64 << 3);
        let (tier, kept_vtx, kept_prim) = quantize_prune_tier(0x3E, 0x1, ps_consumed_vtx, 0);
        assert_eq!(tier, 1);
        assert_eq!(kept_vtx & ps_consumed_vtx, ps_consumed_vtx);

        let pruned_dxil = build_mesh(Some(OutputPruneMask {
            kept_vtx_mask: kept_vtx,
            kept_prim_mask: kept_prim,
        }));

        // Both containers parse cleanly; pruned has strictly fewer OSG1 rows & smaller DXIL.
        let c_unpruned = Container::parse(&unpruned_dxil).expect("unpruned DXIL container");
        let c_pruned = Container::parse(&pruned_dxil).expect("pruned DXIL container");
        let osg_unpruned = crate::emit::signature(c_unpruned.part(FourCC::OSG1).unwrap().data).unwrap();
        let osg_pruned = crate::emit::signature(c_pruned.part(FourCC::OSG1).unwrap().data).unwrap();

        assert_eq!(osg_unpruned.len(), 6);
        // Kept: SV_Position + rows 1, 2, 3 (within 0x000F).
        assert_eq!(osg_pruned.len(), 4);
        assert!(osg_pruned.iter().any(|e| e.kind == 3));
        assert!(osg_pruned.iter().any(|e| e.kind == 0 && e.row == Some(1)));
        assert!(osg_pruned.iter().any(|e| e.kind == 0 && e.row == Some(3)));
        assert!(pruned_dxil.len() < unpruned_dxil.len());

        // Null-PS (depth/shadow) strips all non-SV vertex and primitive outputs while keeping SV_Position.
        let (_, null_kv, null_kp) = quantize_prune_tier(0x3E, 0x1, 0, 0);
        assert_eq!((null_kv, null_kp), (0, 0));
        let mut null_ps_dxil = build_mesh(Some(OutputPruneMask {
            kept_vtx_mask: null_kv,
            kept_prim_mask: null_kp,
        }));
        let c_null = Container::parse(&null_ps_dxil).expect("null-PS pruned DXIL container");
        let osg_null = crate::emit::signature(c_null.part(FourCC::OSG1).unwrap().data).unwrap();
        assert_eq!(osg_null.len(), 1);
        assert_eq!(osg_null[0].kind, 3);
        assert!(c_null.part(FourCC::PSG1).is_none_or(|p| crate::emit::signature(p.data).unwrap().is_empty()));
        assert!(null_ps_dxil.len() < pruned_dxil.len());

        // Validate both pruned DXIL containers via dxil.dll if available on the machine.
        if let Ok(mut validator) = crate::emit::validator::Validator::load(None) {
            let mut copy = pruned_dxil.clone();
            validator
                .validate(&mut copy)
                .expect("pruned DXIL should pass dxil.dll validation");
            validator
                .validate(&mut null_ps_dxil)
                .expect("null-PS pruned DXIL should pass dxil.dll validation");
        }
    }
}
