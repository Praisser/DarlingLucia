
#define RS_ZERO "RootConstants(num32BitConstants=4, b0), DescriptorTable(UAV(u0))"
cbuffer Size : register(b0) { uint zw; uint zh; float zshare; uint zpad; };
RWTexture2D<float> distances : register(u0);
uint zhash(uint v) {
    v = v * 747796405u + 2891336453u;
    v = ((v >> ((v >> 28u) + 4u)) ^ v) * 277803737u;
    return (v >> 22u) ^ v;
}
[RootSignature(RS_ZERO)]
[numthreads(8, 8, 1)]
void zero_distances(uint3 at : SV_DispatchThreadID) {
    if (at.x >= zw || at.y >= zh) return;
    // That share of the rays say they hit something unlit (a distance of -0,
    // which reads as 0: a tiny distance instead did not), the same rays every
    // frame (a new pick each frame flickered on glass). The title does not write
    // every ray each frame, so a marked ray (-0, by its sign) no longer picked
    // goes back to open sky (10000, what each ray says with RT off).
    float pick = float(zhash(at.y * zw + at.x) >> 8) / 16777216.0;
    float d = distances[at.xy];
    bool marked = asuint(d) == 0x80000000u;
    if (pick < zshare) {
        if (d > 9000.0) distances[at.xy] = asfloat(0x80000000u);
    } else if (marked) {
        distances[at.xy] = 10000.0;
    }
}
