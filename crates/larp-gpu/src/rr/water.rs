//! Water surface normals, roughness, and depth guide capture for Ray Reconstruction
//! (`LARP_RR_WATER_GUIDE`, default ON).
//!
//! Because water renders after the primary G-buffer pass, capturing the water ray prepass
//! surface and depth into turn-tagged guide textures prevents Ray Reconstruction from
//! smearing water reflections against seabed normals and roughness.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::s;

use crate::host::{HostList, transition};

pub(super) const SURFACE: DXGI_FORMAT = DXGI_FORMAT_R8G8B8A8_UNORM;
pub(super) const DEPTH: DXGI_FORMAT = DXGI_FORMAT_R32_FLOAT;
const TURNS: u32 = 4;
const GROUP: u32 = 8;
const CONSTANTS: u32 = 4;
const VIEWS: u32 = 4;
const HEAPS: usize = 8;
const REST: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_ALL_SHADER_RESOURCE;

/// Static HLSL compute shader capturing water surface normals + turn-tagged roughness and depth.
pub(crate) const KEEP_SOURCE: &str = r#"
cbuffer Constants : register(b0)
{
    uint width;
    uint height;
    uint turn;
    uint pad0;
};

Texture2D<float4> surface_in : register(t0);
Texture2D<float> depth_in : register(t1);
RWTexture2D<unorm float4> surface_out : register(u0);
RWTexture2D<float> depth_out : register(u1);

[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID)
{
    if (id.x >= width || id.y >= height)
        return;
    float4 s = surface_in[id.xy];
    float d = depth_in[id.xy];
    uint rough6 = min((uint)round(saturate(s.a) * 63.0), 63u);
    uint packed = ((turn & 3u) << 6) | rough6;
    surface_out[id.xy] = float4(saturate(s.rgb), float(packed) / 255.0);
    depth_out[id.xy] = ((asuint(d) & 0x7f800000u) != 0x7f800000u) ? saturate(d) : 0.0;
}
"#;

/// Kill switch: `LARP_RR_WATER_GUIDE` (default ON; `0`/`off`/`false`/`no` disables).
pub(crate) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::perf_flags::parse_default_on_flag(std::env::var_os("LARP_RR_WATER_GUIDE").as_deref());
        tracing::info!(on, "Ray Reconstruction: water surface guide capture (LARP_RR_WATER_GUIDE)");
        on
    })
}

struct Turns {
    view: Option<([u32; 2], u64)>,
    turn: u32,
    left: Option<(u32, u64)>,
    twice: Option<u64>,
}

impl Turns {
    const fn new() -> Self {
        Self { view: None, turn: 0, left: None, twice: None }
    }

    fn wanted(&self, size: [u32; 2], now: u64) -> bool {
        self.view
            .is_some_and(|(view, frame)| view == size && now.saturating_sub(frame) <= super::fresh_frames())
    }

    fn next(&mut self, now: u64) -> Option<u32> {
        if self.left.as_ref().is_some_and(|(_, frame)| *frame == now) {
            self.left = None;
            self.twice = Some(now);
        }
        (self.twice != Some(now)).then(|| {
            self.turn = (self.turn + 1) % TURNS;
            self.turn
        })
    }

    fn take(&mut self, size: [u32; 2], now: u64) -> Option<(u32, u64)> {
        let same = self.view.replace((size, now)).is_some_and(|(view, _)| view == size);
        self.left.take().filter(|_| same)
    }
}

struct Kept {
    size: [u32; 2],
    surface: ID3D12Resource,
    depth: ID3D12Resource,
}

struct WaterState {
    turns: Turns,
    kept: Option<Kept>,
}

impl WaterState {
    fn release(&mut self) -> Option<Kept> {
        self.turns.view = None;
        self.turns.left = None;
        self.kept.take()
    }
}

// SAFETY: D3D12 resources are free-threaded; accessed under `WATER` lock.
unsafe impl Send for WaterState {}

static WATER: Mutex<WaterState> = Mutex::new(WaterState { turns: Turns::new(), kept: None });

fn water_lock() -> std::sync::MutexGuard<'static, WaterState> {
    WATER.lock().unwrap_or_else(|e| e.into_inner())
}

pub(super) fn release() {
    if let Some(kept) = water_lock().release() {
        crate::host::retire(kept);
    }
}

pub(super) fn forget(stale: impl Fn(u64) -> bool) {
    water_lock().turns.left.take_if(|(_, frame)| stale(*frame));
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Bound {
    pub surface: usize,
    pub depth: usize,
}

fn plain(desc: &D3D12_RESOURCE_DESC) -> bool {
    desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D
        && desc.DepthOrArraySize == 1
        && desc.SampleDesc.Count == 1
        && !desc.Flags.contains(D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE)
}

pub(super) fn depth_view(desc: &D3D12_RESOURCE_DESC) -> Option<DXGI_FORMAT> {
    let view = match desc.Format {
        DXGI_FORMAT_R32_TYPELESS | DXGI_FORMAT_R32_FLOAT => DXGI_FORMAT_R32_FLOAT,
        DXGI_FORMAT_R32G8X24_TYPELESS => DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS,
        DXGI_FORMAT_R24G8_TYPELESS => DXGI_FORMAT_R24_UNORM_X8_TYPELESS,
        DXGI_FORMAT_R16_TYPELESS | DXGI_FORMAT_R16_UNORM => DXGI_FORMAT_R16_UNORM,
        _ => return None,
    };
    plain(desc).then_some(view)
}

fn readable(surface: &D3D12_RESOURCE_DESC, depth: &D3D12_RESOURCE_DESC) -> Option<([u32; 2], [DXGI_FORMAT; 2])> {
    let known = plain(surface) && matches!(surface.Format, DXGI_FORMAT_R8G8B8A8_TYPELESS | DXGI_FORMAT_R8G8B8A8_UNORM);
    let same = (surface.Width, surface.Height) == (depth.Width, depth.Height);
    let size = [u32::try_from(surface.Width).ok()?, surface.Height];
    (known && same).then_some((size, [SURFACE, depth_view(depth)?]))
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

struct HeapRing(Vec<ID3D12DescriptorHeap>);
// SAFETY: descriptor heaps are handed out round-robin.
unsafe impl Send for HeapRing {}
static HEAP_RING: Mutex<HeapRing> = Mutex::new(HeapRing(Vec::new()));
static NEXT_HEAP: AtomicUsize = AtomicUsize::new(0);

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
        let code = crate::host::compile(KEEP_SOURCE, s!("main"), s!("cs_5_1"))
            .map_err(|e| tracing::warn!(error = %e, "Ray Reconstruction: water guide shader failed to compile"))
            .ok()?;
        let root = build_root_signature(device)
            .map_err(|e| tracing::warn!(error = %e, "Ray Reconstruction: water guide root signature failed"))
            .ok()?;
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
        }
        .map_err(|e| tracing::warn!(error = %e, "Ray Reconstruction: water guide PSO failed"))
        .ok()?;
        Some(Pass { root, pso })
    })
    .as_ref()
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
    let idx = NEXT_HEAP.fetch_add(1, Relaxed) % ring.0.len();
    Some(ring.0[idx].clone())
}

/// Captures the water prepass surface & depth on `list` for the upcoming Ray Reconstruction frame.
#[allow(dead_code)]
pub(crate) fn keep(list: &HostList, bound: Bound) -> bool {
    if !enabled() || !super::ready() {
        return false;
    }
    match record(list, bound) {
        Ok(recorded) => recorded,
        Err(why) => {
            static SAID: AtomicBool = AtomicBool::new(false);
            if !SAID.swap(true, Relaxed) {
                tracing::info!("Ray Reconstruction: water guide skipped: {why} (said once)");
            }
            false
        }
    }
}

fn record(list: &HostList, bound: Bound) -> Result<bool, String> {
    if list.is_compute() {
        return Err("water prepass ran on compute queue".to_owned());
    }
    let host = crate::host::host().ok_or("host device unavailable")?;
    let copy = |resource: usize| {
        let held = crate::resource::held_texture(resource).ok_or("water texture released")?;
        if crate::resource::alias_of(held.get()).is_some() {
            return Err("water texture is aliased".to_owned());
        }
        crate::resource::host_copy_made(held.get()).ok_or_else(|| "water texture has no host copy".to_owned())
    };
    let (surface, depth) = (copy(bound.surface)?, copy(bound.depth)?);
    // SAFETY: live D3D12 resources.
    let (surface_desc, depth_desc) = unsafe { (surface.texture.GetDesc(), depth.texture.GetDesc()) };
    let (size, views) = readable(&surface_desc, &depth_desc).ok_or("unsupported water texture format or size")?;
    let now = crate::queue::presented() + 1;
    let mut state = water_lock();
    if !state.turns.wanted(size, now) {
        return Ok(false);
    }
    let pass = pass(&host.device).ok_or("water pass unavailable")?;
    let heap = acquire_heap(&host.device).ok_or("water descriptor heap unavailable")?;
    let Some(turn) = state.turns.next(now) else {
        return Err("multiple water views in one frame".to_owned());
    };
    if state.kept.as_ref().is_none_or(|k| k.size != size) {
        if let Some(old) = state.kept.take() {
            crate::host::retire(old);
        }
        let make = |format| {
            super::convert::create_texture(&host.device, size, format)
                .map_err(|e| format!("water guide texture allocation failed: {e}"))
        };
        state.kept = Some(Kept { size, surface: make(SURFACE)?, depth: make(DEPTH)? });
    }
    let kept = state.kept.as_ref().ok_or("missing water target")?;

    let srv = |format: DXGI_FORMAT| D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: format,
        ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            Texture2D: D3D12_TEX2D_SRV { MipLevels: 1, ..Default::default() },
        },
    };
    let uav = |format: DXGI_FORMAT| D3D12_UNORDERED_ACCESS_VIEW_DESC {
        Format: format,
        ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
        Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
            Texture2D: D3D12_TEX2D_UAV::default(),
        },
    };
    let constants = [size[0], size[1], turn, 0];
    let raw = list.raw();
    // SAFETY: live device, open list, valid descriptors and barriers.
    unsafe {
        let step = host
            .device
            .GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize;
        let start = heap.GetCPUDescriptorHandleForHeapStart().ptr;
        let at = |i: usize| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: start + i * step };
        host.device.CreateShaderResourceView(&surface.texture, Some(&srv(views[0])), at(0));
        host.device.CreateShaderResourceView(&depth.texture, Some(&srv(views[1])), at(1));
        host.device.CreateUnorderedAccessView(&kept.surface, None::<&ID3D12Resource>, Some(&uav(SURFACE)), at(2));
        host.device.CreateUnorderedAccessView(&kept.depth, None::<&ID3D12Resource>, Some(&uav(DEPTH)), at(3));

        raw.ResourceBarrier(&[
            transition(&kept.surface, REST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS),
            transition(&kept.depth, REST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS),
        ]);
        raw.SetDescriptorHeaps(&[Some(heap.clone())]);
        raw.SetComputeRootSignature(&pass.root);
        raw.SetPipelineState(&pass.pso);
        raw.SetComputeRoot32BitConstants(0, CONSTANTS, constants.as_ptr().cast(), 0);
        raw.SetComputeRootDescriptorTable(1, heap.GetGPUDescriptorHandleForHeapStart());
        raw.Dispatch(size[0].div_ceil(GROUP), size[1].div_ceil(GROUP), 1);
        raw.ResourceBarrier(&[
            transition(&kept.surface, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, REST),
            transition(&kept.depth, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, REST),
        ]);
    }
    list.keep(&heap);
    list.keep(&kept.surface);
    list.keep(&kept.depth);
    state.turns.left = Some((turn, now));
    Ok(true)
}

pub(crate) struct Taken {
    pub(crate) surface: ID3D12Resource,
    pub(crate) depth: ID3D12Resource,
    pub(crate) turn: u32,
}

pub(super) fn take(size: [u32; 2]) -> Option<Taken> {
    if !enabled() {
        return None;
    }
    let mut state = water_lock();
    let (turn, _frame) = state.turns.take(size, crate::queue::presented() + 1)?;
    let kept = state.kept.as_ref().filter(|k| k.size == size)?;
    Some(Taken {
        surface: kept.surface.clone(),
        depth: kept.depth.clone(),
        turn,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn desc(format: i32, size: [u32; 2]) -> D3D12_RESOURCE_DESC {
        D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: u64::from(size[0]),
            Height: size[1],
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT(format),
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            ..Default::default()
        }
    }

    #[test]
    fn water_keep_shader_compiles_without_embedded_root_signature() {
        assert!(!KEEP_SOURCE.contains("[RootSignature"));
        let code = crate::host::compile(KEEP_SOURCE, s!("main"), s!("cs_5_1"))
            .expect("water keep HLSL must compile under cs_5_1");
        assert!(!code.is_empty());
    }

    #[test]
    fn turns_tracks_single_use_and_rejects_duplicate_views() {
        const VIEW: [u32; 2] = [1712, 960];
        let mut turns = Turns::new();
        assert!(!turns.wanted(VIEW, 1));
        assert_eq!(turns.take(VIEW, 1), None);
        assert!(turns.wanted(VIEW, 2));
        let t1 = turns.next(2).unwrap();
        turns.left = Some((t1, 2));
        assert_eq!(turns.take(VIEW, 2), Some((t1, 2)));
        assert_eq!(turns.take(VIEW, 3), None);
        // Two views in the same frame cancel each other.
        let t2 = turns.next(4).unwrap();
        turns.left = Some((t2, 4));
        assert_eq!(turns.next(4), None);
        assert_eq!(turns.take(VIEW, 4), None);
    }

    #[test]
    fn water_depth_view_accepts_typeless_and_float_depth_formats() {
        assert_eq!(depth_view(&desc(39, [64, 64])), Some(DXGI_FORMAT_R32_FLOAT));
        assert_eq!(depth_view(&desc(19, [64, 64])), Some(DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS));
        assert_eq!(depth_view(&desc(53, [64, 64])), Some(DXGI_FORMAT_R16_UNORM));
        assert_eq!(depth_view(&desc(40, [64, 64])), None);
    }
}
