// calm.hlsl: the pass `crate::calm` records after DLSS super resolution. A light smaller than a pixel of the render
// size is hit by some of the jitter's positions and missed by others, and DLSS shows that as a light that jumps in
// the rhythm of the pattern. A pixel that keeps jumping about its own mean is taken towards that mean; one that
// changes once, slowly, or together with its surroundings is left as DLSS made it, bit for bit.
//
// The history holds, for each output pixel, its slow mean (rgb, encoded) and in alpha the sign of its last jump
// times 1 + the count of its turns: +1 for a jump against the last one, -1 where the surroundings jumped along, and
// fading over the frames. The numbers were found on films of a still camera at night.

cbuffer Constants : register(b0)
{
    uint2 size;    // the output, in pixels
    uint2 grid;    // the part of the motion vectors in use, in pixels
    float2 to_uv;  // a motion vector to a step in UV towards the frame before
    uint flags;
};

static const uint FOLLOWS = 1; // the history holds the frame before
static const uint LINEAR = 2;  // linear HDR output: not held to 1
static const uint SHOW = 4;    // what is acted on is painted

static const float RATE = 0.03;         // the mean's step a frame on a still pixel
static const float RATE_MOVING = 0.15;  // and at one pixel of motion a frame
static const float FADE = 0.985;        // of the count, a frame
static const float FROM = 2.0;          // the count the calming starts at
static const float FULL = 3.5;          // and is whole at
static const float SHARE = 0.03;        // a jump: this share of the mean ...
static const float LEAST = 0.012;       // ... and this much more
static const float WIDE = 0.7;          // the surroundings' mean jump over the pixel's, from which it is no tiny light
static const float MOVING = 1.5;        // pixels of motion a frame from which the calming fades
static const float GONE = 4.0;          // and is gone at

Texture2D<float4> picture : register(t0);
Texture2D<float4> earlier : register(t1);
Texture2D<float4> motion : register(t2);
RWTexture2D<float4> output : register(u0);
RWTexture2D<float4> later : register(u1);
SamplerState clamped : register(s0);

float largest(float3 v) { return max(v.x, max(v.y, v.z)); }
float bright(float3 e) { return dot(e, float3(0.2126, 0.7152, 0.0722)); }

// sqrt(c / (1 + max(c))) and back: near what the eye is shown, so a jump weighs in it as it looks.
float3 encode(float3 c)
{
    c = clamp(c, 0.0, 65504.0); // (a value that is no number becomes 0)
    return sqrt(c / (1.0 + largest(c)));
}
float3 decode(float3 e)
{
    e = max(e, 0.0) * max(e, 0.0);
    return e / max(1.0 - largest(e), 1.0 / 65504.0);
}

// The mean at `uv` by a Catmull-Rom filter in five bilinear reads: a moving picture's mean stays sharp.
float3 mean_at(float2 uv)
{
    const float2 at = uv * float2(size), centre = floor(at - 0.5) + 0.5, f = at - centre, texel = 1.0 / float2(size);
    const float2 w0 = f * (-0.5 + f * (1.0 - 0.5 * f)), w1 = 1.0 + f * f * (-2.5 + 1.5 * f);
    const float2 w2 = f * (0.5 + f * (2.0 - 1.5 * f)), w3 = f * f * (-0.5 + 0.5 * f), mid = w1 + w2;
    const float2 a = (centre - 1.0) * texel, b = (centre + w2 / mid) * texel, c = (centre + 2.0) * texel;
    float4 sum = float4(earlier.SampleLevel(clamped, b, 0).rgb, 1.0) * (mid.x * mid.y);
    sum += float4(earlier.SampleLevel(clamped, float2(b.x, a.y), 0).rgb, 1.0) * (mid.x * w0.y);
    sum += float4(earlier.SampleLevel(clamped, float2(a.x, b.y), 0).rgb, 1.0) * (w0.x * mid.y);
    sum += float4(earlier.SampleLevel(clamped, float2(c.x, b.y), 0).rgb, 1.0) * (w3.x * mid.y);
    sum += float4(earlier.SampleLevel(clamped, float2(b.x, c.y), 0).rgb, 1.0) * (mid.x * w3.y);
    return saturate(sum.rgb / sum.a);
}

[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID)
{
    const int2 p = int2(id.xy);
    if (any(id.xy >= size))
        return;
    const float4 colour = picture.Load(int3(p, 0));
    const float3 now = encode(colour.rgb);

    float3 mean = now;
    float turns = 0.0, last_sign = 0.0, weight = 0.0;
    if ((flags & FOLLOWS) != 0)
    {
        const float2 uv = (float2(p) + 0.5) / float2(size);
        const int2 g = min(int2(uv * float2(grid)), int2(grid) - 1);
        const float2 step_uv = motion.Load(int3(g, 0)).xy * to_uv, before = uv + step_uv;
        const float moved = length(step_uv * float2(size));
        // (A vector that is no number fails the test, and the pixel starts again.)
        if (all(before > 0.0) && all(before < 1.0) && moved < 1e6)
        {
            const int2 q = min(int2(before * float2(size)), int2(size) - 1);
            const float4 kept = earlier.Load(int3(q, 0));
            mean = moved < 0.05 ? kept.rgb : mean_at(before);
            last_sign = sign(kept.a);
            turns = max(abs(kept.a) - 1.0, 0.0) * FADE;

            const float held = bright(mean), jump = bright(now) - held;
            if (abs(jump) > SHARE * held + LEAST)
            {
                const float s = sign(jump);
                const bool turned = last_sign != 0.0 && s != last_sign;
                last_sign = s;
                float narrow = 1.0;
                if (turned || turns > FROM)
                {
                    float around = 0.0;
                    [loop] for (int dy = -3; dy <= 3; dy++)
                    {
                        [loop] for (int dx = -3; dx <= 3; dx++)
                        {
                            const int2 o = int2(dx, dy);
                            const int2 a = clamp(p + o, int2(0, 0), int2(size) - 1), b = clamp(q + o, int2(0, 0), int2(size) - 1);
                            around += bright(encode(picture.Load(int3(a, 0)).rgb)) - bright(earlier.Load(int3(b, 0)).rgb);
                        }
                    }
                    const float share = abs(around / 49.0) / abs(jump);
                    narrow = saturate((1.0 - share) * 4.0);
                    if (turned)
                        turns = max(turns + (share > WIDE ? -1.0 : 1.0), 0.0);
                }
                weight = narrow;
            }
            else
            {
                weight = 1.0;
            }
            weight *= smoothstep(FROM, FULL, turns) * saturate((GONE - moved) / (GONE - MOVING));
            mean = lerp(mean, now, lerp(RATE, RATE_MOVING, saturate(moved)));
        }
    }
    later[p] = float4(mean, last_sign * (1.0 + turns));

    if ((flags & SHOW) != 0 && weight > 0.0)
    {
        output[p] = float4(lerp(colour.rgb, float3(1.0, 0.0, 1.0), weight), colour.a);
    }
    else if (weight > 0.0)
    {
        float3 calm = decode(lerp(now, mean, weight));
        if ((flags & LINEAR) == 0)
            calm = min(calm, 1.0);
        output[p] = float4(calm, colour.a);
    }
}
