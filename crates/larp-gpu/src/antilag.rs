//! AMD Anti-Lag 2 (`IAmdExtAntiLagApi`, `44085fbe-e839-40c5-bf38-0ebc5ab4d0a6`)
//! loaded dynamically from `amdxc64.dll!AmdExtD3DCreateInterface`.
//!
//! `LARP_ANTILAG2=1` by default on AMD GPUs when XeSS-FG / XeLL is NOT active
//! (mirrors `reflex.rs`: automatically pauses while `xefg::on()` runs).

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use windows::Win32::Graphics::Direct3D12::ID3D12Device;
use windows::core::{GUID, Interface};

const AMD_EXT_ANTILAG_GUID: GUID = GUID::from_u128(0x4408_5fbe_e839_40c5_bf38_0ebc_5ab4_d0a6);

#[repr(C)]
struct IAmdExtAntiLagVtbl {
    query_interface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    update: unsafe extern "system" fn(*mut c_void, u32, u32) -> i32,
}

#[repr(C)]
struct IAmdExtAntiLag {
    vtbl: *const IAmdExtAntiLagVtbl,
}

struct Api {
    iface: *mut IAmdExtAntiLag,
}

// SAFETY: AMD Anti-Lag 2 COM interface is called under `OnceLock` / serialized present.
unsafe impl Send for Api {}
unsafe impl Sync for Api {}

static API: OnceLock<Option<Api>> = OnceLock::new();
static PAUSED_LOGGED: AtomicBool = AtomicBool::new(false);

pub(crate) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("LARP_ANTILAG2")
            .ok()
            .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
    })
}

pub(crate) fn init(device: &ID3D12Device, is_amd: bool) {
    if !is_amd || !enabled() {
        return;
    }
    API.get_or_init(|| {
        use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
        let Ok(mod_handle) = (unsafe { GetModuleHandleW(windows::core::w!("amdxc64.dll")) }) else {
            return None;
        };
        let create_fn = unsafe { GetProcAddress(mod_handle, windows::core::s!("AmdExtD3DCreateInterface")) }?;
        type CreateInterfaceFn = unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32;
        let create: CreateInterfaceFn = unsafe { std::mem::transmute(create_fn) };
        let mut factory: *mut c_void = std::ptr::null_mut();
        let hr = unsafe { create(device.as_raw(), &AMD_EXT_ANTILAG_GUID, &mut factory) };
        if hr < 0 || factory.is_null() {
            return None;
        }
        tracing::info!("antilag: AMD Anti-Lag 2 interface active (LARP_ANTILAG2=1)");
        Some(Api {
            iface: factory.cast::<IAmdExtAntiLag>(),
        })
    });
}

pub(crate) fn update(max_fps: u32) {
    if !enabled() {
        return;
    }
    if crate::xefg::on() {
        if !PAUSED_LOGGED.swap(true, Ordering::Relaxed) {
            tracing::info!("antilag: paused while Intel XeSS-FG / XeLL pacer is active");
        }
        return;
    }
    let Some(Some(api)) = API.get() else {
        return;
    };
    unsafe {
        let vtbl = &*(*api.iface).vtbl;
        let _ = (vtbl.update)(api.iface.cast(), 1, max_fps);
    }
}
