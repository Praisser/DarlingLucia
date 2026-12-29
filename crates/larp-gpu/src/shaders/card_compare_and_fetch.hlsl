
#define SLOT_VEC4 4097u
#define NONE 0xffffffffu
cbuffer Span : register(b0) {
    uint first;
    uint skew;
    uint size;
    uint pieces;
    uint out_at;
    uint landed;
    uint slots;
    uint groups;
    uint compare;
};
StructuredBuffer<uint4> now : register(t0);
RWStructuredBuffer<uint> hashes : register(u0);
RWStructuredBuffer<uint> differs : register(u1);
RWStructuredBuffer<uint> table : register(u2);
RWStructuredBuffer<uint4> fetched : register(u3);
groupshared uint4 part[64];
groupshared uint ticket;
[numthreads(64, 1, 1)]
void main(uint3 group : SV_GroupID, uint t : SV_GroupIndex) {
    [loop]
    for (uint i = group.x; i < pieces; i += groups) {
        uint piece = first + i;
        uint lo = piece * 65536u;
        lo = lo > skew ? lo - skew : 0u;
        uint hi = min((piece + 1u) * 65536u - skew, size);
        lo = lo & ~15u;
        hi = (hi + 15u) & ~15u;
        uint4 h = uint4(0x9E3779B9u, 0x85EBCA6Bu, 0xC2B2AE35u, 0x27D4EB2Fu) ^ ((t + 1u) * 0x9E3779B1u);
        [loop]
        for (uint at = lo + t * 16u; at < hi; at += 1024u) {
            uint4 v = now[at >> 4u];
            h = (h ^ v) * uint4(0x01000193u, 0x9E3779B1u, 0x85EBCA77u, 0xC2B2AE3Du);
            h = h.yzwx ^ (h >> 15);
        }
        h = (h ^ (h >> 16)) * 0x85EBCA6Bu;
        h += h.yzwx;
        h = (h ^ (h >> 13)) * 0xC2B2AE35u;
        h += h.zwxy;
        h ^= h >> 16;
        part[t] = h;
        GroupMemoryBarrierWithGroupSync();
        if (t < 32u) part[t] += part[t + 32u];
        GroupMemoryBarrierWithGroupSync();
        if (t < 16u) part[t] += part[t + 16u];
        GroupMemoryBarrierWithGroupSync();
        if (t < 8u) part[t] += part[t + 8u];
        GroupMemoryBarrierWithGroupSync();
        if (t < 4u) part[t] += part[t + 4u];
        GroupMemoryBarrierWithGroupSync();
        if (t < 2u) part[t] += part[t + 2u];
        GroupMemoryBarrierWithGroupSync();
        if (t == 0u) {
            uint4 all = part[0] + part[1];
            uint hw = piece * 4u;
            uint4 old = uint4(hashes[hw], hashes[hw + 1u], hashes[hw + 2u], hashes[hw + 3u]);
            uint changed = any(all != old) ? 1u : 0u;
            differs[(out_at / 4u) + i] = changed;
            if (compare == 2u && changed != 0u) {
                hashes[hw] = all.x;
                hashes[hw + 1u] = all.y;
                hashes[hw + 2u] = all.z;
                hashes[hw + 3u] = all.w;
            }
            uint entry = NONE;
            if (changed != 0u) {
                uint k;
                InterlockedAdd(table[0], 1u, k);
                entry = k;
            }
            table[1u + (out_at / 4u) + i] = entry;
            ticket = entry;
        }
        GroupMemoryBarrierWithGroupSync();
        uint k = ticket;
        GroupMemoryBarrierWithGroupSync();
        if (k != NONE && (k - landed) < slots) {
            uint into = (k % slots) * SLOT_VEC4;
            [loop]
            for (uint at = lo + t * 16u; at < hi; at += 1024u) {
                fetched[into + ((at - lo) >> 4u)] = now[at >> 4u];
            }
        }
    }
}
