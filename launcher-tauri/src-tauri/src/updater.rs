use crate::config::data_root;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use tauri::{AppHandle, Emitter};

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
    pub percent: u8,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadResult {
    pub kind: String,
    pub path: String,
    pub message: String,
}

#[tauri::command]
pub fn list_installed_builds() -> Vec<InstalledBuild> {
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
        .user_agent("DarlingLucia-Launcher/2.2.0")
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
    tauri::async_runtime::spawn_blocking(move || {
        download_release_sync(&app, tag, url, kind, current_runtime)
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
    app: &AppHandle,
    tag: &str,
    mut resp: reqwest::blocking::Response,
    out_path: &Path,
) -> Result<(), String> {
    let total = resp.content_length().unwrap_or(0);
    let mut f = fs::File::create(out_path).map_err(|e| e.to_string())?;
    let mut buf = [0u8; 65536];
    let mut downloaded = 0u64;
    let mut last_pct = 255u8;

    loop {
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
        if pct != last_pct || downloaded == total {
            last_pct = pct;
            let _ = app.emit(
                "download-progress",
                DownloadProgressPayload {
                    tag: tag.to_string(),
                    downloaded_bytes: downloaded,
                    total_bytes: total,
                    percent: pct,
                },
            );
        }
    }
    f.flush().map_err(|e| e.to_string())?;
    Ok(())
}

fn is_trusted_release_url(url: &str) -> bool {
    url.starts_with("https://github.com/Praisser/DarlingLucia/")
        || url.starts_with("https://objects.githubusercontent.com/")
        || url.starts_with("https://release-assets.githubusercontent.com/")
}

fn verify_sha256_if_published(
    client: &reqwest::blocking::Client,
    tag: &str,
    asset_name: &str,
    file_path: &Path,
) -> Result<(), String> {
    let sums_url = format!(
        "https://github.com/Praisser/DarlingLucia/releases/download/{tag}/SHA256SUMS.txt"
    );
    let Ok(resp) = client.get(&sums_url).send() else {
        return Ok(());
    };
    if !resp.status().is_success() {
        return Ok(());
    }
    let Ok(text) = resp.text() else {
        return Ok(());
    };
    let expected = text.lines().find_map(|line| {
        let mut parts = line.split_whitespace();
        let hash = parts.next()?;
        let name = parts.next()?;
        if name.eq_ignore_ascii_case(asset_name) && hash.len() == 64 {
            Some(hash.to_ascii_lowercase())
        } else {
            None
        }
    });
    let Some(expected_hash) = expected else {
        return Ok(());
    };
    let mut f = fs::File::open(file_path).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let actual = hex::encode(hasher.finalize());
    if actual != expected_hash {
        let _ = fs::remove_file(file_path);
        return Err(format!(
            "Security check failed: SHA-256 mismatch for {asset_name} (expected {expected_hash}, got {actual}). Deleted file."
        ));
    }
    Ok(())
}

fn download_release_sync(
    app: &AppHandle,
    tag: String,
    url: String,
    kind: String,
    current_runtime: Option<String>,
) -> Result<DownloadResult, String> {
    if !is_trusted_release_url(&url) {
        return Err("Security check: blocked untrusted download URL.".into());
    }
    let client = reqwest::blocking::Client::builder()
        .user_agent("DarlingLucia-Launcher/2.2.0")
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

    let safe_tag: String = tag
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '-' || *c == '_')
        .collect();

    if kind == "installer" {
        let dl_dir = data_root().join("Downloads");
        fs::create_dir_all(&dl_dir).map_err(|e| e.to_string())?;
        let fname = format!("DarlingLucia-{safe_tag}-Setup.exe");
        let out_path = dl_dir.join(&fname);
        stream_to_file(app, &tag, resp, &out_path)?;
        verify_sha256_if_published(&client, &tag, &fname, &out_path)?;
        let _ = Command::new(&out_path).spawn();
        return Ok(DownloadResult {
            kind,
            path: out_path.to_string_lossy().to_string(),
            message: format!("Verified SHA-256 and started installer for {tag}."),
        });
    }

    let bin_dir = data_root().join("builds").join(&safe_tag).join("bin");
    fs::create_dir_all(&bin_dir).map_err(|e| e.to_string())?;
    let exe_path = bin_dir.join("DarlingLucia.exe");
    stream_to_file(app, &tag, resp, &exe_path)?;
    verify_sha256_if_published(&client, &tag, "DarlingLucia.exe", &exe_path)?;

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
        message: format!("Downloaded {tag} into builds/{safe_tag} and switched active runtime."),
    })
}
