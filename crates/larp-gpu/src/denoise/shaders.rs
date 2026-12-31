//! Embedded DXIL compute shaders compiled at build time by `crates/larp-gpu/build.rs`.
//! Zero external denoiser DLLs are required for NRD ReBLUR or AMD FidelityFX Denoiser 1.3.

#[cfg(target_os = "windows")]
pub(crate) const REBLUR_TEMPORAL: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/denoise/reblur_temporal.dxil"));
#[cfg(target_os = "windows")]
pub(crate) const REBLUR_ATROUS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/denoise/reblur_atrous.dxil"));
#[cfg(target_os = "windows")]
pub(crate) const REBLUR_STABILIZE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/denoise/reblur_stabilize.dxil"));
#[cfg(target_os = "windows")]
pub(crate) const FFX_REFL_CLASSIFY: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/denoise/ffx_refl_classify.dxil"));
#[cfg(target_os = "windows")]
pub(crate) const FFX_REFL_REPROJECT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/denoise/ffx_refl_reproject.dxil"));
#[cfg(target_os = "windows")]
pub(crate) const FFX_REFL_PREFILTER: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/denoise/ffx_refl_prefilter.dxil"));
#[cfg(target_os = "windows")]
pub(crate) const FFX_REFL_RESOLVE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/denoise/ffx_refl_resolve.dxil"));
#[cfg(target_os = "windows")]
pub(crate) const FFX_SHADOW_DENOISE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/denoise/ffx_shadow_denoise.dxil"));

#[cfg(not(target_os = "windows"))]
pub(crate) const REBLUR_TEMPORAL: &[u8] = &[];
#[cfg(not(target_os = "windows"))]
pub(crate) const REBLUR_ATROUS: &[u8] = &[];
#[cfg(not(target_os = "windows"))]
pub(crate) const REBLUR_STABILIZE: &[u8] = &[];
#[cfg(not(target_os = "windows"))]
pub(crate) const FFX_REFL_CLASSIFY: &[u8] = &[];
#[cfg(not(target_os = "windows"))]
pub(crate) const FFX_REFL_REPROJECT: &[u8] = &[];
#[cfg(not(target_os = "windows"))]
pub(crate) const FFX_REFL_PREFILTER: &[u8] = &[];
#[cfg(not(target_os = "windows"))]
pub(crate) const FFX_REFL_RESOLVE: &[u8] = &[];
#[cfg(not(target_os = "windows"))]
pub(crate) const FFX_SHADOW_DENOISE: &[u8] = &[];

#[cfg(test)]
pub(crate) const ALL: [(&str, &[u8]); 8] = [
    ("reblur_temporal", REBLUR_TEMPORAL),
    ("reblur_atrous", REBLUR_ATROUS),
    ("reblur_stabilize", REBLUR_STABILIZE),
    ("ffx_refl_classify", FFX_REFL_CLASSIFY),
    ("ffx_refl_reproject", FFX_REFL_REPROJECT),
    ("ffx_refl_prefilter", FFX_REFL_PREFILTER),
    ("ffx_refl_resolve", FFX_REFL_RESOLVE),
    ("ffx_shadow_denoise", FFX_SHADOW_DENOISE),
];

/// Verifies a DXIL container has a valid `DXBC` header, consistent byte length,
/// and contains a `DXIL` FourCC part alongside embedded `RTS0` root signature.
pub(crate) fn is_valid_dxil_container(bytes: &[u8]) -> bool {
    if bytes.len() < 32 || &bytes[0..4] != b"DXBC" {
        return false;
    }
    let declared_len = u32::from_le_bytes(bytes[24..28].try_into().unwrap()) as usize;
    let part_count = u32::from_le_bytes(bytes[28..32].try_into().unwrap()) as usize;
    if declared_len != bytes.len() || part_count == 0 || bytes.len() < 32 + part_count * 4 {
        return false;
    }
    let mut has_dxil = false;
    let mut has_rts0 = false;
    for i in 0..part_count {
        let off = u32::from_le_bytes(bytes[32 + i * 4..36 + i * 4].try_into().unwrap()) as usize;
        if off + 8 > bytes.len() {
            return false;
        }
        match &bytes[off..off + 4] {
            b"DXIL" => has_dxil = true,
            b"RTS0" => has_rts0 = true,
            _ => {}
        }
    }
    has_dxil && has_rts0
}
