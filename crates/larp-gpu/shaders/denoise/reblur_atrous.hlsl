// NRD ReBLUR-architecture Pass 2: Geometry & hitT-guided A-Trous spatial filter.
// Dispatched with step_size = 1, 2, 4 (contact-hardening kernel shrinks near short hitT).

#define RS \
    "RootFlags(0), " \
    "RootConstants(num32BitConstants=8, b0), " \
    "DescriptorTable(SRV(t0, numDescriptors=5), UAV(u0, numDescriptors=1))"

cbuffer Params : register(b0)
{
    uint  width;
    uint  height;
    uint  step_size;
    uint  flags;
    float phi_color;
    float phi_normal;
    float phi_depth;
    float hit_weight;
};

Texture2D<float4> rad_var_in       : register(t0);
Texture2D<float4> normals_rough_in : register(t1);
Texture2D<float>  depth_in         : register(t2);
Texture2D<float>  hit_in           : register(t3);
Texture2D<float4> hist_norm_in     : register(t4);

RWTexture2D<float4> rad_var_out    : register(u0);

static const uint FLAG_HAS_DEPTH = 1u << 1;
static const uint FLAG_HAS_HIT   = 1u << 2;

float luma(float3 c)
{
    return dot(c, float3(0.2126, 0.7152, 0.0722));
}

float3 sanitize(float3 c)
{
    return all(isfinite(c)) ? clamp(c, 0.0, 64.0) : float3(0.0, 0.0, 0.0);
}

[RootSignature(RS)]
[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID)
{
    if (id.x >= width || id.y >= height)
        return;

    int2 px = int2(id.xy);
    int2 hi = int2(int(width) - 1, int(height) - 1);

    float4 center = rad_var_in.Load(int3(px, 0));
    float3 c_rgb  = sanitize(center.rgb);
    float  c_m2   = max(center.a, 0.0);
    float  c_l    = luma(c_rgb);
    float  c_var  = max(c_m2 - c_l * c_l, 0.0);

    float4 nr = normals_rough_in.Load(int3(px, 0));
    float3 c_n = nr.xyz;
    float n_len2 = dot(c_n, c_n);
    if (n_len2 <= 1e-6)
    {
        rad_var_out[px] = float4(c_rgb, c_m2);
        return;
    }
    c_n *= rsqrt(n_len2);
    float rough = saturate(nr.w);
    float c_d = (flags & FLAG_HAS_DEPTH) != 0u ? depth_in.Load(int3(px, 0)) : 0.5;
    float c_hit = 1.0;
    if ((flags & FLAG_HAS_HIT) != 0u)
    {
        uint2 hit_size;
        hit_in.GetDimensions(hit_size.x, hit_size.y);
        int2 hit_px = clamp(int2(uint2(px) * hit_size / uint2(width, height)), int2(0, 0), max(int2(hit_size) - 1, int2(0, 0)));
        float raw_hit = hit_in.Load(int3(hit_px, 0));
        c_hit = isfinite(raw_hit) ? abs(raw_hit) : 0.0;
    }
    float hist_len = max(hist_norm_in.Load(int3(px, 0)).w, 1.0);

    // Contact-hardening: shrink effective step near mirror surfaces or tight hitT contacts.
    float hit_factor = (flags & FLAG_HAS_HIT) != 0u
        ? saturate(c_hit / max(hit_weight, 0.05))
        : 1.0;
    float rough_factor = lerp(0.25, 1.0, sqrt(rough));
    float step_scale = lerp(0.30, 1.0, hit_factor) * rough_factor;
    int eff_step = max(int(round(float(step_size) * step_scale)), 1);

    // Stronger luminance edge-stop once history stabilizes so fine reflection edges stay crisp.
    float sigma_l = max(phi_color * sqrt(c_var + 1e-4) * lerp(1.35, 0.65, saturate(hist_len / 16.0)), 0.015);
    float n_power = lerp(phi_normal * 1.65, phi_normal * 0.55, rough);

    static const float K3[3] = { 0.25, 0.5, 0.25 };

    float3 sum_rgb = 0.0;
    float  sum_m2  = 0.0;
    float  sum_w   = 0.0;

    [unroll]
    for (int dy = -1; dy <= 1; ++dy)
    {
        [unroll]
        for (int dx = -1; dx <= 1; ++dx)
        {
            int2 q = clamp(px + int2(dx, dy) * eff_step, int2(0, 0), hi);
            float4 s_rv = rad_var_in.Load(int3(q, 0));
            float3 s_rgb = sanitize(s_rv.rgb);
            float  s_m2  = max(s_rv.a, 0.0);
            float  s_l   = luma(s_rgb);

            float4 s_nr = normals_rough_in.Load(int3(q, 0));
            float3 s_n  = s_nr.xyz;
            float s_len2 = dot(s_n, s_n);
            if (s_len2 <= 1e-6)
                continue;
            s_n *= rsqrt(s_len2);
            float s_rough = saturate(s_nr.w);
            float s_d = (flags & FLAG_HAS_DEPTH) != 0u ? depth_in.Load(int3(q, 0)) : c_d;

            float kw = K3[dx + 1] * K3[dy + 1];
            float wn = pow(max(dot(c_n, s_n), 0.0), n_power);
            float wd = exp(-abs(c_d - s_d) * phi_depth);
            float wr = exp(-abs(rough - s_rough) * 10.0);
            float wl = exp(-abs(c_l - s_l) / sigma_l);

            float w = kw * wn * wd * wr * wl;
            sum_rgb += s_rgb * w;
            sum_m2  += s_m2 * (w * w);
            sum_w   += w;
        }
    }

    if (sum_w <= 1e-5)
    {
        rad_var_out[px] = float4(c_rgb, c_m2);
        return;
    }

    rad_var_out[px] = float4(sanitize(sum_rgb / sum_w), max(sum_m2 / (sum_w * sum_w), 0.0));
}
