//! AMD Anti-Lag 2 (`IAmdExtAntiLagApi`, `44085fbe-e839-40c5-bf38-0ebc5ab4d0a6`)
//! loaded dynamically from `amdxc64.dll!AmdExtD3DCreateInterface`.
//!
//! `LARP_ANTILAG2=1` by default on native Windows AMD GPUs when XeSS-FG / XeLL is NOT active
//! (mirrors `reflex.rs`: automatically pauses while `xefg::on()` runs).
//! Under Wine / Proton (`crate::host::on_wine()`), defaults to off because `vkd3d-proton`'s
//! `UpdateAntiLagState` shim can crash before the first frame; pass `LARP_ANTILAG2=1` to force.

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

fn resolve_enabled(env_val: Option<&str>, on_wine: bool) -> bool {
    match env_val.map(|v| v.trim().to_ascii_lowercase()) {
        Some(v) if matches!(v.as_str(), "0" | "off" | "false" | "no") => false,
        Some(v) if matches!(v.as_str(), "1" | "on" | "true" | "yes") => true,
        _ => !on_wine,
    }
}

pub(crate) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let env_val = std::env::var("LARP_ANTILAG2").ok();
        let wine = crate::host::on_wine();
        let on = resolve_enabled(env_val.as_deref(), wine);
        if wine && !on && env_val.is_none() {
            tracing::info!("antilag: disabled by default under Wine/Proton (set LARP_ANTILAG2=1 to force)");
        }
        on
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

#[cfg(test)]
mod tests {
    use super::resolve_enabled;

    #[test]
    fn antilag_defaults_on_windows_and_off_under_wine() {
        assert!(resolve_enabled(None, false));
        assert!(!resolve_enabled(None, true));
    }

    #[test]
    fn antilag_env_override_wins_on_both_platforms() {
        assert!(!resolve_enabled(Some("0"), false));
        assert!(!resolve_enabled(Some("off"), false));
        assert!(resolve_enabled(Some("1"), true));
        assert!(resolve_enabled(Some("true"), true));
    }
}
