use serde::Serialize;
use std::fs;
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

fn invalidate_cache_sizes() {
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
        let mut best: Option<(PathBuf, u64)> = None;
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
                    if name.contains("darlinglucia") || name.contains("uninstall") {
                        continue;
                    }
                    let size = e.metadata().map(|m| m.len()).unwrap_or(0);
                    if best.as_ref().is_none_or(|b| size > b.1) {
                        best = Some((child, size));
                    }
                }
            }
        }
        if let Some((exe, _)) = best {
            return Some(exe);
        }
    }
    None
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
    let game_valid = game_exe.is_some();
    if !game_valid {
        issues.push("Select your local title folder or executable in Preflight & Tools.".into());
    }

    let bin_dir = rt.parent().map(Path::to_path_buf).unwrap_or_default();
    let homes = victory_homes();

    let d3d12_installed = bin_dir.join("D3D12").join("D3D12Core.dll").is_file();

    let mut dlss_candidates = vec![bin_dir.join("dlss")];
    let mut fsr_candidates = vec![bin_dir.join("fsr")];
    let mut mfg_candidates = vec![bin_dir.join("mfg-unlocker")];
    for h in &homes {
        dlss_candidates.push(h.join("nvidia-sdk").join("Streamline").join("bin").join("x64"));
        fsr_candidates.push(h.join("amd-fidelityfx"));
        mfg_candidates.push(h.join("mfg-unlocker"));
    }

    let dlss_path = dlss_candidates
        .iter()
        .find_map(|d| {
            ["nvngx_dlss.dll", "sl.dlss.dll", "sl.interposer.dll"]
                .into_iter()
                .map(|f| d.join(f))
                .find(|p| p.is_file())
        })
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
        PathBuf::from(r"D:\VIctory Data\intel-xess"),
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
    let mfg_installed = mfg_candidates.iter().any(|d| dir_has_any_dll(d));

    let sdl3_file = bin_dir.join("SDL3.dll");
    let sdl3_installed = sdl3_file.is_file();
    let sdl3_path = sdl3_installed.then(|| sdl3_file.to_string_lossy().to_string());

    if !d3d12_installed {
        issues.push(
            "DirectX 12 Agility SDK (bin\\D3D12\\D3D12Core.dll) is missing — click Setup D3D12."
                .into(),
        );
    }

    let s = crate::config::load_settings();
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
    let (next_name, now_enabled) = if let Some(stripped) = file.strip_suffix(".disabled") {
        (stripped.to_string(), true)
    } else {
        (format!("{file}.disabled"), false)
    };
    fs::rename(&current, mods_dir.join(next_name)).map_err(|e| e.to_string())?;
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

#[tauri::command]
pub fn uninstall_sdk(sdk_id: String, runtime_exe: String) -> Result<String, String> {
    let bin_dir = PathBuf::from(&runtime_exe)
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default();
    let homes = victory_homes();
    let targets: Vec<PathBuf> = match sdk_id.as_str() {
        "d3d12" => vec![bin_dir.join("D3D12")],
        "dlss" => {
            let mut v = vec![bin_dir.join("dlss")];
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
            let mut v = vec![bin_dir.join("mfg-unlocker")];
            for h in &homes { v.push(h.join("mfg-unlocker")); }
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
        .user_agent("DarlingLucia-Launcher/2.4.16")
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
