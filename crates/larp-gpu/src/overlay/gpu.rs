//! Native Direct3D 12 frosted-glass, padded dirty-rect Dual-Filter Kawase
//! blur, SDF vector, and `R8_UNORM` glyph renderer for the overlay & settings
//! modal. Compiled dynamically via `crate::host::compile` (`Cache: NONE`).

use std::sync::Mutex;

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::s;

use super::atlas::{FontFace, GlyphAtlas};
use crate::host::{Host, transition};

const SLICE_COUNT: usize = 8;
const SLICE_MAX_CMDS: usize = 8192;
const ATLAS_MAX_UPLOAD_BYTES: usize = 2048 * 2048;
const HALO_PX: i32 = 20;

pub const KIND_GLASS: u32 = 0;
pub const KIND_RECT: u32 = 1;
pub const KIND_LINE: u32 = 2;
pub const KIND_GLYPH: u32 = 3;

pub const FLAG_HAS_BLUR: u32 = 1 << 0;
pub const FLAG_GRAD_VERT: u32 = 1 << 1;
pub const FLAG_BORDER: u32 = 1 << 2;
pub const FLAG_DASHED: u32 = 1 << 3;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrawCmd {
    pub rect: [f32; 4],
    pub aux: [f32; 4],
    pub uv: [f32; 4],
    pub clip: [f32; 4],
    pub col0: u32,
    pub col1: u32,
    pub kind: u32,
    pub flags: u32,
}

#[inline]
pub const fn pack_rgba(rgb: [u8; 3], a: u8) -> u32 {
    ((a as u32) << 24) | ((rgb[2] as u32) << 16) | ((rgb[1] as u32) << 8) | (rgb[0] as u32)
}

#[inline]
pub fn pack_rgbaf(rgb: [u8; 3], a: f32) -> u32 {
    pack_rgba(rgb, (a.clamp(0.0, 1.0) * 255.0).round() as u8)
}

const SHADER_SOURCE: &str = r#"
#define RS "RootFlags(0), RootConstants(num32BitConstants=16, b0), SRV(t0), DescriptorTable(SRV(t1, numDescriptors=2)), StaticSampler(s0, filter=FILTER_MIN_MAG_MIP_LINEAR, addressU=TEXTURE_ADDRESS_CLAMP, addressV=TEXTURE_ADDRESS_CLAMP)"

cbuffer Params : register(b0) {
    float vp_w;
    float vp_h;
    uint base_cmd;
    uint flags;          // bit0=linear_scrgb, bit1=pq_hdr, bit2=blur_up_vertical
    float paper_white;
    float global_alpha;
    float tex_inv_w;
    float tex_inv_h;
    float uv_min_x;
    float uv_min_y;
    float uv_max_x;
    float uv_max_y;
    float blur_offset;
    float pad0;
    float pad1;
    float pad2;
};

struct DrawCmd {
    float4 rect;
    float4 aux;
    float4 uv;
    float4 clip;
    uint col0;
    uint col1;
    uint kind;
    uint cflags;
};

StructuredBuffer<DrawCmd> cmds : register(t0);
Texture2D<float4> blur_tex : register(t1);
Texture2D<float> atlas_tex : register(t2);
SamplerState lin_clamp : register(s0);

static const float PQ_M1 = 0.1593017578125;
static const float PQ_M2 = 78.84375;
static const float PQ_C1 = 0.8359375;
static const float PQ_C2 = 18.8515625;
static const float PQ_C3 = 18.6875;

static const float3x3 BT709_TO_BT2020 = {
    0.6274039, 0.3292830, 0.0433131,
    0.0690973, 0.9195404, 0.0113623,
    0.0163914, 0.0880133, 0.8955953,
};

static const float3x3 BT2020_TO_BT709 = {
     1.6604910, -0.5876411, -0.0728499,
    -0.1245505,  1.1328999, -0.0083494,
    -0.0181508, -0.1005789,  1.1187297,
};

float3 srgb_to_linear(float3 c) {
    float3 lo = c / 12.92;
    float3 hi = pow(max((c + 0.055) / 1.055, 0.0), 2.4);
    return lerp(hi, lo, step(c, 0.04045));
}

float3 linear_to_srgb(float3 c) {
    c = saturate(c);
    float3 lo = c * 12.92;
    float3 hi = 1.055 * pow(c, 1.0 / 2.4) - 0.055;
    return lerp(hi, lo, step(c, 0.0031308));
}

float3 pq_to_linear_nits(float3 pq) {
    float3 p = pow(max(pq, 0.0), 1.0 / PQ_M2);
    float3 num = max(p - PQ_C1, 0.0);
    float3 den = max(PQ_C2 - PQ_C3 * p, 1e-6);
    float3 lin2020 = pow(num / den, 1.0 / PQ_M1) * 10000.0;
    return max(mul(BT2020_TO_BT709, lin2020), 0.0);
}

float3 linear_709_to_pq(float3 lin709, float white_nits) {
    float3 lin2020 = max(mul(BT709_TO_BT2020, lin709), 0.0) * (white_nits / 10000.0);
    float3 q = pow(saturate(lin2020), PQ_M1);
    return pow((PQ_C1 + PQ_C2 * q) / (1.0 + PQ_C3 * q), PQ_M2);
}

float3 decode_backdrop_to_ui(float3 raw) {
    if ((flags & 2u) != 0u) {
        float3 nits = pq_to_linear_nits(raw);
        return saturate(min(nits, 250.0) / 250.0);
    }
    if ((flags & 1u) != 0u) {
        return saturate(clamp(raw, 0.0, 3.125) / 3.125);
    }
    return saturate(srgb_to_linear(saturate(raw)));
}

float3 encode_ui_to_output(float3 ui_lin) {
    if ((flags & 2u) != 0u) {
        return linear_709_to_pq(ui_lin, paper_white);
    }
    if ((flags & 1u) != 0u) {
        return ui_lin * (paper_white / 80.0);
    }
    return linear_to_srgb(ui_lin);
}

float4 unpack_rgba(uint u) {
    return float4(u & 255u, (u >> 8) & 255u, (u >> 16) & 255u, (u >> 24) & 255u) / 255.0;
}

float sd_round_box(float2 p, float2 half_sz, float r) {
    float2 q = abs(p) - half_sz + r;
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
}

float hash12(float2 p) {
    float3 p3 = frac(float3(p.xyx) * 0.1031);
    p3 += dot(p3, p3.yzx + 33.33);
    return frac((p3.x + p3.y) * p3.z);
}

// --- Fullscreen Blur VS/PS ---
struct BlurVSOut {
    float4 pos : SV_Position;
    float2 uv  : TEXCOORD0;
};

[RootSignature(RS)]
BlurVSOut blur_vs(uint vid : SV_VertexID) {
    BlurVSOut o;
    float2 grid = float2(vid & 1u, vid >> 1u) * 2.0;
    o.pos = float4(grid.x * 2.0 - 1.0, 1.0 - grid.y * 2.0, 0.0, 1.0);
    o.uv = grid;
    return o;
}

float2 clamp_blur_uv(float2 uv) {
    return clamp(uv, float2(uv_min_x, uv_min_y), float2(uv_max_x, uv_max_y));
}

[RootSignature(RS)]
float4 blur_down_decode_ps(BlurVSOut i) : SV_Target {
    float2 d = float2(tex_inv_w, tex_inv_h) * blur_offset;
    float2 u = lerp(float2(uv_min_x, uv_min_y), float2(uv_max_x, uv_max_y), i.uv);
    float3 c0 = decode_backdrop_to_ui(blur_tex.SampleLevel(lin_clamp, clamp_blur_uv(u + float2(-d.x, -d.y)), 0).rgb);
    float3 c1 = decode_backdrop_to_ui(blur_tex.SampleLevel(lin_clamp, clamp_blur_uv(u + float2( d.x, -d.y)), 0).rgb);
    float3 c2 = decode_backdrop_to_ui(blur_tex.SampleLevel(lin_clamp, clamp_blur_uv(u + float2(-d.x,  d.y)), 0).rgb);
    float3 c3 = decode_backdrop_to_ui(blur_tex.SampleLevel(lin_clamp, clamp_blur_uv(u + float2( d.x,  d.y)), 0).rgb);
    return float4((c0 + c1 + c2 + c3) * 0.25, 1.0);
}

[RootSignature(RS)]
float4 blur_down_ps(BlurVSOut i) : SV_Target {
    float2 d = float2(tex_inv_w, tex_inv_h) * blur_offset;
    float2 u = i.uv;
    float3 sum = blur_tex.SampleLevel(lin_clamp, clamp_blur_uv(u), 0).rgb * 4.0;
    sum += blur_tex.SampleLevel(lin_clamp, clamp_blur_uv(u + float2(-d.x, -d.y)), 0).rgb;
    sum += blur_tex.SampleLevel(lin_clamp, clamp_blur_uv(u + float2( d.x, -d.y)), 0).rgb;
    sum += blur_tex.SampleLevel(lin_clamp, clamp_blur_uv(u + float2(-d.x,  d.y)), 0).rgb;
    sum += blur_tex.SampleLevel(lin_clamp, clamp_blur_uv(u + float2( d.x,  d.y)), 0).rgb;
    return float4(sum / 8.0, 1.0);
}

[RootSignature(RS)]
float4 blur_up_ps(BlurVSOut i) : SV_Target {
    float2 d = float2(tex_inv_w, tex_inv_h) * blur_offset;
    float2 u = i.uv;
    float3 sum = 0.0;
    sum += blur_tex.SampleLevel(lin_clamp, clamp_blur_uv(u + float2(-d.x * 2.0, 0.0)), 0).rgb;
    sum += blur_tex.SampleLevel(lin_clamp, clamp_blur_uv(u + float2( d.x * 2.0, 0.0)), 0).rgb;
    sum += blur_tex.SampleLevel(lin_clamp, clamp_blur_uv(u + float2(0.0, -d.y * 2.0)), 0).rgb;
    sum += blur_tex.SampleLevel(lin_clamp, clamp_blur_uv(u + float2(0.0,  d.y * 2.0)), 0).rgb;
    sum += blur_tex.SampleLevel(lin_clamp, clamp_blur_uv(u + float2(-d.x, -d.y)), 0).rgb * 2.0;
    sum += blur_tex.SampleLevel(lin_clamp, clamp_blur_uv(u + float2( d.x, -d.y)), 0).rgb * 2.0;
    sum += blur_tex.SampleLevel(lin_clamp, clamp_blur_uv(u + float2(-d.x,  d.y)), 0).rgb * 2.0;
    sum += blur_tex.SampleLevel(lin_clamp, clamp_blur_uv(u + float2( d.x,  d.y)), 0).rgb * 2.0;
    return float4(sum / 12.0, 1.0);
}

// --- Instanced UI Pass ---
struct UIVSOut {
    float4 pos       : SV_Position;
    float4 local_sz  : TEXCOORD0; // xy = local center offset, zw = half_size
    float4 uv_seg    : TEXCOORD1;
    nointerpolation uint cmd_idx : TEXCOORD2;
};

static const float2 QUAD_CORNERS[6] = {
    float2(0.0, 0.0), float2(1.0, 0.0), float2(0.0, 1.0),
    float2(1.0, 0.0), float2(1.0, 1.0), float2(0.0, 1.0),
};

[RootSignature(RS)]
UIVSOut ui_vs(uint vid : SV_VertexID, uint iid : SV_InstanceID) {
    uint idx = base_cmd + iid;
    DrawCmd c = cmds[idx];
    float2 corner = QUAD_CORNERS[vid];
    UIVSOut o;
    o.cmd_idx = idx;

    if (c.kind == 2u) {
        float2 a = c.rect.xy;
        float2 b = c.rect.zw;
        float2 d = b - a;
        float len = max(length(d), 0.001);
        float2 fwd = d / len;
        float2 perp = float2(-fwd.y, fwd.x);
        float pad = c.aux.x + 1.5;
        float2 p = a + fwd * lerp(-pad, len + pad, corner.x) + perp * lerp(-pad, pad, corner.y);
        o.pos = float4(p.x / vp_w * 2.0 - 1.0, 1.0 - p.y / vp_h * 2.0, 0.0, 1.0);
        o.local_sz = float4(a, b);
        o.uv_seg = float4(len, 0.0, 0.0, 0.0);
        return o;
    }

    float margin = (c.kind == 3u) ? 0.0 : 2.0;
    float2 min_xy = c.rect.xy - margin;
    float2 max_xy = c.rect.xy + c.rect.zw + margin;
    float2 p = lerp(min_xy, max_xy, corner);
    float2 half_sz = c.rect.zw * 0.5;
    float2 center = c.rect.xy + half_sz;
    o.pos = float4(p.x / vp_w * 2.0 - 1.0, 1.0 - p.y / vp_h * 2.0, 0.0, 1.0);
    o.local_sz = float4(p - center, half_sz);
    o.uv_seg = lerp(float4(c.uv.xy, corner), float4(c.uv.zw, corner), float4(corner.x, corner.y, 0.0, 0.0));
    if (c.kind == 3u) {
        o.uv_seg.xy = lerp(c.uv.xy, c.uv.zw, corner);
    }
    return o;
}

[RootSignature(RS)]
float4 ui_ps(UIVSOut i) : SV_Target {
    DrawCmd c = cmds[i.cmd_idx];
    if (c.clip.z > c.clip.x && (i.pos.x < c.clip.x || i.pos.x > c.clip.z || i.pos.y < c.clip.y || i.pos.y > c.clip.w)) {
        discard;
    }

    if (c.kind == 3u) {
        float cov = atlas_tex.SampleLevel(lin_clamp, i.uv_seg.xy, 0);
        if (cov <= 0.002) discard;
        float4 col = unpack_rgba(c.col0);
        float a = pow(cov, 0.88) * col.a * global_alpha;
        return float4(encode_ui_to_output(srgb_to_linear(col.rgb)), a);
    }

    if (c.kind == 2u) {
        float2 a = i.local_sz.xy;
        float2 b = i.local_sz.zw;
        float2 pa = i.pos.xy - a;
        float2 ba = b - a;
        float ba_dot = max(dot(ba, ba), 1e-4);
        float h = clamp(dot(pa, ba) / ba_dot, 0.0, 1.0);
        float dist = length(pa - ba * h);
        float aa = saturate(c.aux.x + 0.55 - dist);
        if ((c.cflags & 8u) != 0u) {
            float period = max(c.aux.y, 2.0);
            float along = h * i.uv_seg.x;
            aa *= step(frac(along / period), 0.52);
        }
        float4 col = unpack_rgba(c.col0);
        if (aa <= 0.002) discard;
        return float4(encode_ui_to_output(srgb_to_linear(col.rgb)), col.a * aa * global_alpha);
    }

    float2 p = i.local_sz.xy;
    float2 half_sz = i.local_sz.zw;
    float r = min(c.aux.x, min(half_sz.x, half_sz.y));
    float d = sd_round_box(p, half_sz, r);

    if (c.kind == 0u) {
        float border_px = max(c.aux.y, 1.0);
        float outer_cov = saturate(border_px + 0.5 - max(d, 0.0)) * step(0.0, d);
        float panel_cov = saturate(0.5 - d);
        float total_cov = saturate(panel_cov + outer_cov * 0.55);
        if (total_cov <= 0.002) discard;

        float4 glass_tint = unpack_rgba(c.col0);
        float3 tint_lin = srgb_to_linear(glass_tint.rgb);
        float3 rgb_lin = tint_lin;
        float out_alpha = glass_tint.a * global_alpha;

        if ((c.cflags & 1u) != 0u && global_alpha > 0.25) {
            float2 screen_uv = i.pos.xy * float2(1.0 / vp_w, 1.0 / vp_h);
            float2 denom = max(float2(uv_max_x - uv_min_x, uv_max_y - uv_min_y), 1e-5);
            float2 blur_uv = clamp((screen_uv - float2(uv_min_x, uv_min_y)) / denom, 0.0, 1.0);
            float3 bg_lin = blur_tex.SampleLevel(lin_clamp, blur_uv, 0).rgb;
            // Attenuate bright backgrounds slightly under smoked obsidian glass
            bg_lin = bg_lin / (1.0 + bg_lin * 0.35);
            rgb_lin = lerp(bg_lin, tint_lin, glass_tint.a);
            out_alpha = global_alpha;
        }

        // 1.5% stable screen-space hash grain (+/- 0.008 in sRGB) to eliminate dark banding
        float grain = (hash12(floor(i.pos.xy)) - 0.5) * 0.016;
        float3 out_srgb = saturate(linear_to_srgb(rgb_lin) + grain);
        rgb_lin = srgb_to_linear(out_srgb);

        // Inner cool-white bevel (0.10 sides/bottom, 0.18 along top 1 px edge)
        float inner_ring = saturate(1.0 - abs(d + border_px * 0.5)) * panel_cov;
        float top_boost = saturate(1.0 - max(p.y + half_sz.y - border_px * 1.5, 0.0));
        float rim_a = lerp(0.10, max(c.aux.z, 0.18), top_boost) * inner_ring;
        rgb_lin = lerp(rgb_lin, float3(1.0, 1.0, 1.0), rim_a);

        // Outer 1 px dark hairline stroke for daylight separation
        if (d > 0.0) {
            float stroke_a = saturate(border_px + 0.5 - d) * 0.55 * global_alpha;
            return float4(float3(0.0, 0.0, 0.0), stroke_a);
        }

        return float4(encode_ui_to_output(rgb_lin), out_alpha * panel_cov);
    }

    // KIND_RECT (solid, vertical gradient, and optional hairline border)
    float fill_cov = saturate(0.5 - d);
    if (fill_cov <= 0.002 && (c.cflags & 4u) == 0u) discard;
    float4 c0 = unpack_rgba(c.col0);
    float4 c1 = unpack_rgba(c.col1);
    float4 fill = c0;
    if ((c.cflags & 2u) != 0u) {
        float t = saturate((p.y + half_sz.y) / max(half_sz.y * 2.0, 1.0));
        fill = lerp(c0, c1, t);
    }
    float3 rgb_lin = srgb_to_linear(fill.rgb);
    float alpha = fill.a * fill_cov;
    if ((c.cflags & 4u) != 0u) {
        float bw = max(c.aux.y, 1.0);
        float border_mask = saturate(0.5 - d) * saturate(d + bw + 0.5);
        float3 b_lin = srgb_to_linear(c1.rgb);
        rgb_lin = lerp(rgb_lin, b_lin, border_mask * c1.a);
        alpha = max(alpha, c1.a * border_mask);
    }
    alpha *= global_alpha;
    if (alpha <= 0.002) discard;
    return float4(encode_ui_to_output(rgb_lin), alpha);
}
"#;

struct Pipelines {
    root: ID3D12RootSignature,
    ui_vs: Vec<u8>,
    ui_ps: Vec<u8>,
    blur_pso: Option<ID3D12PipelineState>,
    blur_down_pso: Option<ID3D12PipelineState>,
    blur_up_pso: Option<ID3D12PipelineState>,
    ui_psos: Vec<(i32, Option<ID3D12PipelineState>)>,
}

// SAFETY: D3D12 root signatures and PSOs are free-threaded.
unsafe impl Send for Pipelines {}
// SAFETY: D3D12 root signatures and PSOs are free-threaded.
unsafe impl Sync for Pipelines {}

struct BlurTargets {
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
    src: ID3D12Resource,
    half_a: ID3D12Resource,
    quarter: ID3D12Resource,
    half_b: ID3D12Resource,
    half_w: u32,
    half_h: u32,
    quarter_w: u32,
    quarter_h: u32,
}

impl BlurTargets {
    fn retire_into(self, out: &mut Vec<ID3D12Resource>) {
        out.push(self.src);
        out.push(self.half_a);
        out.push(self.quarter);
        out.push(self.half_b);
    }
}

struct RingUpload {
    resource: ID3D12Resource,
    mapped: *mut u8,
    slice_bytes: usize,
}

// SAFETY: upload memory pointer lives as long as `resource` and slices are disjoint per frame index.
unsafe impl Send for RingUpload {}
// SAFETY: upload memory pointer lives as long as `resource` and slices are disjoint per frame index.
unsafe impl Sync for RingUpload {}

pub struct UiGpuRenderer {
    pipelines: Option<Pipelines>,
    rtv_heap: Option<ID3D12DescriptorHeap>,
    rtv_step: usize,
    srv_heap: Option<ID3D12DescriptorHeap>,
    srv_step: usize,
    cmd_ring: Option<RingUpload>,
    atlas_upload: Option<RingUpload>,
    atlas_tex: Option<(u32, ID3D12Resource)>,
    blur: Option<BlurTargets>,
    pub atlas: GlyphAtlas,
    frame_seq: u64,
    pub(crate) cmds: Vec<DrawCmd>,
}

impl Default for UiGpuRenderer {
    fn default() -> Self {
        Self::new()
    }
}

impl UiGpuRenderer {
    pub fn new() -> Self {
        Self {
            pipelines: None,
            rtv_heap: None,
            rtv_step: 0,
            srv_heap: None,
            srv_step: 0,
            cmd_ring: None,
            atlas_upload: None,
            atlas_tex: None,
            blur: None,
            atlas: GlyphAtlas::new(1024),
            frame_seq: 0,
            cmds: Vec::with_capacity(512),
        }
    }

    pub fn cmds_mut(&mut self) -> &mut Vec<DrawCmd> {
        self.cmds.clear();
        &mut self.cmds
    }

    /// Releases intermediate blur textures when blur is disabled or overlay hides,
    /// deferring destruction onto `retired` so in-flight GPU work finishes safely.
    pub fn drop_blur(&mut self, retired: &mut Vec<ID3D12Resource>) {
        if let Some(old) = self.blur.take() {
            old.retire_into(retired);
        }
    }

    fn ensure_core(&mut self, host: &Host, format: DXGI_FORMAT) -> bool {
        if self.pipelines.is_none() {
            let compiled = || -> windows::core::Result<Pipelines> {
                let blur_vs = crate::host::compile(SHADER_SOURCE, s!("blur_vs"), s!("vs_5_1"))?;
                let blur_down_decode_ps =
                    crate::host::compile(SHADER_SOURCE, s!("blur_down_decode_ps"), s!("ps_5_1"))?;
                let blur_down_ps =
                    crate::host::compile(SHADER_SOURCE, s!("blur_down_ps"), s!("ps_5_1"))?;
                let blur_up_ps =
                    crate::host::compile(SHADER_SOURCE, s!("blur_up_ps"), s!("ps_5_1"))?;
                let ui_vs = crate::host::compile(SHADER_SOURCE, s!("ui_vs"), s!("vs_5_1"))?;
                let ui_ps = crate::host::compile(SHADER_SOURCE, s!("ui_ps"), s!("ps_5_1"))?;
                // SAFETY: root signature is embedded in the compiled shader blob.
                let root: ID3D12RootSignature =
                    unsafe { host.device.CreateRootSignature(0, &ui_ps[..])? };

                let blur_pso = make_pso(
                    &host.device,
                    &root,
                    &blur_vs,
                    &blur_down_decode_ps,
                    DXGI_FORMAT_R16G16B16A16_FLOAT,
                    false,
                );
                let blur_down_pso = make_pso(
                    &host.device,
                    &root,
                    &blur_vs,
                    &blur_down_ps,
                    DXGI_FORMAT_R16G16B16A16_FLOAT,
                    false,
                );
                let blur_up_pso = make_pso(
                    &host.device,
                    &root,
                    &blur_vs,
                    &blur_up_ps,
                    DXGI_FORMAT_R16G16B16A16_FLOAT,
                    false,
                );

                Ok(Pipelines {
                    root,
                    ui_vs,
                    ui_ps,
                    blur_pso,
                    blur_down_pso,
                    blur_up_pso,
                    ui_psos: Vec::new(),
                })
            };
            match compiled() {
                Ok(p) => self.pipelines = Some(p),
                Err(e) => {
                    tracing::warn!(error = %e, "overlay gpu: shader compile failed");
                    return false;
                }
            }
        }

        if let Some(p) = self.pipelines.as_mut()
            && !p.ui_psos.iter().any(|(f, _)| *f == format.0)
        {
            let pso = make_pso(&host.device, &p.root, &p.ui_vs, &p.ui_ps, format, true);
            p.ui_psos.push((format.0, pso));
        }

        if self.rtv_heap.is_none() {
            // SAFETY: creates a small non-shader-visible RTV heap for blur/backbuffer passes.
            let Ok(heap) = (unsafe {
                host.device.CreateDescriptorHeap::<ID3D12DescriptorHeap>(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                    NumDescriptors: 8,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_NONE,
                    NodeMask: 0,
                })
            }) else {
                return false;
            };
            // SAFETY: valid device.
            self.rtv_step = unsafe {
                host.device
                    .GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV)
            } as usize;
            self.rtv_heap = Some(heap);
        }

        if self.srv_heap.is_none() {
            // SAFETY: creates a private shader-visible CBV/SRV heap (slots 0..=4 for blur/atlas).
            let Ok(heap) = (unsafe {
                host.device.CreateDescriptorHeap::<ID3D12DescriptorHeap>(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: 8,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })
            }) else {
                return false;
            };
            // SAFETY: valid device.
            self.srv_step = unsafe {
                host.device
                    .GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV)
            } as usize;
            self.srv_heap = Some(heap);
        }

        if self.cmd_ring.is_none() {
            let slice_bytes = (SLICE_MAX_CMDS * std::mem::size_of::<DrawCmd>()).next_multiple_of(256);
            let total = (slice_bytes * SLICE_COUNT) as u64;
            let Some(ring) = make_upload_ring(&host.device, total, slice_bytes) else {
                return false;
            };
            self.cmd_ring = Some(ring);
        }

        if self.atlas_upload.is_none() {
            let slice_bytes = ATLAS_MAX_UPLOAD_BYTES;
            let Some(ring) = make_upload_ring(&host.device, slice_bytes as u64, slice_bytes) else {
                return false;
            };
            self.atlas_upload = Some(ring);
        }

        true
    }

    fn ensure_atlas(&mut self, host: &Host, list: &ID3D12GraphicsCommandList, wanted_size: u32, retired: &mut Vec<ID3D12Resource>) -> bool {
        let wanted = wanted_size.clamp(1024, 2048);
        if self.atlas.width != wanted {
            self.atlas.resize_clear(wanted);
        }
        let need_new_tex = self.atlas_tex.as_ref().is_none_or(|(sz, _)| *sz != wanted);
        if need_new_tex {
            if let Some((_, old)) = self.atlas_tex.take() {
                retired.push(old);
            }
            let Some(tex) = make_texture_2d(
                &host.device,
                wanted,
                wanted,
                DXGI_FORMAT_R8_UNORM,
                D3D12_RESOURCE_FLAG_NONE,
                D3D12_RESOURCE_STATE_COPY_DEST,
            ) else {
                return false;
            };
            let Some(srv_heap) = self.srv_heap.as_ref() else {
                return false;
            };
            let cpu = srv_cpu(srv_heap, self.srv_step, 4);
            let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT_R8_UNORM,
                ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2D: D3D12_TEX2D_SRV {
                        MostDetailedMip: 0,
                        MipLevels: 1,
                        PlaneSlice: 0,
                        ResourceMinLODClamp: 0.0,
                    },
                },
            };
            // SAFETY: valid device, texture, and SRV descriptor slot 4.
            unsafe { host.device.CreateShaderResourceView(&tex, Some(&desc), cpu) };
            self.atlas.reset();
            self.atlas_tex = Some((wanted, tex));
        }

        if let Some((y0, y1)) = self.atlas.take_dirty_rows() {
            let Some((_, tex)) = self.atlas_tex.as_ref() else {
                return false;
            };
            let Some(upload) = self.atlas_upload.as_ref() else {
                return false;
            };
            let rows = y1.saturating_sub(y0).min(wanted);
            if rows > 0 {
                let row_pitch = wanted.next_multiple_of(D3D12_TEXTURE_DATA_PITCH_ALIGNMENT);
                let src_w = wanted as usize;
                let dst_pitch = row_pitch as usize;
                if dst_pitch * (rows as usize) <= upload.slice_bytes {
                    for r in 0..rows as usize {
                        let src_off = (y0 as usize + r) * src_w;
                        let dst_off = r * dst_pitch;
                        // SAFETY: mapped upload buffer fits `rows * dst_pitch` bytes and is unused while GPU reads after copy barrier.
                        unsafe {
                            std::ptr::copy_nonoverlapping(
                                self.atlas.pixels.as_ptr().add(src_off),
                                upload.mapped.add(dst_off),
                                src_w,
                            );
                        }
                    }
                    let src_loc = D3D12_TEXTURE_COPY_LOCATION {
                        // SAFETY: borrowed reference kept by `self.atlas_upload`.
                        pResource: unsafe { std::mem::transmute_copy(&upload.resource) },
                        Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                            PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                                Offset: 0,
                                Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                                    Format: DXGI_FORMAT_R8_UNORM,
                                    Width: wanted,
                                    Height: rows,
                                    Depth: 1,
                                    RowPitch: row_pitch,
                                },
                            },
                        },
                    };
                    let dst_loc = D3D12_TEXTURE_COPY_LOCATION {
                        // SAFETY: borrowed reference kept by `self.atlas_tex`.
                        pResource: unsafe { std::mem::transmute_copy(tex) },
                        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
                    };
                    if !need_new_tex {
                        // SAFETY: transitions existing atlas texture for partial update.
                        unsafe {
                            list.ResourceBarrier(&[transition(
                                tex,
                                D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                                D3D12_RESOURCE_STATE_COPY_DEST,
                            )]);
                        }
                    }
                    // SAFETY: copy within bounds `[0..wanted, y0..y0+rows]`.
                    unsafe {
                        list.CopyTextureRegion(&dst_loc, 0, y0, 0, &src_loc, None);
                        list.ResourceBarrier(&[transition(
                            tex,
                            D3D12_RESOURCE_STATE_COPY_DEST,
                            D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                        )]);
                    }
                }
            } else if need_new_tex {
                // SAFETY: initial transition if empty upload.
                unsafe {
                    list.ResourceBarrier(&[transition(
                        tex,
                        D3D12_RESOURCE_STATE_COPY_DEST,
                        D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                    )]);
                }
            }
        } else if need_new_tex
            && let Some((_, tex)) = self.atlas_tex.as_ref()
        {
            // SAFETY: initial transition if nothing dirty.
            unsafe {
                list.ResourceBarrier(&[transition(
                    tex,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                )]);
            }
        }

        true
    }

    fn ensure_blur_targets(
        &mut self,
        host: &Host,
        width: u32,
        height: u32,
        format: DXGI_FORMAT,
        retired: &mut Vec<ID3D12Resource>,
    ) -> bool {
        let same = self
            .blur
            .as_ref()
            .is_some_and(|b| b.width == width && b.height == height && b.format == format);
        if same {
            return true;
        }
        self.drop_blur(retired);

        let half_w = (width / 2).max(2);
        let half_h = (height / 2).max(2);
        let quarter_w = (width / 4).max(2);
        let quarter_h = (height / 4).max(2);

        let Some(src) = make_texture_2d(
            &host.device,
            width,
            height,
            format,
            D3D12_RESOURCE_FLAG_NONE,
            D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
        ) else {
            return false;
        };
        let Some(half_a) = make_texture_2d(
            &host.device,
            half_w,
            half_h,
            DXGI_FORMAT_R16G16B16A16_FLOAT,
            D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
            D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
        ) else {
            retired.push(src);
            return false;
        };
        let Some(quarter) = make_texture_2d(
            &host.device,
            quarter_w,
            quarter_h,
            DXGI_FORMAT_R16G16B16A16_FLOAT,
            D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
            D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
        ) else {
            retired.push(src);
            retired.push(half_a);
            return false;
        };
        let Some(half_b) = make_texture_2d(
            &host.device,
            half_w,
            half_h,
            DXGI_FORMAT_R16G16B16A16_FLOAT,
            D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
            D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
        ) else {
            retired.push(src);
            retired.push(half_a);
            retired.push(quarter);
            return false;
        };

        let (Some(rtv_heap), Some(srv_heap)) = (self.rtv_heap.as_ref(), self.srv_heap.as_ref()) else {
            return false;
        };
        // RTVs: 0=half_a, 1=quarter, 2=half_b
        // SRVs: 0=src, 1=half_a, 2=quarter, 3=half_b (slot 4 is atlas_tex)
        // SAFETY: valid device & heap slots.
        unsafe {
            host.device
                .CreateRenderTargetView(&half_a, None, rtv_cpu(rtv_heap, self.rtv_step, 0));
            host.device
                .CreateRenderTargetView(&quarter, None, rtv_cpu(rtv_heap, self.rtv_step, 1));
            host.device
                .CreateRenderTargetView(&half_b, None, rtv_cpu(rtv_heap, self.rtv_step, 2));

            let srv_desc_src = D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: format,
                ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2D: D3D12_TEX2D_SRV {
                        MostDetailedMip: 0,
                        MipLevels: 1,
                        PlaneSlice: 0,
                        ResourceMinLODClamp: 0.0,
                    },
                },
            };
            host.device
                .CreateShaderResourceView(&src, Some(&srv_desc_src), srv_cpu(srv_heap, self.srv_step, 0));
            host.device
                .CreateShaderResourceView(&half_a, None, srv_cpu(srv_heap, self.srv_step, 1));
            host.device
                .CreateShaderResourceView(&quarter, None, srv_cpu(srv_heap, self.srv_step, 2));
            host.device
                .CreateShaderResourceView(&half_b, None, srv_cpu(srv_heap, self.srv_step, 3));
        }

        self.blur = Some(BlurTargets {
            width,
            height,
            format,
            src,
            half_a,
            quarter,
            half_b,
            half_w,
            half_h,
            quarter_w,
            quarter_h,
        });
        true
    }

    /// Executes padded dirty-rect Dual-Filter Kawase blur + instanced UI rendering.
    /// Precondition & postcondition: `back` is `D3D12_RESOURCE_STATE_COPY_DEST`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render(
        &mut self,
        host: &Host,
        list: &ID3D12GraphicsCommandList,
        back: &ID3D12Resource,
        format: DXGI_FORMAT,
        (width, height): (u32, u32),
        blur_rect: Option<[f32; 4]>,
        global_alpha: f32,
        retired: &mut Vec<ID3D12Resource>,
    ) -> Option<Vec<ID3D12Resource>> {
        if self.cmds.is_empty() || width == 0 || height == 0 {
            return None;
        }
        if !self.ensure_core(host, format) {
            return None;
        }
        let atlas_size = if height > 1440 { 2048 } else { 1024 };
        if !self.ensure_atlas(host, list, atlas_size, retired) {
            return None;
        }

        let want_blur = blur_rect.is_some();
        let mut active_blur_uv = [0.0f32, 0.0, 1.0, 1.0];
        let mut blur_active = false;

        if want_blur
            && let Some([rx0, ry0, rx1, ry1]) = blur_rect
            && self.ensure_blur_targets(host, width, height, format, retired)
        {
            let px0 = (rx0.floor() as i32 - HALO_PX).clamp(0, width as i32);
            let py0 = (ry0.floor() as i32 - HALO_PX).clamp(0, height as i32);
            let px1 = (rx1.ceil() as i32 + HALO_PX).clamp(0, width as i32);
            let py1 = (ry1.ceil() as i32 + HALO_PX).clamp(0, height as i32);
            if px1 > px0 && py1 > py0 {
                blur_active = true;
                active_blur_uv = [
                    px0 as f32 / width as f32,
                    py0 as f32 / height as f32,
                    px1 as f32 / width as f32,
                    py1 as f32 / height as f32,
                ];
            }
        } else if !want_blur {
            self.drop_blur(retired);
        }

        let p = self.pipelines.as_ref()?;
        let ui_pso = p.ui_psos.iter().find(|(f, _)| *f == format.0)?.1.as_ref()?;
        let rtv_heap = self.rtv_heap.as_ref()?;
        let srv_heap = self.srv_heap.as_ref()?;
        let cmd_ring = self.cmd_ring.as_ref()?;

        let count = self.cmds.len().min(SLICE_MAX_CMDS);
        let slice_idx = (self.frame_seq as usize) % SLICE_COUNT;
        self.frame_seq = self.frame_seq.wrapping_add(1);
        let slice_offset = slice_idx * cmd_ring.slice_bytes;
        let cmd_gpu_va = unsafe { cmd_ring.resource.GetGPUVirtualAddress() } + slice_offset as u64;
        // SAFETY: `slice_idx` is disjoint in the 8-slice upload ring and fits `count` commands.
        unsafe {
            std::ptr::copy_nonoverlapping(
                self.cmds.as_ptr().cast::<u8>(),
                cmd_ring.mapped.add(slice_offset),
                count * std::mem::size_of::<DrawCmd>(),
            );
        }

        let linear_scrgb = u32::from(format == DXGI_FORMAT_R16G16B16A16_FLOAT);
        let pq_hdr = u32::from(format == DXGI_FORMAT_R10G10B10A2_UNORM && crate::hdr::hdr_active());
        let pflags = linear_scrgb | (pq_hdr << 1);
        let paper_white = crate::hdr::paper_white();

        // Bind shared descriptor heap once (needed across blur + UI passes).
        // SAFETY: `srv_heap` is valid and kept alive by `self`.
        unsafe { list.SetDescriptorHeaps(&[Some(srv_heap.clone())]) };

        if blur_active
            && let (Some(b), Some(down_dec), Some(down), Some(up)) = (
                self.blur.as_ref(),
                p.blur_pso.as_ref(),
                p.blur_down_pso.as_ref(),
                p.blur_up_pso.as_ref(),
            )
        {
            let px0 = (active_blur_uv[0] * width as f32).round() as u32;
            let py0 = (active_blur_uv[1] * height as f32).round() as u32;
            let px1 = (active_blur_uv[2] * width as f32).round().max((px0 + 1) as f32) as u32;
            let py1 = (active_blur_uv[3] * height as f32).round().max((py0 + 1) as f32) as u32;
            let src_box = D3D12_BOX {
                left: px0,
                top: py0,
                front: 0,
                right: px1.min(width),
                bottom: py1.min(height),
                back: 1,
            };
            let src_loc = D3D12_TEXTURE_COPY_LOCATION {
                // SAFETY: borrowed reference kept live for list duration.
                pResource: unsafe { std::mem::transmute_copy(back) },
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
            };
            let dst_loc = D3D12_TEXTURE_COPY_LOCATION {
                // SAFETY: borrowed reference kept live by `retired`/self.
                pResource: unsafe { std::mem::transmute_copy(&b.src) },
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
            };

            // SAFETY: copy ONLY the padded dirty rect from backbuffer, then execute 3-pass Kawase blur.
            unsafe {
                list.ResourceBarrier(&[
                    transition(back, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE),
                    transition(&b.src, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE, D3D12_RESOURCE_STATE_COPY_DEST),
                ]);
                list.CopyTextureRegion(&dst_loc, px0, py0, 0, &src_loc, Some(&src_box));
                list.ResourceBarrier(&[
                    transition(back, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_RENDER_TARGET),
                    transition(&b.src, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE),
                    transition(&b.half_a, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE, D3D12_RESOURCE_STATE_RENDER_TARGET),
                ]);

                list.SetGraphicsRootSignature(&p.root);
                list.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);

                // Pass 1: 1/2 downsample + color decode into half_a
                let rtv_ha = rtv_cpu(rtv_heap, self.rtv_step, 0);
                list.OMSetRenderTargets(1, Some(&rtv_ha), false, None);
                list.SetPipelineState(down_dec);
                set_vp_scissor(list, b.half_w, b.half_h);
                let c1 = make_constants(
                    b.half_w as f32,
                    b.half_h as f32,
                    0,
                    pflags,
                    paper_white,
                    global_alpha,
                    1.0 / width as f32,
                    1.0 / height as f32,
                    active_blur_uv,
                    0.5,
                );
                list.SetGraphicsRoot32BitConstants(0, 16, c1.as_ptr().cast(), 0);
                list.SetGraphicsRootDescriptorTable(2, srv_gpu(srv_heap, self.srv_step, 0));
                list.DrawInstanced(3, 1, 0, 0);

                // Pass 2: 1/4 downsample into quarter
                list.ResourceBarrier(&[
                    transition(&b.half_a, D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE),
                    transition(&b.quarter, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE, D3D12_RESOURCE_STATE_RENDER_TARGET),
                ]);
                let rtv_q = rtv_cpu(rtv_heap, self.rtv_step, 1);
                list.OMSetRenderTargets(1, Some(&rtv_q), false, None);
                list.SetPipelineState(down);
                set_vp_scissor(list, b.quarter_w, b.quarter_h);
                let c2 = make_constants(
                    b.quarter_w as f32,
                    b.quarter_h as f32,
                    0,
                    pflags,
                    paper_white,
                    global_alpha,
                    1.0 / b.half_w as f32,
                    1.0 / b.half_h as f32,
                    [0.0, 0.0, 1.0, 1.0],
                    1.0,
                );
                list.SetGraphicsRoot32BitConstants(0, 16, c2.as_ptr().cast(), 0);
                list.SetGraphicsRootDescriptorTable(2, srv_gpu(srv_heap, self.srv_step, 1));
                list.DrawInstanced(3, 1, 0, 0);

                // Pass 3: 1/2 tent upsample into half_b
                list.ResourceBarrier(&[
                    transition(&b.quarter, D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE),
                    transition(&b.half_b, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE, D3D12_RESOURCE_STATE_RENDER_TARGET),
                ]);
                let rtv_hb = rtv_cpu(rtv_heap, self.rtv_step, 2);
                list.OMSetRenderTargets(1, Some(&rtv_hb), false, None);
                list.SetPipelineState(up);
                set_vp_scissor(list, b.half_w, b.half_h);
                let c3 = make_constants(
                    b.half_w as f32,
                    b.half_h as f32,
                    0,
                    pflags,
                    paper_white,
                    global_alpha,
                    1.0 / b.quarter_w as f32,
                    1.0 / b.quarter_h as f32,
                    [0.0, 0.0, 1.0, 1.0],
                    1.5,
                );
                list.SetGraphicsRoot32BitConstants(0, 16, c3.as_ptr().cast(), 0);
                list.SetGraphicsRootDescriptorTable(2, srv_gpu(srv_heap, self.srv_step, 2));
                list.DrawInstanced(3, 1, 0, 0);

                list.ResourceBarrier(&[transition(
                    &b.half_b,
                    D3D12_RESOURCE_STATE_RENDER_TARGET,
                    D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                )]);
            }
        } else {
            // SAFETY: transition backbuffer straight to RENDER_TARGET when blur is skipped.
            unsafe {
                list.ResourceBarrier(&[transition(
                    back,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    D3D12_RESOURCE_STATE_RENDER_TARGET,
                )]);
                list.SetGraphicsRootSignature(&p.root);
                list.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            }
        }

        // Composite unified SDF glass, rects, antialiased vectors, and glyphs onto `back`.
        let rtv_back = rtv_cpu(rtv_heap, self.rtv_step, 4);
        // SAFETY: `back` is in `RENDER_TARGET`, `rtv_heap[4]` is private, and `srv_heap[3..=4]` hold `half_b` + `atlas_tex`.
        unsafe {
            host.device.CreateRenderTargetView(back, None, rtv_back);
            list.OMSetRenderTargets(1, Some(&rtv_back), false, None);
            list.SetPipelineState(ui_pso);
            set_vp_scissor(list, width, height);
            let ui_consts = make_constants(
                width as f32,
                height as f32,
                0,
                pflags,
                paper_white,
                global_alpha,
                1.0 / self.atlas.width as f32,
                1.0 / self.atlas.height as f32,
                active_blur_uv,
                0.0,
            );
            list.SetGraphicsRoot32BitConstants(0, 16, ui_consts.as_ptr().cast(), 0);
            list.SetGraphicsRootShaderResourceView(1, cmd_gpu_va);
            list.SetGraphicsRootDescriptorTable(2, srv_gpu(srv_heap, self.srv_step, 3));
            list.DrawInstanced(6, count as u32, 0, 0);
            list.ResourceBarrier(&[transition(
                back,
                D3D12_RESOURCE_STATE_RENDER_TARGET,
                D3D12_RESOURCE_STATE_COPY_DEST,
            )]);
        }

        let mut held = vec![cmd_ring.resource.clone()];
        if let Some((_, tex)) = self.atlas_tex.as_ref() {
            held.push(tex.clone());
        }
        if let Some(up) = self.atlas_upload.as_ref() {
            held.push(up.resource.clone());
        }
        if let Some(b) = self.blur.as_ref() {
            held.push(b.src.clone());
            held.push(b.half_a.clone());
            held.push(b.quarter.clone());
            held.push(b.half_b.clone());
        }
        Some(held)
    }
}

/// Immediate-mode UI draw helper that batches rects, rounded glass, lines, and
/// text into `UiGpuRenderer::cmds`.
pub struct UiDraw<'a> {
    pub atlas: &'a mut GlyphAtlas,
    pub cmds: &'a mut Vec<DrawCmd>,
    pub trunc_scratch: &'a mut String,
    pub alpha_mul: f32,
    pub clip: [f32; 4],
}

#[inline]
fn scale_alpha(col: u32, mul: f32) -> u32 {
    if mul >= 0.999 || col == 0 {
        return col;
    }
    let a = ((col >> 24) as f32 * mul.clamp(0.0, 1.0)).round() as u32;
    (col & 0x00FF_FFFF) | (a.min(255) << 24)
}

impl<'a> UiDraw<'a> {
    pub fn push_clip(&mut self, rect: [f32; 4]) -> [f32; 4] {
        let prev = self.clip;
        self.clip = if prev[2] > prev[0] {
            [
                prev[0].max(rect[0]),
                prev[1].max(rect[1]),
                prev[2].min(rect[2]),
                prev[3].min(rect[3]),
            ]
        } else {
            rect
        };
        prev
    }

    pub fn pop_clip(&mut self, prev: [f32; 4]) {
        self.clip = prev;
    }

    pub fn glass(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, alpha: f32, blur: bool) {
        self.cmds.push(DrawCmd {
            rect: [x.round(), y.round(), w.round(), h.round()],
            aux: [radius, 1.0, 0.18, 0.0],
            uv: [0.0; 4],
            clip: self.clip,
            col0: pack_rgbaf(super::scene::PALETTE_OBSIDIAN, alpha * self.alpha_mul),
            col1: 0,
            kind: KIND_GLASS,
            flags: if blur { FLAG_HAS_BLUR } else { 0 },
        });
    }

    pub fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, color: u32) {
        self.cmds.push(DrawCmd {
            rect: [x, y, w, h],
            aux: [radius, 0.0, 0.0, 0.0],
            uv: [0.0; 4],
            clip: self.clip,
            col0: scale_alpha(color, self.alpha_mul),
            col1: 0,
            kind: KIND_RECT,
            flags: 0,
        });
    }

    pub fn rect_grad_vert(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, top_col: u32, bot_col: u32) {
        self.cmds.push(DrawCmd {
            rect: [x, y, w, h],
            aux: [radius, 0.0, 0.0, 0.0],
            uv: [0.0; 4],
            clip: self.clip,
            col0: scale_alpha(top_col, self.alpha_mul),
            col1: scale_alpha(bot_col, self.alpha_mul),
            kind: KIND_RECT,
            flags: FLAG_GRAD_VERT,
        });
    }

    pub fn pill(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, fill: u32, border: u32, border_px: f32) {
        self.cmds.push(DrawCmd {
            rect: [x, y, w, h],
            aux: [radius, border_px, 0.0, 0.0],
            uv: [0.0; 4],
            clip: self.clip,
            col0: scale_alpha(fill, self.alpha_mul),
            col1: scale_alpha(border, self.alpha_mul),
            kind: KIND_RECT,
            flags: FLAG_BORDER,
        });
    }

    pub fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, thickness: f32, color: u32) {
        self.cmds.push(DrawCmd {
            rect: [x0, y0, x1, y1],
            aux: [thickness * 0.5, 0.0, 0.0, 0.0],
            uv: [0.0; 4],
            clip: self.clip,
            col0: scale_alpha(color, self.alpha_mul),
            col1: 0,
            kind: KIND_LINE,
            flags: 0,
        });
    }

    pub fn dashed_line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, thickness: f32, period_px: f32, color: u32) {
        self.cmds.push(DrawCmd {
            rect: [x0, y0, x1, y1],
            aux: [thickness * 0.5, period_px, 0.0, 0.0],
            uv: [0.0; 4],
            clip: self.clip,
            col0: scale_alpha(color, self.alpha_mul),
            col1: 0,
            kind: KIND_LINE,
            flags: FLAG_DASHED,
        });
    }

    pub fn text(&mut self, face: FontFace, px: f32, x: f32, y_top: f32, text: &str, color: u32, tabular: bool) -> f32 {
        let mut cursor_x = x.round();
        let y0 = y_top.round();
        let c = scale_alpha(color, self.alpha_mul);
        for ch in text.chars() {
            let entry = self.atlas.get_or_insert(face, px, ch, tabular);
            if entry.size[0] > 0.0 && entry.size[1] > 0.0 {
                let gx = (cursor_x + entry.offset[0]).round();
                let gy = (y0 + entry.offset[1]).round();
                self.cmds.push(DrawCmd {
                    rect: [gx, gy, entry.size[0], entry.size[1]],
                    aux: [0.0; 4],
                    uv: entry.uv,
                    clip: self.clip,
                    col0: c,
                    col1: 0,
                    kind: KIND_GLYPH,
                    flags: 0,
                });
            }
            cursor_x += entry.advance;
        }
        cursor_x - x.round()
    }

    pub fn text_right(&mut self, face: FontFace, px: f32, x_right: f32, y_top: f32, text: &str, color: u32, tabular: bool) -> f32 {
        let w = self.atlas.measure_text(face, px, text, tabular);
        self.text(face, px, x_right - w, y_top, text, color, tabular)
    }

    pub fn text_truncated(&mut self, face: FontFace, px: f32, x: f32, y_top: f32, max_w: f32, text: &str, color: u32, tabular: bool) -> f32 {
        let mut scratch = std::mem::take(self.trunc_scratch);
        let fitted = self.atlas.truncate_to_fit(face, px, text, max_w, tabular, &mut scratch);
        let w = self.text(face, px, x, y_top, fitted, color, tabular);
        *self.trunc_scratch = scratch;
        w
    }
}

#[allow(clippy::too_many_arguments)]
fn make_constants(
    vp_w: f32,
    vp_h: f32,
    base_cmd: u32,
    flags: u32,
    paper_white: f32,
    global_alpha: f32,
    tex_inv_w: f32,
    tex_inv_h: f32,
    uv_bounds: [f32; 4],
    blur_offset: f32,
) -> [u32; 16] {
    [
        vp_w.to_bits(),
        vp_h.to_bits(),
        base_cmd,
        flags,
        paper_white.to_bits(),
        global_alpha.to_bits(),
        tex_inv_w.to_bits(),
        tex_inv_h.to_bits(),
        uv_bounds[0].to_bits(),
        uv_bounds[1].to_bits(),
        uv_bounds[2].to_bits(),
        uv_bounds[3].to_bits(),
        blur_offset.to_bits(),
        0,
        0,
        0,
    ]
}

unsafe fn set_vp_scissor(list: &ID3D12GraphicsCommandList, w: u32, h: u32) {
    // SAFETY: caller holds open command list and valid dimensions.
    unsafe {
        list.RSSetViewports(&[D3D12_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: w as f32,
            Height: h as f32,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        }]);
        list.RSSetScissorRects(&[RECT {
            left: 0,
            top: 0,
            right: w as i32,
            bottom: h as i32,
        }]);
    }
}

fn rtv_cpu(heap: &ID3D12DescriptorHeap, step: usize, idx: usize) -> D3D12_CPU_DESCRIPTOR_HANDLE {
    // SAFETY: valid heap.
    let start = unsafe { heap.GetCPUDescriptorHandleForHeapStart().ptr };
    D3D12_CPU_DESCRIPTOR_HANDLE { ptr: start + idx * step }
}

fn srv_cpu(heap: &ID3D12DescriptorHeap, step: usize, idx: usize) -> D3D12_CPU_DESCRIPTOR_HANDLE {
    // SAFETY: valid heap.
    let start = unsafe { heap.GetCPUDescriptorHandleForHeapStart().ptr };
    D3D12_CPU_DESCRIPTOR_HANDLE { ptr: start + idx * step }
}

fn srv_gpu(heap: &ID3D12DescriptorHeap, step: usize, idx: usize) -> D3D12_GPU_DESCRIPTOR_HANDLE {
    // SAFETY: shader-visible heap.
    let start = unsafe { heap.GetGPUDescriptorHandleForHeapStart().ptr };
    D3D12_GPU_DESCRIPTOR_HANDLE { ptr: start + (idx * step) as u64 }
}

fn make_pso(
    device: &ID3D12Device,
    root: &ID3D12RootSignature,
    vs: &[u8],
    ps: &[u8],
    format: DXGI_FORMAT,
    blend_enable: bool,
) -> Option<ID3D12PipelineState> {
    let mut blend = D3D12_BLEND_DESC::default();
    blend.RenderTarget[0] = if blend_enable {
        D3D12_RENDER_TARGET_BLEND_DESC {
            BlendEnable: true.into(),
            SrcBlend: D3D12_BLEND_SRC_ALPHA,
            DestBlend: D3D12_BLEND_INV_SRC_ALPHA,
            BlendOp: D3D12_BLEND_OP_ADD,
            SrcBlendAlpha: D3D12_BLEND_ZERO,
            DestBlendAlpha: D3D12_BLEND_ONE,
            BlendOpAlpha: D3D12_BLEND_OP_ADD,
            RenderTargetWriteMask: 0x7,
            ..Default::default()
        }
    } else {
        D3D12_RENDER_TARGET_BLEND_DESC {
            RenderTargetWriteMask: 0xF,
            ..Default::default()
        }
    };
    let mut formats = [DXGI_FORMAT(0); 8];
    formats[0] = format;
    // SAFETY: `vs`, `ps`, and `root` remain alive for this call.
    unsafe {
        let desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::transmute_copy(root),
            VS: D3D12_SHADER_BYTECODE { pShaderBytecode: vs.as_ptr().cast(), BytecodeLength: vs.len() },
            PS: D3D12_SHADER_BYTECODE { pShaderBytecode: ps.as_ptr().cast(), BytecodeLength: ps.len() },
            BlendState: blend,
            SampleMask: u32::MAX,
            RasterizerState: D3D12_RASTERIZER_DESC {
                FillMode: D3D12_FILL_MODE_SOLID,
                CullMode: D3D12_CULL_MODE_NONE,
                DepthClipEnable: true.into(),
                ..Default::default()
            },
            PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
            NumRenderTargets: 1,
            RTVFormats: formats,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            ..Default::default()
        };
        device.CreateGraphicsPipelineState::<ID3D12PipelineState>(&desc)
    }
    .inspect_err(|e| tracing::warn!(error = %e, format = format.0, "overlay gpu: PSO creation failed"))
    .ok()
}

fn make_texture_2d(
    device: &ID3D12Device,
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
    flags: D3D12_RESOURCE_FLAGS,
    initial_state: D3D12_RESOURCE_STATES,
) -> Option<ID3D12Resource> {
    let heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_DEFAULT,
        ..Default::default()
    };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: u64::from(width),
        Height: height,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
        Flags: flags,
        ..Default::default()
    };
    let mut out: Option<ID3D12Resource> = None;
    // SAFETY: valid device & resource description.
    unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, initial_state, None, &mut out) }.ok()?;
    out
}

fn make_upload_ring(device: &ID3D12Device, bytes: u64, slice_bytes: usize) -> Option<RingUpload> {
    let heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_UPLOAD,
        ..Default::default()
    };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: bytes,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_UNKNOWN,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    let mut res: Option<ID3D12Resource> = None;
    // SAFETY: valid upload buffer creation & persistent map.
    unsafe {
        device
            .CreateCommittedResource(
                &heap,
                D3D12_HEAP_FLAG_NONE,
                &desc,
                D3D12_RESOURCE_STATE_GENERIC_READ,
                None,
                &mut res,
            )
            .ok()?;
        let resource = res?;
        let mut ptr = std::ptr::null_mut();
        resource.Map(0, None, Some(&mut ptr)).ok()?;
        Some(RingUpload { resource, mapped: ptr.cast::<u8>(), slice_bytes })
    }
}

pub fn renderer() -> &'static Mutex<Option<UiGpuRenderer>> {
    static RENDERER: Mutex<Option<UiGpuRenderer>> = Mutex::new(None);
    &RENDERER
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shader_compiles_for_all_entry_points() {
        for (entry, target) in [
            ("blur_vs", "vs_5_1"),
            ("blur_down_decode_ps", "ps_5_1"),
            ("blur_down_ps", "ps_5_1"),
            ("blur_up_ps", "ps_5_1"),
            ("ui_vs", "vs_5_1"),
            ("ui_ps", "ps_5_1"),
        ] {
            let entry_c = std::ffi::CString::new(entry).unwrap();
            let target_c = std::ffi::CString::new(target).unwrap();
            let blob = crate::host::compile(
                SHADER_SOURCE,
                windows::core::PCSTR(entry_c.as_ptr().cast()),
                windows::core::PCSTR(target_c.as_ptr().cast()),
            )
            .unwrap_or_else(|e| panic!("failed to compile {entry}: {e}"));
            assert!(!blob.is_empty());
        }
    }
}
