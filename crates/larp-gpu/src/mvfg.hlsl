// mvfg.hlsl - larp's own frame generation from the title's motion vectors and depth (crate::mvfg). The rules and their numbers were tuned
// there against real frames. One source, compiled once per pass with PASS defined.
//
// Convention: motion vectors in render pixels after the title's scale, pointing from frame B (the newer, t = 1) to
// frame A (the older, t = 0): A(p + m(p)) = B(p). Depth is kept as rz, 1 at the near plane and 0 at the far one
// (the title's own depth where it is inverted, else 1 - depth), so "farther" is "smaller" in every comparison.
//
// passes: 1 prep (B's motion dilated by nearest depth), 0 clear (keys and level 0, before each generated frame),
// 2 scatter keys (B's texels to time t, 2x2 footprint, the nearest wins), 3 scatter motion (the winners),
// 4 pyramid down (farthest valid child), 5 pyramid up (holes take the parent), 6 resolve at the picture's size;
// 7 the title's interface put back over a frame generated from pictures without it (crate::mvfg::interface).

cbuffer Constants : register(b0)
{
    uint2 rsz;      // the size of B's motion and depth in use (render pixels)
    uint2 rszA;     // A's
    uint2 osz;      // the picture's size
    float2 vscale;  // B's motion vectors to render pixels
    float2 vscaleA; // A's
    float t;        // this generated frame's time, 0 (A) to 1 (B)
    uint level;     // passes 4 and 5: the finer level of the two
    uint flags;
    float nearp;    // the near and far plane distances
    float farp;
    uint pad0;
};

// flags
#define F_DEPTH_INVERTED 1u
#define F_HDR 2u       // the picture is linear scRGB (half float), not display-encoded
#define F_SHOW_B 4u    // no history (first frame, reset): the generated frame is B
#define F_NOGAP 8u
#define F_NOEDGE 16u
#define F_NOSHADE 32u
#define F_NOCORE 64u
#define F_NOBOTH 128u
#define F_MVFLIP 256u  // the title's vectors point the other way
#define F_PQ 512u      // the picture is HDR10 PQ (R10G10B10A2_UNORM)
#define F_NOCLEAN_RESOLVE 1024u
#define F_NODEPTH 2048u
#define F_NOLEFT 4096u
#define F_NOLOOSE 8192u
#define F_NOFRINGE 0x80000000u

Texture2D<float4> frameA : register(t0);
Texture2D<float4> frameB : register(t1);
Texture2D<float4> depthB : register(t2);
Texture2D<float4> mvB : register(t3);
Texture2D<float4> depthA : register(t4);
Texture2D<float4> mvA : register(t5);
RWTexture2D<float4> dil : register(u0);
RWBuffer<uint> keys : register(u1);
RWTexture2D<float4> lvl[7] : register(u2);
RWTexture2D<float4> outImg : register(u9);
SamplerState linearClamp : register(s0);

float rz_of(float d) { return (flags & F_DEPTH_INVERTED) != 0u ? d : 1.0 - d; }
float meters(float rz)
{
    const float n = min(nearp, farp), f = max(nearp, farp);
    const float far_inf = n / max(rz, 1e-9);
    const float finite = n * f / (n + max(rz, 0.0) * (f - n));
    return rz <= 0.0 ? 1e5 : ((f > 1e6 || f <= n) ? far_inf : finite);
}
float2 mv_of(Texture2D<float4> tex, int2 q, float2 s)
{
    const float2 m = tex.Load(int3(q, 0)).xy * s;
    return (flags & F_MVFLIP) != 0u ? -m : m;
}
float rzB(int2 q) { return rz_of(depthB.Load(int3(clamp(q, int2(0, 0), int2(rsz) - 1), 0)).x); }
float rzA(int2 q) { return rz_of(depthA.Load(int3(clamp(q, int2(0, 0), int2(rszA) - 1), 0)).x); }
float2 mB(int2 q) { return mv_of(mvB, clamp(q, int2(0, 0), int2(rsz) - 1), vscale); }
float2 mA(int2 q) { return mv_of(mvA, clamp(q, int2(0, 0), int2(rszA) - 1), vscaleA); }
// Perspective-correct midpoint fraction back from B to A at time t: objects approaching
// at constant speed accelerate in screen space, so their midpoint is depth-weighted.
float back_to_A(float2 q, float2 m, float rz)
{
    const float2 a = (q + 0.5 + m) * float2(rszA) / float2(rsz);
    if ((flags & F_NODEPTH) != 0u || rz <= 0.0 || any(a < 0.0) || any(a >= float2(rszA)))
        return 1.0 - t;
    const float zA = meters(rzA(int2(a))), zB = meters(rz);
    if (zA > zB * 2.0 || zB > zA * 2.0 || length(mA(int2(a)) - m) > 0.5 * length(m) + 2.0)
        return 1.0 - t;
    return (1.0 - t) * zA / ((1.0 - t) * zA + t * zB);
}
float3 pq_encode(float3 lin)
{
    const float3 y = pow(saturate(lin * (80.0 / 10000.0)), 0.1593017578);
    return pow((0.8359375 + 18.8515625 * y) / (1.0 + 18.6875 * y), 78.84375);
}
float3 pq_decode(float3 e)
{
    const float3 p = pow(saturate(e), 1.0 / 78.84375);
    return pow(max(p - 0.8359375, 0.0) / max(18.8515625 - 18.6875 * p, 1e-6), 1.0 / 0.1593017578) * (10000.0 / 80.0);
}

#if PASS == 1 // ---------------- prep: dilate B's motion by nearest depth ----------------
[numthreads(8, 8, 1)] void main(uint3 id : SV_DispatchThreadID)
{
    const int2 o = int2(id.xy);
    if (o.x >= int(rsz.x) || o.y >= int(rsz.y))
        return;
    float bd = -1.0;
    float2 bm = float2(0.0, 0.0);
    for (int dy = -1; dy <= 1; ++dy)
        for (int dx = -1; dx <= 1; ++dx)
        {
            const int2 q = o + int2(dx, dy);
            const float d = rzB(q);
            if (d > bd)
            {
                bd = d;
                bm = mB(q);
            }
        }
    // An object's edge texels carry a mix of its motion and the background's; they scattered half-way into the gap
    // beside it as a streak in the object's color. Where something clearly farther is within 2 texels, take, of the
    // texels about as near as the nearest, the one whose motion differs most from that farther thing's.
    if (bd > 0.0 && (flags & F_NOEDGE) == 0u)
    {
        const int2 DIRS[8] = { int2(1, 0), int2(1, 1), int2(0, 1), int2(-1, 1), int2(-1, 0), int2(-1, -1), int2(0, -1), int2(1, -1) };
        float2 ms[17];
        float ds[17];
        float fd = 1e30;
        float2 fm = float2(0.0, 0.0);
        for (int i = 0; i < 17; ++i)
        {
            const int2 q = o + (i == 0 ? int2(0, 0) : DIRS[(i - 1) & 7] * (1 + ((i - 1) >> 3)));
            ms[i] = mB(q);
            ds[i] = rzB(q);
            if (i > 0 && max(ds[i], 0.0) < fd)
            {
                fd = max(ds[i], 0.0);
                fm = ms[i];
            }
        }
        const float zn = meters(bd), zf = meters(fd);
        if (zf > zn * 1.2 + 0.1)
        {
            float best = -1.0;
            for (int j = 0; j < 17; ++j)
                if (ds[j] > bd * 0.9)
                {
                    const float e = length(ms[j] - fm);
                    if (e > best)
                    {
                        best = e;
                        bm = ms[j];
                    }
                }
        }
    }
    dil[o] = float4(bm, max(bd, 0.0), 1.0);
}
#elif PASS == 0 // ---------------- clear: keys and level 0 ----------------
[numthreads(8, 8, 1)] void main(uint3 id : SV_DispatchThreadID)
{
    const int2 o = int2(id.xy);
    if (o.x >= int(rsz.x) || o.y >= int(rsz.y))
        return;
    keys[uint(o.y) * rsz.x + uint(o.x)] = 0u;
    lvl[0][o] = float4(0.0, 0.0, 0.0, 0.0);
}
#elif PASS == 2 || PASS == 3 // ---------------- scatter: B's texels to their place at time t ----------------
uint key_of(float4 v)
{
    if (v.z <= 0.0)
        return 1u; // the sky (depth 0) still counts
    const int q = max(int(floor((log2(v.z) + 40.0) * 3.8018)), 0); // 1 / log2(1.2)
    return ((uint(q) << 8) | uint(255 - min(int(length(v.xy)), 255))) + 1u;
}
void splat(float2 pos, uint key, float4 v)
{
    const int2 f = int2(floor(pos));
    for (int j = 0; j < 4; ++j)
    {
        const int2 q = f + int2(j & 1, j >> 1);
        if (q.x < 0 || q.y < 0 || q.x >= int(rsz.x) || q.y >= int(rsz.y))
            continue;
        const uint i = uint(q.y) * rsz.x + uint(q.x);
#if PASS == 2
        uint was;
        InterlockedMax(keys[i], key, was);
#else
        if (keys[i] == key)
            lvl[0][q] = v;
#endif
    }
}
[numthreads(8, 8, 1)] void main(uint3 id : SV_DispatchThreadID)
{
    const int2 o = int2(id.xy);
    if (o.x >= int(rsz.x) || o.y >= int(rsz.y))
        return;
    // Scatter A's texels that exit the screen border before B so passing poles/posts
    // remain visible at time t instead of vanishing across generated frames.
    if ((flags & F_NOLEFT) == 0u)
    {
        const int2 a = int2((float2(o) + 0.5) * float2(rszA) / float2(rsz));
        const float2 am = mA(a) * float2(rsz) / float2(rszA), gone = float2(o) - am, now = float2(o) - t * am;
        const float az = rzA(a);
        if (az > 0.0 && (any(gone < 0.0) || any(gone >= float2(rsz))) && all(now >= 0.0) && all(now < float2(rsz))
            && meters(rzB(int2(now))) > meters(az) * 1.2 + 0.1)
        {
            bool still = false;
            for (int k = 0; k <= 8 && !still; ++k)
            {
                const float2 q = float2(o) - am * (float(k) / 8.0);
                if (any(q < 0.0) || any(q >= float2(rsz)))
                    break;
                const float zq = meters(rzB(int2(q)));
                still = zq < meters(az) * 1.2 + 0.1 && meters(az) < zq * 1.2 + 0.1;
            }
            const float4 left = float4(am, az, 2.0 - t);
            if (!still)
                splat(now, key_of(left), left);
        }
    }
    const float4 v = dil[o];
    if (v.w < 0.5)
        return;
    const float back = back_to_A(float2(o), v.xy, v.z);
    splat(float2(o) + back * v.xy, key_of(v), float4(v.xy, v.z, 1.0 + back));
}
#elif PASS == 4 // ---------------- pyramid down: each cell = its farthest valid child ----------------
[numthreads(8, 8, 1)] void main(uint3 id : SV_DispatchThreadID)
{
    uint sw, sh, dw, dh;
    lvl[level].GetDimensions(sw, sh);
    lvl[level + 1].GetDimensions(dw, dh);
    const int2 o = int2(id.xy);
    if (o.x >= int(dw) || o.y >= int(dh))
        return;
    float4 best = float4(0.0, 0.0, 0.0, 0.0);
    float bd = 1e30;
    for (int j = 0; j < 4; ++j)
    {
        const int2 q = o * 2 + int2(j & 1, j >> 1);
        if (q.x >= int(sw) || q.y >= int(sh))
            continue;
        const float4 v = lvl[level][q];
        if (v.w > 0.5 && v.z < bd)
        {
            bd = v.z;
            best = v;
        }
    }
    lvl[level + 1][o] = best;
}
#elif PASS == 5 // ---------------- pyramid up: a hole takes its parent ----------------
[numthreads(8, 8, 1)] void main(uint3 id : SV_DispatchThreadID)
{
    uint fw, fh, pw, ph;
    lvl[level].GetDimensions(fw, fh);
    lvl[level + 1].GetDimensions(pw, ph);
    const int2 o = int2(id.xy);
    if (o.x >= int(fw) || o.y >= int(fh))
        return;
    if (lvl[level][o].w > 0.5)
        return;
    const float4 p = lvl[level + 1][min(o / 2, int2(pw, ph) - 1)];
    if (p.w > 0.5)
        lvl[level][o] = p;
}
#elif PASS == 6 // ---------------- resolve: the generated frame at time t ----------------
// Colors are worked on in "8-bit units", 0..255 of a display encoding (as stored for the title's 8-bit pictures, PQ
// for a linear HDR one), so every threshold means what it meant on the PS5.
float4 enc(float4 c)
{
    if ((flags & F_HDR) != 0u)
        return float4(pq_encode(c.rgb) * 255.0, c.a);
    if ((flags & F_PQ) != 0u)
        return float4(saturate(c.rgb) * 255.0, c.a * 255.0);
    return c * 255.0;
}
float4 fetch(Texture2D<float4> s, int2 q) { return enc(s.Load(int3(clamp(q, int2(0, 0), int2(osz) - 1), 0))); }
float4 bilinear(Texture2D<float4> s, float2 q) { return enc(s.SampleLevel(linearClamp, q / float2(osz), 0.0)); }
float3 lp5(Texture2D<float4> s, float2 q)
{
    const int2 c = int2(q);
    float3 a = float3(0.0, 0.0, 0.0);
    for (int k = 0; k < 5; ++k)
    {
        const int2 off = k == 0 ? int2(0, 0) : int2((k & 1) != 0 ? 8 : -8, k > 2 ? 8 : -8);
        a += fetch(s, c + off).rgb;
    }
    return a / 5.0;
}
float4 out_of(float3 c, float a)
{
    if ((flags & F_HDR) != 0u)
        return float4(pq_decode(c / 255.0), a);
    return float4(saturate(c / 255.0), saturate(a / 255.0));
}
// is a texel next to this one clearly nearer than zP? (a background sample taken right beside something nearer
// carries its color: soft edges)
bool near_edge(bool inA_, int2 q, float zP)
{
    for (int k = 0; k < 4; ++k)
    {
        const int2 n = q + (k == 0 ? int2(1, 0) : k == 1 ? int2(-1, 0) : k == 2 ? int2(0, 1) : int2(0, -1));
        if (meters(inA_ ? rzA(n) : rzB(n)) < zP * 0.8 - 0.1)
            return true;
    }
    return false;
}
[numthreads(8, 8, 1)] void main(uint3 id : SV_DispatchThreadID)
{
    const int2 p = int2(id.xy);
    if (p.x >= int(osz.x) || p.y >= int(osz.y))
        return;
    if ((flags & F_SHOW_B) != 0u)
    {
        outImg[p] = frameB.Load(int3(p, 0));
        return;
    }
    const float2 sc = float2(osz) / float2(rsz);
    const float2 scA = float2(osz) / float2(rszA);
    const int2 r = clamp(int2(float2(p) / sc), int2(0, 0), int2(rsz) - 1);
    float4 v = lvl[0][r];
    // no motion found at any pyramid level (a band wider than the coarsest cell where the scene enters the frame while
    // turning): B's own motion here
    if (v.w < 0.5)
        v = float4(mB(r), rzB(r), 2.0 - t);
    const bool hole = keys[uint(r.y) * rsz.x + uint(r.x)] == 0u;
    // Clip out-of-frame motion vectors to the exact screen border (0..rlim).
    bool offB = false;
    if (hole && (flags & F_NOCORE) == 0u)
    {
        float2 M = v.xy;
        const float2 pr = (float2(p) + 0.5) / sc, rlim = float2(rsz);
        for (int it = 0; it < 4 && !offB; ++it)
        {
            const float2 d = (1.0 - t) * M;
            float2 q = pr - d;
            const bool out_ = !(all(q >= float2(0.0, 0.0)) && all(q < rlim));
            if (out_)
            {
                float s = 1.0;
                if (q.x < 0.0)
                    s = min(s, pr.x / max(d.x, 1e-3));
                if (q.x > rlim.x)
                    s = min(s, (pr.x - rlim.x) / min(d.x, -1e-3));
                if (q.y < 0.0)
                    s = min(s, pr.y / max(d.y, 1e-3));
                if (q.y > rlim.y)
                    s = min(s, (pr.y - rlim.y) / min(d.y, -1e-3));
                q = pr - max(s, 0.0) * d;
            }
            const int2 iq = clamp(int2(q), int2(0, 0), int2(rsz) - 1);
            const float2 n = mB(iq);
            if (out_ && length(n - M) < 0.25 * length(M) + 2.0)
            {
                offB = true;
                v = float4(n, rzB(iq), 1.0 + back_to_A(float2(iq), n, rzB(iq)));
            }
            M = n;
        }
    }
    // A gap (nothing of B lands here: it was hidden in B, so it is background). The pyramid's fill often hands it the
    // motion of the object that left, a block-shaped ghost beside the character on camera turns. Candidates: that fill,
    // then A's own motion followed to this place; a candidate is valid when A, where it lands, moves the way it
    // assumes; of the valid ones the farthest wins.
    if (hole && !offB && (flags & F_NOGAP) == 0u)
    {
        float2 cm = v.xy;
        float3 best = v.xyz, near_ = v.xyz;
        float best_z = -1.0, near_r = 1e30;
        for (int it = 0; it < 5; ++it)
        {
            const float2 q = ((float2(p) + 0.5) / sc + t * cm) * (sc / scA);
            const bool in_ = all(q >= float2(0.0, 0.0)) && all(q < float2(rszA));
            const int2 iq = clamp(int2(q), int2(0, 0), int2(rszA) - 1);
            const float2 am = mA(iq);
            const float ad = rzA(iq);
            const float rr = length(am - cm);
            if (in_ && rr < near_r)
            {
                near_r = rr;
                near_ = float3(cm, ad);
            }
            if (in_ && rr < max(2.0, 0.25 * length(cm)) && meters(ad) > best_z)
            {
                best_z = meters(ad);
                best = float3(cm, ad);
            }
            cm = am;
        }
        v = float4(best_z >= 0.0 ? best : near_, 2.0 - t);
    }
    const float2 m = v.xy * sc;
    const float2 c = float2(p) + 0.5;
    const float to_B = (flags & F_NODEPTH) != 0u ? 1.0 - t : saturate(v.w - 1.0);
    const float2 qA = c + (1.0 - to_B) * m;
    const float2 qB = c - to_B * m;
    const float4 cA = bilinear(frameA, qA);
    const float4 cB = bilinear(frameB, qB);
    const float2 lim = float2(osz);
    const bool inA = all(qA >= float2(0.0, 0.0)) && all(qA < lim);
    const bool inB = all(qB >= float2(0.0, 0.0)) && all(qB < lim);
    bool visA = inA;
    float softA = 1.0; // A's share, lowered step by step as A's own motion disagrees (a hard switch showed as outlines)
    float2 mA_land = float2(1e4, 1e4); // A's own motion where the A sample lands (unknown: huge)
    const bool visB0 = !hole && inB;
    if (visA)
    {
        // is the point hidden in A by something nearer, or did A show something much farther there?
        const int2 ra = clamp(int2(qA / scA), int2(0, 0), int2(rszA) - 1);
        mA_land = mA(ra);
        const float zA = meters(rzA(ra)), zP = meters(v.z);
        // the far limit grows with the motion: a road rushing at the camera is 2-3 m farther in A than in B
        const float far_k = (flags & F_NOCORE) == 0u ? length(m) / 150.0 : 0.0;
        visA = zA > zP * 0.97 - 0.05 && zA < zP * (1.3 + far_k) + 1.0;
        // a car's bumper and the road under it are almost equally far: compare A's own motion there too
        if (visA && visB0)
        {
            const float lim_m = max(4.0, 0.6 * length(v.xy));
            softA = 1.0 - saturate((length(mA_land - v.xy) - lim_m) / (0.5 * lim_m));
        }
    }
    const float dA0 = rzA(int2(float2(p) / scA));
    bool visB = visB0;
    // the character's outline as a hairline in the sky on both sides on camera turns: one sample lands right beside
    // the character in its frame and carries the soft edge; the other frame has a clean sample: use that one alone
    if (visA && visB && (flags & F_NOFRINGE) == 0u)
    {
        const float zE = meters(v.z);
        const bool eA = near_edge(true, int2(qA / scA), zE);
        const bool eB = near_edge(false, int2(qB / sc), zE);
        if (eA && !eB)
            visA = false;
        else if (eB && !eA)
            visB = false;
    }
    // near the edge of the frame a sample fades out, so the line where one frame stops having the scene does not show
    const float few = (flags & F_NOCORE) == 0u ? 200.0 : 48.0;
    const float fA = saturate(min(min(qA.x, lim.x - qA.x), min(qA.y, lim.y - qA.y)) / few);
    const float fB = saturate(min(min(qB.x, lim.x - qB.x), min(qB.y, lim.y - qB.y)) / few);
    const float4 a0 = fetch(frameA, p), b0 = fetch(frameB, p);
    const float3 a0rgb = a0.rgb, b0rgb = b0.rgb;
    const bool clean_resolve = (flags & F_NOCLEAN_RESOLVE) == 0u;
    // Fix 1: out-of-bounds brown foliage fallback before generic zero-weight fallback.
    if (clean_resolve && hole && !inA && !inB)
    {
        const float4 oob = a0 * (1.0 - t) + b0 * t;
        outImg[p] = out_of(oob.rgb, b0.a);
        return;
    }
    const float shA = visA ? (1.0 - t) * softA * max(fA, 0.02) : 0.0;
    const float shB = visB ? t * max(fB, 0.02) : 0.0;
    // neither usable: if only one of the two samples is inside the frame, take that one
    const float wNone = inA != inB ? (inA ? 1.0 : 0.0) : 1.0 - t;
    const float wA = (shA + shB) > 0.0 ? shA / (shA + shB) : wNone;
    float4 o = cA * wA + cB * (1.0 - wA);
    const float3 dd = abs(a0rgb - b0rgb);
    const float du = max(dd.r, max(dd.g, dd.b));

    // Fix 2 & Fix 3: MVFG clean resolve passes (A-only outlier, pillar 8-dir, rear-window, palm-frond 4-tap).
    if (clean_resolve)
    {
        const int2 rbq = clamp(int2(qB / sc), int2(0, 0), int2(rsz) - 1);
        const int2 raq = clamp(int2(qA / scA), int2(0, 0), int2(rszA) - 1);
        const float fillZ = meters(v.z);
        const float zA_land = meters(rzA(raq));
        const float zQB = meters(rzB(rbq));
        const float fillMotionPx = length(m);
        // (2a) A-only outlier envelope
        if (hole && visA && inB && fillMotionPx > 4.0
            && abs(zA_land - fillZ) <= 0.06 * fillZ
            && zQB < 0.90 * fillZ
            && length((mA_land - v.xy) * scA) > 4.0
            && length((mB(rbq) - v.xy) * sc) > 8.0)
        {
            const float3 envMin = min(a0rgb, min(b0rgb, cB.rgb));
            const float3 envMax = max(a0rgb, max(b0rgb, cB.rgb));
            const float3 sp3 = envMax - envMin;
            const float span = max(sp3.r, max(sp3.g, sp3.b));
            const float3 ex3 = max(cA.rgb - envMax, envMin - cA.rgb);
            const float excess = max(ex3.r, max(ex3.g, ex3.b));
            if (excess > max(40.0, 2.0 * span))
                o = a0 * (1.0 - t) + b0 * t;
        }
        // (2b) Stationary pillar 8-direction search
        if (hole && visA && !visB && inB && fillMotionPx < 3.0
            && du > 32.0 && abs(zA_land - fillZ) <= 0.05 * fillZ && zQB > 1.12 * fillZ)
        {
            static const int2 dirs8[8] = {
                int2(1, 0), int2(-1, 0), int2(0, 1), int2(0, -1),
                int2(1, 1), int2(-1, 1), int2(1, -1), int2(-1, -1)
            };
            bool foundPillar = false;
            for (int radStep = 0; radStep < 2 && !foundPillar; ++radStep)
            {
                const int rad = radStep == 0 ? 4 : 8;
                for (int d = 0; d < 8; ++d)
                {
                    const int2 cand = clamp(rbq + dirs8[d] * rad, int2(0, 0), int2(rsz) - 1);
                    const float zCand = meters(rzB(cand));
                    if (abs(zCand - zA_land) <= 0.05 * zA_land)
                    {
                        const float2 cm = mB(cand);
                        if (length(cm * sc) >= 4.0)
                        {
                            const float2 qLand = c + t * (cm * sc);
                            const int2 rLand = clamp(int2(qLand / scA), int2(0, 0), int2(rszA) - 1);
                            const float zLand = meters(rzA(rLand));
                            const float3 cLand = bilinear(frameA, qLand).rgb;
                            const float3 dc = abs(cLand - cA.rgb);
                            if (abs(zLand - zA_land) <= 0.05 * zA_land
                                && length((mA(rLand) - cm) * scA) <= 2.0
                                && max(dc.r, max(dc.g, dc.b)) <= 16.0)
                            {
                                const float2 pA2 = c + t * (cm * sc);
                                const float2 pB2 = c - (1.0 - t) * (cm * sc);
                                const float zA2 = meters(rzA(clamp(int2(pA2 / scA), int2(0, 0), int2(rszA) - 1)));
                                const float zB2 = meters(rzB(clamp(int2(pB2 / sc), int2(0, 0), int2(rsz) - 1)));
                                if (zA2 > 1.08 * zA_land && zB2 > 1.08 * zA_land)
                                {
                                    o = cB;
                                    foundPillar = true;
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }
        // (2c) Rear-window non-hole B-only local search
        const float zA0m = meters(dA0), zB0m = meters(rzB(r));
        if (!hole && !visA && visB && fillMotionPx > 16.0
            && zA_land < 0.75 * fillZ
            && length(mA_land * scA) < 0.20 * fillMotionPx
            && abs(zA0m - zB0m) <= 0.15 * max(zA0m, zB0m))
        {
            static const float steps3[3] = { 6.0, 3.0, 1.0 };
            static const int2 dirs8r[8] = {
                int2(1, 0), int2(-1, 0), int2(0, 1), int2(0, -1),
                int2(1, 1), int2(-1, 1), int2(1, -1), int2(-1, -1)
            };
            const float3 bgDiff = abs(cA.rgb - cB.rgb);
            const float bgErr = max(bgDiff.r, max(bgDiff.g, bgDiff.b));
            float bestErr = 1e9;
            float4 bestLoc = o;
            for (int si = 0; si < 3; ++si)
            {
                const float st = steps3[si];
                for (int d = 0; d < 8; ++d)
                {
                    const float2 off = float2(dirs8r[d]) * st;
                    const float4 lA = bilinear(frameA, c + off);
                    const float4 lB = bilinear(frameB, c + off);
                    const float3 df = abs(lA.rgb - lB.rgb);
                    const float err = max(df.r, max(df.g, df.b));
                    if (err < bestErr)
                    {
                        bestErr = err;
                        bestLoc = lA * (1.0 - t) + lB * t;
                    }
                }
            }
            if (bestErr < 10.0 && bestErr + 8.0 < bgErr)
                o = bestLoc;
        }
        // (3) Thin palm-frond 4-tap bilinear depth check
        if (hole && visA && !visB && fillMotionPx < 4.0 && fillZ > 100.0 && zQB > 100.0)
        {
            const float2 fApos = qA / scA - 0.5;
            const int2 baseTap = int2(floor(fApos));
            float bestLeafZ = 1e9;
            int2 bestTap = baseTap;
            for (int ty = 0; ty <= 1; ++ty)
            {
                for (int tx = 0; tx <= 1; ++tx)
                {
                    const int2 tp = clamp(baseTap + int2(tx, ty), int2(0, 0), int2(rszA) - 1);
                    const float tz = meters(rzA(tp));
                    if (tz < bestLeafZ)
                    {
                        bestLeafZ = tz;
                        bestTap = tp;
                    }
                }
            }
            if (bestLeafZ < 80.0)
            {
                const float2 leafMot = mA(bestTap);
                if (length((mA_land - v.xy) * scA) < 3.0 && length((leafMot - mA_land) * scA) > 8.0)
                {
                    const float2 pAs = c + t * (leafMot * scA);
                    const float2 pBs = c - (1.0 - t) * (leafMot * scA);
                    if (all(pAs >= float2(0.0, 0.0)) && all(pAs < lim)
                        && all(pBs >= float2(0.0, 0.0)) && all(pBs < lim))
                    {
                        const float zAs = meters(rzA(clamp(int2(pAs / scA), int2(0, 0), int2(rszA) - 1)));
                        const float zBs = meters(rzB(clamp(int2(pBs / sc), int2(0, 0), int2(rsz) - 1)));
                        if (zAs > 100.0 && zBs > 100.0)
                        {
                            const float4 skyA = bilinear(frameA, pAs);
                            const float4 skyB = bilinear(frameB, pBs);
                            const float3 sd = abs(skyA.rgb - skyB.rgb);
                            if (max(sd.r, max(sd.g, sd.b)) <= 32.0)
                            {
                                const float3 sMin = min(skyA.rgb, skyB.rgb), sMax = max(skyA.rgb, skyB.rgb);
                                const float3 outEnv = max(cA.rgb - sMax, sMin - cA.rgb);
                                if (max(outEnv.r, max(outEnv.g, outEnv.b)) > 24.0)
                                    o = skyA * (1.0 - t) + skyB * t;
                            }
                        }
                    }
                }
            }
        }
    }
    // Shading that stays in place on screen while the ground under it moves (the car's shadow, its contact strip): the
    // title's motion is the ground's, so the warp carries lit road into the shadow and the dark strip down the road.
    // Where only one frame gives the sample, or the two disagree, and the same place is about equally bright in both
    // real frames, take that place itself.
    if ((flags & F_NOSHADE) == 0u)
    {
        bool want = false;
        float kdis = 1.0;
        if (visA && visB && wA > 0.05 && wA < 0.95 && (flags & (F_NOCORE | F_NOBOTH)) == 0u)
        {
            const float3 dw3 = abs(cA.rgb - cB.rgb);
            kdis = saturate((max(dw3.r, max(dw3.g, dw3.b)) - 10.0) / 10.0);
            if (min(fA, fB) < 1.0)
                kdis = max(kdis, saturate((abs(wA - 0.5) * 2.0 - 0.1) / 0.8));
            want = kdis > 0.0;
        }
        else if (wA <= 0.05 && !hole && inA && inB)
            want = length(mA_land) * sc.x < 16.0;
        else if (wA >= 0.95 && hole && inA)
        {
            want = !inB;
            if (inB)
            {
                const float2 mBq = mB(int2(qB / sc));
                want = length(mBq - v.xy) < 0.35 * length(v.xy) + 2.0;
                // B moves faster there than the guess: followed with B's own motion, this place is past the frame edge
                if (!want && (flags & F_NOCORE) == 0u)
                {
                    const float2 u = c - (1.0 - t) * mBq * sc;
                    want = !(all(u >= float2(0.0, 0.0)) && all(u < lim));
                }
            }
        }
        if (want)
        {
            const float3 A0 = lp5(frameA, float2(p)), B0 = lp5(frameB, float2(p));
            const float3 d0 = abs(A0 - B0);
            const float3 off = max(A0 * (1.0 - t) + B0 * t - o.rgb, 0.0);
            const float even = !offB || (flags & F_NOLOOSE) != 0u ? 6.0 : max(6.0, 0.2 * max(off.r, max(off.g, off.b)));
            const float kst = kdis * (1.0 - saturate((max(d0.r, max(d0.g, d0.b)) - even) / even));
            if (kst > 0.0 && (flags & F_NOCORE) == 0u)
                o.rgb = lerp(o.rgb, a0.rgb * (1.0 - t) + b0.rgb * t, kst);
            else if (kst > 0.0)
            {
                const float3 Aw = lp5(frameA, qA), Bw = lp5(frameB, qB);
                o.rgb = clamp(o.rgb + kst * ((A0 * (1.0 - t) + B0 * t) - (Aw * wA + Bw * (1.0 - wA))), 0.0, 255.0);
            }
        }
        // Fix 4: Detached bumper shadows (brightGap + darkRim smooth confidence ramp).
        if (clean_resolve)
        {
            const float groundZ = meters(dA0);
            const float fillZ4 = meters(v.z);
            const bool brightGap = hole && visA && !visB && (fillZ4 < 0.98 * groundZ);
            const bool darkRim = !hole && !visA && visB && (fillZ4 > 1.02 * groundZ);
            const bool inBounds4 = inB && (!brightGap || inA);
            const float2 rszF = float2(rsz);
            const float2 localMotA = mA(clamp(int2(float2(p) / scA), int2(0, 0), int2(rszA) - 1));
            const float2 localMotB = mB(r);
            const float fillMotGrid = length(v.xy);
            if ((brightGap || darkRim) && inBounds4 && groundZ < 12.0
                && abs(groundZ - meters(rzB(r))) <= 0.015 * groundZ
                && length(localMotA) > 0.5 * fillMotGrid && length(localMotB) > 0.5 * fillMotGrid
                && length(m / float2(osz)) > 0.035)
            {
                const float3 reference = a0.rgb * (1.0 - t) + b0.rgb * t;
                const float sgn = brightGap ? 1.0 : -1.0;
                const float3 c3 = sgn * (o.rgb - reference);
                const float contrast = min(c3.r, min(c3.g, c3.b));
                const float3 e3 = sgn * (o.rgb - reference);
                const float evidence = min(e3.r, min(e3.g, e3.b)) - du;
                const float maxRatio = brightGap ? 0.45 : 0.55;
                if (contrast > 24.0 && (du / contrast) < maxRatio)
                {
                    const float2 p1uv = clamp((qB / sc) / rszF - float2(0.0, 1.0 / 16.0), 0.0, 1.0);
                    const float2 p2uv = clamp(((2.0 * qB - float2(p)) / sc) / rszF - float2(0.0, 1.0 / 12.0), 0.0, 1.0);
                    const float sp1 = length(mB(int2(p1uv * (rszF - 1.0))));
                    const float sp2 = length(mB(int2(p2uv * (rszF - 1.0))));
                    const float relMot = min(sp1, sp2) / max(fillMotGrid, 1e-5);
                    float strength = saturate((evidence - 14.0) / 22.0);
                    if (darkRim)
                    {
                        const float colorErr = du / contrast;
                        const float centerConf = (1.0 - smoothstep(0.12, 0.32, colorErr))
                                               * (1.0 - smoothstep(0.12, 0.18, relMot));
                        strength = max(strength, centerConf * smoothstep(-6.0, 15.0, evidence));
                        const float agree = smoothstep(8.0, 25.0, evidence)
                                          * (1.0 - smoothstep(0.30, 0.55, colorErr));
                        const float limit = lerp(0.18, 0.34, agree);
                        strength *= (1.0 - smoothstep(limit, limit + 0.04, relMot))
                                  * (1.0 - smoothstep(0.45, 0.55, colorErr));
                    }
                    else if (relMot >= 0.18)
                    {
                        strength = 0.0;
                    }
                    o.rgb = lerp(o.rgb, reference, strength);
                }
            }
        }
    }
    // B's part is past the frame edge and A, where the sample lands, shows something that stands still on screen (the
    // car): neither frame has this place, so the same place in both
    if (offB && inA && length(mA_land) * sc.x < 24.0 && length(mA_land - v.xy) > 0.6 * length(v.xy))
        o = a0 * (1.0 - t) + b0 * t;
    // a thin near thing (a pole, a wire) passing between its places in A and B: both frames show the far background
    const float z0 = min(meters(dA0), meters(rzB(r)));
    const bool left = (flags & F_NOLEFT) == 0u && !hole && !inB && meters(v.z) * 1.2 + 0.1 < meters(rzB(r));
    const bool thin = visA && (left || (visB && z0 > 15.0 && meters(v.z) < z0 * 0.9));
    // text that is not in the title's interface plane (subtitles): the place and at least three of its four neighbors
    // 2 px away unchanged between A and B
    bool text_here = false;
    if (du < 2.5 && length(m) > 2.0 && !thin)
    {
        int ns = 0;
        for (int k = 0; k < 4; ++k)
        {
            const int2 n = p + (k == 0 ? int2(2, 0) : k == 1 ? int2(-2, 0) : k == 2 ? int2(0, 2) : int2(0, -2));
            const float3 dn = abs(fetch(frameA, n).rgb - fetch(frameB, n).rgb);
            ns += max(dn.r, max(dn.g, dn.b)) < 2.5 ? 1 : 0;
        }
        text_here = ns >= 3;
    }
    if (text_here)
        o = (a0 + b0) * 0.5;
    // overlays the vectors do not describe: both warped samples valid but clearly disagreeing while the same place
    // barely changed -> the same place
    else if (visA && visB && !thin)
    {
        const float3 dwv = abs(cA.rgb - cB.rgb);
        const float dw = max(dwv.r, max(dwv.g, dwv.b));
        if (du < 0.25 * dw && du < 24.0 && dw > 48.0)
            o = a0 * (1.0 - t) + b0 * t;
    }
    outImg[p] = out_of(o.rgb, b0.a);
}
#elif PASS == 7 // ---------------- interface: the title's interface over a generated frame ----------------
// (crate::mvfg::interface) frameA the title's picture, frameB the same without its interface (crate::hudless): the
// generated frame was made from pictures without it, so where the two differ the interface is put back from the
// picture, unmoved, in proportion to the difference (its edges and translucent parts partly).
[numthreads(8, 8, 1)] void main(uint3 id : SV_DispatchThreadID)
{
    const int2 p = int2(id.xy);
    if (p.x >= int(osz.x) || p.y >= int(osz.y))
        return;
    const float4 shown = frameA.Load(int3(p, 0));
    const float3 bare = frameB.Load(int3(p, 0)).rgb;
    const bool is_hdr = (flags & F_HDR) != 0u;
    const bool is_pq = (flags & F_PQ) != 0u;
    const float3 s_lin = is_pq ? pq_decode(shown.rgb) : shown.rgb;
    const float3 b_lin = is_pq ? pq_decode(bare) : bare;
    const float3 d = abs(s_lin - b_lin);
    float w = max(d.r, max(d.g, d.b));
    if (is_hdr || is_pq)
        w /= max(1.0, max(max(s_lin.r, max(s_lin.g, s_lin.b)), max(b_lin.r, max(b_lin.g, b_lin.b))));
    w = saturate(w * 64.0);
    if (w > 0.0)
    {
        if (is_pq)
        {
            const float4 gen = outImg[p];
            const float3 g_lin = pq_decode(gen.rgb);
            outImg[p] = float4(pq_encode(lerp(g_lin, s_lin, w)), lerp(gen.a, shown.a, w));
        }
        else
            outImg[p] = lerp(outImg[p], shown, w);
    }
}
#endif
