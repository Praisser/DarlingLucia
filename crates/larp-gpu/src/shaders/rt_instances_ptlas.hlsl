cbuffer C : register(b0) {
    uint count; uint entries; uint bias; uint group_mask;
    uint inert_lo; uint inert_hi;
};
ByteAddressBuffer src : register(t0);
ByteAddressBuffer table : register(t1);
ByteAddressBuffer copies : register(t2);
ByteAddressBuffer index_buf : register(t3);
RWByteAddressBuffer outb : register(u0);
RWByteAddressBuffer misses : register(u1);
RWByteAddressBuffer arrayb : register(u2);
bool before(uint2 a, uint2 b) { return a.y < b.y || (a.y == b.y && a.x < b.x); }
uint hash_name(uint2 name) {
    uint h = name.x ^ (name.y * 0x9e3779b9u);
    h ^= h >> 16;
    h *= 0x7feb352du;
    return h ^ (h >> 15);
}
[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint i = id.x;
    if (i >= count) return;
    uint at = bias + 64u * i;
    uint4 d0 = src.Load4(at);
    uint4 d1 = src.Load4(at + 16u);
    uint4 d2 = src.Load4(at + 32u);
    uint4 d3 = src.Load4(at + 48u);
    // Of the flags byte only the four D3D12 instance flags: the title's can hold 0xC0.
    d3.y &= 0x0FFFFFFFu;
    // Mask NaN, +/-Inf, extreme (> 1e10), or singular 3x4 instance transforms:
    // substitute an identity transform and zero InstanceMask so DXR never builds
    // degenerate AABBs or singular inverse matrices while keeping the BLAS pointer
    // intact for PERFORM_UPDATE.
    bool bad_transform = any((d0 & 0x7FFFFFFFu) > 0x501502F9u)
        || any((d1 & 0x7FFFFFFFu) > 0x501502F9u)
        || any((d2 & 0x7FFFFFFFu) > 0x501502F9u);
    if (!bad_transform) {
        float det = dot(asfloat(d0.xyz), cross(asfloat(d1.xyz), asfloat(d2.xyz)));
        bad_transform = abs(det) < 1e-20;
    }
    if (bad_transform) {
        d0 = asuint(float4(1.0, 0.0, 0.0, 0.0));
        d1 = asuint(float4(0.0, 1.0, 0.0, 0.0));
        d2 = asuint(float4(0.0, 0.0, 1.0, 0.0));
        d3.x &= 0x00FFFFFFu;
    }
    uint2 blas = d3.zw;
    uint copy = 4294967295u;
    if (blas.x != 0u || blas.y != 0u) {
        bool found = false;
        uint2 found_gpu = uint2(0u, 0u);
        uint found_row = 0u;
        bool decided_miss = false;
        if (group_mask != 0u) {
            uint h = hash_name(blas);
            uint tag_mask = 0xFFF00000u;
            uint row_mask = 0x000FFFFFu;
            [unroll]
            for (uint step = 0u; step < 4u; step++) {
                uint4 grp = index_buf.Load4(16u * ((h + step) & group_mask));
                uint4 slots = uint4(grp.x, grp.y, grp.z, grp.w);
                uint arr[4] = { slots.x, slots.y, slots.z, slots.w };
                bool matched_slot = false;
                for (uint j = 0u; j < 4u; j++) {
                    uint s = arr[j];
                    if (s != 0u && ((s ^ h) & tag_mask) == 0u) {
                        uint row = (s & row_mask) - 1u;
                        uint4 entry = table.Load4(16u * row);
                        if (entry.x == blas.x && entry.y == blas.y) {
                            found = true;
                            found_gpu = entry.zw;
                            found_row = row;
                        }
                        matched_slot = true;
                        break;
                    }
                }
                if (matched_slot) break;
                if (slots.w == 0u) {
                    decided_miss = true;
                    break;
                }
            }
        }
        if (!found && !decided_miss) {
            uint lo = 0u;
            uint hi = entries;
            while (lo < hi) {
                uint mid = (lo + hi) / 2u;
                if (before(table.Load2(16u * mid), blas)) lo = mid + 1u; else hi = mid;
            }
            if (lo < entries) {
                uint4 entry = table.Load4(16u * lo);
                found = entry.x == blas.x && entry.y == blas.y;
                found_gpu = entry.zw;
                found_row = lo;
            }
        }
        if (found) {
            d3.zw = found_gpu;
            copy = copies.Load(4u * found_row);
        } else {
            d3.x &= 0x00FFFFFFu;
            d3.zw = uint2(inert_lo, inert_hi);
            uint was;
            misses.InterlockedAdd(0, 1u, was);
        }
    } else {
        d3.x &= 0x00FFFFFFu;
        d3.zw = uint2(inert_lo, inert_hi);
    }
    outb.Store4(64u * i, d0);
    outb.Store4(64u * i + 16u, d1);
    outb.Store4(64u * i + 32u, d2);
    outb.Store4(64u * i + 48u, d3);
    arrayb.Store(4u * i, copy);
}
