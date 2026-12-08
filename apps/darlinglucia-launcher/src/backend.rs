use std::collections::VecDeque;
use std::env;
use std::fs;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, ensure};
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
use windows::Win32::Graphics::Direct3D12::{
    D3D12_FEATURE_D3D12_OPTIONS16, D3D12_FEATURE_DATA_D3D12_OPTIONS16, D3D12CreateDevice,
    ID3D12Device,
};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory4};

use crate::config::Settings;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const MAX_CONSOLE_LINES: usize = 800;

#[derive(Debug, Clone)]
pub struct GraphicsCard {
    pub name: String,
    pub mib: u64,
    pub vendor_id: u32,
    pub gpu_upload: Option<bool>,
}

impl GraphicsCard {
    pub fn detect() -> Result<Self> {
        let mut device: Option<ID3D12Device> = None;
        // SAFETY: queries standard DXGI/D3D12 adapter descriptors on the default hardware adapter.
        unsafe {
            D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device)?;
            let device = device.context("D3D12 returned no device")?;
            let factory: IDXGIFactory4 = CreateDXGIFactory1()?;
            let adapter: IDXGIAdapter1 = factory.EnumAdapterByLuid(device.GetAdapterLuid())?;
            let desc = adapter.GetDesc1()?;
            let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS16::default();
            let gpu_upload = device
                .CheckFeatureSupport(
                    D3D12_FEATURE_D3D12_OPTIONS16,
                    (&raw mut options).cast(),
                    size_of::<D3D12_FEATURE_DATA_D3D12_OPTIONS16>() as u32,
                )
                .ok()
                .map(|()| options.GPUUploadHeapSupported.as_bool());
            let end = desc.Description.iter().position(|&ch| ch == 0).unwrap_or(desc.Description.len());
            Ok(Self {
                name: String::from_utf16_lossy(&desc.Description[..end]),
                mib: (desc.DedicatedVideoMemory as u64) >> 20,
                vendor_id: desc.VendorId,
                gpu_upload,
            })
        }
    }

    pub fn is_nvidia(&self) -> bool {
        self.vendor_id == 0x10DE || self.name.to_ascii_lowercase().contains("nvidia")
    }
}

#[derive(Debug, Clone, Default)]
pub struct CacheStatus {
    pub ready: bool,
    pub blob_files: usize,
    pub total_mb: u64,
    pub d3d12_installed: bool,
    pub dlss_installed: bool,
    pub fsr_installed: bool,
}

impl CacheStatus {
    pub fn inspect(root: &Path, runtime: Option<&Path>) -> Self {
        let cache_dir = env::var_os("LARP_CACHE_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| root.join("cache"));
        let (mut files, mut bytes) = (0usize, 0u64);
        if cache_dir.is_dir() {
            walk_shallow(&cache_dir, 3, &mut files, &mut bytes);
        }
        let bin_dir = runtime.and_then(Path::parent).unwrap_or(root);
        let d3d12_installed = bin_dir.join("D3D12").join("D3D12Core.dll").is_file();
        let dlss_installed = bin_dir.join("dlss").is_dir();
        let fsr_installed = bin_dir.join("fsr").is_dir();
        let total_mb = bytes >> 20;
        Self {
            ready: files > 10 && total_mb >= 32,
            blob_files: files,
            total_mb,
            d3d12_installed,
            dlss_installed,
            fsr_installed,
        }
    }
}

fn walk_shallow(dir: &Path, depth: usize, files: &mut usize, bytes: &mut u64) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_file() {
            *files += 1;
            *bytes += meta.len();
        } else if meta.is_dir() && depth > 0 {
            walk_shallow(&entry.path(), depth - 1, files, bytes);
        }
    }
}

#[derive(Debug, Clone)]
pub struct ModEntry {
    pub name: String,
    pub path: PathBuf,
    pub enabled: bool,
    pub size_kb: u64,
}

pub fn mods_dir(root: &Path) -> PathBuf {
    root.join("mods")
}

pub fn scan_mods(root: &Path) -> Vec<ModEntry> {
    let dir = mods_dir(root);
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(&dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let fname = entry.file_name().to_string_lossy().into_owned();
        let lower = fname.to_ascii_lowercase();
        let (enabled, display) = if lower.ends_with(".dll") || lower.ends_with(".asi") {
            (true, fname.clone())
        } else if let Some(stripped) = fname.strip_suffix(".disabled") {
            let sl = stripped.to_ascii_lowercase();
            if sl.ends_with(".dll") || sl.ends_with(".asi") {
                (false, stripped.to_owned())
            } else {
                continue;
            }
        } else {
            continue;
        };
        let size_kb = entry.metadata().map_or(0, |m| m.len().div_ceil(1024));
        out.push(ModEntry { name: display, path, enabled, size_kb });
    }
    out.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
    out
}

pub fn toggle_mod(entry: &ModEntry) -> Result<()> {
    let target = if entry.enabled {
        PathBuf::from(format!("{}.disabled", entry.path.display()))
    } else {
        let s = entry.path.to_string_lossy();
        PathBuf::from(s.strip_suffix(".disabled").unwrap_or(&s))
    };
    fs::rename(&entry.path, &target)
        .with_context(|| format!("toggling mod {}", entry.name))
}

pub fn install_mod_file(root: &Path, src: &Path) -> Result<PathBuf> {
    let dir = mods_dir(root);
    fs::create_dir_all(&dir)?;
    let name = src.file_name().context("mod filename")?;
    let dest = dir.join(name);
    fs::copy(src, &dest).with_context(|| format!("copying {} into mods\\", src.display()))?;
    Ok(dest)
}

pub fn open_in_explorer(dir: &Path) {
    let _ = fs::create_dir_all(dir);
    let _ = Command::new("explorer.exe").arg(dir).spawn();
}

#[derive(Debug, Clone)]
pub struct PastRun {
    pub label: String,
    pub console: String,
    pub settings_tag: String,
    pub avg_fps: f32,
    pub low_1pct: f32,
    pub spikes_100ms: usize,
    pub windows: usize,
    pub vram_max_mb: u64,
    pub complete: bool,
}

pub fn scan_past_runs(root: &Path) -> Vec<PastRun> {
    let mut files: Vec<(SystemTime, PathBuf)> = Vec::new();
    let mut collect = |dir: &Path| {
        if let Ok(entries) = fs::read_dir(dir) {
            for e in entries.flatten() {
                let p = e.path();
                if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("log"))
                    && let Ok(m) = e.metadata()
                    && m.len() > 4096
                {
                    let ts = m.modified().unwrap_or(UNIX_EPOCH);
                    files.push((ts, p));
                }
            }
        }
    };
    collect(&root.join("logs"));
    if let Some(local) = env::var_os("LOCALAPPDATA").map(PathBuf::from) {
        collect(&local.join("victory").join("logs"));
    }
    files.sort_by(|a, b| b.0.cmp(&a.0));
    files.truncate(16);

    let mut runs = Vec::new();
    for (ts, path) in files {
        if let Some(run) = parse_log_run(&path, ts) {
            runs.push(run);
        }
    }
    runs
}

fn parse_log_run(path: &Path, modified: SystemTime) -> Option<PastRun> {
    let text = fs::read_to_string(path).ok()?;
    let mut console = "Series S".to_owned();
    let mut upscaler = "Title".to_owned();
    let mut rt = "RT dxr".to_owned();
    let mut fps_vals: Vec<f32> = Vec::new();
    let mut spikes_100ms = 0usize;
    let mut vram_max_mb = 0u64;

    for line in text.lines() {
        if line.contains("Xbox Series X") {
            console = "Series X".to_owned();
        } else if line.contains("Xbox Series S") {
            console = "Series S".to_owned();
        }
        if line.contains("DLSS: feature made") {
            if line.contains("perf_quality=0") {
                upscaler = "DLSS Perf".to_owned();
            } else if line.contains("perf_quality=1") {
                upscaler = "DLSS Bal".to_owned();
            } else if line.contains("perf_quality=2") {
                upscaler = "DLSS Qual".to_owned();
            } else {
                upscaler = "DLSS".to_owned();
            }
        }
        if line.contains("LARP_HW_RT=0") {
            rt = "RT off".to_owned();
        }
        if let Some(idx) = line.find(" draws/frame") {
            let prefix = &line[..idx];
            let draws: u64 = prefix
                .rsplit([' ', ','])
                .next()
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            if draws >= 500
                && let Some(fps_pos) = line.find(" fps, ")
            {
                let before_fps = &line[..fps_pos];
                if let Some(fps) = before_fps.rsplit(' ').next().and_then(|s| s.parse::<f32>().ok()) {
                    fps_vals.push(fps);
                    if fps > 0.0 && (1000.0 / fps) >= 100.0 {
                        spikes_100ms += 1;
                    }
                }
            }
        }
        if let Some(pos) = line.find("card's own: budget ") {
            let tail = &line[pos..];
            if let Some(u_pos) = tail.find("in use ") {
                let after = &tail[u_pos + 7..];
                if let Some(mb) = after.split(' ').next().and_then(|s| s.parse::<u64>().ok()) {
                    vram_max_mb = vram_max_mb.max(mb);
                }
            }
        }
    }
    if fps_vals.is_empty() {
        return None;
    }
    let windows = fps_vals.len();
    let avg_fps = fps_vals.iter().sum::<f32>() / windows as f32;
    fps_vals.sort_by(|a, b| a.total_cmp(b));
    let low_idx = ((windows as f32) * 0.05).floor() as usize;
    let low_1pct = fps_vals[low_idx.min(windows - 1)];

    let label = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| format_age(modified));
    Some(PastRun {
        label,
        console,
        settings_tag: format!("{upscaler} · {rt}"),
        avg_fps,
        low_1pct,
        spikes_100ms,
        windows,
        vram_max_mb,
        complete: windows >= 5,
    })
}

pub fn format_playtime(secs: u64) -> String {
    if secs < 60 {
        "Not played yet".to_owned()
    } else if secs < 3600 {
        format!("{} min played", secs / 60)
    } else {
        format!("{} h {} min played", secs / 3600, (secs % 3600) / 60)
    }
}

pub fn format_last_played(epoch: u64) -> String {
    if epoch == 0 {
        return "Never played".to_owned();
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let diff = now.saturating_sub(epoch);
    if diff < 120 {
        "Last played just now".to_owned()
    } else if diff < 3600 {
        format!("Last played {} min ago", diff / 60)
    } else if diff < 86400 {
        format!("Last played {} h ago", diff / 3600)
    } else {
        format!("Last played {} d ago", diff / 86400)
    }
}

fn format_age(ts: SystemTime) -> String {
    let secs = ts.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    format!("run-{secs}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Play,
    Preload,
    GetD3d12,
    GetDlss,
    GetFsr,
    ZipLogs,
    NvProfileApply(u32),
    NvProfileRemove,
}

impl Action {
    pub fn label(self) -> &'static str {
        match self {
            Self::Play => "Play",
            Self::Preload => "Warm-up Shaders",
            Self::GetD3d12 => "Setup D3D12",
            Self::GetDlss => "Setup DLSS",
            Self::GetFsr => "Setup FSR",
            Self::ZipLogs => "Zip Logs",
            Self::NvProfileApply(_) => "Apply NVIDIA Profile",
            Self::NvProfileRemove => "Remove NVIDIA Profile",
        }
    }
}

pub fn resolve_runtime(root: &Path, settings: &Settings) -> Option<PathBuf> {
    if !settings.runtime_exe.as_os_str().is_empty() {
        let p = if settings.runtime_exe.is_absolute() {
            settings.runtime_exe.clone()
        } else {
            root.join(&settings.runtime_exe)
        };
        if p.is_file() {
            return Some(p);
        }
    }
    let candidates = [
        root.join("DarlingLucia.exe"),
        root.join("bin").join("DarlingLucia.exe"),
        root.join("target").join("release").join("DarlingLucia.exe"),
    ];
    candidates.into_iter().find(|c| c.is_file())
}

pub fn resolve_game_dir(root: &Path, settings: &Settings) -> Option<PathBuf> {
    if !settings.game_dir.as_os_str().is_empty() {
        let p = if settings.game_dir.is_absolute() {
            settings.game_dir.clone()
        } else {
            root.join(&settings.game_dir)
        };
        return Some(p);
    }
    let marker = root.join("game-dir.txt");
    if let Ok(text) = fs::read_to_string(&marker) {
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    for key in ["LARP_GAME_DIR", "VICTORY_GAME_DIR"] {
        if let Some(val) = env::var_os(key).filter(|v| !v.is_empty()) {
            return Some(PathBuf::from(val));
        }
    }
    None
}

#[derive(Default)]
struct LogBuffer {
    lines: VecDeque<String>,
    disk: Option<DiskLog>,
}

struct DiskLog {
    writer: BufWriter<fs::File>,
    last_flush: Instant,
}

impl DiskLog {
    fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        Ok(Self {
            writer: BufWriter::new(fs::File::create(path)?),
            last_flush: Instant::now(),
        })
    }

    fn write_line(&mut self, line: &str) {
        let _ = writeln!(self.writer, "{line}");
        if self.last_flush.elapsed() >= Duration::from_millis(400) {
            let _ = self.writer.flush();
            self.last_flush = Instant::now();
        }
    }

    fn flush(&mut self) {
        let _ = self.writer.flush();
    }
}

pub struct Session {
    active: Option<(Child, Action, Instant, Vec<std::thread::JoinHandle<()>>)>,
    logs: Arc<Mutex<LogBuffer>>,
}

impl Session {
    pub fn new() -> Self {
        Self {
            active: None,
            logs: Arc::new(Mutex::new(LogBuffer::default())),
        }
    }

    pub fn running(&self) -> Option<Action> {
        self.active.as_ref().map(|(_, a, _, _)| *a)
    }

    pub fn push_line(&self, line: impl Into<String>) {
        let mut guard = self.logs.lock().unwrap_or_else(|e| e.into_inner());
        let text = line.into();
        if let Some(disk) = guard.disk.as_mut() {
            disk.write_line(&text);
        }
        if guard.lines.len() >= MAX_CONSOLE_LINES {
            guard.lines.pop_front();
        }
        guard.lines.push_back(text);
    }

    pub fn lines_snapshot(&self) -> Vec<String> {
        let guard = self.logs.lock().unwrap_or_else(|e| e.into_inner());
        guard.lines.iter().cloned().collect()
    }

    pub fn start(&mut self, action: Action, settings: &Settings, config_path: &Path) -> Result<()> {
        ensure!(self.running().is_none(), "Wait for the current task to finish first.");
        let root = config_path.parent().context("launcher directory")?;
        let runtime = resolve_runtime(root, settings)
            .context("Could not find DarlingLucia.exe. Select it in Settings.")?;

        settings.save(config_path)?;

        let mut command = Command::new(&runtime);
        let work_dir = runtime.parent().unwrap_or(root);
        command
            .current_dir(work_dir)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW);

        let portable_cache = root.join("cache");
        let portable_data = root.join("data");
        if portable_cache.is_dir() && env::var_os("LARP_CACHE_DIR").is_none() {
            command.env("LARP_CACHE_DIR", &portable_cache);
        }
        if portable_data.is_dir() && env::var_os("LARP_DATA_DIR").is_none() {
            command.env("LARP_DATA_DIR", &portable_data);
        }
        let logs_dir = root.join("logs");
        let _ = fs::create_dir_all(&logs_dir);

        match action {
            Action::Play | Action::Preload => {
                let d3d12_core = work_dir.join("D3D12").join("D3D12Core.dll");
                ensure!(
                    d3d12_core.is_file(),
                    "Missing D3D12\\D3D12Core.dll beside runtime. Click 'Setup D3D12' in Settings."
                );
                let title_path = resolve_game_dir(root, settings)
                    .context("Select your title folder or executable first.")?;
                ensure!(
                    title_path.exists(),
                    "Selected title path does not exist: {}",
                    title_path.display()
                );
                let (exe_arg, game_dir_env) = if title_path.is_file() {
                    let parent = title_path.parent().unwrap_or(&title_path).to_path_buf();
                    (Some(title_path.as_path()), parent)
                } else {
                    (None, title_path.clone())
                };
                let args = settings.build_play_args(exe_arg, action == Action::Preload);
                command.args(&args);
                command.env("LARP_GAME_DIR", &game_dir_env);
            }
            Action::GetD3d12 => {
                command.arg("get-d3d12");
            }
            Action::GetDlss => {
                command.arg("get-dlss");
            }
            Action::GetFsr => {
                command.arg("get-fsr");
            }
            Action::ZipLogs => {
                command.arg("zip-logs");
            }
            Action::NvProfileApply(mb) => {
                command.args(["nv-profile", "--mb", &mb.to_string()]);
            }
            Action::NvProfileRemove => {
                command.args(["nv-profile", "--remove"]);
            }
        }

        let log_file = match action {
            Action::Play => logs_dir.join("play.log"),
            _ => logs_dir.join("launcher-task.log"),
        };
        {
            let mut guard = self.logs.lock().unwrap_or_else(|e| e.into_inner());
            guard.lines.clear();
            guard.disk = DiskLog::open(&log_file).ok();
        }
        self.push_line(format!(
            "[DarlingLucia] Running {} ({})",
            action.label(),
            runtime.display()
        ));

        let mut child = command
            .spawn()
            .with_context(|| format!("starting {}", runtime.display()))?;
        let mut readers = Vec::new();
        if let Some(stdout) = child.stdout.take() {
            readers.push(spawn_pipe_reader(stdout, self.logs.clone()));
        }
        if let Some(stderr) = child.stderr.take() {
            readers.push(spawn_pipe_reader(stderr, self.logs.clone()));
        }
        self.active = Some((child, action, Instant::now(), readers));
        Ok(())
    }

    pub fn poll(&mut self) -> Option<(Action, Duration, Result<ExitStatus>)> {
        let status = match self.active.as_mut() {
            Some((child, _, _, _)) => match child.try_wait() {
                Ok(Some(status)) => Ok(status),
                Ok(None) => return None,
                Err(err) => Err(err.into()),
            },
            None => return None,
        };
        let (_, action, started, readers) = self.active.take()?;
        for handle in readers {
            let _ = handle.join();
        }
        if let Ok(mut guard) = self.logs.lock()
            && let Some(disk) = guard.disk.as_mut()
        {
            disk.flush();
        }
        Some((action, started.elapsed(), status))
    }
}

fn spawn_pipe_reader<R: std::io::Read + Send + 'static>(
    pipe: R,
    logs: Arc<Mutex<LogBuffer>>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut reader = BufReader::new(pipe);
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let trimmed = line.trim_end_matches(&['\r', '\n'][..]).to_owned();
                    let mut guard = logs.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(disk) = guard.disk.as_mut() {
                        disk.write_line(&trimmed);
                    }
                    if guard.lines.len() >= MAX_CONSOLE_LINES {
                        guard.lines.pop_front();
                    }
                    guard.lines.push_back(trimmed);
                }
            }
        }
    })
}
