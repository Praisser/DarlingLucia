use std::collections::VecDeque;
use std::env;
use std::fs;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
use windows::Win32::Graphics::Direct3D12::{
    D3D12_FEATURE_D3D12_OPTIONS16, D3D12_FEATURE_DATA_D3D12_OPTIONS16, D3D12CreateDevice,
    ID3D12Device,
};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory4};

use crate::config::Settings;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const MAX_CONSOLE_LINES: usize = 600;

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
        // SAFETY: requests the default hardware D3D12 adapter and queries standard DXGI/D3D12 descriptors.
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

    pub fn summary(&self) -> String {
        let bar = match self.gpu_upload {
            Some(true) => "GPU Upload Heaps: ON",
            Some(false) => "GPU Upload Heaps: OFF",
            None => "GPU Upload Heaps: Unknown",
        };
        let tier = if self.mib > 0 && self.mib <= 8704 {
            "Recommended: Series S"
        } else if self.mib > 8704 {
            "Recommended: Series X"
        } else {
            "Recommended: Auto"
        };
        format!("{}  |  {} MiB VRAM  |  {}  |  {}", self.name, self.mib, bar, tier)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Play,
    Preload,
    GetD3d12,
    GetDlss,
    GetFsr,
    ZipLogs,
}

impl Action {
    pub fn label(self) -> &'static str {
        match self {
            Self::Play => "Play",
            Self::Preload => "Preload Shaders",
            Self::GetD3d12 => "Setup D3D12",
            Self::GetDlss => "Setup DLSS",
            Self::GetFsr => "Setup FSR",
            Self::ZipLogs => "Zip Logs",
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
    for c in candidates {
        if c.is_file() {
            return Some(c);
        }
    }
    None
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
    active: Option<(Child, Action, Vec<std::thread::JoinHandle<()>>)>,
    logs: Arc<Mutex<LogBuffer>>,
}

impl Session {
    pub fn new() -> Self {
        Self {
            active: None,
            logs: Arc::new(Mutex::new(LogBuffer::default())),
        }
    }

    pub fn running(&self) -> bool {
        self.active.is_some()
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

    pub fn snapshot(&self) -> String {
        let guard = self.logs.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = String::new();
        for line in &guard.lines {
            out.push_str(line);
            out.push_str("\r\n");
        }
        out
    }

    pub fn start(&mut self, action: Action, settings: &Settings, config_path: &Path) -> Result<()> {
        ensure!(!self.running(), "Wait for the current task to finish first.");
        let root = config_path.parent().context("launcher directory")?;
        let runtime = resolve_runtime(root, settings)
            .context("Could not find DarlingLucia.exe. Use Browse to select it.")?;

        settings.save(config_path)?;

        let mut command = Command::new(&runtime);
        let work_dir = runtime.parent().unwrap_or(root);
        command
            .current_dir(work_dir)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW);

        // Portable bundle support: reuse local `cache/` and `data/` folders if present beside launcher.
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
                    "Missing D3D12\\D3D12Core.dll beside runtime. Click 'Setup D3D12' once to install the Agility SDK."
                );
                let title_path = resolve_game_dir(root, settings)
                    .context("Select the title folder or title executable first.")?;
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
            "[DarlingLucia Launcher] Running {} ({})",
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
        self.active = Some((child, action, readers));
        Ok(())
    }

    pub fn poll(&mut self) -> Option<(Action, Result<ExitStatus>)> {
        let status = match self.active.as_mut() {
            Some((child, _, _)) => match child.try_wait() {
                Ok(Some(status)) => Ok(status),
                Ok(None) => return None,
                Err(err) => Err(err.into()),
            },
            None => return None,
        };
        let (_, action, readers) = self.active.take()?;
        for handle in readers {
            let _ = handle.join();
        }
        if let Ok(mut guard) = self.logs.lock()
            && let Some(disk) = guard.disk.as_mut()
        {
            disk.flush();
        }
        Some((action, status))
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
