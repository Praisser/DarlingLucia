//! Pre-compiled DXBC bytecode for internal helper shaders built by `build.rs`.
//!
//! Avoids runtime `d3dcompiler_47.dll` (`vkd3d-shader`) compilation failures under
//! Wine / Proton while keeping an automatic runtime `D3DCompile` fallback for
//! dynamic or test shader strings.

include!(concat!(env!("OUT_DIR"), "/precompiled_shaders.rs"));

fn fnv1a_128(bytes: &[u8]) -> u128 {
    let mut hash: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
    for &b in bytes {
        hash ^= u128::from(b);
        hash = hash.wrapping_mul(0x0000_0000_0100_0000_0000_0000_0000_013b);
    }
    hash
}

/// Returns pre-compiled DXBC bytecode for `(source, entry, target)` if built at compile time.
pub(crate) fn lookup(source: &str, entry: &str, target: &str) -> Option<&'static [u8]> {
    let hash = fnv1a_128(source.as_bytes());
    TABLE
        .iter()
        .find(|&&(h, e, t, _)| h == hash && e == entry && t == target)
        .map(|&(_, _, _, bytes)| bytes)
}

#[cfg(test)]
mod tests {
    use super::{TABLE, lookup};

    #[test]
    fn internal_helper_shaders_are_precompiled() {
        assert_eq!(TABLE.len(), 14);
        assert!(lookup(include_str!("shaders/rt_decode.hlsl"), "main", "cs_5_1").is_some());
        assert!(lookup(include_str!("shaders/rt_positions.hlsl"), "main", "cs_5_1").is_some());
        assert!(lookup(include_str!("shaders/rt_instances.hlsl"), "main", "cs_5_1").is_some());
        assert!(lookup(include_str!("shaders/rt_triangles.hlsl"), "main", "cs_5_1").is_some());
        assert!(lookup(include_str!("shaders/rt_copy.hlsl"), "main", "cs_5_1").is_some());
        assert!(lookup(include_str!("shaders/indirect_clamp.hlsl"), "main", "cs_5_1").is_some());
        assert!(lookup(include_str!("shaders/overlay_blend.hlsl"), "corner", "vs_5_1").is_some());
        assert!(lookup(include_str!("shaders/overlay_blend.hlsl"), "shade", "ps_5_1").is_some());
        assert!(lookup(include_str!("shaders/card_compare.hlsl"), "main", "cs_5_1").is_some());
        assert!(lookup(include_str!("shaders/card_fetch.hlsl"), "main", "cs_5_1").is_some());
        assert!(lookup(include_str!("shaders/card_compare_and_fetch.hlsl"), "main", "cs_5_1").is_some());
        assert!(lookup(include_str!("shaders/planes.hlsl"), "corner", "vs_5_1").is_some());
        assert!(lookup(include_str!("shaders/planes.hlsl"), "texel", "ps_5_1").is_some());
        assert!(lookup(include_str!("calm.hlsl"), "main", "cs_5_1").is_some());
        for &(_, _, _, bytes) in TABLE {
            assert!(bytes.starts_with(b"DXBC"), "precompiled shader must be valid DXBC");
        }
    }
}
