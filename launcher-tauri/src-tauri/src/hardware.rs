use serde::Serialize;
use std::path::Path;
use std::process::Command;
use sysinfo::System;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HostHardware {
    pub gpu: String,
    pub vendor: String,
    pub vram_gb: f64,
    pub usable_vram_gb: f64,
    pub ram_gb: f64,
    pub commit_headroom_gb: f64,
    pub cpu: String,
    pub logical_cores: usize,
    pub os: String,
    pub dx12_2: bool,
    pub storage_free_gb: f64,
    pub nv_heap_mb: Option<u32>,
    pub nv_heap_unset: bool,
    /// The page file is off or too small for this much memory.
    pub page_file_small: bool,
    /// Whether Microsoft's C++ runtime is there for the game to start.
    pub cpp_runtime: bool,
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

#[cfg(windows)]
fn detect_dxgi_gpu() -> Option<(String, String, f64)> {
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, IDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE,
    };

    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1().ok()? };
    let mut best: Option<(String, String, u64)> = None;
    let mut idx = 0u32;
    loop {
        let adapter = match unsafe { factory.EnumAdapters1(idx) } {
            Ok(a) => a,
            Err(_) => break,
        };
        idx += 1;
        let desc = match unsafe { adapter.GetDesc1() } {
            Ok(d) => d,
            Err(_) => continue,
        };
        if (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
            continue;
        }
        let name_len = desc
            .Description
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(desc.Description.len());
        let name = String::from_utf16_lossy(&desc.Description[..name_len])
            .trim()
            .to_string();
        let vendor = match desc.VendorId {
            0x10DE => "NVIDIA",
            0x1002 | 0x1022 => "AMD",
            0x8086 => "Intel",
            _ => "Other",
        }
        .to_string();
        let vram = desc.DedicatedVideoMemory as u64;
        if best.as_ref().is_none_or(|b| vram > b.2) {
            best = Some((name, vendor, vram));
        }
    }
    best.map(|(n, v, bytes)| {
        let raw_gb = bytes as f64 / (1024.0 * 1024.0 * 1024.0);
        // Round board VRAM like 7.83 -> 8.0, 11.83 -> 12.0, 15.62 -> 16.0
        let board_gb = if (raw_gb - raw_gb.round()).abs() < 0.45 && raw_gb >= 3.5 {
            raw_gb.round()
        } else {
            round1(raw_gb)
        };
        (n, v, board_gb)
    })
}

#[cfg(not(windows))]
fn detect_dxgi_gpu() -> Option<(String, String, f64)> {
    None
}

#[cfg(windows)]
pub(crate) fn detect_memory_gb() -> (f64, f64) {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut mem = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    if unsafe { GlobalMemoryStatusEx(&mut mem) }.is_ok() {
        let gib = 1024.0 * 1024.0 * 1024.0;
        let ram = (mem.ullTotalPhys as f64 / gib).round();
        let avail_commit = round1(mem.ullAvailPageFile as f64 / gib);
        return (ram, avail_commit);
    }
    (16.0, 16.0)
}

#[cfg(not(windows))]
pub(crate) fn detect_memory_gb() -> (f64, f64) {
    (16.0, 16.0)
}

fn free_space_gb(path: &Path) -> f64 {
    free_bytes(path).map_or(0.0, |free| round1(free as f64 / (1024.0 * 1024.0 * 1024.0)))
}

/// The room left on the drive of `path`, or of C: where that is not there.
#[cfg(windows)]
pub(crate) fn free_bytes(path: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    let dir = if path.is_file() {
        path.parent().unwrap_or_else(|| Path::new("C:\\"))
    } else if path.exists() {
        path
    } else {
        Path::new("C:\\")
    };
    let wide: Vec<u16> = dir
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut free_avail = 0u64;
    let ok = unsafe { GetDiskFreeSpaceExW(PCWSTR(wide.as_ptr()), Some(&mut free_avail), None, None) };
    ok.is_ok().then_some(free_avail)
}

#[cfg(not(windows))]
pub(crate) fn free_bytes(_path: &Path) -> Option<u64> {
    None
}

pub fn probe_nv_shader_heap(runtime_exe: &Path) -> (Option<u32>, bool) {
    if !runtime_exe.is_file() {
        return (None, false);
    }
    let mut cmd = Command::new(runtime_exe);
    cmd.args(["nv-profile", "--exe", "victory.exe"]);
    if let Some(dir) = runtime_exe.parent() {
        cmd.current_dir(dir);
    }
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW

    let Ok(output) = cmd.output() else {
        return (None, false);
    };
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let lower = text.to_ascii_lowercase();
    if lower.contains("shader heap not set") {
        return (Some(512), true);
    }
    if let Some(idx) = lower.find("shader heap ") {
        let rest = &lower[idx + "shader heap ".len()..];
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if let Ok(mb) = digits.parse::<u32>() {
            return (Some(mb), mb <= 512);
        }
    }
    (None, false)
}

#[tauri::command]
pub async fn scan_hardware(runtime_exe: Option<String>, check_dir: Option<String>) -> HostHardware {
    tauri::async_runtime::spawn_blocking(move || scan_hardware_sync(runtime_exe, check_dir))
        .await
        .unwrap_or_else(|_| HostHardware {
            gpu: "DirectX 12 GPU".into(),
            vendor: "Other".into(),
            vram_gb: 8.0,
            usable_vram_gb: 7.2,
            ram_gb: 16.0,
            commit_headroom_gb: 16.0,
            cpu: "Host CPU".into(),
            logical_cores: 8,
            os: "Windows".into(),
            dx12_2: true,
            storage_free_gb: 0.0,
            nv_heap_mb: None,
            nv_heap_unset: false,
            page_file_small: false,
            cpp_runtime: true,
        })
}

/// Beside the game, where the installer puts it, or in Windows' own folder.
fn has_cpp_runtime(runtime_exe: Option<&str>) -> bool {
    let whole = |dir: &Path| {
        ["msvcp140.dll", "vcruntime140.dll", "vcruntime140_1.dll"].iter().all(|dll| dir.join(dll).is_file())
    };
    let system = std::env::var_os("SystemRoot").map(|root| Path::new(&root).join("System32"));
    runtime_exe.and_then(|exe| Path::new(exe).parent()).is_some_and(whole)
        || system.is_none_or(|dir| whole(&dir))
}

fn scan_hardware_sync(runtime_exe: Option<String>, check_dir: Option<String>) -> HostHardware {
    let (gpu, vendor, vram_gb) = detect_dxgi_gpu()
        .unwrap_or_else(|| ("Generic DirectX 12 GPU".to_string(), "Other".to_string(), 8.0));
    let usable_vram_gb = round1((vram_gb * 0.90).max(0.5));
    let (ram_gb, commit_headroom_gb) = detect_memory_gb();

    let logical_cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(8);
    let mut sys = System::new();
    sys.refresh_cpu_list(sysinfo::CpuRefreshKind::nothing());
    let cpu_brand = sys
        .cpus()
        .first()
        .map(|c| c.brand().trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("{logical_cores}-Thread Processor"));
    drop(sys);
    let cpu = format!("{cpu_brand} ({logical_cores}T)");

    let os = System::long_os_version().unwrap_or_else(|| "Windows 11 (x64)".to_string());
    let g_lower = gpu.to_ascii_lowercase();
    let dx12_2 = !(g_lower.contains("uhd")
        || g_lower.contains("hd graphics")
        || g_lower.contains("gtx 10")
        || g_lower.contains("gtx 9")
        || g_lower.contains("rx 5"));

    let check_path = check_dir
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(Path::new)
        .unwrap_or_else(|| Path::new("C:\\"));
    let storage_free_gb = free_space_gb(check_path);

    let (nv_heap_mb, nv_heap_unset) = if vendor == "NVIDIA" {
        runtime_exe
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|p| probe_nv_shader_heap(Path::new(p)))
            .unwrap_or((None, false))
    } else {
        (None, false)
    };

    HostHardware {
        gpu,
        vendor,
        vram_gb,
        usable_vram_gb,
        ram_gb,
        commit_headroom_gb,
        cpu,
        logical_cores,
        os,
        dx12_2,
        storage_free_gb,
        nv_heap_mb,
        nv_heap_unset,
        page_file_small: crate::page_file::now().too_small(ram_gb),
        cpp_runtime: has_cpp_runtime(runtime_exe.as_deref()),
    }
}
