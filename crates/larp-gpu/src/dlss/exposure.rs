//! Temporally smoothed log-luminance scene exposure compute pass for DLSS
//! (`LARP_DLSS_SCENE_EXPOSURE`, default ON).
//!
//! Computes a 1x1 `R32_FLOAT` exposure texture from the HDR color buffer when the title does
//! not supply an `ExposureTexture`, curing dark trailing specks under moving night headlights
//! without blowing out daytime scenes.
//!
//! Two tiny static compute passes (root signatures serialized in Rust, zero `[RootSignature]`
//! in HLSL):
//! 1. `REDUCE_SOURCE`: 16x16 groups sample a strided 256x256 grid of the HDR color buffer and
//!    accumulate finite log2-luminance sums and valid sample counts into a 16x16 `R32G32_FLOAT`
//!    scratch texture.
//! 2. `RESOLVE_SOURCE`: a single thread averages the 16x16 tiles, converts geometric mean
//!    luminance to exposure scale `KEY / max(avg_luma, 0.01)` clamped to `[0.125, 8.0]`, and
//!    temporally smooths into the persistent 1x1 `R32_FLOAT` exposure texture (snapping on reset).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::s;

use crate::host::{HostList, transition};

const TILES: u32 = 16;
const HEAPS: usize = 16;
const VIEWS: u32 = 4; // t0 color_in, u0 tile_grid, t1 tile_grid_srv, u1 exposure_1x1
const CONSTANTS: u32 = 4;
const REST: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;

/// Static HLSL compute pass 1: strided log2-luminance reduction into 16x16 `R32G32_FLOAT`.
pub(crate) const REDUCE_SOURCE: &str = r#"
cbuffer Constants : register(b0)
{
    uint width;
    uint height;
    float alpha;
    uint reset;
};

Texture2D<float4> color_in : register(t0);
RWTexture2D<float2> tile_out : register(u0);

groupshared float gs_log_sum[256];
groupshared float gs_count[256];

bool is_finite_f32(float v)
{
    return (asuint(v) & 0x7f800000u) != 0x7f800000u;
}

[numthreads(16, 16, 1)]
void main(uint3 gid : SV_GroupID, uint3 gtid : SV_GroupThreadID, uint lane : SV_GroupIndex)
{
    uint2 grid = uint2(gid.xy * 16u + gtid.xy);
    uint2 px = uint2((grid.x * width) / 256u, (grid.y * height) / 256u);
    px = min(px, uint2(max(width, 1u) - 1u, max(height, 1u) - 1u));

    float3 rgb = color_in.Load(int3(px, 0)).rgb;
    float contrib = 0.0;
    float valid = 0.0;
    if (is_finite_f32(rgb.x) && is_finite_f32(rgb.y) && is_finite_f32(rgb.z))
    {
        float3 safe = clamp(rgb, 0.0, 65000.0);
        float luma = dot(safe, float3(0.2126, 0.7152, 0.0722));
        if (luma > 1e-4)
        {
            contrib = log2(luma);
            valid = 1.0;
        }
    }
    gs_log_sum[lane] = contrib;
    gs_count[lane] = valid;
    GroupMemoryBarrierWithGroupSync();

    [unroll] for (uint stride = 128u; stride > 0u; stride >>= 1u)
    {
        if (lane < stride)
        {
            gs_log_sum[lane] += gs_log_sum[lane + stride];
            gs_count[lane] += gs_count[lane + stride];
        }
        GroupMemoryBarrierWithGroupSync();
    }

    if (lane == 0u)
    {
        tile_out[gid.xy] = float2(gs_log_sum[0], gs_count[0]);
    }
}
"#;

/// Static HLSL compute pass 2: temporal smoothing into 1x1 `R32_FLOAT` DLSS exposure texture.
pub(crate) const RESOLVE_SOURCE: &str = r#"
cbuffer Constants : register(b0)
{
    uint width;
    uint height;
    float alpha;
    uint reset;
};

Texture2D<float2> tile_in : register(t1);
RWTexture2D<float> exposure_out : register(u1);

bool is_finite_f32(float v)
{
    return (asuint(v) & 0x7f800000u) != 0x7f800000u;
}

[numthreads(1, 1, 1)]
void main(uint3 id : SV_DispatchThreadID)
{
    float log_sum = 0.0;
    float count = 0.0;
    [loop] for (uint y = 0u; y < 16u; ++y)
    {
        [loop] for (uint x = 0u; x < 16u; ++x)
        {
            float2 tile = tile_in.Load(int3(x, y, 0));
            log_sum += tile.x;
            count += tile.y;
        }
    }

    float target = 1.0;
    if (count > 1.0)
    {
        float avg_log = clamp(log_sum / count, -12.0, 12.0);
        float geo_luma = exp2(avg_log);
        // Middle-grey key (0.18) scaled for scene-referred HDR, bounded to safe day/night limits.
        target = clamp(0.18 / max(geo_luma, 0.015), 0.125, 8.0);
    }

    float prev = exposure_out[uint2(0, 0)];
    if (reset != 0u || !is_finite_f32(prev) || prev < 0.0625 || prev > 16.0)
    {
        exposure_out[uint2(0, 0)] = target;
    }
    else
    {
        exposure_out[uint2(0, 0)] = lerp(prev, target, saturate(alpha));
    }
}
"#;

/// Kill switch: `LARP_DLSS_SCENE_EXPOSURE` (default ON; `0`/`off`/`false`/`no` disables).
pub(crate) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::perf_flags::parse_default_on_flag(std::env::var_os("LARP_DLSS_SCENE_EXPOSURE").as_deref());
        tracing::info!(on, "DLSS: dynamic log-luminance scene exposure (LARP_DLSS_SCENE_EXPOSURE)");
        on
    })
}

/// Computes the temporal smoothing weight `alpha` from frame time `frame_ms` (exponential ~180 ms time constant).
pub(crate) fn temporal_alpha(frame_ms: f32) -> f32 {
    let dt = if frame_ms.is_finite() && frame_ms > 0.0 {
        frame_ms.clamp(1.0, 250.0)
    } else {
        16.667
    };
    (1.0 - (-dt / 180.0).exp()).clamp(0.02, 0.85)
}

struct Passes {
    root: ID3D12RootSignature,
    reduce: ID3D12PipelineState,
    resolve: ID3D12PipelineState,
}
// SAFETY: D3D12 root signatures and pipeline states are free-threaded.
unsafe impl Send for Passes {}
// SAFETY: as above.
unsafe impl Sync for Passes {}

static PASSES: OnceLock<Option<Passes>> = OnceLock::new();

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
    // SAFETY: `desc` points to live stack arrays for serialization.
    unsafe {
        let mut blob = None;
        D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None)?;
        let blob = blob.ok_or_else(windows::core::Error::empty)?;
        let bytes = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
        device.CreateRootSignature(0, bytes)
    }
}

fn passes(device: &ID3D12Device) -> Option<&'static Passes> {
    PASSES.get_or_init(|| {
        let reduce_code = crate::host::compile(REDUCE_SOURCE, s!("main"), s!("cs_5_1"))
            .map_err(|e| tracing::warn!(error = %e, "DLSS exposure: reduce shader failed to compile"))
            .ok()?;
        let resolve_code = crate::host::compile(RESOLVE_SOURCE, s!("main"), s!("cs_5_1"))
            .map_err(|e| tracing::warn!(error = %e, "DLSS exposure: resolve shader failed to compile"))
            .ok()?;
        let root = build_root_signature(device)
            .map_err(|e| tracing::warn!(error = %e, "DLSS exposure: root signature failed"))
            .ok()?;
        // SAFETY: valid root signature and compiled DXBC shaders.
        let make_pso = |code: &[u8]| unsafe {
            device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE {
                    pShaderBytecode: code.as_ptr().cast(),
                    BytecodeLength: code.len(),
                },
                ..Default::default()
            })
        };
        let reduce = make_pso(&reduce_code)
            .map_err(|e| tracing::warn!(error = %e, "DLSS exposure: reduce PSO failed"))
            .ok()?;
        let resolve = make_pso(&resolve_code)
            .map_err(|e| tracing::warn!(error = %e, "DLSS exposure: resolve PSO failed"))
            .ok()?;
        Some(Passes { root, reduce, resolve })
    })
    .as_ref()
}

struct Targets {
    tiles: ID3D12Resource,
    exposure: ID3D12Resource,
    needs_reset: bool,
}
// SAFETY: D3D12 resources are free-threaded.
unsafe impl Send for Targets {}

static TARGETS: Mutex<Option<Targets>> = Mutex::new(None);

struct HeapRing(Vec<ID3D12DescriptorHeap>);
// SAFETY: descriptor heaps are handed out round-robin.
unsafe impl Send for HeapRing {}
static HEAP_RING: Mutex<HeapRing> = Mutex::new(HeapRing(Vec::new()));
static NEXT_HEAP: AtomicUsize = AtomicUsize::new(0);

/// Retires persistent exposure targets behind the GPU fence on context reset/teardown.
pub(crate) fn clear() {
    if let Some(old) = TARGETS.lock().unwrap_or_else(|e| e.into_inner()).take() {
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

fn make_tex(device: &ID3D12Device, size: [u32; 2], format: DXGI_FORMAT) -> Option<ID3D12Resource> {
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
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: plain committed texture creation in REST.
    unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, REST, None, &mut made) }.ok()?;
    let tex = made?;
    crate::hostmem::committed(crate::hostmem::Pool::Sharpen, &heap, &tex);
    Some(tex)
}

/// Records the dynamic log-luminance exposure pass for HDR `color` and returns the
/// 1x1 `R32_FLOAT` exposure texture in `NON_PIXEL_SHADER_RESOURCE` state.
pub(crate) fn record(
    list: &HostList,
    color: &ID3D12Resource,
    render: [u32; 2],
    frame_ms: f32,
    reset: bool,
) -> Option<ID3D12Resource> {
    if !enabled() || render.contains(&0) {
        return None;
    }
    // SAFETY: live D3D12 resource.
    let desc = unsafe { color.GetDesc() };
    let color_fmt = super::sanitize::float_format(desc.Format)?;
    if desc.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D
        || desc.SampleDesc.Count != 1
        || desc.Width < u64::from(render[0])
        || desc.Height < render[1]
    {
        return None;
    }

    let device = &crate::host::host()?.device;
    let passes = passes(device)?;
    let heap = acquire_heap(device)?;

    let (tiles, exposure, do_reset) = {
        let mut guard = TARGETS.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            let tiles = make_tex(device, [TILES, TILES], DXGI_FORMAT_R32G32_FLOAT)?;
            let exposure = make_tex(device, [1, 1], DXGI_FORMAT_R32_FLOAT)?;
            *guard = Some(Targets { tiles, exposure, needs_reset: true });
        }
        let t = guard.as_mut()?;
        let do_reset = reset || t.needs_reset;
        t.needs_reset = false;
        (t.tiles.clone(), t.exposure.clone(), do_reset)
    };

    let constants = [
        render[0],
        render[1],
        temporal_alpha(frame_ms).to_bits(),
        u32::from(do_reset),
    ];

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

    let raw = list.raw();
    // SAFETY: live device, open list, valid descriptors and barriers.
    unsafe {
        let step = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize;
        let start = heap.GetCPUDescriptorHandleForHeapStart().ptr;
        let at = |i: usize| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: start + i * step };

        device.CreateShaderResourceView(color, Some(&srv(color_fmt)), at(0));
        device.CreateShaderResourceView(&tiles, Some(&srv(DXGI_FORMAT_R32G32_FLOAT)), at(1));
        device.CreateUnorderedAccessView(&tiles, None::<&ID3D12Resource>, Some(&uav(DXGI_FORMAT_R32G32_FLOAT)), at(2));
        device.CreateUnorderedAccessView(&exposure, None::<&ID3D12Resource>, Some(&uav(DXGI_FORMAT_R32_FLOAT)), at(3));

        raw.ResourceBarrier(&[
            transition(&tiles, REST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS),
            transition(&exposure, REST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS),
        ]);
        raw.SetDescriptorHeaps(&[Some(heap.clone())]);
        raw.SetComputeRootSignature(&passes.root);
        raw.SetPipelineState(&passes.reduce);
        raw.SetComputeRoot32BitConstants(0, CONSTANTS, constants.as_ptr().cast(), 0);
        raw.SetComputeRootDescriptorTable(1, heap.GetGPUDescriptorHandleForHeapStart());
        raw.Dispatch(TILES, TILES, 1);

        raw.ResourceBarrier(&[transition(&tiles, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, REST)]);
        raw.SetPipelineState(&passes.resolve);
        raw.Dispatch(1, 1, 1);
        raw.ResourceBarrier(&[transition(&exposure, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, REST)]);
    }

    list.keep(&heap);
    list.keep(&tiles);
    list.keep(&exposure);
    Some(exposure)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exposure_shaders_compile_without_embedded_root_signature() {
        assert!(!REDUCE_SOURCE.contains("[RootSignature"));
        assert!(!RESOLVE_SOURCE.contains("[RootSignature"));
        let r1 = crate::host::compile(REDUCE_SOURCE, s!("main"), s!("cs_5_1"))
            .expect("exposure reduce HLSL must compile under cs_5_1");
        let r2 = crate::host::compile(RESOLVE_SOURCE, s!("main"), s!("cs_5_1"))
            .expect("exposure resolve HLSL must compile under cs_5_1");
        assert!(!r1.is_empty() && !r2.is_empty());
    }

    #[test]
    fn temporal_alpha_behaves_smoothly_across_frame_times() {
        let a30 = temporal_alpha(33.333);
        let a60 = temporal_alpha(16.667);
        assert!(a30 > a60);
        assert!((0.05..=0.25).contains(&a60));
        assert_eq!(temporal_alpha(f32::NAN), temporal_alpha(16.667));
        assert_eq!(temporal_alpha(-5.0), temporal_alpha(16.667));
    }
}
