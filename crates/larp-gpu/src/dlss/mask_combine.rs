//! Fused D3D12 compute combiner for DLSS Super Resolution & Ray Reconstruction bias masks.
//!
//! - **DLSS Super Resolution**: combines the title's reactive and transparency masks into a
//!   binary thresholded `R8_UNORM` mask (`r >= 0.25 || t >= 0.5 ? 1.0 : 0.0`) for
//!   `DLSS.Input.Bias.Current.Color.Mask`, eliminating taillight/sign/glass ghosting without
//!   passing sub-threshold flat-wall shimmer.
//! - **DLSS Ray Reconstruction**: produces a continuous `[0, 1]` bias mask with a 3x3
//!   spatial-contrast firefly guard (`luma > 4.0 && luma > max(neighbor_mean * 2.5, 2.0)`).
//!
//! Root signatures are serialized in Rust via `D3D12SerializeRootSignature` (no `[RootSignature]`
//! attribute in HLSL) for full Linux/Proton compatibility.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::{Interface, s};

use crate::host::HostList;
use crate::object::This;

const GROUP: u32 = 8;
const RING: usize = 4;
const HEAPS: usize = 16;
const VIEWS: u32 = 4; // t0..t2 SRV + u0 UAV
const CONSTANTS: u32 = 9;
const REST: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;

const FLAG_TRANSPARENCY_ALPHA: u32 = 1 << 0;
const FLAG_NO_REACTIVE: u32 = 1 << 1;
const FLAG_NO_TRANSPARENCY: u32 = 1 << 2;
const FLAG_CONTINUOUS_RR: u32 = 1 << 3;
const FLAG_USE_COLOR_FIREFLY: u32 = 1 << 4;

/// Static HLSL compute shader source (no embedded `[RootSignature]`).
pub(crate) const SOURCE: &str = r#"
cbuffer Constants : register(b0)
{
    uint width;
    uint height;
    uint r_max_x;
    uint r_max_y;
    uint t_max_x;
    uint t_max_y;
    uint c_max_x;
    uint c_max_y;
    uint flags;
};

static const uint FLAG_TRANSPARENCY_ALPHA = 1u << 0;
static const uint FLAG_NO_REACTIVE        = 1u << 1;
static const uint FLAG_NO_TRANSPARENCY    = 1u << 2;
static const uint FLAG_CONTINUOUS_RR      = 1u << 3;
static const uint FLAG_USE_COLOR_FIREFLY  = 1u << 4;

Texture2D<float4> reactive_in : register(t0);
Texture2D<float4> transparency_in : register(t1);
Texture2D<float4> color_in : register(t2);
RWTexture2D<unorm float> mask_out : register(u0);

bool is_finite_f32(float v)
{
    return (asuint(v) & 0x7f800000u) != 0x7f800000u;
}

float clean_mask(float v)
{
    return is_finite_f32(v) ? saturate(v) : 0.0;
}

float clean_hdr_channel(float v)
{
    if (!is_finite_f32(v))
    {
        uint bits = asuint(v);
        bool is_pos_inf = (bits == 0x7f800000u);
        return is_pos_inf ? 65000.0 : 0.0;
    }
    return v > 0.0 ? min(v, 65000.0) : 0.0;
}

float hdr_luma(float4 c)
{
    float3 rgb = float3(clean_hdr_channel(c.x), clean_hdr_channel(c.y), clean_hdr_channel(c.z));
    return dot(rgb, float3(0.2126, 0.7152, 0.0722));
}

[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID)
{
    if (id.x >= width || id.y >= height)
        return;

    uint2 rq = min(id.xy, uint2(r_max_x, r_max_y));
    uint2 tq = min(id.xy, uint2(t_max_x, t_max_y));

    float r = (flags & FLAG_NO_REACTIVE) != 0u ? 0.0 : clean_mask(reactive_in.Load(int3(rq, 0)).x);
    float4 ts = transparency_in.Load(int3(tq, 0));
    float t = (flags & FLAG_NO_TRANSPARENCY) != 0u ? 0.0 : clean_mask(ts.x);
    if ((flags & (FLAG_TRANSPARENCY_ALPHA | FLAG_NO_TRANSPARENCY)) == FLAG_TRANSPARENCY_ALPHA)
        t = max(t, clean_mask(ts.w));

    if ((flags & FLAG_CONTINUOUS_RR) != 0u)
    {
        float firefly = 0.0;
        if ((flags & FLAG_USE_COLOR_FIREFLY) != 0u)
        {
            uint2 cq = min(id.xy, uint2(c_max_x, c_max_y));
            float luma = hdr_luma(color_in.Load(int3(cq, 0)));
            if (luma > 4.0)
            {
                float n_sum = 0.0;
                uint n_cnt = 0u;
                int2 ci = int2(cq);
                int2 c_max = int2(int(min(c_max_x, width - 1u)), int(min(c_max_y, height - 1u)));
                [unroll] for (int dy = -1; dy <= 1; ++dy)
                {
                    [unroll] for (int dx = -1; dx <= 1; ++dx)
                    {
                        if (dx == 0 && dy == 0)
                            continue;
                        int2 nq = ci + int2(dx, dy);
                        if (nq.x < 0 || nq.y < 0 || nq.x > c_max.x || nq.y > c_max.y)
                            continue;
                        n_sum += hdr_luma(color_in.Load(int3(nq, 0)));
                        n_cnt += 1u;
                    }
                }
                if (n_cnt > 0u)
                {
                    float neighbor_mean = n_sum / float(n_cnt);
                    if (luma > max(neighbor_mean * 2.5, 2.0))
                    {
                        float ratio = luma / max(neighbor_mean, 0.25);
                        float contrast = saturate((ratio - 2.5) / 1.5);
                        firefly = saturate((luma - 4.0) / 12.0) * 0.85 * contrast;
                    }
                }
            }
        }
        mask_out[id.xy] = saturate(max(max(r, t), firefly));
    }
    else
    {
        // Binary thresholded bias mask for DLSS Super Resolution:
        // taillights and glowing signs write faint reactive values (>= 0.25),
        // while sub-threshold wall noise stays 0.0 to avoid flat-surface shimmer.
        mask_out[id.xy] = (r >= 0.25 || t >= 0.5) ? 1.0 : 0.0;
    }
}
"#;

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
            NumDescriptors: 3,
            BaseShaderRegister: 0,
            RegisterSpace: 0,
            OffsetInDescriptorsFromTableStart: 0,
        },
        D3D12_DESCRIPTOR_RANGE {
            RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_UAV,
            NumDescriptors: 1,
            BaseShaderRegister: 0,
            RegisterSpace: 0,
            OffsetInDescriptorsFromTableStart: 3,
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
    // SAFETY: `desc` points to live stack arrays for the duration of serialization.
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
                tracing::warn!(error = %e, "DLSS: mask combiner shader failed to compile");
                return None;
            }
        };
        let root = match build_root_signature(device) {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!(error = %e, "DLSS: mask combiner root signature failed");
                return None;
            }
        };
        // SAFETY: valid root signature and compiled DXBC bytecode.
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
                tracing::warn!(error = %e, "DLSS: mask combiner PSO failed");
                None
            }
        }
    })
    .as_ref()
}

struct MaskTarget {
    size: [u32; 2],
    compute: bool,
    next: usize,
    textures: Vec<ID3D12Resource>,
}
// SAFETY: D3D12 resources are free-threaded.
unsafe impl Send for MaskTarget {}

static TARGETS: Mutex<Vec<MaskTarget>> = Mutex::new(Vec::new());

struct HeapRing(Vec<ID3D12DescriptorHeap>);
// SAFETY: descriptor heaps are handed out round-robin across lists.
unsafe impl Send for HeapRing {}
static HEAP_RING: Mutex<HeapRing> = Mutex::new(HeapRing(Vec::new()));
static NEXT_HEAP: AtomicUsize = AtomicUsize::new(0);

/// Retires pooled mask textures behind the GPU fence on context teardown / reset.
pub(crate) fn clear() {
    let old = std::mem::take(&mut *TARGETS.lock().unwrap_or_else(|e| e.into_inner()));
    if !old.is_empty() {
        crate::host::retire(old);
    }
}

/// Maps a mask or HDR color texture format to `(srv_format, has_alpha_channel)`.
pub(crate) fn srv_format_and_alpha(format: DXGI_FORMAT) -> Option<(DXGI_FORMAT, bool)> {
    Some(match format {
        DXGI_FORMAT_R8_TYPELESS | DXGI_FORMAT_R8_UNORM => (DXGI_FORMAT_R8_UNORM, false),
        DXGI_FORMAT_R16_TYPELESS | DXGI_FORMAT_R16_FLOAT => (DXGI_FORMAT_R16_FLOAT, false),
        DXGI_FORMAT_R16_UNORM => (DXGI_FORMAT_R16_UNORM, false),
        DXGI_FORMAT_R32_TYPELESS | DXGI_FORMAT_R32_FLOAT => (DXGI_FORMAT_R32_FLOAT, false),
        DXGI_FORMAT_R8G8_TYPELESS | DXGI_FORMAT_R8G8_UNORM => (DXGI_FORMAT_R8G8_UNORM, false),
        DXGI_FORMAT_R16G16_TYPELESS | DXGI_FORMAT_R16G16_FLOAT => (DXGI_FORMAT_R16G16_FLOAT, false),
        DXGI_FORMAT_R16G16_UNORM => (DXGI_FORMAT_R16G16_UNORM, false),
        DXGI_FORMAT_R32G32_TYPELESS | DXGI_FORMAT_R32G32_FLOAT => (DXGI_FORMAT_R32G32_FLOAT, false),
        DXGI_FORMAT_R11G11B10_FLOAT => (DXGI_FORMAT_R11G11B10_FLOAT, false),
        DXGI_FORMAT_R8G8B8A8_TYPELESS
        | DXGI_FORMAT_R8G8B8A8_UNORM
        | DXGI_FORMAT_R8G8B8A8_UNORM_SRGB => (DXGI_FORMAT_R8G8B8A8_UNORM, true),
        DXGI_FORMAT_B8G8R8A8_TYPELESS
        | DXGI_FORMAT_B8G8R8A8_UNORM
        | DXGI_FORMAT_B8G8R8A8_UNORM_SRGB => (DXGI_FORMAT_B8G8R8A8_UNORM, true),
        DXGI_FORMAT_R10G10B10A2_TYPELESS | DXGI_FORMAT_R10G10B10A2_UNORM => {
            (DXGI_FORMAT_R10G10B10A2_UNORM, true)
        }
        DXGI_FORMAT_R16G16B16A16_TYPELESS | DXGI_FORMAT_R16G16B16A16_FLOAT => {
            (DXGI_FORMAT_R16G16B16A16_FLOAT, true)
        }
        DXGI_FORMAT_R16G16B16A16_UNORM => (DXGI_FORMAT_R16G16B16A16_UNORM, true),
        DXGI_FORMAT_R32G32B32A32_TYPELESS | DXGI_FORMAT_R32G32B32A32_FLOAT => {
            (DXGI_FORMAT_R32G32B32A32_FLOAT, true)
        }
        _ => return None,
    })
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

fn acquire_target(device: &ID3D12Device, size: [u32; 2], compute: bool) -> Option<ID3D12Resource> {
    let mut pool = TARGETS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(t) = pool
        .iter_mut()
        .find(|t| t.compute == compute && t.size[0] >= size[0] && t.size[1] >= size[1])
    {
        let tex = t.textures[t.next % t.textures.len()].clone();
        t.next = t.next.wrapping_add(1);
        return Some(tex);
    }
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: u64::from(size[0]),
        Height: size[1],
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_R8_UNORM,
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
    // Replace any smaller entry for the same queue type behind the GPU fence.
    if let Some(pos) = pool.iter().position(|t| t.compute == compute) {
        let old = pool.swap_remove(pos);
        crate::host::retire(old);
    }
    let first = textures[0].clone();
    pool.push(MaskTarget { size, compute, next: 1, textures });
    Some(first)
}

/// Legacy D3D12 state transition pair when a title mask's stated FidelityFX state
/// lacks compute-shader read access (e.g. left in `UNORDERED_ACCESS` by the title's mask pass).
pub(crate) fn compute_read_transition(stated_ffx_state: u32) -> Option<(u32, u32)> {
    const FFX_STATE_COMPUTE_READ: u32 = crate::ffx::STATE_COMPUTE_READ;
    if stated_ffx_state & FFX_STATE_COMPUTE_READ != 0 {
        return None;
    }
    let from = crate::fsr::legacy_state(stated_ffx_state);
    let to = crate::fsr::legacy_state(FFX_STATE_COMPUTE_READ);
    (from != to).then_some((from, to))
}

/// Records the binary thresholded bias mask (`r >= 0.25 || t >= 0.5`) for DLSS Super Resolution.
///
/// Returns `(bias_mask_ptr, raw_transparency_ptr)` suitable for NGX
/// `DLSS.Input.Bias.Current.Color.Mask` and `TransparencyMask`.
pub(crate) fn record_sr(
    list: &HostList,
    reactive: (This, u32),
    transparency: (This, u32),
    render: [u32; 2],
) -> *mut c_void {
    if !super::upscaler_masks_enabled() || render.contains(&0) {
        return std::ptr::null_mut();
    }
    let same = !reactive.0.is_null() && reactive.0 == transparency.0;
    let masks = [reactive, if same { (std::ptr::null_mut(), 0) } else { transparency }];
    let moves = masks.map(|(m, stated)| {
        (!m.is_null() && crate::resource::host_side(m).is_some())
            .then(|| compute_read_transition(stated))
            .flatten()
    });
    for ((m, _), &step) in masks.iter().zip(&moves) {
        if let Some((from, to)) = step {
            crate::barriers::title_transition(list, *m as usize, u32::MAX, from, to);
        }
    }

    let r_tex = (!masks[0].0.is_null()).then(|| super::input_resource(list, masks[0].0).cloned()).flatten();
    let t_tex = (!masks[1].0.is_null()).then(|| super::input_resource(list, masks[1].0).cloned()).flatten();

    let bias_raw = record_combined(list, r_tex.as_ref(), t_tex.as_ref(), None, render, false)
        .map_or(std::ptr::null_mut(), |tex| {
            let raw = tex.as_raw();
            list.keep(&tex);
            raw
        });

    for ((m, _), &step) in masks.iter().zip(&moves) {
        if let Some((from, to)) = step {
            crate::barriers::title_transition(list, *m as usize, u32::MAX, to, from);
        }
    }

    static LOGGED: [AtomicBool; 2] = [const { AtomicBool::new(false) }; 2];
    let idx = usize::from(bias_raw.is_null());
    if !LOGGED[idx].swap(true, Ordering::Relaxed) {
        tracing::info!(
            reactive = r_tex.is_some(),
            transparency = t_tex.is_some(),
            biased = !bias_raw.is_null(),
            "DLSS SR: thresholded bias mask combiner status (LARP_UPSCALER_MASKS)"
        );
    }

    bias_raw
}

/// Core compute dispatch shared by SR (binary) and RR (continuous + 3x3 firefly guard).
pub(crate) fn record_combined(
    list: &HostList,
    reactive: Option<&ID3D12Resource>,
    transparency: Option<&ID3D12Resource>,
    color: Option<&ID3D12Resource>,
    render: [u32; 2],
    continuous_rr: bool,
) -> Option<ID3D12Resource> {
    if render.contains(&0) {
        return None;
    }
    let inspect = |res: &ID3D12Resource| -> Option<(DXGI_FORMAT, bool, [u32; 2])> {
        // SAFETY: live D3D12 resource.
        let d = unsafe { res.GetDesc() };
        if d.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D || d.SampleDesc.Count != 1 || d.Width == 0 || d.Height == 0 {
            return None;
        }
        let (fmt, has_alpha) = srv_format_and_alpha(d.Format)?;
        Some((fmt, has_alpha, [d.Width as u32, d.Height]))
    };

    let r_info = reactive.and_then(|t| inspect(t).map(|info| (t, info)));
    let t_info = transparency.and_then(|t| inspect(t).map(|info| (t, info)));
    let c_info = if continuous_rr {
        color.and_then(|t| inspect(t).map(|info| (t, info)))
    } else {
        None
    };

    if r_info.is_none() && t_info.is_none() && c_info.is_none() {
        return None;
    }
    let fallback = r_info.or(t_info).or(c_info)?;

    let device = &crate::host::host()?.device;
    let pass = pass(device)?;
    let heap = acquire_heap(device)?;
    let out = acquire_target(device, render, list.is_compute())?;

    let mut flags = 0u32;
    if r_info.is_none() {
        flags |= FLAG_NO_REACTIVE;
    }
    if let Some((_, (_, has_alpha, _))) = t_info {
        if has_alpha {
            flags |= FLAG_TRANSPARENCY_ALPHA;
        }
    } else {
        flags |= FLAG_NO_TRANSPARENCY;
    }
    if continuous_rr {
        flags |= FLAG_CONTINUOUS_RR;
        if c_info.is_some() {
            flags |= FLAG_USE_COLOR_FIREFLY;
        }
    }

    let r_max = r_info.map_or([0, 0], |(_, (_, _, s))| [s[0].saturating_sub(1), s[1].saturating_sub(1)]);
    let t_max = t_info.map_or([0, 0], |(_, (_, _, s))| [s[0].saturating_sub(1), s[1].saturating_sub(1)]);
    let c_max = c_info.map_or([0, 0], |(_, (_, _, s))| [s[0].saturating_sub(1), s[1].saturating_sub(1)]);

    let constants = [
        render[0],
        render[1],
        r_max[0],
        r_max[1],
        t_max[0],
        t_max[1],
        c_max[0],
        c_max[1],
        flags,
    ];

    let srv = |fmt: DXGI_FORMAT| D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: fmt,
        ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            Texture2D: D3D12_TEX2D_SRV { MipLevels: 1, ..Default::default() },
        },
    };
    let uav = D3D12_UNORDERED_ACCESS_VIEW_DESC {
        Format: DXGI_FORMAT_R8_UNORM,
        ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
        Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
            Texture2D: D3D12_TEX2D_UAV::default(),
        },
    };

    let raw = list.raw();
    // SAFETY: live device, command list, resources, and round-robin shader-visible descriptor heap.
    unsafe {
        let step = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize;
        let start = heap.GetCPUDescriptorHandleForHeapStart().ptr;
        let at = |i: usize| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: start + i * step };

        let (rt, (rf, _, _)) = r_info.unwrap_or(fallback);
        let (tt, (tf, _, _)) = t_info.unwrap_or(fallback);
        let (ct, (cf, _, _)) = c_info.unwrap_or(fallback);
        device.CreateShaderResourceView(rt, Some(&srv(rf)), at(0));
        device.CreateShaderResourceView(tt, Some(&srv(tf)), at(1));
        device.CreateShaderResourceView(ct, Some(&srv(cf)), at(2));
        device.CreateUnorderedAccessView(&out, None::<&ID3D12Resource>, Some(&uav), at(3));

        let [enter, leave] = crate::barriers::srv_to_uav_around(&out);
        crate::barriers::record_textures(raw, &[enter]);
        raw.SetDescriptorHeaps(&[Some(heap.clone())]);
        raw.SetComputeRootSignature(&pass.root);
        raw.SetPipelineState(&pass.pso);
        raw.SetComputeRoot32BitConstants(0, CONSTANTS, constants.as_ptr().cast(), 0);
        raw.SetComputeRootDescriptorTable(1, heap.GetGPUDescriptorHandleForHeapStart());
        raw.Dispatch(render[0].div_ceil(GROUP), render[1].div_ceil(GROUP), 1);
        crate::barriers::record_textures(raw, &[leave]);
    }
    list.keep(&heap);
    list.keep(&out);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mask_combine_shader_compiles_without_embedded_root_signature() {
        assert!(!SOURCE.contains("[RootSignature"));
        let code = crate::host::compile(SOURCE, s!("main"), s!("cs_5_1"))
            .expect("mask_combine HLSL must compile under cs_5_1");
        assert!(!code.is_empty());
    }

    #[test]
    fn srv_format_maps_typeless_and_alpha_channels() {
        assert_eq!(srv_format_and_alpha(DXGI_FORMAT_R8_TYPELESS), Some((DXGI_FORMAT_R8_UNORM, false)));
        assert_eq!(srv_format_and_alpha(DXGI_FORMAT_R16_FLOAT), Some((DXGI_FORMAT_R16_FLOAT, false)));
        assert_eq!(
            srv_format_and_alpha(DXGI_FORMAT_R8G8B8A8_UNORM_SRGB),
            Some((DXGI_FORMAT_R8G8B8A8_UNORM, true))
        );
        assert_eq!(
            srv_format_and_alpha(DXGI_FORMAT_R16G16B16A16_TYPELESS),
            Some((DXGI_FORMAT_R16G16B16A16_FLOAT, true))
        );
        assert_eq!(srv_format_and_alpha(DXGI_FORMAT_R32_UINT), None);
    }

    #[test]
    fn compute_read_transition_moves_uav_masks_only_when_needed() {
        assert_eq!(
            compute_read_transition(crate::ffx::STATE_UNORDERED_ACCESS),
            Some((0x8, 0x40))
        );
        assert_eq!(compute_read_transition(crate::ffx::STATE_COMPUTE_READ), None);
    }
}
