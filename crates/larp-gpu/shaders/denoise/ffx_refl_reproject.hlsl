// AMD FidelityFX Denoiser 1.3-architecture Pass 2: Dominant-direction reprojection
// and neighborhood variance clamping with explicit history reset.

#define RS \
    "RootFlags(0), " \
    "RootConstants(num32BitConstants=8, b0), " \
    "DescriptorTable(SRV(t0, numDescriptors=6), UAV(u0, numDescriptors=2))"

cbuffer Params : register(b0)
{
    uint  width;
    uint  height;
    uint  flags;
    uint  reset;
    float temporal_stability;
    float variance_clip_k;
    float mv_scale_x;
    float mv_scale_y;
};

Texture2D<float4> noisy_in         : register(t0);
Texture2D<float4> normals_rough_in : register(t1);
Texture2D<float>  depth_in         : register(t2);
Texture2D<float2> mv_in            : register(t3);
Texture2D<float4> prev_hist_in     : register(t4);
Texture2D<uint>   tile_mask_in     : register(t5);

RWTexture2D<float4> reproj_out     : register(u0);
RWTexture2D<float4> var_len_out    : register(u1);

static const uint FLAG_HAS_DEPTH = 1u << 1;
static const uint FLAG_HAS_MV    = 1u << 3;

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
    float4 curr_raw = noisy_in.Load(int3(px, 0));
    float3 curr = sanitize(curr_raw.rgb);

    if (cls == 0u || reset != 0u)
    {
        reproj_out[px] = float4(curr, curr_raw.a);
        var_len_out[px] = float4(luma(curr), 0.0, 1.0, float(cls));
        return;
    }

    int2 hi = int2(int(width) - 1, int(height) - 1);
    float2 dims = float2(width, height);
    float2 uv = (float2(px) + 0.5) / dims;
    float2 prev_uv = uv;
    if ((flags & FLAG_HAS_MV) != 0u)
    {
        uint2 mv_size;
        mv_in.GetDimensions(mv_size.x, mv_size.y);
        int2 mv_px = clamp(int2(uint2(px) * mv_size / uint2(width, height)), int2(0, 0), int2(mv_size) - 1);
        float2 mv = mv_in.Load(int3(mv_px, 0)) * float2(mv_scale_x, mv_scale_y);
        if (all(isfinite(mv)))
            prev_uv = uv + mv / dims;
    }

    // 3x3 neighborhood moments for clamping.
    float3 m1 = 0.0;
    float3 m2 = 0.0;
    [unroll]
    for (int dy = -1; dy <= 1; ++dy)
    {
        [unroll]
        for (int dx = -1; dx <= 1; ++dx)
        {
            int2 q = clamp(px + int2(dx, dy), int2(0, 0), hi);
            float3 s = sanitize(noisy_in.Load(int3(q, 0)).rgb);
            m1 += s;
            m2 += s * s;
        }
    }
    m1 /= 9.0;
    m2 /= 9.0;
    float3 sigma = sqrt(max(m2 - m1 * m1, 0.0));
    float3 cmin = m1 - variance_clip_k * sigma;
    float3 cmax = m1 + variance_clip_k * sigma;

    if (any(prev_uv < 0.0) || any(prev_uv > 1.0))
    {
        reproj_out[px] = float4(curr, curr_raw.a);
        var_len_out[px] = float4(luma(curr), luma(sigma), 1.0, float(cls));
        return;
    }

    int2 pq = clamp(int2(round(prev_uv * dims - 0.5)), int2(0, 0), hi);
    float4 ph = prev_hist_in.Load(int3(pq, 0));
    float3 prev_rgb = clamp(sanitize(ph.rgb), cmin, cmax);
    float  prev_len = clamp(ph.a, 0.0, 24.0);
    float  hist_len = min(prev_len + 1.0, 24.0);
    float  blend = max(1.0 / max(hist_len, 1.0), 1.0 - temporal_stability);
    float3 out_rgb = lerp(prev_rgb, curr, blend);

    reproj_out[px] = float4(sanitize(out_rgb), curr_raw.a);
    var_len_out[px] = float4(luma(out_rgb), luma(sigma), hist_len, float(cls));
}
