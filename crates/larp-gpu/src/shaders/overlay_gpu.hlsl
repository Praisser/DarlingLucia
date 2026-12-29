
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
