// AMD FidelityFX Denoiser 1.3-architecture Pass 1: 8x8 tile classification.
// Classifies each 8x8 tile as:
//   0 = inactive (matte/sky — skipped in reproject/prefilter/resolve)
//   1 = active glossy/rough reflection
//   2 = sharp mirror-like reflection (tight kernel fast path)

#define RS \
    "RootFlags(0), " \
    "RootConstants(num32BitConstants=4, b0), " \
    "DescriptorTable(SRV(t0, numDescriptors=2), UAV(u0, numDescriptors=1))"

cbuffer Params : register(b0)
{
    uint  width;
    uint  height;
    uint  tiles_x;
    float rough_cutoff;
};

Texture2D<float4> normals_rough_in : register(t0);
Texture2D<float4> noisy_in         : register(t1);
RWTexture2D<uint> tile_mask_out    : register(u0);

groupshared uint g_active_count;
groupshared uint g_rough_sum;

[RootSignature(RS)]
[numthreads(8, 8, 1)]
void main(uint3 gid : SV_GroupID, uint3 gtid : SV_GroupThreadID, uint gidx : SV_GroupIndex)
{
    if (gidx == 0u)
    {
        g_active_count = 0u;
        g_rough_sum = 0u;
    }
    GroupMemoryBarrierWithGroupSync();

    uint2 px = gid.xy * 8u + gtid.xy;
    if (px.x < width && px.y < height)
    {
        float4 nr = normals_rough_in.Load(int3(px, 0));
        float  n_len2 = dot(nr.xyz, nr.xyz);
        float  rough = saturate(nr.w);
        float3 col = noisy_in.Load(int3(px, 0)).rgb;
        float  energy = max(max(col.r, col.g), col.b);
        bool active = (n_len2 > 1e-6) && (rough <= rough_cutoff || energy > 1e-4);
        if (active)
        {
            InterlockedAdd(g_active_count, 1u);
            InterlockedAdd(g_rough_sum, uint(rough * 1024.0));
        }
    }
    GroupMemoryBarrierWithGroupSync();

    if (gidx == 0u)
    {
        uint cls = 0u;
        if (g_active_count > 0u)
        {
            float mean_rough = float(g_rough_sum) / max(float(g_active_count) * 1024.0, 1.0);
            cls = (mean_rough < 0.14) ? 2u : 1u;
        }
        tile_mask_out[gid.xy] = cls;
    }
}
