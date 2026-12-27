// NRD ReBLUR-architecture Pass 1: Temporal reprojection & anti-lag accumulation.
// Inputs: noisy radiance (t0), linear world normals + roughness (t1), optional depth (t2),
//         optional specular hitT (t3), optional motion vectors (t4),
//         prev stabilized radiance+moment (t5), prev normal+history len (t6).
// Outputs: curr radiance+moment (u0), curr normal+history len (u1).

#define RS \
    "RootFlags(0), " \
    "RootConstants(num32BitConstants=44, b0), " \
    "DescriptorTable(SRV(t0, numDescriptors=7), UAV(u0, numDescriptors=2))"

cbuffer Params : register(b0)
{
    uint width;
    uint height;
    uint flags;
    uint frame_index;
    row_major float4x4 prev_view_proj;
    row_major float4x4 inv_curr_view_proj;
    float4 cam_pos_hit_scale; // xyz = cam_pos, w = hit_reproj_scale
    float2 mv_scale;
    uint pad0;
    uint pad1;
};

Texture2D<float4> noisy_in          : register(t0);
Texture2D<float4> normals_rough_in  : register(t1);
Texture2D<float>  depth_in          : register(t2);
Texture2D<float>  hit_in            : register(t3);
Texture2D<float2> mv_in             : register(t4);
Texture2D<float4> prev_rad_var_in   : register(t5);
Texture2D<float4> prev_hist_norm_in : register(t6);

RWTexture2D<float4> curr_rad_var_out   : register(u0);
RWTexture2D<float4> curr_hist_norm_out : register(u1);

static const uint FLAG_RESET      = 1u << 0;
static const uint FLAG_HAS_DEPTH  = 1u << 1;
static const uint FLAG_HAS_HIT    = 1u << 2;
static const uint FLAG_HAS_MV     = 1u << 3;
static const uint FLAG_HAS_CAMERA = 1u << 4;
static const uint FLAG_DEPTH_INV  = 1u << 5;
static const float MAX_HISTORY    = 32.0;

float luma(float3 c)
{
    return dot(c, float3(0.2126, 0.7152, 0.0722));
}

float3 sanitize(float3 c)
{
    return all(isfinite(c)) ? clamp(c, 0.0, 64.0) : float3(0.0, 0.0, 0.0);
}

float3 rgb_to_ycocg(float3 c)
{
    float co = c.r - c.b;
    float t  = c.b + 0.5 * co;
    float cg = c.g - t;
    float y  = t + 0.5 * cg;
    return float3(y, co, cg);
}

float3 ycocg_to_rgb(float3 ycc)
{
    float t = ycc.x - 0.5 * ycc.z;
    float g = ycc.z + t;
    float b = t - 0.5 * ycc.y;
    float r = b + ycc.y;
    return max(float3(r, g, b), 0.0);
}

[RootSignature(RS)]
[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID)
{
    if (id.x >= width || id.y >= height)
        return;

    int2 px = int2(id.xy);
    int2 hi = int2(int(width) - 1, int(height) - 1);
    float2 dims = float2(width, height);
    float2 uv = (float2(px) + 0.5) / dims;

    float4 noisy_raw = noisy_in.Load(int3(px, 0));
    float3 curr_rgb = sanitize(noisy_raw.rgb);
    float  curr_l = luma(curr_rgb);

    float4 nr = normals_rough_in.Load(int3(px, 0));
    float3 n = nr.xyz;
    float n_len2 = dot(n, n);
    bool valid_n = n_len2 > 1e-6;
    n = valid_n ? n * rsqrt(n_len2) : float3(0.0, 0.0, 1.0);
    float rough = saturate(nr.w);

    float curr_d = (flags & FLAG_HAS_DEPTH) != 0u ? depth_in.Load(int3(px, 0)) : 0.5;
    float hit_t = 0.0;
    if ((flags & FLAG_HAS_HIT) != 0u)
    {
        uint2 hit_size;
        hit_in.GetDimensions(hit_size.x, hit_size.y);
        int2 hit_px = clamp(int2(uint2(px) * hit_size / uint2(width, height)), int2(0, 0), max(int2(hit_size) - 1, int2(0, 0)));
        float raw_hit = hit_in.Load(int3(hit_px, 0));
        hit_t = isfinite(raw_hit) ? abs(raw_hit) : 0.0;
    }

    // 3x3 neighborhood moments for anti-lag clamping.
    float3 m1 = 0.0;
    float3 m2 = 0.0;
    float w_sum = 0.0;
    [unroll]
    for (int dy = -1; dy <= 1; ++dy)
    {
        [unroll]
        for (int dx = -1; dx <= 1; ++dx)
        {
            int2 q = clamp(px + int2(dx, dy), int2(0, 0), hi);
            float3 s = rgb_to_ycocg(sanitize(noisy_in.Load(int3(q, 0)).rgb));
            float w = (dx == 0 && dy == 0) ? 2.0 : 1.0;
            m1 += s * w;
            m2 += (s * s) * w;
            w_sum += w;
        }
    }
    m1 /= max(w_sum, 1e-5);
    m2 /= max(w_sum, 1e-5);
    float3 sigma = sqrt(max(m2 - m1 * m1, 0.0));
    float  k_clamp = lerp(1.15, 2.15, rough);
    float3 ycc_min = m1 - k_clamp * sigma;
    float3 ycc_max = m1 + k_clamp * sigma;

    bool sky_depth = (flags & FLAG_HAS_DEPTH) != 0u
        && (((flags & FLAG_DEPTH_INV) != 0u) ? (curr_d <= 1e-5) : (curr_d >= 1.0 - 1e-5));

    if ((flags & FLAG_RESET) != 0u || !valid_n || sky_depth)
    {
        curr_rad_var_out[px] = float4(curr_rgb, curr_l * curr_l);
        curr_hist_norm_out[px] = float4(n, 1.0);
        return;
    }

    // Reproject via virtual reflection motion (parallax hitT) on smooth surfaces, else MV.
    float2 prev_uv = uv;
    if ((flags & FLAG_HAS_MV) != 0u)
    {
        uint2 mv_size;
        mv_in.GetDimensions(mv_size.x, mv_size.y);
        int2 mv_px = clamp(int2(uint2(px) * mv_size / uint2(width, height)), int2(0, 0), int2(mv_size) - 1);
        float2 mv = mv_in.Load(int3(mv_px, 0)) * mv_scale;
        if (all(isfinite(mv)))
            prev_uv = uv + mv / dims;
    }
    if ((flags & FLAG_HAS_CAMERA) != 0u && (flags & FLAG_HAS_DEPTH) != 0u && rough < 0.35 && hit_t > 0.01)
    {
        float2 ndc = float2(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
        float4 clip = float4(ndc, curr_d, 1.0);
        float4 wp = mul(clip, inv_curr_view_proj);
        if (abs(wp.w) > 1e-6)
        {
            float3 world_pos = wp.xyz / wp.w;
            float3 to_cam = world_pos - cam_pos_hit_scale.xyz;
            float view_dist = length(to_cam);
            float3 v_dir = view_dist > 1e-4 ? to_cam / view_dist : float3(0.0, 0.0, 1.0);
            float3 refl_dir = reflect(v_dir, n);
            float3 virtual_pos = world_pos + refl_dir * (hit_t * cam_pos_hit_scale.w);
            float4 prev_clip = mul(float4(virtual_pos, 1.0), prev_view_proj);
            if (prev_clip.w > 1e-5)
            {
                float2 pndc = prev_clip.xy / prev_clip.w;
                float2 puv = float2(pndc.x * 0.5 + 0.5, 0.5 - pndc.y * 0.5);
                if (all(isfinite(puv)) && all(puv >= 0.0) && all(puv <= 1.0))
                {
                    float virtual_blend = saturate(1.0 - rough / 0.35);
                    prev_uv = lerp(prev_uv, puv, virtual_blend);
                }
            }
        }
    }

    bool in_bounds = all(prev_uv >= 0.0) && all(prev_uv <= 1.0);
    if (!in_bounds)
    {
        curr_rad_var_out[px] = float4(curr_rgb, curr_l * curr_l);
        curr_hist_norm_out[px] = float4(n, 1.0);
        return;
    }

    // Manual bilinear tap with normal & roughness disocclusion rejection.
    float2 p = prev_uv * dims - 0.5;
    int2 base = int2(floor(p));
    float2 frac_p = p - float2(base);
    float bw[4] = {
        (1.0 - frac_p.x) * (1.0 - frac_p.y),
        frac_p.x * (1.0 - frac_p.y),
        (1.0 - frac_p.x) * frac_p.y,
        frac_p.x * frac_p.y
    };

    float3 acc_rad = 0.0;
    float  acc_m2  = 0.0;
    float  acc_len = 0.0;
    float  acc_w   = 0.0;

    [unroll]
    for (int i = 0; i < 4; ++i)
    {
        int2 tap = clamp(base + int2(i & 1, i >> 1), int2(0, 0), hi);
        float4 phn = prev_hist_norm_in.Load(int3(tap, 0));
        float3 pn = phn.xyz;
        float pn_len2 = dot(pn, pn);
        float p_hist = phn.w;
        if (pn_len2 <= 1e-6 || p_hist < 0.5)
            continue;
        pn *= rsqrt(pn_len2);
        float ndot = dot(n, pn);
        float n_thresh = lerp(0.92, 0.72, rough);
        if (ndot < n_thresh)
            continue;

        float4 prv = prev_rad_var_in.Load(int3(tap, 0));
        float w = bw[i] * saturate((ndot - n_thresh) / max(1.0 - n_thresh, 1e-3));
        acc_rad += sanitize(prv.rgb) * w;
        acc_m2  += max(prv.a, 0.0) * w;
        acc_len += min(p_hist, MAX_HISTORY) * w;
        acc_w   += w;
    }

    if (acc_w < 1e-3)
    {
        curr_rad_var_out[px] = float4(curr_rgb, curr_l * curr_l);
        curr_hist_norm_out[px] = float4(n, 1.0);
        return;
    }

    float3 prev_rgb = acc_rad / acc_w;
    float  prev_m2  = acc_m2 / acc_w;
    float  hist_len = min(acc_len / acc_w + 1.0, MAX_HISTORY);

    // Anti-lag variance clamp in YCoCg space.
    float3 prev_ycc = rgb_to_ycocg(prev_rgb);
    float3 clamped_ycc = clamp(prev_ycc, ycc_min, ycc_max);
    float  clamp_dist = length(prev_ycc - clamped_ycc);
    float  lag_scale = saturate(1.0 - clamp_dist * 1.5);
    hist_len = lerp(min(hist_len, 4.0), hist_len, lag_scale);
    prev_rgb = ycocg_to_rgb(clamped_ycc);

    float alpha = 1.0 / max(hist_len, 1.0);
    float3 out_rgb = lerp(prev_rgb, curr_rgb, alpha);
    float  out_m2  = lerp(prev_m2, curr_l * curr_l, alpha);

    curr_rad_var_out[px] = float4(sanitize(out_rgb), max(out_m2, 0.0));
    curr_hist_norm_out[px] = float4(n, hist_len);
}
