//! Native mod DLL/ASI loader and MFG Unlocker loader for `larp`.
//!
//! - `LARP_MFG_UNLOCKER=1` or `LARP_MFG_UNLOCKER_DLL=<path>`: loads MFG Unlocker (`winmm.dll`)
//!   before the D3D12 device or Streamline initializes, unlocking DLSS Frame Generation / MFG
//!   on RTX 30-series GPUs.
//! - Built-in `mods\` loader: loads every `.dll` / `.asi` in `<larp-root>\mods`, `<exe-dir>\mods`,
//!   and `%LOCALAPPDATA%\larp\mods` (deduplicated by filename). Set `LARP_NO_MODS=1` to disable.
//! - A `winmm.dll` proxy beside `larp.exe`: `winmm.dll` is delay-loaded (`build.rs`), so it is
//!   loaded here, first, by its full path, instead of while Windows starts the process (the
//!   log and the run summary say which `winmm.dll` was loaded and from where).
//! - `LARP_HOST_NAME=<file name>` (`host_name`): the main module goes by that name while all of
//!   the above load, for mods that only start in a host program they know.
//! - Hosted start: once the title is mapped and before its code runs, every loaded mod and every
//!   DLL in `LARP_LOAD_DLLS` / `VICTORY_LOAD_DLLS` (`;`-separated) that exports
//!   `victory_on_title_mapped` gets the mapped image (unless `LARP_NO_MODS=1`).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

static MFG_LOADED: AtomicBool = AtomicBool::new(false);
static LOADED_MODS: Mutex<Vec<(PathBuf, usize)>> = Mutex::new(Vec::new());

#[allow(dead_code)]
pub fn mfg_loaded() -> bool {
    MFG_LOADED.load(Ordering::Relaxed)
}

#[cfg(windows)]
fn load_library(path: &Path) -> Result<usize, u32> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::System::LibraryLoader::LoadLibraryW;

    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    // SAFETY: NUL-terminated UTF-16 path.
    let handle = unsafe { LoadLibraryW(wide.as_ptr()) };
    if handle.is_null() {
        Err(unsafe { GetLastError() })
    } else {
        Ok(handle as usize)
    }
}

#[cfg(not(windows))]
fn load_library(_path: &Path) -> Result<usize, u32> {
    Err(0)
}

fn find_mfg_dll() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os("LARP_MFG_UNLOCKER_DLL")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
    {
        return Some(explicit);
    }
    let enabled = std::env::var("LARP_MFG_UNLOCKER").is_ok_and(|v| v.trim() == "1");
    if !enabled {
        return None;
    }
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(bin_dir) = exe.parent() {
            candidates.push(bin_dir.join("mfg").join("winmm.dll"));
            if let Some(root) = bin_dir.parent() {
                candidates.push(root.join("mfg").join("winmm.dll"));
            }
        }
    }
    if let Some(home) = std::env::var_os("VICTORY_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
    {
        candidates.push(home.join("mfg-unlocker").join("MFGUnlocker.dll"));
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
        candidates.push(local.join("larp").join("mfg").join("winmm.dll"));
        candidates.push(local.join("victory").join("mfg-unlocker").join("MFGUnlocker.dll"));
    }
    candidates.into_iter().find(|p| p.is_file())
}

/// MFG Unlocker's settings, beside the running program, and the key its menu
/// gets when they name none: End (`VK_END`). Its own default is Backspace,
/// which is "back" in the title's menus.
const MFG_SETTINGS: &str = "MFG-Unlocker\\RTX40MFG-UI.ini";
const MFG_MENU_KEY: u32 = 0x23;

/// The menu key MFG Unlocker's settings name (`[Overlay] ToggleKey`), and the
/// line its `[Overlay]` section starts on.
fn mfg_menu_key_in(text: &str) -> (Option<&str>, Option<usize>) {
    let (mut section, mut inside) = (None, false);
    for (at, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.starts_with('[') {
            inside = section.is_none() && line.eq_ignore_ascii_case("[Overlay]");
            if inside {
                section = Some(at);
            }
        } else if inside
            && let Some((key, value)) = line.split_once('=')
            && key.trim().eq_ignore_ascii_case("ToggleKey")
        {
            return (Some(value.trim()), section);
        }
    }
    (None, section)
}

/// `text` with [`MFG_MENU_KEY`] as the menu key, or nothing if it names one.
fn with_mfg_menu_key(text: &str) -> Option<String> {
    let (None, section) = mfg_menu_key_in(text) else { return None };
    let own = format!("ToggleKey={MFG_MENU_KEY}");
    let mut lines: Vec<&str> = text.lines().collect();
    match section {
        Some(at) => lines.insert(at + 1, &own),
        None => lines.extend(["[Overlay]", &own]),
    }
    Some(lines.join("\r\n") + "\r\n")
}

/// Gives MFG Unlocker's menu its key before it reads its settings, unless they
/// name one, and says which key opens the menu.
fn set_mfg_menu_key() -> &'static str {
    let Some(path) = std::env::current_exe().ok().and_then(|exe| Some(exe.parent()?.join(MFG_SETTINGS))) else {
        return "Backspace opens its menu";
    };
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(_) => return "its settings could not be read",
    };
    let Some(new) = with_mfg_menu_key(&text) else {
        return if mfg_menu_key_in(&text).0 == Some("35") { "End opens its menu" } else { "the key you chose opens its menu" };
    };
    let written = path.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(&path, new));
    if written.is_ok() { "End opens its menu" } else { "Backspace opens its menu" }
}

/// Loads MFG Unlocker before D3D12 / Streamline initialization when requested.
pub fn load_mfg() {
    let Some(dll) = find_mfg_dll() else {
        if std::env::var("LARP_MFG_UNLOCKER").is_ok_and(|v| v.trim() == "1") {
            tracing::warn!(
                "LARP_MFG_UNLOCKER=1 set, but winmm.dll was not found in mfg\\ or %LOCALAPPDATA%\\larp\\mfg\\"
            );
        }
        return;
    };
    // Held until it is loaded: what runs is what was checked.
    let approved = match larp_gpu::mfgtrust::approve(&dll) {
        Ok(approved) => approved,
        Err(why) => {
            tracing::warn!(path = %dll.display(), "MFG Unlocker not loaded: {why}");
            eprintln!("MFG Unlocker not loaded ({}): {why}", dll.display());
            return;
        }
    };
    let menu = set_mfg_menu_key();
    match load_library(approved.path()) {
        Ok(_) => {
            MFG_LOADED.store(true, Ordering::Relaxed);
            tracing::info!(path = %dll.display(), "MFG Unlocker loaded ({menu})");
            eprintln!("MFG Unlocker loaded ({}): {menu}.", dll.display());
        }
        Err(code) => {
            tracing::warn!(path = %dll.display(), error = code, "MFG Unlocker failed to load");
            eprintln!("MFG Unlocker did not load (Windows error {code}): running without it.");
        }
    }
}

/// Loads `.dll` and `.asi` mods from `LARP_MODS_DIR`, `<larp-root>\mods`, `<exe-dir>\mods`, and `%LOCALAPPDATA%\larp\mods`.
pub fn load_mods() {
    if std::env::var("LARP_NO_MODS").is_ok_and(|v| v.trim() == "1") {
        return;
    }
    let mut dirs = Vec::new();
    let virage_isolated = std::env::var("VIRAGE_AUTO").is_ok_and(|v| v.trim() == "1");
    // The launcher's own Mods folder (`%LOCALAPPDATA%\DarlingLucia\Mods`) first.
    if let Some(dir) = std::env::var_os("LARP_MODS_DIR").filter(|d| !d.is_empty()) {
        dirs.push(PathBuf::from(dir));
    }
    if !virage_isolated || dirs.is_empty() {
        if let Ok(exe) = std::env::current_exe() {
            if let Some(bin_dir) = exe.parent() {
                if let Some(root) = bin_dir.parent() {
                    dirs.push(root.join("mods"));
                }
                dirs.push(bin_dir.join("mods"));
            }
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
            dirs.push(local.join("larp").join("mods"));
        }
    }

    let mut seen_names: HashSet<String> = HashSet::new();
    let mut dlls: Vec<PathBuf> = Vec::new();

    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut found: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && p.extension().is_some_and(|ext| {
                        ext.eq_ignore_ascii_case("dll") || ext.eq_ignore_ascii_case("asi")
                    })
            })
            .collect();
        found.sort();
        for path in found {
            if let Some(file_name) = path.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()) {
                if seen_names.insert(file_name) {
                    dlls.push(path);
                }
            }
        }
    }

    for dll in dlls {
        let name = dll
            .file_stem()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        match load_library(&dll) {
            Ok(module) => {
                tracing::info!(mod_name = %name, path = %dll.display(), "mod loaded");
                eprintln!("Mod {name} loaded ({}).", dll.display());
                LOADED_MODS.lock().unwrap_or_else(|e| e.into_inner()).push((dll, module));
            }
            Err(code) => {
                tracing::warn!(mod_name = %name, path = %dll.display(), error = code, "mod failed to load");
                eprintln!("Mod {name} did not load (Windows error {code}): running without it.");
            }
        }
    }
}

/// Loads `winmm.dll` (a proxy beside `larp.exe`, else Windows' own), MFG
/// Unlocker and `mods\`, in that order. `host` (from `host_name::apply`,
/// called before anything else that can load a mod) is dropped, and the main
/// module's real name back, when they are loaded.
pub fn load_all(host: crate::host_name::Guard) {
    load_winmm(host.shown_as());
    load_mfg();
    load_mods();
    drop(host);
}

/// Loads (or finds) `winmm.dll` and says which one it is: the proxy beside
/// `larp.exe`, loaded by its full path, or Windows' own. A library loaded
/// earlier (NVIDIA's, for one) may already have pulled the proxy in.
#[cfg(windows)]
fn load_winmm(host_name: Option<&str>) {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleW, LoadLibraryW};
    use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;

    fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
        s.encode_wide().chain(Some(0)).collect()
    }
    let beside = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|d| d.join("winmm.dll")))
        .filter(|p| p.is_file());
    let name = wide("winmm.dll".as_ref());
    // SAFETY: NUL-terminated name.
    let mut module = unsafe { GetModuleHandleW(name.as_ptr()) };
    let already = !module.is_null();
    if module.is_null() {
        let target = beside.as_ref().map_or(name.clone(), |p| wide(p.as_os_str()));
        // SAFETY: NUL-terminated path or name.
        module = unsafe { LoadLibraryW(target.as_ptr()) };
    }
    if module.is_null() {
        tracing::warn!("winmm.dll did not load");
        eprintln!("mods: winmm.dll did not load.");
        return;
    }
    let mut path = [0u16; 520];
    // SAFETY: our own buffer and its length.
    let n = unsafe { GetModuleFileNameW(module, path.as_mut_ptr(), path.len() as u32) };
    let path = String::from_utf16_lossy(&path[..n as usize]);
    let mut system = [0u16; 260];
    // SAFETY: our own buffer and its length.
    let n = unsafe { GetSystemDirectoryW(system.as_mut_ptr(), system.len() as u32) };
    let system = String::from_utf16_lossy(&system[..n as usize]).to_ascii_lowercase();
    let is_system = path.to_ascii_lowercase().starts_with(&system);
    let kind = if is_system { "Windows' own" } else { "proxy beside larp" };
    let when = if already { "already loaded at startup" } else { "loaded now" };
    let host = host_name.map_or("real name".to_owned(), |n| format!("shown as {n}"));
    tracing::info!(path = %path, kind, when, host = %host, "winmm.dll");
    println!("mods           winmm.dll: {path} ({kind}, {when}); program {host} while it loaded");
    if is_system && beside.is_some() {
        tracing::warn!("a winmm.dll beside larp.exe exists, but Windows' own is the one loaded");
        println!("mods           winmm.dll beside larp.exe NOT in use: Windows' own was loaded first");
    }
}

#[cfg(not(windows))]
fn load_winmm(_host_name: Option<&str>) {}

/// The title image as handed to `victory_on_title_mapped` (host extension ABI, version 1).
#[repr(C)]
struct TitleInfo {
    struct_size: u32,
    version: u32,
    image_base: *mut core::ffi::c_void,
    image_size: u64,
    exe_path: *const u16,
}

type TitleMapped = unsafe extern "C" fn(*const TitleInfo) -> i32;

#[cfg(windows)]
fn extra_host_dlls() -> Vec<PathBuf> {
    ["LARP_LOAD_DLLS", "VICTORY_LOAD_DLLS"]
        .into_iter()
        .filter_map(|var| std::env::var(var).ok())
        .flat_map(|list| {
            list.split(';')
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .map(PathBuf::from)
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Gives the mapped title image to every mod or host DLL that exports `victory_on_title_mapped`,
/// unless `LARP_NO_MODS=1` disables mod loading.
#[cfg(windows)]
pub fn title_mapped(image_base: usize, image_size: u64, exe: &Path) {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::LibraryLoader::GetProcAddress;

    if std::env::var("LARP_NO_MODS").is_ok_and(|v| v.trim() == "1") {
        return;
    }

    let mut modules: Vec<(PathBuf, usize)> = LOADED_MODS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    for path in extra_host_dlls() {
        match load_library(&path) {
            Ok(module) => modules.push((path, module)),
            Err(code) => {
                tracing::warn!(path = %path.display(), error = code, "host dll failed to load");
                eprintln!("Host DLL {} did not load (Windows error {code}).", path.display());
            }
        }
    }
    let mut seen = HashSet::new();
    modules.retain(|(_, module)| seen.insert(*module));
    if modules.is_empty() {
        return;
    }

    // The DLL may keep the pointer for the whole run.
    let exe_w: &'static [u16] = Vec::leak(exe.as_os_str().encode_wide().chain(Some(0)).collect());
    let info = TitleInfo {
        struct_size: size_of::<TitleInfo>() as u32,
        version: 1,
        image_base: image_base as *mut _,
        image_size,
        exe_path: exe_w.as_ptr(),
    };
    for (path, module) in modules {
        // SAFETY: a loaded module and a NUL-terminated name.
        let Some(entry) = (unsafe { GetProcAddress(module as _, c"victory_on_title_mapped".as_ptr().cast()) }) else {
            continue;
        };
        // SAFETY: the export's ABI is `int(const TitleInfo*)`; `info` outlives the call.
        let entry: TitleMapped = unsafe { std::mem::transmute(entry) };
        let rc = unsafe { entry(&info) };
        tracing::info!(path = %path.display(), rc, "victory_on_title_mapped");
        eprintln!("Host DLL {}: victory_on_title_mapped returned {rc}.", path.display());
    }
}

#[cfg(not(windows))]
pub fn title_mapped(_image_base: usize, _image_size: u64, _exe: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mfg_menu_key_is_set_only_where_none_is_named() {
        let end = "[Overlay]\r\nToggleKey=35\r\n";
        assert_eq!(with_mfg_menu_key("").as_deref(), Some(end));
        assert_eq!(
            with_mfg_menu_key("[Diagnostics]\r\nLogging=0\r\n[overlay]\r\nLayoutScale=1.0\r\n").as_deref(),
            Some("[Diagnostics]\r\nLogging=0\r\n[overlay]\r\nToggleKey=35\r\nLayoutScale=1.0\r\n")
        );
        // Another section's key of that name is not the menu's.
        assert!(with_mfg_menu_key("[Keybinds]\nToggleKey=8\n").is_some_and(|t| t.ends_with(end)));
        // A key someone chose stays, Backspace too.
        assert_eq!(with_mfg_menu_key("[Overlay]\nLayoutScale=1\n togglekey = 8\n"), None);
        assert_eq!(with_mfg_menu_key(end), None);
    }
}
