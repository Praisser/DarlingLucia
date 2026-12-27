// SPDX-License-Identifier: GPL-3.0-or-later
//
// Tests the pieces of the meshes in a list, 64 a group: 3b471c122be79b3e (WALLS 0) and
// 764ca63daec9c616 (WALLS 1, for shadows: also against a ball and up to 12 planes).

cbuffer UserData : register(b0, space0) { uint4 ud[3]; };
#include "views.hlsli"

#include "cull_pieces.hlsli"

static Words viewBuf;
static Words frameBuf;

float4 View(uint at) { return asfloat(viewBuf.Load4(at)); }

Place Placed(Block things, uint4 thing, bool still, uint table)
{
    if (!(thing.y & 0x40000000))
        return PlaceAt(things, table + (thing.y & 0xffffff) * 48);
    uint index = thing.w >> 16;
    uint size = (thing.z >> 22) & 252;
    if (still && size != 0)
        index = things.bytes.Load(In(index * size + ((thing.z & 0xffffff) << 4), things.shift)) & (0xffffffffu >> (24 & ~(thing.z >> 27)));
    uint at = index * ((thing.y >> 22) & 252) + ((thing.y & 0xffffff) << 4);
    Place place = PlaceAt(things, at);
    float4 camera = View(0xcc);
    if (thing.y & 0x80000000)
    {
        float2 tile = Tile(things.bytes.Load(In(at + 100, things.shift))) - Tile(asuint(camera.w));
        place.at = mad(float3(TILE, TILE, 0.0), float3(tile, 0.0), place.at - camera.xyz);
    }
    else
        place.at = FromCamera(place.at, camera);
    return place;
}

int Bone(Block mesh, uint4 head, uint index)
{
    if (head.x & 0x20000000)
        return (head.x >> 17) & 4095;
    uint at = (((head.x << 4) & 0x1ffff0) | 12) + (head.z << 1) + (head.y << 2) + (index << 1);
    uint two = mesh.bytes.Load(In(at & ~3, mesh.shift));
    return int(at & 2 ? two : two << 16) >> 16;
}

Place Bent(Block things, Place place, int bone, uint bones, uint set, uint base)
{
    if (set != 0)
    {
        uint n = base + bone;
        uint words = things.bytes.Load(In(set + ((n >> 2) & 1020), things.shift));
        uint bit = 1u << (n & 15);
        bone = n & 0xfffff000;
        if (words & bit)
            bone |= (words >> 16) + countbits(words & (bit - 1)) + 1;
    }
    Place bend = PlaceAt(things, bones + bone * 48);
    Place both;
    both.x = Turned(place, float3(bend.x.x, bend.y.x, bend.z.x));
    both.y = Turned(place, float3(bend.x.y, bend.y.y, bend.z.y));
    both.z = Turned(place, float3(bend.x.z, bend.y.z, bend.z.z));
    both.at = Turned(place, bend.at) + place.at;
    return both;
}

#if WALLS
bool Within(Piece piece)
{
    uint count = viewBuf.Load(0x1c4);
    bool within = piece.reach > 0.0;
    [unroll] for (uint i = 0; i < 12; ++i)
    {
        float4 wall = View(0x104 + 16 * i);
        within = within && (i >= count || mad(piece.middle.x, wall.x, mad(piece.middle.y, wall.y, mad(wall.z, piece.middle.z, wall.w))) >= -piece.reach);
    }
    return within;
}

#endif
[numthreads(64, 1, 1)]
void main(uint3 group : SV_GroupID, uint thread : SV_GroupIndex)
{
    viewBuf = OpenWords(0, 1);
    frameBuf = OpenWords(0, 0);
    farTex = ResourceDescriptorHeap[Slot(0, 2)];
    countBuf = ResourceDescriptorHeap[Slot(0, 4)];
    listBuf = ResourceDescriptorHeap[Slot(0, 3)];

    uint2 tables = viewBuf.Load2(0);
    Block things = Opened(ud[1].z & 0x7ffffff);
    uint at = In(tables.x + (group.x + ud[2].x) * 24, things.shift);
    uint4 thing = things.bytes.Load4(at);
    uint2 more = things.bytes.Load2(at + 16);
    Block mesh = Opened(thing.x & 0xffffff);
    uint index = (thing.w & 0xffff) + thread;
    uint4 head = mesh.bytes.Load4(In(0, mesh.shift));
    uint4 words = mesh.bytes.Load4(In(12 + (index << 4), mesh.shift));
    if ((head.x & 0x1ffff) <= index)
        return;

    bool still = int(more.x) >= 0;
    Place place = Placed(things, thing, still, tables.y);
    bool free = false;
    if (!still)
    {
        int bone = Bone(mesh, head, index);
        free = bone < 0;
        if (!free)
            place = Bent(things, place, bone, (thing.z & 0xffffff) << 4, (more.y & 0xffffff) << 4, (more.y >> 24) << 8 | thing.z >> 24);
    }
    uint tests = thing.x >> 24;
#if !WALLS
    bool kept = free || !(tests & 7);
#else
    float4 ball = View(0xf4);
    bool near = (ud[1].y & 0x10000000) && ball.w > 0.0;
    bool walls = ud[1].y & 0x08000000;
    bool kept = free || !((tests & 7) || walls || near);
#endif
    if (!kept)
    {
        float4 view[4] = {View(0x0c), View(0x1c), View(0x2c), View(0x3c)};
        float4 lens[4] = {View(0x4c), View(0x5c), View(0x6c), View(0x7c)};
        float4 sight[4] = {View(0x8c), View(0x9c), View(0xac), View(0xbc)};
        float2 screen = asfloat(frameBuf.Load2(0x44));
        Piece piece = Read(place, words);
#if WALLS
        if (near && !(sqrt(Squared(piece.middle - ball.xyz)) < abs(ball.w + piece.reach)))
            return;
        if (walls && !Within(piece))
            return;
#endif
        kept = Kept(piece, tests, View(0xe8).xyz, View(0xdc).xyz, tests & 8, view, lens, sight, screen);
    }
    uint counter = In(((more.x >> 20) & 1023) * (ud[1].y & 0x3ffffff), 0);
    List(kept, counter, more.x & 0xfffff, (thing.w & 0xffff0000) | index);
}
