//! Tiny lights that jump in DLSS's picture, calmed (`LARP_CALM_LIGHTS`, on by default).
//!
//! The windows of far towers are smaller than a pixel of the render size. Each frame is drawn a fraction of a pixel
//! beside the last, by a pattern that repeats (23 frames at 1120x624 for 1920x1080), and such a light is hit at some
//! of its places and missed at others. DLSS Super Resolution shows part of that: filmed with a still camera, single
//! windows fell from white to grey and rose again every 23 frames.
//!
//! The pass (`calm.hlsl`) runs on DLSS's output, in the title's list where the dispatch stands, before the
//! sharpening (`crate::sharpen`). It keeps a slow mean of every pixel, taken along the title's motion vectors, and
//! counts how often the pixel turns about it. Only a pixel that keeps turning is taken towards its mean. One that
//! changes once (a car's lamp going by), slowly, or together with its surroundings (a sign that blinks) is not
//! written, and so stays DLSS's bit for bit; and nothing is done where the picture moves by 4 pixels a frame.
//!
//! The output's first subresource is copied into a texture of ours, as the sharpening does; the shader reads that
//! copy, the history the last pass wrote and the motion vectors (in the layout the evaluation read them in), and
//! writes the output and the other history. Our three textures rest in the common layout. The history starts again
//! when DLSS's does, when its textures are made again, and after a frame without the pass.
//!
//! Not with Ray Reconstruction (a denoiser with a history of its own) or the other upscalers. A failure is said once
//! and gives the pass up for the run: the picture stays as DLSS made it.

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface;

use crate::barriers::{ACCESS_COPY_DEST, ACCESS_COPY_SOURCE, ACCESS_UNORDERED_ACCESS, LAYOUT_COMMON, LAYOUT_UNORDERED_ACCESS};
use crate::host::HostList;

const SOURCE: &str = include_str!("calm.hlsl");
const HISTORY: DXGI_FORMAT = DXGI_FORMAT_R16G16B16A16_FLOAT;
/// Views a pass writes: the copy, the history before, the motion vectors; the output, the history after.
const EACH: u32 = 5;
/// Passes whose views our heap holds at once, used as a ring: they last until their list has run.
const PASSES: u32 = 32;
/// The first subresource, as a barrier's range.
const FIRST: [u32; 6] = [0; 6];

const FOLLOWS: u32 = 1;
const LINEAR: u32 = 2;
const SHOW: u32 = 4;

/// The shader's constants, in their order.
#[repr(C)]
struct Constants {
    size: [u32; 2],
    grid: [u32; 2],
    to_uv: [f32; 2],
    flags: u32,
}
const CONSTANTS: u32 = (size_of::<Constants>() / 4) as u32;
const _: () = assert!(CONSTANTS == 7);

static GIVEN_UP: OnceLock<()> = OnceLock::new();

fn give_up(why: String) {
    if GIVEN_UP.set(()).is_ok() {
        tracing::warn!("calming of tiny lights: given up for the run; DLSS's picture stays as it is: {why}");
    }
}

/// `LARP_CALM_LIGHTS`: off by default (opt-in `1`/`on`/`true`/`yes`, or `show` to paint).
fn asked() -> Option<u32> {
    static ASKED: OnceLock<Option<u32>> = OnceLock::new();
    *ASKED.get_or_init(|| {
        let raw = std::env::var("LARP_CALM_LIGHTS").ok()?;
        match raw.trim().to_ascii_lowercase().as_str() {
            "show" => Some(SHOW),
            "1" | "on" | "true" | "yes" => Some(0),
            _ => None,
        }
    })
}

/// Our textures: the copy of the output, and the two histories, `last` the one written last.
struct Textures {
    copy: ID3D12Resource,
    histories: [ID3D12Resource; 2],
    last: usize,
    /// The frame of the last pass.
    frame: u64,
}

struct Pass {
    views: ID3D12DescriptorHeap,
    cpu: usize,
    gpu: u64,
    step: u32,
    next: AtomicU32,
    root: ID3D12RootSignature,
    pipeline: ID3D12PipelineState,
    textures: Mutex<Option<Textures>>,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Pass {}
// SAFETY: as above.
unsafe impl Sync for Pass {}

fn pass(device: &ID3D12Device) -> Option<&'static Pass> {
    static PASS: OnceLock<Option<Pass>> = OnceLock::new();
    PASS.get_or_init(|| Pass::new(device).map_err(|e| give_up(format!("its heap, root signature or pipeline ({e})"))).ok())
        .as_ref()
}

impl Pass {
    fn new(device: &ID3D12Device) -> windows::core::Result<Pass> {
        use windows::core::s;
        let code = crate::host::compile(SOURCE, s!("main"), s!("cs_5_1"))?;
        let kind = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
        let range = |kind, count, at| D3D12_DESCRIPTOR_RANGE {
            RangeType: kind,
            NumDescriptors: count,
            BaseShaderRegister: 0,
            RegisterSpace: 0,
            OffsetInDescriptorsFromTableStart: at,
        };
        // t0 to t2, then u0 and u1.
        let ranges = [range(D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 3, 0), range(D3D12_DESCRIPTOR_RANGE_TYPE_UAV, 2, 3)];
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
        let sampler = D3D12_STATIC_SAMPLER_DESC {
            Filter: D3D12_FILTER_MIN_MAG_LINEAR_MIP_POINT,
            AddressU: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            AddressV: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            AddressW: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            ComparisonFunc: D3D12_COMPARISON_FUNC_NEVER,
            MaxLOD: f32::MAX,
            ShaderRegister: 0,
            RegisterSpace: 0,
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            ..Default::default()
        };
        let desc = D3D12_ROOT_SIGNATURE_DESC {
            NumParameters: params.len() as u32,
            pParameters: params.as_ptr(),
            NumStaticSamplers: 1,
            pStaticSamplers: &sampler,
            Flags: D3D12_ROOT_SIGNATURE_FLAG_NONE,
        };
        // SAFETY: the descriptions point at the live parameters, ranges, sampler, code and root signature through
        // the calls; the blob's bytes are used before it is dropped; plain creation and queries.
        unsafe {
            let mut blob: Option<windows::Win32::Graphics::Direct3D::ID3DBlob> = None;
            D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None)?;
            let blob = blob.ok_or_else(windows::core::Error::empty)?;
            let bytes = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
            let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes)?;
            let pipeline = device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                ..Default::default()
            })?;
            let views: ID3D12DescriptorHeap = device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: kind,
                NumDescriptors: EACH * PASSES,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })?;
            Ok(Pass {
                cpu: views.GetCPUDescriptorHandleForHeapStart().ptr,
                gpu: views.GetGPUDescriptorHandleForHeapStart().ptr,
                step: device.GetDescriptorHandleIncrementSize(kind),
                views,
                next: AtomicU32::new(0),
                root,
                pipeline,
                textures: Mutex::new(None),
            })
        }
    }
}

/// A texture of ours of the output's size, in the common layout.
fn make(device: &ID3D12Device, output: &D3D12_RESOURCE_DESC, format: DXGI_FORMAT, flags: D3D12_RESOURCE_FLAGS) -> Option<ID3D12Resource> {
    let desc = D3D12_RESOURCE_DESC {
        MipLevels: 1,
        Alignment: 0,
        Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
        Format: format,
        Flags: flags,
        ..*output
    };
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: plain creation of a texture; the common state is the common layout.
    let result = unsafe {
        device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut made)
    };
    let (Ok(()), Some(made)) = (&result, made) else {
        give_up(format!("a texture of {}x{}, format {} ({result:?})", desc.Width, desc.Height, format.0));
        return None;
    };
    crate::hostmem::committed(crate::hostmem::Pool::Sharpen, &heap, &made);
    crate::residency::set_resource(device, &made, crate::residency::Priority::Critical);
    Some(made)
}

fn textures(device: &ID3D12Device, output: &D3D12_RESOURCE_DESC) -> Option<Textures> {
    if output.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D || output.DepthOrArraySize != 1 || output.SampleDesc.Count != 1 {
        give_up(format!("the output is no plain 2D texture ({output:?})"));
        return None;
    }
    if !crate::sharpen::usable(device, output.Format) || !crate::sharpen::usable(device, HISTORY) {
        give_up(format!("shaders on this host cannot sample and store the output's format {}", output.Format.0));
        return None;
    }
    let history = || make(device, output, HISTORY, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
    let made = Textures {
        copy: make(device, output, output.Format, D3D12_RESOURCE_FLAG_NONE)?,
        histories: [history()?, history()?],
        last: 0,
        frame: 0,
    };
    tracing::info!(
        size = format_args!("{}x{}", output.Width, output.Height),
        format = output.Format.0,
        "calming of tiny lights: on, behind DLSS (LARP_CALM_LIGHTS)"
    );
    Some(made)
}

/// What a dispatch of the title's says of its motion vectors: the host texture, the part of it in use, the scale
/// that makes them pixels of that part.
pub(crate) struct Vectors {
    pub(crate) texture: *mut c_void,
    pub(crate) grid: [u32; 2],
    pub(crate) scale: [f32; 2],
    /// They carry each frame's jitter: no step back can be taken along them.
    pub(crate) jittered: bool,
}

/// DLSS was evaluated into `list` (`crate::dlss` `dispatch`), writing `output` (the host texture of the title's) in
/// linear HDR (`hdr`) or not, its own history begun again (`reset`) or not: the pass is recorded behind it.
pub(crate) fn record(list: &HostList, state: &mut crate::draw::State, output: *mut c_void, vectors: &Vectors, hdr: bool, reset: bool) {
    let Some(show) = asked() else { return };
    if GIVEN_UP.get().is_some() || vectors.jittered || vectors.grid.contains(&0) {
        return;
    }
    // SAFETY: the host textures of the title's output and motion vectors, alive while the title's resources are,
    // through this call.
    let borrowed = unsafe { (ID3D12Resource::from_raw_borrowed(&output), ID3D12Resource::from_raw_borrowed(&vectors.texture)) };
    let (Some(output), Some(motion)) = borrowed else { return };
    let Some(host) = crate::host::host() else { return };
    let Some(pass) = pass(&host.device) else { return };
    // SAFETY: live resources.
    let (desc, motion_format) = unsafe { (output.GetDesc(), motion.GetDesc().Format) };
    let mut held = pass.textures.lock().unwrap_or_else(|e| e.into_inner());
    let fits = held.as_ref().is_some_and(|t| {
        // SAFETY: a live resource.
        let d = unsafe { t.copy.GetDesc() };
        (d.Width, d.Height, d.Format) == (desc.Width, desc.Height, desc.Format)
    });
    if !fits {
        *held = textures(&host.device, &desc);
    }
    let Some(t) = held.as_mut() else { return };
    let frame = crate::frame::current().max(1);
    let follows = fits && !reset && t.frame + 1 == frame;
    let (before, after) = (t.histories[t.last].clone(), t.histories[1 - t.last].clone());
    (t.last, t.frame) = (1 - t.last, frame);
    let copy = t.copy.clone();
    drop(held);

    let (width, height) = (desc.Width as u32, desc.Height);
    let constants = Constants {
        size: [width, height],
        grid: vectors.grid,
        to_uv: [vectors.scale[0] / vectors.grid[0] as f32, vectors.scale[1] / vectors.grid[1] as f32],
        flags: show | if follows { FOLLOWS } else { 0 } | if hdr { LINEAR } else { 0 },
    };
    let slot = pass.next.fetch_add(1, Relaxed) % PASSES * EACH;
    let cpu = |at: u32| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: pass.cpu + ((slot + at) * pass.step) as usize };
    let read = |format| D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: format,
        ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            Texture2D: D3D12_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1, ..Default::default() },
        },
    };
    let write = |format| D3D12_UNORDERED_ACCESS_VIEW_DESC {
        Format: format,
        ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
        Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_UAV { MipSlice: 0, PlaneSlice: 0 } },
    };
    let location = |texture: &ID3D12Resource| D3D12_TEXTURE_COPY_LOCATION {
        // SAFETY: a borrowed pointer the location never releases.
        pResource: unsafe { std::mem::transmute_copy(texture) },
        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
    };
    let around = crate::barriers::around;
    let [output_there, output_back] = around(output, FIRST, LAYOUT_UNORDERED_ACCESS, ACCESS_COPY_SOURCE);
    let [copy_there, copy_back] = around(&copy, FIRST, LAYOUT_COMMON, ACCESS_COPY_DEST);
    let [after_there, after_back] = around(&after, FIRST, LAYOUT_COMMON, ACCESS_UNORDERED_ACCESS);
    crate::cardzones::own(list, "layer: calming of tiny lights");
    #[cfg(feature = "diagnostics")]
    list.note_op(|| "calming of tiny lights (ours): DLSS's output copied, calmed back into it".to_owned());
    let l = &list.raw();
    // SAFETY: an open list; slots of our heap; the title's output and motion vectors, live, and our textures, which
    // the list keeps; our heap, root signature and pipeline, live as long as the process; constants of the root
    // signature's count.
    unsafe {
        let d = &host.device;
        d.CreateShaderResourceView(&copy, Some(&read(desc.Format)), cpu(0));
        crate::shows::wrote(cpu(0), Some(&copy), "as the calming's view of its copy of the upscaled picture");
        d.CreateShaderResourceView(&before, Some(&read(HISTORY)), cpu(1));
        crate::shows::wrote(cpu(1), Some(&before), "as the calming's view of its history");
        d.CreateShaderResourceView(motion, Some(&read(crate::mvfg::read_format(motion_format))), cpu(2));
        crate::shows::wrote(cpu(2), Some(motion), "as the calming's view of the motion vectors");
        d.CreateUnorderedAccessView(output, None::<&ID3D12Resource>, Some(&write(desc.Format)), cpu(3));
        crate::shows::wrote(cpu(3), Some(output), "as the calming's view of the upscaled picture");
        d.CreateUnorderedAccessView(&after, None::<&ID3D12Resource>, Some(&write(HISTORY)), cpu(4));
        crate::shows::wrote(cpu(4), Some(&after), "as the calming's view of its next history");
        crate::barriers::record_textures(l, &[output_there, copy_there]);
        l.CopyTextureRegion(&location(&copy), 0, 0, 0, &location(output), None);
        crate::barriers::record_textures(l, &[output_back, copy_back, after_there]);
        l.SetDescriptorHeaps(&[Some(pass.views.clone())]);
        l.SetComputeRootSignature(&pass.root);
        l.SetPipelineState(&pass.pipeline);
        l.SetComputeRoot32BitConstants(0, CONSTANTS, (&raw const constants).cast(), 0);
        l.SetComputeRootDescriptorTable(1, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: pass.gpu + u64::from(slot * pass.step) });
        l.Dispatch(width.div_ceil(8), height.div_ceil(8), 1);
        crate::barriers::record_textures(l, &[after_back]);
    }
    list.keep(&copy);
    list.keep(&before);
    list.keep(&after);
    state.after_foreign(list);
    RECORDED.fetch_add(1, Relaxed);
}

/// Passes recorded since the last report.
static RECORDED: AtomicU64 = AtomicU64::new(0);

/// The report's line (diagnostics builds), while the pass runs.
#[cfg(feature = "diagnostics")]
pub(crate) fn report(frames: f64) {
    let n = RECORDED.swap(0, Relaxed);
    if n != 0 {
        tracing::debug!("  calming of tiny lights (LARP_CALM_LIGHTS) per frame: {:.2} passes", n as f64 / frames);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_shader_compiles() {
        use windows::core::s;
        assert!(!crate::host::compile(super::SOURCE, s!("main"), s!("cs_5_1")).expect("calm.hlsl").is_empty());
    }
}
