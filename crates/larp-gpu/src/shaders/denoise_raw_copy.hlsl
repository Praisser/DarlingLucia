
#define RS "RootFlags(0), RootConstants(num32BitConstants=2, b0), DescriptorTable(SRV(t0, numDescriptors=1), UAV(u0, numDescriptors=1))"
cbuffer Params : register(b0) {
    uint width;
    uint height;
};
Texture2D<float4> src_in : register(t0);
RWTexture2D<float4> dst_out : register(u0);

[RootSignature(RS)]
[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    if (id.x >= width || id.y >= height) return;
    dst_out[id.xy] = src_in.Load(int3(id.xy, 0));
}
