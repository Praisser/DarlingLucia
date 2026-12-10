use serde::{Deserialize, Serialize};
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
            texture_detail: "1 level down".into(),
            recording_workers: "6".into(),
            reverb: "dry".into(),
            ray_tracing: false,
            fg_enabled: false,
            fg_mode: "2x".into(),
            fg_backend: "auto".into(),
            skip_intro: true,
            dynamic_res: false,
            hdr_output: false,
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
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LauncherSettings {
    pub runtime_exe: String,
    pub game_dir: String,
    pub allow_native_mods: bool,
    pub skip_nv_heap_prompt: bool,
    pub spec_profile: String,
    pub last_known_good: String,
    #[serde(default)]
    pub last_run: Option<LastRunStats>,
    pub graphics: GraphicsConfig,
}

pub fn data_root() -> PathBuf {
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
    let fallback = PathBuf::from(r"G:\DarlingLucia-v2-play\bin\DarlingLucia.exe");
    if fallback.is_file() {
        return fallback.to_string_lossy().to_string();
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
    // Check previous WPF launcher settings.json for seamless migration
    let legacy = PathBuf::from(r"G:\DarlingLucia-v2-play\settings.json");
    if let Ok(raw) = fs::read_to_string(legacy) {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
            if let Some(g) = val.get("Game").and_then(|v| v.as_str()) {
                if !g.is_empty() && Path::new(g).exists() {
                    return g.to_string();
                }
            }
        }
    }
    String::new()
}

impl Default for LauncherSettings {
    fn default() -> Self {
        Self {
            runtime_exe: default_bundled_runtime(),
            game_dir: discover_game_dir(),
            allow_native_mods: false,
            skip_nv_heap_prompt: false,
            spec_profile: "Auto".into(),
            last_known_good: "v2.2.0".into(),
            last_run: None,
            graphics: GraphicsConfig::default(),
        }
    }
}

fn settings_file() -> PathBuf {
    data_root().join("launcher-settings.json")
}

#[tauri::command]
pub fn load_settings() -> LauncherSettings {
    let path = settings_file();
    if let Ok(raw) = fs::read_to_string(&path) {
        if let Ok(mut parsed) = serde_json::from_str::<LauncherSettings>(&raw) {
            if parsed.runtime_exe.is_empty() || !Path::new(&parsed.runtime_exe).is_file() {
                parsed.runtime_exe = default_bundled_runtime();
            }
            return parsed;
        }
    }
    LauncherSettings::default()
}

#[tauri::command]
pub fn save_settings(settings: LauncherSettings) -> Result<(), String> {
    let path = settings_file();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let json = serde_json::to_string_pretty(&settings).map_err(|e| e.to_string())?;
    fs::write(path, json).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn get_app_paths() -> serde_json::Value {
    let root = data_root();
    let install_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_string_lossy().to_string()))
        .unwrap_or_default();
    serde_json::json!({
        "dataRoot": root.to_string_lossy(),
        "installDir": install_dir,
        "bundledRuntime": default_bundled_runtime(),
        "logsDir": root.join("Logs").to_string_lossy(),
        "cacheDir": root.join("Cache").to_string_lossy(),
        "modsDir": root.join("Mods").to_string_lossy(),
        "backupsDir": root.join("Backups").to_string_lossy(),
    })
}
