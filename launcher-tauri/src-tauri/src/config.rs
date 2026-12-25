use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphicsConfig {
    pub resolution: String,
    pub window_mode: String,
    pub upscaler: String,
    pub dlss_preset: String,
    pub frame_cap: String,
    pub control_mode: String,
    pub console_profile: String,
    pub stream_budget_mb: u32,
    pub lod_scale: String,
    pub texture_detail: String,
    pub recording_workers: String,
    pub reverb: String,
    pub ray_tracing: bool,
    pub fg_enabled: bool,
    pub fg_mode: String,
    pub fg_backend: String,
    pub skip_intro: bool,
    pub dynamic_res: bool,
    pub hdr_output: bool,
    #[serde(default)]
    pub nvapi_cvv: bool,
    #[serde(default)]
    pub dlss_ray_reconstruction: bool,
}

impl Default for GraphicsConfig {
    fn default() -> Self {
        Self {
            resolution: "720p".into(),
            window_mode: "borderless".into(),
            upscaler: "performance".into(),
            dlss_preset: "K".into(),
            frame_cap: "60".into(),
            control_mode: "auto".into(),
            console_profile: "series-s".into(),
            stream_budget_mb: 2048,
            lod_scale: "0.5".into(),
            texture_detail: "full".into(),
            recording_workers: "6".into(),
            reverb: "dry".into(),
            ray_tracing: false,
            fg_enabled: false,
            fg_mode: "2x".into(),
            fg_backend: "auto".into(),
            skip_intro: true,
            dynamic_res: false,
            hdr_output: false,
            nvapi_cvv: false,
            dlss_ray_reconstruction: false,
        }
    }
}

fn default_theme() -> String {
    "twilight".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppearanceConfig {
    /// "preset:twilight" | "preset:coastal" | "preset:matte" | "image" | "video"
    pub backdrop_mode: String,
    /// Absolute disk path to custom image/video (loaded via convertFileSrc).
    pub custom_media_path: String,
    pub blur_px: u8,
    pub dim_percent: u8,
    pub pause_on_minimize: bool,
    #[serde(default = "default_theme")]
    pub theme: String,
}

impl Default for AppearanceConfig {
    fn default() -> Self {
        Self {
            backdrop_mode: "preset:twilight".into(),
            custom_media_path: String::new(),
            blur_px: 14,
            dim_percent: 44,
            pause_on_minimize: true,
            theme: default_theme(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LastRunStats {
    pub date: String,
    pub duration_secs: u64,
    pub build_version: String,
    pub preset_summary: String,
    pub avg_fps: f64,
    pub one_percent_low_fps: f64,
    pub median_p99_ms: f64,
    pub peak_commit_gib: f64,
    pub peak_vram_mb: u32,
    pub avg_draws: u32,
    pub samples: usize,
    pub cold_cache: bool,
    pub exit_code: i32,
    #[serde(default)]
    pub avg_cpu_pct: f32,
    #[serde(default)]
    pub avg_gpu_pct: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LauncherSettings {
    #[serde(default)]
    pub revision: u64,
    pub runtime_exe: String,
    pub game_dir: String,
    #[serde(default)]
    pub data_dir: String,
    #[serde(default)]
    pub saves_dir: String,
    #[serde(default)]
    pub cache_dir: String,
    #[serde(default)]
    pub logs_dir: String,
    pub allow_native_mods: bool,
    pub skip_nv_heap_prompt: bool,
    pub spec_profile: String,
    /// Which version of the presets the saved values were last brought up to.
    #[serde(default)]
    pub preset_revision: u32,
    pub last_known_good: String,
    #[serde(default)]
    pub last_run: Option<LastRunStats>,
    pub graphics: GraphicsConfig,
    #[serde(default)]
    pub appearance: AppearanceConfig,
    #[serde(default)]
    pub f10_overrides: BTreeMap<String, String>,
    #[serde(default)]
    pub developer_mode: bool,
    #[serde(default)]
    pub env_overrides: BTreeMap<String, String>,
    #[serde(default)]
    pub env_removed: Vec<String>,
}

/// The only folder the launcher window may read files from (the asset
/// protocol's scope): custom backdrops are copied here when picked.
pub fn backdrop_dir() -> PathBuf {
    data_root().join("Backdrops")
}

/// Copy a picked or dropped image/video into `backdrop_dir()` and return the
/// copy's path, so the window never needs to read anywhere else on disk.
#[tauri::command]
pub fn import_backdrop(path: String) -> Result<String, String> {
    let src = PathBuf::from(&path);
    let ext = src
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if !matches!(
        ext.as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "mp4" | "webm"
    ) {
        return Err("Pick a PNG, JPG, WebP, MP4 or WebM file.".into());
    }
    if !src.is_file() {
        return Err("That file could not be found.".into());
    }
    let dir = backdrop_dir();
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    let dst = dir.join(format!("backdrop-{stamp}.{ext}"));
    fs::copy(&src, &dst).map_err(|e| format!("Could not copy the backdrop: {e}"))?;
    // Keep only the new copy.
    if let Ok(entries) = fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p != dst && p.is_file() {
                let _ = fs::remove_file(p);
            }
        }
    }
    Ok(dst.to_string_lossy().into_owned())
}

/// The portable ZIP carries this file beside the launcher. With it there,
/// everything the launcher and the game write goes to `Data` in that folder,
/// not to `%LOCALAPPDATA%`.
const PORTABLE_MARKER: &str = "portable.txt";

/// The launcher's own folder when this is a portable copy.
pub(crate) fn portable_home() -> Option<&'static Path> {
    static HOME: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    HOME.get_or_init(|| {
        let exe = std::env::current_exe().ok()?;
        let dir = exe.parent()?;
        dir.join(PORTABLE_MARKER).is_file().then(|| dir.to_path_buf())
    })
    .as_deref()
}

/// Points the game and its download tools at the portable folder, through the
/// environment they inherit, and returns the folder for the window's own files.
/// Call before any of them starts.
pub(crate) fn enter_portable() -> Option<PathBuf> {
    portable_home()?;
    let data = data_root();
    std::env::set_var("VICTORY_HOME", data.join("SDK"));
    std::env::set_var("LARP_SCREENSHOT_DIR", data.join("Screenshots"));
    Some(data.join("WebView"))
}

fn stored_paths(cfg: &mut LauncherSettings) -> [&mut String; 7] {
    [
        &mut cfg.runtime_exe,
        &mut cfg.game_dir,
        &mut cfg.data_dir,
        &mut cfg.saves_dir,
        &mut cfg.cache_dir,
        &mut cfg.logs_dir,
        &mut cfg.appearance.custom_media_path,
    ]
}

/// Writes paths inside the portable folder as `.\...`, so that a copied or
/// moved folder uses its own files and not those of the place it came from.
fn shorten_paths(home: &Path, cfg: &mut LauncherSettings) {
    for path in stored_paths(cfg) {
        if let Ok(rest) = Path::new(path.as_str()).strip_prefix(home) {
            *path = format!(".\\{}", rest.display());
        }
    }
}

fn expand_paths(home: &Path, cfg: &mut LauncherSettings) {
    for path in stored_paths(cfg) {
        if let Some(rest) = path.strip_prefix(".\\") {
            *path = home.join(rest).to_string_lossy().into_owned();
        }
    }
}

/// The settings as they are kept on disk.
pub(crate) fn stored(cfg: &LauncherSettings) -> LauncherSettings {
    let mut cfg = cfg.clone();
    if let Some(home) = portable_home() {
        shorten_paths(home, &mut cfg);
    }
    cfg
}

#[test]
fn a_moved_portable_folder_uses_its_own_files() {
    let (old, new) = (Path::new(r"D:\staging\a"), Path::new(r"E:\staging\b"));
    let mut cfg = LauncherSettings {
        runtime_exe: r"D:\staging\a\bin\DarlingLucia.exe".into(),
        game_dir: r"G:\title".into(),
        data_dir: r"D:\staging\a\Data".into(),
        cache_dir: r"D:\staging\ab\Cache".into(),
        ..Default::default()
    };
    shorten_paths(old, &mut cfg);
    assert_eq!(cfg.data_dir, r".\Data");
    expand_paths(new, &mut cfg);
    assert_eq!(cfg.runtime_exe, r"E:\staging\b\bin\DarlingLucia.exe");
    assert_eq!(cfg.data_dir, r"E:\staging\b\Data");
    assert_eq!(cfg.game_dir, r"G:\title", "a path outside the folder is kept");
    assert_eq!(cfg.cache_dir, r"D:\staging\ab\Cache", "so is a folder whose name only starts the same");
    assert_eq!(cfg.saves_dir, "", "an unset path stays unset");
}

pub fn data_root() -> PathBuf {
    if let Some(home) = portable_home() {
        let dir = home.join("Data");
        let _ = fs::create_dir_all(&dir);
        return dir;
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let dir = PathBuf::from(local).join("DarlingLucia");
        let _ = fs::create_dir_all(&dir);
        return dir;
    }
    PathBuf::from(".")
}

pub fn default_bundled_runtime() -> String {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for candidate in [
                dir.join("bin").join("DarlingLucia.exe"),
                dir.join("resources").join("bin").join("DarlingLucia.exe"),
                dir.join("DarlingLucia.exe"),
            ] {
                if candidate.is_file() {
                    return candidate.to_string_lossy().to_string();
                }
            }
        }
    }
    String::new()
}

fn discover_game_dir() -> String {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let marker = dir.join("game-dir.txt");
            if let Ok(s) = fs::read_to_string(marker) {
                let trimmed = s.trim();
                if !trimmed.is_empty() && Path::new(trimmed).exists() {
                    return trimmed.to_string();
                }
            }
        }
    }
    String::new()
}

impl Default for LauncherSettings {
    fn default() -> Self {
        Self {
            revision: 0,
            runtime_exe: default_bundled_runtime(),
            game_dir: discover_game_dir(),
            data_dir: String::new(),
            saves_dir: String::new(),
            cache_dir: String::new(),
            logs_dir: String::new(),
            allow_native_mods: false,
            skip_nv_heap_prompt: false,
            spec_profile: "Auto".into(),
            preset_revision: 0,
            last_known_good: concat!("v", env!("CARGO_PKG_VERSION")).into(),
            last_run: None,
            graphics: GraphicsConfig::default(),
            appearance: AppearanceConfig::default(),
            f10_overrides: BTreeMap::new(),
            developer_mode: false,
            env_overrides: BTreeMap::new(),
            env_removed: Vec::new(),
        }
    }
}

#[tauri::command]
pub fn get_system_larp_env() -> BTreeMap<String, String> {
    std::env::vars()
        .filter(|(k, _)| k.starts_with("LARP_"))
        .collect()
}

pub fn effective_data_dir(settings: &LauncherSettings) -> PathBuf {
    let t = settings.data_dir.trim();
    if !t.is_empty() {
        PathBuf::from(t)
    } else {
        data_root()
    }
}

pub fn effective_saves_dir(settings: &LauncherSettings) -> PathBuf {
    let t = settings.saves_dir.trim();
    if !t.is_empty() {
        PathBuf::from(t)
    } else {
        effective_data_dir(settings).join("data")
    }
}

pub fn effective_cache_dir(settings: &LauncherSettings) -> PathBuf {
    let t = settings.cache_dir.trim();
    if !t.is_empty() {
        PathBuf::from(t)
    } else {
        effective_data_dir(settings).join("Cache")
    }
}

pub fn effective_logs_dir(settings: &LauncherSettings) -> PathBuf {
    let t = settings.logs_dir.trim();
    if !t.is_empty() {
        PathBuf::from(t)
    } else {
        effective_data_dir(settings).join("Logs")
    }
}

pub fn current_cache_dir() -> PathBuf {
    effective_cache_dir(&load_settings().unwrap_or_default())
}

pub fn current_logs_dir() -> PathBuf {
    effective_logs_dir(&load_settings().unwrap_or_default())
}

pub fn current_saves_dir() -> PathBuf {
    effective_saves_dir(&load_settings().unwrap_or_default())
}

pub fn current_data_dir() -> PathBuf {
    effective_data_dir(&load_settings().unwrap_or_default())
}

/// Whether `runtime` is the game of another launcher install (its folder, the
/// parent of `bin`, holds a `DarlingLucia Launcher.exe`) while this launcher
/// has its own game in `own`. Every install keeps to its own game, so a test
/// install (say on D:) and the release install (on G:) never run each other's
/// build, though they share one settings file. Builds picked from the version
/// manager's `builds` folder are not installs and are kept.
fn runs_another_install(runtime: &str, own: &str) -> bool {
    if own.is_empty() {
        return false;
    }
    let rt = Path::new(runtime);
    let install = rt.parent().filter(|d| d.file_name().is_some_and(|n| n.eq_ignore_ascii_case("bin"))).and_then(Path::parent);
    let Some(install) = install else { return false };
    if !install.join("DarlingLucia Launcher.exe").is_file() {
        return false;
    }
    let same = |a: &Path, b: &Path| {
        let (a, b) = (a.canonicalize().unwrap_or_else(|_| a.to_path_buf()), b.canonicalize().unwrap_or_else(|_| b.to_path_buf()));
        a == b
    };
    !same(rt, Path::new(own))
}

#[test]
fn migration_is_idempotent_and_preserves_user_paths_and_overrides() {
    let mut raw = serde_json::to_value(LauncherSettings::default()).unwrap();
    raw.as_object_mut().unwrap().remove("revision");
    raw["lastKnownGood"] = "v2.2.0".into();
    raw["cacheDir"] = "custom-cache".into();
    raw["f10Overrides"] = serde_json::json!({"future_option":"pending"});
    let mut cfg: LauncherSettings = serde_json::from_value(raw).unwrap();
    normalize(&mut cfg);
    let once = serde_json::to_value(&cfg).unwrap();
    normalize(&mut cfg);
    assert_eq!(serde_json::to_value(&cfg).unwrap(), once);
    assert_eq!(cfg.revision, 0);
    assert_eq!(cfg.last_known_good, concat!("v", env!("CARGO_PKG_VERSION")));
    assert_eq!(cfg.cache_dir, "custom-cache");
    assert_eq!(cfg.f10_overrides["future_option"], "pending");
}

pub(crate) fn normalize(parsed: &mut LauncherSettings) {
    if let Some(home) = portable_home() {
        expand_paths(home, parsed);
    }
    let own = default_bundled_runtime();
    if parsed.runtime_exe.is_empty()
        || !Path::new(&parsed.runtime_exe).is_file()
        || runs_another_install(&parsed.runtime_exe, &own)
    {
        parsed.runtime_exe = own;
    }
    if parsed.last_known_good == "v2.2.0" {
        parsed.last_known_good = concat!("v", env!("CARGO_PKG_VERSION")).into();
    }
}

#[tauri::command]
pub fn load_settings() -> Result<LauncherSettings, String> {
    crate::settings_store::read()
}

#[tauri::command]
pub fn save_settings(settings: LauncherSettings, base: LauncherSettings) -> Result<LauncherSettings, String> {
    crate::settings_store::save(base, settings, None)
}

#[tauri::command]
pub fn get_app_paths() -> serde_json::Value {
    let s = load_settings().unwrap_or_default();
    let root = effective_data_dir(&s);
    let saves = effective_saves_dir(&s);
    let cache = effective_cache_dir(&s);
    let logs = effective_logs_dir(&s);
    let install_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_string_lossy().to_string()))
        .unwrap_or_default();
    serde_json::json!({
        "dataRoot": root.to_string_lossy(),
        "installDir": install_dir,
        "bundledRuntime": default_bundled_runtime(),
        "savesDir": saves.to_string_lossy(),
        "logsDir": logs.to_string_lossy(),
        "cacheDir": cache.to_string_lossy(),
        "modsDir": root.join("Mods").to_string_lossy(),
        "backupsDir": root.join("Backups").to_string_lossy(),
    })
}

#[cfg(test)]
mod install_tests {
    #[test]
    fn each_install_runs_its_own_game() {
        let root = std::env::temp_dir().join(format!("dl-installs-{}", std::process::id()));
        let mk = |name: &str, launcher: bool| {
            let bin = root.join(name).join("bin");
            std::fs::create_dir_all(&bin).unwrap();
            std::fs::write(bin.join("DarlingLucia.exe"), b"x").unwrap();
            if launcher {
                std::fs::write(root.join(name).join("DarlingLucia Launcher.exe"), b"x").unwrap();
            }
            bin.join("DarlingLucia.exe").to_string_lossy().to_string()
        };
        let release = mk("release", true);
        let test = mk("test", true);
        let picked = mk("builds-v2.4.4", false);
        assert!(super::runs_another_install(&test, &release), "another install's game is replaced");
        assert!(!super::runs_another_install(&release, &release), "its own game is kept");
        assert!(!super::runs_another_install(&picked, &release), "a version-manager build is kept");
        assert!(!super::runs_another_install(&test, ""), "no own game: keep the setting");
        let _ = std::fs::remove_dir_all(&root);
    }
}
