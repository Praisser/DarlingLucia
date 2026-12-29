//! Sharpening of the upscaled picture, one strength for whichever upscaler
//! answers the title's (the layer's settings, [`ask`]): FSR sharpens with
//! its own RCAS, given the strength in its dispatch (`crate::fsr`); DLSS
//! has no sharpening of its own, so an NVIDIA Image Scaling pass of ours in
//! its sharpen-only mode runs on DLSS's output, in the title's list where
//! the dispatch stands. With the title's own upscaler nothing is sharpened.
//!
//! The title sharpens neither: its FidelityFX dispatch asks for none (the
//! FSR object's sharpness, 0 from its constructor), and its own sharpening
//! pass runs only below upscaler mode 2, so never with TAA2 (6) or
//! FidelityFX (7). Off
//! by default, as on the console.
//!
//! # The pass ([`record`])
//!
//! NVIDIA's sources (Image Scaling SDK 1.0.3, MIT: `nis/LICENSE.txt`),
//! unchanged, `NVSharpen` with the options NVIDIA's `NISOptimizer` gives
//! sharpening alone on its own cards (DLSS runs on no other), compiled by
//! `D3DCompile` at the first pass (`crate::host::compile`, cs_5_1; NIS's
//! HLSL 5 path takes both compilers it may be, Microsoft's and Wine's
//! vkd3d-shader). NIS reads one texture and writes another; DLSS wrote the
//! title's output, so the output's first subresource is copied into a
//! texture of ours (made for its size and format, again when they change)
//! and NIS writes from that back into the output. The output stands in the
//! unordered access layout the title hands it in (`crate::dlss` `output`):
//! it is taken to the copy's layout and back around the copy, and NIS
//! writes it there. Our texture rests in the common layout, which holds
//! the shader's read, and is taken to the copy's layout and back around
//! the copy; those barriers order the copy after the previous pass's read
//! and before this one's. Root
//! signature, pipeline and the shader-visible heap of the two views are
//! ours; the title's next draw or dispatch sets its own again
//! (`crate::draw::State::after_foreign`, as after NGX).
//!
//! The mode follows the context's FFX_HDR. With it the upscaler's output
//! is linear and scene-referred (the title's tone mapping comes after it):
//! NIS's linear HDR mode, which sharpens the square root of the luminance
//! and scales the colour by the change, never below 0, and with no clamp
//! (its clamp, at 12.5, would cut the highlights the tone mapping has yet
//! to compress). Without it the input is in [0, 1], as FSR takes it: the
//! SDR mode, which adds the change to each channel, clamped to [0, 1].
//! Not known: where the title's unexposed values lie against the scale
//! NIS's linear mode is tuned for (1.0 is 80 nits, 12.5 is 1000); its edge
//! threshold and its luminance ramp are absolute, its correction relative.
//!
//! A failure (the compiler, the host's objects, a format the host cannot
//! sample or store) is said once and gives the pass up for the run: the
//! picture stays as DLSS made it.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface;

use crate::barriers::{ACCESS_COPY_DEST, ACCESS_COPY_SOURCE, LAYOUT_COMMON, LAYOUT_UNORDERED_ACCESS};
use crate::host::HostList;

/// Sharpening mode (`LARP_SHARPEN_MODE=rcas|cas|nis`, default `rcas`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum SharpenMode {
    /// AMD FidelityFX RCAS in hue-preserving perceptual Reinhard HDR space (default).
    Rcas = 0,
    /// AMD FidelityFX CAS in hue-preserving perceptual Reinhard HDR space.
    Cas = 1,
    /// Legacy NVIDIA Image Scaling sharpen-only fallback.
    Nis = 2,
}

impl SharpenMode {
    fn from_u32(v: u32) -> Self {
        match v {
            1 => Self::Cas,
            2 => Self::Nis,
            _ => Self::Rcas,
        }
    }

    fn parse(raw: Option<&str>) -> Self {
        let Some(s) = raw else { return Self::Rcas };
        match s.trim().to_ascii_lowercase().as_str() {
            "cas" | "1" => Self::Cas,
            "nis" | "2" => Self::Nis,
            _ => Self::Rcas,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Rcas => "RCAS",
            Self::Cas => "CAS",
            Self::Nis => "NIS",
        }
    }
}

const MODE_UNSET: u32 = u32::MAX;
static MODE: AtomicU32 = AtomicU32::new(MODE_UNSET);

/// Live sharpener mode selector (`Rcas`, `Cas`, or `Nis`).
pub fn ask_mode(m: SharpenMode) {
    MODE.store(m as u32, Relaxed);
}

/// Active sharpening mode (`LARP_SHARPEN_MODE=rcas|cas|nis`, default `Rcas`).
pub fn mode() -> SharpenMode {
    let cur = MODE.load(Relaxed);
    if cur != MODE_UNSET {
        return SharpenMode::from_u32(cur);
    }
    let resolved = SharpenMode::parse(std::env::var("LARP_SHARPEN_MODE").ok().as_deref());
    let _ = MODE.compare_exchange(MODE_UNSET, resolved as u32, Relaxed, Relaxed);
    SharpenMode::from_u32(MODE.load(Relaxed))
}

/// The strength asked for, 0 (off) to 1, as an `f32`'s bits.
static ASKED: AtomicU32 = AtomicU32::new(0);

/// Single static HLSL compute shader implementing HDR-safe perceptual Reinhard RCAS & CAS
/// (zero embedded `[RootSignature]`, serialized in Rust).
pub(crate) const RCAS_CAS_SOURCE: &str = r#"
cbuffer Params : register(b0) {
    uint g_width;
    uint g_height;
    float g_strength;
    uint g_flags; // bit 0: linear HDR perceptual Reinhard, bit 1: CAS (else RCAS)
};

Texture2D<float4> g_src : register(t0);
RWTexture2D<float4> g_dst : register(u0);

bool is_finite_f32(float v) {
    return (asuint(v) & 0x7f800000u) != 0x7f800000u;
}

float3 sanitize_rgb(float3 c) {
    return float3(
        (is_finite_f32(c.r) && c.r > 0.0) ? min(c.r, 16384.0) : 0.0,
        (is_finite_f32(c.g) && c.g > 0.0) ? min(c.g, 16384.0) : 0.0,
        (is_finite_f32(c.b) && c.b > 0.0) ? min(c.b, 16384.0) : 0.0
    );
}

float4 load_clamped(int2 p) {
    int2 q = clamp(p, int2(0, 0), int2((int)g_width - 1, (int)g_height - 1));
    return g_src.Load(int3(q, 0));
}

float3 to_work(float3 c, bool hdr) {
    c = sanitize_rgb(c);
    if (hdr) {
        // Hue-preserving perceptual Reinhard maps [0, +inf) -> [0, 1) smoothly.
        float m = max(c.r, max(c.g, c.b));
        float tm = sqrt(m / (1.0 + m));
        return (m > 1e-6) ? c * (tm / m) : float3(0.0, 0.0, 0.0);
    }
    return saturate(c);
}

float3 from_work(float3 t, float max_linear, bool hdr) {
    if (hdr) {
        t = max(t, 0.0);
        float tm = max(t.r, max(t.g, t.b));
        if (tm <= 1e-6) return float3(0.0, 0.0, 0.0);
        float u = min(tm, 0.9999);
        float u2 = u * u;
        float m = u2 / max(1.0 - u2, 1e-4);
        // Bound linear peak relative to local neighborhood and below fp16 overflow.
        m = min(m, min(max_linear * 1.25 + 0.25, 32768.0));
        float3 res = t * (m / tm);
        return float3(
            (is_finite_f32(res.r) && res.r > 0.0) ? min(res.r, 32768.0) : 0.0,
            (is_finite_f32(res.g) && res.g > 0.0) ? min(res.g, 32768.0) : 0.0,
            (is_finite_f32(res.b) && res.b > 0.0) ? min(res.b, 32768.0) : 0.0
        );
    }
    return saturate(t);
}

float fast_luma(float3 c) { return 0.25 * c.r + 0.5 * c.g + 0.25 * c.b; }
float max3(float3 v) { return max(v.r, max(v.g, v.b)); }

[numthreads(8, 8, 1)]
void main(uint3 tid : SV_DispatchThreadID) {
    if (tid.x >= g_width || tid.y >= g_height) return;
    bool hdr = (g_flags & 1u) != 0u;
    bool use_cas = (g_flags & 2u) != 0u;
    int2 pos = int2(tid.xy);
    float4 center = load_clamped(pos);
    float3 b_lin = sanitize_rgb(load_clamped(pos + int2( 0, -1)).rgb);
    float3 d_lin = sanitize_rgb(load_clamped(pos + int2(-1,  0)).rgb);
    float3 e_lin = sanitize_rgb(center.rgb);
    float3 f_lin = sanitize_rgb(load_clamped(pos + int2( 1,  0)).rgb);
    float3 h_lin = sanitize_rgb(load_clamped(pos + int2( 0,  1)).rgb);

    float3 b = to_work(b_lin, hdr);
    float3 d = to_work(d_lin, hdr);
    float3 e = to_work(e_lin, hdr);
    float3 f = to_work(f_lin, hdr);
    float3 h = to_work(h_lin, hdr);
    float max_lin = max(max(max(max3(b_lin), max3(d_lin)), max(max3(f_lin), max3(h_lin))), max3(e_lin));
    float s = saturate(g_strength);

    float3 outRGB;
    if (use_cas) {
        float3 a_lin = sanitize_rgb(load_clamped(pos + int2(-1, -1)).rgb);
        float3 c_lin = sanitize_rgb(load_clamped(pos + int2( 1, -1)).rgb);
        float3 g_lin = sanitize_rgb(load_clamped(pos + int2(-1,  1)).rgb);
        float3 i_lin = sanitize_rgb(load_clamped(pos + int2( 1,  1)).rgb);
        float3 a = to_work(a_lin, hdr);
        float3 c = to_work(c_lin, hdr);
        float3 g = to_work(g_lin, hdr);
        float3 i = to_work(i_lin, hdr);
        max_lin = max(max_lin, max(max(max3(a_lin), max3(c_lin)), max(max3(g_lin), max3(i_lin))));

        float3 mnRGB = min(min(min(d, e), min(f, b)), h);
        mnRGB += min(mnRGB, min(min(a, c), min(g, i)));
        float3 mxRGB = max(max(max(d, e), max(f, b)), h);
        mxRGB += max(mxRGB, max(max(a, c), max(g, i)));

        float3 ampRGB = sqrt(saturate(min(mnRGB, 2.0 - mxRGB) * rcp(max(mxRGB, 1e-5))));
        float3 wRGB = ampRGB * (-0.2 * s);
        outRGB = (b * wRGB + d * wRGB + f * wRGB + h * wRGB + e) * rcp(1.0 + 4.0 * wRGB);
    } else {
        float bL = fast_luma(b);
        float dL = fast_luma(d);
        float eL = fast_luma(e);
        float fL = fast_luma(f);
        float hL = fast_luma(h);
        float nz = 0.25 * (bL + dL + fL + hL) - eL;
        float maxL = max(max(max(bL, dL), max(fL, hL)), eL);
        float minL = min(min(min(bL, dL), min(fL, hL)), eL);
        nz = -0.5 * saturate(abs(nz) * rcp(max(maxL - minL, 1e-5))) + 1.0;

        float3 mn4 = min(min(b, d), min(f, h));
        float3 mx4 = max(max(b, d), max(f, h));
        float3 hitMin = min(mn4, e) * rcp(max(4.0 * mx4, 1e-5));
        float3 hitMax = (1.0 - max(mx4, e)) * rcp(min(4.0 * mn4 - 4.0, -1e-5));
        float lobe = max(-0.1875, min(max3(max(-hitMin, hitMax)), 0.0)) * s * nz;
        outRGB = (lobe * (b + d + f + h) + e) * rcp(4.0 * lobe + 1.0);
    }

    g_dst[pos] = float4(from_work(outRGB, max_lin, hdr), center.a);
}
"#;

const RCAS_GROUP: u32 = 8;
const RCAS_CONSTANTS: u32 = 4;

/// Asks for a strength, 0 (off) to 1; taken at the next dispatch.
pub fn ask(strength: f64) {
    let s = if strength.is_finite() { strength.clamp(0.0, 1.0) as f32 } else { 0.0 };
    ASKED.store(s.to_bits(), Relaxed);
}

/// The strength asked for, 0 (off) to 1.
pub fn strength() -> f32 {
    f32::from_bits(ASKED.load(Relaxed))
}

const NIS_MAIN: &str = include_str!("nis/NIS_Main.hlsl");
const NIS_SCALER: &str = include_str!("nis/NIS_Scaler.h");

/// `NISOptimizer` (`NIS_Config.h`) for sharpening alone on NVIDIA's cards:
/// 32 by 32 pixels to a group of 128 threads.
const BLOCK: u32 = 32;
const THREADS: u32 = 128;

/// Views in our heap, used as a ring: a pass writes two (our texture's
/// shader view, the output's unordered access view), which last until its
/// list has run.
const VIEWS: u32 = 64;

/// The first subresource, as a barrier's range.
const FIRST: [u32; 6] = [0; 6];

/// Why the pass was given up for the run.
static GIVEN_UP: OnceLock<String> = OnceLock::new();
/// The frame of the last DLSS evaluation ([`record`]; 0: none yet) and
/// whether it was HDR.
static LAST_DLSS: AtomicU64 = AtomicU64::new(0);
static HDR: AtomicBool = AtomicBool::new(false);
/// Passes recorded since the last report; copies of the output made since
/// the start.
static PASSES: AtomicU64 = AtomicU64::new(0);
static MADE: AtomicU64 = AtomicU64::new(0);

fn give_up(why: String) {
    if GIVEN_UP.set(why.clone()).is_ok() {
        tracing::warn!("sharpening: NVIDIA Image Scaling given up for the run; DLSS's picture is not sharpened: {why}");
    }
}

/// `NISConfig` (`NIS_Config.h`), the shader's constants in their order
/// (read by the shader alone, from the bytes).
#[repr(C)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
struct Config {
    detect_ratio: f32,
    detect_thres: f32,
    min_contrast_ratio: f32,
    ratio_norm: f32,
    contrast_boost: f32,
    eps: f32,
    sharp_start_y: f32,
    sharp_scale_y: f32,
    sharp_strength_min: f32,
    sharp_strength_scale: f32,
    sharp_limit_min: f32,
    sharp_limit_scale: f32,
    scale: [f32; 2],
    dst_norm: [f32; 2],
    src_norm: [f32; 2],
    input_viewport: [u32; 4],
    output_viewport: [u32; 4],
    reserved: [f32; 2],
}

/// The constants' 32-bit values.
const CONSTANTS: u32 = (size_of::<Config>() / 4) as u32;
const _: () = assert!(CONSTANTS == 28);

/// `NVSharpenUpdateConfig` (`NIS_Config.h`) for the whole of a `width` x
/// `height` texture, sharpness `sharpness`, linear HDR (`hdr`) or SDR.
fn config(sharpness: f32, width: u32, height: u32, hdr: bool) -> Config {
    let slider = sharpness.clamp(0.0, 1.0) - 0.5;
    // Different scales below and above the middle: 0 sharpens nothing, 1
    // not too much.
    let (max_scale, min_scale, limit_scale) = if slider >= 0.0 { (1.25, 1.25, 1.25) } else { (1.75, 1.0, 1.0) };
    let (detect_thres, min_contrast, max_contrast, start_y, end_y) =
        if hdr { (32.0 / 1024.0, 1.5, 5.0, 0.3, 0.5) } else { (64.0 / 1024.0, 2.0, 10.0, 0.45, 0.9) };
    let (strength_min, strength_max, limit_min, limit_max) = if hdr {
        (
            (0.4 + slider * min_scale * 1.1f32).max(0.0),
            2.2 + slider * max_scale * 1.8,
            (0.10 + slider * limit_scale * 0.28f32).max(0.06),
            0.6 + slider * limit_scale * 0.6,
        )
    } else {
        (
            (0.4 + slider * min_scale * 1.2f32).max(0.0),
            1.6 + slider * max_scale * 1.8,
            (0.14 + slider * limit_scale * 0.32f32).max(0.1),
            0.5 + slider * limit_scale * 0.6,
        )
    };
    let norm = [1.0 / width as f32, 1.0 / height as f32];
    Config {
        detect_ratio: 2.0 * 1127.0 / 1024.0,
        detect_thres,
        min_contrast_ratio: min_contrast,
        ratio_norm: 1.0 / (max_contrast - min_contrast),
        contrast_boost: 1.0,
        eps: 1.0 / 255.0,
        sharp_start_y: start_y,
        sharp_scale_y: 1.0 / (end_y - start_y),
        sharp_strength_min: strength_min,
        sharp_strength_scale: strength_max - strength_min,
        sharp_limit_min: limit_min,
        sharp_limit_scale: limit_max - limit_min,
        scale: [1.0, 1.0],
        dst_norm: norm,
        src_norm: norm,
        input_viewport: [0, 0, width, height],
        output_viewport: [0, 0, width, height],
        reserved: [0.0; 2],
    }
}

/// The shader's source: NIS's options ahead of its main file, its header
/// in the place the main file includes it.
fn source(hdr: bool) -> String {
    let options = format!(
        "#define NIS_SCALER 0\n#define NIS_HDR_MODE {}\n#define NIS_CLAMP_OUTPUT {}\n#define NIS_BLOCK_WIDTH {BLOCK}\n\
         #define NIS_BLOCK_HEIGHT {BLOCK}\n#define NIS_THREAD_GROUP_SIZE {THREADS}\n",
        u8::from(hdr),
        u8::from(!hdr)
    );
    options + &NIS_MAIN.replacen("#include \"NIS_Scaler.h\"", NIS_SCALER, 1)
}

/// What the pass records with: the heap of its views, the root signature,
/// a pipeline for each mode (SDR, linear HDR; made at its first pass, None
/// if it could not be), and our texture.
struct Pass {
    views: ID3D12DescriptorHeap,
    cpu: usize,
    gpu: u64,
    step: u32,
    next: AtomicU32,
    root: ID3D12RootSignature,
    pipelines: [OnceLock<Option<ID3D12PipelineState>>; 2],
    rcas_root: ID3D12RootSignature,
    rcas_pipeline: OnceLock<Option<ID3D12PipelineState>>,
    copy: Mutex<Option<ID3D12Resource>>,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Pass {}
// SAFETY: as above.
unsafe impl Sync for Pass {}

fn pass(device: &ID3D12Device) -> Option<&'static Pass> {
    static PASS: OnceLock<Option<Pass>> = OnceLock::new();
    PASS.get_or_init(|| Pass::new(device).map_err(|e| give_up(format!("its heap or root signature ({e})"))).ok())
        .as_ref()
}

impl Pass {
    fn new(device: &ID3D12Device) -> windows::core::Result<Pass> {
        let kind = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
        let range = |kind, at| D3D12_DESCRIPTOR_RANGE {
            RangeType: kind,
            NumDescriptors: 1,
            BaseShaderRegister: 0,
            RegisterSpace: 0,
            OffsetInDescriptorsFromTableStart: at,
        };
        // t0, then u0.
        let ranges = [range(D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 0), range(D3D12_DESCRIPTOR_RANGE_TYPE_UAV, 1)];
        let params = [
            crate::host::root_param_constants(0, CONSTANTS),
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                Anonymous: D3D12_ROOT_PARAMETER_0 {
                    DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE {
                        NumDescriptorRanges: ranges.len() as u32,
                        pDescriptorRanges: ranges.as_ptr(),
                    },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            },
        ];
        // s0: NIS's `samplerLinearClamp`.
        let sampler = D3D12_STATIC_SAMPLER_DESC {
            Filter: D3D12_FILTER_MIN_MAG_MIP_LINEAR,
            AddressU: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            AddressV: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            AddressW: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            ComparisonFunc: D3D12_COMPARISON_FUNC_NEVER,
            MaxLOD: f32::MAX,
            ShaderRegister: 0,
            RegisterSpace: 0,
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            ..Default::default()
        };
        let desc = D3D12_ROOT_SIGNATURE_DESC {
            NumParameters: params.len() as u32,
            pParameters: params.as_ptr(),
            NumStaticSamplers: 1,
            pStaticSamplers: &sampler,
            Flags: D3D12_ROOT_SIGNATURE_FLAG_NONE,
        };
        let rcas_params = [
            crate::host::root_param_constants(0, RCAS_CONSTANTS),
            params[1],
        ];
        let rcas_desc = D3D12_ROOT_SIGNATURE_DESC {
            NumParameters: rcas_params.len() as u32,
            pParameters: rcas_params.as_ptr(),
            NumStaticSamplers: 0,
            pStaticSamplers: std::ptr::null(),
            Flags: D3D12_ROOT_SIGNATURE_FLAG_NONE,
        };
        // SAFETY: the description points at the live parameters, ranges and
        // sampler; the blob's bytes are used before it is dropped; plain
        // heap creation and queries.
        unsafe {
            let mut blob: Option<windows::Win32::Graphics::Direct3D::ID3DBlob> = None;
            D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None)?;
            let blob = blob.ok_or_else(windows::core::Error::empty)?;
            let bytes = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
            let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes)?;
            let mut rcas_blob: Option<windows::Win32::Graphics::Direct3D::ID3DBlob> = None;
            D3D12SerializeRootSignature(&rcas_desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut rcas_blob, None)?;
            let rcas_blob = rcas_blob.ok_or_else(windows::core::Error::empty)?;
            let rcas_bytes =
                std::slice::from_raw_parts(rcas_blob.GetBufferPointer().cast::<u8>(), rcas_blob.GetBufferSize());
            let rcas_root: ID3D12RootSignature = device.CreateRootSignature(0, rcas_bytes)?;
            let views: ID3D12DescriptorHeap = device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: kind,
                NumDescriptors: VIEWS,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })?;
            Ok(Pass {
                cpu: views.GetCPUDescriptorHandleForHeapStart().ptr,
                gpu: views.GetGPUDescriptorHandleForHeapStart().ptr,
                step: device.GetDescriptorHandleIncrementSize(kind),
                views,
                next: AtomicU32::new(0),
                root,
                pipelines: [OnceLock::new(), OnceLock::new()],
                rcas_root,
                rcas_pipeline: OnceLock::new(),
                copy: Mutex::new(None),
            })
        }
    }

    fn rcas_pipeline(&self, device: &ID3D12Device) -> Option<&ID3D12PipelineState> {
        self.rcas_pipeline
            .get_or_init(|| {
                use windows::core::s;
                let code = crate::host::compile(RCAS_CAS_SOURCE, s!("main"), s!("cs_5_1"))
                    .map_err(|e| give_up(format!("RCAS/CAS compile ({e})")))
                    .ok()?;
                // SAFETY: live root signature and compiled DXBC bytecode.
                unsafe {
                    device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                        pRootSignature: std::mem::transmute_copy(&self.rcas_root),
                        CS: D3D12_SHADER_BYTECODE {
                            pShaderBytecode: code.as_ptr().cast(),
                            BytecodeLength: code.len(),
                        },
                        ..Default::default()
                    })
                }
                .map_err(|e| give_up(format!("RCAS/CAS pipeline ({e})")))
                .ok()
            })
            .as_ref()
    }

    /// The pipeline of the linear HDR mode (`hdr`) or the SDR one.
    fn pipeline(&self, device: &ID3D12Device, hdr: bool) -> Option<&ID3D12PipelineState> {
        self.pipelines[usize::from(hdr)]
            .get_or_init(|| {
                let made = self.make(device, hdr);
                made.map_err(|e| give_up(format!("its pipeline, HDR {hdr} ({e})"))).ok()
            })
            .as_ref()
    }

    fn make(&self, device: &ID3D12Device, hdr: bool) -> windows::core::Result<ID3D12PipelineState> {
        use windows::core::s;
        let code = crate::host::compile(&source(hdr), s!("main"), s!("cs_5_1"))?;
        // SAFETY: the description points at the live code and root
        // signature through the call.
        unsafe {
            device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&self.root),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                ..Default::default()
            })
        }
    }

    /// Our texture for an output of `desc`: the one there is if it has the
    /// output's size and format, else a new one in the common layout.
    fn copy(&self, device: &ID3D12Device, desc: &D3D12_RESOURCE_DESC, hdr: bool) -> Option<ID3D12Resource> {
        let mut copy = self.copy.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(c) = copy.as_ref() {
            // SAFETY: a live resource.
            let d = unsafe { c.GetDesc() };
            if (d.Width, d.Height, d.Format) == (desc.Width, desc.Height, desc.Format) {
                return Some(c.clone());
            }
        }
        if desc.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D || desc.DepthOrArraySize != 1 || desc.SampleDesc.Count != 1 {
            give_up(format!("the output is no plain 2D texture ({desc:?})"));
            return None;
        }
        if !usable(device, desc.Format) {
            give_up(format!("the output's format {} cannot be sampled and stored by shaders on this host", desc.Format.0));
            return None;
        }
        let made_desc = D3D12_RESOURCE_DESC {
            MipLevels: 1,
            Alignment: 0,
            Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
            Flags: D3D12_RESOURCE_FLAG_NONE,
            ..*desc
        };
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let mut made: Option<ID3D12Resource> = None;
        // SAFETY: plain creation of a texture; the common state is the
        // common layout.
        let result = unsafe {
            device.CreateCommittedResource(
                &heap,
                D3D12_HEAP_FLAG_NONE,
                &made_desc,
                D3D12_RESOURCE_STATE_COMMON,
                None,
                &mut made,
            )
        };
        let made = match (result, made) {
            (Ok(()), Some(t)) => t,
            (result, _) => {
                give_up(format!("a copy of the output ({}x{}, format {}: {result:?})", desc.Width, desc.Height, desc.Format.0));
                return None;
            }
        };
        crate::hostmem::committed(crate::hostmem::Pool::Sharpen, &heap, &made);
        crate::residency::set_resource(device, &made, crate::residency::Priority::Critical);
        MADE.fetch_add(1, Relaxed);
        tracing::info!(
            size = format_args!("{}x{}", desc.Width, desc.Height),
            format = desc.Format.0,
            mode = if hdr { "linear HDR" } else { "SDR" },
            strength = strength(),
            "sharpening: NVIDIA Image Scaling on DLSS's picture; a copy of the output made for its size and format"
        );
        *copy = Some(made.clone());
        Some(made)
    }
}

/// Whether shaders on the host can sample `format` and store to it through
/// a typed unordered access view.
pub(crate) fn usable(device: &ID3D12Device, format: DXGI_FORMAT) -> bool {
    let mut support = D3D12_FEATURE_DATA_FORMAT_SUPPORT { Format: format, ..Default::default() };
    // SAFETY: a plain query into a struct of its size.
    let asked = unsafe {
        device.CheckFeatureSupport(D3D12_FEATURE_FORMAT_SUPPORT, (&raw mut support).cast(), size_of_val(&support) as u32)
    };
    asked.is_ok()
        && support.Support1.0 & D3D12_FORMAT_SUPPORT1_SHADER_SAMPLE.0 != 0
        && support.Support1.0 & D3D12_FORMAT_SUPPORT1_TYPED_UNORDERED_ACCESS_VIEW.0 != 0
        && support.Support2.0 & D3D12_FORMAT_SUPPORT2_UAV_TYPED_STORE.0 != 0
}

/// A DLSS evaluation was recorded into `list` (`crate::dlss` `dispatch`),
/// writing `output` (the host texture of the title's output) in linear HDR
/// (`hdr`, the context's FFX_HDR) or not: where a strength is asked, the
/// pass is recorded behind it (module comment), and the title's state is
/// set again by its next draw or dispatch.
pub(crate) fn record(list: &HostList, state: &mut crate::draw::State, output: *mut c_void, hdr: bool) {
    LAST_DLSS.store(crate::frame::current().max(1), Relaxed);
    HDR.store(hdr, Relaxed);
    let strength = strength();
    if strength <= 0.0 || GIVEN_UP.get().is_some() {
        return;
    }
    // SAFETY: the host texture of the title's output, alive while the
    // title's resource is, through this call.
    let Some(output) = (unsafe { ID3D12Resource::from_raw_borrowed(&output) }) else { return };
    let Some(host) = crate::host::host() else { return };
    let Some(pass) = pass(&host.device) else { return };
    let active_mode = mode();
    let use_nis = active_mode == SharpenMode::Nis;
    let pipeline = if use_nis {
        pass.pipeline(&host.device, hdr)
    } else {
        pass.rcas_pipeline(&host.device)
    };
    let Some(pipeline) = pipeline else { return };
    // SAFETY: a live resource.
    let desc = unsafe { output.GetDesc() };
    let Some(copy) = pass.copy(&host.device, &desc, hdr) else { return };
    let (width, height) = (desc.Width as u32, desc.Height);
    let slot = pass.next.fetch_add(1, Relaxed) % (VIEWS / 2) * 2;
    let cpu = |at: u32| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: pass.cpu + ((slot + at) * pass.step) as usize };
    let read = D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: desc.Format,
        ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            Texture2D: D3D12_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1, ..Default::default() },
        },
    };
    let write = D3D12_UNORDERED_ACCESS_VIEW_DESC {
        Format: desc.Format,
        ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
        Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_UAV { MipSlice: 0, PlaneSlice: 0 } },
    };
    let location = |texture: &ID3D12Resource| D3D12_TEXTURE_COPY_LOCATION {
        // SAFETY: a borrowed pointer the location never releases.
        pResource: unsafe { std::mem::transmute_copy(texture) },
        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
    };
    let [output_there, output_back] = crate::barriers::around(output, FIRST, LAYOUT_UNORDERED_ACCESS, ACCESS_COPY_SOURCE);
    let [copy_there, copy_back] = crate::barriers::around(&copy, FIRST, LAYOUT_COMMON, ACCESS_COPY_DEST);
    crate::cardzones::own(list, if use_nis { "layer: NIS sharpening of DLSS's picture" } else { "layer: RCAS/CAS sharpening of DLSS's picture" });
    #[cfg(feature = "diagnostics")]
    list.note_op(|| format!("{} sharpening (ours): DLSS's output copied, sharpened back into it", active_mode.label()));
    let l = &list.raw();
    // SAFETY: an open list; slots of our heap; the output, live, and our
    // texture, which the list keeps; our heap, root signature and pipeline,
    // live as long as the process; constants of the root signature's count.
    unsafe {
        host.device.CreateShaderResourceView(&copy, Some(&read), cpu(0));
        crate::shows::wrote(cpu(0), Some(&copy), "as sharpening's view of its copy of the upscaled picture");
        host.device.CreateUnorderedAccessView(output, None::<&ID3D12Resource>, Some(&write), cpu(1));
        crate::shows::wrote(cpu(1), Some(output), "as sharpening's view of the upscaled picture");
        crate::barriers::record_textures(l, &[output_there, copy_there]);
        l.CopyTextureRegion(&location(&copy), 0, 0, 0, &location(output), None);
        crate::barriers::record_textures(l, &[output_back, copy_back]);
        l.SetDescriptorHeaps(&[Some(pass.views.clone())]);
        let table = D3D12_GPU_DESCRIPTOR_HANDLE { ptr: pass.gpu + u64::from(slot * pass.step) };
        if use_nis {
            let constants = config(strength, width, height, hdr);
            l.SetComputeRootSignature(&pass.root);
            l.SetPipelineState(pipeline);
            l.SetComputeRoot32BitConstants(0, CONSTANTS, (&raw const constants).cast(), 0);
            l.SetComputeRootDescriptorTable(1, table);
            l.Dispatch(width.div_ceil(BLOCK), height.div_ceil(BLOCK), 1);
        } else {
            let rcas_flags = u32::from(hdr) | (u32::from(active_mode == SharpenMode::Cas) << 1);
            let params = [width, height, strength.to_bits(), rcas_flags];
            l.SetComputeRootSignature(&pass.rcas_root);
            l.SetPipelineState(pipeline);
            l.SetComputeRoot32BitConstants(0, RCAS_CONSTANTS, params.as_ptr().cast(), 0);
            l.SetComputeRootDescriptorTable(1, table);
            l.Dispatch(width.div_ceil(RCAS_GROUP), height.div_ceil(RCAS_GROUP), 1);
        }
    }
    list.keep(&copy);
    state.after_foreign(list);
    PASSES.fetch_add(1, Relaxed);
}

/// For the settings menu: which sharpener runs, or why none.
pub fn status() -> String {
    if strength() <= 0.0 {
        return larp_core::i18n::text("status.sharpen_off").to_owned();
    }
    if let Some(why) = GIVEN_UP.get() {
        return larp_core::i18n::format("status.sharpen_nis_failed", &[why]);
    }
    match crate::dlss::upscaler() {
        crate::dlss::DLSS if LAST_DLSS.load(Relaxed) != 0 => {
            let mode = if HDR.load(Relaxed) {
                larp_core::i18n::text("status.sharpen_mode_hdr")
            } else {
                "SDR"
            };
            larp_core::i18n::format("status.sharpen_nis_mode", &[&mode])
        }
        crate::dlss::DLSS => larp_core::i18n::text("status.sharpen_nis").to_owned(),
        crate::dlss::FSR => larp_core::i18n::text("status.sharpen_fsr").to_owned(),
        _ => larp_core::i18n::text("status.sharpen_title_unsupported").to_owned(),
    }
}

/// The report's line (diagnostics builds), once DLSS has evaluated.
#[cfg(feature = "diagnostics")]
pub(crate) fn report(frames: f64) {
    if LAST_DLSS.load(Relaxed) == 0 {
        return;
    }
    tracing::debug!(
        "  sharpening (NIS on DLSS's picture) per frame: {:.2} passes; strength {:.2}; since the start {} copies of the \
         output made{}",
        PASSES.swap(0, Relaxed) as f64 / frames,
        strength(),
        MADE.load(Relaxed),
        GIVEN_UP.get().map_or(String::new(), |why| format!("; given up: {why}")),
    );
}

#[cfg(test)]
mod tests {
    use windows::core::s;

    use super::{NIS_MAIN, NIS_SCALER, source};

    const FP16_MAX: f32 = 65504.0;
    const HDR_COMPRESSION_FACTOR: f32 = 0.282_842_73;

    fn scaler_source(hdr: bool) -> String {
        let options = format!(
            "#define NIS_SCALER 1\n#define NIS_HDR_MODE {}\n#define NIS_CLAMP_OUTPUT {}\n",
            u8::from(hdr),
            u8::from(!hdr)
        );
        options + &NIS_MAIN.replacen("#include \"NIS_Scaler.h\"", NIS_SCALER, 1)
    }

    fn sanitize_finite_non_neg(v: f32) -> f32 {
        if v.is_finite() { v.clamp(0.0, FP16_MAX) } else { 0.0 }
    }

    fn sanitize_finite_linear(v: f32) -> f32 {
        if v.is_finite() { v.clamp(-FP16_MAX, FP16_MAX) } else { 0.0 }
    }

    fn sanitize_finite_gain(v: f32) -> f32 {
        if v.is_finite() { v.max(0.0) } else { 1.0 }
    }

    fn sanitize_linear_rgb(rgb: [f32; 3]) -> [f32; 3] {
        rgb.map(sanitize_finite_linear)
    }

    fn scale_and_clamp_linear_rgb(rgb: [f32; 3], corr: f32) -> [f32; 3] {
        let gain = sanitize_finite_gain(corr);
        sanitize_linear_rgb(rgb.map(|c| c * gain))
    }

    fn get_y_linear(rgb: [f32; 3]) -> f32 {
        0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2]
    }

    fn get_y_linear_hdr(rgb: [f32; 3]) -> f32 {
        let safe = sanitize_linear_rgb(rgb);
        get_y_linear(safe).max(0.0).sqrt() * HDR_COMPRESSION_FACTOR
    }

    fn nvsharpen_linear_hdr(rgb: [f32; 3], old_y: f32, usm_y: f32) -> ([f32; 3], f32) {
        let safe = sanitize_linear_rgb(rgb);
        let k_eps = 1e-4 * HDR_COMPRESSION_FACTOR * HDR_COMPRESSION_FACTOR;
        let new_y = sanitize_finite_non_neg(old_y + usm_y);
        let old_y = sanitize_finite_non_neg(old_y);
        let corr = (new_y * new_y + k_eps) / (old_y * old_y + k_eps);
        (scale_and_clamp_linear_rgb(safe, corr), corr)
    }

    fn nvscaler_linear_hdr(rgb: [f32; 3], op_y: f32) -> ([f32; 3], f32) {
        let safe = sanitize_linear_rgb(rgb);
        let k_eps = 1e-4;
        let k_norm = 1.0 / HDR_COMPRESSION_FACTOR;
        let op_yn = sanitize_finite_non_neg(op_y) * k_norm;
        let corr = (op_yn * op_yn + k_eps) / (get_y_linear(safe).max(0.0) + k_eps);
        (scale_and_clamp_linear_rgb(safe, corr), corr)
    }

    fn section_between<'a>(text: &'a str, start: &str, end: &str) -> &'a str {
        let (_, tail) = text.split_once(start).unwrap_or_else(|| panic!("missing start: {start}"));
        let (body, _) = tail.split_once(end).unwrap_or_else(|| panic!("missing end: {end}"));
        body
    }

    #[test]
    fn rcas_cas_shader_compiles_without_embedded_root_signature_and_mode_parses() {
        assert!(!super::RCAS_CAS_SOURCE.contains("[RootSignature"));
        let code = crate::host::compile(super::RCAS_CAS_SOURCE, s!("main"), s!("cs_5_1"))
            .expect("RCAS/CAS HLSL must compile under cs_5_1");
        assert!(!code.is_empty());
        assert_eq!(super::SharpenMode::parse(None), super::SharpenMode::Rcas);
        assert_eq!(super::SharpenMode::parse(Some("rcas")), super::SharpenMode::Rcas);
        assert_eq!(super::SharpenMode::parse(Some("CAS")), super::SharpenMode::Cas);
        assert_eq!(super::SharpenMode::parse(Some("nis")), super::SharpenMode::Nis);
    }

    #[test]
    fn nis_variants_compile_in_sdr_and_linear_hdr_modes() {
        for (name, src) in [
            ("NVSharpen SDR", source(false)),
            ("NVSharpen linear HDR", source(true)),
            ("NVScaler SDR", scaler_source(false)),
            ("NVScaler linear HDR", scaler_source(true)),
        ] {
            let bytecode = crate::host::compile(&src, s!("main"), s!("cs_5_1"))
                .unwrap_or_else(|e| panic!("{name} failed to compile: {e}"));
            assert!(!bytecode.is_empty(), "{name} produced empty DXBC");
        }
    }

    #[test]
    fn nis_linear_hdr_shader_source_contract() {
        assert!(source(false).starts_with(
            "#define NIS_SCALER 0\n#define NIS_HDR_MODE 0\n#define NIS_CLAMP_OUTPUT 1\n"
        ));
        assert!(source(true).starts_with(
            "#define NIS_SCALER 0\n#define NIS_HDR_MODE 1\n#define NIS_CLAMP_OUTPUT 0\n"
        ));

        let is_finite = section_between(NIS_SCALER, "NVB isFiniteNVF(NVF v)", "NVF sanitizeFiniteNonNeg");
        assert!(is_finite.contains("0x7f800000u"));
        assert!(is_finite.contains("!isnan(v) && !isinf(v)"));

        let sanitize_linear =
            section_between(NIS_SCALER, "NVF sanitizeFiniteLinear(NVF v)", "NVF sanitizeFiniteGain");
        assert!(sanitize_linear.contains("isFiniteNVF(v)"));
        assert!(sanitize_linear.contains("-65504.0f"));
        assert!(sanitize_linear.contains("65504.0f"));

        let sanitize_rgb = section_between(
            NIS_SCALER,
            "NVF3 sanitizeLinearRGB(NVF3 rgba)",
            "NVF3 scaleAndClampLinearRGB",
        );
        assert!(sanitize_rgb.contains("sanitizeFiniteLinear("));
        assert!(!sanitize_rgb.contains("sanitizeFiniteNonNeg("));

        let scale_clamp = section_between(
            NIS_SCALER,
            "NVF3 scaleAndClampLinearRGB(NVF3 rgba, NVF corr)",
            "NVF getY(NVF3 rgba)",
        );
        assert!(scale_clamp.contains("sanitizeLinearRGB(rgba * sanitizeFiniteGain(corr))"));
        assert!(!scale_clamp.contains("NVF3(0.0f, 0.0f, 0.0f)"));

        let get_y = section_between(NIS_SCALER, "NVF getY(NVF3 rgba)", "NVF getYLinear(NVF3 rgba)");
        let get_y_hdr = section_between(get_y, "#elif NIS_HDR_MODE == NIS_HDR_MODE_LINEAR", "#else");
        assert!(get_y_hdr.contains("rgba = sanitizeLinearRGB(rgba);"));
        assert!(get_y_hdr.contains("sqrt(max("));

        let nvscaler = section_between(NIS_SCALER, "void NVScaler(", "void NVSharpen(");
        let nvscaler_hdr =
            section_between(nvscaler, "#if NIS_HDR_MODE == NIS_HDR_MODE_LINEAR", "#else");
        assert!(nvscaler_hdr.contains("op.xyz = sanitizeLinearRGB(op.xyz);"));
        assert!(nvscaler_hdr.contains("scaleAndClampLinearRGB(op.xyz, corr);"));
        assert!(!nvscaler_hdr.contains("4.0f"));

        let (_, nvsharpen) = NIS_SCALER.split_once("void NVSharpen(").expect("NVSharpen present");
        let nvsharpen_hdr =
            section_between(nvsharpen, "#if NIS_HDR_MODE == NIS_HDR_MODE_LINEAR", "#else");
        assert!(nvsharpen_hdr.contains("op.xyz = sanitizeLinearRGB(op.xyz);"));
        assert!(nvsharpen_hdr.contains("scaleAndClampLinearRGB(op.xyz, corr);"));
        assert!(!nvsharpen_hdr.contains("4.0f"));
    }

    #[test]
    fn preserves_negative_linear_rgb_and_unclamped_hdr_gain_while_sanitizing_nonfinite() {
        // Negative wide-gamut / TAA ringing channels retain their sign in RGB and luma weighting.
        let negative_channel = [-0.25, 0.5, 0.1];
        assert_eq!(sanitize_linear_rgb(negative_channel), negative_channel);
        let expected_y = (0.2126 * -0.25_f32 + 0.7152 * 0.5 + 0.0722 * 0.1).sqrt()
            * HDR_COMPRESSION_FACTOR;
        assert!((get_y_linear_hdr(negative_channel) - expected_y).abs() < 1e-6);

        // Net-negative luminance clamps only inside sqrt() without zeroing the RGB channels.
        let net_negative = [-0.5, 0.05, 0.0];
        assert_eq!(sanitize_linear_rgb(net_negative), net_negative);
        assert_eq!(get_y_linear_hdr(net_negative), 0.0);
        let (scaled_neg, _) = nvsharpen_linear_hdr(net_negative, 0.0, 0.25);
        assert!(scaled_neg[0] < -0.5, "negative channel lost its sign: {scaled_neg:?}");
        assert!(scaled_neg.iter().all(|c| c.is_finite() && (-FP16_MAX..=FP16_MAX).contains(c)));

        // Dim pixel next to bright edge legitimately needs corr > 4.0.
        let dim_rgb = [0.001, 0.001, 0.001];
        let old_y = get_y_linear_hdr(dim_rgb);
        let target_y = get_y_linear_hdr([1.0, 1.0, 1.0]);
        let (sharpened, sharpen_corr) = nvsharpen_linear_hdr(dim_rgb, old_y, target_y - old_y);
        assert!(sharpen_corr > 4.0, "expected corr > 4.0, got {sharpen_corr}");
        assert!(sharpened[0] > 0.5, "expected unclipped HDR boost, got {sharpened:?}");

        let (scaled, scaler_corr) = nvscaler_linear_hdr(dim_rgb, target_y);
        assert!(scaler_corr > 4.0, "expected scaler corr > 4.0, got {scaler_corr}");
        assert!(scaled[0] > 0.5, "expected unclipped NVScaler boost, got {scaled:?}");

        // Non-finite inputs become 0.0, and huge finite values clamp within [-65504, 65504].
        assert_eq!(sanitize_linear_rgb([f32::NAN, f32::INFINITY, f32::NEG_INFINITY]), [0.0; 3]);
        assert_eq!(
            sanitize_linear_rgb([100_000.0, -100_000.0, 12.5]),
            [FP16_MAX, -FP16_MAX, 12.5]
        );
        let (clamped, _) = nvsharpen_linear_hdr([100.0, -100.0, 1.0], old_y, target_y - old_y);
        assert_eq!(clamped[0], FP16_MAX);
        assert_eq!(clamped[1], -FP16_MAX);
        assert!((clamped[2] - sharpen_corr).abs() < 1e-2);

        let (nonfinite_sharpen, _) =
            nvsharpen_linear_hdr([f32::NAN, -0.25, f32::INFINITY], f32::NAN, f32::NEG_INFINITY);
        assert_eq!(nonfinite_sharpen, [0.0, -0.25, 0.0]);
        let (nonfinite_scaler, _) =
            nvscaler_linear_hdr([f32::NEG_INFINITY, 0.5, f32::NAN], f32::NAN);
        assert!(nonfinite_scaler.iter().all(|c| c.is_finite()));
        assert_eq!(nonfinite_scaler[0], 0.0);
        assert_eq!(nonfinite_scaler[2], 0.0);
    }
}
