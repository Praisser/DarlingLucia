
cbuffer Params : register(b0) { uint rounds; };
RWByteAddressBuffer sums : register(u0);
[numthreads(64, 1, 1)]
void main(uint3 at : SV_DispatchThreadID) {
    uint x = at.x;
    [loop] for (uint i = 0; i < rounds; i++) x = x * 1664525u + 1013904223u;
    sums.Store(at.x * 4, x);
}
