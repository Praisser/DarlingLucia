//! SEH guard and quarantine journal for AMD `amdxc64.dll` pipeline compiler crashes
//! (`LARP_COMPILER_GUARD`, default ON on native Windows AMD, `=0` kill-switch).

use std::collections::HashSet;
use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};

use windows::Win32::Foundation::E_FAIL;
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::{GUID, HRESULT, Interface};

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Fault {
    code: u32,
    at: u64,
    access: u64,
    address: u64,
}

unsafe extern "C" {
    fn larp_guarded_create(
        create: *const c_void,
        this: *mut c_void,
        desc: *const c_void,
        riid: *const GUID,
        out: *mut *mut c_void,
        fault: *mut Fault,
        strict: i32,
    ) -> HRESULT;
}

static QUARANTINE: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();

fn quarantine() -> &'static Mutex<HashSet<String>> {
    QUARANTINE.get_or_init(|| Mutex::new(HashSet::new()))
}

fn is_windows_amd() -> bool {
    static AMD: OnceLock<bool> = OnceLock::new();
    *AMD.get_or_init(|| !crate::host::on_wine() && crate::host::host().is_some_and(|h| h.is_amd()))
}

pub(crate) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| match std::env::var("LARP_COMPILER_GUARD").ok().as_deref().map(str::trim) {
        Some("0") | Some("off") | Some("false") => false,
        Some("1") | Some("on") | Some("true") => true,
        _ => is_windows_amd(),
    })
}

/// # Safety
/// Caller guarantees `desc` points to live D3D12 pipeline state data.
pub(crate) unsafe fn compute(
    device: &ID3D12Device,
    desc: &D3D12_COMPUTE_PIPELINE_STATE_DESC,
    name: &str,
) -> windows::core::Result<ID3D12PipelineState> {
    if !enabled() {
        return unsafe { device.CreateComputePipelineState(desc) };
    }
    let entry = Interface::vtable(device).CreateComputePipelineState as *const c_void;
    unsafe { call(entry, device.as_raw(), std::ptr::from_ref(desc).cast(), true, name) }
}

/// # Safety
/// Caller guarantees `desc` points to live D3D12 pipeline state data.
pub(crate) unsafe fn graphics(
    device: &ID3D12Device,
    desc: &D3D12_GRAPHICS_PIPELINE_STATE_DESC,
    name: &str,
) -> windows::core::Result<ID3D12PipelineState> {
    if !enabled() {
        return unsafe { device.CreateGraphicsPipelineState(desc) };
    }
    let entry = Interface::vtable(device).CreateGraphicsPipelineState as *const c_void;
    unsafe { call(entry, device.as_raw(), std::ptr::from_ref(desc).cast(), true, name) }
}

/// # Safety
/// Caller guarantees `desc` points to a live D3D12 pipeline state stream.
pub(crate) unsafe fn stream(
    device: &ID3D12Device2,
    desc: &D3D12_PIPELINE_STATE_STREAM_DESC,
    name: &str,
) -> windows::core::Result<ID3D12PipelineState> {
    if !enabled() {
        return unsafe { device.CreatePipelineState(desc) };
    }
    let entry = Interface::vtable(device).CreatePipelineState as *const c_void;
    unsafe { call(entry, device.as_raw(), std::ptr::from_ref(desc).cast(), false, name) }
}

unsafe fn call(
    create: *const c_void,
    this: *mut c_void,
    desc: *const c_void,
    strict_amd: bool,
    name: &str,
) -> windows::core::Result<ID3D12PipelineState> {
    if !name.is_empty() && quarantine().lock().unwrap_or_else(|e| e.into_inner()).contains(name) {
        return Err(E_FAIL.into());
    }
    let key_hash = super::crashed::key_hash_of(name);
    if !name.is_empty() && super::crashed::is_quarantined(key_hash) {
        return Err(E_FAIL.into());
    }
    let _compile_guard = (!name.is_empty()).then(|| super::crashed::CompileGuard::enter(key_hash, 0));
    if !name.is_empty() {
        super::hang_fallback::record_submitted(key_hash);
    }
    let strict = strict_amd && is_windows_amd();
    let mut fault = Fault::default();
    let mut out = std::ptr::null_mut();
    let hr = unsafe {
        larp_guarded_create(
            create,
            this,
            desc,
            &ID3D12PipelineState::IID,
            &mut out,
            &mut fault,
            i32::from(strict),
        )
    };
    if fault.code != 0 {
        tracing::warn!(
            name,
            code = format_args!("{:#x}", fault.code),
            at = format_args!("{:#x}", fault.at),
            access = fault.access,
            address = format_args!("{:#x}", fault.address),
            "AMD compiler guard caught PSO compile fault; quarantining pipeline"
        );
        if !name.is_empty() {
            quarantine().lock().unwrap_or_else(|e| e.into_inner()).insert(name.to_owned());
            super::crashed::record_current_thread_crash(key_hash, 0);
        }
        return Err(E_FAIL.into());
    }
    if hr.is_err() || out.is_null() {
        return Err(windows::core::Error::from(if hr.is_err() { hr } else { E_FAIL }));
    }
    Ok(unsafe { ID3D12PipelineState::from_raw(out) })
}
