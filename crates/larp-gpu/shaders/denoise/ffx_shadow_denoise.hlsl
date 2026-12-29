// AMD FidelityFX Denoiser 1.3-architecture RT local shadow denoiser.
// Fast depth+normal edge-stopped spatial filter with temporal stability and explicit reset.

#define RS \
    "RootFlags(0), " \
    "RootConstants(num32BitConstants=8, b0), " \
    "DescriptorTable(SRV(t0, numDescriptors=4), UAV(u0, numDescriptors=2))"

cbuffer Params : register(b0)
{
    uint  width;
    uint  height;
    uint  flags;
    uint  reset;
    float phi_normal;
    float phi_depth;
    float temporal_alpha;
    uint  pad0;
};

Texture2D<float>  noisy_shadow_in     : register(t0);
Texture2D<float>  depth_in            : register(t1);
Texture2D<float4> normals_rough_in    : register(t2);
Texture2D<float>  prev_shadow_hist_in : register(t3);

RWTexture2D<float> shadow_out           : register(u0);
RWTexture2D<float> curr_shadow_hist_out : register(u1);

static const uint FLAG_HAS_DEPTH   = 1u << 1;
static const uint FLAG_HAS_NORMALS = 1u << 4;

[RootSignature(RS)]
[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID)
{
    if (id.x >= width || id.y >= height)
        return;

    int2 px = int2(id.xy);
    int2 hi = int2(int(width) - 1, int(height) - 1);

    float c_s = saturate(noisy_shadow_in.Load(int3(px, 0)));
    float c_d = (flags & FLAG_HAS_DEPTH) != 0u ? depth_in.Load(int3(px, 0)) : 0.5;
    float3 c_n = float3(0.0, 0.0, 1.0);
    bool has_n = (flags & FLAG_HAS_NORMALS) != 0u;
    if (has_n)
    {
        float3 n = normals_rough_in.Load(int3(px, 0)).xyz;
        float l2 = dot(n, n);
        if (l2 > 1e-6)
            c_n = n * rsqrt(l2);
        else
            has_n = false;
    }

    static const float W[3] = { 0.25, 0.5, 0.25 };
    float sum = 0.0;
    float wsum = 0.0;
    float s_min = c_s;
    float s_max = c_s;

    [unroll]
    for (int dy = -1; dy <= 1; ++dy)
    {
        [unroll]
        for (int dx = -1; dx <= 1; ++dx)
        {
            int2 q = clamp(px + int2(dx, dy), int2(0, 0), hi);
            float qs = saturate(noisy_shadow_in.Load(int3(q, 0)));
            float qd = (flags & FLAG_HAS_DEPTH) != 0u ? depth_in.Load(int3(q, 0)) : c_d;
            float wn = 1.0;
            if (has_n)
            {
                float3 qn = normals_rough_in.Load(int3(q, 0)).xyz;
                float ql2 = dot(qn, qn);
                wn = ql2 > 1e-6 ? pow(max(dot(c_n, qn * rsqrt(ql2)), 0.0), phi_normal) : 0.0;
            }
            float wd = exp(-abs(c_d - qd) * phi_depth);
            float w = W[dx + 1] * W[dy + 1] * wn * wd;
            sum += qs * w;
            wsum += w;
            s_min = min(s_min, qs);
            s_max = max(s_max, qs);
        }
    }

    float spatial = (wsum > 1e-5) ? (sum / wsum) : c_s;
    float result = spatial;
    if (reset == 0u)
    {
        float prev = clamp(saturate(prev_shadow_hist_in.Load(int3(px, 0))), s_min, s_max);
        result = lerp(prev, spatial, saturate(temporal_alpha));
    }
    shadow_out[px] = result;
    curr_shadow_hist_out[px] = result;
}
