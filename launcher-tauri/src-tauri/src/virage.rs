use crate::config::LauncherSettings;
use crate::preflight::resolve_game_exe;
use crate::runner::{apply_settings_to_command, resolve_launch_exe, RunnerState};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, State};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

pub const VIRAGE_VERSION: &str = "v1.1.2";
const VIRAGE_HEADLESS_URL: &str =
    "https://github.com/VIrage-bench/VIrage/releases/download/v1.1.2/virage-v1.1.2-headless-win-x64.zip";
const VIRAGE_HEADLESS_SHA256: &str =
    "ad61aef92d75afbdf7e4d49d50f48e9afc232d759b5cf028362a84e3d6b9a0d3";

#[derive(Default)]
pub struct VirageState {
    pub running: Arc<AtomicBool>,
    pub cancel_requested: Arc<AtomicBool>,
    pub active_child_pid: Arc<Mutex<Option<u32>>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VirageRouteInfo {
    pub rel_path: String,
    pub name: String,
    pub kind: String, // "flight" | "track"
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VirageStatus {
    pub installed: bool,
    pub version: String,
    pub virage_dir: String,
    pub mods_dir: String,
    pub app_exe: String,
    pub outputs_dir: String,
    pub routes: Vec<VirageRouteInfo>,
    pub running: bool,
    pub missing_files: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VirageIdleReport {
    pub idle: bool,
    pub exit_code: i32,
    pub summary: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VirageRunRequest {
    pub route: String,
    pub preset: String,
    pub measured_runs: u32,
    pub warmup_runs: String, // "auto" | "0" | "1"
    pub between_runs_pause_s: u32,
    pub run_mode: String, // "same_session" | "restart_after_prewarm" | "fresh_process_per_run"
    pub label: String,
    pub proof_screenshots: bool,
    pub strict_sys_pause: bool,
    pub max_streaming_pause_ms: u32,
    pub wait_for_idle: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VirageProgressEvent {
    pub running: bool,
    pub queue_index: usize,
    pub queue_total: usize,
    pub step_index: usize,
    pub step_total: usize,
    pub stage: String,
    pub route: String,
    pub preset: String,
    pub series_dir: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VirageLogEvent {
    pub level: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VirageFinishedEvent {
    pub cancelled: bool,
    pub completed: usize,
    pub failed: usize,
    pub last_series_dir: String,
    pub summary: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VirageVerifyOutcome {
    pub passed: bool,
    pub exit_code: i32,
    pub output: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VirageResultSummary {
    pub id: String,
    pub name: String,
    pub dir: String,
    pub timestamp: String,
    pub route: String,
    pub preset: String,
    pub label: String,
    pub pass_count: usize,
    pub valid_runs: usize,
    pub measured_runs: usize,
    pub has_prewarm: bool,
    pub valid: bool,
    pub invalid_reason: Option<String>,
    pub avg_fps: Option<f64>,
    pub low_1pct_fps: Option<f64>,
    pub low_01pct_fps: Option<f64>,
    pub p50_ms: Option<f64>,
    pub p95_ms: Option<f64>,
    pub p99_ms: Option<f64>,
    pub worst_ms: Option<f64>,
    pub stutter_pct: Option<f64>,
    pub hitches_50: u64,
    pub hitches_100: u64,
    pub hitches_250: u64,
    pub peak_vram_mb: Option<f64>,
    pub seal: String,
    pub rated: bool,
    pub fg_status: String,
    pub bg_verdict: String,
    pub upscalers: Vec<String>,
    pub base_profile: String,
    pub render_size: String,
    pub output_size: String,
    pub has_report_html: bool,
    pub report_path: String,
    pub screenshots_count: usize,
}

fn utc_stamp_now() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;
    let sec = rem % 60;
    // Howard Hinnant's civil-from-days algorithm (UTC).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = y + i64::from(m <= 2);
    format!("{y:04}{m:02}{d:02}-{hour:02}{min:02}{sec:02}Z")
}

fn sanitize_slug(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') {
            out.push(ch);
        } else if matches!(ch, ' ' | '.' | '/' | '\\') && !out.ends_with('_') {
            out.push('_');
        }
    }
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() {
        "run".to_string()
    } else {
        trimmed.chars().take(48).collect()
    }
}

/// Resolves the DarlingLucia install root directory (e.g. `D:\DarlingLucia`
/// when `runtime_exe` is `D:\DarlingLucia\bin\DarlingLucia.exe`).
pub fn darlinglucia_root_dir(settings: &LauncherSettings) -> PathBuf {
    let rt = Path::new(settings.runtime_exe.trim());
    if !settings.runtime_exe.trim().is_empty() {
        if let Some(bin_dir) = rt.parent() {
            if bin_dir
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case("bin"))
            {
                if let Some(root) = bin_dir.parent() {
                    return root.to_path_buf();
                }
            }
            return bin_dir.to_path_buf();
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            return dir.to_path_buf();
        }
    }
    crate::config::effective_data_dir(settings)
}

/// Resolves `<install>/bin/virage` (falling back to `<data_dir>/virage`).
pub fn virage_install_dir(settings: &LauncherSettings) -> PathBuf {
    let rt = Path::new(settings.runtime_exe.trim());
    if !settings.runtime_exe.trim().is_empty() {
        if let Some(bin_dir) = rt.parent() {
            let candidate = bin_dir.join("virage");
            if candidate.join("mods").join("VIrage.asi").is_file() {
                return candidate;
            }
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let bundled = dir.join("bin").join("virage");
            if bundled.join("mods").join("VIrage.asi").is_file() {
                return bundled;
            }
        }
    }
    if !settings.runtime_exe.trim().is_empty() {
        if let Some(bin_dir) = rt.parent() {
            return bin_dir.join("virage");
        }
    }
    crate::config::effective_data_dir(settings).join("virage")
}

/// Resolves `<darlinglucia_root>/virage-outputs` and ensures it exists.
pub fn virage_outputs_dir(settings: &LauncherSettings) -> PathBuf {
    let primary = darlinglucia_root_dir(settings).join("virage-outputs");
    if fs::create_dir_all(&primary).is_ok() {
        return primary;
    }
    let fallback = crate::config::effective_data_dir(settings).join("virage-outputs");
    let _ = fs::create_dir_all(&fallback);
    fallback
}

fn scan_routes(mods_dir: &Path) -> Vec<VirageRouteInfo> {
    let mut out = Vec::new();
    let tracks_dir = mods_dir.join("tracks");
    if let Ok(entries) = fs::read_dir(&tracks_dir) {
        let mut items: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && p.extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("toml"))
            })
            .collect();
        items.sort();
        for p in items {
            if let Some(fname) = p.file_name().and_then(|n| n.to_str()) {
                let stem = p.file_stem().and_then(|n| n.to_str()).unwrap_or(fname);
                out.push(VirageRouteInfo {
                    rel_path: format!("tracks/{fname}"),
                    name: stem.to_string(),
                    kind: "track".to_string(),
                });
            }
        }
    }
    let routes_dir = mods_dir.join("routes");
    if let Ok(entries) = fs::read_dir(&routes_dir) {
        let mut items: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && p.extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("flight"))
            })
            .collect();
        items.sort();
        for p in items {
            if let Some(fname) = p.file_name().and_then(|n| n.to_str()) {
                let stem = p.file_stem().and_then(|n| n.to_str()).unwrap_or(fname);
                out.push(VirageRouteInfo {
                    rel_path: format!("routes/{fname}"),
                    name: stem.to_string(),
                    kind: "flight".to_string(),
                });
            }
        }
    }
    out
}

#[tauri::command]
pub fn get_virage_status(state: State<'_, VirageState>) -> Result<VirageStatus, String> {
    let settings = crate::config::load_settings()?;
    let vdir = virage_install_dir(&settings);
    let mods_dir = vdir.join("mods");
    let app_exe = vdir.join("VIrage-App.exe");
    let outputs_dir = virage_outputs_dir(&settings);

    let mut missing = Vec::new();
    if !app_exe.is_file() {
        missing.push("VIrage-App.exe".to_string());
    }
    if !mods_dir.join("VIrage.asi").is_file() {
        missing.push("mods/VIrage.asi".to_string());
    }
    if !mods_dir.join("VIrage.ini").is_file() {
        missing.push("mods/VIrage.ini".to_string());
    }
    let routes = scan_routes(&mods_dir);
    if routes.is_empty() {
        missing.push("mods/routes & tracks".to_string());
    }

    Ok(VirageStatus {
        installed: missing.is_empty(),
        version: VIRAGE_VERSION.to_string(),
        virage_dir: vdir.to_string_lossy().into_owned(),
        mods_dir: mods_dir.to_string_lossy().into_owned(),
        app_exe: app_exe.to_string_lossy().into_owned(),
        outputs_dir: outputs_dir.to_string_lossy().into_owned(),
        routes,
        running: state.running.load(Ordering::Relaxed),
        missing_files: missing,
    })
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|e| format!("Failed to create {}: {e}", dst.display()))?;
    for entry in fs::read_dir(src).map_err(|e| format!("Failed to read {}: {e}", src.display()))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        let target = dst.join(entry.file_name());
        if path.is_dir() {
            copy_dir_recursive(&path, &target)?;
        } else {
            fs::copy(&path, &target)
                .map_err(|e| format!("Failed to copy {} to {}: {e}", path.display(), target.display()))?;
        }
    }
    Ok(())
}

#[tauri::command]
pub fn install_virage_bundle(app: AppHandle) -> Result<VirageStatus, String> {
    let settings = crate::config::load_settings()?;
    let vdir = virage_install_dir(&settings);
    let _ = app.emit(
        "virage-log",
        VirageLogEvent {
            level: "INFO".into(),
            message: format!("Downloading VIrage {VIRAGE_VERSION} headless bundle..."),
        },
    );

    let client = reqwest::blocking::Client::builder()
        .user_agent("DarlingLucia-Launcher")
        .build()
        .map_err(|e| format!("HTTP client error: {e}"))?;
    let resp = client
        .get(VIRAGE_HEADLESS_URL)
        .send()
        .map_err(|e| format!("Failed to download VIrage {VIRAGE_VERSION}: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("VIrage download failed with HTTP {}", resp.status()));
    }
    let bytes = resp.bytes().map_err(|e| format!("Failed reading VIrage zip: {e}"))?;

    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    let actual_sha = hex::encode(hasher.finalize());
    if !actual_sha.eq_ignore_ascii_case(VIRAGE_HEADLESS_SHA256) {
        return Err(format!(
            "VIrage {VIRAGE_VERSION} SHA-256 mismatch: expected {VIRAGE_HEADLESS_SHA256}, got {actual_sha}"
        ));
    }

    let tmp_root = std::env::temp_dir().join(format!("dl-virage-{}", utc_stamp_now()));
    let zip_path = tmp_root.join("virage.zip");
    let extract_dir = tmp_root.join("extracted");
    fs::create_dir_all(&extract_dir).map_err(|e| format!("Temp dir error: {e}"))?;
    fs::write(&zip_path, &bytes).map_err(|e| format!("Failed writing temp zip: {e}"))?;

    let mut cmd = Command::new("powershell");
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        &format!(
            "Expand-Archive -LiteralPath '{}' -DestinationPath '{}' -Force",
            zip_path.display().to_string().replace('\'', "''"),
            extract_dir.display().to_string().replace('\'', "''")
        ),
    ]);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    let status = cmd
        .status()
        .map_err(|e| format!("Failed to extract VIrage archive: {e}"))?;
    if !status.success() {
        let _ = fs::remove_dir_all(&tmp_root);
        return Err("PowerShell Expand-Archive failed extracting VIrage.".into());
    }

    // Find the root folder inside the extracted zip containing VIrage-App.exe.
    let source_root = if extract_dir.join("VIrage-App.exe").is_file() {
        extract_dir.clone()
    } else {
        fs::read_dir(&extract_dir)
            .ok()
            .and_then(|rd| {
                rd.flatten()
                    .map(|e| e.path())
                    .find(|p| p.is_dir() && p.join("VIrage-App.exe").is_file())
            })
            .ok_or_else(|| "Extracted archive does not contain VIrage-App.exe".to_string())?
    };

    fs::create_dir_all(&vdir).map_err(|e| format!("Failed creating {}: {e}", vdir.display()))?;
    copy_dir_recursive(&source_root, &vdir)?;
    let _ = fs::remove_dir_all(&tmp_root);

    let _ = app.emit(
        "virage-log",
        VirageLogEvent {
            level: "INFO".into(),
            message: format!(
                "VIrage {VIRAGE_VERSION} installed and SHA-256 verified at {}",
                vdir.display()
            ),
        },
    );

    let mods_dir = vdir.join("mods");
    let outputs_dir = virage_outputs_dir(&settings);
    let routes = scan_routes(&mods_dir);
    Ok(VirageStatus {
        installed: vdir.join("VIrage-App.exe").is_file() && mods_dir.join("VIrage.asi").is_file(),
        version: VIRAGE_VERSION.to_string(),
        virage_dir: vdir.to_string_lossy().into_owned(),
        mods_dir: mods_dir.to_string_lossy().into_owned(),
        app_exe: vdir.join("VIrage-App.exe").to_string_lossy().into_owned(),
        outputs_dir: outputs_dir.to_string_lossy().into_owned(),
        routes,
        running: false,
        missing_files: Vec::new(),
    })
}

fn run_virage_app(app_exe: &Path, args: &[String]) -> Result<(i32, String), String> {
    if !app_exe.is_file() {
        return Err(format!(
            "VIrage-App.exe not found at {}. Install VIrage first.",
            app_exe.display()
        ));
    }
    let mut cmd = Command::new(app_exe);
    cmd.args(args).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    let out = cmd
        .output()
        .map_err(|e| format!("Failed to run VIrage-App.exe: {e}"))?;
    let code = out.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let combined = if stderr.trim().is_empty() {
        stdout.trim().to_string()
    } else if stdout.trim().is_empty() {
        stderr.trim().to_string()
    } else {
        format!("{}\n{}", stdout.trim(), stderr.trim())
    };
    Ok((code, combined))
}

fn format_idle_summary(code: i32, output: &str) -> String {
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(output) {
        let status = val.get("status").and_then(|v| v.as_str()).unwrap_or(if code == 0 { "IDLE" } else { "BUSY" });
        let cpu = val.pointer("/last_sample/background_cpu_pct").and_then(|v| v.as_f64());
        let gpu = val.pointer("/last_sample/background_gpu_pct").and_then(|v| v.as_f64());
        let ram_gb = val
            .pointer("/last_sample/ram_available_mib")
            .and_then(|v| v.as_f64())
            .map(|m| m / 1024.0);
        let reasons: Vec<&str> = val
            .get("reasons")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str()).collect())
            .unwrap_or_default();
        let metrics = match (cpu, gpu, ram_gb) {
            (Some(c), Some(g), Some(r)) => format!("BG CPU {c:.1}% · BG GPU {g:.1}% · Free RAM {r:.1} GB"),
            _ => String::new(),
        };
        if !reasons.is_empty() && !metrics.is_empty() {
            return format!("{status} ({metrics}) — {}", reasons.join(", "));
        }
        if !metrics.is_empty() {
            return format!("{status} ({metrics})");
        }
        return status.to_string();
    }
    if output.is_empty() {
        if code == 0 {
            "Host is idle and ready for benchmarking.".into()
        } else {
            "Background CPU/GPU activity detected.".into()
        }
    } else {
        output.lines().take(3).collect::<Vec<_>>().join(" ")
    }
}

#[tauri::command]
pub async fn check_virage_idle() -> Result<VirageIdleReport, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let settings = crate::config::load_settings()?;
        let app_exe = virage_install_dir(&settings).join("VIrage-App.exe");
        let (code, output) = run_virage_app(
            &app_exe,
            &["check-idle".into(), "--timeout".into(), "2".into()],
        )?;
        Ok(VirageIdleReport {
            idle: code == 0,
            exit_code: code,
            summary: format_idle_summary(code, &output),
        })
    })
    .await
    .map_err(|e| format!("Idle check task failed: {e}"))?
}

/// RAII guard that temporarily writes PortWatch / sealed preset overrides to
/// `<title_data_dir>/settings.ini` and restores the exact original file when
/// the benchmark item finishes or is cancelled.
struct SettingsIniGuard {
    path: Option<PathBuf>,
    original: Option<Vec<u8>>,
}

impl SettingsIniGuard {
    fn apply(settings: &LauncherSettings, overrides: &BTreeMap<String, String>) -> Result<Self, String> {
        if overrides.is_empty() {
            return Ok(Self {
                path: None,
                original: None,
            });
        }
        let saves_dir = crate::config::effective_saves_dir(settings);
        let Some(title_dir) = crate::f10sync::title_at(&saves_dir) else {
            return Ok(Self {
                path: None,
                original: None,
            });
        };
        let ini_path = title_dir.join("settings.ini");
        let original = fs::read(&ini_path).ok();
        crate::f10sync::flush_at(&title_dir, overrides)?;
        Ok(Self {
            path: Some(ini_path),
            original,
        })
    }
}

impl Drop for SettingsIniGuard {
    fn drop(&mut self) {
        if let Some(ref path) = self.path {
            match &self.original {
                Some(bytes) => {
                    let _ = fs::write(path, bytes);
                }
                None => {
                    let _ = fs::remove_file(path);
                }
            }
        }
    }
}

/// Resolves the user's preferred upscaler family (`dlss`, `fsr`, `xess`,
/// `dittosr`) at 66.67% Quality scale (`0.6667` -> 1280x720 at 1080p,
/// 2560x1440 at 4K), defaulting to `dlss` when upscaling was `off`.
fn quality_upscaler_for(base: &LauncherSettings) -> (&'static str, &'static str) {
    let raw = base
        .f10_overrides
        .get("upscaler")
        .map(String::as_str)
        .unwrap_or(base.graphics.upscaler.as_str())
        .trim()
        .to_ascii_lowercase();
    if raw.starts_with("fsr") {
        ("fsr", "fsr-quality")
    } else if raw.starts_with("xess") {
        ("xess", "xess-quality")
    } else if raw == "dittosr" {
        ("dittosr", "quality")
    } else {
        ("dlss", "quality")
    }
}

/// Prepares effective `LauncherSettings` and temporary `settings.ini` overrides
/// that satisfy VIrage's strict compliance verifier for PortWatch Series S/X
/// and standard sealed presets without mutating the user's saved configuration.
fn prepare_preset_settings(
    base: &LauncherSettings,
    preset: &str,
) -> (LauncherSettings, BTreeMap<String, String>, Option<&'static str>) {
    let key = preset.trim().to_ascii_lowercase();
    let mut eff = base.clone();
    let mut ini = BTreeMap::new();

    match key.as_str() {
        "portwatch-series-s" => {
            let (family, quick) = quality_upscaler_for(base);
            eff.graphics.console_profile = "series-s".into();
            eff.graphics.resolution = "1080p".into();
            eff.graphics.upscaler = quick.into();
            eff.graphics.ray_tracing = true;
            eff.graphics.fg_enabled = false;
            eff.graphics.dynamic_res = false;
            eff.graphics.frame_cap = "1000".into();

            eff.f10_overrides.insert("console".into(), "series s".into());
            eff.f10_overrides.insert("resolution".into(), "1920x1080".into());
            eff.f10_overrides.insert("upscaler".into(), family.into());
            eff.f10_overrides.insert("upscaler_mode".into(), "quality".into());
            eff.f10_overrides.insert("frame_generation".into(), "off".into());
            eff.f10_overrides.insert("dynamic_resolution".into(), "off".into());
            eff.f10_overrides.insert("motion_blur".into(), "off".into());
            eff.f10_overrides.insert("frame_rate".into(), "1000".into());
            eff.f10_overrides.insert("rt_directional_shadows".into(), "low".into());
            eff.f10_overrides.insert("rt_local_shadows".into(), "low".into());
            if !eff.f10_overrides.contains_key("perf_overlay") {
                eff.f10_overrides.insert("perf_overlay".into(), "bar".into());
            }

            for k in [
                "console",
                "resolution",
                "upscaler",
                "upscaler_mode",
                "frame_generation",
                "dynamic_resolution",
                "motion_blur",
                "frame_rate",
                "rt_directional_shadows",
                "rt_local_shadows",
            ] {
                if let Some(v) = eff.f10_overrides.get(k) {
                    ini.insert(k.into(), v.clone());
                }
            }
            (
                eff,
                ini,
                Some("PortWatch Series S enforced: Series S · 1280x720 -> 1920x1080 (66.67% Quality) · RT Shadows Low · Motion Blur Off · FG Off · DRS Off · Uncapped"),
            )
        }
        "portwatch-series-x" => {
            let (family, quick) = quality_upscaler_for(base);
            eff.graphics.console_profile = "series-x".into();
            eff.graphics.resolution = "4k".into();
            eff.graphics.upscaler = quick.into();
            eff.graphics.ray_tracing = true;
            eff.graphics.fg_enabled = false;
            eff.graphics.dynamic_res = false;
            eff.graphics.frame_cap = "1000".into();

            eff.f10_overrides.insert("console".into(), "series x".into());
            eff.f10_overrides.insert("resolution".into(), "3840x2160".into());
            eff.f10_overrides.insert("upscaler".into(), family.into());
            eff.f10_overrides.insert("upscaler_mode".into(), "quality".into());
            eff.f10_overrides.insert("frame_generation".into(), "off".into());
            eff.f10_overrides.insert("dynamic_resolution".into(), "off".into());
            eff.f10_overrides.insert("motion_blur".into(), "off".into());
            eff.f10_overrides.insert("frame_rate".into(), "1000".into());
            eff.f10_overrides.insert("rt_directional_shadows".into(), "ultra".into());
            eff.f10_overrides.insert("rt_local_shadows".into(), "ultra".into());
            if !eff.f10_overrides.contains_key("perf_overlay") {
                eff.f10_overrides.insert("perf_overlay".into(), "bar".into());
            }

            for k in [
                "console",
                "resolution",
                "upscaler",
                "upscaler_mode",
                "frame_generation",
                "dynamic_resolution",
                "motion_blur",
                "frame_rate",
                "rt_directional_shadows",
                "rt_local_shadows",
            ] {
                if let Some(v) = eff.f10_overrides.get(k) {
                    ini.insert(k.into(), v.clone());
                }
            }
            (
                eff,
                ini,
                Some("PortWatch Series X enforced: Series X · 2560x1440 -> 3840x2160 (66.67% Quality) · RT Shadows Ultra · Motion Blur Off · FG Off · DRS Off · Uncapped"),
            )
        }
        "1080p-standard" => {
            eff.graphics.console_profile = "series-s".into();
            eff.graphics.resolution = "1080p".into();
            eff.graphics.fg_enabled = false;
            eff.graphics.dynamic_res = false;
            eff.graphics.frame_cap = "1000".into();

            eff.f10_overrides.insert("console".into(), "series s".into());
            eff.f10_overrides.insert("resolution".into(), "1920x1080".into());
            eff.f10_overrides.insert("frame_generation".into(), "off".into());
            eff.f10_overrides.insert("dynamic_resolution".into(), "off".into());
            eff.f10_overrides.insert("motion_blur".into(), "off".into());
            eff.f10_overrides.insert("frame_rate".into(), "1000".into());
            for k in ["console", "resolution", "frame_generation", "dynamic_resolution", "motion_blur", "frame_rate"] {
                if let Some(v) = eff.f10_overrides.get(k) {
                    ini.insert(k.into(), v.clone());
                }
            }
            (
                eff,
                ini,
                Some("1080p-standard enforced: Series S · 1920x1080 · Motion Blur Off · FG Off · DRS Off · Uncapped"),
            )
        }
        "1440p-high" => {
            eff.graphics.console_profile = "series-x".into();
            eff.graphics.resolution = "1440p".into();
            eff.graphics.fg_enabled = false;
            eff.graphics.dynamic_res = false;
            eff.graphics.frame_cap = "1000".into();

            eff.f10_overrides.insert("console".into(), "series x".into());
            eff.f10_overrides.insert("resolution".into(), "2560x1440".into());
            eff.f10_overrides.insert("frame_generation".into(), "off".into());
            eff.f10_overrides.insert("dynamic_resolution".into(), "off".into());
            eff.f10_overrides.insert("motion_blur".into(), "off".into());
            eff.f10_overrides.insert("frame_rate".into(), "1000".into());
            for k in ["console", "resolution", "frame_generation", "dynamic_resolution", "motion_blur", "frame_rate"] {
                if let Some(v) = eff.f10_overrides.get(k) {
                    ini.insert(k.into(), v.clone());
                }
            }
            (
                eff,
                ini,
                Some("1440p-high enforced: Series X · 2560x1440 · Motion Blur Off · FG Off · DRS Off · Uncapped"),
            )
        }
        _ => (eff, ini, None),
    }
}

fn write_port_manifest(series_dir: &Path, settings: &LauncherSettings) -> Option<PathBuf> {
    let g = &settings.graphics;
    let manifest = serde_json::json!({
        "schema_version": 1,
        "port": "darlinglucia",
        "version": env!("CARGO_PKG_VERSION"),
        "settings": {
            "resolution": g.resolution,
            "upscaler": g.upscaler,
            "console_profile": g.console_profile,
            "ray_tracing": g.ray_tracing,
            "frame_generation": g.fg_enabled,
            "stream_budget_mb": g.stream_budget_mb,
            "lod_scale": g.lod_scale,
            "texture_detail": g.texture_detail
        },
        "info": {
            "spec_profile": settings.spec_profile
        }
    });
    let path = series_dir.join("port.json");
    if let Ok(text) = serde_json::to_string_pretty(&manifest) {
        if fs::write(&path, text).is_ok() {
            return Some(path);
        }
    }
    None
}

fn build_step_plan(req: &VirageRunRequest) -> Vec<(String, u32, String, Option<u32>)> {
    let is_portwatch = req.preset == "portwatch-series-x" || req.preset == "portwatch-series-s";
    if is_portwatch || req.run_mode == "same_session" {
        return vec![(
            "Full benchmark series".into(),
            req.measured_runs,
            req.warmup_runs.clone(),
            None,
        )];
    }
    let mut steps = Vec::new();
    let wants_warmup = req.warmup_runs == "1" || (req.warmup_runs == "auto" && req.measured_runs >= 2);
    if wants_warmup {
        steps.push(("Prewarm pass".into(), 0, "1".into(), None));
    }
    if req.run_mode == "restart_after_prewarm" {
        if req.measured_runs > 0 {
            steps.push(("Measured series (fresh process)".into(), req.measured_runs, "0".into(), None));
        }
    } else {
        // fresh_process_per_run
        for idx in 1..=req.measured_runs {
            steps.push((format!("Measured run {idx}/{}", req.measured_runs), 1, "0".into(), Some(idx)));
        }
    }
    if steps.is_empty() {
        steps.push(("Prewarm pass".into(), 0, "1".into(), None));
    }
    steps
}

#[tauri::command]
pub fn run_virage_benchmark(
    app: AppHandle,
    runner_state: State<'_, RunnerState>,
    virage_state: State<'_, VirageState>,
    queue: Vec<VirageRunRequest>,
) -> Result<String, String> {
    if queue.is_empty() {
        return Err("Benchmark queue is empty.".into());
    }
    if virage_state.running.load(Ordering::Acquire) {
        return Err("A VIrage benchmark is already running.".into());
    }
    if runner_state
        .active_pid
        .lock()
        .map_err(|e| e.to_string())?
        .is_some()
    {
        return Err("DarlingLucia is currently running. Stop the game before starting a VIrage benchmark.".into());
    }

    let settings = crate::config::load_settings()?;
    let rt = PathBuf::from(settings.runtime_exe.trim());
    if !rt.is_file() {
        return Err(format!("Runtime executable not found: {}", rt.display()));
    }
    let game_exe = resolve_game_exe(&settings.game_dir)
        .ok_or_else(|| "Title executable not found in the configured Game Folder.".to_string())?;
    let vdir = virage_install_dir(&settings);
    let mods_dir = vdir.join("mods");
    let app_exe = vdir.join("VIrage-App.exe");
    if !mods_dir.join("VIrage.asi").is_file() || !app_exe.is_file() {
        return Err("VIrage is not installed yet. Click 'Install VIrage v1.1.1' first.".into());
    }
    let outputs_dir = virage_outputs_dir(&settings);

    virage_state.running.store(true, Ordering::Release);
    virage_state.cancel_requested.store(false, Ordering::Release);

    let running = Arc::clone(&virage_state.running);
    let cancel = Arc::clone(&virage_state.cancel_requested);
    let active_child_pid = Arc::clone(&virage_state.active_child_pid);
    let runner_pid = Arc::clone(&runner_state.active_pid);
    let launch_exe = resolve_launch_exe(&rt);

    std::thread::spawn(move || {
        let mut completed = 0usize;
        let mut failed = 0usize;
        let mut last_series_dir = String::new();
        let queue_total = queue.len();

        let emit_log = |level: &str, message: String| {
            let _ = app.emit(
                "virage-log",
                VirageLogEvent {
                    level: level.into(),
                    message,
                },
            );
        };

        for (q_idx, req) in queue.iter().enumerate() {
            if cancel.load(Ordering::Acquire) {
                break;
            }
            let route_stem = Path::new(&req.route)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("route");
            let label_part = if req.label.trim().is_empty() {
                String::new()
            } else {
                format!("_{}", sanitize_slug(&req.label))
            };
            let folder_name = format!(
                "{}_{}{}",
                utc_stamp_now(),
                sanitize_slug(route_stem),
                label_part
            );
            let series_dir = outputs_dir.join(&folder_name);
            if let Err(e) = fs::create_dir_all(&series_dir) {
                emit_log("ERROR", format!("Failed creating {}: {e}", series_dir.display()));
                failed += 1;
                continue;
            }
            last_series_dir = series_dir.to_string_lossy().into_owned();
            let (eff_settings, ini_overrides, enforced_note) =
                prepare_preset_settings(&settings, &req.preset);
            let is_portwatch = req.preset.eq_ignore_ascii_case("portwatch-series-s")
                || req.preset.eq_ignore_ascii_case("portwatch-series-x");
            let eff_route = if is_portwatch {
                "tracks/virage-reference.toml".to_string()
            } else {
                req.route.clone()
            };
            let eff_snapshots = is_portwatch || req.proof_screenshots;
            if let Some(note) = enforced_note {
                emit_log("INFO", note.to_string());
            }
            let _ini_guard = match SettingsIniGuard::apply(&eff_settings, &ini_overrides) {
                Ok(g) => Some(g),
                Err(e) => {
                    emit_log("WARN", format!("Could not write temporary preset settings.ini: {e}"));
                    None
                }
            };
            let port_manifest = write_port_manifest(&series_dir, &eff_settings);

            if req.wait_for_idle {
                let _ = app.emit(
                    "virage-progress",
                    VirageProgressEvent {
                        running: true,
                        queue_index: q_idx + 1,
                        queue_total,
                        step_index: 0,
                        step_total: 1,
                        stage: "Waiting for host idle...".into(),
                        route: req.route.clone(),
                        preset: req.preset.clone(),
                        series_dir: last_series_dir.clone(),
                    },
                );
                emit_log("INFO", "Checking host idle via VIrage-App.exe check-idle...".into());
                match run_virage_app(&app_exe, &["check-idle".into(), "--timeout".into(), "30".into()]) {
                    Ok((0, msg)) => emit_log("INFO", format!("Host idle OK: {msg}")),
                    Ok((_, msg)) => emit_log("WARN", format!("Host idle gate did not settle ({msg}); proceeding.")),
                    Err(e) => emit_log("WARN", format!("Host idle check skipped: {e}")),
                }
            }

            let steps = build_step_plan(req);
            let step_total = steps.len();
            let mut item_ok = true;

            for (s_idx, (stage_label, runs_n, warmup_str, run_index)) in steps.into_iter().enumerate() {
                if cancel.load(Ordering::Acquire) {
                    item_ok = false;
                    break;
                }
                let _ = app.emit(
                    "virage-progress",
                    VirageProgressEvent {
                        running: true,
                        queue_index: q_idx + 1,
                        queue_total,
                        step_index: s_idx + 1,
                        step_total,
                        stage: stage_label.clone(),
                        route: req.route.clone(),
                        preset: req.preset.clone(),
                        series_dir: last_series_dir.clone(),
                    },
                );
                emit_log(
                    "INFO",
                    format!(
                        "[{}/{}] Starting '{}' (route={}, preset={}, output={})",
                        q_idx + 1,
                        queue_total,
                        stage_label,
                        req.route,
                        req.preset,
                        series_dir.display()
                    ),
                );

                let mut cmd = Command::new(&launch_exe);
                cmd.arg("play").arg(&game_exe);
                if let Some(dir) = rt.parent() {
                    cmd.current_dir(dir);
                }
                apply_settings_to_command(&mut cmd, &eff_settings, false);

                // Never sync temporary preset overrides back into the user's saved launcher settings.
                if !ini_overrides.is_empty() {
                    cmd.env_remove("LARP_LAUNCHER_SYNC");
                    cmd.env_remove("LARP_F10_SYNC_PATH");
                }

                // Isolate user mods and inject VIrage headless environment variables.
                cmd.env_remove("LARP_NO_MODS");
                cmd.env("LARP_MODS_DIR", &mods_dir);
                cmd.env("VIRAGE_AUTO", "1");
                cmd.env("VIRAGE_EXIT", "1");
                cmd.env("VIRAGE_ROUTE", &eff_route);
                cmd.env("VIRAGE_SERIES_DIR", &series_dir);
                cmd.env("BENCHMARK_RUN_DIR", &series_dir);
                if let Some(ref mp) = port_manifest {
                    cmd.env("BENCHMARK_PORT_MANIFEST", mp);
                }
                if !req.preset.trim().is_empty() {
                    cmd.env("VIRAGE_PRESET", req.preset.trim());
                }
                let eff_runs = if is_portwatch { 1 } else { runs_n };
                let eff_warmup = if is_portwatch { "1".to_string() } else { warmup_str };
                cmd.env("VIRAGE_RUNS", eff_runs.to_string());
                cmd.env("VIRAGE_WARMUP_RUNS", &eff_warmup);
                cmd.env("VIRAGE_BETWEEN_RUNS_PAUSE_S", req.between_runs_pause_s.to_string());
                if !req.label.trim().is_empty() {
                    cmd.env("VIRAGE_LABEL", req.label.trim());
                }
                if eff_snapshots {
                    cmd.env("VIRAGE_SNAPSHOTS", "1");
                }
                if req.strict_sys_pause {
                    cmd.env("VIRAGE_STRICT_SYS_PAUSE", "1");
                }
                if req.max_streaming_pause_ms > 0 {
                    cmd.env("VIRAGE_MAX_STREAMING_PAUSE_MS", req.max_streaming_pause_ms.to_string());
                }
                if let Some(idx) = run_index {
                    cmd.env("VIRAGE_RUN_INDEX", idx.to_string());
                }
                cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
                #[cfg(windows)]
                cmd.creation_flags(0x0800_0000);

                match cmd.spawn() {
                    Ok(mut child) => {
                        let pid = child.id();
                        if let Ok(mut g) = active_child_pid.lock() {
                            *g = Some(pid);
                        }
                        if let Ok(mut g) = runner_pid.lock() {
                            *g = Some(pid);
                        }
                        let log_file = fs::OpenOptions::new()
                            .create(true)
                            .append(true)
                            .open(series_dir.join("launcher-session.log"))
                            .ok();
                        let log_file = Arc::new(Mutex::new(log_file));

                        let spawn_reader = |reader: Box<dyn std::io::Read + Send>, app_c: AppHandle, lf: Arc<Mutex<Option<fs::File>>>| {
                            std::thread::spawn(move || {
                                let buf = BufReader::new(reader);
                                for line in buf.lines().map_while(Result::ok) {
                                    if let Ok(mut guard) = lf.lock() {
                                        if let Some(f) = guard.as_mut() {
                                            let _ = writeln!(f, "{line}");
                                        }
                                    }
                                    let low = line.to_ascii_lowercase();
                                    if low.contains("virage") || low.contains("error") || low.contains("mod ") {
                                        let lvl = if low.contains("error") { "ERROR" } else { "INFO" };
                                        let _ = app_c.emit(
                                            "virage-log",
                                            VirageLogEvent {
                                                level: lvl.into(),
                                                message: line,
                                            },
                                        );
                                    }
                                }
                            })
                        };

                        let t_out = child.stdout.take().map(|s| spawn_reader(Box::new(s), app.clone(), Arc::clone(&log_file)));
                        let t_err = child.stderr.take().map(|s| spawn_reader(Box::new(s), app.clone(), Arc::clone(&log_file)));

                        let exit_code = child.wait().ok().and_then(|s| s.code()).unwrap_or(-1);
                        if let Some(t) = t_out { let _ = t.join(); }
                        if let Some(t) = t_err { let _ = t.join(); }

                        if let Ok(mut g) = active_child_pid.lock() {
                            *g = None;
                        }
                        if let Ok(mut g) = runner_pid.lock() {
                            *g = None;
                        }

                        let loaded_marker = series_dir.join("virage-loaded.txt").is_file();
                        match exit_code {
                            0 => emit_log("INFO", format!("Step '{stage_label}' finished with exit code 0 (VALID).")),
                            21 => {
                                emit_log("WARN", format!("Step '{stage_label}' exited with code 21 (run_invalid or partial multi-pass). Preserving outputs for verification."));
                                item_ok = false;
                            }
                            22 => {
                                emit_log("ERROR", format!("Step '{stage_label}' exited with code 22 (setup_failed: route missing or hooks refused)."));
                                item_ok = false;
                            }
                            other => {
                                if !loaded_marker && !cancel.load(Ordering::Acquire) {
                                    emit_log("ERROR", format!("Step '{stage_label}' exited with code {other} and virage-loaded.txt was not written (VIrage.asi did not load)."));
                                } else {
                                    emit_log("ERROR", format!("Step '{stage_label}' exited with code {other}."));
                                }
                                item_ok = false;
                            }
                        }
                    }
                    Err(e) => {
                        emit_log("ERROR", format!("Failed to spawn DarlingLucia: {e}"));
                        item_ok = false;
                    }
                }
            }

            // Auto-verify outputs with VIrage-App.exe verify
            if !cancel.load(Ordering::Acquire) {
                emit_log("INFO", format!("Verifying outputs in {}...", series_dir.display()));
                match run_virage_app(
                    &app_exe,
                    &["verify".into(), series_dir.to_string_lossy().into_owned()],
                ) {
                    Ok((0, out)) => {
                        emit_log("INFO", format!("VIrage verify PASSED:\n{out}"));
                    }
                    Ok((code, out)) => {
                        emit_log("WARN", format!("VIrage verify exited {code}:\n{out}"));
                    }
                    Err(e) => emit_log("WARN", format!("VIrage verify skipped: {e}")),
                }
            }

            if item_ok {
                completed += 1;
            } else {
                failed += 1;
            }
        }

        let cancelled = cancel.load(Ordering::Acquire);
        running.store(false, Ordering::Release);
        let summary = if cancelled {
            format!("Benchmark cancelled ({completed} completed, {failed} failed).")
        } else {
            format!("Benchmark queue finished ({completed} completed, {failed} failed).")
        };
        let _ = app.emit(
            "virage-progress",
            VirageProgressEvent {
                running: false,
                queue_index: queue_total,
                queue_total,
                step_index: 0,
                step_total: 0,
                stage: summary.clone(),
                route: String::new(),
                preset: String::new(),
                series_dir: last_series_dir.clone(),
            },
        );
        let _ = app.emit(
            "virage-finished",
            VirageFinishedEvent {
                cancelled,
                completed,
                failed,
                last_series_dir,
                summary,
            },
        );
    });

    Ok("VIrage benchmark started.".into())
}

#[tauri::command]
pub fn stop_virage_benchmark(
    runner_state: State<'_, RunnerState>,
    virage_state: State<'_, VirageState>,
) -> Result<(), String> {
    virage_state.cancel_requested.store(true, Ordering::Release);
    let pid = virage_state
        .active_child_pid
        .lock()
        .map_err(|e| e.to_string())?
        .take();
    if let Some(pid) = pid {
        let mut cmd = Command::new("taskkill");
        cmd.args(["/PID", &pid.to_string(), "/T", "/F"]);
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);
        let _ = cmd.status();
        if let Ok(mut rg) = runner_state.active_pid.lock() {
            if *rg == Some(pid) {
                *rg = None;
            }
        }
    }
    Ok(())
}

fn collect_run_jsons(dir: &Path) -> Vec<serde_json::Value> {
    let mut docs = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return docs;
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("run_") && n.ends_with(".json"))
        })
        .collect();
    files.sort();
    for f in files {
        if let Ok(text) = fs::read_to_string(&f) {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&text) {
                docs.push(val);
            }
        }
    }
    docs
}

fn count_pngs_in(dir: &Path) -> usize {
    let mut n = 0usize;
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_file()
            && p.extension()
                .and_then(|x| x.to_str())
                .is_some_and(|x| x.eq_ignore_ascii_case("png"))
        {
            n += 1;
        } else if p.is_dir() {
            let name = e.file_name().to_string_lossy().to_ascii_lowercase();
            if name == "snapshots" || name == "screenshots" || name.starts_with("pass_") {
                n += count_pngs_in(&p);
            }
        }
    }
    n
}

fn mean_opt(vals: &[f64]) -> Option<f64> {
    if vals.is_empty() {
        None
    } else {
        Some(vals.iter().sum::<f64>() / vals.len() as f64)
    }
}

fn parse_series_dir(dir: &Path) -> Option<VirageResultSummary> {
    let name = dir.file_name()?.to_string_lossy().into_owned();
    let mut run_docs = collect_run_jsons(dir);
    let mut pass_count = 0usize;
    let mut has_prewarm = dir.join("prewarm.json").is_file();

    // Multi-pass tracks (e.g. virage-reference.toml / PortWatch) place runs inside pass_01_... subfolders.
    if run_docs.is_empty() {
        if let Ok(entries) = fs::read_dir(dir) {
            let mut pass_dirs: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.is_dir()
                        && p.file_name()
                            .and_then(|n| n.to_str())
                            .is_some_and(|n| n.starts_with("pass_"))
                })
                .collect();
            pass_dirs.sort();
            for pd in pass_dirs {
                let pdocs = collect_run_jsons(&pd);
                if !pdocs.is_empty() {
                    pass_count += 1;
                    run_docs.extend(pdocs);
                }
                if pd.join("prewarm.json").is_file() {
                    has_prewarm = true;
                }
            }
        }
    } else {
        pass_count = 1;
    }

    if run_docs.is_empty() {
        return None;
    }

    let mut fps_v = Vec::new();
    let mut low1_v = Vec::new();
    let mut low01_v = Vec::new();
    let mut p50_v = Vec::new();
    let mut p95_v = Vec::new();
    let mut p99_v = Vec::new();
    let mut worst_v = Vec::new();
    let mut stutter_v = Vec::new();
    let mut vram_v = Vec::new();
    let mut h50 = 0u64;
    let mut h100 = 0u64;
    let mut h250 = 0u64;
    let mut valid_runs = 0usize;
    let mut invalid_reason = None;
    let mut route = String::new();
    let mut preset = String::new();
    let mut label = String::new();
    let mut timestamp = String::new();
    let mut seal = String::new();
    let mut rated = false;
    let mut fg_status = String::from("Unknown");
    let mut bg_verdict = String::from("Unknown");
    let mut upscalers = Vec::new();
    let mut base_profile = String::new();
    let mut render_size = String::new();
    let mut output_size = String::new();

    for doc in &run_docs {
        if doc.get("is_warmup_run").and_then(|v| v.as_bool()) == Some(true) {
            has_prewarm = true;
            continue;
        }
        let is_valid = doc.get("valid").and_then(|v| v.as_bool()).unwrap_or(false);
        if is_valid {
            valid_runs += 1;
        } else if invalid_reason.is_none() {
            invalid_reason = doc
                .get("invalid_reason")
                .and_then(|v| v.as_str())
                .map(str::to_owned);
        }

        if let Some(v) = doc.get("avg_fps").and_then(|v| v.as_f64()) { fps_v.push(v); }
        if let Some(v) = doc.get("low_1pct_avg_fps").or_else(|| doc.get("p99_fps")).and_then(|v| v.as_f64()) { low1_v.push(v); }
        if let Some(v) = doc.get("low_0_1pct_avg_fps").or_else(|| doc.get("p999_fps")).and_then(|v| v.as_f64()) { low01_v.push(v); }
        if let Some(v) = doc.get("p50_ms").and_then(|v| v.as_f64()) { p50_v.push(v); }
        if let Some(v) = doc.get("p95_ms").and_then(|v| v.as_f64()) { p95_v.push(v); }
        if let Some(v) = doc.get("p99_ms").and_then(|v| v.as_f64()) { p99_v.push(v); }
        if let Some(v) = doc.get("worst_ms").and_then(|v| v.as_f64()) { worst_v.push(v); }
        if let Some(v) = doc.get("stutter_pct").and_then(|v| v.as_f64()) { stutter_v.push(v); }
        h50 += doc.get("hitches_gt_50ms").and_then(|v| v.as_u64()).unwrap_or(0);
        h100 += doc.get("hitches_gt_100ms").and_then(|v| v.as_u64()).unwrap_or(0);
        h250 += doc.get("hitches_gt_250ms").and_then(|v| v.as_u64()).unwrap_or(0);

        if let Some(v) = doc
            .pointer("/memory/vram_peak_mib")
            .or_else(|| doc.pointer("/memory/process_vram_peak_mib"))
            .and_then(|v| v.as_f64())
        {
            vram_v.push(v);
        }

        if route.is_empty() {
            route = doc
                .pointer("/route/name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
        }
        if preset.is_empty() {
            preset = doc
                .pointer("/config/preset")
                .and_then(|v| v.as_str())
                .unwrap_or("custom")
                .to_string();
        }
        if label.is_empty() {
            label = doc
                .pointer("/config/label")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
        }
        if timestamp.is_empty() {
            timestamp = doc
                .get("timestamp_utc")
                .or_else(|| doc.get("started_utc"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
        }
        if seal.is_empty() {
            seal = doc
                .pointer("/settings/seal")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
        }
        if doc.pointer("/settings/compliance/rated").and_then(|v| v.as_bool()) == Some(true) {
            rated = true;
        }
        if fg_status == "Unknown" {
            if let Some(fg) = doc.get("frame_generation") {
                if fg.get("fg_detected").and_then(|v| v.as_bool()) == Some(true) {
                    let mult = fg.get("multiplier").and_then(|v| v.as_f64()).unwrap_or(2.0);
                    fg_status = format!("FG:x{mult:.0}");
                } else if fg.get("available").and_then(|v| v.as_bool()) == Some(true)
                    || fg.get("fg_detected").and_then(|v| v.as_bool()) == Some(false)
                {
                    fg_status = "FG:Off".to_string();
                } else {
                    fg_status = "FG:?".to_string();
                }
            }
        }
        if bg_verdict == "Unknown" {
            if let Some(v) = doc.pointer("/background_load/verdict").and_then(|v| v.as_str()) {
                bg_verdict = v.to_string();
            }
        }
        if upscalers.is_empty() {
            if let Some(arr) = doc.pointer("/upscalers/loaded").and_then(|v| v.as_array()) {
                upscalers = arr
                    .iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect();
            }
        }
        if base_profile.is_empty() {
            base_profile = doc
                .pointer("/settings/start/base_profile")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
        }
        if render_size.is_empty() {
            if let Some(arr) = doc.pointer("/settings/start/applied/render").and_then(|v| v.as_array()) {
                if arr.len() == 2 {
                    render_size = format!("{}x{}", arr[0], arr[1]);
                }
            }
        }
        if output_size.is_empty() {
            if let Some(arr) = doc.pointer("/settings/start/applied/output").and_then(|v| v.as_array()) {
                if arr.len() == 2 {
                    output_size = format!("{}x{}", arr[0], arr[1]);
                }
            }
        }
    }

    let report_path = dir.join("report.html");
    let has_report_html = report_path.is_file();

    Some(VirageResultSummary {
        id: name.clone(),
        name,
        dir: dir.to_string_lossy().into_owned(),
        timestamp,
        route,
        preset,
        label,
        pass_count,
        valid_runs,
        measured_runs: run_docs.len(),
        has_prewarm,
        valid: valid_runs > 0 && valid_runs == run_docs.len(),
        invalid_reason,
        avg_fps: mean_opt(&fps_v),
        low_1pct_fps: mean_opt(&low1_v),
        low_01pct_fps: mean_opt(&low01_v),
        p50_ms: mean_opt(&p50_v),
        p95_ms: mean_opt(&p95_v),
        p99_ms: mean_opt(&p99_v),
        worst_ms: worst_v.into_iter().reduce(f64::max),
        stutter_pct: mean_opt(&stutter_v),
        hitches_50: h50,
        hitches_100: h100,
        hitches_250: h250,
        peak_vram_mb: vram_v.into_iter().reduce(f64::max),
        seal,
        rated,
        fg_status,
        bg_verdict,
        upscalers,
        base_profile,
        render_size,
        output_size,
        has_report_html,
        report_path: report_path.to_string_lossy().into_owned(),
        screenshots_count: count_pngs_in(dir),
    })
}

#[tauri::command]
pub fn list_virage_results() -> Result<Vec<VirageResultSummary>, String> {
    let settings = crate::config::load_settings()?;
    let outputs_dir = virage_outputs_dir(&settings);
    let Ok(entries) = fs::read_dir(&outputs_dir) else {
        return Ok(Vec::new());
    };
    let mut results = Vec::new();
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            if let Some(summary) = parse_series_dir(&p) {
                results.push(summary);
            }
        }
    }
    results.sort_by(|a, b| b.name.cmp(&a.name));
    Ok(results)
}

fn collect_pass_subdirs(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut passes: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_dir()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("pass_"))
                && !collect_run_jsons(p).is_empty()
        })
        .collect();
    passes.sort();
    passes
}

fn expand_report_targets(dir: &Path) -> Vec<String> {
    if !collect_run_jsons(dir).is_empty() {
        return vec![dir.to_string_lossy().into_owned()];
    }
    let passes = collect_pass_subdirs(dir);
    if !passes.is_empty() {
        return passes
            .into_iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
    }
    vec![dir.to_string_lossy().into_owned()]
}

fn open_html_in_browser(path: &Path, outputs_root: &Path) -> Result<(), String> {
    let canon_root = fs::canonicalize(outputs_root).map_err(|e| e.to_string())?;
    let canon_file = fs::canonicalize(path).map_err(|e| e.to_string())?;
    if !canon_file.starts_with(&canon_root)
        || !canon_file
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("html"))
    {
        return Err("Refusing to open report outside virage-outputs.".into());
    }
    let mut cmd = Command::new("cmd");
    cmd.args(["/C", "start", "", &canon_file.to_string_lossy()]);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    cmd.spawn()
        .map_err(|e| format!("Failed to open report in browser: {e}"))?;
    Ok(())
}

fn summarize_verify_output(passed: bool, raw: &str) -> String {
    let mut highlights = Vec::new();
    let mut pass_sections = 0usize;
    let mut fail_lines = Vec::new();
    for line in raw.lines() {
        let t = line.trim();
        if t.starts_with("### ") || t.starts_with("RESULT:") || t == "SOME CHECKS FAILED" {
            if t == "RESULT: PASS" {
                pass_sections += 1;
            }
            highlights.push(t.to_string());
        } else if t.starts_with("[FAIL]") || t.contains("VALIDATED") {
            if t.starts_with("[FAIL]") {
                fail_lines.push(t.to_string());
            }
            highlights.push(t.to_string());
        }
    }
    if passed {
        let header = format!("VERIFIED PASS ({pass_sections} check groups passed)");
        if highlights.is_empty() {
            header
        } else {
            format!("{header}\n{}", highlights.into_iter().take(18).collect::<Vec<_>>().join("\n"))
        }
    } else if !fail_lines.is_empty() {
        format!(
            "VERIFY FLAGGED {} ISSUE(S):\n{}",
            fail_lines.len(),
            fail_lines.into_iter().take(16).collect::<Vec<_>>().join("\n")
        )
    } else if !highlights.is_empty() {
        highlights.into_iter().take(20).collect::<Vec<_>>().join("\n")
    } else {
        raw.lines().take(20).collect::<Vec<_>>().join("\n")
    }
}

#[tauri::command]
pub async fn verify_virage_result(series_dir: String) -> Result<VirageVerifyOutcome, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let settings = crate::config::load_settings()?;
        let app_exe = virage_install_dir(&settings).join("VIrage-App.exe");
        let (code, output) = run_virage_app(&app_exe, &["verify".into(), series_dir])?;
        let passed = code == 0;
        Ok(VirageVerifyOutcome {
            passed,
            exit_code: code,
            output: summarize_verify_output(passed, &output),
        })
    })
    .await
    .map_err(|e| format!("Verify task failed: {e}"))?
}

#[tauri::command]
pub async fn open_virage_report(series_dirs: Vec<String>) -> Result<String, String> {
    if series_dirs.is_empty() {
        return Err("Select at least one result to open a report.".into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let settings = crate::config::load_settings()?;
        let app_exe = virage_install_dir(&settings).join("VIrage-App.exe");
        let outputs_dir = virage_outputs_dir(&settings);

        let report_file = if series_dirs.len() == 1 {
            let dir = Path::new(&series_dirs[0]);
            let existing = dir.join("report.html");
            if existing.is_file() {
                existing
            } else {
                let mut args = vec!["report".to_string()];
                args.extend(expand_report_targets(dir));
                args.push("--out".into());
                args.push(existing.to_string_lossy().into_owned());
                let (code, msg) = run_virage_app(&app_exe, &args)?;
                if code != 0 && !existing.is_file() {
                    return Err(format!("Failed generating report.html (exit {code}): {msg}"));
                }
                existing
            }
        } else {
            let out = outputs_dir.join(format!("compare-{}.html", utc_stamp_now()));
            let mut args = vec!["report".to_string()];
            for d in &series_dirs {
                args.extend(expand_report_targets(Path::new(d)));
            }
            args.push("--out".into());
            args.push(out.to_string_lossy().into_owned());
            let (code, msg) = run_virage_app(&app_exe, &args)?;
            if code != 0 && !out.is_file() {
                return Err(format!("Failed generating comparison report (exit {code}): {msg}"));
            }
            out
        };

        open_html_in_browser(&report_file, &outputs_dir)?;
        Ok(report_file.to_string_lossy().into_owned())
    })
    .await
    .map_err(|e| format!("Report task failed: {e}"))?
}

#[tauri::command]
pub async fn export_virage_zip(series_dir: String, include_screenshots: bool) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let settings = crate::config::load_settings()?;
        let app_exe = virage_install_dir(&settings).join("VIrage-App.exe");
        let outputs_dir = virage_outputs_dir(&settings);
        let dir = Path::new(&series_dir);
        let stem = dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("virage-series");
        let out_zip = outputs_dir.join(format!("{stem}-share.zip"));

        // Multi-pass tracks (pass_01..pass_07) hold run documents inside pass_* subfolders,
        // which `VIrage-App.exe export-zip` does not pack directly; archive the full verified
        // session folder preserving each pass directory for PortWatch upload.
        let passes = collect_pass_subdirs(dir);
        if collect_run_jsons(dir).is_empty() && !passes.is_empty() {
            let _ = fs::remove_file(&out_zip);
            let skip_png = if include_screenshots { "$false" } else { "$true" };
            let script = format!(
                "Add-Type -AssemblyName System.IO.Compression, System.IO.Compression.FileSystem; \
                 $root = (Resolve-Path -LiteralPath '{}').Path; \
                 $zip = [IO.Compression.ZipFile]::Open('{}', 'Create'); \
                 try {{ \
                   Get-ChildItem -LiteralPath $root -File -Recurse | ForEach-Object {{ \
                     if ({skip_png} -and $_.Extension -ieq '.png') {{ return }} \
                     $rel = $_.FullName.Substring($root.Length).TrimStart('\\','/').Replace('\\','/'); \
                     [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, $_.FullName, $rel, 'Optimal') \
                   }} \
                 }} finally {{ $zip.Dispose() }}",
                dir.display().to_string().replace('\'', "''"),
                out_zip.display().to_string().replace('\'', "''"),
            );
            let mut cmd = Command::new("powershell");
            cmd.args(["-NoProfile", "-NonInteractive", "-Command", &script]);
            #[cfg(windows)]
            cmd.creation_flags(0x0800_0000);
            let out = cmd.output().map_err(|e| format!("Failed creating multi-pass ZIP: {e}"))?;
            if !out.status.success() || !out_zip.is_file() {
                let err = String::from_utf8_lossy(&out.stderr);
                return Err(format!("Failed packing multi-pass ZIP: {}", err.trim()));
            }
            return Ok(out_zip.to_string_lossy().into_owned());
        }

        let _ = fs::remove_file(&out_zip);
        let mut args = vec!["export-zip".to_string(), series_dir];
        if include_screenshots {
            args.push("--screenshots".into());
        }
        args.push("--out".into());
        args.push(out_zip.to_string_lossy().into_owned());
        let (code, msg) = run_virage_app(&app_exe, &args)?;
        if code != 0 || !out_zip.is_file() {
            return Err(format!("VIrage export-zip failed (exit {code}): {msg}"));
        }
        Ok(out_zip.to_string_lossy().into_owned())
    })
    .await
    .map_err(|e| format!("Export ZIP task failed: {e}"))?
}

#[tauri::command]
pub fn delete_virage_result(series_dir: String) -> Result<(), String> {
    let settings = crate::config::load_settings()?;
    let outputs_dir = virage_outputs_dir(&settings);
    let canon_root = fs::canonicalize(&outputs_dir).map_err(|e| e.to_string())?;
    let canon_target = fs::canonicalize(&series_dir).map_err(|e| e.to_string())?;
    if !canon_target.starts_with(&canon_root) || canon_target == canon_root {
        return Err("Refusing to delete a folder outside virage-outputs.".into());
    }
    fs::remove_dir_all(&canon_target).map_err(|e| format!("Failed deleting result: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portwatch_series_s_enforces_exact_board_requirements() {
        let mut base = LauncherSettings::default();
        base.graphics.upscaler = "balanced".into();
        base.graphics.console_profile = "series-x".into();
        base.graphics.resolution = "1440p".into();
        base.graphics.fg_enabled = true;
        base.graphics.dynamic_res = true;

        let (eff, ini, note) = prepare_preset_settings(&base, "portwatch-series-s");
        assert!(note.is_some());
        assert_eq!(eff.graphics.console_profile, "series-s");
        assert_eq!(eff.graphics.resolution, "1080p");
        assert_eq!(eff.graphics.upscaler, "quality");
        assert_eq!(eff.graphics.frame_cap, "1000");
        assert!(!eff.graphics.fg_enabled);
        assert!(!eff.graphics.dynamic_res);
        assert_eq!(ini.get("resolution").map(String::as_str), Some("1920x1080"));
        assert_eq!(ini.get("upscaler_mode").map(String::as_str), Some("quality"));
        assert_eq!(ini.get("frame_rate").map(String::as_str), Some("1000"));
        assert_eq!(ini.get("rt_directional_shadows").map(String::as_str), Some("low"));
        assert_eq!(ini.get("rt_local_shadows").map(String::as_str), Some("low"));
        assert_eq!(ini.get("motion_blur").map(String::as_str), Some("off"));
    }

    #[test]
    fn portwatch_series_x_enforces_exact_board_requirements() {
        let mut base = LauncherSettings::default();
        base.graphics.upscaler = "fsr-performance".into();
        base.graphics.console_profile = "series-s".into();
        base.graphics.resolution = "1080p".into();
        base.graphics.fg_enabled = true;

        let (eff, ini, note) = prepare_preset_settings(&base, "portwatch-series-x");
        assert!(note.is_some());
        assert_eq!(eff.graphics.console_profile, "series-x");
        assert_eq!(eff.graphics.resolution, "4k");
        assert_eq!(eff.graphics.upscaler, "fsr-quality");
        assert_eq!(eff.graphics.frame_cap, "1000");
        assert!(!eff.graphics.fg_enabled);
        assert_eq!(ini.get("resolution").map(String::as_str), Some("3840x2160"));
        assert_eq!(ini.get("upscaler").map(String::as_str), Some("fsr"));
        assert_eq!(ini.get("upscaler_mode").map(String::as_str), Some("quality"));
        assert_eq!(ini.get("frame_rate").map(String::as_str), Some("1000"));
        assert_eq!(ini.get("rt_directional_shadows").map(String::as_str), Some("ultra"));
        assert_eq!(ini.get("rt_local_shadows").map(String::as_str), Some("ultra"));
        assert_eq!(ini.get("motion_blur").map(String::as_str), Some("off"));
    }
}
