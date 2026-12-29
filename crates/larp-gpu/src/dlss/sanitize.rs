//! Fused single-pass HDR Color & Motion-Vector NaN/Inf sanitizer (`LARP_UPSCALER_SANITIZE`,
//! default ON).
//!
//! A single NaN or Inf texel in the title's HDR color or motion-vector texture smears across
//! surrounding blocks in DLSS/FSR/XeSS temporal history as persistent black/grey ghosting squares.
//! This single compute pass cleans both color and motion vectors together using bitwise IEEE-754
//! exponent checks `(asuint(v) & 0x7f800000u) == 0x7f800000u` (immune to `-ffast-math` stripping
//! `isfinite()`):
//! - Non-finite / negative HDR color texels are replaced with the 3x3 finite neighbor mean
//!   (`+Inf` clamped to `65000.0` so bright highlights never turn into black dots).
//! - Non-finite motion-vector components are replaced with `0.0` while finite signed MVs pass
//!   through bit-exact.
//! - Uses a 4-frame ring per `(kind, compute, format, size)` allocated at full source-texture
//!   dimensions (matching `Depth` and the title's `Color`/`MotionVectors` textures) with enhanced
//!   barriers so in-flight frames never alias and DLSS subrect reprojection stays aligned.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::s;

use crate::host::HostList;

const GROUP: u32 = 8;
const RING: usize = 4;
const HEAPS: usize = 16;
const VIEWS: u32 = 4; // t0 color_in, t1 mv_in, u0 color_out, u1 mv_out
const CONSTANTS: u32 = 5;
const REST: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;

const FLAG_CLEAN_COLOR: u32 = 1 << 0;
const FLAG_CLEAN_MV: u32 = 1 << 1;

/// Static HLSL compute shader source (no embedded `[RootSignature]`).
pub(crate) const SOURCE: &str = r#"
cbuffer Constants : register(b0)
{
    uint color_w;
    uint color_h;
    uint mv_w;
    uint mv_h;
    uint flags;
};

static const uint FLAG_CLEAN_COLOR = 1u << 0;
static const uint FLAG_CLEAN_MV    = 1u << 1;

Texture2D<float4> color_in : register(t0);
Texture2D<float4> mv_in : register(t1);
RWTexture2D<float4> color_out : register(u0);
RWTexture2D<float4> mv_out : register(u1);

bool is_nonfinite_f32(float v)
{
    return (asuint(v) & 0x7f800000u) == 0x7f800000u;
}

bool is_pos_inf_f32(float v)
{
    return asuint(v) == 0x7f800000u;
}

bool all_finite3(float3 v)
{
    return !is_nonfinite_f32(v.x) && !is_nonfinite_f32(v.y) && !is_nonfinite_f32(v.z);
}

float3 neighbor_mean(int2 at, int2 size)
{
    float3 sum = float3(0.0, 0.0, 0.0);
    float count = 0.0;
    [unroll] for (int dy = -1; dy <= 1; ++dy)
    {
        [unroll] for (int dx = -1; dx <= 1; ++dx)
        {
            if (dx == 0 && dy == 0)
                continue;
            int2 q = at + int2(dx, dy);
            if (q.x < 0 || q.y < 0 || q.x >= size.x || q.y >= size.y)
                continue;
            float3 s = color_in.Load(int3(q, 0)).rgb;
            if (all_finite3(s))
            {
                sum += clamp(s, 0.0, 64512.0);
                count += 1.0;
            }
        }
    }
    return count > 0.0 ? (sum / count) : float3(0.0, 0.0, 0.0);
}

float clean_color_comp(float v, float fallback)
{
    if (is_nonfinite_f32(v))
        return is_pos_inf_f32(v) ? 64512.0 : fallback;
    return v < 0.0 ? 0.0 : min(v, 64512.0);
}

float clean_mv_comp(float v)
{
    return is_nonfinite_f32(v) ? 0.0 : v;
}

[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID)
{
    if ((flags & FLAG_CLEAN_COLOR) != 0u && id.x < color_w && id.y < color_h)
    {
        float4 c = color_in.Load(int3(id.xy, 0));
        [branch] if (!all_finite3(c.rgb) || any(c.rgb < 0.0) || any(c.rgb > 64512.0))
        {
            float3 fill = all_finite3(c.rgb) ? float3(0.0, 0.0, 0.0) : neighbor_mean(int2(id.xy), int2(color_w, color_h));
            c.r = clean_color_comp(c.r, fill.r);
            c.g = clean_color_comp(c.g, fill.g);
            c.b = clean_color_comp(c.b, fill.b);
        }
        c.a = is_nonfinite_f32(c.a) ? 1.0 : saturate(c.a);
        color_out[id.xy] = c;
    }

    if ((flags & FLAG_CLEAN_MV) != 0u && id.x < mv_w && id.y < mv_h)
    {
        float4 mv = mv_in.Load(int3(id.xy, 0));
        mv.x = clean_mv_comp(mv.x);
        mv.y = clean_mv_comp(mv.y);
        mv.z = clean_mv_comp(mv.z);
        mv.w = clean_mv_comp(mv.w);
        mv_out[id.xy] = mv;
    }
}
"#;

/// Kill switch: `LARP_UPSCALER_SANITIZE` (default ON; `0`/`off`/`false`/`no` disables).
pub(crate) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::perf_flags::parse_default_on_flag(std::env::var_os("LARP_UPSCALER_SANITIZE").as_deref());
        tracing::info!(on, "upscaler: HDR color and motion-vector NaN/Inf sanitizer (LARP_UPSCALER_SANITIZE)");
        on
    })
}

/// Returns the float view format for formats that can store NaN/Inf, or `None` for UNORM/integer.
pub(crate) fn float_format(format: DXGI_FORMAT) -> Option<DXGI_FORMAT> {
    Some(match format {
        DXGI_FORMAT_R11G11B10_FLOAT => DXGI_FORMAT_R11G11B10_FLOAT,
        DXGI_FORMAT_R16G16B16A16_TYPELESS | DXGI_FORMAT_R16G16B16A16_FLOAT => DXGI_FORMAT_R16G16B16A16_FLOAT,
        DXGI_FORMAT_R32G32B32A32_TYPELESS | DXGI_FORMAT_R32G32B32A32_FLOAT => DXGI_FORMAT_R32G32B32A32_FLOAT,
        DXGI_FORMAT_R16G16_TYPELESS | DXGI_FORMAT_R16G16_FLOAT => DXGI_FORMAT_R16G16_FLOAT,
        DXGI_FORMAT_R32G32_TYPELESS | DXGI_FORMAT_R32G32_FLOAT => DXGI_FORMAT_R32G32_FLOAT,
        DXGI_FORMAT_R16_TYPELESS | DXGI_FORMAT_R16_FLOAT => DXGI_FORMAT_R16_FLOAT,
        DXGI_FORMAT_R32_TYPELESS | DXGI_FORMAT_R32_FLOAT => DXGI_FORMAT_R32_FLOAT,
        _ => return None,
    })
}

/// Whether an existing scratch texture of `have` can be reused for an input of `need`.
pub(crate) fn reusable(have: [u32; 2], need: [u32; 2]) -> bool {
    have[0] >= need[0]
        && have[1] >= need[1]
        && u64::from(have[0]) * u64::from(have[1]) <= u64::from(need[0]) * u64::from(need[1]) * 2
}

struct Pass {
    root: ID3D12RootSignature,
    pso: ID3D12PipelineState,
}
// SAFETY: D3D12 root signatures and pipeline states are free-threaded.
unsafe impl Send for Pass {}
// SAFETY: as above.
unsafe impl Sync for Pass {}

static PASS: OnceLock<Option<Pass>> = OnceLock::new();

fn build_root_signature(device: &ID3D12Device) -> windows::core::Result<ID3D12RootSignature> {
    let ranges = [
        D3D12_DESCRIPTOR_RANGE {
            RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
            NumDescriptors: 2,
            BaseShaderRegister: 0,
            RegisterSpace: 0,
            OffsetInDescriptorsFromTableStart: 0,
        },
        D3D12_DESCRIPTOR_RANGE {
            RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_UAV,
            NumDescriptors: 2,
            BaseShaderRegister: 0,
            RegisterSpace: 0,
            OffsetInDescriptorsFromTableStart: 2,
        },
    ];
    let params = [
        crate::host::root_param_constants(0, CONSTANTS),
        D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE {
                    NumDescriptorRanges: ranges.len() as u32,
                    pDescriptorRanges: ranges.as_ptr(),
                },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        },
    ];
    let desc = D3D12_ROOT_SIGNATURE_DESC {
        NumParameters: params.len() as u32,
        pParameters: params.as_ptr(),
        NumStaticSamplers: 0,
        pStaticSamplers: std::ptr::null(),
        Flags: D3D12_ROOT_SIGNATURE_FLAG_NONE,
    };
    // SAFETY: `desc` points to live stack arrays during serialization.
    unsafe {
        let mut blob = None;
        D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None)?;
        let blob = blob.ok_or_else(windows::core::Error::empty)?;
        let bytes = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
        device.CreateRootSignature(0, bytes)
    }
}

fn pass(device: &ID3D12Device) -> Option<&'static Pass> {
    PASS.get_or_init(|| {
        let code = match crate::host::compile(SOURCE, s!("main"), s!("cs_5_1")) {
            Ok(code) => code,
            Err(e) => {
                tracing::warn!(error = %e, "upscaler: sanitizer shader failed to compile");
                return None;
            }
        };
        let root = match build_root_signature(device) {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!(error = %e, "upscaler: sanitizer root signature failed");
                return None;
            }
        };
        // SAFETY: live root signature and valid DXBC bytecode.
        let pso = unsafe {
            device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE {
                    pShaderBytecode: code.as_ptr().cast(),
                    BytecodeLength: code.len(),
                },
                ..Default::default()
            })
        };
        match pso {
            Ok(pso) => Some(Pass { root, pso }),
            Err(e) => {
                tracing::warn!(error = %e, "upscaler: sanitizer PSO failed");
                None
            }
        }
    })
    .as_ref()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Color,
    MotionVectors,
}

struct PooledCopy {
    kind: Kind,
    compute: bool,
    format: DXGI_FORMAT,
    size: [u32; 2],
    next: usize,
    textures: Vec<ID3D12Resource>,
}
// SAFETY: D3D12 resources are free-threaded.
unsafe impl Send for PooledCopy {}

static POOL: Mutex<Vec<PooledCopy>> = Mutex::new(Vec::new());

struct HeapRing(Vec<ID3D12DescriptorHeap>);
// SAFETY: descriptor heaps are handed out round-robin.
unsafe impl Send for HeapRing {}
static HEAP_RING: Mutex<HeapRing> = Mutex::new(HeapRing(Vec::new()));
static NEXT_HEAP: AtomicUsize = AtomicUsize::new(0);

/// Retires all pooled clean copies behind the GPU fence.
pub(crate) fn clear() {
    let old = std::mem::take(&mut *POOL.lock().unwrap_or_else(|e| e.into_inner()));
    if !old.is_empty() {
        crate::host::retire(old);
    }
}

fn acquire_heap(device: &ID3D12Device) -> Option<ID3D12DescriptorHeap> {
    let mut ring = HEAP_RING.lock().unwrap_or_else(|e| e.into_inner());
    if ring.0.is_empty() {
        for _ in 0..HEAPS {
            // SAFETY: plain shader-visible descriptor heap creation.
            let h = unsafe {
                device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: VIEWS,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    ..Default::default()
                })
            }
            .ok()?;
            ring.0.push(h);
        }
    }
    let idx = NEXT_HEAP.fetch_add(1, Ordering::Relaxed) % ring.0.len();
    Some(ring.0[idx].clone())
}

fn acquire_copy(
    device: &ID3D12Device,
    kind: Kind,
    compute: bool,
    format: DXGI_FORMAT,
    size: [u32; 2],
) -> Option<ID3D12Resource> {
    let mut pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = pool
        .iter_mut()
        .find(|e| e.kind == kind && e.compute == compute && e.format == format && reusable(e.size, size))
    {
        let tex = entry.textures[entry.next % entry.textures.len()].clone();
        entry.next = entry.next.wrapping_add(1);
        return Some(tex);
    }
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: u64::from(size[0]),
        Height: size[1],
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    };
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let copies = if compute { RING } else { 1 };
    let mut textures = Vec::with_capacity(copies);
    for _ in 0..copies {
        let mut made: Option<ID3D12Resource> = None;
        // SAFETY: plain committed texture creation in REST.
        unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, REST, None, &mut made) }.ok()?;
        let tex = made?;
        crate::hostmem::committed(crate::hostmem::Pool::Sharpen, &heap, &tex);
        crate::residency::set_resource(device, &tex, crate::residency::Priority::Elevated);
        textures.push(tex);
    }
    if let Some(pos) = pool.iter().position(|e| e.kind == kind && e.compute == compute) {
        let old = pool.swap_remove(pos);
        crate::host::retire(old);
    }
    let first = textures[0].clone();
    pool.push(PooledCopy { kind, compute, format, size, next: 1, textures });
    Some(first)
}

/// Sanitized outputs from [`record_pair`]: `Some` where a float texture was sanitized,
/// `None` where the original texture should be bound unchanged.
pub(crate) struct SanitizedPair {
    pub(crate) color: Option<ID3D12Resource>,
    pub(crate) vectors: Option<ID3D12Resource>,
}

/// Cleans HDR `color` and/or float `vectors` in one fused compute pass on `list`.
/// Returns `None` when disabled or when neither texture is a writable float 2D texture.
pub(crate) fn record_pair(
    list: &HostList,
    color: Option<&ID3D12Resource>,
    vectors: Option<&ID3D12Resource>,
    render: [u32; 2],
    vectors_size: [u32; 2],
) -> Option<SanitizedPair> {
    if !enabled() {
        return None;
    }
    let inspect = |tex: &ID3D12Resource, area: [u32; 2]| -> Option<(DXGI_FORMAT, [u32; 2])> {
        if area.contains(&0) {
            return None;
        }
        // SAFETY: live D3D12 resource.
        let d = unsafe { tex.GetDesc() };
        if d.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D
            || d.SampleDesc.Count != 1
            || d.Width < u64::from(area[0])
            || d.Height < area[1]
        {
            return None;
        }
        let fmt = float_format(d.Format)?;
        Some((fmt, [d.Width as u32, d.Height]))
    };

    // Allocate sanitized copies at the full source texture dimensions (matching Depth and the
    // title's Color/MotionVectors textures) while dispatching over the active render/MV subrect.
    // Shrinking copies to the render subrect mismatches Depth dimensions and corrupts DLSS
    // motion-vector reprojection across moving objects.
    let c_in = color.and_then(|t| inspect(t, render).map(|(f, source_size)| (t, f, source_size)));
    let v_in = vectors.and_then(|t| inspect(t, vectors_size).map(|(f, source_size)| (t, f, source_size)));
    if c_in.is_none() && v_in.is_none() {
        return None;
    }

    let device = &crate::host::host()?.device;
    let pass = pass(device)?;
    let heap = acquire_heap(device)?;
    let compute = list.is_compute();

    let c_out = c_in.and_then(|(_, fmt, sz)| acquire_copy(device, Kind::Color, compute, fmt, sz));
    let v_out = v_in.and_then(|(_, fmt, sz)| acquire_copy(device, Kind::MotionVectors, compute, fmt, sz));
    if c_out.is_none() && v_out.is_none() {
        return None;
    }

    let mut flags = 0u32;
    if c_out.is_some() {
        flags |= FLAG_CLEAN_COLOR;
    }
    if v_out.is_some() {
        flags |= FLAG_CLEAN_MV;
    }

    let fallback_in = c_in.or(v_in)?;
    let fallback_out = c_out.as_ref().or(v_out.as_ref())?;
    let fallback_out_fmt = c_in
        .filter(|_| c_out.is_some())
        .or_else(|| v_in.filter(|_| v_out.is_some()))?
        .1;

    let c_sz = if c_out.is_some() { render } else { [0, 0] };
    let v_sz = if v_out.is_some() { vectors_size } else { [0, 0] };
    let dispatch = [c_sz[0].max(v_sz[0]), c_sz[1].max(v_sz[1])];
    let constants = [c_sz[0], c_sz[1], v_sz[0], v_sz[1], flags];

    let srv = |fmt: DXGI_FORMAT| D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: fmt,
        ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            Texture2D: D3D12_TEX2D_SRV { MipLevels: 1, ..Default::default() },
        },
    };
    let uav = |fmt: DXGI_FORMAT| D3D12_UNORDERED_ACCESS_VIEW_DESC {
        Format: fmt,
        ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
        Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
            Texture2D: D3D12_TEX2D_UAV::default(),
        },
    };

    let mut to_uav = Vec::with_capacity(2);
    let mut to_srv = Vec::with_capacity(2);
    if let Some(ref c) = c_out {
        let [enter, leave] = crate::barriers::srv_to_uav_around(c);
        to_uav.push(enter);
        to_srv.push(leave);
        list.keep(c);
    }
    if let Some(ref v) = v_out {
        let [enter, leave] = crate::barriers::srv_to_uav_around(v);
        to_uav.push(enter);
        to_srv.push(leave);
        list.keep(v);
    }

    let raw = list.raw();
    // SAFETY: live device, open list, valid descriptors and barriers.
    unsafe {
        let step = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize;
        let start = heap.GetCPUDescriptorHandleForHeapStart().ptr;
        let at = |i: usize| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: start + i * step };

        let (ct, cf, _) = c_in.unwrap_or(fallback_in);
        let (vt, vf, _) = v_in.unwrap_or(fallback_in);
        device.CreateShaderResourceView(ct, Some(&srv(cf)), at(0));
        device.CreateShaderResourceView(vt, Some(&srv(vf)), at(1));

        let (co, cof) = c_out.as_ref().zip(c_in).map_or((fallback_out, fallback_out_fmt), |(t, (_, f, _))| (t, f));
        let (vo, vof) = v_out.as_ref().zip(v_in).map_or((fallback_out, fallback_out_fmt), |(t, (_, f, _))| (t, f));
        device.CreateUnorderedAccessView(co, None::<&ID3D12Resource>, Some(&uav(cof)), at(2));
        device.CreateUnorderedAccessView(vo, None::<&ID3D12Resource>, Some(&uav(vof)), at(3));

        crate::barriers::record_textures(raw, &to_uav);
        raw.SetDescriptorHeaps(&[Some(heap.clone())]);
        raw.SetComputeRootSignature(&pass.root);
        raw.SetPipelineState(&pass.pso);
        raw.SetComputeRoot32BitConstants(0, CONSTANTS, constants.as_ptr().cast(), 0);
        raw.SetComputeRootDescriptorTable(1, heap.GetGPUDescriptorHandleForHeapStart());
        raw.Dispatch(dispatch[0].div_ceil(GROUP), dispatch[1].div_ceil(GROUP), 1);
        crate::barriers::record_textures(raw, &to_srv);
    }
    list.keep(&heap);

    Some(SanitizedPair { color: c_out, vectors: v_out })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_shader_compiles_without_embedded_root_signature() {
        assert!(!SOURCE.contains("[RootSignature"));
        let code = crate::host::compile(SOURCE, s!("main"), s!("cs_5_1"))
            .expect("sanitize HLSL must compile under cs_5_1");
        assert!(!code.is_empty());
    }

    #[test]
    fn float_format_filters_only_float_formats() {
        assert_eq!(float_format(DXGI_FORMAT_R16G16B16A16_FLOAT), Some(DXGI_FORMAT_R16G16B16A16_FLOAT));
        assert_eq!(float_format(DXGI_FORMAT_R16G16_TYPELESS), Some(DXGI_FORMAT_R16G16_FLOAT));
        assert_eq!(float_format(DXGI_FORMAT_R11G11B10_FLOAT), Some(DXGI_FORMAT_R11G11B10_FLOAT));
        assert_eq!(float_format(DXGI_FORMAT_R8G8B8A8_UNORM), None);
        assert_eq!(float_format(DXGI_FORMAT_R32_UINT), None);
    }

    #[test]
    fn reusable_allows_smaller_input_up_to_half_area() {
        assert!(reusable([1920, 1080], [1920, 1080]));
        assert!(reusable([1920, 1080], [1600, 900]));
        assert!(!reusable([1920, 1080], [960, 540]));
        assert!(!reusable([1280, 720], [1920, 1080]));
    }
}
