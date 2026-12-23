use std::collections::BTreeMap;
use crate::config::{load_settings, save_settings, LastRunStats, LauncherSettings};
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
    pending_p99: Option<f64>,
    fps_samples: Vec<f64>,
    p99_samples: Vec<f64>,
    draws_sum: u64,
    peak_commit_gib: f64,
    peak_vram_mb: u32,
    cold_cache: bool,
    build_version: String,
}

fn extract_f64_after(line: &str, marker: &str) -> Option<f64> {
    let idx = line.find(marker)?;
    let rest = line[idx + marker.len()..].trim_start();
    let num: String = rest
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    num.parse::<f64>().ok()
}

fn extract_u32_before(line: &str, marker: &str) -> Option<u32> {
    let idx = line.find(marker)?;
    let before = line[..idx].trim_end();
    let token = before.split_whitespace().last()?;
    token.replace(',', "").parse::<u32>().ok()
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
        if line.contains("times between presents over ") {
            if let Some(p99) = extract_f64_after(line, "99th ") {
                self.pending_p99 = Some(p99);
            }
        } else if line.contains("draws/frame") && line.contains(" fps, ") {
            if let Some(draws) = extract_u32_before(line, "draws/frame") {
                if draws >= 500 {
                    if let Some(fps) = extract_f64_after(line, "host: ")
                        .or_else(|| line.split(" fps,").next().and_then(|s| s.split_whitespace().last()?.parse().ok()))
                    {
                        self.fps_samples.push(fps);
                        self.draws_sum += draws as u64;
                        if let Some(p99) = self.pending_p99.take() {
                            if p99 > 0.0 {
                                self.p99_samples.push(p99);
                            }
                        }
                    }
                    if let Some(c) = extract_f64_after(line, "commit ") {
                        // commit line has "commit 13440 MB (13.12 GiB)"
                        if let Some(gib) = extract_f64_after(line, "(") {
                            if line.contains("GiB)") && gib > self.peak_commit_gib {
                                self.peak_commit_gib = gib;
                            }
                        } else if c > 100.0 && (c / 1024.0) > self.peak_commit_gib {
                            self.peak_commit_gib = c / 1024.0;
                        }
                    }
                } else {
                    self.pending_p99 = None;
                }
            }
        } else if line.contains("the card's own: budget ") {
            if let Some(used) = extract_f64_after(line, "in use ") {
                let mb = used as u32;
                if mb > self.peak_vram_mb {
                    self.peak_vram_mb = mb;
                }
            }
        }
    }

    fn finalize(mut self, elapsed_secs: u64, preset_summary: String, exit_code: i32) -> Option<LastRunStats> {
        let n = self.fps_samples.len();
        if n == 0 {
            return None;
        }
        let avg_fps = (self.fps_samples.iter().sum::<f64>() / n as f64 * 10.0).round() / 10.0;
        let median_p99_ms = if !self.p99_samples.is_empty() {
            self.p99_samples
                .sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            (self.p99_samples[self.p99_samples.len() / 2] * 10.0).round() / 10.0
        } else {
            0.0
        };
        let one_percent_low_fps = if median_p99_ms > 0.0 {
            ((1000.0 / median_p99_ms) * 10.0).round() / 10.0
        } else {
            0.0
        };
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
            avg_fps,
            one_percent_low_fps,
            median_p99_ms,
            peak_commit_gib: (self.peak_commit_gib * 100.0).round() / 100.0,
            peak_vram_mb: self.peak_vram_mb,
            avg_draws: (self.draws_sum / n as u64) as u32,
            samples: n,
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

fn apply_settings_to_command(cmd: &mut Command, settings: &LauncherSettings, preload_only: bool) {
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
    cmd.env("LARP_F10_SYNC_PATH", crate::f10sync::sync_path());
    cmd.env("LARP_RESOLUTION", resolution_to_dims(&g.resolution));
    cmd.env("LARP_DISPLAY_MODE", &g.window_mode);

    let (upscaler, scale) = upscaler_env(&g.upscaler);
    cmd.env("LARP_UPSCALER", upscaler);
    if let Some(s) = scale {
        cmd.env("LARP_UPSCALER_SCALE", s);
    }
    if !g.dlss_preset.is_empty() {
        cmd.env("LARP_DLSS_PRESET", &g.dlss_preset);
    }
    let frame_cap = ov
        .get("frame_rate")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default"))
        .unwrap_or_else(|| g.frame_cap.clone());
    if frame_cap != "0" && !frame_cap.is_empty() && !frame_cap.eq_ignore_ascii_case("default") {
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
    if g.lod_scale != "default" && !g.lod_scale.is_empty() {
        cmd.env("LARP_LOD_SCALE", &g.lod_scale);
    }
    if g.texture_detail != "default" && !g.texture_detail.is_empty() {
        cmd.env("LARP_TEXTURE_DETAIL", &g.texture_detail);
    }
    let recording_workers = ov
        .get("LARP_SUBRENDER_WORKERS")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| g.recording_workers.clone());
    if recording_workers != "default" && !recording_workers.is_empty() {
        cmd.env("LARP_SUBRENDER_WORKERS", &recording_workers);
    }
    let reverb = ov
        .get("LARP_DSP_CONVOLVE")
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| g.reverb.clone());
    if reverb == "dry" {
        cmd.env("LARP_DSP_CONVOLVE", "dry");
    }
    let nvapi_cvv = ov
        .get("nvapi_cvv")
        .map(|s| matches!(s.trim().to_ascii_lowercase().as_str(), "1" | "true" | "on" | "yes"))
        .unwrap_or(g.nvapi_cvv);
    if nvapi_cvv {
        cmd.env("LARP_CVV", "1");
    }
    cmd.env("LARP_HW_RT", if g.ray_tracing { "1" } else { "0" });
    cmd.env("LARP_DLSS_RR", resolve_dlss_rr_env(g, ov, upscaler));
    // Frame generation picked on the Graphics page (written to settings.ini)
    // wins: the variable below would seed F10 and hide that choice.
    let bin_dir = Path::new(cmd.get_program()).parent().unwrap_or_else(|| Path::new("."));
    let mfg_ready = (bin_dir.join("mfg").join("MFGUnlocker.dll").is_file()
        || bin_dir.join("mfg-unlocker").join("MFGUnlocker.dll").is_file())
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
    }
    if let Some(fg) = ov.get("frame_generation") {
        cmd.env("LARP_FRAME_GENERATION", fg);
    } else if g.fg_enabled {
        cmd.env("LARP_FRAME_GENERATION", &g.fg_mode);
        if g.fg_backend != "auto" && !g.fg_backend.is_empty() {
            cmd.env("LARP_FG_BACKEND", &g.fg_backend);
        } else if mfg_ready {
            cmd.env("LARP_FG_BACKEND", "streamline");
        }
    } else {
        cmd.env("LARP_FRAME_GENERATION", "off");
    }
    if g.skip_intro {
        cmd.env("LARP_SKIP_INTRO", "1");
    } else {
        cmd.env("LARP_SKIP_INTRO", "0");
        cmd.env("LARP_SKIP_BINK", "0");
    }
    if g.hdr_output {
        cmd.env("LARP_HDR", "1");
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
    let user_set_large_pages = std::env::var_os("MIMALLOC_ALLOW_LARGE_OS_PAGES").is_some()
        || (settings.developer_mode
            && (settings.env_overrides.contains_key("MIMALLOC_ALLOW_LARGE_OS_PAGES")
                || settings
                    .env_removed
                    .iter()
                    .any(|k| k.trim() == "MIMALLOC_ALLOW_LARGE_OS_PAGES")));
    if ram_gb >= 15.5 && !user_set_large_pages {
        cmd.env("MIMALLOC_ALLOW_LARGE_OS_PAGES", "1");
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
            }
            if let Ok(mut st) = ctx.stats.lock() {
                st.ingest(&line);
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
fn resolve_launch_exe(rt: &Path) -> std::path::PathBuf {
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
    settings: LauncherSettings,
    preload_only: bool,
) -> Result<String, String> {
    {
        let pid_guard = state.active_pid.lock().map_err(|e| e.to_string())?;
        if pid_guard.is_some() {
            return Err("A DarlingLucia session is already running.".into());
        }
    }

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
    let _ = crate::f10sync::flush_f10_to_ini(&settings.f10_overrides);
    apply_settings_to_command(&mut cmd, &settings, preload_only);
    crate::f10sync::clear();
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW

    let mut child: Child = cmd.spawn().map_err(|e| format!("Failed to start DarlingLucia.exe: {e}"))?;
    let pid = child.id();
    {
        let mut pid_guard = state.active_pid.lock().map_err(|e| e.to_string())?;
        *pid_guard = Some(pid);
    }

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
        if let Ok(mut guard) = active_pid.lock() {
            *guard = None;
        }
        let elapsed = started.elapsed().as_secs();
        let dr = device_removed.lock().map(|g| *g).unwrap_or(false);
        let nv = nv_heap_warned.lock().map(|g| *g).unwrap_or(false);
        let err_line = last_error
            .lock()
            .ok()
            .and_then(|g| g.clone())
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
        let synced = crate::f10sync::read_changes();
        if last_run.is_some() || synced.is_some() {
            let mut persisted = load_settings();
            if let Some(ref lr) = last_run {
                persisted.last_run = Some(lr.clone());
            }
            let outcome = synced
                .as_ref()
                .map(|changes| crate::f10sync::apply_changes(&mut persisted.graphics, changes));
            let saved = save_settings(persisted.clone()).is_ok();
            if let Some(outcome) = outcome.filter(|o| saved && !(o.applied.is_empty() && o.skipped.is_empty())) {
                let _ = app.emit(
                    "settings-synced",
                    SettingsSyncedPayload {
                        settings: persisted,
                        applied: outcome.applied,
                        skipped: outcome.skipped,
                    },
                );
            }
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
