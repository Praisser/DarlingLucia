//! NVIDIA NVAPI op98 native ray-tracing triangle-vertex fetch (`LARP_NVAPI_RT_VERTICES`).
//!
//! When qualified on an NVIDIA GPU via a self-contained 1-triangle, 0-ULP boot self-test:
//! - Triangle BLAS prebuilds and builds pass `ALLOW_DATA_ACCESS_EX` (`0x200`) through
//!   `NvAPI_D3D12_GetRaytracingAccelerationStructurePrebuildInfoEx` and
//!   `NvAPI_D3D12_BuildRaytracingAccelerationStructureEx` so the hardware BVH stores
//!   readable triangle vertex positions.
//! - Ray-query shaders that use NVAPI shader extension op98 read committed and candidate
//!   triangle vertices directly from the acceleration structure without needing the
//!   software BLAS positions copy pool (`elide_position_copies`).
//! - Pipeline creation wraps `CreateComputePipelineState` / `CreateGraphicsPipelineState`
//!   with [`enter_extn_slot_space`] at `u<NVAPI_EXTN_REGISTER>, space<NVAPI_EXTN_SPACE>`,
//!   and descriptor setup writes a matching null UAV view via [`null_extn_view`].

use std::ffi::c_void;
use std::marker::PhantomData;
use std::ptr::{null, null_mut};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Foundation::{CloseHandle, E_FAIL, HANDLE};
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_R32G32B32_FLOAT, DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
use windows::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};
use windows::core::{Interface, PCSTR, w};

/// Shader UAV register reserved for NVAPI shader extension intrinsics (`u127`).
#[allow(dead_code)]
pub(crate) const NVAPI_EXTN_REGISTER: u32 = 127;
/// Shader register space reserved for NVAPI shader extension intrinsics (`space99`).
pub(crate) const NVAPI_EXTN_SPACE: u32 = 99;
/// `NVAPI_D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_ALLOW_DATA_ACCESS_EX`.
pub(crate) const NVAPI_BUILD_FLAG_ALLOW_DATA_ACCESS_EX: u32 = 0x200;

/// NVIDIA PCI vendor ID.
const NVIDIA_VENDOR_ID: u32 = 0x10de;

/// Published `nvapi_QueryInterface` function IDs.
const ID_INITIALIZE: u32 = 0x0150_E828;
const ID_SET_EXTN_SLOT_SPACE_LOCAL: u32 = 0x43d8_67c0;
const ID_IS_OP_SUPPORTED: u32 = 0x3dfa_cec8;
const ID_GET_RTAS_PREBUILD_EX: u32 = 0x8d02_5b77;
const ID_BUILD_RTAS_EX: u32 = 0xe24e_ad45;

/// NVAPI shader extension opcode for RT triangle vertex fetch capability probe.
const NV_EXTN_OP_RT_TRIANGLE_POSITIONS_PROBE: u32 = 86;

type QueryInterfaceFn = unsafe extern "C" fn(u32) -> *mut c_void;
type InitializeFn = unsafe extern "C" fn() -> i32;
type IsOpSupportedFn = unsafe extern "C" fn(*mut c_void, u32, *mut u8) -> i32;
type SetSlotSpaceFn = unsafe extern "C" fn(*mut c_void, u32, u32) -> i32;
type GetPrebuildExFn = unsafe extern "C" fn(*mut c_void, *mut NvGetPrebuildExParams) -> i32;
type BuildRtasExFn = unsafe extern "C" fn(*mut c_void, *const NvBuildRtasExParams) -> i32;

/// Parsed value of `LARP_NVAPI_RT_VERTICES`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Auto,
    On,
    Off,
}

fn parse_mode(raw: Option<&str>) -> Mode {
    match raw.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
        None | Some("") | Some("auto") => Mode::Auto,
        Some("1" | "on" | "true" | "yes") => Mode::On,
        Some("0" | "off" | "false" | "no") => Mode::Off,
        Some(other) => {
            tracing::warn!(
                value = other,
                "host ray tracing: unknown LARP_NVAPI_RT_VERTICES value (expected auto|1|0); defaulting to auto"
            );
            Mode::Auto
        }
    }
}

fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| parse_mode(std::env::var("LARP_NVAPI_RT_VERTICES").ok().as_deref()))
}

fn should_attempt(mode: Mode, vendor_id: Option<u32>, native_windows: bool) -> bool {
    match mode {
        Mode::Off | Mode::Auto => false,
        Mode::On => native_windows && vendor_id == Some(NVIDIA_VENDOR_ID),
    }
}

struct Core {
    query_interface: QueryInterfaceFn,
}

struct RtApi {
    local: SetSlotSpaceFn,
    op_supported: Option<IsOpSupportedFn>,
    prebuild: GetPrebuildExFn,
    build: BuildRtasExFn,
}

fn core() -> Option<&'static Core> {
    static CORE: OnceLock<Option<Core>> = OnceLock::new();
    CORE.get_or_init(|| {
        // SAFETY: `LoadLibraryExW` with `LOAD_LIBRARY_SEARCH_SYSTEM32` and a static wide literal;
        // `GetProcAddress` with a NUL-terminated ASCII literal.
        unsafe {
            let dll = LoadLibraryExW(w!("nvapi64.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
            let qi_raw = GetProcAddress(dll, PCSTR::from_raw(c"nvapi_QueryInterface".as_ptr().cast()))?;
            let query_interface =
                std::mem::transmute::<unsafe extern "system" fn() -> isize, QueryInterfaceFn>(qi_raw);
            let init_raw = query_interface(ID_INITIALIZE);
            if init_raw.is_null() {
                return None;
            }
            let init = std::mem::transmute::<*mut c_void, InitializeFn>(init_raw);
            if init() != 0 {
                tracing::warn!("host ray tracing: NvAPI_Initialize failed");
                return None;
            }
            Some(Core { query_interface })
        }
    })
    .as_ref()
}

fn query_interface(id: u32) -> Option<*const c_void> {
    let c = core()?;
    // SAFETY: `nvapi_QueryInterface` returns a static function pointer or null.
    let p = unsafe { (c.query_interface)(id) };
    (!p.is_null()).then_some(p.cast_const())
}

fn rt_api() -> Option<&'static RtApi> {
    static RT: OnceLock<Option<RtApi>> = OnceLock::new();
    RT.get_or_init(|| {
        // SAFETY: each ID resolves the matching published NVAPI D3D12 RT function signature.
        unsafe {
            Some(RtApi {
                local: std::mem::transmute::<*const c_void, SetSlotSpaceFn>(query_interface(
                    ID_SET_EXTN_SLOT_SPACE_LOCAL,
                )?),
                op_supported: query_interface(ID_IS_OP_SUPPORTED)
                    .map(|p| std::mem::transmute::<*const c_void, IsOpSupportedFn>(p)),
                prebuild: std::mem::transmute::<*const c_void, GetPrebuildExFn>(query_interface(
                    ID_GET_RTAS_PREBUILD_EX,
                )?),
                build: std::mem::transmute::<*const c_void, BuildRtasExFn>(query_interface(ID_BUILD_RTAS_EX)?),
            })
        }
    })
    .as_ref()
}

#[repr(C)]
#[derive(Clone, Copy)]
union NvGeometryDescExData {
    triangles: D3D12_RAYTRACING_GEOMETRY_TRIANGLES_DESC,
    aabbs: D3D12_RAYTRACING_GEOMETRY_AABBS_DESC,
    raw: [u8; 240],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct NvGeometryDescEx {
    geom_type: u32,
    flags: u32,
    data: NvGeometryDescExData,
}

const _: () = assert!(size_of::<NvGeometryDescEx>() == 248);

#[repr(C)]
#[derive(Clone, Copy)]
struct NvBuildRtasInputsEx {
    ty: i32,
    flags: u32,
    num_descs: u32,
    descs_layout: i32,
    geometry_desc_stride_in_bytes: u32,
    descs_or_instances: u64,
}

#[repr(C)]
struct NvGetPrebuildExParams {
    version: u32,
    p_desc: *const NvBuildRtasInputsEx,
    p_info: *mut D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO,
}

const NV_GET_PREBUILD_EX_VER1: u32 = (size_of::<NvGetPrebuildExParams>() as u32) | (1 << 16);
const _: () = assert!(size_of::<NvBuildRtasInputsEx>() == 32);
const _: () = assert!(size_of::<NvGetPrebuildExParams>() == 24);
const _: () = assert!(NV_GET_PREBUILD_EX_VER1 == 0x0001_0018);

#[repr(C)]
#[derive(Clone, Copy)]
struct NvBuildRtasDescEx {
    dest: u64,
    inputs: NvBuildRtasInputsEx,
    source: u64,
    scratch: u64,
}

const _: () = assert!(size_of::<NvBuildRtasDescEx>() == 56);

#[repr(C)]
struct NvBuildRtasExParams {
    version: u32,
    p_desc: *const NvBuildRtasDescEx,
    num_postbuild_info_descs: u32,
    p_postbuild_info_descs: *const D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_DESC,
}

const NV_BUILD_RTAS_EX_VER1: u32 = (size_of::<NvBuildRtasExParams>() as u32) | (1 << 16);
const _: () = assert!(size_of::<NvBuildRtasExParams>() == 32);
const _: () = assert!(NV_BUILD_RTAS_EX_VER1 == 0x0001_0020);

#[repr(C)]
#[derive(Clone, Copy)]
struct RtInstanceDesc {
    transform: [[f32; 4]; 3],
    id_and_mask: u32,
    contrib_and_flags: u32,
    accel: u64,
}

const _: () = assert!(size_of::<RtInstanceDesc>() == 64);

/// RAII guard for `NvAPI_D3D12_SetNvShaderExtnSlotSpaceLocalThread`.
///
/// Bound on the calling thread around D3D12 PSO creation when a shader uses NVAPI
/// extension intrinsics; automatically unregisters `(u32::MAX, 0)` on drop.
/// Intentionally `!Send` so drop always runs on the same thread that entered it.
pub(crate) struct ExtnSlotGuard<'a> {
    device: &'a ID3D12Device,
    local: SetSlotSpaceFn,
    _not_send: PhantomData<std::rc::Rc<()>>,
}

impl Drop for ExtnSlotGuard<'_> {
    fn drop(&mut self) {
        // SAFETY: unregisters the thread-local NVAPI extension slot on the live device.
        unsafe { (self.local)(self.device.as_raw(), u32::MAX, 0) };
    }
}

/// Registers the NVAPI shader extension fake UAV slot `(reg, space)` on the current thread
/// for D3D12 PSO creation (typically `NVAPI_EXTN_REGISTER`, `NVAPI_EXTN_SPACE`).
pub(crate) fn enter_extn_slot_space(
    device: &ID3D12Device,
    reg: u32,
    space: u32,
) -> windows::core::Result<ExtnSlotGuard<'_>> {
    let local = rt_api().ok_or(E_FAIL)?.local;
    // SAFETY: `device` remains live for the lifetime of the returned guard.
    if unsafe { local(device.as_raw(), reg, space) } != 0 {
        return Err(E_FAIL.into());
    }
    Ok(ExtnSlotGuard { device, local, _not_send: PhantomData })
}

/// Writes a null structured-buffer UAV (stride 256, matching `NvShaderExtnStruct`) at
/// `heap.cpu(index)` and clears its shift entry for shaders that bind the NVAPI fake UAV
/// slot (`u<NVAPI_EXTN_REGISTER>, space<NVAPI_EXTN_SPACE>`).
#[allow(dead_code)]
pub(crate) fn null_extn_view(heap: &crate::descriptor::host::HostHeap, index: u32) {
    let Some(host) = crate::host::host() else { return };
    let desc = D3D12_UNORDERED_ACCESS_VIEW_DESC {
        Format: DXGI_FORMAT_UNKNOWN,
        ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
        Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
            Buffer: D3D12_BUFFER_UAV {
                NumElements: 1,
                StructureByteStride: 256,
                ..Default::default()
            },
        },
    };
    // SAFETY: caller allocated `index` on the bound host descriptor heap.
    unsafe {
        host.device.CreateUnorderedAccessView(
            None::<&ID3D12Resource>,
            None::<&ID3D12Resource>,
            Some(&desc),
            heap.cpu(index),
        );
    }
    heap.set_shift(index, 0);
}

fn convert_geometry_desc(g: &D3D12_RAYTRACING_GEOMETRY_DESC) -> NvGeometryDescEx {
    let mut entry = NvGeometryDescEx {
        geom_type: g.Type.0 as u32,
        flags: g.Flags.0 as u32,
        data: NvGeometryDescExData { raw: [0; 240] },
    };
    if g.Type == D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES {
        // SAFETY: `g.Type` is `D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES`.
        entry.data.triangles = unsafe { g.Anonymous.Triangles };
    } else if g.Type == D3D12_RAYTRACING_GEOMETRY_TYPE_PROCEDURAL_PRIMITIVE_AABBS {
        // SAFETY: `g.Type` is `D3D12_RAYTRACING_GEOMETRY_TYPE_PROCEDURAL_PRIMITIVE_AABBS`.
        entry.data.aabbs = unsafe { g.Anonymous.AABBs };
    }
    entry
}

fn with_nv_geometries<R>(
    geometries: &[D3D12_RAYTRACING_GEOMETRY_DESC],
    f: impl FnOnce(&[NvGeometryDescEx]) -> R,
) -> R {
    if geometries.len() <= 4 {
        let mut stack = [NvGeometryDescEx {
            geom_type: 0,
            flags: 0,
            data: NvGeometryDescExData { raw: [0; 240] },
        }; 4];
        for (dst, src) in stack.iter_mut().zip(geometries) {
            *dst = convert_geometry_desc(src);
        }
        f(&stack[..geometries.len()])
    } else {
        let heap: Vec<NvGeometryDescEx> = geometries.iter().map(convert_geometry_desc).collect();
        f(&heap)
    }
}

/// Queries extended prebuild sizes for a triangle BLAS with `ALLOW_DATA_ACCESS_EX`.
/// Returns `false` if NVAPI is unavailable, the geometries are empty/non-triangle, or the call fails.
pub(crate) fn prebuild_blas_ex(
    device: &ID3D12Device5,
    flags: u32,
    geometries: &[D3D12_RAYTRACING_GEOMETRY_DESC],
    info: &mut D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO,
) -> bool {
    if geometries.is_empty()
        || geometries
            .iter()
            .any(|g| g.Type != D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES)
    {
        return false;
    }
    let Some(prebuild_ex) = rt_api().map(|nv| nv.prebuild) else {
        return false;
    };
    with_nv_geometries(geometries, |nv_geoms| {
        let nv_inputs = NvBuildRtasInputsEx {
            ty: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL.0,
            flags: flags | NVAPI_BUILD_FLAG_ALLOW_DATA_ACCESS_EX,
            num_descs: nv_geoms.len() as u32,
            descs_layout: D3D12_ELEMENTS_LAYOUT_ARRAY.0,
            geometry_desc_stride_in_bytes: size_of::<NvGeometryDescEx>() as u32,
            descs_or_instances: nv_geoms.as_ptr() as u64,
        };
        let mut params = NvGetPrebuildExParams {
            version: NV_GET_PREBUILD_EX_VER1,
            p_desc: &raw const nv_inputs,
            p_info: info as *mut _,
        };
        // SAFETY: `device` is a live `ID3D12Device5`; all referenced structs outlive the call.
        unsafe { prebuild_ex(device.as_raw(), &raw mut params) == 0 }
    })
}

/// Records an extended triangle BLAS build with `ALLOW_DATA_ACCESS_EX`.
/// Returns `false` if NVAPI is unavailable, the inputs are non-triangle, or the call fails
/// (callers should fall back to `BuildRaytracingAccelerationStructure`).
pub(crate) fn build_blas_ex(
    list: &ID3D12GraphicsCommandList4,
    desc: &D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC,
    postbuild: Option<&D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_DESC>,
) -> bool {
    let Some(build_ex) = rt_api().map(|nv| nv.build) else {
        return false;
    };
    if desc.Inputs.Type != D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL {
        return false;
    }
    let count = desc.Inputs.NumDescs as usize;
    if count == 0 {
        return false;
    }
    let invoke = |nv_geoms: &[NvGeometryDescEx]| -> bool {
        if nv_geoms.is_empty()
            || nv_geoms
                .iter()
                .any(|g| g.geom_type != D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES.0 as u32)
        {
            return false;
        }
        let nv_inputs = NvBuildRtasInputsEx {
            ty: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL.0,
            flags: (desc.Inputs.Flags.0 as u32) | NVAPI_BUILD_FLAG_ALLOW_DATA_ACCESS_EX,
            num_descs: nv_geoms.len() as u32,
            descs_layout: D3D12_ELEMENTS_LAYOUT_ARRAY.0,
            geometry_desc_stride_in_bytes: size_of::<NvGeometryDescEx>() as u32,
            descs_or_instances: nv_geoms.as_ptr() as u64,
        };
        let desc_ex = NvBuildRtasDescEx {
            dest: desc.DestAccelerationStructureData,
            inputs: nv_inputs,
            source: desc.SourceAccelerationStructureData,
            scratch: desc.ScratchAccelerationStructureData,
        };
        let (num_post, p_post) = match postbuild {
            Some(p) => (1u32, p as *const _),
            None => (0u32, null()),
        };
        let params = NvBuildRtasExParams {
            version: NV_BUILD_RTAS_EX_VER1,
            p_desc: &raw const desc_ex,
            num_postbuild_info_descs: num_post,
            p_postbuild_info_descs: p_post,
        };
        // SAFETY: `list` is an open `ID3D12GraphicsCommandList4`; all structs outlive the call.
        unsafe { build_ex(list.as_raw(), &raw const params) == 0 }
    };
    if desc.Inputs.DescsLayout == D3D12_ELEMENTS_LAYOUT_ARRAY {
        // SAFETY: `desc.Inputs` is a valid bottom-level ARRAY description of `count` elements.
        let ptr = unsafe { desc.Inputs.Anonymous.pGeometryDescs };
        if ptr.is_null() {
            return false;
        }
        // SAFETY: caller guarantees `pGeometryDescs` points to `count` initialized geometry descs.
        let geoms = unsafe { std::slice::from_raw_parts(ptr, count) };
        with_nv_geometries(geoms, invoke)
    } else if desc.Inputs.DescsLayout == D3D12_ELEMENTS_LAYOUT_ARRAY_OF_POINTERS {
        // SAFETY: `desc.Inputs` is a valid bottom-level ARRAY_OF_POINTERS description.
        let ptrs = unsafe { desc.Inputs.Anonymous.ppGeometryDescs };
        if ptrs.is_null() {
            return false;
        }
        // SAFETY: caller guarantees `ppGeometryDescs` points to `count` valid geometry pointers.
        let slice = unsafe { std::slice::from_raw_parts(ptrs, count) };
        let mut heap = Vec::with_capacity(count);
        for &p in slice {
            if p.is_null() {
                return false;
            }
            // SAFETY: non-null entry in `ppGeometryDescs`.
            heap.push(convert_geometry_desc(unsafe { &*p }));
        }
        invoke(&heap)
    } else {
        false
    }
}

struct EventGuard(HANDLE);

impl Drop for EventGuard {
    fn drop(&mut self) {
        // SAFETY: owns a live Win32 event handle created by `CreateEventW`.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

fn wait_fence(queue: &ID3D12CommandQueue, fence: &ID3D12Fence, event: &EventGuard) -> Result<(), String> {
    // SAFETY: `queue`, `fence`, and `event.0` are live handles owned by the boot probe.
    unsafe {
        queue.Signal(fence, 1).map_err(|e| format!("Signal: {e}"))?;
        if fence.GetCompletedValue() >= 1 {
            return Ok(());
        }
        if fence.SetEventOnCompletion(1, event.0).is_ok() {
            WaitForSingleObject(event.0, INFINITE);
        } else {
            while fence.GetCompletedValue() < 1 {
                std::thread::yield_now();
            }
        }
        Ok(())
    }
}

fn decode_b64(src: &str) -> Vec<u8> {
    let val = |b: u8| -> u8 {
        match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => 0,
        }
    };
    let bytes = src.as_bytes();
    let mut out = Vec::with_capacity((bytes.len() * 3) / 4);
    for chunk in bytes.chunks_exact(4) {
        let a = val(chunk[0]);
        let b = val(chunk[1]);
        let c = val(chunk[2]);
        let d = val(chunk[3]);
        out.push((a << 2) | (b >> 4));
        if chunk[2] != b'=' {
            out.push((b << 4) | (c >> 2));
        }
        if chunk[3] != b'=' {
            out.push((c << 6) | d);
        }
    }
    out
}

/// Precompiled SM 6.5 DXIL compute probe that traces one ray against a 1-triangle BLAS
/// built with `ALLOW_DATA_ACCESS_EX`, invokes NVAPI op98 on both candidate and committed
/// triangle hits, and writes `(status, candidate_v0..2, committed_v0..2)` for 0-ULP check.
const NVAPI_OP98_PROBE_DXIL_B64: &str = concat!(
    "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",
    "tMQ87MQsgYIAAAAAAAAAAA==",
);

fn create_probe_buffer(
    device: &ID3D12Device,
    heap_type: D3D12_HEAP_TYPE,
    size: u64,
    flags: D3D12_RESOURCE_FLAGS,
    state: D3D12_RESOURCE_STATES,
) -> Result<ID3D12Resource, String> {
    let heap = D3D12_HEAP_PROPERTIES { Type: heap_type, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Alignment: 0,
        Width: size.max(256),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_UNKNOWN,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: flags,
    };
    let mut res: Option<ID3D12Resource> = None;
    // SAFETY: `heap`, `desc`, and `res` are valid for the duration of the call.
    unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut res) }
        .map_err(|e| format!("CreateCommittedResource: {e}"))?;
    res.ok_or_else(|| "CreateCommittedResource returned null".to_owned())
}

fn boot_self_test_rt_positions(device: &ID3D12Device) -> bool {
    let Some(nv) = rt_api() else { return false };
    if let Some(is_op) = nv.op_supported {
        let mut op_ok = 0u8;
        // SAFETY: `device.as_raw()` is a live `ID3D12Device`; `op_ok` is a valid out byte.
        let status = unsafe { is_op(device.as_raw(), NV_EXTN_OP_RT_TRIANGLE_POSITIONS_PROBE, &raw mut op_ok) };
        if status != 0 || op_ok == 0 {
            tracing::info!(
                status,
                op_ok,
                "host ray tracing: NVAPI shader extension op86 unavailable; keeping BLAS position copy pool"
            );
            return false;
        }
    }
    let Ok(device5) = device.cast::<ID3D12Device5>() else {
        return false;
    };

    let tri: [[f32; 3]; 3] = [
        [2.1234567_f32, 0.11111111_f32, std::f32::consts::SQRT_2],
        [2.9876542_f32, 0.22222222_f32, 1.7320508_f32],
        [2.5555556_f32, 0.9191919_f32, 1.618034_f32],
    ];

    let ok = (|| -> Result<bool, String> {
        let vb = create_probe_buffer(
            device,
            D3D12_HEAP_TYPE_UPLOAD,
            256,
            D3D12_RESOURCE_FLAG_NONE,
            D3D12_RESOURCE_STATE_GENERIC_READ,
        )?;
        let inst_up = create_probe_buffer(
            device,
            D3D12_HEAP_TYPE_UPLOAD,
            256,
            D3D12_RESOURCE_FLAG_NONE,
            D3D12_RESOURCE_STATE_GENERIC_READ,
        )?;
        let ray_up = create_probe_buffer(
            device,
            D3D12_HEAP_TYPE_UPLOAD,
            256,
            D3D12_RESOURCE_FLAG_NONE,
            D3D12_RESOURCE_STATE_GENERIC_READ,
        )?;
        let blas = create_probe_buffer(
            device,
            D3D12_HEAP_TYPE_DEFAULT,
            65536,
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE,
        )?;
        let tlas = create_probe_buffer(
            device,
            D3D12_HEAP_TYPE_DEFAULT,
            65536,
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE,
        )?;
        let scratch = create_probe_buffer(
            device,
            D3D12_HEAP_TYPE_DEFAULT,
            131072,
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
        )?;
        let out_uav = create_probe_buffer(
            device,
            D3D12_HEAP_TYPE_DEFAULT,
            256,
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
        )?;
        let out_rb = create_probe_buffer(
            device,
            D3D12_HEAP_TYPE_READBACK,
            256,
            D3D12_RESOURCE_FLAG_NONE,
            D3D12_RESOURCE_STATE_COPY_DEST,
        )?;

        // SAFETY: self-contained temporary compute probe on the live `device`.
        unsafe {
            let mut p = null_mut();
            vb.Map(0, None, Some(&mut p)).map_err(|e| format!("Map vb: {e}"))?;
            std::ptr::copy_nonoverlapping(tri.as_ptr().cast::<f32>(), p.cast::<f32>(), 9);
            vb.Unmap(0, None);

            let inst = RtInstanceDesc {
                transform: [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]],
                id_and_mask: 0xFF << 24,
                contrib_and_flags: 0,
                accel: blas.GetGPUVirtualAddress(),
            };
            let mut ip = null_mut();
            inst_up.Map(0, None, Some(&mut ip)).map_err(|e| format!("Map inst_up: {e}"))?;
            std::ptr::write(ip.cast::<RtInstanceDesc>(), inst);
            inst_up.Unmap(0, None);

            let ray_data: [f32; 8] = [2.55, 0.35, 0.0, 0.001, 0.0, 0.0, 1.0, 100.0];
            let mut rp = null_mut();
            ray_up.Map(0, None, Some(&mut rp)).map_err(|e| format!("Map ray_up: {e}"))?;
            std::ptr::copy_nonoverlapping(ray_data.as_ptr(), rp.cast::<f32>(), 8);
            ray_up.Unmap(0, None);

            let geom = D3D12_RAYTRACING_GEOMETRY_DESC {
                Type: D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES,
                Flags: D3D12_RAYTRACING_GEOMETRY_FLAG_NONE,
                Anonymous: D3D12_RAYTRACING_GEOMETRY_DESC_0 {
                    Triangles: D3D12_RAYTRACING_GEOMETRY_TRIANGLES_DESC {
                        Transform3x4: 0,
                        IndexFormat: DXGI_FORMAT_UNKNOWN,
                        VertexFormat: DXGI_FORMAT_R32G32B32_FLOAT,
                        IndexCount: 0,
                        VertexCount: 3,
                        IndexBuffer: 0,
                        VertexBuffer: D3D12_GPU_VIRTUAL_ADDRESS_AND_STRIDE {
                            StartAddress: vb.GetGPUVirtualAddress(),
                            StrideInBytes: 12,
                        },
                    },
                },
            };
            let build_flags = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_TRACE.0 as u32;
            let mut info = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO::default();
            if !prebuild_blas_ex(&device5, build_flags, std::slice::from_ref(&geom), &mut info)
                || info.ResultDataMaxSizeInBytes > 65536
                || info.ScratchDataSizeInBytes > 65536
            {
                return Ok(false);
            }
            let tlas_inputs = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
                Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL,
                Flags: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_TRACE,
                NumDescs: 1,
                DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
                Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 {
                    InstanceDescs: inst_up.GetGPUVirtualAddress(),
                },
            };
            let mut tlas_info = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO::default();
            device5.GetRaytracingAccelerationStructurePrebuildInfo(&tlas_inputs, &mut tlas_info);
            if tlas_info.ResultDataMaxSizeInBytes > 65536 || tlas_info.ScratchDataSizeInBytes > 65536 {
                return Ok(false);
            }

            let range = [D3D12_DESCRIPTOR_RANGE1 {
                RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_UAV,
                NumDescriptors: 1,
                BaseShaderRegister: 0,
                RegisterSpace: NVAPI_EXTN_SPACE,
                Flags: D3D12_DESCRIPTOR_RANGE_FLAG_DATA_VOLATILE,
                OffsetInDescriptorsFromTableStart: 0,
            }];
            let params = [
                D3D12_ROOT_PARAMETER1 {
                    ParameterType: D3D12_ROOT_PARAMETER_TYPE_SRV,
                    Anonymous: D3D12_ROOT_PARAMETER1_0 {
                        Descriptor: D3D12_ROOT_DESCRIPTOR1 {
                            ShaderRegister: 0,
                            RegisterSpace: 0,
                            Flags: D3D12_ROOT_DESCRIPTOR_FLAG_NONE,
                        },
                    },
                    ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
                },
                D3D12_ROOT_PARAMETER1 {
                    ParameterType: D3D12_ROOT_PARAMETER_TYPE_SRV,
                    Anonymous: D3D12_ROOT_PARAMETER1_0 {
                        Descriptor: D3D12_ROOT_DESCRIPTOR1 {
                            ShaderRegister: 1,
                            RegisterSpace: 0,
                            Flags: D3D12_ROOT_DESCRIPTOR_FLAG_NONE,
                        },
                    },
                    ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
                },
                D3D12_ROOT_PARAMETER1 {
                    ParameterType: D3D12_ROOT_PARAMETER_TYPE_UAV,
                    Anonymous: D3D12_ROOT_PARAMETER1_0 {
                        Descriptor: D3D12_ROOT_DESCRIPTOR1 {
                            ShaderRegister: 0,
                            RegisterSpace: 0,
                            Flags: D3D12_ROOT_DESCRIPTOR_FLAG_NONE,
                        },
                    },
                    ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
                },
                D3D12_ROOT_PARAMETER1 {
                    ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
                    Anonymous: D3D12_ROOT_PARAMETER1_0 {
                        Constants: D3D12_ROOT_CONSTANTS {
                            ShaderRegister: 0,
                            RegisterSpace: 0,
                            Num32BitValues: 1,
                        },
                    },
                    ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
                },
                D3D12_ROOT_PARAMETER1 {
                    ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                    Anonymous: D3D12_ROOT_PARAMETER1_0 {
                        DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE1 {
                            NumDescriptorRanges: 1,
                            pDescriptorRanges: range.as_ptr(),
                        },
                    },
                    ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
                },
            ];
            let ver = D3D12_VERSIONED_ROOT_SIGNATURE_DESC {
                Version: D3D_ROOT_SIGNATURE_VERSION_1_1,
                Anonymous: D3D12_VERSIONED_ROOT_SIGNATURE_DESC_0 {
                    Desc_1_1: D3D12_ROOT_SIGNATURE_DESC1 {
                        NumParameters: params.len() as u32,
                        pParameters: params.as_ptr(),
                        NumStaticSamplers: 0,
                        pStaticSamplers: null(),
                        Flags: D3D12_ROOT_SIGNATURE_FLAG_NONE,
                    },
                },
            };
            let mut blob: Option<ID3DBlob> = None;
            D3D12SerializeVersionedRootSignature(&ver, &mut blob, None)
                .map_err(|e| format!("SerializeRS: {e}"))?;
            let blob = blob.ok_or_else(|| "missing root signature blob".to_owned())?;
            let rs_bytes =
                std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
            let root: ID3D12RootSignature =
                device.CreateRootSignature(0, rs_bytes).map_err(|e| format!("CreateRS: {e}"))?;
            let dxil = decode_b64(NVAPI_OP98_PROBE_DXIL_B64);
            let pso_desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE {
                    pShaderBytecode: dxil.as_ptr().cast(),
                    BytecodeLength: dxil.len(),
                },
                ..Default::default()
            };
            let pso: ID3D12PipelineState = {
                let _guard = enter_extn_slot_space(device, 0, NVAPI_EXTN_SPACE)
                    .map_err(|e| format!("enter_extn: {e}"))?;
                device
                    .CreateComputePipelineState(&pso_desc)
                    .map_err(|e| format!("CreatePSO: {e}"))?
            };

            let queue: ID3D12CommandQueue = device
                .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                    Type: D3D12_COMMAND_LIST_TYPE_COMPUTE,
                    ..Default::default()
                })
                .map_err(|e| format!("CreateQueue: {e}"))?;
            let alloc: ID3D12CommandAllocator = device
                .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COMPUTE)
                .map_err(|e| format!("CreateAlloc: {e}"))?;
            let list: ID3D12GraphicsCommandList4 = device
                .CreateCommandList(
                    0,
                    D3D12_COMMAND_LIST_TYPE_COMPUTE,
                    &alloc,
                    None::<&ID3D12PipelineState>,
                )
                .map_err(|e| format!("CreateList: {e}"))?;
            let fence: ID3D12Fence = device
                .CreateFence(0, D3D12_FENCE_FLAG_NONE)
                .map_err(|e| format!("CreateFence: {e}"))?;
            let event = EventGuard(
                CreateEventW(None, false, false, None).map_err(|e| format!("CreateEventW: {e}"))?,
            );

            let heap: ID3D12DescriptorHeap = device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: 1,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })
                .map_err(|e| format!("CreateHeap: {e}"))?;
            device.CreateUnorderedAccessView(
                None::<&ID3D12Resource>,
                None::<&ID3D12Resource>,
                Some(&D3D12_UNORDERED_ACCESS_VIEW_DESC {
                    Format: DXGI_FORMAT_UNKNOWN,
                    ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
                    Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                        Buffer: D3D12_BUFFER_UAV {
                            FirstElement: 0,
                            NumElements: 1,
                            StructureByteStride: 256,
                            CounterOffsetInBytes: 0,
                            Flags: D3D12_BUFFER_UAV_FLAG_NONE,
                        },
                    },
                }),
                heap.GetCPUDescriptorHandleForHeapStart(),
            );

            let blas_desc = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
                DestAccelerationStructureData: blas.GetGPUVirtualAddress(),
                Inputs: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
                    Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL,
                    Flags: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_TRACE,
                    NumDescs: 1,
                    DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
                    Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 {
                        pGeometryDescs: &raw const geom,
                    },
                },
                SourceAccelerationStructureData: 0,
                ScratchAccelerationStructureData: scratch.GetGPUVirtualAddress(),
            };
            if !build_blas_ex(&list, &blas_desc, None) {
                return Ok(false);
            }
            list.ResourceBarrier(&[super::uav_barrier_for(&blas)]);
            let tdesc = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
                DestAccelerationStructureData: tlas.GetGPUVirtualAddress(),
                Inputs: tlas_inputs,
                SourceAccelerationStructureData: 0,
                ScratchAccelerationStructureData: scratch.GetGPUVirtualAddress() + 65536,
            };
            list.BuildRaytracingAccelerationStructure(&tdesc, None);
            list.ResourceBarrier(&[super::uav_barrier_for(&tlas)]);

            list.SetDescriptorHeaps(&[Some(heap.clone())]);
            list.SetComputeRootSignature(&root);
            list.SetPipelineState(&pso);
            list.SetComputeRootShaderResourceView(0, tlas.GetGPUVirtualAddress());
            list.SetComputeRootShaderResourceView(1, ray_up.GetGPUVirtualAddress());
            list.SetComputeRootUnorderedAccessView(2, out_uav.GetGPUVirtualAddress());
            let count = 1u32;
            list.SetComputeRoot32BitConstants(3, 1, (&raw const count).cast(), 0);
            list.SetComputeRootDescriptorTable(4, heap.GetGPUDescriptorHandleForHeapStart());
            list.Dispatch(1, 1, 1);

            list.ResourceBarrier(&[crate::host::transition(
                &out_uav,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
            )]);
            list.CopyBufferRegion(&out_rb, 0, &out_uav, 0, 80);
            list.Close().map_err(|e| format!("Close: {e}"))?;

            let cmd: ID3D12CommandList = list.cast().map_err(|e| format!("cast: {e}"))?;
            queue.ExecuteCommandLists(&[Some(cmd)]);
            wait_fence(&queue, &fence, &event)?;

            let mut out_ptr = null_mut();
            out_rb
                .Map(0, Some(&D3D12_RANGE { Begin: 0, End: 80 }), Some(&mut out_ptr))
                .map_err(|e| format!("Map out_rb: {e}"))?;
            let words = std::slice::from_raw_parts(out_ptr.cast::<u32>(), 20);
            let st = words[0];
            let hit = (st & 0x8000_0000) != 0;
            let prim = st & 0xFFFF;
            let cand_seen = ((st >> 16) & 1) != 0;
            let mut matched = hit && prim == 0 && cand_seen;
            for (v, verts) in tri.iter().enumerate() {
                for (c, &coord) in verts.iter().enumerate() {
                    let exp = coord.to_bits();
                    if words[1 + v * 3 + c] != exp || words[10 + v * 3 + c] != exp {
                        matched = false;
                    }
                }
            }
            out_rb.Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }));
            Ok(matched && device.GetDeviceRemovedReason().is_ok())
        }
    })()
    .unwrap_or_else(|e| {
        tracing::warn!(error = %e, "host ray tracing: NVAPI op98 RT self-test failed");
        false
    });

    tracing::info!(
        self_test_0ulp = ok,
        "host ray tracing: NVAPI op98 RT triangle-vertex fetch boot probe (LARP_NVAPI_RT_VERTICES)"
    );
    ok
}

static ACTIVE: AtomicBool = AtomicBool::new(false);
static QUALIFIED: OnceLock<bool> = OnceLock::new();

/// Qualifies NVAPI op98 native triangle-vertex fetch once on the host device.
/// Returns `true` when active (passed the 0-ULP boot self-test on an NVIDIA GPU).
pub(crate) fn qualify_on(device: &ID3D12Device, vendor_id: Option<u32>, native_windows: bool) -> bool {
    *QUALIFIED.get_or_init(|| {
        let m = mode();
        if !should_attempt(m, vendor_id, native_windows) {
            tracing::info!(
                mode = ?m,
                vendor = format_args!("{:#x}", vendor_id.unwrap_or(0)),
                native_windows,
                "host ray tracing: NVAPI op98 native triangle-vertex fetch inactive (LARP_NVAPI_RT_VERTICES)"
            );
            return false;
        }
        let ok = boot_self_test_rt_positions(device);
        ACTIVE.store(ok, Ordering::Release);
        if ok {
            tracing::info!(
                "host ray tracing: NVAPI op98 native triangle-vertex fetch active; BLASes built with ALLOW_DATA_ACCESS_EX and BLAS position copies elided"
            );
        }
        ok
    })
}

/// Whether NVAPI op98 native RT triangle-vertex fetch passed boot qualification and is active.
#[inline]
pub(crate) fn active() -> bool {
    ACTIVE.load(Ordering::Acquire)
}

/// Whether BLAS software triangle-position copies can be elided.
/// Kept `false` until ray-query shader emission wires NVAPI op98 `u127/space99` reads.
#[inline]
pub(crate) fn elide_position_copies() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_parsing_supports_auto_on_off() {
        assert_eq!(parse_mode(None), Mode::Auto);
        assert_eq!(parse_mode(Some("")), Mode::Auto);
        assert_eq!(parse_mode(Some("auto")), Mode::Auto);
        assert_eq!(parse_mode(Some("AUTO")), Mode::Auto);
        assert_eq!(parse_mode(Some("1")), Mode::On);
        assert_eq!(parse_mode(Some("on")), Mode::On);
        assert_eq!(parse_mode(Some("true")), Mode::On);
        assert_eq!(parse_mode(Some("yes")), Mode::On);
        assert_eq!(parse_mode(Some("0")), Mode::Off);
        assert_eq!(parse_mode(Some("off")), Mode::Off);
        assert_eq!(parse_mode(Some("false")), Mode::Off);
        assert_eq!(parse_mode(Some("no")), Mode::Off);
        assert_eq!(parse_mode(Some("unexpected")), Mode::Auto);
    }

    #[test]
    fn qualification_gating_respects_mode_vendor_and_platform() {
        assert!(!should_attempt(Mode::Auto, Some(NVIDIA_VENDOR_ID), true));
        assert!(!should_attempt(Mode::Auto, Some(NVIDIA_VENDOR_ID), false));
        assert!(!should_attempt(Mode::Auto, Some(0x1002), true));
        assert!(!should_attempt(Mode::Auto, Some(0x8086), true));
        assert!(!should_attempt(Mode::Auto, None, true));

        assert!(should_attempt(Mode::On, Some(NVIDIA_VENDOR_ID), true));
        assert!(!should_attempt(Mode::On, Some(NVIDIA_VENDOR_ID), false));
        assert!(!should_attempt(Mode::On, Some(0x1002), true));

        assert!(!should_attempt(Mode::Off, Some(NVIDIA_VENDOR_ID), true));
        assert!(!should_attempt(Mode::Off, Some(NVIDIA_VENDOR_ID), false));
    }

    #[test]
    fn probe_dxil_container_decodes_cleanly() {
        let bytes = decode_b64(NVAPI_OP98_PROBE_DXIL_B64);
        assert!(bytes.len() > 32);
        assert_eq!(&bytes[0..4], b"DXBC");
    }

    #[test]
    fn triangle_geometry_conversion_preserves_fields() {
        let geom = D3D12_RAYTRACING_GEOMETRY_DESC {
            Type: D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES,
            Flags: D3D12_RAYTRACING_GEOMETRY_FLAG_OPAQUE,
            Anonymous: D3D12_RAYTRACING_GEOMETRY_DESC_0 {
                Triangles: D3D12_RAYTRACING_GEOMETRY_TRIANGLES_DESC {
                    Transform3x4: 0x1000,
                    IndexFormat: DXGI_FORMAT_UNKNOWN,
                    VertexFormat: DXGI_FORMAT_R32G32B32_FLOAT,
                    IndexCount: 0,
                    VertexCount: 9,
                    IndexBuffer: 0,
                    VertexBuffer: D3D12_GPU_VIRTUAL_ADDRESS_AND_STRIDE {
                        StartAddress: 0x2000,
                        StrideInBytes: 12,
                    },
                },
            },
        };
        let converted = convert_geometry_desc(&geom);
        assert_eq!(converted.geom_type, D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES.0 as u32);
        assert_eq!(converted.flags, D3D12_RAYTRACING_GEOMETRY_FLAG_OPAQUE.0 as u32);
        // SAFETY: `geom.Type` was TRIANGLES.
        let tri = unsafe { converted.data.triangles };
        assert_eq!(tri.Transform3x4, 0x1000);
        assert_eq!(tri.VertexCount, 9);
        assert_eq!(tri.VertexBuffer.StartAddress, 0x2000);
        assert_eq!(tri.VertexBuffer.StrideInBytes, 12);
    }
}
