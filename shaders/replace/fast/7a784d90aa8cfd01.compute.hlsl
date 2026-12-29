#include "../view_heap_layout.hlsli"

#define P precise

cbuffer UserData : register(b0, space0) { uint4 ud[2]; };

ByteAddressBuffer table_lists : register(t252, space1);
ByteAddressBuffer view_shifts : register(t253, space1);

SamplerState nearest_clamp : register(s0, space0);
SamplerState linear_clamp : register(s1, space0);

static const uint MAX_BYTE = 2147483584u;
static const float BELOW_ONE = 0.99999994f;

uint entry(uint table, uint b) { return table_lists.Load(((table + b) >> 5u) << 2u); }
uint scene_entry(uint b) { return entry(ud[1].x, b); }
uint pass_entry(uint b) { return entry(ud[1].y, b); }

struct Cbv { uint slot; uint base; };
Cbv cbv(uint e)
{
    Cbv c;
    bool placed = (e >> 31u) != 0u;
    c.slot = min(placed ? HEAP_VIEW_SLOT : e, NULL_SLOT);
    c.base = placed ? (e << 4u) : 0u;
    return c;
}
uint cbv_u(Cbv c, uint off)
{
    ByteAddressBuffer b = ResourceDescriptorHeap[c.slot];
    return b.Load((min(c.base + off, MAX_BYTE) >> 2u) << 2u);
}
float cbv_f(Cbv c, uint off) { return asfloat(cbv_u(c, off)); }
float2 cbv_f2(Cbv c, uint off) { return float2(cbv_f(c, off), cbv_f(c, off + 4u)); }
float4 cbv_f4(Cbv c, uint off)
{
    return float4(cbv_f(c, off), cbv_f(c, off + 4u), cbv_f(c, off + 8u), cbv_f(c, off + 12u));
}

struct Raw { uint slot; uint shift; };
Raw raw(uint e)
{
    Raw r;
    bool placed = (e >> 31u) != 0u;
    r.slot = min(placed ? HEAP_VIEW_SLOT : e, NULL_SLOT);
    r.shift = placed ? (e << 4u) : view_shifts.Load(min(min(e, 2097151u) << 2u, MAX_BYTE));
    return r;
}
uint raw_u(Raw r, uint off)
{
    uint a = off + r.shift;
    ByteAddressBuffer b = ResourceDescriptorHeap[r.slot];
    return b.Load((min(a < r.shift ? off : a, MAX_BYTE) >> 2u) << 2u);
}
float raw_f(Raw r, uint off) { return asfloat(raw_u(r, off)); }
float2 raw_f2(Raw r, uint off) { return float2(raw_f(r, off), raw_f(r, off + 4u)); }
float4 raw_f4(Raw r, uint off)
{
    return float4(raw_f(r, off), raw_f(r, off + 4u), raw_f(r, off + 8u), raw_f(r, off + 12u));
}

float4 texel(uint e, int2 p)
{
    Texture2D<float4> t = ResourceDescriptorHeap[min(e, NULL_SLOT)];
    return t.Load(int3(p, 0));
}

void put(uint e, int2 p, float4 v)
{
    RWTexture2D<float4> o = ResourceDescriptorHeap[min(e, NULL_SLOT)];
    o[uint2(p)] = v;
}

void zero(uint e, int2 p) { put(e, p, float4(0.0f, 0.0f, 0.0f, 0.0f)); }

float4 red(uint e, float2 uv, SamplerState s)
{
    Texture2D<float4> t = ResourceDescriptorHeap[min(e, NULL_SLOT)];
    return t.GatherRed(s, uv).wzxy;
}

float4 green(uint e, float2 uv, SamplerState s)
{
    Texture2D<float4> t = ResourceDescriptorHeap[min(e, NULL_SLOT)];
    return t.GatherGreen(s, uv).wzxy;
}

float4 blue(uint e, float2 uv)
{
    Texture2D<float4> t = ResourceDescriptorHeap[min(e, NULL_SLOT)];
    return t.GatherBlue(linear_clamp, uv).wzxy;
}

float2 motion(float2 uv)
{
    Texture2D<float4> t = ResourceDescriptorHeap[min(scene_entry(0x820u), NULL_SLOT)];
    return t.SampleLevel(nearest_clamp, uv, 0.0f).xy;
}

uint to_uint(float a)
{
    if (isnan(a)) return 0u;
    if (a >= 4294967296.0f) return 0xffffffffu;
    return uint(max(a, 0.0f));
}

int to_int(float a)
{
    if (isnan(a)) return 0;
    if (a >= 2147483648.0f) return 0x7fffffff;
    return int(max(a, -2147483648.0f));
}

float2 frc(float2 x)
{
    P float2 f = frac(x);
    return select(f > BELOW_ONE, BELOW_ONE, f);
}

float3 unit_vector(float3 v)
{
    P float norm = mad(v.x, v.x, mad(v.z, v.z, v.y * v.y));
    P float3 r = v * rsqrt(norm);
    return r;
}

float3 oct_normal(float2 xy)
{
    P float z = (1.0f - abs(xy.x)) - abs(xy.y);
    P float fold = saturate(-z);
    P float2 folded = xy + select(xy >= 0.0f, -fold, fold);
    return unit_vector(float3(folded, z));
}

float3 surface_normal(int2 p)
{
    P float3 n = texel(pass_entry(0x40u), p).xyz * 255.0f;
    uint bits = to_uint(n.x) | (to_uint(n.y) << 8u) | (to_uint(n.z) << 16u);
    P float2 coord = float2(bits & 4095u, (bits >> 12u) & 4095u);
    return oct_normal(mad(coord, 0.000488400517f, -1.0f));
}

float2 encode_normal(float3 n)
{
    P float inv = 1.0f / ((abs(n.y) + abs(n.x)) + abs(n.z));
    P float2 xy = n.xy * inv;
    P float fold = saturate(-n.z * inv);
    P float2 extra = select(xy >= 0.0f, fold, -fold);
    P float2 r = (xy + extra) * 0.5f + 0.5f;
    return r;
}

uint pack_light(float3 rgb)
{
    P float3 c = clamp(rgb, 0.0f, 65408.0f);
    float peak = max(max(max(1.0f / 65536.0f, c.y), c.x), c.z);
    uint bias = (asuint(peak) + 0x07804000u) & 0x7f800000u;
    P float3 biased = c + asfloat(bias);
    uint3 rounded = asuint(biased);
    uint exponent = (bias << 4u) + 0x10000000u;
    return exponent | (rounded.z << 18u) | (rounded.y << 9u) | (rounded.x & 511u);
}

void write_light(int2 p, float3 color, bool compressed, uint direct, uint encoded)
{
    if (compressed)
        put(pass_entry(encoded), p, asfloat(pack_light(color)).xxxx);
    else
        put(pass_entry(direct), p, float4(color, 0.0f));
}

uint material(uint stencil)
{
    if ((stencil & 3u) == 1u) return 1u;
    if ((stencil & 7u) == 2u) return 2u;
    return ((stencil & 7u) == 3u || (stencil & 64u) != 0u) ? 3u : 0u;
}

float3 interpolate(float3 from, float3 to, float weight)
{
    P float3 r = mad(to - from, weight.xxx, from);
    return r;
}

float3 diffuse_blend(float3 now, float3 old, float blend)
{
    P float3 a = select(now > 1.0f, sqrt(now), now);
    P float3 b = select(old > 1.0f, sqrt(old), old);
    P float3 v = interpolate(a, b, blend);
    P float3 r = select(v > 1.0f, v * v, v);
    return r;
}

float weighted(float4 samples, float4 weights)
{
    P float4 s = select(weights > 0.0f, samples, 0.0f);
    P float v = s.w * weights.w;
    v = mad(s.z, weights.z, v);
    v = mad(s.y, weights.y, v);
    v = mad(s.x, weights.x, v);
    return v;
}

struct LightTaps { float4 r; float4 g; float4 b; };

LightTaps gather_light(uint e, float2 uv)
{
    LightTaps taps;
    taps.r = red(e, uv, linear_clamp);
    taps.g = green(e, uv, linear_clamp);
    taps.b = blue(e, uv);
    return taps;
}

float3 previous_light(LightTaps taps, float4 weights, bool skip_black)
{
    P float4 w = weights;
    if (skip_black)
        w *= select(-(taps.g + taps.r) < taps.b, 1.0f, 0.0f);
    P float3 rgb = float3(weighted(taps.r, w), weighted(taps.g, w), weighted(taps.b, w));
    if (skip_black)
        rgb *= 1.0f / (w.x + (w.y + (w.z + w.w)));
    return rgb;
}

struct Filter
{
    float4 weights;
    float blend;
    float strength;
    int age;
    float far_depth;
    float previous_exposure;
};

float local_confidence(float2 uv, float2 extent, float depth)
{
    float4 value = red(pass_entry(0xe0u), uv, linear_clamp);
    float4 prior = green(pass_entry(0xe0u), uv, linear_clamp);
    P float4 delta = abs(prior - depth) * (1.0f / max(0.001f, depth));
    P float4 valid = select(delta < 0.05f, 1.0f, 0.0f);
    P float2 f = frc(mad(extent, uv, -0.5f));
    P float2 inv = 1.0f - f;
    P float2 top = valid.xy * float2(inv.x, f.x);
    P float4 w = float4(top * inv.y, valid.z * f.y * inv.x, valid.w * f.x * f.y);
    P float sum = mad(inv.y, top.y + top.x, w.w) + w.z;
    P float v = value.x * w.x;
    v = mad(value.y, w.y, v);
    v = mad(value.w, w.w, v);
    v = mad(value.z, w.z, v);
    P float r = any(w > 0.0f) ? saturate(v * (1.0f / sum)) : 1.0f;
    return r;
}

Filter history(Cbv settings, float2 uv, float2 old_uv, float2 old_pixel, float2 center, float2 limit,
               float3 position, float3 normal, float depth, uint surface, uint stencil, uint attributes,
               inout float3 light)
{
    Filter result;
    result.weights = float4(0.0f, 0.0f, 0.0f, 0.0f);
    result.blend = 0.0f;
    result.strength = 1.0f;
    result.age = 1;
    result.far_depth = asfloat(0x80000000u);
    result.previous_exposure = 0.0f;
    P float2 ndc = mad(float2(2.0f, -2.0f), old_uv, float2(-1.0f, 1.0f));
    if (cbv_u(settings, 0x20u) == 0u || !all(abs(ndc) < 1.0f))
        return result;

    float4 nx = red(pass_entry(0x1c0u), center, nearest_clamp);
    float4 ny = green(pass_entry(0x1c0u), center, nearest_clamp);
    float4 z = red(pass_entry(0x20u), center, nearest_clamp);
    uint4 previous = asuint(red(pass_entry(0x80u), center, nearest_clamp));
    result.far_depth = -max(max(abs(z.x), abs(z.y)), max(abs(z.z), abs(z.w)));

    LightTaps diffuse = gather_light(pass_entry(0x120u), center);
    Cbv camera = cbv(pass_entry(0x360u));
    P float3 projected = mad(cbv_f4(camera, 0x1a0u).xyw, position.xxx, cbv_f4(camera, 0x1d0u).xyw);
    projected = mad(cbv_f4(camera, 0x1b0u).xyw, position.yyy, projected);
    projected = mad(cbv_f4(camera, 0x1c0u).xyw, position.zzz, projected);
    P float inv_w = 1.0f / projected.z;
    P float dx = mad(-0.5f * projected.x, inv_w, old_uv.x - 0.5f);
    P float dy = old_uv.y - mad(-0.5f * projected.y, inv_w, 0.5f);
    P float travel = sqrt(mad(dx, dx, dy * dy));
    P float motion_factor = saturate(999.999939f * travel);
    P float turn = saturate(250.0f * travel);

    float2 motion_params = cbv_f2(settings, 0x108u);
    float still = cbv_f(settings, 0x7cu);
    float reject = motion_factor > 0.5f ? motion_params.x : still;
    float bias = motion_params.y;
    uint4 limits = uint4(cbv_u(settings, 0x80u), cbv_u(settings, 0x84u), cbv_u(settings, 0x88u), cbv_u(settings, 0x8cu));
    float threshold = asfloat(limits.w);
    P float inv_depth = 1.0f / max(0.00001f, depth);
    int2 start = int2(to_int(old_pixel.x), to_int(old_pixel.y));
    int2 end = int2(to_int(limit.x), to_int(limit.y));
    float2 f = frc(old_pixel);
    P float4 bilinear = float4(1.0f - f.x, f.x, 1.0f - f.x, f.x) * float4(1.0f - f.y, 1.0f - f.y, f.y, f.y);

    bool4 valid = bool4(false, false, false, false);
    [unroll] for (int i = 0; i < 4; ++i) {
        int2 tap = start + int2(i & 1, i >> 1);
        valid[i] = z[i] != 0.0f && all(uint2(tap) < uint2(end));
    }
    P float4 delta_z = abs(z) - depth;
    P float4 error = min(abs(delta_z) * inv_depth, abs(bias + delta_z) * inv_depth);
    P float4 drop = saturate(error * reject);
    drop = select((previous >> 6u) == surface, drop, 1.0f);
    P float similarity = 0.0f;
    if (threshold > 0.0f) {
        P float slope = mad(-threshold, turn, 0.01f);
        [unroll] for (int k = 0; k < 4; ++k) {
            float3 other = oct_normal(mad(float2(nx[k], ny[k]), 2.0f, -1.0f));
            P float cosine = mad(other.x, normal.x, mad(other.y, normal.y, other.z * normal.z));
            P float score = (surface == 1u || surface == 2u) ? saturate((slope + cosine) * 100.0f) : 1.0f;
            similarity = max(similarity, valid[k] ? score : 0.0f);
            if (cosine < 0.75f)
                drop[k] = 1.0f;
        }
    }
    P float4 weights = select(valid, bilinear * (1.0f - drop), 0.0f);
    P float4 penalty = saturate(64.0f * error) * motion_factor * 0.5f;
    P float4 roughness = float4((previous >> 4u) & 3u) * (1.0f / 3.0f);
    P float age = 0.0f;
    P float stability = 0.0f;
    [unroll] for (int j = 0; j < 4; ++j) {
        age = mad(weights[j], float(previous[j] & 15u), age);
        stability = mad(1.0f - penalty[j], weights[j], stability);
    }

    P float mass = ((weights.x + weights.y) + weights.z) + weights.w;
    P float quality = 1.0f;
    int max_age = 1;
    if (mass > 0.0f) {
        P float inv = 1.0f / mass;
        weights *= inv;
        quality = (stability * inv) * similarity;
        max_age = 1 + to_int(mad(age, inv, 0.5f));
    }

    if (mass > 0.0f && (attributes & 128u) == 0u && (stencil & 7u) != 5u && (stencil & 23u) != 3u
            && cbv_f(settings, 0xdcu) > 0.0f) {
        float4 params = cbv_f4(settings, 0x200u);
        float2 range = cbv_f2(settings, 0xb8u);
        P float inv = 1.0f / (range.x - range.y);
        if (isinf(inv))
            inv = abs(inv);
        P float current = float((attributes >> 4u) & 7u) * (1.0f / 7.0f);
        P float delta = abs(current - weighted(roughness, weights)) - range.y;
        P float confidence = local_confidence(uv, params.xy, depth);
        confidence *= confidence;
        quality = ((confidence * confidence) * quality) * saturate(inv * delta) * mad(params.z, current, 1.0f - params.z);
    }

    bool special = surface == 1u || surface == 2u;
    P float retention = float(attributes & 15u) * (1.0f / 15.0f);
    if (special) {
        float2 scale = cbv_f2(settings, 0x190u);
        if (scale.x > 0.0f)
            retention = mad(scale.y, 1.0f - retention, retention);
    }
    float strength = cbv_f(settings, 0x1e8u);
    P float kept = strength * retention;
    result.strength = kept;
    P float wanted = strength * ((16.0f * quality) * retention);
    int cap = to_int(max(1.0f, wanted));
    result.age = mass > 0.0f ? min(cap, max_age) : 1;
    int samples = min(result.age, int(special ? limits.z : limits.y));
    P float blend = 1.0f - 1.0f / float(samples);
    result.blend = blend;
    result.weights = weights;

    result.previous_exposure = raw_f(raw(scene_entry(0x4c0u)), 0u);
    float3 old = previous_light(diffuse, result.weights, false);
    P float3 exposed = old * result.previous_exposure;
    light = diffuse_blend(light, exposed, result.blend);
    return result;
}

float3 ray(float2 at, float3 a, float3 b, float3 c)
{
    P float3 r = mad(at.xxx, float3(a.x, b.x, c.x), mad(at.yyy, float3(a.y, b.y, c.y), float3(a.z, b.z, c.z)));
    return r;
}

float3 world_position(Raw view, float2 uv, float depth)
{
    float4 a = raw_f4(view, 0x10u);
    float4 b = raw_f4(view, 0x20u);
    float4 c = raw_f4(view, 0x30u);
    P float2 ndc = mad(uv, float2(2.0f, -2.0f), float2(-1.0f, 1.0f));
    P float3 r = depth * ray(ndc, a.xyz, float3(a.w, b.xy), float3(b.zw, c.x));
    return r;
}

float direction_weight(Cbv settings, float2 old_uv, float3 position, float far_depth)
{
    P float2 ndc = mad(old_uv, float2(2.0f, -2.0f), float2(-1.0f, 1.0f));
    P float3 other = ray(ndc, cbv_f4(settings, 0x150u).xyz, cbv_f4(settings, 0x160u).xyz,
                         cbv_f4(settings, 0x170u).xyz);
    float3 a = unit_vector(position);
    P float3 far_other = far_depth * other;
    float3 b = unit_vector(far_other);
    P float d = mad(-a.y, b.y, -0.995f);
    d = mad(-a.z, b.z, d);
    P float r = saturate(200.000198f * mad(-a.x, b.x, d));
    return r;
}

float luminance(float3 color)
{
    P float r = mad(color.x, 0.2125f, mad(color.z, 0.0721f, color.y * 0.7154f));
    return r;
}

float3 resolve_light(float3 value, uint prior, float2 center, Filter h, float weight, float exposure, bool auxiliary)
{
    P float3 v = value * (1.0f / mad(exposure, luminance(value), 1.0f));
    if (h.blend > 0.0f) {
        P float3 old = previous_light(gather_light(pass_entry(prior), center), h.weights, auxiliary);
        if (!auxiliary || any(old > 0.0f)) {
            old *= h.previous_exposure;
            P float inv = 1.0f / mad(luminance(old), exposure, 1.0f);
            P float3 delta = mad(old, inv.xxx, -v);
            v = mad(delta, weight.xxx, v);
        }
    }
    P float3 r = v * (1.0f / mad(-luminance(v), exposure, 1.0f));
    return r;
}

void indirect_light(int2 pixel, float2 old_uv, float2 center, float3 position, Filter h, float2 scale,
                    Cbv settings, uint mask)
{
    bool caustics = (mask & 4u) != 0u;
    bool auxiliary = (mask & 8u) != 0u;
    float3 incident = float3(0.0f, 0.0f, 0.0f);
    if (caustics)
        incident = texel(pass_entry(0x160u), pixel).xyz;
    Cbv frame = cbv(scene_entry(0xf00u));
    bool compressed = cbv_u(frame, 0x2a0u) != 0u;
    P float weight = 0.0f;
    P float exposure = 0.0f;
    if (caustics || (auxiliary && h.blend > 0.0f)) {
        exposure = cbv_f(frame, 0x90u) * texel(scene_entry(0xa00u), int2(0, 0)).x;
        if (h.blend > 0.0f)
            weight = h.blend * h.strength * direction_weight(settings, old_uv, position, h.far_depth);
    }
    if (caustics) {
        P float3 radiance = incident * scale.x;
        radiance = resolve_light(radiance, 0xa0u, center, h, weight, exposure, false) * scale.y;
        write_light(pixel, radiance, compressed, 0x320u, 0x260u);
        put(pass_entry(0x300u), pixel, float4(radiance, 0.0f));
    }
    if (auxiliary) {
        P float3 radiance = texel(pass_entry(0x60u), pixel).xyz * scale.x;
        if (h.blend > 0.0f)
            radiance = resolve_light(radiance, 0x1a0u, center, h, weight, exposure, true);
        radiance *= scale.y;
        write_light(pixel, radiance, compressed, 0x2a0u, 0x280u);
    } else {
        zero(pass_entry(compressed ? 0x280u : 0x2a0u), pixel);
    }
}

float3 unpack_half_res(uint off, int2 pixel)
{
    uint bits = asuint(texel(pass_entry(off), pixel).x);
    P float3 fields = float3(bits & 63u, (bits >> 6u) & 31u, (bits >> 11u) & 31u);
    P float3 r = saturate(fields * float3(1.0f / 63.0f, 1.0f / 31.0f, 1.0f / 31.0f));
    return r;
}

void half_res(int2 pixel, float2 old_uv, float2 old_pixel, float blend)
{
    if (((pixel.x | pixel.y) & 1) != 0)
        return;
    int2 half_pixel = pixel >> 1;
    P float3 value = unpack_half_res(0x180u, half_pixel);
    if (all(old_uv == saturate(old_uv))) {
        P float2 p = round(old_pixel * 0.5f);
        int2 prev = int2(int(to_uint(p.x)), int(to_uint(p.y)));
        value = interpolate(value, unpack_half_res(0x140u, prev), blend);
    }
    value = saturate(value) * float3(63.0f, 31.0f, 31.0f);
    uint bits = to_uint(value.x) | (to_uint(value.y) << 6u) | (to_uint(value.z) << 11u);
    put(pass_entry(0x340u), half_pixel, asfloat(bits).xxxx);
}

[numthreads(8, 4, 1)]
void main(uint3 id : SV_DispatchThreadID)
{
    int2 pixel = int2(id.xy);
    Cbv settings = cbv(pass_entry(0x380u));
    P float4 size = cbv_f4(settings, 0x10u);
    P float2 limit = size.xy - 1.0f;
    if (any(limit < float2(pixel)))
        return;

    float device_depth = texel(scene_entry(0xac0u), pixel).x;
    Raw view = raw(pass_entry(0x0u));
    bool compressed = cbv_u(settings, 0x2cu) != 0u;
    bool empty = device_depth == 0.0f;
    if (!empty) {
        Cbv mask_settings = cbv(scene_entry(0xf60u));
        uint2 enabled = uint2(cbv_u(mask_settings, 0x9d8u), cbv_u(mask_settings, 0x9dcu));
        if (min(enabled.x, enabled.y) != 0u)
            empty = asuint(texel(scene_entry(0x700u), pixel >> 4).x) != 0u;
    }

    if (!empty) {
        P float2 uv = saturate((float2(pixel) + 0.5f) * size.zw);
        uint attributes = asuint(texel(pass_entry(0xc0u), pixel).x);
        float3 incident = texel(pass_entry(0x1e0u), pixel).xyz;
        P float2 old_uv = mad(raw_f2(view, 0x4cu), motion(uv), uv);
        P float2 old_pixel = mad(size.xy, old_uv, -0.5f);
        P float2 center = (floor(old_pixel) + 1.0f) * size.zw;
        P float2 scale = raw_f2(raw(scene_entry(0x2e0u)), 0u);
        P float3 light = incident * scale.x;
        float3 normal = surface_normal(pixel);
        uint stencil = asuint(texel(scene_entry(0x740u), pixel).y);
        uint mask = asuint(texel(pass_entry(0x100u), pixel).y);
        uint surface = material(stencil);
        float2 z = raw_f2(view, 8u);
        P float depth = z.x * (1.0f / ((z.y + 1.0f) - device_depth));
        float3 position = world_position(view, uv, depth);
        Filter h = history(settings, uv, old_uv, old_pixel, center, limit, position, normal, depth, surface,
                           stencil, attributes, light);

        P float3 diffuse = light * scale.y;
        write_light(pixel, diffuse, compressed, 0x2c0u, 0x2e0u);
        put(pass_entry(0x200u), pixel, ((mask & 4u) != 0u ? -depth : depth).xxxx);
        put(pass_entry(0x240u), pixel, float4(encode_normal(normal), 0.0f, 0.0f));
        P float gloss = float((attributes >> 4u) & 7u) * 0.428571463f;
        uint metadata = (surface << 6u) | (to_uint(gloss) << 4u) | uint(min(h.age, 15));
        put(pass_entry(0x220u), pixel, asfloat(metadata).xxxx);

        indirect_light(pixel, old_uv, center, position, h, scale, settings, mask);
        half_res(pixel, old_uv, old_pixel, h.blend);
    } else {
        float far_plane = raw_f(view, 0x38u);
        if (compressed) {
            zero(pass_entry(0x2e0u), pixel);
            zero(pass_entry(0x280u), pixel);
        } else {
            zero(pass_entry(0x2c0u), pixel);
            zero(pass_entry(0x2a0u), pixel);
        }
        put(pass_entry(0x200u), pixel, far_plane.xxxx);
        zero(pass_entry(0x240u), pixel);
    }
}
