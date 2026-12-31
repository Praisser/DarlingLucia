// The leaf test of the sun's twenty ray-traced shadow programs (RTShadowTrace32HQ and
// RTShadowTrace32TemporalHQ, tiled and not), for their siteN_commits().
//
// A shadow caster that is not opaque has a record of 116 bytes in the title's material buffer.
// Where bit 5 of the record's word at +4 is clear, the console's body commits the candidate when
// the record's kind (its low three bits) is 3, a leaf, without looking at the texture: the whole
// card the leaf is drawn on casts the shadow, and trees shade the ground as solid sheets.
//
// Each program is compiled twice. As it stands, SUN_LEAF is the console's test. With
// LARP_SUN_LEAF_ALPHA defined (the build the switch of that name picks), a record with a
// threshold is tested against the leaf's own texture at the point the ray meets:
// - the candidate's triangle, through the geometry the record names, gives its three corners;
// - their texture coordinates, weighted by the candidate's barycentrics and put through the
//   record's scale and offset, give the place in the texture;
// - the texture's alpha there, against the record's threshold, says whether the ray is stopped.
// The level read is picked from the distance along the ray. A record without a threshold, or of
// the kinds that are never tested, keeps the console's test.
//
// The record: +0 kind and flags, +4 flags (bit 6: the triangle's corners in the other order),
// +12 the geometry's view, +16 the texture coordinates' view, +52 the texture, +68 the scale (xy)
// and offset (zw) of the coordinates, +84 the threshold.

#ifndef LARP_SUN_LEAF_ALPHA

#define SUN_LEAF_SEEN(rq)
#define SUN_LEAF(kinds, buffer, record, smp) (3u == (7u & (kinds)))

#else

// What the test reads of the candidate beside what the bodies are given.
static uint sun_leaf_primitive;
static float2 sun_leaf_bary;
static bool sun_leaf_front;

bool sun_leaf_seen(uint primitive, float2 bary, bool front)
{
    sun_leaf_primitive = primitive;
    sun_leaf_bary = bary;
    sun_leaf_front = front;
    return true;
}

#define SUN_LEAF_SEEN(rq) \
    && sun_leaf_seen(rq.CandidatePrimitiveIndex(), rq.CandidateTriangleBarycentrics(), rq.CandidateTriangleFrontFace())
#define SUN_LEAF(kinds, buffer, record, smp) sun_leaf_commits(kinds, buffer, record, smp, cand_t)

static const uint SUN_LEAF_OFFSET_CAP = 2147483584u;
// Kinds that are never tested; seen through whatever the texture says; seen from both sides.
static const uint SUN_LEAF_NO_TEST = 0x3C000u;
static const uint SUN_LEAF_NEVER = 1u << 9u;
static const uint SUN_LEAF_TWO_SIDED = 1u << 8u;
// How wide a ray's footprint grows with distance, for the texture's level.
static const float SUN_LEAF_LOD_SCALE = 0.004625f;

uint sun_leaf_slot(uint word)
{
    return min(word & 0x07FFFFFFu, 606782u);
}

uint sun_leaf_shift(uint slot)
{
    return view_shifts.Load(min(slot, 2097151u) << 2u);
}

ByteAddressBuffer sun_leaf_view(uint slot)
{
    ByteAddressBuffer view = ResourceDescriptorHeap[NonUniformResourceIndex(slot)];
    return view;
}

// The 16-bit vertex number at `at`.
uint sun_leaf_vertex(ByteAddressBuffer geometry, uint shift, uint at)
{
    uint word = geometry.Load(shift + min(at & 0x7FFFFFFCu, SUN_LEAF_OFFSET_CAP));
    return ((at >> 1u) & 1u) == 1u ? (word >> 16u) : (word & 0xFFFFu);
}

// A corner's texture coordinates: two floats, or two signed 16-bit parts of `scale`.
float2 sun_leaf_uv(ByteAddressBuffer uvs, uint at, bool floats, float scale)
{
    uint2 pair = uvs.Load2(at);
    int2 packed = int2(int(pair.x << 16u) >> 16, int(pair.x) >> 16);
    float2 whole = max(float2(packed) / 32767.0f, -1.0f) * scale;
    return select(floats, asfloat(pair), whole);
}

// The texture's level at distance `t`: none finer than the ray's footprint needs, none so coarse
// that fewer than 64 texels are left across.
float sun_leaf_level(Texture2D<float4> image, float t)
{
    uint width, height, levels;
    image.GetDimensions(0u, width, height, levels);
    float coarsest = max(log2(float(min(width, height))) - 6.0f, 0.0f);
    float wanted = max(log2(2.0f * SUN_LEAF_LOD_SCALE * t) + 7.0f, 0.0f);
    return min(wanted, coarsest);
}

// Whether the leaf's texture stops the ray at the candidate.
bool sun_leaf_alpha(ByteAddressBuffer material, uint record, float threshold, SamplerState smp, float t)
{
    uint flags = material.Load(record + 4u);
    uint2 streams = material.Load2(record + 12u);

    uint geometry_slot = sun_leaf_slot(streams.x);
    ByteAddressBuffer geometry = sun_leaf_view(geometry_slot);
    uint gshift = sun_leaf_shift(geometry_slot);
    uint2 head = geometry.Load2(gshift);
    uint triangles = ((head.x << 4u) & 2097136u) | 12u;
    uint tri = geometry.Load(gshift + min((sun_leaf_primitive << 2u) + triangles, SUN_LEAF_OFFSET_CAP));
    uint2 cluster = geometry.Load2(gshift + ((tri >> 17u) & 32752u) + 12u);
    uint list = triangles + (head.y << 2u) + ((((cluster.x << 2u) & 65536u) | (cluster.y & 65535u)) << 1u);
    uint3 corners = uint3(
        sun_leaf_vertex(geometry, gshift, list + ((tri << 1u) & 254u)),
        sun_leaf_vertex(geometry, gshift, list + ((tri >> 6u) & 254u)),
        sun_leaf_vertex(geometry, gshift, list + ((tri >> 13u) & 254u)));
    if (((flags >> 6u) & 1u) == 1u)
    {
        corners = corners.zyx;
    }

    uint uv_slot = sun_leaf_slot(streams.y);
    ByteAddressBuffer uvs = sun_leaf_view(uv_slot);
    uint ushift = sun_leaf_shift(uv_slot);
    uint stream = uvs.Load(ushift + 12u);
    bool floats = (stream & 15u) == 2u;
    uint stride = (stream >> 3u) & 60u;
    uint first = ushift + ((stream >> 7u) & 33554428u);
    float scale = floats ? 0.0f : asfloat(uvs.Load(ushift + 124u));
    float2 uv0 = sun_leaf_uv(uvs, corners.x * stride + first, floats, scale);
    float2 uv1 = sun_leaf_uv(uvs, corners.y * stride + first, floats, scale);
    float2 uv2 = sun_leaf_uv(uvs, corners.z * stride + first, floats, scale);

    float2 bary = sun_leaf_bary;
    float2 uv = (1.0f - bary.x - bary.y) * uv0 + bary.x * uv1 + bary.y * uv2;
    float4 fit = asfloat(material.Load4(record + 68u));
    uv = fit.xy * uv + fit.zw;
    uv -= floor(uv);

    uint image_slot = sun_leaf_slot(material.Load(record + 52u));
    Texture2D<float4> image = ResourceDescriptorHeap[NonUniformResourceIndex(image_slot)];
    return image.SampleLevel(smp, uv, sun_leaf_level(image, t)).w >= threshold;
}

// Whether the candidate whose record starts at byte `record` of view `buffer` stops the ray;
// `kinds` is the record's first word.
bool sun_leaf_commits(uint kinds, uint buffer, uint record, SamplerState smp, float t)
{
    record = min(record, SUN_LEAF_OFFSET_CAP) & ~3u;
    bool leaf = (kinds & 7u) == 3u;
    ByteAddressBuffer material = heap_ByteAddressBuffer(buffer);
    float threshold = asfloat(material.Load(record + 84u));
    if ((kinds & SUN_LEAF_NO_TEST) != 0u || !(threshold > 0.0f))
    {
        return leaf;
    }
    bool hidden = !sun_leaf_front && (kinds & SUN_LEAF_TWO_SIDED) == 0u;
    if (!leaf && ((kinds & SUN_LEAF_NEVER) != 0u || hidden))
    {
        return false;
    }
    return sun_leaf_alpha(material, record, threshold, smp, t);
}

#endif
