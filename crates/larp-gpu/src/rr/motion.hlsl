// Planar specular motion vectors for Ray Reconstruction: reprojects the virtual
// reflected point behind a locally planar reflector using a 5x5 edge-aware
// inverse-virtual-depth filter. Root signature is serialized in Rust.

cbuffer Motion : register(b0)
{
    uint2 extent;
    uint sources;
    uint turn;
    float2 pixel_scale;
    float2 depth_ab;
    float2 lens;
    float2 old_lens;
    float4 old_right;
    float4 old_up;
    float4 old_back;
};

Texture2D<float4> normal_roughness : register(t0);
Texture2D<float> scene_depth : register(t1);
Texture2D<float2> surface_motion : register(t2);
Texture2D<float> ray_distance : register(t3);
Texture2D<float4> water_surface : register(t4);
Texture2D<float> water_depth : register(t5);
Texture2D<float> glass_mask : register(t6);
RWTexture2D<float2> result : register(u0);

bool is_finite_f32(float v)
{
    return (asuint(v) & 0x7f800000u) != 0x7f800000u;
}

bool is_finite2(float2 v)
{
    return is_finite_f32(v.x) && is_finite_f32(v.y);
}

bool is_finite4(float4 v)
{
    return is_finite_f32(v.x) && is_finite_f32(v.y) && is_finite_f32(v.z) && is_finite_f32(v.w);
}

float surface_z(uint2 p, out bool wet)
{
    float d = scene_depth[p];
    wet = false;
    if ((sources & 4u) != 0u)
    {
        float4 s = water_surface[p];
        uint bits = (uint)round(saturate(s.a) * 255.0);
        float w = water_depth[p];
        wet = (bits >> 6) == turn && any(s.rgb) && (bits & 63u) != 0u
            && w > 0.0 && w <= 1.0 && d >= 0.0 && w >= d * 0.999;
        if (wet)
            d = w;
    }
    return (d > 0.0 && d <= 1.0 && is_finite_f32(d)) ? depth_ab.y / (d + depth_ab.x) : 0.0;
}

// Inverse virtual depth is linear in homogeneous projection; sky contributes 0.
float inverse_depth(float z, float inv_length, float d)
{
    return d >= 9999.0 ? 0.0 : rcp(z + d * inv_length);
}

float filtered_inv_depth(uint2 p, float z, float3 n, bool wet, float center, float inv_length)
{
    float sum = inverse_depth(z, inv_length, center);
    float count = 1.0;
    [loop] for (int y = -2; y <= 2; ++y)
    {
        [loop] for (int x = -2; x <= 2; ++x)
        {
            uint2 q = uint2(int2(p) + int2(x, y));
            if (any(q >= extent) || (x == 0 && y == 0))
                continue;
            float d = ray_distance[q];
            if (!(d > 0.0) || !is_finite_f32(d))
                continue;
            float4 neighbor = normal_roughness[q];
            if (neighbor.a >= 0.65 || dot(n, neighbor.xyz) < 0.95)
                continue;
            bool other;
            float depth = surface_z(q, other);
            if (other == wet && abs(depth - z) <= 0.02 * z)
            {
                sum += inverse_depth(z, inv_length, d);
                count += 1.0;
            }
        }
    }
    return sum / count;
}

bool project_motion(float3 ray, float k, float2 ndc, out float2 pixels)
{
    float4 v = float4(ray, k);
    float3 prev = float3(dot(old_right, v), dot(old_up, v), dot(old_back, v));
    pixels = float2(0.0, 0.0);
    if (!(prev.z < -0.0001))
        return false;
    float2 previous_ndc = prev.xy * old_lens / -prev.z;
    pixels = (previous_ndc - ndc) * float2(0.5, -0.5) * float2(extent);
    return is_finite2(pixels);
}

float2 compute_reflected(uint2 p, float2 surface)
{
    if ((sources & 8u) == 0u)
        return surface;
    float4 nr = normal_roughness[p];
    if (!is_finite4(nr) || nr.a >= 0.65 || dot(nr.xyz, nr.xyz) < 0.5)
        return surface;
    bool wet;
    float z = surface_z(p, wet);
    if (!wet && (sources & 16u) != 0u && glass_mask[p] > 0.1)
        return surface;
    if (!(z > 0.0) || !is_finite_f32(z) || (sources & (wet ? 2u : 1u)) == 0u)
        return surface;
    float d = ray_distance[p];
    if (!(d > 0.0) || !is_finite_f32(d))
        return surface;

    float2 ndc = (float2(p) + 0.5) / float2(extent) * float2(2.0, -2.0) + float2(-1.0, 1.0);
    float3 ray = float3(ndc / lens, -1.0);
    float fallback = saturate((nr.a - 0.45) / 0.20);
    // Moving rigid reflectors diverge from static-camera reprojection; blend back smoothly.
    if (!wet)
    {
        float2 rigid;
        if (!project_motion(ray, rcp(z), ndc, rigid))
            return surface;
        float error_px = length(rigid - surface * pixel_scale);
        fallback = max(fallback, smoothstep(0.75, 1.25, error_px));
        if (fallback >= 1.0)
            return surface;
    }
    float k = filtered_inv_depth(p, z, nr.xyz, wet, d, rsqrt(dot(ray, ray)));
    float2 pixels;
    if (!project_motion(ray, k, ndc, pixels))
        return surface;
    float2 mv = pixels / pixel_scale;
    if (!is_finite2(mv) || any(abs(mv) > 65504.0))
        return surface;
    return lerp(mv, surface, fallback);
}

[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID)
{
    if (any(id.xy >= extent))
        return;
    float2 surface = surface_motion[id.xy];
    float2 mv = float2(0.0, 0.0);
    if (is_finite2(surface) && all(abs(surface) <= 65504.0))
    {
        mv = compute_reflected(id.xy, surface);
    }
    result[id.xy] = mv;
}
