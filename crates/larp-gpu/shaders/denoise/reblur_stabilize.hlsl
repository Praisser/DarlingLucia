// NRD ReBLUR-architecture Pass 3: History stabilize & output UAV write.
// Blends spatial output with high-confidence temporal signal and writes stabilized ping-pong history.

#define RS \
    "RootFlags(0), " \
    "RootConstants(num32BitConstants=4, b0), " \
    "DescriptorTable(SRV(t0, numDescriptors=4), UAV(u0, numDescriptors=2))"

cbuffer Params : register(b0)
{
    uint width;
    uint height;
    uint flags;
    uint reset;
};

Texture2D<float4> spatial_in   : register(t0);
Texture2D<float4> temporal_in  : register(t1);
Texture2D<float4> hist_norm_in : register(t2);
Texture2D<float4> noisy_in     : register(t3);

RWTexture2D<float4> target_out          : register(u0);
RWTexture2D<float4> stabilized_hist_out : register(u1);

static const uint FLAG_IN_PLACE = 1u << 6;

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
    float4 sp = spatial_in.Load(int3(px, 0));
    float4 tp = temporal_in.Load(int3(px, 0));
    float  hist_len = max(hist_norm_in.Load(int3(px, 0)).w, 1.0);
    float  alpha_keep = (flags & FLAG_IN_PLACE) != 0u ? 1.0 : noisy_in.Load(int3(px, 0)).a;

    float3 s_rgb = sanitize(sp.rgb);
    float3 t_rgb = sanitize(tp.rgb);

    // Favor temporal detail once history is deep to prevent shimmer/boiling.
    float t_blend = (reset != 0u) ? 0.0 : saturate((hist_len - 2.0) / 24.0) * 0.35;
    float3 final_rgb = sanitize(lerp(s_rgb, t_rgb, t_blend));
    float  final_m2  = max(lerp(sp.a, tp.a, t_blend), 0.0);

    target_out[px] = float4(final_rgb, alpha_keep);
    stabilized_hist_out[px] = float4(final_rgb, final_m2);
}
