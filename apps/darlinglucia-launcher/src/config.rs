use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

pub const CONFIG_NAME: &str = "darlinglucia-launcher.ini";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preset {
    Auto,
    SeriesSDlssQuality,
    SeriesSDlssPerf,
    SeriesSNative,
    SeriesX1440pDlss,
    SeriesX4kNative,
    Custom,
}

impl Preset {
    pub const ALL: [Self; 7] = [
        Self::Auto,
        Self::SeriesSDlssQuality,
        Self::SeriesSDlssPerf,
        Self::SeriesSNative,
        Self::SeriesX1440pDlss,
        Self::SeriesX4kNative,
        Self::Custom,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::SeriesSDlssQuality => "series-s-dlss-quality",
            Self::SeriesSDlssPerf => "series-s-dlss-perf",
            Self::SeriesSNative => "series-s-native",
            Self::SeriesX1440pDlss => "series-x-1440p-dlss",
            Self::SeriesX4kNative => "series-x-4k-native",
            Self::Custom => "custom",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto (Recommended for GPU)",
            Self::SeriesSDlssQuality => "Series S · 1080p · DLSS Quality (8 GB GPUs)",
            Self::SeriesSDlssPerf => "Series S · 1080p · DLSS Performance (Max FPS)",
            Self::SeriesSNative => "Series S · 1080p · Native (AMD / Intel)",
            Self::SeriesX1440pDlss => "Series X · 1440p · DLSS Quality (12 GB+ GPUs)",
            Self::SeriesX4kNative => "Series X · 4K · Native (16 GB+ GPUs)",
            Self::Custom => "Custom",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Auto => "Picks Series S / Series X and upscaler automatically from detected GPU & VRAM.",
            Self::SeriesSDlssQuality => "Balanced visuals and VRAM headroom for 8 GB NVIDIA GPUs (2500 MB auto stream cap).",
            Self::SeriesSDlssPerf => "Highest sustained FPS on 8 GB NVIDIA GPUs with clean visuals.",
            Self::SeriesSNative => "Built-in title temporal upscaler; works on AMD Radeon, Intel Arc, and NVIDIA.",
            Self::SeriesX1440pDlss => "Higher detail profile with DLSS Quality for 10–12 GB+ NVIDIA GPUs.",
            Self::SeriesX4kNative => "Full Series X native rendering for 16 GB+ VRAM cards.",
            Self::Custom => "Uses your manual console, upscaler, frame-gen, and budget choices below.",
        }
    }

    pub fn from_key(s: &str) -> Self {
        match s.trim() {
            "auto" => Self::Auto,
            "series-s-dlss-quality" => Self::SeriesSDlssQuality,
            "series-s-dlss-perf" => Self::SeriesSDlssPerf,
            "series-s-native" => Self::SeriesSNative,
            "series-x-1440p-dlss" => Self::SeriesX1440pDlss,
            "series-x-4k-native" => Self::SeriesX4kNative,
            _ => Self::Custom,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub preset: Preset,
    pub game_dir: PathBuf,
    pub runtime_exe: PathBuf,
    pub console: String,
    pub resolution: String,
    pub upscaler: String,
    pub framegen: String,
    pub fg_type: String,
    pub fps: u32,
    pub stream_budget_mb: u64,
    pub ray_tracing: bool,
    pub skip_intro: bool,
    pub dynres: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            preset: Preset::Auto,
            game_dir: PathBuf::new(),
            runtime_exe: PathBuf::new(),
            console: "series-s".to_owned(),
            resolution: "1080p".to_owned(),
            upscaler: "quality".to_owned(),
            framegen: "off".to_owned(),
            fg_type: "auto".to_owned(),
            fps: 60,
            stream_budget_mb: 0,
            ray_tracing: true,
            skip_intro: false,
            dynres: false,
        }
    }
}

impl Settings {
    pub fn apply_preset(&mut self, preset: Preset, gpu_vram_mib: u64, is_nvidia: bool) {
        self.preset = preset;
        let effective = match preset {
            Preset::Auto => {
                if gpu_vram_mib > 0 && gpu_vram_mib <= 8704 {
                    if is_nvidia {
                        Preset::SeriesSDlssQuality
                    } else {
                        Preset::SeriesSNative
                    }
                } else if gpu_vram_mib >= 15000 && !is_nvidia {
                    Preset::SeriesX4kNative
                } else if is_nvidia {
                    Preset::SeriesX1440pDlss
                } else {
                    Preset::SeriesSNative
                }
            }
            other => other,
        };
        match effective {
            Preset::SeriesSDlssQuality => {
                self.console = "series-s".to_owned();
                self.resolution = "1080p".to_owned();
                self.upscaler = "quality".to_owned();
                self.framegen = "off".to_owned();
                self.fps = 60;
                self.stream_budget_mb = 0;
                self.ray_tracing = true;
            }
            Preset::SeriesSDlssPerf => {
                self.console = "series-s".to_owned();
                self.resolution = "1080p".to_owned();
                self.upscaler = "performance".to_owned();
                self.framegen = "off".to_owned();
                self.fps = 60;
                self.stream_budget_mb = 0;
                self.ray_tracing = true;
            }
            Preset::SeriesSNative => {
                self.console = "series-s".to_owned();
                self.resolution = "1080p".to_owned();
                self.upscaler = "off".to_owned();
                self.framegen = "off".to_owned();
                self.fps = 60;
                self.stream_budget_mb = 0;
                self.ray_tracing = true;
            }
            Preset::SeriesX1440pDlss => {
                self.console = "series-x".to_owned();
                self.resolution = "1440p".to_owned();
                self.upscaler = "quality".to_owned();
                self.framegen = "off".to_owned();
                self.fps = 60;
                self.stream_budget_mb = 0;
                self.ray_tracing = true;
            }
            Preset::SeriesX4kNative => {
                self.console = "series-x".to_owned();
                self.resolution = "4k".to_owned();
                self.upscaler = "off".to_owned();
                self.framegen = "off".to_owned();
                self.fps = 60;
                self.stream_budget_mb = 0;
                self.ray_tracing = true;
            }
            Preset::Auto | Preset::Custom => {}
        }
    }

    pub fn load(path: &Path) -> Result<Option<Self>> {
        if !path.is_file() {
            return Ok(None);
        }
        let text = fs::read_to_string(path)
            .with_context(|| format!("reading launcher settings from {}", path.display()))?;
        Ok(Some(Self::parse(&text)))
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, self.serialize())
            .with_context(|| format!("saving launcher settings to {}", path.display()))
    }

    pub fn parse(text: &str) -> Self {
        let mut s = Self::default();
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with(';') || line.starts_with('[') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let k = k.trim();
            let v = v.trim();
            match k {
                "preset" => s.preset = Preset::from_key(v),
                "game_dir" => s.game_dir = PathBuf::from(v),
                "runtime_exe" => s.runtime_exe = PathBuf::from(v),
                "console" if matches!(v, "series-s" | "series-x") => s.console = v.to_owned(),
                "resolution" if !v.is_empty() => s.resolution = v.to_owned(),
                "upscaler" if !v.is_empty() => s.upscaler = v.to_owned(),
                "framegen" if !v.is_empty() => s.framegen = v.to_owned(),
                "fg_type" if !v.is_empty() => s.fg_type = v.to_owned(),
                "fps" => {
                    if let Ok(n) = v.parse::<u32>() {
                        s.fps = n;
                    }
                }
                "stream_budget_mb" => {
                    if let Ok(n) = v.parse::<u64>() {
                        s.stream_budget_mb = n;
                    }
                }
                "ray_tracing" => s.ray_tracing = parse_bool(v, s.ray_tracing),
                "skip_intro" => s.skip_intro = parse_bool(v, s.skip_intro),
                "dynres" => s.dynres = parse_bool(v, s.dynres),
                _ => {}
            }
        }
        s
    }

    pub fn serialize(&self) -> String {
        format!(
            "# DarlingLucia v2 Launcher configuration\n\
             preset = {}\n\
             game_dir = {}\n\
             runtime_exe = {}\n\
             console = {}\n\
             resolution = {}\n\
             upscaler = {}\n\
             framegen = {}\n\
             fg_type = {}\n\
             fps = {}\n\
             stream_budget_mb = {}\n\
             ray_tracing = {}\n\
             skip_intro = {}\n\
             dynres = {}\n",
            self.preset.key(),
            self.game_dir.display(),
            self.runtime_exe.display(),
            self.console,
            self.resolution,
            self.upscaler,
            self.framegen,
            self.fg_type,
            self.fps,
            self.stream_budget_mb,
            self.ray_tracing,
            self.skip_intro,
            self.dynres,
        )
    }

    /// Build CLI arguments for `DarlingLucia.exe play [exe] ...`.
    /// When `image` is `None`, the runtime resolves the executable from `LARP_GAME_DIR`
    /// via `MicrosoftGame.config`.
    pub fn build_play_args(&self, image: Option<&Path>, preload_only: bool) -> Vec<String> {
        let mut args = vec!["play".to_owned()];
        if let Some(exe) = image {
            args.push(exe.to_string_lossy().into_owned());
        }
        if self.console == "series-s" {
            args.push("--series-s".to_owned());
        }
        if !self.resolution.is_empty() && !self.resolution.eq_ignore_ascii_case("auto") {
            args.push("--res".to_owned());
            args.push(self.resolution.clone());
        }
        if !self.upscaler.is_empty() {
            args.push("--dlss".to_owned());
            args.push(self.upscaler.clone());
        }
        if !self.framegen.is_empty() && !self.framegen.eq_ignore_ascii_case("off") {
            args.push("--framegen".to_owned());
            args.push(self.framegen.clone());
            if !self.fg_type.is_empty() && !self.fg_type.eq_ignore_ascii_case("auto") {
                args.push("--fg-type".to_owned());
                args.push(self.fg_type.clone());
            }
        } else {
            args.push("--framegen".to_owned());
            args.push("off".to_owned());
        }
        if self.fps > 0 {
            args.push("--fps".to_owned());
            args.push(self.fps.to_string());
        }
        if self.stream_budget_mb > 0 {
            args.push("--stream-budget".to_owned());
            args.push(self.stream_budget_mb.to_string());
        }
        if !self.ray_tracing {
            args.push("--set".to_owned());
            args.push("LARP_RT=0".to_owned());
        }
        if self.skip_intro {
            args.push("--set".to_owned());
            args.push("LARP_SKIP_INTRO=1".to_owned());
        }
        if self.dynres {
            args.push("--set".to_owned());
            args.push("LARP_DYNRES=1".to_owned());
        }
        if preload_only {
            args.push("--preload".to_owned());
        }
        args
    }
}

fn parse_bool(v: &str, default: bool) -> bool {
    match v.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => true,
        "0" | "false" | "no" | "off" => false,
        _ => default,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip_and_cli_args() {
        let mut s = Settings::default();
        s.apply_preset(Preset::SeriesSDlssQuality, 8192, true);
        s.game_dir = PathBuf::from(r"D:\Titles\SampleTitle");
        s.skip_intro = true;
        s.ray_tracing = false;
        s.stream_budget_mb = 2500;

        let serialized = s.serialize();
        let parsed = Settings::parse(&serialized);
        assert_eq!(parsed, s);

        let args = parsed.build_play_args(Some(Path::new(r"D:\Titles\SampleTitle\title.exe")), false);
        assert!(args.contains(&"play".to_owned()));
        assert!(args.contains(&"--series-s".to_owned()));
        assert!(args.windows(2).any(|w| w == ["--dlss", "quality"]));
        assert!(args.windows(2).any(|w| w == ["--framegen", "off"]));
        assert!(args.windows(2).any(|w| w == ["--stream-budget", "2500"]));
        assert!(args.windows(2).any(|w| w == ["--set", "LARP_RT=0"]));
        assert!(args.windows(2).any(|w| w == ["--set", "LARP_SKIP_INTRO=1"]));
    }

    #[test]
    fn auto_preset_selects_by_vram_and_vendor() {
        let mut nv8 = Settings::default();
        nv8.apply_preset(Preset::Auto, 8192, true);
        assert_eq!(nv8.console, "series-s");
        assert_eq!(nv8.upscaler, "quality");

        let mut amd8 = Settings::default();
        amd8.apply_preset(Preset::Auto, 8192, false);
        assert_eq!(amd8.console, "series-s");
        assert_eq!(amd8.upscaler, "off");

        let mut nv12 = Settings::default();
        nv12.apply_preset(Preset::Auto, 12288, true);
        assert_eq!(nv12.console, "series-x");
        assert_eq!(nv12.resolution, "1440p");
        assert_eq!(nv12.upscaler, "quality");

        let mut amd16 = Settings::default();
        amd16.apply_preset(Preset::Auto, 16384, false);
        assert_eq!(amd16.console, "series-x");
        assert_eq!(amd16.resolution, "4k");
        assert_eq!(amd16.upscaler, "off");
    }
}
