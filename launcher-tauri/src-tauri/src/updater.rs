use crate::config::data_root;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Instant;
use tauri::{AppHandle, Emitter};

// The progress UI and cancel command address one download at a time.
// Reserve it before waiting for headers and keep cancellation latched until
// the worker exits. Publication is the point after which cancel is too late.
const IDLE: u8 = 0;
const ACTIVE: u8 = 1;
const CANCELLED: u8 = 2;
const PUBLISHING: u8 = 3;
static DOWNLOAD: AtomicU8 = AtomicU8::new(IDLE);

struct Download<'a>(&'a AtomicU8);

impl Drop for Download<'_> {
    fn drop(&mut self) {
        self.0.store(IDLE, Ordering::Release);
    }
}

impl<'a> Download<'a> {
    fn begin(state: &'a AtomicU8) -> Result<Self, String> {
        state.compare_exchange(IDLE, ACTIVE, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| "A download is already running.".to_owned())?;
        Ok(Self(state))
    }

    fn check(&self) -> Result<(), String> {
        if self.0.load(Ordering::Acquire) == CANCELLED {
            return Err("Download cancelled.".into());
        }
        Ok(())
    }

    fn install(
        &self,
        dest: &Path,
        write: impl FnOnce(&mut fs::File) -> Result<(), String>,
        verify: impl FnOnce(&Path) -> Result<(), String>,
        launch: impl FnOnce(&Path) -> Result<(), String>,
    ) -> Result<(), String> {
        self.publish(dest, write, verify)?;
        launch(dest)
    }

    fn publish(
        &self,
        dest: &Path,
        write: impl FnOnce(&mut fs::File) -> Result<(), String>,
        verify: impl FnOnce(&Path) -> Result<(), String>,
    ) -> Result<(), String> {
        self.check()?;
        let tmp = dest.with_extension(format!("exe.{}.part", std::process::id()));
        let mut file = fs::File::create_new(&tmp).map_err(|e| e.to_string())?;
        let written = write(&mut file).and_then(|()| file.sync_all().map_err(|e| e.to_string()));
        drop(file);
        let result = written.and_then(|()| {
            self.check()?;
            verify(&tmp)?;
            self.0.compare_exchange(ACTIVE, PUBLISHING, Ordering::AcqRel, Ordering::Acquire)
                .map_err(|_| "Download cancelled.".to_owned())?;
            fs::rename(&tmp, dest).map_err(|e| e.to_string())
        });
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result
    }
}

const USER_AGENT: &str = concat!("DarlingLucia-Launcher/", env!("CARGO_PKG_VERSION"));

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseInfo {
    pub tag: String,
    pub name: String,
    pub published_at: String,
    pub prerelease: bool,
    pub body: String,
    pub html_url: String,
    pub installer_url: Option<String>,
    pub exe_url: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledBuild {
    pub tag: String,
    pub exe_path: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadProgressPayload {
    pub tag: String,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub downloaded_mb: f64,
    pub total_mb: f64,
    pub speed_mbps: f64,
    pub percent: u8,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadResult {
    pub kind: String,
    pub path: String,
    pub message: String,
}

/// Runs off the window's thread: it reads the disk.
#[tauri::command]
pub async fn list_installed_builds() -> Vec<InstalledBuild> {
    tauri::async_runtime::spawn_blocking(list_installed_builds_blocking)
        .await
        .expect("list_installed_builds task")
}

fn list_installed_builds_blocking() -> Vec<InstalledBuild> {
    let builds_dir = data_root().join("builds");
    let mut list = Vec::new();
    if let Ok(entries) = fs::read_dir(&builds_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if !p.is_dir() {
                continue;
            }
            let exe = p.join("bin").join("DarlingLucia.exe");
            if exe.is_file() {
                list.push(InstalledBuild {
                    tag: entry.file_name().to_string_lossy().to_string(),
                    exe_path: exe.to_string_lossy().to_string(),
                });
            }
        }
    }
    list.sort_by(|a, b| b.tag.cmp(&a.tag));
    list
}

#[tauri::command]
pub async fn fetch_github_releases() -> Result<Vec<ReleaseInfo>, String> {
    tauri::async_runtime::spawn_blocking(fetch_github_releases_sync)
        .await
        .map_err(|e| e.to_string())?
}

fn fetch_github_releases_sync() -> Result<Vec<ReleaseInfo>, String> {
    let client = reqwest::blocking::Client::builder()
        .user_agent(USER_AGENT)
        .timeout(std::time::Duration::from_secs(12))
        .build()
        .map_err(|e| e.to_string())?;

    let resp = client
        .get("https://api.github.com/repos/Praisser/DarlingLucia/releases?per_page=8")
        .send()
        .map_err(|e| format!("Network error: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("GitHub API returned HTTP {}", resp.status()));
    }

    let raw: Vec<serde_json::Value> = resp.json().map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for item in raw {
        let tag = item["tag_name"].as_str().unwrap_or("").to_string();
        if tag.is_empty() {
            continue;
        }
        let assets = item["assets"].as_array();
        let installer_url = assets.and_then(|arr| {
            arr.iter().find_map(|a| {
                let name = a["name"].as_str().unwrap_or("");
                if name.ends_with("-Setup.exe") {
                    a["browser_download_url"].as_str().map(str::to_string)
                } else {
                    None
                }
            })
        });
        let exe_url = assets.and_then(|arr| {
            arr.iter().find_map(|a| {
                let name = a["name"].as_str().unwrap_or("");
                if name.eq_ignore_ascii_case("DarlingLucia.exe") {
                    a["browser_download_url"].as_str().map(str::to_string)
                } else {
                    None
                }
            })
        });
        if installer_url.is_none() && exe_url.is_none() {
            continue;
        }
        out.push(ReleaseInfo {
            tag,
            name: item["name"].as_str().unwrap_or("").to_string(),
            published_at: item["published_at"]
                .as_str()
                .unwrap_or("")
                .chars()
                .take(10)
                .collect(),
            prerelease: item["prerelease"].as_bool().unwrap_or(false),
            body: item["body"].as_str().unwrap_or("").to_string(),
            html_url: item["html_url"].as_str().unwrap_or("").to_string(),
            installer_url,
            exe_url,
        });
    }
    Ok(out)
}

#[tauri::command]
pub async fn download_release(
    app: AppHandle,
    tag: String,
    url: String,
    kind: String,
    current_runtime: Option<String>,
) -> Result<DownloadResult, String> {
    if kind == "installer" {
        refuse_setup_when_portable(&tag)?;
    }
    let job = Download::begin(&DOWNLOAD)?;
    tauri::async_runtime::spawn_blocking(move || {
        download_release_sync(&job, &app, tag, url, kind, current_runtime)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn copy_dir_recursive(src: &Path, dst: &Path) {
    if !src.is_dir() {
        return;
    }
    let _ = fs::create_dir_all(dst);
    if let Ok(entries) = fs::read_dir(src) {
        for entry in entries.flatten() {
            let sp = entry.path();
            let dp = dst.join(entry.file_name());
            if sp.is_dir() {
                copy_dir_recursive(&sp, &dp);
            } else {
                let _ = fs::copy(&sp, &dp);
            }
        }
    }
}

fn stream_to_file(
    job: &Download<'_>,
    app: &AppHandle,
    tag: &str,
    mut resp: reqwest::blocking::Response,
    f: &mut fs::File,
) -> Result<(), String> {
    let total = resp.content_length().unwrap_or(0);
    let mut buf = [0u8; 65536];
    let mut downloaded = 0u64;
    let mut last_pct = 255u8;
    let start = Instant::now();
    let mut last_emit = start;

    loop {
        job.check()?;
        let n = resp.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        f.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        downloaded += n as u64;
        let pct = downloaded
            .saturating_mul(100)
            .checked_div(total)
            .unwrap_or(0)
            .min(100) as u8;
        let now = Instant::now();
        let should_emit = pct != last_pct
            || downloaded == total
            || now.duration_since(last_emit).as_millis() >= 250;
        if should_emit {
            last_pct = pct;
            last_emit = now;
            let elapsed = now.duration_since(start).as_secs_f64().max(0.05);
            let mb = 1024.0 * 1024.0;
            let downloaded_mb = downloaded as f64 / mb;
            let total_mb = total as f64 / mb;
            let speed_mbps = downloaded_mb / elapsed;
            let _ = app.emit(
                "download-progress",
                DownloadProgressPayload {
                    tag: tag.to_string(),
                    downloaded_bytes: downloaded,
                    total_bytes: total,
                    downloaded_mb,
                    total_mb,
                    speed_mbps,
                    percent: pct,
                },
            );
        }
    }
    f.flush().map_err(|e| e.to_string())?;
    Ok(())
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let mut f = fs::File::open(path).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

fn safe_tag_name(tag: &str) -> String {
    tag.chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '-' || *c == '_')
        .collect()
}

#[tauri::command]
pub fn cancel_download() {
    cancel(&DOWNLOAD);
}

fn cancel(state: &AtomicU8) {
    let _ = state.compare_exchange(ACTIVE, CANCELLED, Ordering::AcqRel, Ordering::Acquire);
}

/// Runs off the window's thread: it reads the disk.
#[tauri::command]
pub async fn check_shaders_warm() -> bool {
    tauri::async_runtime::spawn_blocking(check_shaders_warm_blocking)
        .await
        .expect("check_shaders_warm task")
}

fn check_shaders_warm_blocking() -> bool {
    let cache = crate::config::current_cache_dir();
    let pipes = cache.join("pipelines");
    if pipes.is_dir() {
        if let Ok(entries) = fs::read_dir(&pipes) {
            let mut count = 0usize;
            for e in entries.flatten() {
                if e.path().is_file() {
                    count += 1;
                    if count >= 4 {
                        return true;
                    }
                }
            }
        }
    }
    for name in ["warm-manifest.json", "warm.bin", "pipelines.cache"] {
        if cache.join(name).is_file() {
            return true;
        }
    }
    false
}

#[tauri::command]
pub async fn sha256_runtime(path: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let p = PathBuf::from(&path);
        if !p.is_file() {
            return Err("Runtime executable not found.".into());
        }
        sha256_file(&p)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Runs off the window's thread: it reads the disk.
#[tauri::command]
pub async fn delete_cached_build(tag: String, active_exe: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || delete_cached_build_blocking(tag, active_exe))
        .await
        .map_err(|e| e.to_string())?
}

fn delete_cached_build_blocking(tag: String, active_exe: String) -> Result<String, String> {
    let safe_tag = safe_tag_name(&tag);
    if safe_tag.is_empty() {
        return Err("Invalid build tag.".into());
    }
    let dir = data_root().join("builds").join(&safe_tag);
    if !dir.is_dir() {
        return Err(format!("Cached build '{safe_tag}' not found."));
    }
    let active_lower = active_exe.to_ascii_lowercase();
    let dir_lower = dir.to_string_lossy().to_ascii_lowercase();
    if !active_lower.is_empty() && active_lower.starts_with(&dir_lower) {
        return Err("Cannot delete the currently active build.".into());
    }
    fs::remove_dir_all(&dir).map_err(|e| format!("Failed to delete build '{safe_tag}': {e}"))?;
    Ok(format!("Deleted cached build {safe_tag}."))
}

#[tauri::command]
pub async fn verify_or_cache_sha256(tag: String, exe_path: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || verify_or_cache_sha256_sync(&tag, &exe_path))
        .await
        .map_err(|e| e.to_string())?
}

fn verify_or_cache_sha256_sync(tag: &str, exe_path: &str) -> Result<String, String> {
    let p = PathBuf::from(exe_path);
    if !p.is_file() {
        return Err("Runtime executable not found.".into());
    }
    let actual = sha256_file(&p)?;
    let safe_tag = safe_tag_name(tag);
    if safe_tag.is_empty() {
        return Ok(actual);
    }
    let cache_dir = data_root().join("checksums");
    let cached_sums = cache_dir.join(format!("{safe_tag}-SHA256SUMS.txt"));
    let legacy_dir = data_root().join("builds").join(&safe_tag);
    let legacy_sums = legacy_dir.join("SHA256SUMS.txt");

    // Migrate legacy builds/<tag>/SHA256SUMS.txt out of builds/ so empty-looking
    // build folders don't confuse users when running the bundled installer build.
    if !cached_sums.is_file() && legacy_sums.is_file() {
        if let Ok(text) = fs::read_to_string(&legacy_sums) {
            let _ = fs::create_dir_all(&cache_dir);
            let _ = fs::write(&cached_sums, &text);
            let _ = fs::remove_file(&legacy_sums);
            let _ = fs::remove_dir(&legacy_dir);
        }
    }

    let expected = if let Ok(text) = fs::read_to_string(&cached_sums) {
        parse_expected_sha(&text, "DarlingLucia.exe")
    } else if let Ok(client) = reqwest::blocking::Client::builder()
        .user_agent(USER_AGENT)
        .timeout(std::time::Duration::from_secs(6))
        .build()
    {
        let sums_url = format!(
            "https://github.com/Praisser/DarlingLucia/releases/download/{tag}/SHA256SUMS.txt"
        );
        if let Ok(resp) = client.get(&sums_url).send() {
            if resp.status().is_success() {
                if let Ok(text) = resp.text() {
                    let _ = fs::create_dir_all(&cache_dir);
                    let _ = fs::write(&cached_sums, &text);
                    parse_expected_sha(&text, "DarlingLucia.exe")
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };

    if let Some(exp) = expected {
        if actual != exp {
            return Err(format!(
                "SHA-256 mismatch for {tag}: expected {exp}, got {actual}"
            ));
        }
    }
    Ok(actual)
}

fn parse_expected_sha(text: &str, asset_name: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let mut parts = line.split_whitespace();
        let hash = parts.next()?;
        let name = parts.next()?;
        if name.eq_ignore_ascii_case(asset_name) && hash.len() == 64 {
            Some(hash.to_ascii_lowercase())
        } else {
            None
        }
    })
}

/// Setup would install a portable copy: shortcuts, uninstall entry and all.
fn refuse_setup_when_portable(tag: &str) -> Result<(), String> {
    if crate::config::portable_home().is_none() {
        return Ok(());
    }
    if is_clean_tag(tag) {
        let _ = crate::preflight::open_external_url(format!("https://github.com/Praisser/DarlingLucia/releases/tag/{tag}"));
    }
    Err("Portable copy: download the new ZIP and extract it over this folder. Your Data folder is kept.".into())
}

#[tauri::command]
pub async fn self_update_launcher(
    app: AppHandle,
    tag: String,
    url: String,
) -> Result<String, String> {
    refuse_setup_when_portable(&tag)?;
    let job = Download::begin(&DOWNLOAD)?;
    tauri::async_runtime::spawn_blocking(move || self_update_launcher_sync(&job, &app, &tag, &url))
        .await
        .map_err(|e| e.to_string())?
}

fn self_update_launcher_sync(job: &Download<'_>, app: &AppHandle, tag: &str, url: &str) -> Result<String, String> {
    if !is_trusted_release_url(url, tag) {
        return Err("Security check: blocked untrusted updater URL.".into());
    }
    let client = reqwest::blocking::Client::builder()
        .user_agent(USER_AGENT)
        .timeout(std::time::Duration::from_secs(240))
        .build()
        .map_err(|e| e.to_string())?;
    let resp = client
        .get(url)
        .send()
        .map_err(|e| format!("Updater download failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Updater download returned HTTP {}", resp.status()));
    }
    let safe_tag = safe_tag_name(tag);
    let fname = format!("DarlingLucia-{safe_tag}-Setup.exe");
    let temp_dir = std::env::temp_dir();
    let setup_path = temp_dir.join(&fname);
    job.publish(
        &setup_path,
        |file| stream_to_file(job, app, tag, resp, file),
        |tmp| verify_sha256_published(&client, tag, &fname, tmp),
    )?;

    let pid = std::process::id();
    let current_exe = std::env::current_exe()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();
    let install_dir = Path::new(&current_exe)
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();
    let install_dir_clean = install_dir.trim_end_matches('\\').replace('\'', "''");
    let nsis_args = if install_dir_clean.is_empty() {
        "/S".to_string()
    } else {
        // NSIS requires /D=path to be the last argument and unquoted (even with spaces).
        format!("/S /D={install_dir_clean}")
    };
    let victory_link = if install_dir.is_empty() {
        String::new()
    } else {
        Path::new(&install_dir)
            .join("bin")
            .join("victory.exe")
            .to_string_lossy()
            .replace('\'', "''")
    };
    let remove_stale_link = if victory_link.is_empty() {
        String::new()
    } else {
        format!("if (Test-Path '{victory_link}') {{ Remove-Item -Force '{victory_link}' -ErrorAction SilentlyContinue }}; ")
    };
    let script = format!(
        "Wait-Process -Id {pid} -ErrorAction SilentlyContinue; Start-Sleep -Milliseconds 1200; {remove_stale_link}$p = Start-Process -FilePath '{setup}' -ArgumentList '{args}' -Wait -PassThru; if ($p.ExitCode -eq 0 -and (Test-Path '{exe}')) {{ Start-Process -FilePath '{exe}' }} elseif ($p.ExitCode -ne 0) {{ Start-Process -FilePath '{setup}' }}",
        pid = pid,
        remove_stale_link = remove_stale_link,
        setup = setup_path.display().to_string().replace('\'', "''"),
        args = nsis_args,
        exe = current_exe.replace('\'', "''"),
    );
    let _ = Command::new("powershell")
        .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &script])
        .spawn()
        .map_err(|e| format!("Failed to spawn updater helper: {e}"))?;

    app.exit(0);
    Ok(format!("Updating to {tag}..."))
}

const RELEASE_DOWNLOADS: &str = "https://github.com/Praisser/DarlingLucia/releases/download/";

/// Only files attached to this repository's own releases, for the given tag:
/// `https://github.com/Praisser/DarlingLucia/releases/download/<tag>/<file>`.
fn is_trusted_release_url(url: &str, tag: &str) -> bool {
    if !is_clean_tag(tag) {
        return false;
    }
    let Some(rest) = url.strip_prefix(RELEASE_DOWNLOADS) else {
        return false;
    };
    let Some((url_tag, file)) = rest.split_once('/') else {
        return false;
    };
    url_tag == tag
        && !file.is_empty()
        && !file.starts_with('.')
        && file
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

/// A tag made only of the characters release tags use (no `/`, `..` or `?`).
fn is_clean_tag(tag: &str) -> bool {
    !tag.is_empty() && !tag.starts_with('.') && safe_tag_name(tag) == tag
}

/// Check a downloaded file against the release's `SHA256SUMS.txt`. Fails
/// closed: if the list cannot be read or does not name the file, the file is
/// deleted and nothing is run.
fn verify_sha256_published(
    client: &reqwest::blocking::Client,
    tag: &str,
    asset_name: &str,
    file_path: &Path,
) -> Result<(), String> {
    let refuse = |why: String| -> Result<(), String> {
        let _ = fs::remove_file(file_path);
        Err(format!(
            "Security check failed: {why}. The download was deleted."
        ))
    };
    if !is_clean_tag(tag) {
        return refuse(format!("unexpected release tag {tag:?}"));
    }
    let sums_url = format!("{RELEASE_DOWNLOADS}{tag}/SHA256SUMS.txt");
    let text = match client.get(&sums_url).send() {
        Ok(resp) if resp.status().is_success() => match resp.text() {
            Ok(text) => text,
            Err(e) => return refuse(format!("could not read SHA256SUMS.txt for {tag} ({e})")),
        },
        Ok(resp) => {
            return refuse(format!(
                "SHA256SUMS.txt for {tag} returned HTTP {}",
                resp.status()
            ));
        }
        Err(e) => return refuse(format!("could not fetch SHA256SUMS.txt for {tag} ({e})")),
    };
    let Some(expected_hash) = parse_expected_sha(&text, asset_name) else {
        return refuse(format!(
            "{asset_name} is not listed in SHA256SUMS.txt for {tag}"
        ));
    };
    let actual = sha256_file(file_path)?;
    if actual != expected_hash {
        return refuse(format!(
            "SHA-256 mismatch for {asset_name} (expected {expected_hash}, got {actual})"
        ));
    }
    Ok(())
}

fn download_release_sync(
    job: &Download<'_>,
    app: &AppHandle,
    tag: String,
    url: String,
    kind: String,
    current_runtime: Option<String>,
) -> Result<DownloadResult, String> {
    if !is_trusted_release_url(&url, &tag) {
        return Err("Security check: blocked untrusted download URL.".into());
    }
    let client = reqwest::blocking::Client::builder()
        .user_agent(USER_AGENT)
        .timeout(std::time::Duration::from_secs(240))
        .build()
        .map_err(|e| e.to_string())?;

    let resp = client
        .get(&url)
        .send()
        .map_err(|e| format!("Download failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Download returned HTTP {}", resp.status()));
    }

    let safe_tag = safe_tag_name(&tag);

    if kind == "installer" {
        let dl_dir = data_root().join("Downloads");
        fs::create_dir_all(&dl_dir).map_err(|e| e.to_string())?;
        let fname = format!("DarlingLucia-{safe_tag}-Setup.exe");
        let out_path = dl_dir.join(&fname);
        job.install(
            &out_path,
            |file| stream_to_file(job, app, &tag, resp, file),
            |tmp| verify_sha256_published(&client, &tag, &fname, tmp),
            |path| Command::new(path).spawn().map(|_| ()).map_err(|e| format!("Could not start installer: {e}")),
        )?;
        return Ok(DownloadResult {
            kind,
            path: out_path.to_string_lossy().to_string(),
            message: format!("Verified SHA-256 and started installer for {tag}."),
        });
    }

    let bin_dir = data_root().join("builds").join(&safe_tag).join("bin");
    fs::create_dir_all(&bin_dir).map_err(|e| e.to_string())?;
    let exe_path = bin_dir.join("DarlingLucia.exe");
    job.publish(
        &exe_path,
        |file| stream_to_file(job, app, &tag, resp, file),
        |tmp| verify_sha256_published(&client, &tag, "DarlingLucia.exe", tmp),
    )?;

    if let Some(cur) = current_runtime {
        if let Some(cur_bin) = PathBuf::from(cur).parent() {
            let src_d3d12 = cur_bin.join("D3D12");
            let dst_d3d12 = bin_dir.join("D3D12");
            if src_d3d12.is_dir() && !dst_d3d12.join("D3D12Core.dll").is_file() {
                copy_dir_recursive(&src_d3d12, &dst_d3d12);
            }
        }
    }

    Ok(DownloadResult {
        kind: "exe".into(),
        path: exe_path.to_string_lossy().to_string(),
        message: format!("Verified and downloaded {tag} into builds/{safe_tag}."),
    })
}

#[test]
fn installer_lifecycle_offline_cancelled_failed_and_retried() {
    let state = AtomicU8::new(IDLE);
    let dir = std::env::temp_dir().join(format!("installer-lifecycle-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let path = dir.join("simulated-setup");
    let mut starts = 0;
    for case in ["offline", "cancel", "verification", "spawn", "success"] {
        let job = Download::begin(&state).unwrap();
        let result = job.install(&path, |file| {
            if case == "offline" { return Err("offline".into()); }
            file.write_all(b"fixture").map_err(|e| e.to_string())?;
            if case == "cancel" { cancel(&state); }
            Ok(())
        }, |temp| {
            assert_eq!(fs::read(temp).unwrap(), b"fixture");
            if case == "verification" { Err("verification".into()) } else { Ok(()) }
        }, |verified| {
            assert_eq!(state.load(Ordering::Acquire), PUBLISHING);
            assert_eq!(fs::read(verified).unwrap(), b"fixture");
            starts += 1;
            if case == "spawn" { Err("spawn".into()) } else { Ok(()) }
        });
        assert_eq!(result.is_ok(), case == "success");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), usize::from(matches!(case, "spawn" | "success")));
        drop(job);
        assert_eq!(state.load(Ordering::Acquire), IDLE);
    }
    assert_eq!(starts, 2);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn download_only_publishes_a_complete_verified_file() {
    let state = AtomicU8::new(IDLE);
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("update-test-{}-{stamp}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let dest = dir.join("runtime.exe");
    fs::write(&dest, b"previous").unwrap();
    let write = |file: &mut fs::File| file.write_all(b"new").map_err(|e| e.to_string());
    {
        let job = Download::begin(&state).unwrap();
        assert!(Download::begin(&state).is_err());
        state.store(CANCELLED, Ordering::Release);
        assert!(job.publish(&dest, |_| panic!("cancel before headers"), |_| Ok(())).is_err());
    }
    {
        let job = Download::begin(&state).unwrap();
        assert!(job.publish(&dest, |file| {
            write(file)?;
            Err("timed out".into())
        }, |_| panic!("incomplete transfer")).is_err());
        assert!(job.publish(&dest, write, |_| Err("mismatch".into())).is_err());
        assert!(job.publish(&dest, write, |_| {
            state.store(CANCELLED, Ordering::Release);
            Ok(())
        }).is_err());
    }
    assert_eq!(fs::read(&dest).unwrap(), b"previous");
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
    Download::begin(&state).unwrap().publish(&dest, write, |path| {
        assert_eq!(fs::read(path).unwrap(), b"new");
        Ok(())
    }).unwrap();
    assert_eq!(fs::read(&dest).unwrap(), b"new");
    fs::remove_file(dest).unwrap();
    fs::remove_dir(dir).unwrap();
}

#[cfg(test)]
mod trust_tests {
    use super::{is_clean_tag, is_trusted_release_url};

    #[test]
    fn only_this_repos_release_files_for_the_named_tag() {
        let ok = "https://github.com/Praisser/DarlingLucia/releases/download/v2.4.3/DarlingLucia-v2.4.3-Setup.exe";
        assert!(is_trusted_release_url(ok, "v2.4.3"));
        assert!(!is_trusted_release_url(ok, "v2.4.2"));
        for bad in [
            "https://objects.githubusercontent.com/anything/Setup.exe",
            "https://release-assets.githubusercontent.com/x/Setup.exe",
            "https://github.com/Praisser/DarlingLucia/../Other/releases/download/v2.4.3/a.exe",
            "https://github.com/Other/DarlingLucia/releases/download/v2.4.3/a.exe",
            "https://github.com/Praisser/DarlingLucia/releases/download/v2.4.3/",
            "https://github.com/Praisser/DarlingLucia/releases/download/v2.4.3/sub/a.exe",
            "https://github.com/Praisser/DarlingLucia/releases/download/v2.4.3/a.exe?x=1",
            "http://github.com/Praisser/DarlingLucia/releases/download/v2.4.3/a.exe",
        ] {
            assert!(!is_trusted_release_url(bad, "v2.4.3"), "{bad}");
        }
        assert!(!is_clean_tag("../v2"));
        assert!(!is_clean_tag("v2/x"));
        assert!(!is_clean_tag(""));
        assert!(is_clean_tag("v2.4.3"));
    }
}

#[cfg(test)]
#[path = "../../../apps/larp/src/version.rs"]
mod runtime_version;

#[test]
fn launcher_and_runtime_versions_agree() {
    let version = runtime_version::DL_VERSION;
    assert_eq!(env!("CARGO_PKG_VERSION"), version);
    for manifest in [include_str!("../../package.json"), include_str!("../tauri.conf.json")] {
        let manifest: serde_json::Value = serde_json::from_str(manifest).unwrap();
        assert_eq!(manifest["version"], version);
    }
}
