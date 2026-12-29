//! Planar virtual-depth specular motion vectors for Ray Reconstruction
//! (`LARP_RR_SPECULAR_MV`, default ON).
//!
//! Uses the previous frame's camera pose and the 5x5 filtered reflection ray distance
//! (`motion.hlsl`) to compute pixel-space motion vectors of virtual reflected images
//! behind planar surfaces and water, eliminating reflection smearing during camera and
//! vehicle motion.

use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::s;

use super::{Guides, View, water};
use crate::host::{HostList, transition};

/// Static HLSL compute shader source (no embedded `[RootSignature]`).
pub(crate) const SOURCE: &str = include_str!("motion.hlsl");

const GROUP: u32 = 8;
const CONSTANTS: u32 = 24;
const VIEWS: u32 = 8; // t0..t6 SRV + u0 UAV
const HEAPS: usize = 16;
const REST: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;

/// Kill switch: `LARP_RR_SPECULAR_MV` (default ON; `0`/`off`/`false`/`no` disables).
pub(crate) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::perf_flags::parse_default_on_flag(std::env::var_os("LARP_RR_SPECULAR_MV").as_deref());
        tracing::info!(on, "Ray Reconstruction: planar specular motion vectors (LARP_RR_SPECULAR_MV)");
        on
    })
}

/// Computes the 3x4 transform mapping current camera-space coordinates into the previous
/// camera frame (`current_pos - previous_pos` computed first to preserve small translations).
fn relative(current: View, previous: View) -> [[f32; 4]; 3] {
    std::array::from_fn(|i| {
        let axis = previous.view_to_world[i];
        std::array::from_fn(|j| {
            (0..3)
                .map(|k| {
                    let x = if j == 3 {
                        current.position[k] - previous.position[k]
                    } else {
                        current.view_to_world[j][k]
                    };
                    axis[k] * x
                })
                .sum()
        })
    })
}

fn previous_view(history: Option<(u64, View)>, dispatch: u64, reset: bool) -> Option<View> {
    let (last, view) = history?;
    (!reset && last.checked_add(1) == Some(dispatch)).then_some(view)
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
            NumDescriptors: 7,
            BaseShaderRegister: 0,
            RegisterSpace: 0,
            OffsetInDescriptorsFromTableStart: 0,
        },
        D3D12_DESCRIPTOR_RANGE {
            RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_UAV,
            NumDescriptors: 1,
            BaseShaderRegister: 0,
            RegisterSpace: 0,
            OffsetInDescriptorsFromTableStart: 7,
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
        let code = crate::host::compile(SOURCE, s!("main"), s!("cs_5_1"))
            .map_err(|e| tracing::warn!(error = %e, "Ray Reconstruction: specular motion shader failed to compile"))
            .ok()?;
        let root = build_root_signature(device)
            .map_err(|e| tracing::warn!(error = %e, "Ray Reconstruction: specular motion root signature failed"))
            .ok()?;
        // SAFETY: live root signature and compiled DXBC bytecode.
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
        .map_err(|e| tracing::warn!(error = %e, "Ray Reconstruction: specular motion PSO failed"))
        .ok()?;
        Some(Pass { root, pso })
    })
    .as_ref()
}

struct Target {
    size: [u32; 2],
    texture: ID3D12Resource,
}

#[derive(Default)]
struct State {
    previous: Option<(u64, View)>,
    target: Option<Target>,
}
// SAFETY: D3D12 resources are free-threaded; accessed under `STATE` lock.
unsafe impl Send for State {}

static STATE: Mutex<State> = Mutex::new(State { previous: None, target: None });

struct HeapRing(Vec<ID3D12DescriptorHeap>);
// SAFETY: descriptor heaps are handed out round-robin.
unsafe impl Send for HeapRing {}
static HEAP_RING: Mutex<HeapRing> = Mutex::new(HeapRing(Vec::new()));
static NEXT_HEAP: AtomicUsize = AtomicUsize::new(0);

/// Retires specular motion targets and discards camera history on reset/teardown.
pub(crate) fn clear() {
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    state.previous = None;
    if let Some(old) = state.target.take() {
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
    let idx = NEXT_HEAP.fetch_add(1, Relaxed) % ring.0.len();
    Some(ring.0[idx].clone())
}

fn acquire_output(state: &mut State, device: &ID3D12Device, size: [u32; 2]) -> Option<ID3D12Resource> {
    if let Some(t) = state.target.as_ref().filter(|t| t.size == size) {
        return Some(t.texture.clone());
    }
    if let Some(old) = state.target.take() {
        crate::host::retire(old);
    }
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: u64::from(size[0]),
        Height: size[1],
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_R16G16_FLOAT,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    };
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: plain committed texture creation in REST.
    unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, REST, None, &mut made) }.ok()?;
    let tex = made?;
    crate::hostmem::committed(crate::hostmem::Pool::RayReconstruction, &heap, &tex);
    state.target = Some(Target { size, texture: tex.clone() });
    Some(tex)
}

pub(crate) struct Inputs<'a> {
    pub dispatch: u64,
    pub reset: bool,
    pub render: [u32; 2],
    pub projection: Option<[[f32; 4]; 4]>,
    pub scale: [f32; 2],
    pub depth: &'a ID3D12Resource,
    pub vectors: &'a ID3D12Resource,
    pub glass: Option<&'a ID3D12Resource>,
}

/// Records planar specular motion vectors (`R16G16_FLOAT`) for `guides` when RR hit distance
/// and consecutive camera poses are available.
pub(crate) fn record(list: &HostList, guides: &Guides, input: Inputs<'_>) -> Option<ID3D12Resource> {
    if !enabled() || list.is_compute() || !guides.converted || guides.specular_mv.is_some() {
        return None;
    }
    let hit = guides.hit.as_ref()?;
    let current = guides.view.filter(|v| v.scale.iter().all(|s| s.is_finite() && *s > 0.0));
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let old = previous_view(state.previous.take(), input.dispatch, input.reset);
    state.previous = current.map(|v| (input.dispatch, v));

    let [w, h] = input.render;
    if w == 0 || h == 0 {
        return None;
    }
    // SAFETY: live D3D12 resources borrowed from the upscaler dispatch.
    let (depth_desc, vec_desc) = unsafe { (input.depth.GetDesc(), input.vectors.GetDesc()) };
    let depth_fmt = water::depth_view(&depth_desc)?;
    if depth_desc.Width < u64::from(w)
        || depth_desc.Height < h
        || vec_desc.Width < u64::from(w)
        || vec_desc.Height < h
        || vec_desc.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D
        || vec_desc.DepthOrArraySize != 1
        || vec_desc.SampleDesc.Count != 1
        || vec_desc.Flags.contains(D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE)
    {
        return None;
    }
    let vec_fmt = match vec_desc.Format {
        DXGI_FORMAT_R16G16_TYPELESS | DXGI_FORMAT_R16G16_FLOAT => DXGI_FORMAT_R16G16_FLOAT,
        DXGI_FORMAT_R32G32_TYPELESS | DXGI_FORMAT_R32G32_FLOAT => DXGI_FORMAT_R32G32_FLOAT,
        _ => return None,
    };

    let host = crate::host::host()?;
    let pass = pass(&host.device)?;
    let heap = acquire_heap(&host.device)?;
    let output = acquire_output(&mut state, &host.device, input.render)?;
    drop(state);

    let water_guide = guides.water.as_ref();
    let glass_info = input.glass.and_then(|g| {
        // SAFETY: live texture.
        let d = unsafe { g.GetDesc() };
        let (fmt, _) = crate::dlss::mask_combine::srv_format_and_alpha(d.Format)?;
        (d.Width >= u64::from(w) && d.Height >= h).then_some((g, fmt))
    });

    let mut words = [0u32; CONSTANTS as usize];
    words[0] = w;
    words[1] = h;
    words[2] = 1u32
        | (u32::from(water_guide.is_some()) << 1)
        | (u32::from(water_guide.is_some()) << 2)
        | (u32::from(glass_info.is_some()) << 4);
    words[3] = water_guide.map_or(0, |wg| wg.turn);

    if let (Some(now), Some(before), Some(proj)) = (current, old, input.projection)
        && input.scale.iter().all(|s| s.is_finite() && *s != 0.0)
    {
        words[2] |= 8u32;
        words[4..6].copy_from_slice(&input.scale.map(f32::to_bits));
        words[6..8].copy_from_slice(&[proj[2][2].to_bits(), proj[3][2].to_bits()]);
        words[8..10].copy_from_slice(&now.scale.map(f32::to_bits));
        words[10..12].copy_from_slice(&before.scale.map(f32::to_bits));
        for (row, dst) in relative(now, before).iter().zip(words[12..].chunks_exact_mut(4)) {
            dst.copy_from_slice(&row.map(f32::to_bits));
        }
    }

    let srv = |fmt: DXGI_FORMAT| D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: fmt,
        ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            Texture2D: D3D12_TEX2D_SRV { MipLevels: 1, ..Default::default() },
        },
    };
    let uav = D3D12_UNORDERED_ACCESS_VIEW_DESC {
        Format: DXGI_FORMAT_R16G16_FLOAT,
        ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
        Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
            Texture2D: D3D12_TEX2D_UAV::default(),
        },
    };

    let raw = list.raw();
    // SAFETY: live device, open list, valid descriptors and barriers.
    unsafe {
        let step = host
            .device
            .GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize;
        let start = heap.GetCPUDescriptorHandleForHeapStart().ptr;
        let at = |i: usize| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: start + i * step };

        host.device.CreateShaderResourceView(&guides.normals, Some(&srv(DXGI_FORMAT_R16G16B16A16_FLOAT)), at(0));
        host.device.CreateShaderResourceView(input.depth, Some(&srv(depth_fmt)), at(1));
        host.device.CreateShaderResourceView(input.vectors, Some(&srv(vec_fmt)), at(2));
        host.device.CreateShaderResourceView(hit, Some(&srv(DXGI_FORMAT_R16_FLOAT)), at(3));
        host.device.CreateShaderResourceView(
            water_guide.map(|wg| &wg.surface),
            Some(&srv(water::SURFACE)),
            at(4),
        );
        host.device.CreateShaderResourceView(
            water_guide.map(|wg| &wg.depth),
            Some(&srv(water::DEPTH)),
            at(5),
        );
        host.device.CreateShaderResourceView(
            glass_info.map(|(g, _)| g),
            Some(&srv(glass_info.map_or(DXGI_FORMAT_R8_UNORM, |(_, f)| f))),
            at(6),
        );
        host.device.CreateUnorderedAccessView(&output, None::<&ID3D12Resource>, Some(&uav), at(7));

        raw.ResourceBarrier(&[transition(&output, REST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)]);
        raw.SetDescriptorHeaps(&[Some(heap.clone())]);
        raw.SetComputeRootSignature(&pass.root);
        raw.SetPipelineState(&pass.pso);
        raw.SetComputeRoot32BitConstants(0, CONSTANTS, words.as_ptr().cast(), 0);
        raw.SetComputeRootDescriptorTable(1, heap.GetGPUDescriptorHandleForHeapStart());
        raw.Dispatch(w.div_ceil(GROUP), h.div_ceil(GROUP), 1);
        raw.ResourceBarrier(&[transition(&output, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, REST)]);
    }

    list.keep(&heap);
    list.keep(&output);
    list.keep(input.depth);
    list.keep(input.vectors);
    if let Some((g, _)) = glass_info {
        list.keep(g);
    }
    Some(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eye(x: f32, yaw: f32) -> View {
        let (s, c) = yaw.sin_cos();
        let axes = [[c, 0., -s, 0.], [0., 1., 0., 0.], [s, 0., c, 0.], [x, 0., 0., 1.]];
        View {
            view_to_world: axes,
            world_to_view: [[0.; 4]; 4],
            position: [x, 0., 0.],
            scale: [1., 1.],
        }
    }

    fn shift(now: View, before: View, travel: f32) -> f32 {
        let p = if travel >= 9999.0 {
            [0., 0., -1., 0.]
        } else {
            [0., 0., -2. - travel, 1.]
        };
        let [x, _, z] = relative(now, before).map(|row| row.iter().zip(p).map(|(a, b)| a * b).sum::<f32>());
        100. * x / -z
    }

    #[test]
    fn planar_mirror_translation_and_sky_invariance() {
        let fixed = eye(0., 0.);
        assert_eq!(shift(fixed, fixed, 3.), 0.);
        assert_eq!(shift(eye(1., 0.), fixed, 3.), 20.);
        assert_eq!(shift(eye(1., 0.), fixed, 0.), 50.);
        assert_eq!(shift(eye(1., 0.), fixed, 10000.), 0.);
    }

    #[test]
    fn pure_rotation_is_distance_independent() {
        let old = eye(0., 0.);
        let turn = eye(0., std::f32::consts::FRAC_PI_4);
        for d in [0., 10., 10000.] {
            assert!((shift(turn, old, d) + 100.).abs() < 0.001);
        }
    }

    #[test]
    fn camera_cut_or_gap_discards_previous_pose() {
        let first = Some((4, eye(0., 0.)));
        assert!(previous_view(None, 1, false).is_none());
        assert!(previous_view(first, 5, true).is_none());
        assert!(previous_view(first, 6, false).is_none());
        assert!(previous_view(first, 5, false).is_some());
    }

    #[test]
    fn specular_motion_shader_compiles_without_embedded_root_signature() {
        assert!(!SOURCE.contains("[RootSignature"));
        let code = crate::host::compile(SOURCE, s!("main"), s!("cs_5_1"))
            .expect("rr/motion.hlsl must compile under cs_5_1");
        assert!(!code.is_empty());
    }
}
