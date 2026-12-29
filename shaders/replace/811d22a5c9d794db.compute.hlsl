// 811d22a5c9d794db, compute: 256-point Radix-2 Stockham FFT (3 real-valued channels packed across 4x256 float3 LDS banks).
// Targets RTX 20+ / RDNA2+ (cs_6_6, [WaveSize(32)], [numthreads(1, 256, 1)]).
//
// Interface (matches translation 1:1):
// - b0, space0: UserData (8 dwords): ud[1].x = descriptor table byte offset
// - t252, space1: descriptor table slot lists (no t253 shifts; 4 slot-alone entries at +0/+4/+8/+12)
//   +0  = Texture2D<float4> tex1   +4  = Texture2D<float4> tex0
//   +8  = RWTexture2D<float4> uav1 +12 = RWTexture2D<float4> uav0
//
// Optimizations vs translated DXIL (334 insts -> compact Wave32 FFT):
// - Replaces all 8 full-device barriers (barrierMode=11) with pure group-shared
//   GroupMemoryBarrierWithGroupSync() (zero UAV writes occur before the epilogue stores).
// - Peels iter=0 bit-reversal out of the loop, eliminating the per-iteration branch.
// - Replaces in-loop IEEE fdiv (1.0 / (2 << iter)) with exact power-of-two IEEE bitcast.
// - Replaces double range-reduced sin(-theta) / cos(theta) with single fused sincos(theta).
// - Uses WaveReadLaneFirst on uniform descriptor-table slot loads.
// - Keeps FP32 FFT butterflies for full multi-stage numerical accuracy.

cbuffer UserData : register(b0, space0)
{
    uint4 ud[2];
};

ByteAddressBuffer table_lists : register(t252, space1);

static const uint NULL_SLOT = 999999u;
static const float TWO_PI = 6.2831854820251465f; // exact f32 bits of 0x40c90fdb

groupshared float3 lds[4][256];

[WaveSize(32)]
[numthreads(1, 256, 1)]
void main(uint3 group : SV_GroupID, uint3 tid : SV_GroupThreadID)
{
    const uint y = tid.y;
    const uint gx = group.x;
    const uint row = (group.y << 8u) + y;
    const uint base = (WaveReadLaneFirst(ud[1].x) >> 5u) << 2u;

    const uint2 srvs = table_lists.Load2(base);
    Texture2D<float4> tex1 = ResourceDescriptorHeap[min(WaveReadLaneFirst(srvs.x), NULL_SLOT)];
    Texture2D<float4> tex0 = ResourceDescriptorHeap[min(WaveReadLaneFirst(srvs.y), NULL_SLOT)];

    const float4 t0 = tex0.Load(int3(int(gx), int(row), 0));
    const float4 t1 = tex1.Load(int3(int(gx), int(row), 0));

    lds[0][y] = float3(t0.x, t0.y, t1.x);
    lds[1][y] = float3(t0.z, t0.w, t1.y);

    // Stage 0 peeled: half=1, stride=2, bit-reversed 8-bit source indices.
    GroupMemoryBarrierWithGroupSync();
    {
        const uint k = y & 1u;
        const uint p0 = y & ~1u;
        const uint i0 = reversebits(p0) >> 24u;
        const uint i1 = reversebits(p0 + 1u) >> 24u;

        // theta = 2*pi * k / 2 = pi * k -> (cos, sin) = (1, 0) or (-1, 0)
        const float c = (k == 0u) ? 1.0f : -1.0f;

        const float3 a = lds[0][i0];
        const float3 b = lds[0][i1];
        const float3 d = lds[1][i0];
        const float3 e = lds[1][i1];

        // Matches translation's exact .y/.z pairing & swap (s = 0 at stage 0).
        lds[2][y] = float3(mad(b.x, c, a.x), mad(b.y, c, a.z), mad(b.z, c, a.y));
        lds[3][y] = float3(mad(e.x, c, d.x), mad(e.y, c, d.y), mad(e.z, c, d.z));
    }

    // Stages 1..6: ping-pong between banks (0,1) and (2,3).
    [unroll]
    for (uint iter = 1u; iter < 7u; ++iter)
    {
        GroupMemoryBarrierWithGroupSync();

        const uint srcA = (iter & 1u) << 1u;
        const uint srcB = srcA | 1u;
        const uint dstA = srcA ^ 2u;
        const uint dstB = dstA | 1u;

        const uint half_n = 1u << iter;
        const uint stride = half_n << 1u;
        const uint k = y & (stride - 1u);
        const uint i0 = (y & ~(stride - 1u)) + (y & (half_n - 1u));
        const uint i1 = i0 + half_n;

        // Exact IEEE 1.0 / (2 << iter) via exponent bitcast (zero fdiv).
        const float inv_stride = asfloat((126u - iter) << 23u);
        float s, c;
        sincos((TWO_PI * float(k)) * inv_stride, s, c);

        const float3 a = lds[srcA][i0];
        const float3 b = lds[srcA][i1];
        const float3 d = lds[srcB][i0];
        const float3 e = lds[srcB][i1];

        // Equivalent to IR's sin(-theta) = -s, cos(theta) = c.
        lds[dstA][y] = float3(
            mad(e.x, -s, mad(b.x, c, a.x)),
            mad(e.y, -s, mad(b.y, c, a.z)),
            mad(e.z, -s, mad(b.z, c, a.y)));
        lds[dstB][y] = float3(
            mad(e.x, c, mad(b.x, s, d.x)),
            mad(e.y, c, mad(b.y, s, d.y)),
            mad(e.z, c, mad(b.z, s, d.z)));
    }

    // Final stage (iter=7, stride=256): reads banks (2, 3).
    GroupMemoryBarrierWithGroupSync();

    const uint j0 = y & ~128u;
    const uint j1 = y | 128u;
    const float3 p = lds[2][j0];
    const float3 q = lds[2][j1];
    const float3 r = lds[3][j1];

    float sf, cf;
    sincos(TWO_PI * (float(y) * 0.00390625f), sf, cf);

    const float sgn = (((gx + row) & 1u) == 0u) ? 1.0f : -1.0f;
    const float3 outv = sgn * mad(-r, sf, mad(q, cf, p));

    const uint2 uavs = table_lists.Load2(base + 8u);
    RWTexture2D<float4> uav1 = ResourceDescriptorHeap[min(WaveReadLaneFirst(uavs.x), NULL_SLOT)];
    RWTexture2D<float4> uav0 = ResourceDescriptorHeap[min(WaveReadLaneFirst(uavs.y), NULL_SLOT)];

    uav0[uint2(gx, row)] = float4(outv.x, outv.y, outv.x, outv.x);
    uav1[uint2(gx, row)] = float4(outv.z, outv.z, outv.z, outv.z);
}
