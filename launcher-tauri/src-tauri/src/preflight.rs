use serde::Serialize;
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::Command;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModEntry {
    pub file: String,
    pub size_kb: u64,
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreflightReport {
    pub runtime_exists: bool,
    pub runtime_version: Option<String>,
    pub game_valid: bool,
    pub game_exe_found: Option<String>,
    pub defender_locked: bool,
    pub d3d12_installed: bool,
    pub dlss_installed: bool,
    pub dlss_rr_installed: bool,
    pub fsr_installed: bool,
    pub xess_installed: bool,
    pub latewarp_installed: bool,
    pub mfg_installed: bool,
    pub sdl3_installed: bool,
    pub bin_dir: String,
    pub dlss_path: Option<String>,
    pub fsr_path: Option<String>,
    pub xess_path: Option<String>,
    pub latewarp_path: Option<String>,
    pub mfg_path: Option<String>,
    pub sdl3_path: Option<String>,
    pub pipeline_cache_mb: Option<u64>,
    pub dstorage_cache_mb: Option<u64>,
    pub saves_dir: String,
    pub logs_dir: String,
    pub mods: Vec<ModEntry>,
    pub issues: Vec<String>,
}

use std::sync::Mutex;

struct CacheSizeScan {
    generation: u64,
    directory: Option<PathBuf>,
    sizes: Option<(u64, u64)>,
}

static CACHED_SIZES: Mutex<CacheSizeScan> = Mutex::new(CacheSizeScan {
    generation: 0,
    directory: None,
    sizes: None,
});

fn cached_cache_sizes_mb(cache_dir: &Path) -> Option<(u64, u64)> {
    let mut guard = CACHED_SIZES.lock().ok()?;
    if guard.directory.as_deref() == Some(cache_dir) {
        return guard.sizes;
    }

    guard.generation += 1;
    guard.sizes = None;
    let generation = guard.generation;
    let dir = cache_dir.to_path_buf();
    let scan = std::thread::Builder::new().spawn(move || {
        let pipe = dir_size_bytes(&dir.join("pipelines")) / (1024 * 1024);
        let dstorage = dir_size_bytes(&dir.join("dstorage")) / (1024 * 1024);
        if let Ok(mut guard) = CACHED_SIZES.lock() {
            if guard.generation == generation {
                guard.sizes = Some((pipe, dstorage));
            }
        }
    });
    guard.directory = scan.ok().map(|_| cache_dir.to_path_buf());
    None
}

pub(crate) fn invalidate_cache_sizes() {
    if let Ok(mut guard) = CACHED_SIZES.lock() {
        guard.generation += 1;
        guard.directory = None;
        guard.sizes = None;
    }
}

#[tauri::command]
pub async fn read_cache_sizes() -> Option<(u64, u64)> {
    tauri::async_runtime::spawn_blocking(|| cached_cache_sizes_mb(&crate::config::current_cache_dir()))
        .await
        .unwrap_or_default()
}

fn dir_size_bytes(path: &Path) -> u64 {
    if !path.exists() {
        return 0;
    }
    let mut total = 0u64;
    if let Ok(entries) = fs::read_dir(path) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                total = total.saturating_add(dir_size_bytes(&p));
            } else if let Ok(meta) = entry.metadata() {
                total = total.saturating_add(meta.len());
            }
        }
    }
    total
}

fn dir_has_any_dll(path: &Path) -> bool {
    if !path.is_dir() {
        return false;
    }
    if let Ok(entries) = fs::read_dir(path) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() && dir_has_any_dll(&p) {
                return true;
            }
            if p.is_file()
                && p.extension()
                    .and_then(|s| s.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("dll"))
            {
                return true;
            }
        }
    }
    false
}

fn victory_homes() -> Vec<PathBuf> {
    let mut homes = Vec::new();
    if let Ok(vh) = std::env::var("VICTORY_HOME") {
        let trimmed = vh.trim();
        if !trimmed.is_empty() {
            homes.push(PathBuf::from(trimmed));
        }
    }
    // A portable copy neither counts nor removes what an installed one downloaded.
    if crate::config::portable_home().is_some() {
        return homes;
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        homes.push(PathBuf::from(local).join("victory"));
    }
    homes
}

fn probe_runtime_version(rt: &Path) -> Option<String> {
    if !rt.is_file() {
        return None;
    }
    let mut cmd = Command::new(rt);
    cmd.arg("--version");
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    let out = cmd.output().ok()?;
    let txt = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if txt.is_empty() { None } else { Some(txt) }
}

/// Checks whether a PE32+ executable imports Xbox GDK / Scarlett runtime DLLs
/// (e.g. `d3d12_xs.dll`, `xg_xs.dll`, `xgameplatform.dll`, `xgameruntime.dll`).
/// Reads only the PE headers and import directory (< 32 KB) so 100+ MB binaries
/// are probed in under a millisecond.
pub fn is_xbox_title_pe(path: &Path) -> bool {
    let Ok(mut f) = fs::File::open(path) else {
        return false;
    };
    let mut dos = [0u8; 64];
    if f.read_exact(&mut dos).is_err() || &dos[0..2] != b"MZ" {
        return false;
    }
    let pe_off = u32::from_le_bytes([dos[0x3C], dos[0x3D], dos[0x3E], dos[0x3F]]) as u64;
    if f.seek(SeekFrom::Start(pe_off)).is_err() {
        return false;
    }
    let mut coff = [0u8; 24];
    if f.read_exact(&mut coff).is_err() || &coff[0..4] != b"PE\0\0" {
        return false;
    }
    let num_sections = u16::from_le_bytes([coff[6], coff[7]]) as usize;
    let opt_size = u16::from_le_bytes([coff[20], coff[21]]) as usize;
    if num_sections == 0 || num_sections > 96 || !(128..=4096).contains(&opt_size) {
        return false;
    }
    let mut opt = vec![0u8; opt_size];
    if f.read_exact(&mut opt).is_err() {
        return false;
    }
    // PE32+ magic is 0x20B; Import Table data directory is at offset 120.
    let magic = u16::from_le_bytes([opt[0], opt[1]]);
    if magic != 0x20B {
        return false;
    }
    let imp_rva = u32::from_le_bytes([opt[120], opt[121], opt[122], opt[123]]);
    let imp_size = u32::from_le_bytes([opt[124], opt[125], opt[126], opt[127]]);
    if imp_rva == 0 || imp_size == 0 {
        return false;
    }
    let mut sec_buf = vec![0u8; num_sections * 40];
    if f.read_exact(&mut sec_buf).is_err() {
        return false;
    }
    let sections: Vec<(u32, u32, u32, u32)> = sec_buf
        .as_chunks::<40>()
        .0
        .iter()
        .map(|s| {
            let vsize = u32::from_le_bytes([s[8], s[9], s[10], s[11]]);
            let vaddr = u32::from_le_bytes([s[12], s[13], s[14], s[15]]);
            let rsize = u32::from_le_bytes([s[16], s[17], s[18], s[19]]);
            let roff = u32::from_le_bytes([s[20], s[21], s[22], s[23]]);
            (vsize, vaddr, rsize, roff)
        })
        .collect();
    let rva_to_off = |rva: u32| -> Option<u64> {
        sections.iter().find_map(|&(vsize, vaddr, rsize, roff)| {
            let span = vsize.max(rsize);
            if rva >= vaddr && rva < vaddr.saturating_add(span) {
                Some((rva - vaddr) as u64 + roff as u64)
            } else {
                None
            }
        })
    };
    let Some(imp_off) = rva_to_off(imp_rva) else {
        return false;
    };
    let read_len = (imp_size as usize).clamp(20, 16384);
    let mut imp_buf = vec![0u8; read_len];
    if f.seek(SeekFrom::Start(imp_off)).is_err() {
        return false;
    }
    let n = f.read(&mut imp_buf).unwrap_or(0);
    let mut name_buf = [0u8; 64];
    for desc in imp_buf[..n].as_chunks::<20>().0 {
        let orig_ft = u32::from_le_bytes([desc[0], desc[1], desc[2], desc[3]]);
        let name_rva = u32::from_le_bytes([desc[12], desc[13], desc[14], desc[15]]);
        let ft = u32::from_le_bytes([desc[16], desc[17], desc[18], desc[19]]);
        if orig_ft == 0 && name_rva == 0 && ft == 0 {
            break;
        }
        let Some(name_off) = rva_to_off(name_rva) else {
            continue;
        };
        if f.seek(SeekFrom::Start(name_off)).is_err() {
            continue;
        }
        let m = f.read(&mut name_buf).unwrap_or(0);
        let end = name_buf[..m].iter().position(|&b| b == 0).unwrap_or(m);
        if let Ok(raw) = std::str::from_utf8(&name_buf[..end]) {
            let dll = raw.to_ascii_lowercase();
            if dll.starts_with("d3d12_x")
                || dll.starts_with("xg_x")
                || matches!(
                    dll.as_str(),
                    "xgameplatform.dll" | "xgameruntime.dll" | "xcurl.dll" | "pixevt.dll"
                )
            {
                return true;
            }
        }
    }
    false
}

pub fn resolve_game_exe(game_input: &str) -> Option<PathBuf> {
    let trimmed = game_input.trim().trim_matches('"');
    if trimmed.is_empty() {
        return None;
    }
    let p = PathBuf::from(trimmed);
    if p.is_file() {
        return Some(p);
    }
    if p.is_dir() {
        let mut best_xbox: Option<(PathBuf, u64)> = None;
        let mut best_any: Option<(PathBuf, u64)> = None;
        if let Ok(rd) = fs::read_dir(&p) {
            for e in rd.flatten() {
                let child = e.path();
                if child.is_file()
                    && child
                        .extension()
                        .and_then(|s| s.to_str())
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
                {
                    let name = child
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    if name.contains("darlinglucia")
                        || name.contains("uninstall")
                        || name.contains("victory")
                        || name.contains("setup")
                    {
                        continue;
                    }
                    let size = e.metadata().map(|m| m.len()).unwrap_or(0);
                    if is_xbox_title_pe(&child) {
                        if best_xbox.as_ref().is_none_or(|b| size > b.1) {
                            best_xbox = Some((child, size));
                        }
                    } else if best_any.as_ref().is_none_or(|b| size > b.1) {
                        best_any = Some((child, size));
                    }
                }
            }
        }
        if let Some((exe, _)) = best_xbox.or(best_any) {
            return Some(exe);
        }
    }
    None
}

fn rtss_running() -> bool {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
            TH32CS_SNAPPROCESS,
        };
        let Ok(snap) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
            return false;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut found = false;
        if unsafe { Process32FirstW(snap, &mut entry) }.is_ok() {
            loop {
                let end = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..end]);
                if name.eq_ignore_ascii_case("RTSS.exe") {
                    found = true;
                    break;
                }
                if unsafe { Process32NextW(snap, &mut entry) }.is_err() {
                    break;
                }
            }
        }
        unsafe {
            let _ = CloseHandle(snap);
        }
        found
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[tauri::command]
pub async fn run_preflight(runtime_exe: String, game_dir: String) -> PreflightReport {
    tauri::async_runtime::spawn_blocking(move || run_preflight_sync(runtime_exe, game_dir))
        .await
        .unwrap_or_else(|_| PreflightReport {
            runtime_exists: false,
            runtime_version: None,
            game_valid: false,
            game_exe_found: None,
            defender_locked: false,
            d3d12_installed: false,
            dlss_installed: false,
            dlss_rr_installed: false,
            fsr_installed: false,
            xess_installed: false,
            latewarp_installed: false,
            mfg_installed: false,
            sdl3_installed: false,
            bin_dir: String::new(),
            dlss_path: None,
            fsr_path: None,
            xess_path: None,
            latewarp_path: None,
            mfg_path: None,
            sdl3_path: None,
            pipeline_cache_mb: None,
            dstorage_cache_mb: None,
            saves_dir: String::new(),
            logs_dir: String::new(),
            mods: Vec::new(),
            issues: vec!["Preflight task interrupted.".into()],
        })
}

fn run_preflight_sync(runtime_exe: String, game_dir: String) -> PreflightReport {
    let rt = PathBuf::from(&runtime_exe);
    let runtime_exists = rt.is_file();
    let mut defender_locked = false;
    let mut issues = Vec::new();

    if runtime_exists {
        if let Err(e) = fs::OpenOptions::new().read(true).open(&rt) {
            if matches!(e.raw_os_error(), Some(32) | Some(225)) {
                defender_locked = true;
                issues.push("Windows Defender or another process is locking DarlingLucia.exe.".into());
            }
        }
    } else {
        issues.push("DarlingLucia.exe runtime not found. Check Preflight & Tools paths.".into());
    }

    let runtime_version = probe_runtime_version(&rt);
    let game_exe = resolve_game_exe(&game_dir);
    let game_valid = match &game_exe {
        Some(exe) if is_xbox_title_pe(exe) => true,
        Some(exe) => {
            let fname = exe
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("executable");
            issues.push(format!(
                "{fname} is not an Xbox title executable (missing Xbox D3D12/GDK imports). Select the actual game .exe in Settings → Updates & Builds."
            ));
            false
        }
        None => {
            issues.push("Select your local title folder or executable in Preflight & Tools.".into());
            false
        }
    };

    let bin_dir = rt.parent().map(Path::to_path_buf).unwrap_or_default();
    let homes = victory_homes();

    let d3d12_installed = bin_dir.join("D3D12").join("D3D12Core.dll").is_file();

    let mut dlss_candidates = vec![
        bin_dir.join("dlss"), bin_dir.join("streamline"), bin_dir.clone(),
        bin_dir.join("nvidia-sdk").join("Streamline").join("bin").join("x64"),
    ];
    let mut fsr_candidates = vec![bin_dir.join("fsr")];
    let mut mfg_candidates = vec![bin_dir.join("mfg"), bin_dir.join("mfg-unlocker")];
    for h in &homes {
        dlss_candidates.push(h.join("nvidia-sdk").join("Streamline").join("bin").join("x64"));
        fsr_candidates.push(h.join("amd-fidelityfx"));
        mfg_candidates.push(h.join("mfg"));
        mfg_candidates.push(h.join("mfg-unlocker"));
    }

    let dlss_path = dlss_model(&dlss_candidates)
        .map(|p| p.to_string_lossy().to_string());
    let dlss_installed = dlss_path.is_some();
    let dlss_rr_installed = bin_dir.join("nvngx_dlssd.dll").is_file()
        || dlss_candidates
            .iter()
            .any(|d| d.join("nvngx_dlssd.dll").is_file());
    let fsr_path = fsr_candidates
        .iter()
        .map(|d| d.join("amd_fidelityfx_loader_dx12.dll"))
        .find(|p| p.is_file())
        .map(|p| p.to_string_lossy().to_string());
    let fsr_installed = fsr_path.is_some();
    let mut xess_candidates = Vec::new();
    if let Ok(env_dir) = std::env::var("LARP_XESS_PATH") {
        let t = env_dir.trim();
        if !t.is_empty() {
            xess_candidates.push(PathBuf::from(t));
        }
    }
    xess_candidates.extend([
        bin_dir.join("xess"),
        bin_dir.clone(),
    ]);
    let xess_path = xess_candidates
        .iter()
        .find(|d| {
            d.join("libxess.dll").is_file()
                && d.join("libxess_fg.dll").is_file()
                && d.join("libxell.dll").is_file()
        })
        .map(|d| d.to_string_lossy().to_string());
    let xess_installed = xess_path.is_some();
    let mut latewarp_candidates = vec![
        bin_dir.clone(),
        bin_dir.join("dlss"),
        bin_dir.join("streamline"),
        bin_dir.join("nvidia-sdk").join("Streamline").join("bin").join("x64"),
    ];
    if let Some(parent) = bin_dir.parent() {
        latewarp_candidates.push(parent.join("nvidia-sdk").join("Streamline").join("bin").join("x64"));
    }
    for h in &homes {
        latewarp_candidates.push(h.join("nvidia-sdk").join("Streamline").join("bin").join("x64"));
    }
    let latewarp_path = latewarp_candidates
        .iter()
        .map(|d| d.join("nvngx_latewarp.dll"))
        .find(|p| p.is_file())
        .map(|p| p.to_string_lossy().to_string());
    let latewarp_installed = latewarp_path.is_some();
    let mfg_path = mfg_candidates
        .iter()
        .find_map(|d| {
            let direct = d.join("MFGUnlocker.dll");
            if direct.is_file() {
                Some(direct)
            } else if dir_has_any_dll(d) {
                Some(d.clone())
            } else {
                None
            }
        })
        .map(|p| p.to_string_lossy().to_string());
    let mfg_installed = mfg_path.is_some();

    let sdl3_file = bin_dir.join("SDL3.dll");
    let sdl3_installed = sdl3_file.is_file();
    let sdl3_path = sdl3_installed.then(|| sdl3_file.to_string_lossy().to_string());

    if !d3d12_installed {
        issues.push(
            "DirectX 12 Agility SDK (bin\\D3D12\\D3D12Core.dll) is missing — click Setup D3D12."
                .into(),
        );
    }

    #[cfg(windows)]
    {
        use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        let mut ms = MEMORYSTATUSEX {
            dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        if unsafe { GlobalMemoryStatusEx(&mut ms) }.is_ok() {
            let avail_phys_gb = (ms.ullAvailPhys as f64) / (1024.0 * 1024.0 * 1024.0);
            if avail_phys_gb < 6.0 {
                issues.push(format!(
                    "Low free RAM ({avail_phys_gb:.1} GB available). Close browsers/editors/background apps before playing to prevent 1-4 s streaming freezes."
                ));
            }
        }
    }

    let s = crate::config::load_settings().unwrap_or_default();
    if s.graphics.fg_enabled && rtss_running() {
        issues.push(
            "RivaTuner Statistics Server (RTSS.exe) is running while Frame Generation is enabled — RTSS can cause DXGI/FG stutters or crashes."
                .into(),
        );
    }
    let root = crate::config::effective_data_dir(&s);
    let cache_dir = crate::config::effective_cache_dir(&s);
    let sizes = cached_cache_sizes_mb(&cache_dir);

    // Saves are isolated under effective saves dir (passed via LARP_DATA_DIR).
    let saves_dir = crate::config::effective_saves_dir(&s);
    let _ = fs::create_dir_all(&saves_dir);
    let logs_dir = crate::config::effective_logs_dir(&s);
    let _ = fs::create_dir_all(&logs_dir);

    let mods_dir = root.join("Mods");
    let _ = fs::create_dir_all(&mods_dir);
    let mut mods = Vec::new();
    if let Ok(entries) = fs::read_dir(&mods_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if !p.is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            let lower = name.to_ascii_lowercase();
            let enabled = lower.ends_with(".dll") || lower.ends_with(".asi");
            let disabled = lower.ends_with(".dll.disabled") || lower.ends_with(".asi.disabled");
            if enabled || disabled {
                let size_kb = entry.metadata().map(|m| m.len() / 1024).unwrap_or(0);
                mods.push(ModEntry {
                    file: name,
                    size_kb,
                    enabled,
                });
            }
        }
    }
    mods.sort_by(|a, b| a.file.cmp(&b.file));

    PreflightReport {
        runtime_exists,
        runtime_version,
        game_valid,
        game_exe_found: game_exe.map(|p| p.to_string_lossy().to_string()),
        defender_locked,
        d3d12_installed,
        dlss_installed,
        dlss_rr_installed,
        fsr_installed,
        xess_installed,
        latewarp_installed,
        mfg_installed,
        sdl3_installed,
        bin_dir: bin_dir.to_string_lossy().to_string(),
        dlss_path,
        fsr_path,
        xess_path,
        latewarp_path,
        mfg_path,
        sdl3_path,
        pipeline_cache_mb: sizes.map(|(pipe, _)| pipe),
        dstorage_cache_mb: sizes.map(|(_, dstorage)| dstorage),
        saves_dir: saves_dir.to_string_lossy().to_string(),
        logs_dir: logs_dir.to_string_lossy().to_string(),
        mods,
        issues,
    }
}

#[tauri::command]
pub fn toggle_mod(file: String) -> Result<bool, String> {
    if file.is_empty()
        || file.contains('/')
        || file.contains('\\')
        || file.contains("..")
        || file.contains(':')
    {
        return Err("Invalid mod filename.".into());
    }
    let mods_dir = crate::config::current_data_dir().join("Mods");
    let current = mods_dir.join(&file);
    if !current.is_file() {
        return Err("Mod file not found.".into());
    }
    let (name, now_enabled) = match file.strip_suffix(".disabled") {
        Some(name) => (name, true),
        None => (file.as_str(), false),
    };
    crate::mod_sets::switch(&mods_dir, name, now_enabled)?;
    Ok(now_enabled)
}

/// Runs off the window's thread: it reads the disk.
#[tauri::command]
pub async fn clean_pipeline_cache() -> Result<u64, String> {
    tauri::async_runtime::spawn_blocking(clean_pipeline_cache_blocking)
        .await
        .map_err(|e| e.to_string())?
}

fn clean_pipeline_cache_blocking() -> Result<u64, String> {
    crate::cache_move::check_idle()?;
    let pipe_dir = crate::config::current_cache_dir().join("pipelines");
    let freed_mb = dir_size_bytes(&pipe_dir) / (1024 * 1024);
    let cleaned = (|| {
        if pipe_dir.exists() {
            fs::remove_dir_all(&pipe_dir)?;
        }
        fs::create_dir_all(&pipe_dir)
    })();
    invalidate_cache_sizes();
    cleaned.map_err(|e| e.to_string())?;
    Ok(freed_mb)
}

fn is_trusted_runtime_exe(path: &Path) -> bool {
    path.is_absolute()
        && path.is_file()
        && path
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("DarlingLucia.exe") || n.eq_ignore_ascii_case("victory.exe"))
}

fn is_safe_folder_path(path: &Path) -> bool {
    use std::path::Component;
    path.is_absolute() && !path.components().any(|c| matches!(c, Component::ParentDir))
}

#[tauri::command]
pub fn uninstall_sdk(sdk_id: String, runtime_exe: String) -> Result<String, String> {
    let rt = PathBuf::from(&runtime_exe);
    if !is_trusted_runtime_exe(&rt) {
        return Err("Security check: select a valid DarlingLucia.exe runtime before modifying SDKs.".into());
    }
    let bin_dir = rt
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| "Runtime executable has no parent directory.".to_owned())?;
    let homes = victory_homes();
    let targets: Vec<PathBuf> = match sdk_id.as_str() {
        "d3d12" => vec![bin_dir.join("D3D12")],
        "dlss" => {
            let mut v = vec![bin_dir.join("dlss"), bin_dir.join("streamline")];
            for h in &homes { v.push(h.join("nvidia-sdk")); }
            v
        }
        "fsr" => {
            let mut v = vec![bin_dir.join("fsr")];
            for h in &homes { v.push(h.join("amd-fidelityfx")); }
            v
        }
        "xess" => vec![bin_dir.join("xess")],
        "mfg" => {
            let mut v = vec![bin_dir.join("mfg"), bin_dir.join("mfg-unlocker")];
            for h in &homes {
                v.push(h.join("mfg"));
                v.push(h.join("mfg-unlocker"));
            }
            v
        }
        _ => return Err(format!("Unknown SDK id: {sdk_id}")),
    };

    let mut removed = 0usize;
    for dir in targets {
        if dir.exists() {
            fs::remove_dir_all(&dir).map_err(|e| format!("Failed to remove {}: {e}", dir.display()))?;
            removed += 1;
        }
    }
    if removed == 0 {
        return Err("SDK files were not found on disk.".into());
    }
    Ok(format!("Uninstalled {sdk_id} successfully."))
}

#[tauri::command]
pub fn open_folder(path: String) -> Result<(), String> {
    let target = PathBuf::from(&path);
    if !is_safe_folder_path(&target) {
        return Err("Security check: refused relative or parent-traversal folder path.".into());
    }
    if target.is_file() {
        return Err("Refused to open a file directly; only folders are allowed.".into());
    }
    if !target.exists() {
        let _ = fs::create_dir_all(&target);
    }
    if !target.is_dir() {
        return Err("Target path is not a folder.".into());
    }
    Command::new("explorer.exe")
        .arg(&target)
        .spawn()
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
pub fn open_external_url(url: String) -> Result<(), String> {
    let trimmed = url.trim();
    let allowed = trimmed == "https://fluxer.gg/i0J9ggEM"
        || trimmed == "https://aka.ms/vs/17/release/vc_redist.x64.exe"
        || trimmed.starts_with("https://github.com/Praisser/DarlingLucia");
    if !allowed {
        return Err("Refused to open untrusted external URL.".into());
    }
    #[cfg(windows)]
    {
        Command::new("rundll32.exe")
            .args(["url.dll,FileProtocolHandler", trimmed])
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

const XESS_SDK_URL: &str = "https://github.com/intel/xess/releases/download/v3.0.2/XeSS_SDK_3.0.2.zip";
const XESS_SDK_SHA256: &str = "88b8a373f30e33f3558a77a93e634f11b8132fc3047ea1a8edeead32b8471990";

#[tauri::command]
pub async fn install_xess_sdk(runtime_exe: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || install_xess_sdk_sync(&runtime_exe))
        .await
        .map_err(|e| e.to_string())?
}

fn install_xess_sdk_sync(runtime_exe: &str) -> Result<String, String> {
    use sha2::{Digest, Sha256};

    let bin_dir = PathBuf::from(runtime_exe)
        .parent()
        .map(Path::to_path_buf)
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| "Runtime executable path is not set.".to_owned())?;
    let xess_dir = bin_dir.join("xess");
    fs::create_dir_all(&xess_dir).map_err(|e| format!("Failed to create {}: {e}", xess_dir.display()))?;

    let client = reqwest::blocking::Client::builder()
        .user_agent(concat!("DarlingLucia-Launcher/", env!("CARGO_PKG_VERSION")))
        .timeout(std::time::Duration::from_secs(180))
        .build()
        .map_err(|e| e.to_string())?;
    let bytes = client
        .get(XESS_SDK_URL)
        .send()
        .and_then(|r| r.error_for_status())
        .map_err(|e| format!("Failed to download Intel XeSS 3.0.2 SDK: {e}"))?
        .bytes()
        .map_err(|e| format!("Failed to read XeSS SDK archive: {e}"))?;

    let digest = hex::encode(Sha256::digest(&bytes));
    if !digest.eq_ignore_ascii_case(XESS_SDK_SHA256) {
        return Err(format!(
            "XeSS_SDK_3.0.2.zip SHA-256 mismatch: expected {XESS_SDK_SHA256}, got {digest}"
        ));
    }

    let tmp_root = std::env::temp_dir().join(format!("dl-xess-3.0.2-{}", std::process::id()));
    let zip_path = tmp_root.join("XeSS_SDK_3.0.2.zip");
    let extract_dir = tmp_root.join("extract");
    let _ = fs::remove_dir_all(&tmp_root);
    fs::create_dir_all(&extract_dir).map_err(|e| e.to_string())?;
    fs::write(&zip_path, &bytes).map_err(|e| e.to_string())?;

    let status = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &format!(
                "Expand-Archive -LiteralPath '{}' -DestinationPath '{}' -Force",
                zip_path.display().to_string().replace('\'', "''"),
                extract_dir.display().to_string().replace('\'', "''"),
            ),
        ])
        .creation_flags(0x0800_0000)
        .status()
        .map_err(|e| format!("Failed to extract XeSS_SDK_3.0.2.zip: {e}"))?;
    if !status.success() {
        let _ = fs::remove_dir_all(&tmp_root);
        return Err("PowerShell Expand-Archive failed for XeSS_SDK_3.0.2.zip.".to_owned());
    }

    fn find_file(dir: &Path, name: &str) -> Option<PathBuf> {
        let entries = fs::read_dir(dir).ok()?;
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                if let Some(found) = find_file(&p, name) {
                    return Some(found);
                }
            } else if p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.eq_ignore_ascii_case(name)) {
                return Some(p);
            }
        }
        None
    }

    for required in ["libxess.dll", "libxess_fg.dll", "libxell.dll"] {
        let src = find_file(&extract_dir, required).ok_or_else(|| {
            let _ = fs::remove_dir_all(&tmp_root);
            format!("{required} was not found inside XeSS_SDK_3.0.2.zip")
        })?;
        fs::copy(&src, xess_dir.join(required))
            .map_err(|e| format!("Failed to copy {required}: {e}"))?;
    }
    if let Some(license) = find_file(&extract_dir, "LICENSE.txt") {
        let _ = fs::copy(&license, xess_dir.join("LICENSE.txt"));
    }
    let _ = fs::remove_dir_all(&tmp_root);
    Ok(format!("Installed Intel XeSS 3.0.2 SDK to {}", xess_dir.display()))
}

#[tauri::command]
pub async fn import_latewarp_dll(source_path: String, runtime_exe: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || import_latewarp_dll_sync(&source_path, &runtime_exe))
        .await
        .map_err(|e| e.to_string())?
}

fn import_latewarp_dll_sync(source_path: &str, runtime_exe: &str) -> Result<String, String> {
    let src = PathBuf::from(source_path);
    if !src.is_file() {
        return Err("Selected path is not a file.".to_owned());
    }
    let name_ok = src
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("nvngx_latewarp.dll"));
    if !name_ok {
        return Err("Please select nvngx_latewarp.dll.".to_owned());
    }
    let bin_dir = PathBuf::from(runtime_exe)
        .parent()
        .map(Path::to_path_buf)
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| "Runtime executable path is not set.".to_owned())?;
    fs::create_dir_all(&bin_dir).map_err(|e| e.to_string())?;
    let dst = bin_dir.join("nvngx_latewarp.dll");
    fs::copy(&src, &dst).map_err(|e| format!("Failed to copy nvngx_latewarp.dll: {e}"))?;
    Ok(format!("Imported nvngx_latewarp.dll to {}", dst.display()))
}

// File presence only. NGX reports actual GPU support when the runtime starts.
fn dlss_model(dirs: &[PathBuf]) -> Option<PathBuf> {
    dirs.iter().map(|dir| dir.join("nvngx_dlss.dll")).find(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    #[test]
    fn dlss_requires_the_super_resolution_model() {
        let root = std::env::temp_dir().join(format!("dl-sr-test-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        for name in ["sl.interposer.dll", "sl.dlss.dll", "nvngx_dlssg.dll"] {
            std::fs::write(root.join(name), []).unwrap();
        }
        assert_eq!(super::dlss_model(std::slice::from_ref(&root)), None);
        let model = root.join("nvngx_dlss.dll");
        std::fs::write(&model, [1]).unwrap();
        assert_eq!(super::dlss_model(std::slice::from_ref(&root)), Some(model));
        std::fs::remove_dir_all(root).unwrap();
    }
    use super::{is_xbox_title_pe, resolve_game_exe};
    use std::fs;

    /// Builds a minimal synthetic PE32+ image importing a single DLL name.
    fn fake_pe64(dll_name: &str, extra_pad: usize) -> Vec<u8> {
        let mut buf = vec![0u8; 0x600 + extra_pad];
        buf[0..2].copy_from_slice(b"MZ");
        buf[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        // PE\0\0 + COFF header at 0x80
        buf[0x80..0x84].copy_from_slice(b"PE\0\0");
        buf[0x86..0x88].copy_from_slice(&1u16.to_le_bytes()); // 1 section
        buf[0x94..0x96].copy_from_slice(&0xF0u16.to_le_bytes()); // opt_size = 240
        // Optional header at 0x98
        buf[0x98..0x9A].copy_from_slice(&0x20Bu16.to_le_bytes()); // PE32+
        // Import directory at opt + 120 = 0x110: RVA 0x2000, size 40
        buf[0x110..0x114].copy_from_slice(&0x2000u32.to_le_bytes());
        buf[0x114..0x118].copy_from_slice(&40u32.to_le_bytes());
        // Section header at 0x98 + 0xF0 = 0x188 (.rdata: vaddr 0x2000, vsize 0x200, roff 0x400, rsize 0x200)
        let sec = 0x188;
        buf[sec + 8..sec + 12].copy_from_slice(&0x200u32.to_le_bytes());
        buf[sec + 12..sec + 16].copy_from_slice(&0x2000u32.to_le_bytes());
        buf[sec + 16..sec + 20].copy_from_slice(&0x200u32.to_le_bytes());
        buf[sec + 20..sec + 24].copy_from_slice(&0x400u32.to_le_bytes());
        // Import descriptor at file offset 0x400: name_rva = 0x2040
        buf[0x400..0x404].copy_from_slice(&0x2080u32.to_le_bytes());
        buf[0x40C..0x410].copy_from_slice(&0x2040u32.to_le_bytes());
        buf[0x410..0x414].copy_from_slice(&0x2080u32.to_le_bytes());
        // DLL name at file offset 0x440
        let name_bytes = dll_name.as_bytes();
        buf[0x440..0x440 + name_bytes.len()].copy_from_slice(name_bytes);
        buf
    }

    #[test]
    fn prefers_xbox_title_pe_over_larger_windows_exe() {
        let dir = std::env::temp_dir().join(format!("dl-pe-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let pc_tool = dir.join("helper_tool.exe");
        let xbox_game = dir.join("game_title.exe");
        fs::write(&pc_tool, fake_pe64("d3d12.dll", 8192)).unwrap();
        fs::write(&xbox_game, fake_pe64("d3d12_xs.dll", 0)).unwrap();

        assert!(!is_xbox_title_pe(&pc_tool));
        assert!(is_xbox_title_pe(&xbox_game));
        assert_eq!(resolve_game_exe(&dir.to_string_lossy()), Some(xbox_game));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn folder_path_guard_rejects_relative_and_parent_traversal() {
        use super::is_safe_folder_path;
        use std::path::Path;
        assert!(!is_safe_folder_path(Path::new("relative\\bin")));
        assert!(!is_safe_folder_path(Path::new(r"C:\DarlingLucia\..\Windows")));
        assert!(is_safe_folder_path(Path::new(r"C:\DarlingLucia\bin")));
    }
}
