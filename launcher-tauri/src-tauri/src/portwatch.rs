use crate::config::data_root;
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter};

/// Spawns a lightweight Win32 message loop registering global hotkey `F11`
/// (does not conflict with F7/F8/F9/F10 in-game) to toggle PortWatch capture.
pub fn spawn_global_hotkey(app: AppHandle) {
    #[cfg(windows)]
    std::thread::spawn(move || {
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, VK_F11,
        };
        use windows::Win32::UI::WindowsAndMessaging::{GetMessageW, MSG, WM_HOTKEY};

        const HOTKEY_ID: i32 = 0xD111;
        if unsafe { RegisterHotKey(None, HOTKEY_ID, HOT_KEY_MODIFIERS(0), VK_F11.0 as u32) }.is_err() {
            return;
        }
        let mut msg = MSG::default();
        while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
            if msg.message == WM_HOTKEY && msg.wParam.0 as i32 == HOTKEY_ID {
                let _ = app.emit("portwatch-hotkey", ());
            }
        }
        let _ = unsafe { UnregisterHotKey(None, HOTKEY_ID) };
    });
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DisplayStatus {
    pub current_width: u32,
    pub current_height: u32,
    pub supports_4k: bool,
    pub is_4k_active: bool,
    pub presentmon_installed: bool,
    pub captures_dir: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureValidation {
    pub valid: bool,
    pub file_name: String,
    pub frames: usize,
    pub duration_secs: f64,
    pub message: String,
}

pub fn presentmon_exe_path() -> PathBuf {
    data_root().join("tools").join("PresentMon.exe")
}

pub fn captures_dir_path() -> PathBuf {
    let dir = data_root().join("PortWatch");
    let _ = fs::create_dir_all(&dir);
    dir
}

#[cfg(windows)]
fn query_display_4k() -> (u32, u32, bool) {
    use windows::core::PCWSTR;
    use windows::Win32::Graphics::Gdi::{
        EnumDisplaySettingsW, DEVMODEW, ENUM_CURRENT_SETTINGS,
    };

    let mut cur = DEVMODEW {
        dmSize: std::mem::size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    let (cw, ch) = if unsafe { EnumDisplaySettingsW(PCWSTR::null(), ENUM_CURRENT_SETTINGS, &mut cur) }.as_bool() {
        (cur.dmPelsWidth, cur.dmPelsHeight)
    } else {
        (1920, 1080)
    };

    let mut supports_4k = cw >= 3840 && ch >= 2160;
    if !supports_4k {
        let mut idx = 0u32;
        loop {
            let mut mode = DEVMODEW {
                dmSize: std::mem::size_of::<DEVMODEW>() as u16,
                ..Default::default()
            };
            if !unsafe { EnumDisplaySettingsW(PCWSTR::null(), windows::Win32::Graphics::Gdi::ENUM_DISPLAY_SETTINGS_MODE(idx), &mut mode) }.as_bool() {
                break;
            }
            if mode.dmPelsWidth == 3840 && mode.dmPelsHeight == 2160 {
                supports_4k = true;
                break;
            }
            idx += 1;
            if idx > 2048 {
                break;
            }
        }
    }
    (cw, ch, supports_4k)
}

#[cfg(not(windows))]
fn query_display_4k() -> (u32, u32, bool) {
    (1920, 1080, false)
}

/// Runs off the window's thread: it reads the disk.
#[tauri::command]
pub async fn get_portwatch_status() -> DisplayStatus {
    tauri::async_runtime::spawn_blocking(get_portwatch_status_blocking)
        .await
        .expect("get_portwatch_status task")
}

fn get_portwatch_status_blocking() -> DisplayStatus {
    let (cw, ch, supports_4k) = query_display_4k();
    DisplayStatus {
        current_width: cw,
        current_height: ch,
        supports_4k,
        is_4k_active: cw == 3840 && ch == 2160,
        presentmon_installed: presentmon_exe_path().is_file(),
        captures_dir: captures_dir_path().to_string_lossy().to_string(),
    }
}

#[tauri::command]
pub fn set_windows_resolution(width: u32, height: u32) -> Result<DisplayStatus, String> {
    #[cfg(windows)]
    {
        use windows::core::PCWSTR;
        use windows::Win32::Graphics::Gdi::{
            ChangeDisplaySettingsW, EnumDisplaySettingsW, CDS_TYPE, DEVMODEW,
            DISP_CHANGE_SUCCESSFUL, DM_PELSWIDTH, DM_PELSHEIGHT, ENUM_CURRENT_SETTINGS,
        };

        let mut dm = DEVMODEW {
            dmSize: std::mem::size_of::<DEVMODEW>() as u16,
            ..Default::default()
        };
        if !unsafe { EnumDisplaySettingsW(PCWSTR::null(), ENUM_CURRENT_SETTINGS, &mut dm) }.as_bool() {
            return Err("Could not query current Windows display settings.".into());
        }
        dm.dmPelsWidth = width;
        dm.dmPelsHeight = height;
        dm.dmFields = DM_PELSWIDTH | DM_PELSHEIGHT;

        let res = unsafe { ChangeDisplaySettingsW(Some(&dm), CDS_TYPE(0)) };
        if res != DISP_CHANGE_SUCCESSFUL {
            return Err(format!(
                "Windows refused {width}x{height} (code {}). Make sure DSR (NVIDIA) or VSR (AMD) is enabled first.",
                res.0
            ));
        }
        Ok(get_portwatch_status_blocking())
    }
    #[cfg(not(windows))]
    {
        Err("Display resolution switching is only supported on Windows.".into())
    }
}

#[tauri::command]
pub async fn download_presentmon() -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(download_presentmon_sync)
        .await
        .map_err(|e| e.to_string())?
}

fn download_presentmon_sync() -> Result<String, String> {
    let client = reqwest::blocking::Client::builder()
        .user_agent("DarlingLucia-Launcher/2.2.0")
        .timeout(std::time::Duration::from_secs(60))
        .build()
        .map_err(|e| e.to_string())?;

    let rel: serde_json::Value = client
        .get("https://api.github.com/repos/GameTechDev/PresentMon/releases/latest")
        .send()
        .map_err(|e| format!("Network error: {e}"))?
        .json()
        .map_err(|e| e.to_string())?;

    let url = rel["assets"]
        .as_array()
        .and_then(|arr| {
            arr.iter().find_map(|a| {
                let name = a["name"].as_str().unwrap_or("");
                if name.ends_with("-x64.exe") && name.starts_with("PresentMon-") {
                    a["browser_download_url"].as_str().map(str::to_string)
                } else {
                    None
                }
            })
        })
        .ok_or_else(|| "Could not find PresentMon x64 executable on GitHub Releases.".to_string())?;

    if !url.starts_with("https://github.com/GameTechDev/PresentMon/") {
        return Err("Security check: blocked untrusted PresentMon download URL.".into());
    }
    let out = presentmon_exe_path();
    if let Some(p) = out.parent() {
        fs::create_dir_all(p).map_err(|e| e.to_string())?;
    }
    let mut resp = client.get(&url).send().map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("PresentMon download returned HTTP {}", resp.status()));
    }
    let mut f = fs::File::create(&out).map_err(|e| e.to_string())?;
    resp.copy_to(&mut f).map_err(|e| e.to_string())?;
    Ok(out.to_string_lossy().to_string())
}

#[tauri::command]
pub async fn start_presentmon_capture(duration_secs: u32) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || start_presentmon_capture_sync(duration_secs))
        .await
        .map_err(|e| e.to_string())?
}

fn start_presentmon_capture_sync(duration_secs: u32) -> Result<String, String> {
    let exe = presentmon_exe_path();
    if !exe.is_file() {
        return Err("PresentMon is not installed yet. Click Install PresentMon first.".into());
    }
    let dur = duration_secs.clamp(60, 600);
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let out_csv = captures_dir_path().join(format!("portwatch-victory-{dur}s-{stamp}.csv"));

    #[cfg(windows)]
    {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::{GetLastError, ERROR_CANCELLED};
        use windows::Win32::UI::Shell::{ShellExecuteExW, SHELLEXECUTEINFOW};
        use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;

        // PresentMon uses Windows ETW which requires elevation on standard accounts.
        let params_str = format!(
            "--process_name victory.exe --output_file \"{}\" --timed {} --terminate_after_timed --stop_existing_session --no_console_stats",
            out_csv.display(),
            dur
        );
        let verb: Vec<u16> = OsStr::new("runas").encode_wide().chain(Some(0)).collect();
        let file: Vec<u16> = exe.as_os_str().encode_wide().chain(Some(0)).collect();
        let params: Vec<u16> = OsStr::new(&params_str)
            .encode_wide()
            .chain(Some(0))
            .collect();

        let mut sei = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            lpVerb: PCWSTR(verb.as_ptr()),
            lpFile: PCWSTR(file.as_ptr()),
            lpParameters: PCWSTR(params.as_ptr()),
            nShow: SW_HIDE.0,
            ..Default::default()
        };
        if unsafe { ShellExecuteExW(&mut sei) }.is_err() {
            let err = unsafe { GetLastError() };
            if err == ERROR_CANCELLED {
                return Err("PresentMon ETW capture cancelled (Admin approval required).".into());
            }
            return Err(format!("Failed to start PresentMon (error {}).", err.0));
        }
    }

    Ok(out_csv.to_string_lossy().to_string())
}

#[tauri::command]
pub fn stop_presentmon_capture() -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut cmd = Command::new("taskkill");
        cmd.args(["/IM", "PresentMon.exe", "/F"]);
        cmd.creation_flags(0x0800_0000);
        let _ = cmd.status();
    }
    Ok(())
}

/// Runs off the window's thread: it reads the disk.
#[tauri::command]
pub async fn validate_frametime_log(path: String) -> CaptureValidation {
    tauri::async_runtime::spawn_blocking(move || validate_frametime_log_blocking(path))
        .await
        .expect("validate_frametime_log task")
}

fn validate_frametime_log_blocking(path: String) -> CaptureValidation {
    let p = Path::new(&path);
    let file_name = p
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("unknown")
        .to_string();
    let lower = file_name.to_ascii_lowercase();

    if lower.ends_with(".txt") || lower.contains("benchmark.txt") {
        return CaptureValidation {
            valid: false,
            file_name,
            frames: 0,
            duration_secs: 0.0,
            message: "Rejected: MSI Afterburner Benchmark.txt only has totals, not per-frame timestamps.".into(),
        };
    }

    let Ok(raw) = fs::read_to_string(p) else {
        return CaptureValidation {
            valid: false,
            file_name,
            frames: 0,
            duration_secs: 0.0,
            message: "File not found or still being written.".into(),
        };
    };

    if lower.ends_with(".json") {
        // CapFrameX JSON check
        let has_runs = raw.contains("MsBetweenPresents") || raw.contains("Runs");
        return CaptureValidation {
            valid: has_runs,
            file_name,
            frames: 0,
            duration_secs: if has_runs { 60.0 } else { 0.0 },
            message: if has_runs {
                "Valid CapFrameX per-frame JSON capture.".into()
            } else {
                "Invalid JSON: missing per-frame present data.".into()
            },
        };
    }

    // PresentMon / OCAT CSV validation
    let mut lines = raw.lines();
    let header = lines.next().unwrap_or("");
    let cols: Vec<&str> = header.split(',').map(|s| s.trim()).collect();
    let time_idx = cols
        .iter()
        .position(|c| c.eq_ignore_ascii_case("TimeInSeconds") || c.eq_ignore_ascii_case("CPUStartTime"));
    let ms_idx = cols
        .iter()
        .position(|c| c.eq_ignore_ascii_case("MsBetweenPresents") || c.eq_ignore_ascii_case("FrameTime"));

    if ms_idx.is_none() {
        return CaptureValidation {
            valid: false,
            file_name,
            frames: 0,
            duration_secs: 0.0,
            message: "Not a valid PresentMon/OCAT CSV (missing MsBetweenPresents column).".into(),
        };
    }

    let mut frames = 0usize;
    let mut first_t: Option<f64> = None;
    let mut last_t: Option<f64> = None;
    let mut sum_ms = 0.0f64;

    for row in lines {
        if row.trim().is_empty() {
            continue;
        }
        let parts: Vec<&str> = row.split(',').collect();
        if let Some(ti) = time_idx {
            if let Some(v) = parts.get(ti).and_then(|s| s.trim().parse::<f64>().ok()) {
                if first_t.is_none() {
                    first_t = Some(v);
                }
                last_t = Some(v);
            }
        }
        if let Some(mi) = ms_idx {
            if let Some(ms) = parts.get(mi).and_then(|s| s.trim().parse::<f64>().ok()) {
                sum_ms += ms;
                frames += 1;
            }
        }
    }

    let duration = match (first_t, last_t) {
        (Some(a), Some(b)) if b > a => b - a,
        _ => sum_ms / 1000.0,
    };

    let valid = duration >= 60.0 && frames >= 300;
    CaptureValidation {
        valid,
        file_name,
        frames,
        duration_secs: (duration * 10.0).round() / 10.0,
        message: if valid {
            format!("Valid PortWatch log: {frames} frames over {:.1}s.", duration)
        } else {
            format!(
                "Too short ({:.1}s, {frames} frames). PortWatch requires >= 60.0 seconds.",
                duration
            )
        },
    }
}
