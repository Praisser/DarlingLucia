use std::collections::BTreeMap;
use crate::config::{LastRunStats, LauncherSettings};
use crate::preflight::resolve_game_exe;
use serde::Serialize;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, State};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[derive(Default)]
pub struct RunnerState {
    pub active_pid: Arc<Mutex<Option<u32>>>,
}

#[tauri::command]
pub fn trim_working_set() {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::{CloseHandle, HANDLE};
        use windows::Win32::System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
            TH32CS_SNAPPROCESS,
        };
        use windows::Win32::System::ProcessStatus::K32EmptyWorkingSet;
        use windows::Win32::System::Threading::{
            GetCurrentProcess, GetCurrentProcessId, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
            PROCESS_SET_QUOTA,
        };

        unsafe {
            let _ = K32EmptyWorkingSet(GetCurrentProcess());
            let my_pid = GetCurrentProcessId();
            let mut tree = vec![my_pid];
            let mut all_procs: Vec<(u32, u32)> = Vec::new();
            if let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) {
                let mut pe = PROCESSENTRY32W {
                    dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
                    ..Default::default()
                };
                if Process32FirstW(snap, &mut pe).is_ok() {
                    loop {
                        all_procs.push((pe.th32ProcessID, pe.th32ParentProcessID));
                        if Process32NextW(snap, &mut pe).is_err() {
                            break;
                        }
                    }
                }
                let _ = CloseHandle(snap);
            }
            // BFS to collect all child + grandchild msedgewebview2 processes under our launcher.
            let mut idx = 0;
            while idx < tree.len() {
                let parent = tree[idx];
                for &(pid, ppid) in &all_procs {
                    if ppid == parent && !tree.contains(&pid) {
                        tree.push(pid);
                    }
                }
                idx += 1;
            }
            for pid in tree.into_iter().skip(1) {
                if let Ok(child) = OpenProcess(
                    PROCESS_SET_QUOTA | PROCESS_QUERY_LIMITED_INFORMATION,
                    false,
                    pid,
                ) {
                    let _ = K32EmptyWorkingSet(child);
                    let _ = CloseHandle(child);
                }
            }
            let _: HANDLE = GetCurrentProcess();
        }
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LogPayload {
    pub lvl: String,
    pub msg: String,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionEndedPayload {
    pub exit_code: i32,
    pub elapsed_secs: u64,
    pub device_removed: bool,
    pub nv_heap_warned: bool,
    pub log_path: String,
    pub last_error: Option<String>,
    pub last_run: Option<LastRunStats>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsSyncedPayload {
    pub settings: LauncherSettings,
    pub applied: Vec<String>,
    pub skipped: Vec<String>,
}

#[derive(Default)]
struct LiveStats {
    reader: crate::metrics::Reader,
    samples: Vec<crate::metrics::Sample>,
    cold_cache: bool,
    build_version: String,
}

impl LiveStats {
    fn ingest(&mut self, line: &str) {
        if self.build_version.is_empty() && line.starts_with("DarlingLucia ") {
            if let Some(head) = line.split('|').next() {
                self.build_version = head.trim().to_string();
            }
        }
        if line.contains("shader_cache_misses=") && !line.contains("shader_cache_misses=0") {
            self.cold_cache = true;
        }
        use crate::metrics::Event;
        match self.reader.ingest(line) {
            Some(Event::Frame(row)) => self.samples.push(*row),
            Some(Event::Vram(mb)) => {
                if let Some(last) = self.samples.last_mut() { last.vram_mb = Some(mb); }
            }
            _ => {}
        }
    }

    fn finalize(self, elapsed_secs: u64, preset_summary: String, exit_code: i32) -> Option<LastRunStats> {
        let summary = crate::metrics::summarize(self.samples.iter());
        if summary.count == 0 { return None; }
        Some(LastRunStats {
            date: format!(
                "{}",
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0)
            ),
            duration_secs: elapsed_secs,
            build_version: if self.build_version.is_empty() {
                "DarlingLucia".into()
            } else {
                self.build_version
            },
            preset_summary,
            avg_fps: summary.fps,
            one_percent_low_fps: summary.low,
            median_p99_ms: summary.median_p99,
            peak_commit_gib: summary.peak_commit_gib,
            peak_vram_mb: summary.peak_vram,
            avg_draws: summary.avg_draws,
            samples: summary.count,
            cold_cache: self.cold_cache,
            exit_code,
            avg_cpu_pct: 0.0,
            avg_gpu_pct: 0.0,
        })
    }
}

fn classify_level(line: &str) -> &'static str {
    if line.contains(" ERROR ") || line.contains("0x887A0005") || line.contains("host GPU failure") {
        "ERROR"
    } else if line.contains(" WARN ") || line.contains("[advisor]") {
        "WARN"
    } else {
        "INFO"
    }
}

fn resolution_to_dims(res: &str) -> &str {
    match res {
        "720p" => "1280x720",
        "936p" => "1664x936",
        "1080p" => "1920x1080",
        "1440p" => "2560x1440",
        "3440x1440" => "3440x1440",
        "4k" | "4K" => "3840x2160",
        other => other,
    }
}

fn upscaler_env(mode: &str) -> (&'static str, Option<&'static str>) {
    match mode {
        "quality" => ("dlss", Some("0.6667")),
        "balanced" => ("dlss", Some("0.58")),
        "performance" => ("dlss", Some("0.5")),
        "ultra-performance" => ("dlss", Some("0.3333")),
        "ultra-quality" => ("dlss", Some("0.77")),
        "dlaa" => ("dlss", Some("1.0")),
        "fsr-quality" => ("fsr", Some("0.6667")),
        "fsr-balanced" => ("fsr", Some("0.58")),
        "fsr-performance" => ("fsr", Some("0.5")),
        "xess-native" => ("xess", Some("1.0")),
        "xess-ultra-quality" => ("xess", Some("0.77")),
        "xess-quality" => ("xess", Some("0.6667")),
        "xess-balanced" => ("xess", Some("0.58")),
        "xess-performance" => ("xess", Some("0.5")),
        "xess-ultra-performance" => ("xess", Some("0.3333")),
        "off" => ("off", None),
        _ => ("dlss", Some("0.6667")),
    }
}

fn resolve_dlss_rr_env(
    g: &crate::config::GraphicsConfig,
    ov: &std::collections::BTreeMap<String, String>,
    upscaler: &str,
) -> &'static str {
    let is_dlss_upscaler = ov
        .get("upscaler")
        .map(|s| s.trim().eq_ignore_ascii_case("dlss"))
        .unwrap_or_else(|| upscaler == "dlss");
    let dlss_rr = ov
        .get("dlss_rr")
        .map(|s| matches!(s.trim().to_ascii_lowercase().as_str(), "1" | "true" | "on" | "yes"))
        .unwrap_or(g.dlss_ray_reconstruction);
    if dlss_rr && g.ray_tracing && is_dlss_upscaler {
        "1"
    } else {
        "0"
    }
}

// Keep an explicit reset distinct from a missing override (legacy graphics
// profile). A reset removes the INI row and must not be re-seeded by env.
fn apply_upscaler(cmd: &mut Command, settings: &LauncherSettings) -> &'static str {
    let (family, scale) = upscaler_env(&settings.graphics.upscaler);
    let overrides = &settings.f10_overrides;
    let selected = overrides.get("upscaler").map_or(family, String::as_str);
    if !crate::f10sync::is_default(selected) {
        cmd.env("LARP_UPSCALER", selected);
    }
    // Some F10 modes have no corresponding quick setting, e.g. native FSR.
    let scale = match overrides.get("upscaler_mode").map(String::as_str) {
        Some("native" | "dlaa") => Some("1.0"),
        Some("ultra quality") => Some("0.77"),
        Some("quality") => Some("0.6667"),
        Some("balanced") => Some("0.58"),
        Some("performance") => Some("0.5"),
        Some("ultra performance") => Some("0.3333"),
        Some(v) if crate::f10sync::is_default(v) => None,
        _ => scale,
    };
    if let Some(s) = scale.filter(|_| selected != "off") {
        cmd.env("LARP_UPSCALER_SCALE", s);
    }
    family
}

/// The module `get-mfg` installs. The runtime loads no other build of it
/// unless its hash is named in [`MFG_TRUST_VAR`] (`larp-gpu`'s `mfgtrust.rs`).
const MFG_MODULE_SHA256: &str = "A47812C928DA82CB759A4BB1DA013D8A6CB3CCBBE75115B362F7B681F072F795";
const MFG_TRUST_VAR: &str = "LARP_MFG_TRUST_SHA256";

/// Whether the runtime will load the module, so that nothing is set up for
/// one it refuses. The runtime checks it again itself.
fn mfg_module_trusted(path: &Path, extra: Option<&str>) -> bool {
    use sha2::{Digest, Sha256};
    let Ok(bytes) = fs::read(path) else { return false };
    let hash = hex::encode(Sha256::digest(&bytes));
    hash.eq_ignore_ascii_case(MFG_MODULE_SHA256)
        || extra.is_some_and(|list| list.split([',', ';']).any(|one| one.trim().eq_ignore_ascii_case(&hash)))
}

fn apply_frame_generation(cmd: &mut Command, settings: &LauncherSettings, mfg_ready: bool) {
    let g = &settings.graphics;
    let generator = settings.f10_overrides.get("frame_generator").unwrap_or(&g.fg_backend).as_str();
    if matches!(generator, "dlss" | "fsr" | "mvfg" | "ditto" | "xess") {
        cmd.env("LARP_FRAME_GENERATOR", generator);
    }
    let fg = match settings.f10_overrides.get("frame_generation") {
        Some(value) if crate::f10sync::is_default(value) => return,
        Some(value) => value.as_str(),
        None if g.fg_enabled => &g.fg_mode,
        None => "off",
    };
    cmd.env("LARP_FRAME_GENERATION", fg);
    if fg != "off" {
        // FG_BACKEND chooses a DLSS implementation, not the generator.
        if matches!(generator, "ngx" | "streamline" | "sl") {
            cmd.env("LARP_FG_BACKEND", generator);
        } else if mfg_ready && matches!(generator, "" | "auto" | "default" | "dlss") {
            cmd.env("LARP_FG_BACKEND", "streamline");
        }
    }
}

pub(crate) fn apply_settings_to_command(cmd: &mut Command, settings: &LauncherSettings, preload_only: bool) {
    let g = &settings.graphics;
    let base_dir = crate::config::effective_data_dir(settings);
    let cache_dir = crate::config::effective_cache_dir(settings);
    let data_dir = crate::config::effective_saves_dir(settings);
    let mods_dir = base_dir.join("Mods");
    let _ = fs::create_dir_all(&cache_dir);
    let _ = fs::create_dir_all(&data_dir);
    let _ = fs::create_dir_all(&mods_dir);

    // `default` in the overrides means the title's (or the runtime's) own value.
    let ov: BTreeMap<String, String> = settings
        .f10_overrides
        .iter()
        .filter(|(_, v)| !crate::f10sync::is_default(v))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let ov = &ov;
    let console_profile = ov
        .get("console")
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| g.console_profile.clone());
    if console_profile != "series-x" && console_profile != "series x" {
        cmd.arg("--series-s");
    }
    if preload_only {
        cmd.arg("--preload");
    }

    cmd.env("LARP_CACHE_DIR", &cache_dir);
    cmd.env("LARP_DATA_DIR", &data_dir);
    // Two-way Launcher <-> F10 sync: launcher values seed F10 without locking
    // its rows, and F10 edits come back through `f10-sync.json` on exit.
    cmd.env("LARP_LAUNCHER_SYNC", "1");
    cmd.env("LARP_F10_SYNC_PATH", crate::f10sync::sync_path(settings));
    let reset = |key: &str| settings.f10_overrides.get(key).is_some_and(|v| crate::f10sync::is_default(v));
    if !reset("resolution") {
        let dims = ov.get("resolution").map(String::as_str).unwrap_or_else(|| resolution_to_dims(&g.resolution));
        cmd.env("LARP_RESOLUTION", dims);
    }
    cmd.env("LARP_DISPLAY_MODE", &g.window_mode);

    let upscaler = apply_upscaler(cmd, settings);
    if !g.dlss_preset.is_empty() {
        cmd.env("LARP_DLSS_PRESET", &g.dlss_preset);
    }
    let frame_cap = ov
        .get("frame_rate")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default"))
        .unwrap_or_else(|| g.frame_cap.clone());
    if !reset("frame_rate") && frame_cap != "0" && !frame_cap.is_empty() && !frame_cap.eq_ignore_ascii_case("default") {
        cmd.env("LARP_FRAME_RATE", &frame_cap);
    }
    if !g.control_mode.is_empty() {
        cmd.env("LARP_PROMPTS", &g.control_mode);
    }
    let stream_budget_mb = match settings.f10_overrides.get("stream_budget").map(|s| s.trim()) {
        Some(s) if s.eq_ignore_ascii_case("auto") || crate::f10sync::is_default(s) => 0,
        Some(s) => s.parse::<u32>().unwrap_or(g.stream_budget_mb),
        None => g.stream_budget_mb,
    };
    if stream_budget_mb > 0 {
        cmd.env("LARP_STREAM_BUDGET_MB", stream_budget_mb.to_string());
    }
    for (key, env, fallback) in [
        ("lod_scale", "LARP_LOD_SCALE", &g.lod_scale),
        ("texture_detail", "LARP_TEXTURE_DETAIL", &g.texture_detail),
    ] {
        let value = settings.f10_overrides.get(key).unwrap_or(fallback);
        if !crate::f10sync::is_default(value) {
            cmd.env(env, value);
        }
    }
    let recording_workers = ov
        .get("LARP_SUBRENDER_WORKERS")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| g.recording_workers.clone());
    if !reset("LARP_SUBRENDER_WORKERS")
        && recording_workers
            .parse::<u32>()
            .is_ok_and(|n| (3..=8).contains(&n))
    {
        cmd.env("LARP_SUBRENDER_WORKERS", &recording_workers);
    }
    let reverb = ov
        .get("LARP_DSP_CONVOLVE")
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| g.reverb.clone());
    if !reset("LARP_DSP_CONVOLVE") && matches!(reverb.as_str(), "dry" | "on" | "off") {
        cmd.env("LARP_DSP_CONVOLVE", reverb);
    }
    let nvapi_cvv = ov
        .get("nvapi_cvv")
        .map(|s| matches!(s.trim().to_ascii_lowercase().as_str(), "1" | "true" | "on" | "yes"))
        .unwrap_or(g.nvapi_cvv);
    if nvapi_cvv {
        cmd.env("LARP_CVV", "1");
    }
    cmd.env("LARP_HW_RT", if g.ray_tracing { "1" } else { "0" });
    let is_dlss_upscaler = ov
        .get("upscaler")
        .map(|s| s.trim().eq_ignore_ascii_case("dlss"))
        .unwrap_or_else(|| upscaler == "dlss");
    let ray_denoiser_val = match ov.get("ray_denoiser").map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("beer_rr") => {
            if g.ray_tracing && is_dlss_upscaler { "beer_rr" } else { "off" }
        }
        Some("raw") => "raw",
        Some("nrd_reblur") => "nrd_reblur",
        Some("ffx") => "ffx",
        Some("off") => "off",
        _ if resolve_dlss_rr_env(g, ov, upscaler) == "1" => "beer_rr",
        _ => "off",
    };
    cmd.env("LARP_DLSS_RR", if ray_denoiser_val == "beer_rr" { "1" } else { "0" });
    cmd.env("LARP_RAY_DENOISER", ray_denoiser_val);
    if let Some(rr_preset) = ov.get("rr_preset").map(|s| s.trim().to_ascii_lowercase()) {
        if matches!(rr_preset.as_str(), "auto" | "d" | "e" | "f") {
            cmd.env("LARP_RR_PRESET", rr_preset);
        }
    }
    if let Some(scope) = ov.get("beer_rr_scope").map(|s| s.trim().to_ascii_lowercase()) {
        if matches!(scope.as_str(), "reflections" | "reflections_gi" | "full") {
            cmd.env("LARP_BEER_RR_SCOPE", scope);
        }
    }
    if let Some(skip) = ov.get("denoise_skip_title").map(|s| s.trim().to_ascii_lowercase()) {
        if matches!(skip.as_str(), "spatial" | "off" | "aggressive") {
            cmd.env("LARP_DENOISE_SKIP_TITLE", skip);
        }
    }
    let bin_dir = Path::new(cmd.get_program()).parent().unwrap_or_else(|| Path::new("."));
    let mfg_trust = cmd
        .get_envs()
        .find(|(k, _)| k.eq_ignore_ascii_case(MFG_TRUST_VAR))
        .map_or_else(|| std::env::var(MFG_TRUST_VAR).ok(), |(_, v)| v.map(|v| v.to_string_lossy().into_owned()));
    let mfg_ready = ["mfg", "mfg-unlocker"]
        .iter()
        .any(|d| mfg_module_trusted(&bin_dir.join(d).join("MFGUnlocker.dll"), mfg_trust.as_deref()))
        && bin_dir.join("streamline").join("sl.interposer.dll").is_file();
    if mfg_ready {
        // Keep MFG Unlocker in "Follow game" mode so Launcher & F10 control 2x/3x/4x
        // directly without needing the in-game Insert menu.
        let mfg_cfg_dir = bin_dir.join("MFG-Unlocker");
        let _ = fs::create_dir_all(&mfg_cfg_dir);
        let json_path = mfg_cfg_dir.join("RTXMFG-Universal.json");
        if let Ok(raw) = fs::read_to_string(&json_path) {
            if let Ok(mut val) = serde_json::from_str::<serde_json::Value>(&raw) {
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("followGame".to_string(), serde_json::Value::Bool(true));
                    obj.insert("mode".to_string(), serde_json::Value::String("follow".to_string()));
                    if let Ok(updated) = serde_json::to_string(&val) {
                        let _ = fs::write(&json_path, updated);
                    }
                }
            }
        }
        let ini_path = mfg_cfg_dir.join("RTXMFG-UI.ini");
        if let Ok(raw) = fs::read_to_string(&ini_path) {
            let updated = raw.replace("FollowGameMode=0", "FollowGameMode=1");
            if updated != raw {
                let _ = fs::write(&ini_path, updated);
            }
        }
        // Default MFG Unlocker overlay hotkey to End (VK_END = 35) instead of Backspace.
        let ui40_path = mfg_cfg_dir.join("RTX40MFG-UI.ini");
        let ui40_raw = fs::read_to_string(&ui40_path).unwrap_or_default();
        let has_toggle = {
            let mut inside = false;
            let mut found = false;
            for line in ui40_raw.lines() {
                let t = line.trim();
                if t.starts_with('[') {
                    inside = t.eq_ignore_ascii_case("[Overlay]");
                } else if inside {
                    if let Some((k, _)) = t.split_once('=') {
                        if k.trim().eq_ignore_ascii_case("ToggleKey") {
                            found = true;
                            break;
                        }
                    }
                }
            }
            found
        };
        if !has_toggle {
            let mut lines: Vec<String> = ui40_raw.lines().map(String::from).collect();
            if let Some(pos) = lines.iter().position(|l| l.trim().eq_ignore_ascii_case("[Overlay]")) {
                lines.insert(pos + 1, "ToggleKey=35".to_string());
            } else {
                lines.push("[Overlay]".to_string());
                lines.push("ToggleKey=35".to_string());
            }
            let _ = fs::write(&ui40_path, lines.join("\r\n") + "\r\n");
        }
    }
    apply_frame_generation(cmd, settings, mfg_ready);
    if g.skip_intro {
        cmd.env("LARP_SKIP_INTRO", "1");
    } else {
        cmd.env("LARP_SKIP_INTRO", "0");
        cmd.env("LARP_SKIP_BINK", "0");
    }
    if g.hdr_output {
        cmd.env("LARP_HDR", "1");
    }
    if ov.get("LARP_HOLD_FPS").is_some_and(|v| v.trim() == "1") {
        cmd.env("LARP_HOLD_FPS", "1");
    }
    if ov.get("LARP_STREAM_POOL_RAISE").is_some_and(|v| v.trim() == "1") {
        cmd.env("LARP_STREAM_POOL_RAISE", "1");
    }
    if let Some(v) = ov.get("perf_overlay").map(|s| s.trim()).filter(|s| matches!(*s, "bar" | "1" | "2" | "3")) {
        cmd.env("LARP_PERF_OVERLAY", v);
    }
    if ov.get("perf_overlay_compact").is_some_and(|v| v.trim() == "1") {
        cmd.env("LARP_PERF_OVERLAY_COMPACT", "1");
    }
    if let Some(v) = ov.get("dstorage_disk_cache").map(|s| s.trim()) {
        if v == "off" {
            cmd.env("LARP_DSTORAGE_HOT_HASH", "0");
        } else if v == "hot_hash" {
            cmd.env("LARP_DSTORAGE_HOT_HASH", "1");
        }
    }
    if ov.get("advisor").is_some_and(|v| v.trim() == "0") {
        cmd.env("LARP_NO_ADVISOR", "1");
    }
    if ov.get("stretch").is_some_and(|v| v.trim() == "1") {
        cmd.env("LARP_STRETCH", "1");
    }
    if let Some(v) = ov.get("fg_backend").map(|s| s.trim()).filter(|s| matches!(*s, "ngx" | "streamline")) {
        cmd.env("LARP_FG_BACKEND", v);
    }
    if let Some(v) = ov.get("fsr_version").map(|s| s.trim()).filter(|s| matches!(*s, "3.1" | "4.0")) {
        cmd.env("LARP_FSR_VERSION", v);
    }
    if let Some(v) = ov.get("fsr_fg_version").map(|s| s.trim()).filter(|s| matches!(*s, "3.1" | "4.0")) {
        cmd.env("LARP_FSR_FG_VERSION", v);
    }
    if let Some(v) = ov.get("card_budget").map(|s| s.trim()).filter(|s| s.parse::<u64>().is_ok_and(|n| n > 0)) {
        cmd.args(["--card-budget", v]);
    }
    if let Some(v) = ov.get("ds_trigger_strength").map(|s| s.trim()).filter(|s| matches!(*s, "strong" | "medium" | "weak" | "off")) {
        cmd.env("LARP_DS_TRIGGER_STRENGTH", v);
    }
    if let Some(v) = ov.get("haptics_gain").map(|s| s.trim()).filter(|s| s.parse::<u32>().is_ok()) {
        cmd.env("LARP_HAPTICS_GAIN_DB", v);
    }
    if let Some(value) = ov.get("reflex_with_xefg") {
        cmd.env("LARP_REFLEX_WITH_XEFG", value);
    }
    for key in [
        "LARP_FRAME_WARP",
        "LARP_FRAME_WARP_MAX_DEG",
        "LARP_REFLEX_WITH_XEFG",
    ] {
        if let Some(val) = ov.get(key).map(|s| s.trim()).filter(|s| !s.is_empty()) {
            cmd.env(key, val);
        }
    }
    if settings.allow_native_mods {
        cmd.env("LARP_MODS_DIR", &mods_dir);
    } else {
        cmd.env("LARP_NO_MODS", "1");
    }
    let (ram_gb, _) = crate::hardware::detect_memory_gb();
    let user_set_eager_commit = std::env::var_os("MIMALLOC_ARENA_EAGER_COMMIT").is_some()
        || (settings.developer_mode
            && (settings.env_overrides.contains_key("MIMALLOC_ARENA_EAGER_COMMIT")
                || settings
                    .env_removed
                    .iter()
                    .any(|k| k.trim() == "MIMALLOC_ARENA_EAGER_COMMIT")));
    if ram_gb >= 15.5 && !user_set_eager_commit {
        cmd.env("MIMALLOC_ARENA_EAGER_COMMIT", "1");
    }
    if settings.developer_mode {
        for key in &settings.env_removed {
            let k = key.trim();
            if !k.is_empty() {
                cmd.env_remove(k);
            }
        }
        for (key, val) in &settings.env_overrides {
            let k = key.trim();
            let v = val.trim();
            if !k.is_empty() && !v.is_empty() {
                cmd.env(k, v);
            }
        }
    }
}

fn crashed_txt_entry_count(cache_dir: &Path) -> usize {
    let path = cache_dir.join("crashed.txt");
    let Ok(contents) = fs::read_to_string(path) else {
        return 0;
    };
    contents
        .lines()
        .filter(|l| {
            let t = l.trim();
            !t.is_empty() && !t.starts_with('#')
        })
        .count()
}

fn is_error_line(line: &str, lower: &str) -> bool {
    line.contains(" ERROR ")
        || lower.starts_with("error:")
        || lower.starts_with("fatal:")
        || lower.contains("panicked at")
        || lower.contains("0x887a0005")
        || lower.contains("host gpu failure")
        || lower.contains("failed to ")
        || lower.contains("missing ")
}

#[derive(Clone)]
struct StreamContext {
    log_file: Arc<Mutex<std::fs::File>>,
    device_removed: Arc<Mutex<bool>>,
    nv_heap_warned: Arc<Mutex<bool>>,
    last_error: Arc<Mutex<Option<String>>>,
    last_line: Arc<Mutex<Option<String>>>,
    stats: Arc<Mutex<LiveStats>>,
}

fn spawn_stream_reader<R: std::io::Read + Send + 'static>(
    reader: R,
    app: AppHandle,
    ctx: StreamContext,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let buf = BufReader::new(reader);
        for line in buf.lines().map_while(Result::ok) {
            if let Ok(mut f) = ctx.log_file.lock() {
                let _ = writeln!(f, "{line}");
                // Keep stdout and stderr samples in the same order as the saved log.
                if let Ok(mut st) = ctx.stats.lock() {
                    st.ingest(&line);
                }
            }
            let trimmed = line.trim();
            let lower = trimmed.to_ascii_lowercase();
            if !trimmed.is_empty() {
                if let Ok(mut ll) = ctx.last_line.lock() {
                    *ll = Some(trimmed.to_string());
                }
                if is_error_line(trimmed, &lower) {
                    if let Ok(mut le) = ctx.last_error.lock() {
                        *le = Some(trimmed.to_string());
                    }
                }
            }
            if lower.contains("nvidia shader heap is not set") {
                if let Ok(mut w) = ctx.nv_heap_warned.lock() {
                    *w = true;
                }
            }
            if lower.contains("0x887a0005") || lower.contains("host gpu device removed") {
                if let Ok(mut d) = ctx.device_removed.lock() {
                    *d = true;
                }
            }
            let _ = app.emit(
                "session-log",
                LogPayload {
                    lvl: classify_level(&line).to_string(),
                    msg: line,
                },
            );
        }
    })
}

/// Creates/refreshes a zero-cost hardlink `victory.exe` beside `DarlingLucia.exe`
/// (falling back to copy if needed) so PresentMon, CapFrameX, OCAT, and PortWatch
/// all see the live game process as `victory.exe`.
pub(crate) fn resolve_launch_exe(rt: &Path) -> std::path::PathBuf {
    let Some(dir) = rt.parent() else {
        return rt.to_path_buf();
    };
    let alias = dir.join("victory.exe");
    if rt
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("victory.exe"))
    {
        return rt.to_path_buf();
    }
    let _ = fs::remove_file(&alias);
    if fs::hard_link(rt, &alias).is_ok() || fs::copy(rt, &alias).is_ok() {
        alias
    } else {
        rt.to_path_buf()
    }
}

#[tauri::command]
pub fn launch_game(
    app: AppHandle,
    state: State<'_, RunnerState>,
    preload_only: bool,
) -> Result<String, String> {
    let mut pid_guard = state.active_pid.lock().map_err(|e| e.to_string())?;
    crate::cache_move::check_idle()?;
    if pid_guard.is_some() {
        return Err("A DarlingLucia session is already running.".into());
    }
    let (settings, title_dir) = crate::settings_store::launch_snapshot()?;
    let rt = Path::new(&settings.runtime_exe);
    if !rt.is_file() {
        return Err("DarlingLucia.exe runtime not found. Check Preflight & Tools.".into());
    }
    let game_exe = resolve_game_exe(&settings.game_dir)
        .ok_or_else(|| "Select a valid title folder or executable first.".to_string())?;

    let logs_dir = crate::config::effective_logs_dir(&settings);
    fs::create_dir_all(&logs_dir).map_err(|e| e.to_string())?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let log_path = logs_dir.join(format!("session-{stamp}.log"));
    let file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&log_path)
        .map_err(|e| e.to_string())?;
    let log_file = Arc::new(Mutex::new(file));

    if !preload_only {
        let (lvl, msg) = match crate::saves::before_session(&settings) {
            Ok(None) => ("", String::new()),
            Ok(Some(backup)) => ("INFO", format!("launcher: the saves changed and were backed up ({})", backup.id)),
            Err(e) => ("WARN", format!("launcher: the saves could not be backed up: {e}")),
        };
        if !msg.is_empty() {
            let _ = app.emit("session-log", LogPayload { lvl: lvl.into(), msg });
        }
    }

    let launch_exe = resolve_launch_exe(rt);
    let allow_disk_shaders = std::env::var("LARP_SHADER_REPLACE_DISK").as_deref() == Ok("1")
        || std::env::var_os("LARP_SHADER_REPLACE_DIR").is_some_and(|v| !v.is_empty())
        || std::env::var_os("LARP_SHADER_REPLACE").is_some_and(|v| !v.is_empty());
    if !allow_disk_shaders {
        if let Some(dir) = rt.parent() {
            let stale = dir.join("shader-replace");
            if stale.is_dir() {
                let target = dir.join("shader-replace.stale");
                let _ = fs::remove_dir_all(&target);
                let _ = fs::rename(&stale, &target);
            }
        }
    }
    let mut cmd = Command::new(&launch_exe);
    cmd.arg("play").arg(&game_exe);
    if let Some(dir) = rt.parent() {
        cmd.current_dir(dir);
    }
    apply_settings_to_command(&mut cmd, &settings, preload_only);
    let sync_path = crate::f10sync::sync_path(&settings);
    crate::f10sync::clear(&sync_path)?;
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW

    let mut child: Child = cmd.spawn().map_err(|e| format!("Failed to start DarlingLucia.exe: {e}"))?;
    let pid = child.id();
    *pid_guard = Some(pid);
    drop(pid_guard);

    // Trim the launcher's own working set while the game runs so the title gets maximum RAM.
    #[cfg(windows)]
    {
        use windows::Win32::System::ProcessStatus::EmptyWorkingSet;
        use windows::Win32::System::Threading::GetCurrentProcess;
        let _ = unsafe { EmptyWorkingSet(GetCurrentProcess()) };
    }

    let device_removed = Arc::new(Mutex::new(false));
    let nv_heap_warned = Arc::new(Mutex::new(false));
    let last_error = Arc::new(Mutex::new(None::<String>));
    let last_line = Arc::new(Mutex::new(None::<String>));
    let stats = Arc::new(Mutex::new(LiveStats::default()));
    let preset_summary = format!(
        "{} · {} · {} · RT {}",
        settings.graphics.resolution,
        settings.graphics.upscaler,
        settings.graphics.console_profile,
        if settings.graphics.ray_tracing { "ON" } else { "OFF" }
    );

    let stream_ctx = StreamContext {
        log_file: Arc::clone(&log_file),
        device_removed: Arc::clone(&device_removed),
        nv_heap_warned: Arc::clone(&nv_heap_warned),
        last_error: Arc::clone(&last_error),
        last_line: Arc::clone(&last_line),
        stats: Arc::clone(&stats),
    };
    let mut reader_handles = Vec::new();
    if let Some(stdout) = child.stdout.take() {
        reader_handles.push(spawn_stream_reader(
            stdout,
            app.clone(),
            stream_ctx.clone(),
        ));
    }
    if let Some(stderr) = child.stderr.take() {
        reader_handles.push(spawn_stream_reader(
            stderr,
            app.clone(),
            stream_ctx,
        ));
    }

    let active_pid = Arc::clone(&state.active_pid);
    let log_path_str = log_path.to_string_lossy().to_string();
    let stop_sampler = Arc::new(std::sync::atomic::AtomicBool::new(false));
    crate::sampler::spawn_hardware_sampler(log_path.clone(), Arc::clone(&stop_sampler));
    let started = Instant::now();
    let cache_dir = crate::config::effective_cache_dir(&settings);
    let initial_crashed_count = crashed_txt_entry_count(&cache_dir);
    let restart_settings = settings.clone();
    std::thread::spawn(move || {
        const MAX_COMPILE_RESTARTS: u32 = 5;
        let mut restarts = 0u32;
        let mut prev_crashed_count = initial_crashed_count;
        let mut current_child = child;
        let mut current_readers = reader_handles;
        let mut code;
        loop {
            code = current_child
                .wait()
                .ok()
                .and_then(|s| s.code())
                .unwrap_or(-1);
            for handle in current_readers {
                let _ = handle.join();
            }
            let new_crashed_count = crashed_txt_entry_count(&cache_dir);
            if code != 0 && new_crashed_count > prev_crashed_count && restarts < MAX_COMPILE_RESTARTS {
                let added = new_crashed_count - prev_crashed_count;
                restarts += 1;
                prev_crashed_count = new_crashed_count;
                let _ = app.emit(
                    "log-line",
                    format!(
                        "INFO: PSO quarantine added {added} new entry(s); auto-restarting ({restarts}/{MAX_COMPILE_RESTARTS})"
                    ),
                );
                let mut retry_cmd = Command::new(&launch_exe);
                retry_cmd.arg("play").arg(&game_exe);
                if let Some(dir) = Path::new(&restart_settings.runtime_exe).parent() {
                    retry_cmd.current_dir(dir);
                }
                apply_settings_to_command(&mut retry_cmd, &restart_settings, preload_only);
                retry_cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
                #[cfg(windows)]
                retry_cmd.creation_flags(0x0800_0000);
                if let Ok(mut spawned) = retry_cmd.spawn() {
                    if let Ok(mut guard) = active_pid.lock() {
                        *guard = Some(spawned.id());
                    }
                    current_readers = Vec::new();
                    if let Some(stdout) = spawned.stdout.take() {
                        current_readers.push(spawn_stream_reader(stdout, app.clone(), StreamContext {
                            log_file: Arc::clone(&log_file),
                            device_removed: Arc::clone(&device_removed),
                            nv_heap_warned: Arc::clone(&nv_heap_warned),
                            last_error: Arc::clone(&last_error),
                            last_line: Arc::clone(&last_line),
                            stats: Arc::clone(&stats),
                        }));
                    }
                    if let Some(stderr) = spawned.stderr.take() {
                        current_readers.push(spawn_stream_reader(stderr, app.clone(), StreamContext {
                            log_file: Arc::clone(&log_file),
                            device_removed: Arc::clone(&device_removed),
                            nv_heap_warned: Arc::clone(&nv_heap_warned),
                            last_error: Arc::clone(&last_error),
                            last_line: Arc::clone(&last_line),
                            stats: Arc::clone(&stats),
                        }));
                    }
                    current_child = spawned;
                    continue;
                }
            }
            break;
        }
        stop_sampler.store(true, std::sync::atomic::Ordering::Relaxed);
        let elapsed = started.elapsed().as_secs();
        let dr = device_removed.lock().map(|g| *g).unwrap_or(false);
        let nv = nv_heap_warned.lock().map(|g| *g).unwrap_or(false);
        let err_line = crate::explain::explain_session_log(Path::new(&log_path_str), code)
            .or_else(|| last_error.lock().ok().and_then(|g| g.clone()))
            .or_else(|| {
                if code != 0 {
                    last_line.lock().ok().and_then(|g| g.clone())
                } else {
                    None
                }
            });
        let last_run = stats
            .lock()
            .ok()
            .and_then(|mut s| std::mem::take(&mut *s).finalize(elapsed, preset_summary, code));
        let synced = crate::f10sync::read_changes(&sync_path);
        if last_run.is_some() || synced.is_some() {
            // Stats alone do not require an INI rewrite. A new title folder
            // can appear during the first run under the launch-time root.
            let title_dir = synced.as_ref().and_then(|_| {
                title_dir.or_else(|| crate::f10sync::title_at(&crate::config::effective_saves_dir(&restart_settings)))
            });
            match crate::settings_store::session_exit(title_dir, last_run.clone(), synced) {
                Err(error) => { let _ = app.emit("settings-sync-failed", error); }
                Ok((settings, outcome)) => {
                    let _ = app.emit("settings-synced", SettingsSyncedPayload {
                        settings, applied: outcome.applied, skipped: outcome.skipped,
                    });
                }
            }
        }
        if let Ok(mut guard) = active_pid.lock() {
            *guard = None;
        }
        let _ = app.emit(
            "session-ended",
            SessionEndedPayload {
                exit_code: code,
                elapsed_secs: elapsed,
                device_removed: dr,
                nv_heap_warned: nv,
                log_path: log_path_str,
                last_error: err_line,
                last_run,
            },
        );
    });

    Ok(format!("Started DarlingLucia (PID {pid})"))
}

#[tauri::command]
pub fn stop_game(state: State<'_, RunnerState>) -> Result<(), String> {
    let pid_opt = {
        let guard = state.active_pid.lock().map_err(|e| e.to_string())?;
        *guard
    };
    if let Some(pid) = pid_opt {
        #[cfg(windows)]
        {
            let mut cmd = Command::new("taskkill");
            cmd.args(["/PID", &pid.to_string(), "/T", "/F"]);
            cmd.creation_flags(0x0800_0000);
            let _ = cmd.status();
        }
    }
    Ok(())
}

#[tauri::command]
pub async fn run_runtime_tool(
    app: AppHandle,
    runtime_exe: String,
    args: Vec<String>,
) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || run_runtime_tool_sync(app, runtime_exe, args))
        .await
        .map_err(|e| e.to_string())?
}

fn run_runtime_tool_sync(
    app: AppHandle,
    runtime_exe: String,
    args: Vec<String>,
) -> Result<String, String> {
    const ALLOWED_TOOLS: &[&str] = &["get-d3d12", "get-dlss", "get-fsr", "get-mfg", "zip-logs"];
    if args.len() != 1 || !ALLOWED_TOOLS.contains(&args[0].as_str()) {
        return Err("Security check: unsupported runtime tool command.".into());
    }
    crate::cache_move::check_idle()?;
    let rt = Path::new(&runtime_exe);
    if !rt.is_file()
        || !rt
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("DarlingLucia.exe"))
    {
        return Err("DarlingLucia.exe runtime not found.".into());
    }
    let mut cmd = Command::new(rt);
    cmd.args(&args);
    if let Some(dir) = rt.parent() {
        cmd.current_dir(dir);
    }
    cmd.env("LARP_CACHE_DIR", crate::config::current_cache_dir());
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);

    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let collected = Arc::new(Mutex::new(Vec::<String>::new()));

    let mut handles = Vec::new();
    if let Some(stdout) = child.stdout.take() {
        let app_c = app.clone();
        let col_c = Arc::clone(&collected);
        handles.push(std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if !line.trim().is_empty() {
                    if let Ok(mut v) = col_c.lock() {
                        v.push(line.clone());
                    }
                    let _ = app_c.emit(
                        "session-log",
                        LogPayload {
                            lvl: classify_level(&line).to_string(),
                            msg: line,
                        },
                    );
                }
            }
        }));
    }
    if let Some(stderr) = child.stderr.take() {
        let app_c = app.clone();
        let col_c = Arc::clone(&collected);
        handles.push(std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                if !line.trim().is_empty() {
                    if let Ok(mut v) = col_c.lock() {
                        v.push(line.clone());
                    }
                    let _ = app_c.emit(
                        "session-log",
                        LogPayload {
                            lvl: classify_level(&line).to_string(),
                            msg: line,
                        },
                    );
                }
            }
        }));
    }

    let status = child.wait().map_err(|e| e.to_string())?;
    for h in handles {
        let _ = h.join();
    }
    let combined = collected
        .lock()
        .map(|v| v.join("\n"))
        .unwrap_or_default();
    if status.success() {
        Ok(combined)
    } else {
        Err(format!(
            "Tool exited with code {:?}: {}",
            status.code(),
            combined.lines().last().unwrap_or("unknown error")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::resolve_dlss_rr_env;
    use crate::config::GraphicsConfig;
    use std::collections::BTreeMap;

    #[test]
    fn live_and_historical_intervals_agree_on_the_same_frames() {
        for log in [
            format!("times between presents over 4 frames: median 30, 95th percentile 40, 99th 100, longest 120\n{}\nthe card's own: budget 8000 MB, in use 6123 MB", crate::metrics::HOST),
            format!("{}\n{}", crate::metrics::INTERVAL, crate::metrics::INTERVAL.replace("sample_id=1", "sample_id=2").replace("elapsed_us=200000", "elapsed_us=300000")),
        ] {
            let mut live = super::LiveStats::default();
            for line in log.lines() { live.ingest(line); }
            let stats = live.finalize(10, String::new(), 0).unwrap();
            let rows = crate::telemetry::parse_samples_from_reader(log.as_bytes());
            let saved = crate::telemetry::summarize(std::path::Path::new("synthetic.log"), &rows);
            assert_eq!(saved.avg_fps, stats.avg_fps as f32);
            assert_eq!(saved.one_percent_low, stats.one_percent_low_fps as f32);
            assert_eq!(saved.median_p99_ms, stats.median_p99_ms);
            assert_eq!(saved.peak_vram_mb, stats.peak_vram_mb);
            assert_eq!(saved.peak_commit_gib, stats.peak_commit_gib);
            assert_eq!(stats.peak_commit_gib, 17.18);
            assert!(stats.one_percent_low_fps > 0.);
            if rows.len() == 2 { assert_eq!(stats.avg_fps, 16.); }
        }
    }

    #[test]
    fn only_the_installed_or_a_named_mfg_module_is_trusted() {
        // The runtime keeps the same hash: a change to one is a change to both.
        let runtime = include_str!("../../../crates/larp-gpu/src/mfgtrust.rs");
        assert!(runtime.contains(super::MFG_MODULE_SHA256) && runtime.contains(super::MFG_TRUST_VAR));
        let abc = "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD";
        let file = std::env::temp_dir().join(format!("launcher-mfg-trust-{}.dll", std::process::id()));
        std::fs::write(&file, b"abc").unwrap();
        assert!(!super::mfg_module_trusted(&file, None));
        assert!(!super::mfg_module_trusted(&file, Some("00")));
        assert!(super::mfg_module_trusted(&file, Some(&format!("00, {abc}"))));
        std::fs::remove_file(&file).unwrap();
        assert!(!super::mfg_module_trusted(&file, Some(abc)));
    }

    #[test]
    fn commit_uses_mb_instead_of_the_preparation_parenthesis() {
        let mut live = super::LiveStats::default();
        live.ingest(crate::metrics::HOST);
        live.ingest("host: 30.0 fps, 33 ms/frame (20.0 ms preparing: 2000 draws/frame), commit 16000 MB");
        let stats = live.finalize(10, String::new(), 0).unwrap();
        assert_eq!(stats.peak_commit_gib, 17.18);
    }

    #[test]
    fn f10_exits_seed_the_next_command_without_reviving_a_reset() {
        let mut cfg = crate::config::LauncherSettings::default();
        cfg.f10_overrides.insert("frame_generation".into(), "2x".into());
        for (value, expected) in [("4x", Some("4x")), ("off", Some("off")), ("default", None)] {
            let changes = BTreeMap::from([("frame_generation".into(), value.into())]);
            crate::f10sync::reconcile(&mut cfg, &changes);
            let mut cmd = std::process::Command::new("test");
            super::apply_frame_generation(&mut cmd, &cfg, true);
            let actual = cmd.get_envs().find(|(k, _)| *k == "LARP_FRAME_GENERATION")
                .and_then(|(_, v)| v).and_then(|v| v.to_str());
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn generator_and_upscaler_overrides_survive_restart_and_reset() {
        let mut cfg = crate::config::LauncherSettings::default();
        for (generator, scale) in [("fsr", "native"), ("xess", "ultra quality"), ("default", "default")] {
            let changes = BTreeMap::from([
                ("frame_generation".into(), "4x".into()),
                ("frame_generator".into(), generator.into()),
                ("upscaler".into(), generator.into()),
                ("upscaler_mode".into(), scale.into()),
                ("texture_detail".into(), "default".into()),
            ]);
            crate::f10sync::apply_overrides(&mut cfg, changes);
            cfg = serde_json::from_slice(&serde_json::to_vec(&cfg).unwrap()).unwrap();
            let mut cmd = std::process::Command::new("test");
            super::apply_upscaler(&mut cmd, &cfg);
            super::apply_frame_generation(&mut cmd, &cfg, true);
            let env = |key: &str| cmd.get_envs().find(|(k, _)| *k == key).and_then(|(_, v)| v?.to_str());
            let expected = (generator != "default").then_some(generator);
            assert_eq!(env("LARP_FRAME_GENERATOR"), expected);
            assert_eq!(env("LARP_UPSCALER"), expected);
            assert_eq!(env("LARP_UPSCALER_SCALE"), match scale {
                "native" => Some("1.0"), "ultra quality" => Some("0.77"), _ => None,
            });
            assert_eq!(cfg.graphics.texture_detail, "default");
            if expected.is_some() { assert_eq!(env("LARP_FG_BACKEND"), None); }
        }
    }

    #[test]
    fn dlss_rr_env_requires_rt_and_dlss_and_defaults_off() {
        let mut g = GraphicsConfig::default();
        let mut ov = BTreeMap::new();
        assert_eq!(resolve_dlss_rr_env(&g, &ov, "dlss"), "0");

        g.dlss_ray_reconstruction = true;
        assert_eq!(resolve_dlss_rr_env(&g, &ov, "dlss"), "0", "gated off when RT is off");

        g.ray_tracing = true;
        assert_eq!(resolve_dlss_rr_env(&g, &ov, "fsr"), "0", "gated off when upscaler is not DLSS");
        assert_eq!(resolve_dlss_rr_env(&g, &ov, "dlss"), "1");

        ov.insert("dlss_rr".into(), "off".into());
        assert_eq!(resolve_dlss_rr_env(&g, &ov, "dlss"), "0", "F10 off override wins");

        ov.insert("dlss_rr".into(), "on".into());
        ov.insert("upscaler".into(), "fsr".into());
        assert_eq!(resolve_dlss_rr_env(&g, &ov, "dlss"), "0", "F10 fsr override gates off");
    }
}
