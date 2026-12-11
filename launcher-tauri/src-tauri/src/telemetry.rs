use crate::config::data_root;
use serde::Serialize;
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageBucket {
    pub id: &'static str,
    pub label: &'static str,
    pub bytes: u64,
    pub path: String,
    pub cleanable: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageStats {
    pub total_bytes: u64,
    pub buckets: Vec<StorageBucket>,
}

fn dir_size(path: &Path) -> u64 {
    let Ok(rd) = fs::read_dir(path) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir() {
            total = total.saturating_add(dir_size(&p));
        } else if let Ok(meta) = entry.metadata() {
            total = total.saturating_add(meta.len());
        }
    }
    total
}

#[tauri::command]
pub fn get_storage_stats() -> StorageStats {
    let root = data_root();
    let specs: &[(&'static str, &'static str, PathBuf, bool)] = &[
        ("cache", "Shader & Pipeline Cache", root.join("Cache"), true),
        ("logs", "Session & Telemetry Logs", root.join("Logs"), true),
        ("builds", "Installed Runtime Builds", root.join("builds"), false),
        ("saves", "Title Saves & Config", root.join("data"), false),
        ("mods", "Mods & Overlays", root.join("Mods"), false),
    ];

    let mut total_bytes = 0u64;
    let buckets = specs
        .iter()
        .map(|(id, label, path, cleanable)| {
            let bytes = dir_size(path);
            total_bytes = total_bytes.saturating_add(bytes);
            StorageBucket {
                id,
                label,
                bytes,
                path: path.to_string_lossy().to_string(),
                cleanable: *cleanable,
            }
        })
        .collect();

    StorageStats {
        total_bytes,
        buckets,
    }
}

#[tauri::command]
pub fn clear_old_logs(keep_latest: usize) -> Result<u64, String> {
    let logs_dir = data_root().join("Logs");
    let Ok(rd) = fs::read_dir(&logs_dir) else {
        return Ok(0);
    };
    let mut files: Vec<(std::time::SystemTime, u64, PathBuf)> = rd
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if !p.is_file() {
                return None;
            }
            let meta = e.metadata().ok()?;
            let mtime = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
            Some((mtime, meta.len(), p))
        })
        .collect();
    files.sort_by_key(|f| std::cmp::Reverse(f.0));

    let mut freed = 0u64;
    for (_, size, path) in files.into_iter().skip(keep_latest) {
        if fs::remove_file(path).is_ok() {
            freed = freed.saturating_add(size);
        }
    }
    Ok(freed)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetryRunSummary {
    pub id: String,
    pub file_name: String,
    pub path: String,
    pub modified_epoch_s: u64,
    pub size_bytes: u64,
    pub duration_secs: u32,
    pub avg_fps: f32,
    pub one_percent_low: f32,
    pub peak_vram_mb: u32,
    pub avg_cpu_pct: f32,
    pub avg_gpu_pct: f32,
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetrySample {
    pub t_sec: u32,
    pub fps: f32,
    pub cpu_pct: f32,
    pub gpu_pct: f32,
    pub vram_mb: u32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetryRunDetail {
    pub summary: TelemetryRunSummary,
    pub samples: Vec<TelemetrySample>,
}

fn extract_f32_after(line: &str, marker: &str) -> Option<f32> {
    let idx = line.find(marker)?;
    let rest = line[idx + marker.len()..].trim_start();
    let num: String = rest
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    num.parse::<f32>().ok()
}

fn parse_metric(line: &str, keys: &[&str]) -> Option<f32> {
    let lower = line.to_ascii_lowercase();
    for key in keys {
        if let Some(idx) = lower.find(key) {
            let rest = &lower[idx + key.len()..];
            let num: String = rest
                .trim_start_matches([':', '=', ' '])
                .chars()
                .take_while(|c| c.is_ascii_digit() || *c == '.')
                .collect();
            if let Ok(val) = num.parse::<f32>() {
                return Some(val);
            }
        }
    }
    None
}

fn parse_samples_from_file(path: &Path) -> Vec<TelemetrySample> {
    let Ok(file) = File::open(path) else {
        return Vec::new();
    };
    let reader = BufReader::new(file);
    let mut raw: Vec<TelemetrySample> = Vec::new();
    let mut tick = 0u32;
    let mut last_vram = 0u32;

    for line in reader.lines().map_while(Result::ok) {
        if line.contains("the card's own: budget ") {
            if let Some(used) = extract_f32_after(&line, "in use ") {
                last_vram = used.round() as u32;
            }
            continue;
        }

        let fps = if line.contains("draws/frame") && line.contains(" fps, ") {
            extract_f32_after(&line, "host: ").or_else(|| {
                line.split(" fps,")
                    .next()
                    .and_then(|s| s.split_whitespace().last()?.parse::<f32>().ok())
            })
        } else {
            parse_metric(&line, &["fps=", "avg_fps=", "fps:"])
        };

        let Some(fps) = fps else {
            continue;
        };

        let vram_mb = parse_metric(&line, &["vram=", "vram_mb=", "vram:"])
            .map_or(last_vram, |v| v.round() as u32);
        let cpu_pct = parse_metric(&line, &["cpu=", "cpu_pct=", "cpu:"]).unwrap_or(0.0);
        let gpu_pct = parse_metric(&line, &["gpu=", "gpu_pct=", "gpu:", "gpu busy "]).unwrap_or(0.0);

        raw.push(TelemetrySample {
            t_sec: tick,
            fps,
            cpu_pct,
            gpu_pct,
            vram_mb,
        });
        tick = tick.saturating_add(10);
    }
    raw
}

fn summarize(path: &Path, samples: &[TelemetrySample]) -> TelemetryRunSummary {
    let meta = fs::metadata(path).ok();
    let modified_epoch_s = meta
        .as_ref()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs());
    let size_bytes = meta.as_ref().map_or(0, |m| m.len());
    let file_name = path
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().to_string());

    let n = samples.len().max(1) as f32;
    let avg_fps = samples.iter().map(|s| s.fps).sum::<f32>() / n;
    let avg_cpu_pct = samples.iter().map(|s| s.cpu_pct).sum::<f32>() / n;
    let avg_gpu_pct = samples.iter().map(|s| s.gpu_pct).sum::<f32>() / n;
    let peak_vram_mb = samples.iter().map(|s| s.vram_mb).max().unwrap_or(0);

    let mut sorted_fps: Vec<f32> = samples.iter().map(|s| s.fps).collect();
    sorted_fps.sort_by(|a, b| a.total_cmp(b));
    let low_idx = ((sorted_fps.len() as f32) * 0.01).floor() as usize;
    let one_percent_low = sorted_fps.get(low_idx).copied().unwrap_or(0.0);

    TelemetryRunSummary {
        id: file_name.clone(),
        file_name,
        path: path.to_string_lossy().to_string(),
        modified_epoch_s,
        size_bytes,
        duration_secs: samples.last().map_or(0, |s| s.t_sec),
        avg_fps: (avg_fps * 10.0).round() / 10.0,
        one_percent_low: (one_percent_low * 10.0).round() / 10.0,
        peak_vram_mb,
        avg_cpu_pct: (avg_cpu_pct * 10.0).round() / 10.0,
        avg_gpu_pct: (avg_gpu_pct * 10.0).round() / 10.0,
    }
}

#[tauri::command]
pub fn list_telemetry_runs(limit: Option<usize>) -> Vec<TelemetryRunSummary> {
    let logs_dir = data_root().join("Logs");
    let Ok(rd) = fs::read_dir(&logs_dir) else {
        return Vec::new();
    };
    let mut paths: Vec<(std::time::SystemTime, PathBuf)> = rd
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            let ext = p.extension()?.to_str()?.to_ascii_lowercase();
            if ext != "log" && ext != "txt" && ext != "csv" {
                return None;
            }
            let mtime = e.metadata().ok()?.modified().unwrap_or(std::time::UNIX_EPOCH);
            Some((mtime, p))
        })
        .collect();
    paths.sort_by_key(|p| std::cmp::Reverse(p.0));

    paths
        .into_iter()
        .take(limit.unwrap_or(12))
        .map(|(_, p)| {
            let samples = parse_samples_from_file(&p);
            summarize(&p, &samples)
        })
        .collect()
}

#[tauri::command]
pub fn parse_run_telemetry(
    path: String,
    max_points: Option<usize>,
) -> Result<TelemetryRunDetail, String> {
    let p = PathBuf::from(&path);
    let raw = parse_samples_from_file(&p);
    let summary = summarize(&p, &raw);
    let cap = max_points.unwrap_or(120).max(10);

    let samples = if raw.len() <= cap {
        raw
    } else {
        let step = raw.len() as f64 / cap as f64;
        (0..cap)
            .map(|i| raw[((i as f64) * step).floor() as usize])
            .collect()
    };

    Ok(TelemetryRunDetail { summary, samples })
}

#[tauri::command]
pub fn read_raw_log(path: String, max_bytes: Option<usize>) -> Result<String, String> {
    let raw = fs::read(&path).map_err(|e| e.to_string())?;
    let limit = max_bytes.unwrap_or(256 * 1024);
    let slice = if raw.len() > limit {
        &raw[raw.len() - limit..]
    } else {
        &raw[..]
    };
    Ok(String::from_utf8_lossy(slice).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_log_fps_line() {
        let line = "2026-12-11 INFO 38.4 fps, 26.0 ms/frame (6.2 ms preparing: 2,080 draws/frame)";
        let fps = extract_f32_after(line, "host: ").or_else(|| {
            line.split(" fps,")
                .next()
                .and_then(|s| s.split_whitespace().last()?.parse::<f32>().ok())
        });
        assert_eq!(fps, Some(38.4));
    }
}
