//! Typed scene models, persistent overlay preferences, and the
//! "Smoked Obsidian & Lucia Terracotta" palette shared across `overlay` and
//! `larp-hle` UI builders.

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};

/// Smoked Obsidian glass base tint (`#0D0D0F`, neutral charcoal, zero blue cast).
pub const PALETTE_OBSIDIAN: [u8; 3] = [0x0D, 0x0D, 0x0F];
/// Exclusive primary focus accent: Lucia Terracotta (`#D9785F`).
pub const PALETTE_TERRACOTTA: [u8; 3] = [0xD9, 0x78, 0x5F];
/// Primary values and headings: Warm Alabaster (`#F0EFEA`).
pub const PALETTE_ALABASTER: [u8; 3] = [0xF0, 0xEF, 0xEA];
/// Secondary labels: Stone Grey (`#96999E`).
pub const PALETTE_STONE: [u8; 3] = [0x96, 0x99, 0x9E];
/// Muted metadata and tier index: Ash (`#64676E`).
pub const PALETTE_ASH: [u8; 3] = [0x64, 0x67, 0x6E];
/// CPU curve and `< 60%` core load: Desaturated Steel (`#89A4BE`).
pub const PALETTE_STEEL: [u8; 3] = [0x89, 0xA4, 0xBE];
/// GPU curve, GPU limit, `>= 85%` core load, spikes, active log dot: Brake-Light Vermilion (`#DF5A57`).
pub const PALETTE_VERMILION: [u8; 3] = [0xDF, 0x5A, 0x57];
/// Healthy / `now` / `CAP`: Calm Sage (`#57C48F`).
pub const PALETTE_SAGE: [u8; 3] = [0x57, 0xC4, 0x8F];
/// Warning / `next start` / `now, resets` / `CPU` limit / `60–84%` core load: Ochre Brass (`#E09F4B`).
pub const PALETTE_BRASS: [u8; 3] = [0xE0, 0x9F, 0x4B];

/// Desaturated, harmonized VRAM pool dot colors on Smoked Obsidian.
pub const POOL_COLOR_TEXTURES: [u8; 3] = [0xD0, 0x8E, 0x52];
pub const POOL_COLOR_COPIES: [u8; 3] = [0x5C, 0xB6, 0x7C];
pub const POOL_COLOR_STREAMED: [u8; 3] = [0x60, 0x92, 0xCE];
pub const POOL_COLOR_GEOMETRY: [u8; 3] = [0x9C, 0x7A, 0xCC];
pub const POOL_COLOR_UNNAMED: [u8; 3] = [0x86, 0x8E, 0x9A];
pub const POOL_COLOR_FREE: [u8; 3] = [0x54, 0x5E, 0x6C];
pub const POOL_COLOR_RAYTRACING: [u8; 3] = [0xCC, 0x62, 0x74];
pub const POOL_COLOR_FED_HEAP: [u8; 3] = [0xCA, 0xB2, 0x5C];
pub const POOL_COLOR_BIND: [u8; 3] = [0x52, 0xB0, 0xAC];
pub const POOL_COLOR_OTHER: [u8; 3] = [0x7E, 0x83, 0x8E];
pub const POOL_COLOR_GENERATED: [u8; 3] = [0x6E, 0xBE, 0x96];

/// 4-state `F3` overlay cycle: `Off -> CompactBar -> Standard -> Expert -> Off`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum PerfTier {
    Off = 0,
    CompactBar = 1,
    Standard = 2,
    Expert = 3,
}

impl PerfTier {
    pub const fn from_u8(v: u8) -> Self {
        match v % 4 {
            1 => Self::CompactBar,
            2 => Self::Standard,
            3 => Self::Expert,
            _ => Self::Off,
        }
    }

    pub const fn next(self) -> Self {
        Self::from_u8((self as u8 + 1) % 4)
    }

    pub fn from_setting(raw: Option<&str>) -> Option<Self> {
        let trimmed = raw?.trim().to_ascii_lowercase();
        match trimmed.as_str() {
            "0" | "off" | "false" | "no" | "none" => Some(Self::Off),
            "bar" | "compact" | "tier1" | "t1" => Some(Self::CompactBar),
            "1" | "on" | "true" | "yes" | "2" | "standard" | "tier2" | "t2" => Some(Self::Standard),
            "3" | "expert" | "diag" | "diagnostics" | "tier3" | "t3" => Some(Self::Expert),
            _ => None,
        }
    }

    pub const fn as_setting(self) -> &'static str {
        match self {
            Self::Off => "0",
            Self::CompactBar => "bar",
            Self::Standard => "2",
            Self::Expert => "3",
        }
    }
}

/// Expert HUD (Tier 3) card docking layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ExpertLayout {
    /// Diagnostic card docked immediately right of the Standard HUD at top-left.
    Adjacent = 0,
    /// Standard HUD at top-left and Diagnostic card at top-right.
    Split = 1,
}

impl ExpertLayout {
    pub const fn from_u8(v: u8) -> Self {
        if v == 1 { Self::Split } else { Self::Adjacent }
    }

    pub fn from_setting(raw: Option<&str>) -> Self {
        match raw.map(str::trim).unwrap_or("").to_ascii_lowercase().as_str() {
            "split" | "1" => Self::Split,
            _ => Self::Adjacent,
        }
    }

    pub const fn as_setting(self) -> &'static str {
        match self {
            Self::Split => "split",
            Self::Adjacent => "adjacent",
        }
    }
}

static INTERFACE_BLUR: AtomicBool = AtomicBool::new(true);
static EXPERT_LAYOUT: AtomicU8 = AtomicU8::new(ExpertLayout::Adjacent as u8);
static TELEMETRY_LOG_ON: AtomicBool = AtomicBool::new(false);
static TELEMETRY_LOG_STARTED_MS: AtomicU64 = AtomicU64::new(0);

/// Whether frosted Kawase blur is enabled for Tier 2, Tier 3, and Settings Modal.
/// Default ON; Tier 1 Compact Bar always remains blur-off.
pub fn interface_blur_on() -> bool {
    INTERFACE_BLUR.load(Ordering::Acquire)
}

pub fn set_interface_blur(on: bool) {
    INTERFACE_BLUR.store(on, Ordering::Release);
}

pub fn expert_layout() -> ExpertLayout {
    ExpertLayout::from_u8(EXPERT_LAYOUT.load(Ordering::Acquire))
}

pub fn set_expert_layout(layout: ExpertLayout) {
    EXPERT_LAYOUT.store(layout as u8, Ordering::Release);
}

/// Opt-in CSV telemetry logging state (NEVER persisted as `on` across restarts).
pub fn telemetry_logging_on() -> bool {
    TELEMETRY_LOG_ON.load(Ordering::Acquire)
}

pub fn set_telemetry_logging_state(on: bool, elapsed_secs: u64) {
    TELEMETRY_LOG_ON.store(on, Ordering::Release);
    TELEMETRY_LOG_STARTED_MS.store(if on { elapsed_secs } else { 0 }, Ordering::Release);
}

pub fn telemetry_logging_secs() -> u64 {
    TELEMETRY_LOG_STARTED_MS.load(Ordering::Relaxed)
}

static TELEMETRY_LOG_PATH: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

pub fn set_telemetry_logging_path(path: Option<String>) {
    *TELEMETRY_LOG_PATH.lock().unwrap_or_else(|e| e.into_inner()) = path;
}

pub fn telemetry_logging_path() -> Option<String> {
    TELEMETRY_LOG_PATH.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn default_telemetry_log_dir_display() -> String {
    if let Ok(dir) = std::env::var("LARP_PERF_LOG_DIR")
        && !dir.trim().is_empty()
    {
        return dir;
    }
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("logs").display().to_string()))
        .unwrap_or_else(|| "logs".to_owned())
}

/// Semantic accent category for pills, metrics, and spikes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Accent {
    Primary,
    Secondary,
    Muted,
    Healthy,
    Warning,
    Critical,
    Cpu,
    Focus,
    Generated,
    Rgb([u8; 3]),
}

impl Accent {
    pub const fn rgb(self) -> [u8; 3] {
        match self {
            Self::Primary => PALETTE_ALABASTER,
            Self::Secondary => PALETTE_STONE,
            Self::Muted => PALETTE_ASH,
            Self::Healthy => PALETTE_SAGE,
            Self::Warning => PALETTE_BRASS,
            Self::Critical => PALETTE_VERMILION,
            Self::Cpu => PALETTE_STEEL,
            Self::Focus => PALETTE_TERRACOTTA,
            Self::Generated => POOL_COLOR_GENERATED,
            Self::Rgb(c) => c,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct VramPoolItem {
    pub label: String,
    pub size_text: String,
    pub share: f32,
    pub color: [u8; 3],
    pub is_unnamed: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PerfScene {
    pub tier: PerfTier,
    pub layout: ExpertLayout,
    pub blur: bool,
    pub fps_text: String,
    pub gen_fps_text: Option<String>,
    pub frame_ms_text: String,
    pub cpu_pct: Option<f32>,
    pub cpu_pct_text: String,
    pub cpu_ms_text: String,
    pub gpu_pct: Option<f32>,
    pub gpu_pct_text: String,
    pub gpu_ms_text: String,
    pub ram_text: String,
    pub bar_vram_text: String,
    pub vram_text: String,
    pub vram_over_budget: bool,
    pub low_1_fps: String,
    pub low_1_ms: String,
    pub low_01_fps: String,
    pub low_01_ms: String,
    pub longest_fps: String,
    pub longest_ms: String,
    pub limit_label: String,
    pub limit_accent: Accent,
    pub frame_gen_text: Option<String>,
    pub frametime_samples: Vec<f32>,
    pub frametime_top_ms: f32,
    pub cpu_samples: Vec<f32>,
    pub gpu_samples: Vec<f32>,
    pub gpu_samples_real: bool,
    pub dual_top_ms: f32,
    pub io_samples: Vec<f32>,
    pub io_top_mbs: f32,
    pub io_mbs_text: String,
    pub vram_budget_share: Option<f32>,
    pub vram_pools: Vec<VramPoolItem>,
    pub shared_text: Option<String>,
    pub shared_over: bool,
    pub stream_text: Option<String>,
    pub stream_fixed: bool,
    pub pipelines_text: String,
    pub compiling_text: Option<String>,
    pub build_label: Option<String>,
    /// Per-logical-core utilization (`0.0..=100.0`), populated ONLY in Tier 3.
    pub core_loads: Vec<f32>,
    pub phys_cores: usize,
    pub log_cores: usize,
    pub peak_core_text: String,
    pub diag_gfx_ms: String,
    pub diag_cmp_ms: String,
    pub diag_prep_ms: String,
    pub diag_ds_hit: String,
    pub diag_ds_workers: String,
    pub diag_pipelines: String,
    pub denoise_row: Option<String>,
    pub logging_active: bool,
    pub logging_elapsed_secs: u64,
    pub log_path_text: Option<String>,
    /// Labels localized via `larp_core::i18n`.
    pub lbl_1p_low: String,
    pub lbl_01p_low: String,
    pub lbl_longest: String,
    pub lbl_limit: String,
    pub lbl_frame_gen: String,
    pub lbl_shared: String,
    pub lbl_stream: String,
    pub lbl_pipelines: String,
    pub lbl_compiling: String,
    pub lbl_diag_title: String,
    pub lbl_cpu_vs_gpu: String,
    pub lbl_streaming_io: String,
    pub lbl_per_core: String,
    pub lbl_breakdown: String,
    pub lbl_primary_limit: String,
    pub lbl_gfx_queue: String,
    pub lbl_cmp_queue: String,
    pub lbl_cpu_prep: String,
    pub lbl_ds_hit: String,
    pub lbl_ds_workers: String,
    pub lbl_log_off: String,
    pub lbl_log_active: String,
    /// Localized single-word FPS suffix (`fps`).
    pub lbl_fps_unit: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuTiming {
    Now,
    NowResets,
    NextStart,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MenuInputDevice {
    #[default]
    Xbox,
    PlayStation,
    KeyCaps,
}

impl MenuInputDevice {
    pub const fn badge_label(self) -> &'static str {
        match self {
            Self::Xbox => "XBOX",
            Self::PlayStation => "PS",
            Self::KeyCaps => "KB+M",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum MenuControl {
    Switch(bool),
    Stepper { value: String },
    Action { value: String },
    Keybind { value: String, listening: bool, conflict: bool },
}

#[derive(Clone, Debug, PartialEq)]
pub enum MenuRowKind {
    Section { title: String, folded: Option<bool> },
    Option {
        label: String,
        control: MenuControl,
        dim: bool,
        selected: bool,
        hovered: bool,
        pending: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuCategoryItem {
    pub label: String,
    pub selected: bool,
    pub conflict: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuPromptItem {
    pub keys: String,
    pub action: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuChoiceItem {
    pub label: String,
    pub current: bool,
    pub selected: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MenuScene {
    pub title: String,
    pub subtitle: String,
    pub version_badge: String,
    pub input_device: MenuInputDevice,
    pub tabs: Vec<String>,
    pub active_tab: usize,
    pub pad: bool,
    pub blur: bool,
    pub peek: bool,
    pub text_scale: f32,
    pub search_query: String,
    pub search_placeholder: String,
    pub search_focused: bool,
    pub search_count: Option<(usize, usize)>,
    pub source_caption: String,
    /// Single-word timing pill (`NOW` / `RESETS` / `RESTART`) + explanation shown in
    /// the upper status strip ONLY when a setting is hovered or focused.
    pub effect_pill: Option<(String, MenuTiming)>,
    pub effect_text: Option<String>,
    pub fold_all_label: Option<String>,
    /// Populated when the Controls tab is in 2-pane mode.
    pub categories: Vec<MenuCategoryItem>,
    pub categories_focused: bool,
    pub filter_pills: Vec<(String, bool)>,
    pub find_key_label: Option<(String, bool)>,
    pub undo_label: Option<String>,
    pub reset_cat_label: Option<String>,
    pub rows: Vec<MenuRowKind>,
    pub scroll_frac: f32,
    pub visible_fraction: f32,
    pub has_scrollbar: bool,
    pub help_title: String,
    pub help_text: String,
    pub status_line: Option<(String, Accent)>,
    pub empty_text: Option<String>,
    pub prompts: Vec<MenuPromptItem>,
    pub counter_text: String,
    /// Title shown in the active dropdown picker sub-modal header.
    pub picker_title: Option<String>,
    /// Active dropdown choices overlay (when user opens a choice picker).
    pub choices: Vec<MenuChoiceItem>,
    /// Reset confirmation dialog.
    pub ask_reset: Option<(String, String, String, String)>,
    /// Map row index in `rows` -> logical item index in `State` for hitboxes.
    pub row_item_indices: Vec<Option<usize>>,
}

/// Interactive hit-target IDs emitted by the GPU layout pass and consumed by
/// `larp_hle::settings::pointer`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiHitKind {
    Tab(usize),
    PrevTab,
    NextTab,
    Search,
    SearchClear,
    FoldAll,
    Category(usize),
    Row(usize),
    Value(usize),
    StepLeft(usize),
    StepRight(usize),
    Choice(usize),
    Filter(usize),
    FindKey,
    Undo,
    ResetCategory,
    ResetYes,
    ResetNo,
    ModalBody,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UiHitRect {
    /// Normalized `[x0, y0, x1, y1]` in `[0.0, 1.0]` backbuffer coordinates.
    pub rect: [f32; 4],
    pub kind: UiHitKind,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UiScrollTrack {
    pub x0: f32,
    pub x1: f32,
    pub y0: f32,
    pub y1: f32,
    pub thumb: f32,
}

#[derive(Clone, Debug, Default)]
pub struct MenuHitLayout {
    pub rects: Vec<UiHitRect>,
    pub scrollbar: Option<UiScrollTrack>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn perf_tier_cycle_and_setting_mapping_round_trip() {
        assert_eq!(PerfTier::Off.next(), PerfTier::CompactBar);
        assert_eq!(PerfTier::CompactBar.next(), PerfTier::Standard);
        assert_eq!(PerfTier::Standard.next(), PerfTier::Expert);
        assert_eq!(PerfTier::Expert.next(), PerfTier::Off);

        assert_eq!(PerfTier::from_setting(Some("0")), Some(PerfTier::Off));
        assert_eq!(PerfTier::from_setting(Some("bar")), Some(PerfTier::CompactBar));
        assert_eq!(PerfTier::from_setting(Some("1")), Some(PerfTier::Standard));
        assert_eq!(PerfTier::from_setting(Some("on")), Some(PerfTier::Standard));
        assert_eq!(PerfTier::from_setting(Some("2")), Some(PerfTier::Standard));
        assert_eq!(PerfTier::from_setting(Some("3")), Some(PerfTier::Expert));
        assert_eq!(PerfTier::from_setting(Some("expert")), Some(PerfTier::Expert));
    }

    #[test]
    fn telemetry_logging_never_starts_enabled() {
        assert!(!telemetry_logging_on());
    }
}
