// AMD FidelityFX Denoiser 1.3-architecture Pass 4: Temporal resolve & output UAV write.
// Explicit `reset` prevents reading uninitialized history after mode/resize/camera cuts.

#define RS \
    "RootFlags(0), " \
    "RootConstants(num32BitConstants=4, b0), " \
    "DescriptorTable(SRV(t0, numDescriptors=5), UAV(u0, numDescriptors=2))"

cbuffer Params : register(b0)
{
    uint width;
    uint height;
    uint flags;
    uint reset;
};

Texture2D<float4> prefilter_in : register(t0);
Texture2D<float4> reproj_in    : register(t1);
Texture2D<float4> var_len_in   : register(t2);
Texture2D<float4> noisy_in     : register(t3);
Texture2D<uint>   tile_mask_in : register(t4);

RWTexture2D<float4> target_out : register(u0);
RWTexture2D<float4> hist_out   : register(u1);

static const uint FLAG_IN_PLACE = 1u << 6;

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
    float4 pf = prefilter_in.Load(int3(px, 0));
    float4 rp = reproj_in.Load(int3(px, 0));
    float  alpha_keep = (flags & FLAG_IN_PLACE) != 0u ? pf.a : noisy_in.Load(int3(px, 0)).a;

    if (cls == 0u)
    {
        float3 pass_rgb = sanitize(rp.rgb);
        target_out[px] = float4(pass_rgb, alpha_keep);
        hist_out[px] = float4(pass_rgb, 1.0);
        return;
    }

    float hist_len = (reset != 0u) ? 1.0 : clamp(var_len_in.Load(int3(px, 0)).z, 1.0, 24.0);
    float blend = (reset != 0u) ? 0.0 : saturate((hist_len - 1.0) / 16.0) * 0.4;
    float3 out_rgb = sanitize(lerp(sanitize(pf.rgb), sanitize(rp.rgb), blend));

    target_out[px] = float4(out_rgb, alpha_keep);
    hist_out[px] = float4(out_rgb, hist_len);
}
