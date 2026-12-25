// 52a86f2c41d1882b, compute: CS_MinMaxGenerateMipMaps_fd2d4348_Wrapped. The small levels of the sun's
// reduced shadow map (an eighth of the shadow map, its four cascades one below the other; x the least and y
// the greatest depth of the cells below) and of its widened copy: level 4 from level 3, then 5, 6 and 7 from
// it. One thread a cell of level 4, 8 x 8 a group.
//
// The cell (x, y) = group * 8 + the thread's place (0x7c-0x84). Level 3 is w = f0 >> 6 cells wide and
// h = (f1 >> 6) * 4 high (f0, f1 the floats at bytes 336 and 340 of table 1 +0x140's constants: a cascade's
// width and height, 0x5c, 0x94-0x9c). Four reads of level 3 of each map, at u = 2 x / w and (2 x + 1) / w,
// v = 2 y / h and (2 y + 1) / h (0xa0-0x12c; the sampler 00000092 00c00000 14000000 00000000: nearest cell,
// clamped): the least of the xs and the greatest of the ys go to level 4 (0x138 on), and each 2 x 2, 4 x 4
// and 8 x 8 cells of the group's level 4 make a cell of levels 5, 6 and 7, by its first thread.
//
// The one change, and the reason for this file: the four reads aim at cells' corners, not their middles
// (no 0.5 is added, 0xa0-0xd4). The console's sampler rounds the place to 1/256 of a cell (word 0's bit 27,
// TRUNC_COORD, is clear), so a hair before a corner is the corner, and it reads cells 2 x and 2 x + 1. The host's
// takes the cell the place lies in, and the reciprocal comes out a hair low: it read cells 2 x - 1 and 2 x
// in most places. Level 4 then missed the
// far depths of a cell's last column and row, and CS_ShadowTileClassify, which leaves a tile of the screen
// fully dark when the greatest depth over it is nearer the sun than the tile, darkened tiles the sun
// reaches. The reads here aim at the middles of the same cells.
//
// The bindings are the translation's: user data b0 space0, 8 dwords (5: table 1, root parameter 1); t252
// space1; s0; views from the heap (+0x0 and +0x20 Texture2D<float4>, the levels RWTexture2D<float4>; +0x140
// a constant view read as raw bytes). The console's exchanges between lanes and its
// group-shared words (0x1a8 on) are one array here, a barrier after its writes: level 4's cells of the group.

#include "view_heap_layout.hlsli"

cbuffer UserData : register(b0, space0) { uint4 ud[2]; };

ByteAddressBuffer table_lists : register(t252, space1);
SamplerState nearest_cell : register(s0, space0);

static const uint MAX_BYTE = 2147483584u;

// Of each cell of level 4 the group makes: least and greatest of the first map, then of the second.
groupshared float4 cells[64];

// The heap slot in the list entry for byte b of table 1 (ud[1].y, user-data dword 5).
uint table_entry(uint b) { return table_lists.Load(((ud[1].y + b) >> 5u) << 2u); }

// The two maps' values together: x and z the lesser, y and w the greater.
float4 join(float4 a, float4 b) { return float4(min(a.x, b.x), max(a.y, b.y), min(a.z, b.z), max(a.w, b.w)); }

// Writes the cell `at` of a level of both maps, whose views are at bytes `first` and `second` of table 1.
void write_cell(uint first, uint second, uint2 at, float4 v)
{
    RWTexture2D<float4> a = ResourceDescriptorHeap[min(table_entry(first), NULL_SLOT)];
    RWTexture2D<float4> b = ResourceDescriptorHeap[min(table_entry(second), NULL_SLOT)];
    a[at] = v.xyxx;
    b[at] = v.zwzz;
}

// The cells of the group's level 4 from thread `tid`, `n` a side.
float4 square(uint2 tid, uint n)
{
    float4 v = cells[tid.y * 8u + tid.x];
    for (uint i = 1u; i < n * n; ++i)
        v = join(v, cells[(tid.y + i / n) * 8u + tid.x + i % n]);
    return v;
}

[numthreads(8, 8, 1)]
void main(uint3 group : SV_GroupID, uint3 tid : SV_GroupThreadID)
{
    uint2 at = (group.xy << 3u) + tid.xy;       // 0x7c, 0x84

    uint ce = table_entry(0x140u);              // 0x2c
    ByteAddressBuffer constants = ResourceDescriptorHeap[min((ce >> 31u) != 0u ? HEAP_VIEW_SLOT : ce, NULL_SLOT)];
    int2 cascade = int2(asfloat(constants.Load2(min(((ce >> 31u) != 0u ? ce << 4u : 0u) + 336u, MAX_BYTE))));  // 0x5c-0x6c
    float2 cell = 1.0f / float2(int2(cascade.x >> 6, (cascade.y >> 6) << 2));   // 0x94-0xb8

    // The middles of cells 2 at and 2 at + 1 of level 3.
    float2 low = (float2(at << 1u) + 0.5f) * cell;
    float2 high = (float2(at << 1u) + 1.5f) * cell;
    Texture2D<float4> map = ResourceDescriptorHeap[min(table_entry(0x0u), NULL_SLOT)];      // 0x34
    Texture2D<float4> wide = ResourceDescriptorHeap[min(table_entry(0x20u), NULL_SLOT)];    // 0x50
    float2 corners[4] = { low, float2(high.x, low.y), float2(low.x, high.y), high };
    float4 v = 0.0f;
    [unroll] for (uint i = 0u; i < 4u; ++i)     // 0xd8-0x12c
    {
        float4 read = float4(map.SampleLevel(nearest_cell, corners[i], 3.0f).xy, wide.SampleLevel(nearest_cell, corners[i], 3.0f).xy);
        v = i == 0u ? read : join(v, read);
    }

    cells[tid.y * 8u + tid.x] = v;
    write_cell(0x40u, 0x80u, at, v);            // level 4
    GroupMemoryBarrierWithGroupSync();

    if (((tid.x | tid.y) & 1u) == 0u)
        write_cell(0x120u, 0xc0u, at >> 1u, square(tid.xy, 2u));    // level 5
    if (((tid.x | tid.y) & 3u) == 0u)
        write_cell(0x100u, 0xa0u, at >> 2u, square(tid.xy, 4u));    // level 6
    if ((tid.x | tid.y) == 0u)
        write_cell(0x60u, 0xe0u, at >> 3u, square(tid.xy, 8u));     // level 7
}
