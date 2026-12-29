// AMD FidelityFX Denoiser 1.3-architecture Pass 3: Roughness-weighted spatial prefilter.
// Mirror tiles (cls == 2) use a tight 3x3 filter; rougher tiles (cls == 1) use a wider 5x5 sparse kernel.

#define RS \
    "RootFlags(0), " \
    "RootConstants(num32BitConstants=8, b0), " \
    "DescriptorTable(SRV(t0, numDescriptors=6), UAV(u0, numDescriptors=1))"

cbuffer Params : register(b0)
{
    uint  width;
    uint  height;
    uint  flags;
    float phi_normal;
    float phi_depth;
    float phi_luma;
    uint  pad0;
    uint  pad1;
};

Texture2D<float4> reproj_in        : register(t0);
Texture2D<float4> var_len_in       : register(t1);
Texture2D<float4> normals_rough_in : register(t2);
Texture2D<float>  depth_in         : register(t3);
Texture2D<float>  hit_in           : register(t4);
Texture2D<uint>   tile_mask_in     : register(t5);

RWTexture2D<float4> prefilter_out  : register(u0);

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
void main(uint3 id : SV_DispatchThreadID, uint3 gid : SV_GroupID)
{
    if (id.x >= width || id.y >= height)
        return;

    int2 px = int2(id.xy);
    uint cls = tile_mask_in.Load(int3(gid.xy, 0));
    float4 center = reproj_in.Load(int3(px, 0));
    float3 c_rgb = sanitize(center.rgb);
    if (cls == 0u)
    {
        prefilter_out[px] = float4(c_rgb, center.a);
        return;
    }

    int2 hi = int2(int(width) - 1, int(height) - 1);
    float4 c_nr = normals_rough_in.Load(int3(px, 0));
    float3 c_n = c_nr.xyz;
    float c_len2 = dot(c_n, c_n);
    if (c_len2 <= 1e-6)
    {
        prefilter_out[px] = float4(c_rgb, center.a);
        return;
    }
    c_n *= rsqrt(c_len2);
    float c_rough = saturate(c_nr.w);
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
    float c_l = luma(c_rgb);
    float c_sigma = max(var_len_in.Load(int3(px, 0)).y, 0.02);

    int radius = (cls == 2u || c_hit < 0.15) ? 1 : 2;
    float3 sum = 0.0;
    float  wsum = 0.0;

    for (int dy = -radius; dy <= radius; ++dy)
    {
        for (int dx = -radius; dx <= radius; ++dx)
        {
            if (radius == 2 && ((abs(dx) == 2 && abs(dy) == 2) || (abs(dx) == 1 && abs(dy) == 2) || (abs(dx) == 2 && abs(dy) == 1)))
                continue; // 13-tap sparse diamond-plus 5x5 kernel
            int2 q = clamp(px + int2(dx, dy), int2(0, 0), hi);
            float3 s_rgb = sanitize(reproj_in.Load(int3(q, 0)).rgb);
            float4 s_nr = normals_rough_in.Load(int3(q, 0));
            float3 s_n = s_nr.xyz;
            float s_len2 = dot(s_n, s_n);
            if (s_len2 <= 1e-6)
                continue;
            s_n *= rsqrt(s_len2);
            float s_d = (flags & FLAG_HAS_DEPTH) != 0u ? depth_in.Load(int3(q, 0)) : c_d;

            float g = exp(-float(dx * dx + dy * dy) / max(lerp(1.0, 3.25, c_rough), 0.4));
            float wn = pow(max(dot(c_n, s_n), 0.0), phi_normal);
            float wd = exp(-abs(c_d - s_d) * phi_depth);
            float wl = exp(-abs(c_l - luma(s_rgb)) / max(phi_luma * c_sigma, 0.015));
            float w = g * wn * wd * wl;
            sum += s_rgb * w;
            wsum += w;
        }
    }

    float3 out_rgb = (wsum > 1e-5) ? (sum / wsum) : c_rgb;
    prefilter_out[px] = float4(sanitize(out_rgb), center.a);
}
