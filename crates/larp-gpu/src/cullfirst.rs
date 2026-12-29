//! The title's culling on the card never runs without its pipelines
//! (`LARP_CULL_FIRST`, on; `=0` as before).
//!
//! Each frame the title builds a depth pyramid (`CS_InitDepthPyramid3x3`,
//! `CS_DepthPyramid2`/`4`, `PS_DownsampleMinDepth`), resets its counts
//! (`CS_InitBatchCullDispatchArgs`, `CS_BatchCullInitArgs`,
//! `CS_InitTotalCulledMeshlets`, `CS_ClearCulledMeshletOffsets`,
//! `CS_AllocBatchCSCullOutput`) and culls (`CS_BatchCullMeshlets` and its
//! forms, `CS_Prop_`/`Tree_`/`Grass_`/`Slod_`/`Simple_BatchCull`,
//! `CS_Visibility`, `CS_CullMaskPass`) into the counts its indirect mesh
//! dispatches read. One of them dropped leaves those draws with another
//! frame's counts: trees and objects flicker in and out. So a pipeline with
//! one of these programs is waited for however long it takes to make (as
//! every pipeline is where the title's watchdog is fed,
//! `crate::pipeline::make`), and `LARP_SKIP_PIPELINES` does not skip it.

use std::sync::OnceLock;

/// The program name a shader container carries (`group:Name_hash`, ending
/// in `_Wrapped` in the container).
pub(crate) fn program_name(container: &[u8]) -> Option<&str> {
    const END: &[u8] = b"_Wrapped";
    let at = container.windows(END.len()).position(|w| w == END)?;
    let start = container[..at]
        .iter()
        .rposition(|&b| !(b.is_ascii_alphanumeric() || b == b'_' || b == b':'))
        .map_or(0, |i| i + 1);
    (at - start >= 4).then(|| std::str::from_utf8(&container[start..at]).ok()).flatten()
}

/// A program name without its group (`group:`) and its hash suffix (`_445ed429`).
fn bare(name: &str) -> &str {
    let name = name.rsplit(':').next().unwrap_or(name);
    match name.rsplit_once('_') {
        Some((head, tail)) if tail.len() == 8 && tail.bytes().all(|b| b.is_ascii_hexdigit()) => head,
        _ => name,
    }
}

/// Whether the program named `name` builds the depth pyramid, resets the
/// culling's counts or culls.
pub(crate) fn in_chain(name: &str) -> bool {
    let n = bare(name);
    let has = |s: &str| n.contains(s);
    has("DepthPyramid")
        || has("DownsampleMinDepth")
        || has("HiZ")
        || has("Hiz")
        || has("BatchCull")
        || has("CullMeshlets")
        || has("CulledMeshlet")
        || has("BatchCSCull")
        || has("BatchNoCull")
        || has("CullMaskPass")
        || n == "CS_Visibility"
        || n == "CS_DistanceWindowEmissivesCulling"
}

/// Whether `hash` is a vertex or pixel program of the distant windows' draws. They hand over to one another
/// (near materials, far ones, the emissive mask), so one left out while its pipeline is made
/// blinks: they are waited for as the culling is. By hash, as other materials share their names.
pub(crate) fn window_draw(hash: &str) -> bool {
    matches!(
        hash,
        "81749e9de9a48b7b"
            | "5661fc67ffeefd94"
            | "2deec721a63fe8a5"
            | "7bdefdfde461f6e3"
            | "ee41ebc3eb3fbbdc"
    )
}

const SHADOW_CASTERS: [&str; 6] = [
    "CascadeShadows",
    "CachedShadow",
    "LocalShadow",
    "TiledShadow",
    "ShadowRender",
    "CableShadow",
];

/// Whether `container` holds one of the title's shadow-caster programs
/// (cascades, cached, local, tiled, cables). When `LARP_SHADOW_FIRST` is on,
/// their pipelines are waited for on first draw so cached shadow maps do not
/// persist without their casters.
pub(crate) fn shadow_caster(container: &[u8]) -> bool {
    let Some(name) = program_name(container) else {
        return false;
    };
    let name = bare(name);
    matches!(name.get(..3), Some("MS_" | "VS_" | "PS_" | "CS_"))
        && SHADOW_CASTERS.iter().any(|f| name.contains(f))
}

/// `LARP_SHADOW_FIRST` (on; `=0`/`off` disables).
pub(crate) fn shadow_first() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var("LARP_SHADOW_FIRST")
            .map_or(true, |v| !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"));
        tracing::info!(
            on,
            "shadows: shadow-caster pipelines (cascades, cached, local, tiled, cables) wait on first draw (LARP_SHADOW_FIRST)"
        );
        on
    })
}

/// Whether a `stage` shader with `container` is part of the culling chain
/// (compute and pixel programs only).
pub(crate) fn of_container(stage: &str, container: &[u8]) -> bool {
    matches!(stage, "compute" | "pixel") && program_name(container).is_some_and(in_chain)
}

/// `LARP_CULL_FIRST` (on; `=0` off).
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch_on("LARP_CULL_FIRST");
        tracing::info!(on, "culling: the title's culling chain waits for its pipelines and is never skipped (LARP_CULL_FIRST)");
        on
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_read_from_the_container() {
        assert_eq!(
            program_name(b"\0\x01billboard_nobump:CS_RaytracingResolve_a56bfb9c_Wrapped\0"),
            Some("billboard_nobump:CS_RaytracingResolve_a56bfb9c")
        );
        assert_eq!(program_name(b"nothing here"), None);
    }

    #[test]
    fn the_chain_is_known_by_name() {
        for n in [
            "g:CS_InitDepthPyramid3x3_0123abcd",
            "CS_DepthPyramid4",
            "PS_DownsampleMinDepth",
            "CS_InitBatchCullDispatchArgs",
            "CS_BatchCullInitArgs",
            "CS_InitTotalCulledMeshlets",
            "CS_ClearCulledMeshletOffsets",
            "CS_AllocBatchCSCullOutput",
            "x:CS_BatchCullMeshlets_Prev_deadbeef",
            "CS_Tree_BatchCull",
            "CS_Visibility",
            "CS_CullMaskPass",
            "g:CS_DistanceWindowEmissivesCulling_0123abcd",
        ] {
            assert!(in_chain(n), "{n}");
        }
        for n in ["CS_LodBlend", "CS_RaytracingResolve", "PS_Visibility2", "CS_Tonemap_0123abcd"] {
            assert!(!in_chain(n), "{n}");
        }
        assert!(of_container("compute", b"a:CS_Tree_BatchCull_0123abcd_Wrapped"));
        assert!(!of_container("vertex", b"a:CS_Tree_BatchCull_0123abcd_Wrapped"));
    }

    #[test]
    fn shadow_casters_are_known_by_name() {
        assert!(shadow_caster(b"g:CS_CascadeShadows_0123abcd_Wrapped"));
        assert!(shadow_caster(b"MS_CachedShadow_deadbeef_Wrapped"));
        assert!(shadow_caster(b"PS_LocalShadow_00000000_Wrapped"));
        assert!(shadow_caster(b"CS_TiledShadow_12345678_Wrapped"));
        assert!(shadow_caster(b"CS_ShadowRender_9945271c_Wrapped"));
        assert!(shadow_caster(b"VS_CableShadow_abcdef01_Wrapped"));
        assert!(!shadow_caster(b"PS_Unrelated_0123abcd_Wrapped"));
    }
}
