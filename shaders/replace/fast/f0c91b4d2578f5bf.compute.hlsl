// SPDX-License-Identifier: GPL-3.0-or-later
//
// Sorts the picture's surfaces for the reflections: which pixels trace a ray, which take the light
// gathered from the probes, and the direction and roughness each uses.
// Adapted from another GPL-3.0 project's program to the interface of this layer's translation.
//
// What makes it cheaper than the translation, for the same picture: a kind of surface is a bit in a few
// sets, which leaves half the code, and the four pixels of a quad share their marks through quad reads,
// where the translation writes them to group-shared memory and waits for the group.
//
// Unlike the console, the noise that fades reflections out does not repeat after 8 frames (see below).

cbuffer UserData : register(b0, space0) { uint4 ud[2]; };
#include "views.hlsli"

static Words ruleCb;
static Words clothCb;
static Words cameraCb;
static Words codeCb;

static Words viewBuf;
static Words eyeBuf;
static Words rainBuf;

static Words threadBuf;
static Words partBuf;
static Words lookBuf;
static Words pieceBuf;
static Buffer<uint4> laceBuf;
static Texture2D<float4> weaveTex;
static Texture2D<uint4> holeTex;
static Texture2D<uint4> markTex;
static Texture2D<uint4> glassTex;
static Texture2D<float4> kindTex;
static Texture2D<float4> tintTex;
static Texture2D<float4> rainTex;
static Texture2D<float4> depthTex;
static Texture2D<float4> shareTex;
static Texture2D<uint4> behindTex;
static Texture2D<float4> normalTex;
static Texture2D<float4> extraTex;

static RWTexture2D<float4> codeOut;
static RWTexture2D<uint4> classOut;
static RWTexture2D<uint4> quadOut;
static RWTexture2D<float4> normalOut;
static RWTexture2D<uint4> lightOut;
static RWTexture2D<float4> baseOut;
static RWTexture2D<float4> glossOut;

SamplerState weaveSamp : register(s0, space0);

static const uint HAIR = 6;
static const uint LACE = 29;
static const uint COATED = 1u << 1 | 31u << 13;
static const uint COMBED = 1u << 2 | 1u << 13 | 3u << 18;
static const uint THIN = 1u << 7 | 7u << 18;
static const uint SHEER = 3u << 21;
static const uint WOVEN = SHEER | 1u << LACE;
static const uint BARE = 1u << HAIR | 1u << 10 | THIN | WOVEN;
static const uint BUSY = COATED | THIN | WOVEN | 1u << HAIR;
static const uint GREEN = 1u << 2 | 3u << 3 | 1u << 7 | 3u << 11 | 7u << 18 | 1u << 28;
static const uint EVER = 1u << 5 | 1u << 27 | 1u << 29;

bool Is(uint set, uint kind) { return ((set >> kind) & 1) != 0; }

float Per(float3 v) { return rsqrt(mad(v.z, v.z, mad(v.x, v.x, v.y * v.y))); }

float3 Times(float k, float3 v) { return select(or(k == 0.0, v == 0.0), 0.0, k * v); }

float3 Unit(float3 v) { return Times(Per(v), v); }

float3 Cross(float3 a, float3 b)
{
    return float3(mad(a.y, b.z, -(a.z * b.y)), mad(a.z, b.x, -(a.x * b.z)), mad(a.x, b.y, -(a.y * b.x)));
}

float Luma(float3 c) { return mad(0.0720999986, c.z, mad(0.212500006, c.x, 0.715399981 * c.y)); }

float3 Opened(float x, float y)
{
    float z = (1.0 - abs(x)) - abs(y);
    float t = saturate(-z);
    float3 v = float3((x >= 0.0 ? -t : t) + x, (y >= 0.0 ? -t : t) + y, z);
    return v * Per(v);
}

float3 Direction(float3 texel)
{
    uint bits = (uint(255.0 * texel.y) << 8 | uint(255.0 * texel.x)) | uint(255.0 * texel.z) << 16;
    return Opened(mad(0.000488400517, float(bits & 4095), -1.0), mad(0.000488400517, float((bits >> 12) & 4095), -1.0));
}

float3 Folded(float3 v)
{
    float fold = 1.0 / ((abs(v.y) + abs(v.x)) + abs(v.z));
    float over = saturate(v.z * -fold);
    uint x = uint(mad(2047.5, mad(v.x, fold, v.x >= 0.0 ? over : -over), 2047.5));
    uint y = uint(mad(2047.5, mad(v.y, fold, v.y >= 0.0 ? over : -over), 2047.5));
    uint bits = y << 12 | x;
    return 0.00392156886 * float3(uint3(bits, bits >> 8, bits >> 16) & 255);
}

float3 Tilted(float3 n, float2 texel)
{
    float s = n.z >= 0.0 ? 1.0f : -1.0f;
    float k = 1.0 / (s + n.z);
    float sx = s * n.x;
    float ky = k * n.y;
    float both = ky * n.x;
    float p = mad(texel.x, 2.0, -1.0);
    float q = mad(texel.y, 2.0, -1.0);
    float3 e = float3((p + q) * 0.5, (p - q) * 0.5, 0.0);
    e.z = (1.0 - abs(e.x)) - abs(e.y);
    e = e * rsqrt(mad(e.z, e.z, mad(e.x, e.x, e.y * e.y)));
    return float3(mad(mad(sx * n.x, k, -1.0), e.x, mad(both, e.y, e.z * n.x)),
                  mad(e.x * s, both, mad(mad(ky, n.y, -s), e.y, e.z * n.y)),
                  mad(e.z, n.z, mad(e.x, sx, e.y * n.y)));
}

float Noise(float2 at, float turn)
{
    float v = frac(mad(0.0671105608, mad(5.58823776, turn, at.x), 0.00583714992 * mad(5.58823776, turn, at.y)));
    return frac(52.9829178 * v);
}

float3 Darker(float3 c, float low, float high)
{
    float3 r = sqrt(c);
    return saturate(mad(high, r, low) * (1.0 / mad(low, r, high)));
}

float Five(uint bits)
{
    float v = float(bits & 31);
    return 0.0404499993 < 0.0322580636 * v ? exp2(2.4000001 * log2(mad(v, 0.0305763651, 0.0521327034))) : 0.00249675405 * v;
}

uint Sixteen(float4 extra) { return (uint(255.0 * extra.w) << 8) + uint(255.0 * extra.z); }

float Half(float texel)
{
    return saturate(2.00787401 * mad(-0.501960814, float(uint(mad(texel, 1.99218738, 0.00392156886))), texel));
}

struct Weave
{
    uint thread;
    float weight;
    bool known;
    bool fine;
};

Weave Woven(float4 extra)
{
    Weave w;
    uint bits = uint(255.0 * extra.y);
    w.thread = ((bits << 8) & 1792) | uint(255.0 * extra.x);
    w.weight = (bits & 8) == 0 ? extra.z : 0.0;
    w.known = w.thread != 2047;
    w.fine = w.known && 0.0196078438 < w.weight;
    return w;
}

bool Bright(uint2 pixel, uint kind, float4 tint, float wet, float coat, bool veiled)
{
    float3 c = (tint.xyz * tint.xyz) * mad(-tint.xyz, tint.xyz, 2.0);
    if (kind == HAIR) {
        c = max(0.5, saturate(21.5234489 * c.x)) * c;
        return saturate(2.70270276 * (-0.0799999982 + max(max(c.x, c.y), c.z))) == 1.0;
    }
    float4 extra = extraTex.Load(int3(pixel, 0));
    if (kind == 19 || Is(SHEER, kind))
        c = c.xxx;
    if (Is(SHEER, kind)) {
        Weave w = Woven(extra);
        if (w.fine) {
            float3 tone = kindTex.Load(int3(pixel, 0)).xyz;
            c = mad(clothCb.Row(4).z * w.weight, tone - c, c) * saturate(333.333344 * (-0.00200000009 + Luma(tone)));
        }
    }
    if (kind == 18 || kind == 19) {
        uint bits = Sixteen(extra);
        float share = 1.0 - shareTex.Load(int3(pixel, 0)).y;
        float3 pass = float3(Five(bits), Five(bits >> 5), Five(bits >> 10)) * share;
        if (!veiled)
            pass = (1.0 - wet) * pass;
        float3 d = saturate((25.0 * pass) * c);
        if (32767 < bits) {
            float grey = Luma(d);
            d = mad(asfloat(rainBuf.Load(320)), grey - d, d);
        }
        if (kind == 19) {
            float h = saturate(33.3333359 * max(max(pass.x, pass.y), pass.z));
            share = ((h * h) * share) * ((-2.0 * h) + 3.0);
        }
        c = mad(share, d - c, c);
    }
    bool coated = Is(COATED | SHEER, kind);
    if (coated) {
        bool strong = kind == 15 ? uint(255.0 * extra.y) != 0 : kind == 16 ? uint(mad(extra.y, 1.99218738, 0.00392156886)) != 0 : !Is(SHEER, kind) && uint(mad(tint.w, 1.99218738, 0.00392156886)) != 0;
        float r = sqrt(strong ? 0.0799999982f : 0.0399999991f);
        float a = 1.0 + r;
        float b = 1.0 / (1.0 - r);
        float3 d = Darker(c, mad(-a, b, 1.0), mad(a, b, 1.0));
        c = mad(mad(d, d, -c), coat, c);
    }
    if (0.0 < wet) {
        float3 d = Darker(c, -0.330000043, 2.32999992);
        c = mad(mad(d, d, -c), wet * (1.0 - coat), c);
    }
    if (veiled) {
        float3 d = Darker(c, -0.330000043, 2.32999992);
        d = d * d;
        c = coated ? mad(d - c, 1.0 - coat, c) : d;
    }
    return saturate(2.70270276 * (-0.0799999982 + max(max(c.x, c.y), c.z))) == 1.0;
}

[numthreads(8, 8, 1)]
void main(uint3 group : SV_GroupID, uint3 local : SV_GroupThreadID)
{
    ruleCb = OpenRows(0, 172);
    clothCb = OpenRows(0, 174);
    cameraCb = OpenRows(0, 177);
    codeCb = OpenRows(0, 178);
    viewBuf = OpenWords(0, 24);
    eyeBuf = OpenWords(1, 0);
    rainBuf = OpenWords(0, 22);
    threadBuf = OpenWords(0, 31);
    partBuf = OpenWords(0, 2);
    lookBuf = OpenWords(0, 15);
    pieceBuf = OpenWords(0, 42);
    laceBuf = ResourceDescriptorHeap[Slot(0, 13)];
    weaveTex = ResourceDescriptorHeap[Slot(0, 46)];
    holeTex = ResourceDescriptorHeap[Slot(0, 52)];
    markTex = ResourceDescriptorHeap[Slot(0, 54)];
    glassTex = ResourceDescriptorHeap[Slot(0, 61)];
    kindTex = ResourceDescriptorHeap[Slot(0, 73)];
    tintTex = ResourceDescriptorHeap[Slot(0, 94)];
    rainTex = ResourceDescriptorHeap[Slot(0, 109)];
    depthTex = ResourceDescriptorHeap[Slot(0, 110)];
    shareTex = ResourceDescriptorHeap[Slot(0, 125)];
    behindTex = ResourceDescriptorHeap[Slot(0, 127)];
    normalTex = ResourceDescriptorHeap[Slot(0, 146)];
    extraTex = ResourceDescriptorHeap[Slot(0, 158)];
    codeOut = ResourceDescriptorHeap[Slot(1, 2)];
    classOut = ResourceDescriptorHeap[Slot(1, 6)];
    quadOut = ResourceDescriptorHeap[Slot(1, 1)];
    normalOut = ResourceDescriptorHeap[Slot(1, 3)];
    lightOut = ResourceDescriptorHeap[Slot(1, 4)];
    baseOut = ResourceDescriptorHeap[Slot(1, 5)];
    glossOut = ResourceDescriptorHeap[Slot(1, 7)];

    uint2 pixel = (group.xy << 3) + local.xy;
    float4 size = asfloat(eyeBuf.Load4(68));
    uint2 grid = viewBuf.Load2(900);
    uint turn = viewBuf.Load(1520);
    float3 touch = asfloat(viewBuf.Load3(1588));
    float2 calm = asfloat(viewBuf.Load2(1608));
    float soak = 1.0 / (0.503921568 - f16tof32(rainBuf.Load(504) >> 16));
    soak = isinf(soak) ? abs(soak) : soak;
    float depth = depthTex.Load(int3(pixel, 0)).x;
    uint hole = holeTex.Load(int3(pixel >> 4, 0)).x;
    uint kind = 31 & uint(255.0 * kindTex.Load(int3(pixel, 0)).w);
    uint marks = markTex.Load(int3(pixel, 0)).y;

    bool shown = and(depth != 0.0, or(cameraCb.RowBits(157).z == 0, hole == 0));
    uint corner = ((pixel.y << 2) & 4) | ((pixel.x << 1) & 2);
    uint note = shown ? (Is(SHEER, kind) ? 0u : kind == HAIR ? 3u : 1u) << corner | ((marks & 3) == 1 ? 256u : 0u) : 0u;
    note |= QuadReadAcrossX(note);
    note |= QuadReadAcrossY(note);
    if (corner == 0 && (note & 256) != 0)
        quadOut[pixel >> 1] = (note & 255).xxxx;

    if (!shown) {
        uint2 inside = uint2(min(float2(pixel), size.xy + -1.0));
        codeOut[pixel] = 1.0;
        glossOut[inside] = 0.0;
        lightOut[inside] = 0;
        classOut[pixel] = 0;
        return;
    }

    int3 strip = int3(min(grid.x - 1, pixel.x), min(grid.y - 1, pixel.y >> 4), 0);
    uint glass = glassTex.Load(strip).x;
    float4 rain = rainTex.Load(int3(pixel, 0));
    float4 texel = normalTex.Load(int3(pixel, 0));
    float4 tint = tintTex.Load(int3(pixel, 0));

    bool veiled = ((glass >> (pixel.y & 15)) & 1) != 0;
    float dry = 1.0 - rain.w;
    float wet = saturate(soak * dry);
    uint more_ = veiled ? 60u : 0.0 < wet || Is(SHEER, kind) ? 30u : 0.999000013 > calm.x || 0.00100000005 < calm.y ? 90u : 0u;
    codeOut[pixel] = (1.52590219e-05 * float(kind + ((codeCb.RowBits(3).w & 2) != 0 ? more_ : 0u))).xxxx;

    float3 n = Direction(texel.yzw);
    float rough = 1.0 - texel.x;
    float lift = ruleCb.Row(26).x;
    float base = saturate(lift + rough);
    float3 fall = rain.xyz;
    float3 plain = n;
    float coat = 0.0;
    float varnish = 0.0;
    float under = 0.0;
    float soaked = 0.0;
    float comb = 0.0;
    bool through = false;
    bool combed = Is(COMBED, kind);
    uint set = marks & 7;

    float touched = saturate(touch.x + base);
    base = Is(BARE, kind) ? base : mad(touch.z, touch.y - touched, touched);
    base = kind == 10 ? 0.0 : base;
    bool busy = Is(BUSY, kind);
    if (!busy) {
    } else if (kind == HAIR) {
        float4 extra = extraTex.Load(int3(pixel, 0));
        plain = Opened(mad(extra.z, 2.0, -1.0), mad(extra.w, 2.0, -1.0));
        if (set == 5)
            plain = Unit(mad(0.99000001, n, plain));
    } else if (Is(WOVEN, kind)) {
        float4 extra = extraTex.Load(int3(pixel, 0));
        float4 more = shareTex.Load(int3(pixel, 0));
        float4 row = clothCb.Row(3);
        bool wetter = ((uint(255.0 * more.x) >> 6) & 1) != 0;
        float3 drop = Direction(rain.xyz);
        if (kind == LACE) {
            uint spot = uint(mad(size.x, float(pixel.y), float(pixel.x)));
            bool laced = ((laceBuf.Load(spot >> 5).x >> (spot & 31)) & 1) != 0;
            fall = drop;
            if (laced) {
                fall = Unit(mad(dry, drop - n, n));
                if (wetter)
                    n = Unit(mad(dry, fall - n, n));
                dry = row.y * dry;
            }
            plain = n;
            wet = saturate(soak * dry);
            float drip = clothCb.Row(2).x * wet;
            soaked = mad(clothCb.Row(1).w - base, saturate(drip * drip), base);
            uint piece = uint(255.0 * more.w) << 8 | uint(255.0 * more.z);
            float own = 0.0;
            if ((marks & 3) == 1 && piece != 65535) {
                uint part = pieceBuf.Load(piece * 48 + 28) >> 16;
                uint look = partBuf.Load(part * 416 + 356);
                own = asfloat(lookBuf.Load(look * 60 + 52));
            }
            base = mad(own, extra.y - rough, rough);
        } else {
            Weave w = Woven(extra);
            float3 up = float3(0.0, 0.0, 1.0);
            float3 a = float3(1.0, 0.0, 0.0);
            float3 b = float3(0.0, 1.0, 0.0);
            float3 m = n;
            if (w.known) {
                uint at = w.thread * 32;
                a = asfloat(threadBuf.Load3(at));
                up = asfloat(threadBuf.Load3(at + 12));
                b = Unit(Cross(a, up));
                a = Unit(mad(up, -mad(a.z, up.z, mad(a.x, up.x, a.y * up.y)), a));
                if (1.0 > extra.z) {
                    float2 t = weaveTex.SampleLevel(weaveSamp, float2(row.w * tint.y, row.w * tint.z), 0.0).xy;
                    float tx = row.z * mad(t.x, 2.0, -1.0);
                    float ty = row.z * mad(t.y, 2.0, -1.0);
                    m = Unit(mad(mad(tx, a, ty * b), 1.0 - extra.z, n));
                }
            }
            float3 drops = Unit(mad(drop - m, dry, m));
            float damp = dry;
            dry = mad(row.y - row.x, dry, row.x);
            coat = 1.0 - tint.w;
            wet = saturate(soak * dry) * coat;
            varnish = base;
            float3 along = float3(0.0, 0.0, 1.0);
            if (w.fine) {
                float4 fine = clothCb.Row(4);
                float3 rule = clothCb.Row(5).xyz;
                float u = mad(tint.z, 2.0, -1.0);
                float v = mad(tint.y, 2.0, -1.0);
                float3 h = mad(b, u, a * v);
                float k = Per(h);
                float3 g = mad(-h, k, -up);
                h = Times(k, h);
                float far = -exp2(rule.z * max(log2(saturate(rule.x * sqrt(mad(v, v, u * u)))), -3.40282347e+38));
                float3 j = mad(far, rule.y * g, mad(rule.y, g, up));
                float l = Per(j);
                n = Unit(mad(mad(j, l, -n), w.weight, n));
                j = Times(l, j);
                float turn = mad(-h.z, j.z, mad(-h.x, j.x, -(h.y * j.y)));
                along = Unit(mad(-j, turn, -h));
                base = saturate(lift + fine.x);
                comb = fine.y;
                combed = true;
                m = n;
            }
            base = mad(max(base, varnish) - base, coat, base);
            plain = n;
            if (wetter) {
                plain = Unit(mad(damp, drops - plain, plain));
                m = Unit(mad(damp, drops - m, m));
            }
            n = m;
            fall = 0.0 < wet && set != 2 ? drops : along;
        }
    } else {
        float4 extra = extraTex.Load(int3(pixel, 0));
        float share = 1.0 - shareTex.Load(int3(pixel, 0)).y;
        if (Is(COATED, kind)) {
            uint eight = uint(255.0 * tint.w);
            bool split = kind == 15 || kind == 16;
            coat = (split ? 0.0666666701 * float(eight & 15) : Half(tint.w)) * share;
            varnish = saturate(lift + (split ? 0.0666666701 * float((eight >> 4) & 15) : kind == 1 ? extra.x : kind == 14 ? extra.w : extra.y));
            base = mad(max(base, varnish) - base, coat, base);
        } else {
            float edge = kind == 7 ? extra.w : kind == 19 ? tint.y : base;
            under = base;
            uint bits = Sixteen(extra);
            float3 pass = float3(bits & 31, (bits >> 5) & 31, (bits >> 10) & 31);
            if (kind == 7) {
                pass = extra.xyz;
            } else if (kind == 18) {
                edge = asfloat(rainBuf.Load(316));
            } else if (kind == 20) {
                pass = kindTex.Load(int3(pixel, 0)).xyz * extra.w;
                under = asfloat(rainBuf.Load(312));
            }
            through = (veiled || wet < 1.0) && 0.0 < share && any(0.0 < pass);
            if (!veiled) {
                uint two = rainBuf.Load(448);
                float low = -f16tof32(two);
                float k = 1.0 / (f16tof32(two >> 16) + low);
                k = isinf(k) ? abs(k) : k;
                edge = 1.0 - min(0.899999976, mad(asfloat(rainBuf.Load(428)), saturate(k * (wet + low)), 1.0 - edge));
            }
            base = mad(edge - under, share, under);
        }
    }
    float3 folded = Folded(plain);
    baseOut[pixel] = float4(folded, 0.00392156886 * float(uint(127.0 * base) | (kind == HAIR ? 128 : 0)));

    uint lobe = 0;
    bool other = false;
    if (0.0 < wet || 0.0 < coat) {
        float chance = Noise(float2(pixel), float((turn + 18) & 63));
        if (0.0 < wet && (Is(SHEER, kind) || chance < saturate(5.0 * wet))) {
            lobe = set == 2 ? 0 : 3;
            other = true;
        }
        if (0.0 < coat && !Is(SHEER, kind) && chance < saturate(coat + coat)) {
            if (set == 2 && 0.0 < wet)
                lobe = 3;
            else if (!other)
                lobe = 2;
            other = true;
        }
    }
    if (through) {
        lobe = other ? lobe : 1;
        other = true;
    }

    float sheen = base;
    if (lobe == 1) {
        sheen = under;
    } else if (lobe == 2) {
        sheen = varnish;
        if (kind != 14) {
            float4 extra = extraTex.Load(int3(pixel, 0));
            n = kind == 1 ? Direction(extra.yzw) : Tilted(n, extra.zw);
        }
    } else if (lobe == 3) {
        n = Is(WOVEN, kind) ? fall : Direction(fall);
        sheen = Is(WOVEN, kind) ? soaked : kind == HAIR ? mad(-0.399999976, wet, 1.0) : mad(base, -(wet * wet), base);
    }
    sheen = saturate(lift + sheen);
    float wide = lobe == 3 && 0.5 > dry ? saturate(0.909090877 * (0.100000001 + sheen)) : sheen;

    float4 top = asfloat(eyeBuf.Load4(16));
    float4 mid = asfloat(eyeBuf.Load4(32));
    float3 end = asfloat(eyeBuf.Load3(48));
    float2 at = 0.5 + float2(pixel);
    float2 clip = float2(mad(at.x + at.x, size.z, -1.0), mad(-(at.y + at.y), size.w, 1.0));
    float3 ray = float3(mad(top.x, clip.x, mad(clip.y, top.y, top.z)), mad(top.w, clip.x, mad(clip.y, mid.x, mid.y)), mad(mid.z, clip.x, mad(clip.y, mid.w, end.x)));
    float3 back = -Unit(ray);

    bool skip = ruleCb.RowBits(31).w == 0;
    if (!skip && !Is(SHEER, kind)) {
        skip = lobe == 1 || kind == HAIR;
        if (!skip && ruleCb.RowBits(43).z != 0) {
            if (set == 3)
                skip = true;
            else if (set == 4 && 0.0 < wide)
                skip = Is(EVER, kind) || (Is(GREEN, kind) && 0.0 < tint.w);
            if (!skip && veiled)
                skip = ((behindTex.Load(strip).x >> (pixel.y & 15)) & 1) == 0;
        }
        if (!skip && set == 6) {
            float both = end.z * end.y;
            float3 pos = both == 0.0 ? 0.0 : ray * (both * (1.0 / mad(end.z - end.y, depth, end.y)));
            float3 face = asfloat(viewBuf.Load3(524));
            skip = 0.100000001 >= abs(mad(face.x, pos.x, mad(face.y, pos.y, mad(pos.z, face.z, asfloat(viewBuf.Load(540))))));
            for (uint i = 0; i < 4 && skip; i++) {
                float4 side = asfloat(viewBuf.Load4(756 + i * 16));
                skip = 0.0 < mad(side.x, pos.x, mad(side.y, pos.y, mad(side.z, pos.z, side.w)));
            }
            if (skip) {
                float whole = asfloat(viewBuf.Load(352));
                skip = !(whole < 1.0 || 1.0 < whole);
            }
        }
        if (!skip) {
            float near = float((marks >> 3) & 1);
            float4 slope = ruleCb.Row(lobe == 3 ? 12 : 19);
            float2 fade = set == 2 ? ruleCb.Row(46).zw : ruleCb.Row(46).xy;
            float2 least = near != 0.0 ? ruleCb.Row(16).xy : ruleCb.Row(16).zw;
            float facing = mad(back.z, n.z, mad(back.x, n.x, back.y * n.y)) + wide;
            float limit = saturate(mad(facing, mad(slope.x - slope.z, near, slope.z), mad(slope.y - slope.w, near, slope.w)));
            limit = max(saturate(mad(least.x, wide, least.y)), limit * saturate(mad(fade.x, wide, fade.y)));
            // The console moves the noise with `frame & 7`: a camera jitter whose cycle is a multiple of 8
            // frames then always meets the same noise, and the fade stays on screen as fixed grain. The
            // whole frame number instead; its low byte is what counts (256 frames a cycle).
            skip = limit > Noise(at, float((ruleCb.RowBits(24).x + 4) & 255));
        }
    }

    uint class_ = (other ? 8 : 0) | lobe << 4;
    if (skip) {
        class_ |= 4;
        if (combed && lobe == 0) {
            float3 along = fall;
            if (Is(COMBED, kind)) {
                float4 extra = extraTex.Load(int3(pixel, 0));
                float u;
                bool turned;
                if (kind == 13) {
                    uint four = uint(mad(3.98437476, extra.x, 0.00392156886));
                    u = 0.707106769 * saturate(4.04761887 * mad(-0.250980407, float(four), extra.x));
                    turned = (four & 1) != 0;
                    comb = (four & 2) != 0 ? -0.800000012f : 0.800000012f;
                } else {
                    u = 0.707106769 * extra.x;
                    turned = (uint(mad(extra.y, 1.99218738, 0.00392156886)) & 1) != 0;
                    comb = mad(Half(extra.y), 2.0, -1.0);
                }
                float o = sqrt(mad(-u, u, 1.0));
                float2 mix = turned ? float2(u, o) : float2(o, u);
                float s = n.z >= 0.0 ? 1.0f : -1.0f;
                float k = 1.0 / (s + n.z);
                float sx = s * n.x;
                float ky = k * n.y;
                float both = ky * n.x;
                along = float3(mad(both, mix.x, mad(sx * n.x, k, -1.0) * mix.y), mad(mad(ky, n.y, -s), mix.x, (mix.y * s) * both), mad(mix.x, n.y, mix.y * sx));
                coat = 1.0 - shareTex.Load(int3(pixel, 0)).y;
            }
            comb = min(max(comb, -0.949999988), 0.949999988) * coat;
            float3 axis = 0.0 > comb ? along : Unit(Cross(along, n));
            float four = (sheen * sheen) * (sheen * sheen);
            n = Unit(mad(saturate(5.0 * four) * abs(comb), Cross(Cross(axis, back), axis) - n, n));
        }
    } else {
        class_ |= combed && lobe == 0 ? (ud[1].z == 1 || kind == 2 ? 2 : kind == 13 ? 3 : 1) : 1;
        if ((lobe == 0 || lobe == 3) && 0.0500000007 > wide && Bright(pixel, kind, tint, wet, coat, veiled))
            class_ |= 128;
    }
    if (busy || combed || lobe != 0)
        folded = Folded(n);
    normalOut[pixel] = float4(folded, sheen);
    classOut[pixel] = class_.xxxx;
}
