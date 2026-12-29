
#define RS "RootConstants(num32BitConstants=4,b0),DescriptorTable(SRV(t0)),DescriptorTable(SRV(t1)),DescriptorTable(UAV(u0)),UAV(u1),UAV(u2)"
cbuffer Params : register(b0) { uint2 size; uint frame; uint rough; };
Texture2D<float> depth : register(t0);
Texture2D<uint2> stencil_tex : register(t1);
RWTexture2D<uint> target : register(u0);
RWStructuredBuffer<uint2> mask : register(u1);
RWStructuredBuffer<float4> room : register(u2);
static const uint2 grid = uint2(160,90);

float z_at(uint2 p) { return 0.1 / max(depth.Load(int3(p,0)),1e-7); }
bool inside(uint2 p) { return (stencil_tex.Load(int3(p,0)).g & 8u) != 0; }

[RootSignature(RS)]
[numthreads(8,8,1)]
void cache_interior(uint3 id : SV_DispatchThreadID) {
    if (any(id.xy >= grid)) return;
    uint2 p = (id.xy*2+1)*size/(grid*2);
    float z = z_at(p);
    uint2 delta = max(size/(grid*3),1u);
    bool ok = z < 900 && inside(p) && inside(min(p+delta,size-1)) && inside(max(p,delta)-delta);
    mask[id.y*160+id.x] = uint2(asuint(z),ok ? frame : 0u);
}

float3 unpack(uint v) {
    return float3(v & 511, (v >> 9) & 511, (v >> 18) & 511) * exp2(float(v >> 27) - 24.0);
}
uint pack(float3 c) {
    c = clamp(c,0.0,65408.0);
    float peak = max(c.r,max(c.g,c.b));
    int e = clamp(int(floor(log2(max(peak,1e-9))))+16,0,31);
    if (peak*exp2(24.0-e)>=511.5) e=min(e+1,31);
    uint3 m=min(uint3(c*exp2(24.0-e)+0.5),511u);
    return m.r | (m.g<<9) | (m.b<<18) | (uint(e)<<27);
}

[RootSignature(RS)]
[numthreads(8,8,1)]
void clamp_spec(uint3 id : SV_DispatchThreadID) {
    uint2 p=id.xy;
    if (any(p>=size)) return;
    float z=z_at(p);
    if (z>=900) return;
    if (rough) {
        if (!inside(p)) return;
    } else {
        uint2 q=(p*2+1)*grid/(size*2);
        uint2 cell=mask[q.y*160+q.x];
        if (cell.y!=frame || abs(asfloat(cell.x)-z)>0.08*z) return;
    }
    float3 light=room[0].rgb;
    if (any((asuint(light)&0x7f800000u)==0x7f800000u)) return;
    light=max(light,0.0);
    float3 c=unpack(target[p]);
    float3 weights=float3(0.2126,0.7152,0.0722);
    float l=dot(c,weights), local=dot(light,weights);
    if (local<1e-6) return;
    float cap=max(0.04,local*(rough ? 1.7 : 2.0));
    bool sky=l>0.03 && c.b>1.22*max(c.r,c.g);
    if (!sky && l<=cap) return;
    float k=min(l,cap);
    target[p]=pack(lerp(c*(k/l),light*(k/local),sky ? 0.85 : 0.35));
}
