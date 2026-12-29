// SPDX-License-Identifier: GPL-3.0-or-later
//
// Tests the pieces of the meshes of standing things, 64 a group (cull_pieces.hlsli).

cbuffer UserData : register(b0, space0) { uint4 ud[3]; };
#include "views.hlsli"

#include "cull_pieces.hlsli"

ByteAddressBuffer strides : register(t255, space1);

struct Rows
{
    float4 row[4096];
};

// The title may keep the places in a buffer view or in a constant view: a slot whose stride is 0 holds
// no buffer view, and is read as a constant view, as in the translation. `at` is a multiple of 16.
Place PlaceHeld(uint slot, uint at)
{
    slot = min(slot, LAST_SLOT);
    if ((strides.Load(slot << 2) & 0x3fffffff) != 0)
        return PlaceAt(Opened(slot), at);
    ConstantBuffer<Rows> held = ResourceDescriptorHeap[slot];
    float4 a = held.row[at >> 4];
    float4 b = held.row[(at >> 4) + 1];
    float4 c = held.row[(at >> 4) + 2];
    Place place;
    place.x = a.xyz;
    place.y = b.xyz;
    place.z = c.xyz;
    place.at = float3(a.w, b.w, c.w);
    return place;
}

static Words sightCb;
static Words frameBuf;
static Words batchBuf;
static Buffer<float4> startBuf;

[numthreads(64, 1, 1)]
void main(uint3 group : SV_GroupID, uint thread : SV_GroupIndex)
{
    sightCb = OpenRows(0, 6);
    frameBuf = OpenWords(0, 1);
    batchBuf = OpenWords(0, 2);
    farTex = ResourceDescriptorHeap[Slot(0, 3)];
    countBuf = ResourceDescriptorHeap[Slot(0, 5)];
    listBuf = ResourceDescriptorHeap[Slot(0, 4)];
    startBuf = ResourceDescriptorHeap[Slot(0, 0)];

    uint4 batch = batchBuf.Load4(In((ud[1].y + group.x + ud[2].y) << 4, 0));
    uint bucket = (batch.z >> 24) << 10 | batch.y >> 22;
    uint counter = In(bucket * (ud[1].z & 0x3ffffff), 0);
    uint start = asuint(startBuf.Load(bucket).x);
    if (start == 0xffffffff)
    {
        Counted(true, counter);
        return;
    }
    Block mesh = Opened(batch.x & 0x1fffff);
    uint index = (batch.w & 0xffff) + thread;
    uint count = mesh.bytes.Load(In(0, mesh.shift)) & 0x1ffff;
    uint4 words = mesh.bytes.Load4(In(12 + (index << 4), mesh.shift));
    if (count <= index)
        return;

    uint tests = batch.x >> 21;
    bool kept = !(tests & 7);
    if (!kept)
    {
        Place place = PlaceHeld(batch.y & 0x1fffff, (batch.z & 0xffffff) << (batch.y & 0x200000 ? 6 : 4));
        place.at = FromCamera(place.at, sightCb.Row(13));
        float4 view[4] = {sightCb.Row(0), sightCb.Row(1), sightCb.Row(2), sightCb.Row(3)};
        float4 lens[4] = {sightCb.Row(4), sightCb.Row(5), sightCb.Row(6), sightCb.Row(7)};
        float4 sight[4] = {sightCb.Row(22), sightCb.Row(23), sightCb.Row(24), sightCb.Row(25)};
        float2 screen = asfloat(frameBuf.Load2(0x44));
        bool toSun = (tests | ud[1].z >> 23) & 8;
        kept = Kept(Read(place, words), tests, 0.0, sightCb.Row(10).xyz, toSun, view, lens, sight, screen);
    }
    List(kept, counter, (start << 4) & 0x7fff0, (batch.w & 0xffff0000) | index);
}
