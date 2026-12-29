// SPDX-License-Identifier: GPL-3.0-or-later
//
// Blends the light, the gloss and the coat gathered from the probes with those of the frames before.
// Adapted from another GPL-3.0 project's program to the interface of this layer's translation.
//
// What makes it cheaper than the translation: a quarter less code for the same reads. Every view is
// looked up once, and what every pixel needs is asked for together at the start.
//
// It stands in for ../34fb51b8a0312e82.compute.hlsl, not for the two variants of that one.

cbuffer UserData : register(b0, space0) { uint4 ud[2]; };
#include "views.hlsli"

static Words gatherCb;
static Words sceneCb;
static Words cameraCb;
static Words pastCb;

static Words viewBuf;
static Words pastExposureBuf;
static Words exposureBuf;

static Texture2D<float4> pastCoatTex;
static Texture2D<float4> pastLightTex;
static Texture2D<float4> pastGlossTex;
static Texture2D<float4> toneTex;
static Texture2D<float4> coarseTex;
static Texture2D<float4> pastNormalTex;
static Texture2D<uint4> holeTex;
static Texture2D<uint4> kindTex;
static Texture2D<float4> motionTex;
static Texture2D<float4> depthTex;
static Texture2D<float4> pastDepthTex;
static Texture2D<float4> normalTex;
static Texture2D<float4> glossTex;
static Texture2D<float4> pastNoteTex;
static Texture2D<uint4> openTex;
static Texture2D<uint4> markTex;
static Texture2D<uint4> pastDistanceTex;
static Texture2D<float4> coatTex;
static Texture2D<uint4> distanceTex;
static Texture2D<float4> lightTex;

static RWTexture2D<float4> glossPackedOut;
static RWTexture2D<float4> glossOut;
static RWTexture2D<float4> depthOut;
static RWTexture2D<float4> normalOut;
static RWTexture2D<float4> noteOut;
static RWTexture2D<float4> coatPackedOut;
static RWTexture2D<float4> coatKeptOut;
static RWTexture2D<float4> coatOut;
static RWTexture2D<float4> lightOut;
static RWTexture2D<float4> lightPackedOut;
static RWTexture2D<float4> distanceOut;

SamplerState nearSamp : register(s0, space0);
SamplerState softSamp : register(s1, space0);

// Frames of the past kept wherever it is found on this very surface (0: the title's rule alone).
// The rule drops to a frame or two where the bounced light is marked as changing or the open sky
// above differs, and the next frame's few rays then show as a flash: a lamp-lit wall at night.
// A real change of the light takes this many frames longer to show.
// Default hold applies only to foliage (kind == 3u) so moving vehicles do not leave GI trails.
// Define LIGHT_HOLD 0 to disable hold everywhere, or LIGHT_HOLD_ALL 1 to hold all surfaces.
#ifndef LIGHT_HOLD
#define LIGHT_HOLD 8
#endif
#ifndef LIGHT_HOLD_ALL
#define LIGHT_HOLD_ALL 0
#endif

#define NOTHING float4(0.0, 0.0, 0.0, 0.0)

float4 Gather(uint row) { return gatherCb.Row(row); }
float4 Past(uint row) { return pastCb.Row(row); }

struct Eye
{
    float4 a;
    float4 b;
    float3 c;
};

struct Four
{
    float4 r;
    float4 g;
    float4 b;
};

float3 Ray(Eye e, float x, float y)
{
    return float3(mad(e.a.z, x, mad(e.a.w, y, e.b.x)), mad(e.b.y, x, mad(e.b.z, y, e.b.w)), mad(e.c.x, x, mad(y, e.c.y, e.c.z)));
}

float3 Unfold(uint bits)
{
    float x = mad(0.000488400517, float(bits & 4095), -1.0);
    float y = mad(0.000488400517, float((bits >> 12) & 4095), -1.0);
    float z = (1.0 - abs(x)) - abs(y);
    float t = saturate(-z);
    y = (y >= 0.0 ? -t : t) + y;
    x = (x >= 0.0 ? -t : t) + x;
    float k = rsqrt(mad(z, z, mad(x, x, y * y)));
    return float3(x * k, y * k, k * z);
}

float3 Direction(float4 texel)
{
    return Unfold((uint(255.0 * texel.y) << 8 | uint(255.0 * texel.x)) | uint(255.0 * texel.z) << 16);
}

float Inverse(float x)
{
    uint bits = asuint(x);
    uint base = (252 - ((bits >> 23) & 255)) << 23;
    int m = int((bits & 8388607) | 8388608);
    int q = min(max(int((asuint(1.0 / x) & 2147483647) - base), 8388609), 16777216);
    q -= (((m * q) >> 11) * (q >> 11) + 16777216) >> 25;
    int left = (m * q) << 1;
    return asfloat(base + uint((q - (left > m ? 1 : 0)) + (left < -m ? 1 : 0)));
}

float Luma(float3 c) { return mad(0.0720999986, c.z, mad(0.212500006, c.x, 0.715399981 * c.y)); }

Four Around(Texture2D<float4> from, float2 corner)
{
    Four f;
    f.r = from.GatherRed(softSamp, corner);
    f.g = from.GatherGreen(softSamp, corner);
    f.b = from.GatherBlue(softSamp, corner);
    return f;
}

float Mix(float4 c, float4 w) { return mad(c.x, w.x, mad(c.y, w.y, mad(c.w, w.w, c.z * w.z))); }

float3 Blend(Four f, float4 w) { return float3(Mix(f.r, w), Mix(f.g, w), Mix(f.b, w)); }

float3 Times(float k, float3 c) { return select(or(k == 0.0, c == 0.0), 0.0, k * c); }

float Bend(float x) { return 1.0 < x ? sqrt(x) : x; }

float Follow(float past, float now, float amount)
{
    now = Bend(now);
    float x = mad(Bend(past) - now, amount, now);
    return 1.0 < x ? x * x : x;
}

float4 Packed(float3 c)
{
    c = min(max(c, 0.0), 65408.0);
    float e = asfloat(2139095040 & (125845504 + asuint(max(max(max(1.52587891e-05, c.x), c.y), c.z))));
    return asfloat((asuint(e + c.z) << 18 | ((asuint(e) << 4) + 268435456)) | asuint(e + c.y) << 9 | (511 & asuint(e + c.x))).xxxx;
}

float3 Spread(uint bits)
{
    return saturate(float3(0.0158730168 * float(bits & 63), 0.0322580636 * float((bits >> 6) & 31), 0.0322580636 * float((bits >> 11) & 31)));
}

[numthreads(8, 4, 1)]
void main(uint3 group : SV_GroupID, uint3 local : SV_GroupThreadID)
{
    gatherCb = OpenRows(1, 28);
    sceneCb = OpenRows(0, 120);
    cameraCb = OpenRows(0, 123);
    pastCb = OpenRows(1, 27);
    viewBuf = OpenWords(1, 0);
    pastExposureBuf = OpenWords(0, 38);
    exposureBuf = OpenWords(0, 23);
    pastCoatTex = ResourceDescriptorHeap[Slot(1, 5)];
    pastLightTex = ResourceDescriptorHeap[Slot(1, 9)];
    pastGlossTex = ResourceDescriptorHeap[Slot(1, 13)];
    toneTex = ResourceDescriptorHeap[Slot(0, 80)];
    coarseTex = ResourceDescriptorHeap[Slot(1, 7)];
    pastNormalTex = ResourceDescriptorHeap[Slot(1, 14)];
    holeTex = ResourceDescriptorHeap[Slot(0, 56)];
    kindTex = ResourceDescriptorHeap[Slot(0, 58)];
    motionTex = ResourceDescriptorHeap[Slot(0, 65)];
    depthTex = ResourceDescriptorHeap[Slot(0, 86)];
    pastDepthTex = ResourceDescriptorHeap[Slot(1, 1)];
    normalTex = ResourceDescriptorHeap[Slot(1, 2)];
    glossTex = ResourceDescriptorHeap[Slot(1, 3)];
    pastNoteTex = ResourceDescriptorHeap[Slot(1, 4)];
    openTex = ResourceDescriptorHeap[Slot(1, 6)];
    markTex = ResourceDescriptorHeap[Slot(1, 8)];
    pastDistanceTex = ResourceDescriptorHeap[Slot(1, 10)];
    coatTex = ResourceDescriptorHeap[Slot(1, 11)];
    distanceTex = ResourceDescriptorHeap[Slot(1, 12)];
    lightTex = ResourceDescriptorHeap[Slot(1, 15)];
    glossPackedOut = ResourceDescriptorHeap[Slot(1, 20)];
    glossOut = ResourceDescriptorHeap[Slot(1, 21)];
    depthOut = ResourceDescriptorHeap[Slot(1, 16)];
    normalOut = ResourceDescriptorHeap[Slot(1, 18)];
    noteOut = ResourceDescriptorHeap[Slot(1, 17)];
    coatPackedOut = ResourceDescriptorHeap[Slot(1, 19)];
    coatKeptOut = ResourceDescriptorHeap[Slot(1, 24)];
    coatOut = ResourceDescriptorHeap[Slot(1, 25)];
    lightOut = ResourceDescriptorHeap[Slot(1, 22)];
    lightPackedOut = ResourceDescriptorHeap[Slot(1, 23)];
    distanceOut = ResourceDescriptorHeap[Slot(1, 26)];

    uint2 pixel = uint2((group.x << 3) + local.x, (group.y << 2) + local.y);
    float4 screen = Gather(1);
    float2 at = float2(pixel);
    float2 uv = saturate(screen.zw * (0.5 + at));
    Eye eye;
    eye.a = asfloat(viewBuf.Load4(8));
    eye.b = asfloat(viewBuf.Load4(24));
    eye.c = asfloat(viewBuf.Load3(40));
    float2 push = asfloat(viewBuf.Load2(76));
    float2 exposure = asfloat(exposureBuf.Load2(0));
    float pastExposure = asfloat(pastExposureBuf.Load(0));
    float depth = depthTex.Load(int3(pixel, 0)).x;
    uint hole = holeTex.Load(int3(pixel >> 4, 0)).x;
    float4 texel = normalTex.Load(int3(pixel, 0));
    uint open = openTex.Load(int3(pixel, 0)).x;
    uint kinds = kindTex.Load(int3(pixel, 0)).y;
    uint marks = markTex.Load(int3(pixel, 0)).y;
    float3 light = lightTex.Load(int3(pixel, 0)).xyz;
    uint far = distanceTex.Load(int3(pixel >> 1, 0)).x;
    float2 motion = motionTex.SampleLevel(nearSamp, uv, 0.0).xy;

    if (or(screen.y + -1.0 < at.y, screen.x + -1.0 < at.x))
        return;
    if (or(depth == 0.0, and(and(cameraCb.RowBits(157).w != 0, cameraCb.RowBits(157).z != 0), hole != 0))) {
        if (gatherCb.RowBits(2).w == 0) {
            lightOut[pixel] = NOTHING;
            glossOut[pixel] = NOTHING;
        } else {
            lightPackedOut[pixel] = NOTHING;
            glossPackedOut[pixel] = NOTHING;
        }
        depthOut[pixel] = asfloat(viewBuf.Load(56)).xxxx;
        normalOut[pixel] = NOTHING;
        return;
    }

    float2 from = mad(push, motion, uv);
    float2 there = float2(mad(from.x, 2.0, -1.0), mad(from.y, -2.0, 1.0));
    float2 cell = mad(screen.xy, from, -0.5);
    float2 corner = screen.zw * (1.0 + floor(cell));
    bool followed = gatherCb.RowBits(2).x != 0 && abs(there.x) < 1.0 && abs(there.y) < 1.0;
    float4 was;
    float4 wasX;
    float4 wasY;
    uint4 notes;
    Four before;
    float4 coarseZ;
    float4 coarseV;
    uint wasFar = far;
    if (followed) {
        was = abs(pastDepthTex.GatherRed(nearSamp, corner));
        wasX = pastNormalTex.GatherRed(nearSamp, corner);
        wasY = pastNormalTex.GatherGreen(nearSamp, corner);
        notes = asuint(pastNoteTex.GatherRed(nearSamp, corner));
        before = Around(pastLightTex, corner);
        coarseZ = coarseTex.GatherGreen(softSamp, uv);
        coarseV = coarseTex.GatherRed(softSamp, uv);
        wasFar = pastDistanceTex.Load(int3(uint2(round(0.5 * cell)), 0)).x;
    }

    float z = eye.a.x * (1.0 / ((eye.a.y + 1.0) - depth));
    float3 pos = z * Ray(eye, mad(uv.x, 2.0, -1.0), mad(uv.y, -2.0, 1.0));
    float3 n = Direction(texel);
    bool held = (kinds & 3) == 1;
    bool lent = held || (kinds & 7) == 2;
    uint kind = held ? 1 : lent ? 2 : ((kinds >> 6) & 1) != 0 || (kinds & 7) == 3 ? 3 : 0;
    light = exposure.x * light;

    float4 share = 0.0;
    float amount = 0.0;
    float hold = 1.0;
    float deepest = 0.0;
    int count = 1;
    if (followed) {
        float3 clip = Past(29).xyw + mad(Past(28).xyw, pos.z, mad(Past(27).xyw, pos.y, Past(26).xyw * pos.x));
        float w = 1.0 / clip.z;
        float2 seenAt = Times(w, clip).xy;
        float slipX = mad(-0.5, seenAt.x, -0.5 + from.x);
        float slipY = from.y - mad(seenAt.y, -0.5, 0.5);
        float moved = sqrt(mad(slipY, slipY, slipX * slipX));
        float swift = saturate(999.999939 * moved);
        float4 edge = Gather(16);
        float4 rule = Gather(8);
        float reach = 0.5 < swift ? edge.z : Gather(7).w;
        float slack = rule.w * saturate(250.0 * moved);

        float2 f = min(frac(cell), 0.99999994);
        float2 g = 1.0 - f;
        int2 first = int2(cell);
        int2 last = int2(screen.xy + -1.0);
        bool2 here = first < last;
        bool2 next = first + 1 < last;
        bool4 found = and(was != 0.0, bool4(and(here.x, next.y), and(next.x, next.y), and(next.x, here.y), and(here.x, here.y)));

        float unit = 1.0 / max(9.99999975e-06, z);
        float4 gap = was - z;
        float4 off = min(abs(gap), abs(edge.w + gap)) * unit;
        bool4 good = and(found, (notes >> 6) == kind);
        // When normal rejection tolerance is 0 (e.g. Low GI), keep full normal confidence rather
        // than wiping temporal history every frame.
        float alike = any(found) ? 1.0 : 0.0;
        if (0.0 < rule.w) {
            alike = 1.0;
            float4 x = mad(wasX, 2.0, -1.0);
            float4 y = mad(wasY, 2.0, -1.0);
            float4 h = (1.0 - abs(x)) - abs(y);
            float4 t = saturate(-h);
            y = select(y >= 0.0, -t, t) + y;
            x = select(x >= 0.0, -t, t) + x;
            float4 k = rsqrt(mad(h, h, mad(x, x, y * y)));
            float4 facing = mad(k * h, n.z, mad(x * k, n.x, (y * k) * n.y));
            good = and(good, !(0.75 > facing));
            if (lent) {
                float4 near = select(found, saturate(100.0 * ((0.00999999978 - slack) + facing)), 0.0);
                alike = max(max(near.x, near.y), max(near.z, near.w));
            }
        }
        float4 keep = select(good, 1.0 - saturate(off * reach), 0.0);
        share = float4(g.x * f.y, f.y * f.x, g.y * f.x, g.y * g.x);
        float4 part = share * keep;
        float whole = mad(share.y, keep.y, mad(share.x, keep.x, mad(share.z, keep.z, part.w)));
        float per = 0.0 < whole ? Inverse(whole) : 0.0;
        float4 fresh = mad(saturate(64.0 * off), -0.5 * swift, 1.0);
        float fade = mad(fresh.y, part.y, mad(fresh.x, part.x, mad(fresh.z, part.z, fresh.w * part.w)));
        float4 seen = float4(notes & 15);
        float shots = mad(part.y, seen.y, mad(part.x, seen.x, mad(part.z, seen.z, part.w * seen.w)));
        count = int(mad(shots, per, 0.5)) + 1;
        fade = 0.0 < whole ? (fade * per) * alike : 1.0;
        bool holdSurface = (LIGHT_HOLD_ALL != 0) || (kind == 3u);
        int kept = (holdSurface && (LIGHT_HOLD > 0)) ? min(count, int(float(LIGHT_HOLD) * saturate(fade))) : 0;
        share = part * per;
        float3 past = pastExposure * Blend(before, share);

        if (0.0 < Gather(13).w && 0.0 < whole && (open & 128) == 0 && (kinds & 7) != 5 && (kinds & 23) != 3) {
            float3 coarse = Gather(32).xyz;
            float2 c = min(frac(mad(coarse.xy, uv, -0.5)), 0.99999994);
            float2 d = 1.0 - c;
            float4 level = select(0.0500000007 > abs(coarseZ - z) * (1.0 / max(0.00100000005, z)), 1.0, 0.0);
            float4 q = float4((c.y * level.x) * d.x, (c.x * level.y) * c.y, (c.x * level.z) * d.y, (d.x * level.w) * d.y);
            float sum = (q.x + q.y) + (q.z + q.w);
            float clear = 0.0 < sum ? saturate(mad(coarseV.z, q.z, mad(coarseV.w, q.w, mad(coarseV.x, q.x, coarseV.y * q.y))) * (1.0 / sum)) : 1.0;
            clear = clear * clear;
            clear = clear * clear;
            float rough = 0.142857149 * float((open >> 4) & 7);
            float4 wasRough = 0.333333343 * float4((notes >> 4) & 3);
            float2 span = Gather(11).zw;
            float k = 1.0 / (span.x - span.y);
            k = isinf(k) ? abs(k) : k;
            float turn = saturate(k * (abs(rough - mad(wasRough.x, share.x, mad(wasRough.y, share.y, mad(wasRough.w, share.w, wasRough.z * share.z)))) - span.y));
            fade = ((clear * fade) * turn) * mad(coarse.z, -1.0 + rough, 1.0);
        }

        float steady = 0.0666666701 * float(15 & open);
        if (lent && 0.0 < Gather(25).x)
            steady = mad(Gather(25).y, 1.0 - steady, steady);
        float pace = Gather(30).z;
        count = max(kept, min(int(max(1.0, pace * ((16.0 * fade) * steady))), count));
        // Amplify settled history only on held foliage surfaces so non-leaf geometry stays
        // responsive behind fast-moving vehicles and characters.
        int frames = min(int(lent ? gatherCb.RowBits(8).z : gatherCb.RowBits(8).y), count);
        int weightFrames = (holdSurface && (LIGHT_HOLD > 0)) ? max(frames, (frames - 7) << 3) : frames;
        amount = 1.0 - 1.0 / float(weightFrames);
        hold = pace * steady;
        light = float3(Follow(past.x, light.x, amount), Follow(past.y, light.y, amount), Follow(past.z, light.z, amount));
        deepest = -max(max(max(was.w, was.z), was.x), was.y);
    }

    if (gatherCb.RowBits(2).w == 0)
        lightOut[pixel] = float4(exposure.y * light, 0.0);
    else
        lightPackedOut[pixel] = Packed(exposure.y * light);

    depthOut[pixel] = ((marks & 4) != 0 ? -z : z).xxxx;
    float fold = 1.0 / ((abs(n.y) + abs(n.x)) + abs(n.z));
    float over = saturate(n.z * -fold);
    normalOut[pixel] = float4(mad(mad(n.x, fold, n.x >= 0.0 ? over : -over), 0.5, 0.5), mad(mad(n.y, fold, n.y >= 0.0 ? over : -over), 0.5, 0.5), 0.0, 0.0);
    noteOut[pixel] = asfloat((kind << 6 | uint(0.428571463 * float((open >> 4) & 7)) << 4) | uint(min(15, count))).xxxx;

    if ((marks & 12) != 0) {
        float tone = toneTex.Load(int3(0, 0, 0)).x;
        float3 coat = 0.0;
        float3 gloss = 0.0;
        Four coats = (Four)0;
        Four glosses = (Four)0;
        if ((marks & 4) != 0) {
            coat = coatTex.Load(int3(pixel, 0)).xyz;
            if (0.0 < amount)
                coats = Around(pastCoatTex, corner);
        }
        if ((marks & 8) != 0) {
            gloss = glossTex.Load(int3(pixel, 0)).xyz;
            if (0.0 < amount)
                glosses = Around(pastGlossTex, corner);
        }
        tone = sceneCb.Row(9).x * tone;
        float3 back = deepest * float3(mad(Gather(21).x, there.x, mad(Gather(21).y, there.y, Gather(21).z)), mad(Gather(22).x, there.x, mad(Gather(22).y, there.y, Gather(22).z)), mad(Gather(23).x, there.x, mad(Gather(23).y, there.y, Gather(23).z)));
        float k = rsqrt(mad(pos.z, pos.z, mad(pos.y, pos.y, pos.x * pos.x)));
        float m = rsqrt(mad(back.z, back.z, mad(back.x, back.x, back.y * back.y)));
        float same = mad(-(k * pos.z), m * back.z, mad(k * -pos.x, m * back.x, -((k * pos.y) * (m * back.y))));
        float blend = (amount * hold) * saturate(200.000198 * (-0.995000005 + same));
        if ((marks & 4) != 0) {
            float3 c = exposure.x * coat;
            c = Times(1.0 / mad(tone, Luma(c), 1.0), c);
            if (0.0 < amount) {
                float3 past = pastExposure * Blend(coats, share);
                c = mad(mad(past, 1.0 / mad(Luma(past), tone, 1.0), -c), blend, c);
            }
            c = exposure.y * Times(1.0 / mad(-Luma(c), tone, 1.0), c);
            if (sceneCb.RowBits(42).x == 0)
                coatOut[pixel] = float4(c, 0.0);
            else
                coatPackedOut[pixel] = Packed(c);
            coatKeptOut[pixel] = float4(c, 0.0);
        }
        if ((marks & 8) != 0) {
            float3 c = exposure.x * gloss;
            if (0.0 < amount) {
                float4 w = select(0.0 < (glosses.g + glosses.r) + glosses.b, share, 0.0);
                float3 past = (1.0 / ((w.w + w.z) + (w.x + w.y))) * Blend(glosses, w);
                c = Times(1.0 / mad(tone, Luma(c), 1.0), c);
                if (0.0 < past.x || 0.0 < past.y || 0.0 < past.z) {
                    past = pastExposure * past;
                    c = mad(mad(past, 1.0 / mad(Luma(past), tone, 1.0), -c), blend, c);
                }
                c = Times(1.0 / mad(-Luma(c), tone, 1.0), c);
            }
            if (sceneCb.RowBits(42).x == 0)
                glossOut[pixel] = float4(exposure.y * c, 0.0);
            else
                glossPackedOut[pixel] = Packed(exposure.y * c);
        }
    }
    if ((marks & 8) == 0) {
        if (sceneCb.RowBits(42).x == 0)
            glossOut[pixel] = NOTHING;
        else
            glossPackedOut[pixel] = NOTHING;
    }

    if (((pixel.x | pixel.y) & 1) == 0) {
        float3 d = Spread(far);
        d = saturate(mad(Spread(wasFar) - d, amount, d));
        distanceOut[(pixel + 1) >> 1] = asfloat((uint(31.0 * d.y) << 6 | uint(63.0 * d.x)) | uint(31.0 * d.z) << 11).xxxx;
    }
}
