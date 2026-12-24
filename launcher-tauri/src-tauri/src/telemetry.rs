use crate::config::data_root;
use serde::{Deserialize, Serialize};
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

/// Runs off the window's thread: it reads the disk.
#[tauri::command]
pub async fn get_storage_stats() -> StorageStats {
    tauri::async_runtime::spawn_blocking(get_storage_stats_blocking)
        .await
        .expect("get_storage_stats task")
}

fn get_storage_stats_blocking() -> StorageStats {
    let s = crate::config::load_settings().unwrap_or_default();
    let root = crate::config::effective_data_dir(&s);
    let specs: &[(&'static str, &'static str, PathBuf, bool)] = &[
        ("cache", "Shader & Pipeline Cache", crate::config::effective_cache_dir(&s), true),
        ("logs", "Session & Telemetry Logs", crate::config::effective_logs_dir(&s), true),
        ("builds", "Installed Runtime Builds", data_root().join("builds"), false),
        ("saves", "Title Saves & Config", crate::config::effective_saves_dir(&s), false),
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

/// Runs off the window's thread: it reads the disk.
#[tauri::command]
pub async fn clear_old_logs(keep_latest: usize) -> Result<u64, String> {
    tauri::async_runtime::spawn_blocking(move || clear_old_logs_blocking(keep_latest))
        .await
        .map_err(|e| e.to_string())?
}

fn clear_old_logs_blocking(keep_latest: usize) -> Result<u64, String> {
    let logs_dir = crate::config::current_logs_dir();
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
    pub peak_commit_gib: f64,
    pub median_p99_ms: f64,
    pub avg_cpu_pct: Option<f32>,
    pub avg_gpu_pct: Option<f32>,
    pub has_hw_samples: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetrySample {
    pub t_sec: u32,
    pub fps: f32,
    pub cpu_pct: Option<f32>,
    pub gpu_pct: Option<f32>,
    pub vram_mb: u32,
    pub commit_mb: Option<u32>,
    pub gpu_wait_ms: Option<f32>,
    pub preparation_ms: Option<f64>,
    pub draws_per_frame: Option<f64>,
    pub present_ms: [Option<f64>; 3],
    pub sample_id: Option<u64>,
    pub elapsed_us: Option<u64>,
    pub base_frames: Option<u64>,
    pub stream_refusals: Option<u64>,
    pub fg_multiplier: Option<u64>,
    pub observed_fg_multiplier: Option<u64>,
    pub presenter: Option<String>,
    pub bands: Option<[u64; 4]>,
    pub split_mode: Option<String>,
    pub submission: std::collections::BTreeMap<&'static str, Option<u64>>,
    #[serde(skip)]
    parsed: Option<Box<crate::metrics::Sample>>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetryRunDetail {
    pub summary: TelemetryRunSummary,
    pub samples: Vec<TelemetrySample>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct HardwareSidecarSample {
    pub t_sec: u32,
    pub cpu_pct: Option<f32>,
    pub gpu_pct: Option<f32>,
    pub vram_mb: Option<u32>,
    pub ram_mb: Option<u32>,
}

pub fn sidecar_path_for_log(log_path: &Path) -> PathBuf {
    let stem = log_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("latest");
    let fname = if let Some(rest) = stem.strip_prefix("session-") {
        format!("telemetry-{rest}.jsonl")
    } else {
        format!("telemetry-{stem}.jsonl")
    };
    log_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(fname)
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

/// Parses seconds-of-day from ISO-8601 (`2026-12-11T11:40:38.736Z ...`) or wall-clock (`11:40:38 ...`).
fn parse_line_seconds_of_day(line: &str) -> Option<f64> {
    let bytes = line.as_bytes();
    let t_pos = if bytes.len() >= 19
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && (bytes[10] == b'T' || bytes[10] == b' ')
    {
        11
    } else if bytes.len() >= 8 && bytes[2] == b':' && bytes[5] == b':' {
        0
    } else {
        return None;
    };
    let s = line.get(t_pos..t_pos + 8)?;
    let hh = s.get(0..2)?.parse::<u32>().ok()?;
    let mm = s.get(3..5)?.parse::<u32>().ok()?;
    let ss = s.get(6..8)?.parse::<u32>().ok()?;
    if hh >= 24 || mm >= 60 || ss >= 60 {
        return None;
    }
    let mut total = (hh * 3600 + mm * 60 + ss) as f64;
    if let Some(rest) = line.get(t_pos + 8..) {
        if let Some(frac) = rest.strip_prefix('.') {
            let digits: String = frac.chars().take_while(|c| c.is_ascii_digit()).collect();
            if !digits.is_empty() {
                if let Ok(val) = format!("0.{digits}").parse::<f64>() {
                    total += val;
                }
            }
        }
    }
    Some(total)
}

fn load_sidecar_samples(log_path: &Path) -> Vec<HardwareSidecarSample> {
    let candidate = sidecar_path_for_log(log_path);
    let path = if candidate.is_file() {
        candidate
    } else {
        return Vec::new();
    };
    let Ok(file) = File::open(path) else {
        return Vec::new();
    };
    BufReader::new(file)
        .lines()
        .map_while(Result::ok)
        .filter_map(|line| serde_json::from_str::<HardwareSidecarSample>(&line).ok())
        .collect()
}

fn merge_sidecar(samples: &mut [TelemetrySample], sidecar: &[HardwareSidecarSample]) {
    if sidecar.is_empty() {
        return;
    }
    let mut j = 0usize;
    for s in samples.iter_mut() {
        while j + 1 < sidecar.len()
            && sidecar[j + 1].t_sec.abs_diff(s.t_sec) <= sidecar[j].t_sec.abs_diff(s.t_sec)
        {
            j += 1;
        }
        let hw = &sidecar[j];
        if hw.t_sec.abs_diff(s.t_sec) <= 6 {
            if s.cpu_pct.is_none() {
                s.cpu_pct = hw.cpu_pct;
            }
            if s.gpu_pct.is_none() {
                s.gpu_pct = hw.gpu_pct;
            }
            if s.vram_mb == 0 {
                if let Some(v) = hw.vram_mb {
                    s.vram_mb = v;
                }
            }
        }
    }
}

fn parse_samples_from_file(path: &Path) -> Vec<TelemetrySample> {
    let Ok(file) = File::open(path) else {
        return Vec::new();
    };
    let sidecar = load_sidecar_samples(path);
    let mut samples = parse_samples_from_reader(BufReader::new(file));
    merge_sidecar(&mut samples, &sidecar);
    samples
}

pub(crate) fn parse_samples_from_reader<R: BufRead>(reader: R) -> Vec<TelemetrySample> {
    let mut raw: Vec<TelemetrySample> = Vec::new();
    use crate::metrics::Event;
    let mut metrics = crate::metrics::Reader::default();
    let mut pending_host: Option<usize> = None;
    let mut start_tod: Option<f64> = None;
    let mut prev_tod: Option<f64> = None;
    let mut day_offset = 0.0_f64;
    let mut fallback_tick = 0u32;

    for line in reader.lines().map_while(Result::ok) {
        if let Some(tod) = parse_line_seconds_of_day(&line) {
            if let Some(prev) = prev_tod {
                // Midnight rollover detection (jump backwards > 12h)
                if tod + 43_200.0 < prev {
                    day_offset += 86_400.0;
                }
            }
            prev_tod = Some(tod);
            if start_tod.is_none() {
                start_tod = Some(tod + day_offset);
            }
        }

        let parsed = match metrics.ingest(&line) {
            Some(Event::Frame(row)) => Some(row),
            Some(Event::Vram(used)) => {
                if let Some(i) = pending_host.take() {
                    raw[i].vram_mb = used;
                    if let Some(row) = raw[i].parsed.as_mut() { row.vram_mb = Some(used); }
                }
                continue;
            }
            Some(Event::Other) => None,
            _ => continue,
        };
        let fps = match &parsed {
            Some(row) => row.fps as f32,
            None => match parse_metric(&line, &["fps=", "avg_fps=", "fps:"]) {
                Some(fps) => fps,
                None => continue,
            },
        };
        let t_sec = match (start_tod, prev_tod) {
            (Some(s0), Some(cur)) => ((cur + day_offset) - s0).max(0.0).round() as u32,
            _ => {
                let t = fallback_tick;
                fallback_tick = fallback_tick.saturating_add(5);
                t
            }
        };

        if parsed.is_some() { pending_host = Some(raw.len()); }
        let row = parsed.as_deref();
        let gpu_wait_ms = row.and_then(|s| s.wait_ms).map(|v| v as f32);
        let vram_mb = row.and_then(|s| s.vram_mb)
            .or_else(|| parse_metric(&line, &["vram=", "vram_mb=", "vram:"]).map(|v| v.round() as u32))
            .unwrap_or(0);
        // Never invent fake 0% flatlines — leave None when absent from log.
        let cpu_pct = parse_metric(&line, &["cpu=", "cpu_pct=", "cpu:"]);
        let gpu_pct = parse_metric(&line, &["gpu=", "gpu_pct=", "gpu:", "gpu busy "]);

        raw.push(TelemetrySample {
            t_sec,
            fps,
            cpu_pct,
            gpu_pct,
            vram_mb,
            commit_mb: row.and_then(|s| s.commit_mb),
            gpu_wait_ms,
            preparation_ms: row.and_then(|s| s.preparation_ms),
            draws_per_frame: row.map(|s| s.draws),
            present_ms: row.map_or([None; 3], |s| s.percentiles_ms),
            sample_id: row.and_then(|s| s.id),
            elapsed_us: row.filter(|s| s.id.is_some()).map(|s| s.elapsed_us),
            base_frames: row.filter(|s| s.id.is_some()).map(|s| s.frames),
            stream_refusals: row.and_then(|s| s.refusals),
            fg_multiplier: row.and_then(|s| s.fg_multiplier),
            observed_fg_multiplier: row.and_then(|s| s.observed_fg_multiplier),
            presenter: row.and_then(|s| s.presenter.clone()),
            bands: row.and_then(|s| s.bands),
            split_mode: row.and_then(|s| s.split_mode.clone()),
            submission: row.map(|s| crate::metrics::COUNTERS.into_iter().zip(s.counters).collect()).unwrap_or_default(),
            parsed,
        });
    }

    // Re-zero t_sec to first plotted FPS sample so timeline always starts cleanly at t=0.
    if let Some(first_t) = raw.first().map(|s| s.t_sec) {
        if first_t > 0 {
            for s in &mut raw {
                s.t_sec = s.t_sec.saturating_sub(first_t);
            }
        }
    }
    raw
}

fn downsample_buckets(raw: Vec<TelemetrySample>, cap: usize) -> Vec<TelemetrySample> {
    if raw.len() <= cap || cap < 4 {
        return raw;
    }
    let last_idx = raw.len() - 1;
    let bucket_count = cap.saturating_sub(2);
    let mut out = Vec::with_capacity(cap);
    out.push(raw[0].clone());

    let inner = &raw[1..last_idx];
    for i in 0..bucket_count {
        // Disjoint ranges keep counters exact even for uneven buckets.
        let start = i * inner.len() / bucket_count;
        let end = (i + 1) * inner.len() / bucket_count;
        if start >= end {
            continue;
        }
        let slice = &inner[start..end];
        let mid = &slice[slice.len() / 2];
        if slice.len() == 1 {
            out.push(mid.clone());
            continue;
        }
        let total = |f: &dyn Fn(&TelemetrySample) -> Option<u64>| {
            slice.iter().try_fold(0u64, |sum, s| sum.checked_add(f(s)?))
        };
        let base_frames = total(&|s| s.base_frames);
        let elapsed_us = total(&|s| s.elapsed_us);
        let per_frame = |f: fn(&TelemetrySample) -> Option<f64>| {
            let weight = |s: &TelemetrySample| s.base_frames.unwrap_or(1) as f64;
            let sum = slice.iter().try_fold(0., |sum, s| Some(sum + f(s)? * weight(s)))?;
            Some(sum / slice.iter().map(weight).sum::<f64>())
        };
        let mut times: Vec<_> = slice.iter().filter_map(|s| s.parsed.as_ref())
            .flat_map(|s| s.present_us.iter().copied()).collect();
        times.sort_unstable();
        let submission = mid.submission.keys().map(|&key| {
            (key, total(&|s| s.submission.get(key).copied().flatten()))
        }).collect();
        let bands = slice.iter().try_fold([0u64; 4], |mut counts, s| {
            for (count, value) in counts.iter_mut().zip(s.bands?) {
                *count = count.checked_add(value)?;
            }
            Some(counts)
        });

        let mut fps_sum = 0.0f64;
        let mut vram_sum = 0u64;
        let mut cpu_sum = 0.0f64;
        let mut cpu_cnt = 0usize;
        let mut gpu_sum = 0.0f64;
        let mut gpu_cnt = 0usize;
        let mut commit_sum = 0u64;
        let mut commit_cnt = 0usize;
        let mut wait_sum = 0.0f64;
        let mut wait_cnt = 0usize;

        for s in slice {
            fps_sum += s.fps as f64;
            vram_sum += s.vram_mb as u64;
            if let Some(v) = s.cpu_pct {
                cpu_sum += v as f64;
                cpu_cnt += 1;
            }
            if let Some(v) = s.gpu_pct {
                gpu_sum += v as f64;
                gpu_cnt += 1;
            }
            if let Some(v) = s.commit_mb {
                commit_sum += v as u64;
                commit_cnt += 1;
            }
            if let Some(v) = s.gpu_wait_ms {
                wait_sum += v as f64;
                wait_cnt += 1;
            }
        }

        let n = slice.len() as f64;
        let fps = base_frames.zip(elapsed_us)
            .map_or(fps_sum / n, |(frames, us)| frames as f64 * 1e6 / us as f64) as f32;
        let vram_mb = (vram_sum / slice.len() as u64) as u32;
        let cpu_pct = (cpu_cnt > 0).then(|| ((cpu_sum / cpu_cnt as f64) as f32 * 10.0).round() / 10.0);
        let gpu_pct = (gpu_cnt > 0).then(|| ((gpu_sum / gpu_cnt as f64) as f32 * 10.0).round() / 10.0);
        let commit_mb = (commit_cnt > 0).then(|| (commit_sum / commit_cnt as u64) as u32);
        let gpu_wait_ms = (wait_cnt > 0).then(|| (wait_sum / wait_cnt as f64) as f32);

        out.push(TelemetrySample {
            t_sec: mid.t_sec,
            fps: (fps * 10.0).round() / 10.0,
            cpu_pct,
            gpu_pct,
            vram_mb,
            commit_mb,
            gpu_wait_ms: per_frame(|s| s.gpu_wait_ms.map(f64::from)).map(|v| v as f32).or(gpu_wait_ms),
            preparation_ms: per_frame(|s| s.preparation_ms),
            draws_per_frame: per_frame(|s| s.draws_per_frame),
            present_ms: [50, 95, 99].map(|p| crate::metrics::percentile(&times, p)),
            elapsed_us,
            base_frames,
            stream_refusals: total(&|s| s.stream_refusals),
            fg_multiplier: mid.fg_multiplier.filter(|_| slice.iter().all(|s| s.fg_multiplier == mid.fg_multiplier)),
            observed_fg_multiplier: mid.observed_fg_multiplier
                .filter(|_| slice.iter().all(|s| s.observed_fg_multiplier == mid.observed_fg_multiplier)),
            presenter: mid.presenter.clone().filter(|_| slice.iter().all(|s| s.presenter == mid.presenter)),
            split_mode: mid.split_mode.clone().filter(|_| slice.iter().all(|s| s.split_mode == mid.split_mode)),
            submission,
            bands,
            ..Default::default()
        });
    }
    out.push(raw[last_idx].clone());
    out
}

pub(crate) fn summarize(path: &Path, samples: &[TelemetrySample]) -> TelemetryRunSummary {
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
    let stats = crate::metrics::summarize(samples.iter().filter_map(|s| s.parsed.as_deref()));
    let has_host = samples.iter().any(|s| s.parsed.is_some());
    let avg_fps = if has_host { stats.fps as f32 } else { samples.iter().map(|s| s.fps).sum::<f32>() / n };
    let peak_vram_mb = if stats.peak_vram > 0 { stats.peak_vram } else {
        samples.iter().map(|s| s.vram_mb).max().unwrap_or(0)
    };

    let cpu_vals: Vec<f32> = samples.iter().filter_map(|s| s.cpu_pct).collect();
    let avg_cpu_pct = (!cpu_vals.is_empty())
        .then(|| ((cpu_vals.iter().sum::<f32>() / cpu_vals.len() as f32) * 10.0).round() / 10.0);

    let gpu_vals: Vec<f32> = samples.iter().filter_map(|s| s.gpu_pct).collect();
    let avg_gpu_pct = (!gpu_vals.is_empty())
        .then(|| ((gpu_vals.iter().sum::<f32>() / gpu_vals.len() as f32) * 10.0).round() / 10.0);

    let has_hw_samples = !cpu_vals.is_empty() || !gpu_vals.is_empty();

    let mut sorted_fps: Vec<f32> = samples.iter().map(|s| s.fps).collect();
    sorted_fps.sort_by(|a, b| a.total_cmp(b));
    let low_idx = ((sorted_fps.len() as f32) * 0.01).floor() as usize;
    let one_percent_low = if has_host { stats.low as f32 } else { sorted_fps.get(low_idx).copied().unwrap_or(0.0) };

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
        peak_commit_gib: stats.peak_commit_gib,
        median_p99_ms: stats.median_p99,
        avg_cpu_pct,
        avg_gpu_pct,
        has_hw_samples,
    }
}

/// Runs off the window's thread: it reads the disk.
#[tauri::command]
pub async fn list_telemetry_runs(limit: Option<usize>) -> Vec<TelemetryRunSummary> {
    tauri::async_runtime::spawn_blocking(move || list_telemetry_runs_blocking(limit))
        .await
        .expect("list_telemetry_runs task")
}

fn list_telemetry_runs_blocking(limit: Option<usize>) -> Vec<TelemetryRunSummary> {
    let logs_dir = crate::config::current_logs_dir();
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

/// Runs off the window's thread: it reads the disk.
#[tauri::command]
pub async fn parse_run_telemetry(path: String,
    max_points: Option<usize>) -> Result<TelemetryRunDetail, String> {
    tauri::async_runtime::spawn_blocking(move || parse_run_telemetry_blocking(path, max_points))
        .await
        .map_err(|e| e.to_string())?
}

fn parse_run_telemetry_blocking(path: String,
    max_points: Option<usize>) -> Result<TelemetryRunDetail, String> {
    let p = PathBuf::from(&path);
    let raw = parse_samples_from_file(&p);
    let summary = summarize(&p, &raw);
    let cap = max_points.unwrap_or(200).max(20);
    let samples = downsample_buckets(raw, cap);
    Ok(TelemetryRunDetail { summary, samples })
}

/// Runs off the window's thread: it reads the disk.
#[tauri::command]
pub async fn read_raw_log(path: String, max_bytes: Option<usize>) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || read_raw_log_blocking(path, max_bytes))
        .await
        .map_err(|e| e.to_string())?
}

fn read_raw_log_blocking(path: String, max_bytes: Option<usize>) -> Result<String, String> {
    let raw = fs::read(&path).map_err(|e| e.to_string())?;
    let limit = max_bytes.unwrap_or(256 * 1024);
    let slice = if raw.len() > limit {
        &raw[raw.len() - limit..]
    } else {
        &raw[..]
    };
    Ok(String::from_utf8_lossy(slice).into_owned())
}

#[tauri::command]
pub async fn export_support_zip() -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(export_support_zip_blocking)
        .await
        .map_err(|e| e.to_string())?
}

fn export_support_zip_blocking() -> Result<String, String> {
    let settings = crate::config::load_settings().unwrap_or_default();
    let logs_dir = crate::config::effective_logs_dir(&settings);
    let data_root = crate::config::data_root();
    let saves_dir = crate::config::effective_saves_dir(&settings);
    fs::create_dir_all(&logs_dir).map_err(|e| e.to_string())?;

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let stage = std::env::temp_dir().join(format!("dl-support-{stamp}"));
    let _ = fs::remove_dir_all(&stage);
    fs::create_dir_all(&stage).map_err(|e| e.to_string())?;

    let mut copied = 0usize;

    // 1. Copy latest 3 session-*.log and telemetry-*.jsonl files.
    if let Ok(rd) = fs::read_dir(&logs_dir) {
        let mut sessions: Vec<(u64, PathBuf)> = Vec::new();
        let mut telems: Vec<(u64, PathBuf)> = Vec::new();
        for e in rd.flatten() {
            let p = e.path();
            if !p.is_file() {
                continue;
            }
            let name = e.file_name().to_string_lossy().to_string();
            let mtime = e
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            if name.starts_with("session-") && name.ends_with(".log") {
                sessions.push((mtime, p));
            } else if name.starts_with("telemetry-") && name.ends_with(".jsonl") {
                telems.push((mtime, p));
            }
        }
        sessions.sort_by_key(|a| std::cmp::Reverse(a.0));
        telems.sort_by_key(|a| std::cmp::Reverse(a.0));
        for (_, p) in sessions.into_iter().take(3).chain(telems.into_iter().take(3)) {
            if let Some(fname) = p.file_name() {
                if fs::copy(&p, stage.join(fname)).is_ok() {
                    copied += 1;
                }
            }
        }
    }

    // 2. Copy launcher-settings.json.
    let ls_path = data_root.join("launcher-settings.json");
    if ls_path.is_file() && fs::copy(&ls_path, stage.join("launcher-settings.json")).is_ok() {
        copied += 1;
    }

    // 3. Copy settings.ini, controls.ini, menu_style.ini from title data folder.
    if let Ok(rd) = fs::read_dir(&saves_dir) {
        for e in rd.flatten() {
            let dir = e.path();
            if !dir.is_dir() {
                continue;
            }
            for fname in ["settings.ini", "controls.ini", "menu_style.ini"] {
                let src = dir.join(fname);
                if src.is_file() && fs::copy(&src, stage.join(fname)).is_ok() {
                    copied += 1;
                }
            }
        }
    }

    if copied == 0 {
        let _ = fs::remove_dir_all(&stage);
        return Err("No logs or config files found to bundle yet.".into());
    }

    let zip_path = logs_dir.join(format!("DarlingLucia-Support-{stamp}.zip"));
    let src_glob = format!("{}\\*", stage.display());
    let ps_cmd = format!(
        "Compress-Archive -Path '{}' -DestinationPath '{}' -Force",
        src_glob.replace('\'', "''"),
        zip_path.display().to_string().replace('\'', "''")
    );

    #[cfg(windows)]
    let status = {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("powershell")
            .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &ps_cmd])
            .creation_flags(0x0800_0000)
            .status()
            .map_err(|e| format!("Failed to run Compress-Archive: {e}"))?
    };
    #[cfg(not(windows))]
    let status = std::process::Command::new("zip")
        .args(["-j", &zip_path.to_string_lossy(), &src_glob])
        .status()
        .map_err(|e| format!("Failed to run zip: {e}"))?;

    let _ = fs::remove_dir_all(&stage);
    if !status.success() || !zip_path.is_file() {
        return Err("Failed to create support archive.".into());
    }

    #[cfg(windows)]
    {
        let _ = std::process::Command::new("explorer")
            .arg(format!("/select,{}", zip_path.display()))
            .spawn();
    }

    Ok(zip_path.to_string_lossy().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn joins_host_memory_and_wait_with_the_correct_report() {
        let host = crate::metrics::HOST;
        let card = "the card's own: budget 7117 MB, in use";
        let log = format!("{host}\n{card} 6100 MB\n{host}\n{card} 6400 MB\n");
        let rows = parse_samples_from_reader(Cursor::new(log));
        assert_eq!(rows[0].commit_mb, Some(17597));
        assert_eq!(rows[0].gpu_wait_ms, Some(2.1));
        assert_eq!(rows[0].vram_mb, 6100);
        assert_eq!(rows[1].vram_mb, 6400);
    }

    #[test]
    fn parses_real_log_fps_line() {
        let line = "2026-12-11T11:40:38.736579Z  INFO larp_gpu::host: 38.4 fps, 26.0 ms/frame (6.2 ms preparing: 2080 draws/frame)";
        let samples = parse_samples_from_reader(Cursor::new(line));
        assert_eq!(samples.len(), 1);
        assert_eq!(samples[0].fps, 38.4);
        assert_eq!(samples[0].cpu_pct, None);
        assert_eq!(samples[0].gpu_pct, None);
    }

    #[test]
    fn parses_full_92_minute_log_without_truncation() {
        let mut buf = String::new();
        for m in 0..=92 {
            let total_s = m * 60;
            let hh = 11 + (total_s / 3600);
            let mm = (total_s % 3600) / 60;
            let ss = total_s % 60;
            let fps = 25.0 + (m % 10) as f32;
            buf.push_str(&format!(
                "2026-12-11T{hh:02}:{mm:02}:{ss:02}.000000Z  INFO larp_gpu::host: {fps:.1} fps, 33.0 ms/frame (6.0 ms preparing: 4200 draws/frame; commit 16000 MB)\n"
            ));
        }
        let samples = parse_samples_from_reader(Cursor::new(buf));
        assert_eq!(samples.len(), 93);
        assert_eq!(samples.first().unwrap().t_sec, 0);
        assert_eq!(samples.last().unwrap().t_sec, 92 * 60);
        let down = downsample_buckets(samples, 40);
        assert_eq!(down.first().unwrap().t_sec, 0);
        assert_eq!(down.last().unwrap().t_sec, 92 * 60);
    }

    #[test]
    fn merges_sidecar_without_fake_zeros() {
        let log = "\
2026-12-11T11:00:00Z INFO larp_gpu::host: 30.0 fps, 33.3 ms/frame (5.0 ms preparing: 3000 draws/frame)
2026-12-11T11:00:10Z INFO larp_gpu::host: 28.0 fps, 35.7 ms/frame (5.0 ms preparing: 3200 draws/frame)
";
        let mut samples = parse_samples_from_reader(Cursor::new(log));
        let sidecar = vec![HardwareSidecarSample {
            t_sec: 1,
            cpu_pct: Some(54.2),
            gpu_pct: Some(92.5),
            vram_mb: Some(6120),
            ram_mb: None,
        }];
        merge_sidecar(&mut samples, &sidecar);
        assert_eq!(samples[0].cpu_pct, Some(54.2));
        assert_eq!(samples[0].gpu_pct, Some(92.5));
        assert_eq!(samples[0].vram_mb, 6120);
        // Second sample outside tolerance stays None, never fake 0%
        assert_eq!(samples[1].cpu_pct, None);
        assert_eq!(samples[1].gpu_pct, None);
    }

    #[test]
    fn disjoint_chart_buckets_preserve_interval_totals() {
        let log = (1..=11).map(|id| crate::metrics::INTERVAL.replace("sample_id=1", &format!("sample_id={id}")))
            .collect::<Vec<_>>().join("
");
        let reduced = downsample_buckets(parse_samples_from_reader(Cursor::new(log)), 6);
        assert_eq!(reduced.len(), 6);
        assert_eq!(reduced.iter().filter_map(|s| s.base_frames).sum::<u64>(), 44);
        assert_eq!(reduced.iter().filter_map(|s| s.submission["original_misses"]).sum::<u64>(), 22);
        assert_eq!(reduced.iter().filter_map(|s| s.bands.map(|b| b[3])).sum::<u64>(), 44);
        assert!(reduced.iter().all(|s| s.present_ms[2] == Some(110.) && s.draws_per_frame == Some(3000.)));
        assert_eq!(reduced[1].sample_id, None);
    }

    #[test]
    fn downsample_buckets_handles_dense_sparse_all_absent_and_boundaries() {
        let make = |t: u32, cpu: Option<f32>, gpu: Option<f32>, commit: Option<u32>, wait: Option<f32>| TelemetrySample {
            t_sec: t,
            fps: 30.0 + (t % 7) as f32 * 0.25,
            cpu_pct: cpu,
            gpu_pct: gpu,
            vram_mb: 4000 + t,
            commit_mb: commit,
            gpu_wait_ms: wait,
            ..Default::default()
        };
        // Dense
        let dense: Vec<_> = (0..400).map(|t| make(t, Some(50.0), Some(80.0), Some(8000), Some(1.5))).collect();
        for cap in [20usize, 180, 200] {
            let out = downsample_buckets(dense.clone(), cap);
            assert!(out.len() <= cap && out.len() >= 2);
            assert_eq!(out.first().unwrap().t_sec, 0);
            assert_eq!(out.last().unwrap().t_sec, 399);
            assert!(out.iter().all(|s| s.cpu_pct == Some(50.0) && s.gpu_pct == Some(80.0)));
        }
        // Sparse + all-absent
        let sparse: Vec<_> = (0..250)
            .map(|t| make(t, (t % 10 == 0).then_some(40.0), None, (t % 5 == 0).then_some(9000), None))
            .collect();
        let out_sparse = downsample_buckets(sparse, 20);
        assert_eq!(out_sparse.len(), 20);
        assert!(out_sparse.iter().all(|s| s.gpu_pct.is_none() && s.gpu_wait_ms.is_none()));
        assert!(out_sparse.iter().any(|s| s.cpu_pct == Some(40.0)));
    }
}
