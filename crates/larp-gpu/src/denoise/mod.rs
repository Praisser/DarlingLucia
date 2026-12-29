//! Unified 3-backend ray denoiser selector & compute orchestration:
//! - `Off` (Title default — zero allocations, zero extra barriers/queries, 0.00 ms)
//! - `DlssRr` (NVIDIA DLSS Ray Reconstruction via `nvngx_dlssd.dll`)
//! - `NrdReblur` (Embedded DXIL ReBLUR-architecture spatiotemporal compute pipeline)
//! - `FfxDenoiser` (Embedded DXIL AMD FidelityFX Denoiser 1.3-architecture compute pipeline)

pub(crate) mod dlss_rr;
mod ffx;
mod raw;
mod reblur;
pub(crate) mod shaders;

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering::*};
use std::sync::{Arc, Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::barriers::{ACCESS_COPY_DEST, ACCESS_COPY_SOURCE, LAYOUT_SHADER_RESOURCE, around, record_textures};
use crate::host::HostList;

pub(crate) const FLAG_RESET: u32 = 1 << 0;
pub(crate) const FLAG_HAS_DEPTH: u32 = 1 << 1;
pub(crate) const FLAG_HAS_HIT: u32 = 1 << 2;
pub(crate) const FLAG_HAS_MV: u32 = 1 << 3;
pub(crate) const FLAG_HAS_NORMALS: u32 = 1 << 7;
pub(crate) const FLAG_HAS_CAMERA: u32 = 1 << 4;
pub(crate) const FLAG_DEPTH_INV: u32 = 1 << 5;
pub(crate) const FLAG_IN_PLACE: u32 = 1 << 6;

pub(crate) const ALL_SUBRESOURCES: [u32; 6] = [u32::MAX, 0, 0, 0, 0, 0];

const CAMERA_CUT_DISTANCE_SQ: f32 = 25.0; // > 5.0 m jump triggers history reset
const DEFAULT_RING_SLOTS: usize = 4;
const MAX_RING_SLOTS: usize = 32;

const DEFAULT_HEAP: D3D12_HEAP_PROPERTIES = D3D12_HEAP_PROPERTIES {
    Type: D3D12_HEAP_TYPE_DEFAULT,
    CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_UNKNOWN,
    MemoryPoolPreference: D3D12_MEMORY_POOL_UNKNOWN,
    CreationNodeMask: 0,
    VisibleNodeMask: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum RayDenoiserMode {
    #[default]
    Off = 0,
    Raw = 1,
    DlssRr = 2,
    NrdReblur = 3,
    FfxDenoiser = 4,
}

impl RayDenoiserMode {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Raw,
            2 => Self::DlssRr,
            3 => Self::NrdReblur,
            4 => Self::FfxDenoiser,
            _ => Self::Off,
        }
    }

    pub fn from_setting(raw: Option<&str>) -> Option<Self> {
        let s = raw?.trim().to_ascii_lowercase();
        match s.as_str() {
            "0" | "off" | "none" | "title" | "default" => Some(Self::Off),
            "raw" | "no_denoise" | "no-denoise" | "nodenoise" => Some(Self::Raw),
            "dlss_rr" | "dlss-rr" | "rr" => Some(Self::DlssRr),
            "nrd_reblur" | "nrd-reblur" | "reblur" | "nrd" => Some(Self::NrdReblur),
            "ffx" | "ffx_denoiser" | "fidelityfx" | "amd" => Some(Self::FfxDenoiser),
            _ => None,
        }
    }

    pub fn ini_value(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Raw => "raw",
            Self::DlssRr => "dlss_rr",
            Self::NrdReblur => "nrd_reblur",
            Self::FfxDenoiser => "ffx",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Raw => "Raw",
            Self::DlssRr => "DLSS-RR",
            Self::NrdReblur => "ReBLUR",
            Self::FfxDenoiser => "FFX 1.3",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum DlssRrScope {
    #[default]
    Reflections = 0,
    ReflectionsGi = 1,
    Full = 2,
}

impl DlssRrScope {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::ReflectionsGi,
            2 => Self::Full,
            _ => Self::Reflections,
        }
    }

    pub fn from_setting(raw: Option<&str>) -> Option<Self> {
        let s = raw?.trim().to_ascii_lowercase();
        match s.as_str() {
            "reflections" | "refl" | "default" => Some(Self::Reflections),
            "reflections_gi" | "reflections-gi" | "refl_gi" | "gi" => Some(Self::ReflectionsGi),
            "full" | "all" => Some(Self::Full),
            _ => None,
        }
    }

    #[allow(dead_code)]
    pub fn ini_value(self) -> &'static str {
        match self {
            Self::Reflections => "reflections",
            Self::ReflectionsGi => "reflections_gi",
            Self::Full => "full",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum TitleDenoiserBypass {
    #[default]
    AutoSpatial = 0,
    Off = 1,
    Aggressive = 2,
}

impl TitleDenoiserBypass {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Off,
            2 => Self::Aggressive,
            _ => Self::AutoSpatial,
        }
    }

    pub fn from_setting(raw: Option<&str>) -> Option<Self> {
        let s = raw?.trim().to_ascii_lowercase();
        match s.as_str() {
            "spatial" | "auto" | "auto_spatial" | "default" => Some(Self::AutoSpatial),
            "off" | "0" | "keep" | "none" => Some(Self::Off),
            "aggressive" | "all" | "spatial_temporal" => Some(Self::Aggressive),
            _ => None,
        }
    }

    #[allow(dead_code)]
    pub fn ini_value(self) -> &'static str {
        match self {
            Self::AutoSpatial => "spatial",
            Self::Off => "off",
            Self::Aggressive => "aggressive",
        }
    }
}

/// Resolves the initial `RayDenoiserMode` giving explicit `LARP_RAY_DENOISER`
/// strict precedence over legacy `LARP_DLSS_RR` / `LARP_RR`.
pub(crate) fn resolve_mode_from_env(
    ray_denoiser: Option<&str>,
    legacy_dlss_rr: Option<&str>,
    legacy_rr: Option<&str>,
) -> RayDenoiserMode {
    if let Some(m) = RayDenoiserMode::from_setting(ray_denoiser) {
        return m;
    }
    let legacy_on = [legacy_dlss_rr, legacy_rr].into_iter().flatten().any(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "1" | "on" | "true" | "yes"
        )
    });
    if legacy_on {
        RayDenoiserMode::DlssRr
    } else {
        RayDenoiserMode::Off
    }
}

const UNSET: u8 = u8::MAX;
static MODE: AtomicU8 = AtomicU8::new(UNSET);
static EXPLICIT_MODE: AtomicBool = AtomicBool::new(false);
static SCOPE: AtomicU8 = AtomicU8::new(UNSET);
static BYPASS: AtomicU8 = AtomicU8::new(UNSET);
static DENOISE_GPU_MS_X100: AtomicU32 = AtomicU32::new(u32::MAX);
static DENOISE_MODE_ID: AtomicU8 = AtomicU8::new(0);
static SKIPPED_TITLE_PASSES: AtomicU32 = AtomicU32::new(0);
static SAID_REPLACED: [AtomicBool; 5] = [const { AtomicBool::new(false) }; 5];

/// Master gate for automatically enabling DLSS-RR on high-tier RTX GPUs
/// at High/Ultra presets. Kept `false` until live visual A/B completes.
pub const AUTO_DLSS_RR_DEFAULT_ENABLED: bool = false;

/// Returns `true` only when `AUTO_DLSS_RR_DEFAULT_ENABLED` is turned on AND the
/// adapter + graphics preset meet the high-tier RTX threshold (never low/mid
/// GPUs such as RTX 3060 or Low/Medium presets).
#[allow(dead_code)]
pub fn should_auto_enable_dlss_rr(
    adapter_name: &str,
    dedicated_vram_mb: u64,
    graphics_preset: u32,
) -> bool {
    if !AUTO_DLSS_RR_DEFAULT_ENABLED {
        return false;
    }
    auto_dlss_rr_eligible(adapter_name, dedicated_vram_mb, graphics_preset)
}

pub(crate) fn auto_dlss_rr_eligible(
    adapter_name: &str,
    dedicated_vram_mb: u64,
    graphics_preset: u32,
) -> bool {
    // High/Ultra presets only (0=Low, 1=Med, 2=High, 3+=Ultra).
    if graphics_preset < 2 || dedicated_vram_mb < 11_000 {
        return false;
    }
    let name = adapter_name.to_ascii_lowercase();
    if !name.contains("rtx") {
        return false;
    }
    // Strong desktop/laptop flagship classes: 3080+, 4070+, 5070+.
    ["3080", "3090", "4070", "4080", "4090", "5070", "5080", "5090"]
        .iter()
        .any(|tier| name.contains(tier))
}

#[cfg(test)]
#[inline]
pub(crate) fn is_sky_depth(depth: f32, depth_inverted: bool) -> bool {
    if depth_inverted {
        depth <= 1e-5
    } else {
        depth >= 1.0 - 1e-5
    }
}

#[cfg(test)]
#[inline]
pub(crate) fn gloss_to_roughness(gloss: f32) -> f32 {
    (1.0 - gloss.clamp(0.0, 1.0)).clamp(0.0, 1.0)
}

#[cfg(test)]
#[inline]
pub(crate) fn sanitize_hdr_channel(v: f32) -> f32 {
    if v.is_finite() && v > 0.0 {
        v.min(65_000.0)
    } else {
        0.0
    }
}

#[inline]
pub(crate) fn is_dummy_dims(width: u64, height: u32) -> bool {
    width <= 1 || height <= 1
}

#[inline]
fn log_replaced_once(mode: RayDenoiserMode, size: [u32; 2]) {
    let idx = (mode as usize).min(4);
    if !SAID_REPLACED[idx].swap(true, Relaxed) {
        tracing::info!(?mode, ?size, "denoiser: replaced title SpatialFilter pass cleanly");
    }
}

pub(crate) fn has_explicit_mode() -> bool {
    let _ = init_mode();
    EXPLICIT_MODE.load(Acquire)
}

fn init_mode() -> u8 {
    let cur = MODE.load(Acquire);
    if cur != UNSET {
        return cur;
    }
    static INIT: OnceLock<u8> = OnceLock::new();
    let val = *INIT.get_or_init(|| {
        let raw_denoise = std::env::var("LARP_RAY_DENOISER").ok();
        if RayDenoiserMode::from_setting(raw_denoise.as_deref()).is_some() {
            EXPLICIT_MODE.store(true, Release);
        }
        let m = resolve_mode_from_env(
            raw_denoise.as_deref(),
            std::env::var("LARP_DLSS_RR").ok().as_deref(),
            std::env::var("LARP_RR").ok().as_deref(),
        );
        DENOISE_MODE_ID.store(m as u8, Relaxed);
        m as u8
    });
    let _ = MODE.compare_exchange(UNSET, val, Release, Acquire);
    MODE.load(Acquire)
}

pub fn mode() -> RayDenoiserMode {
    RayDenoiserMode::from_u8(init_mode())
}

pub fn set_mode(next: RayDenoiserMode) {
    EXPLICIT_MODE.store(true, Release);
    crate::rr::reset_refusal_latch();
    let prev = RayDenoiserMode::from_u8(MODE.swap(next as u8, AcqRel));
    DENOISE_MODE_ID.store(next as u8, Relaxed);
    if prev != next {
        if next == RayDenoiserMode::Off || next == RayDenoiserMode::Raw {
            if next == RayDenoiserMode::Off {
                DENOISE_GPU_MS_X100.store(u32::MAX, Relaxed);
            }
            release_all_histories();
            crate::rr::ask(Some(false));
        } else if next == RayDenoiserMode::DlssRr {
            reblur::release();
            ffx::release();
            reset_camera_history();
            crate::rr::ask(Some(true));
        } else {
            dlss_rr::release();
            crate::rr::ask(Some(false));
            if next == RayDenoiserMode::NrdReblur {
                ffx::release();
            } else {
                reblur::release();
            }
            reset_camera_history();
        }
        tracing::info!(from = ?prev, to = ?next, "denoiser: mode switched");
    }
}

pub fn dlss_rr_scope() -> DlssRrScope {
    let cur = SCOPE.load(Acquire);
    if cur != UNSET {
        return DlssRrScope::from_u8(cur);
    }
    let val = DlssRrScope::from_setting(std::env::var("LARP_DLSS_RR_SCOPE").ok().as_deref())
        .unwrap_or_default() as u8;
    let _ = SCOPE.compare_exchange(UNSET, val, Release, Acquire);
    DlssRrScope::from_u8(SCOPE.load(Acquire))
}

pub fn set_dlss_rr_scope(scope: DlssRrScope) {
    SCOPE.store(scope as u8, Release);
    tracing::info!(?scope, "denoiser: DLSS-RR scope updated");
}

pub fn bypass_mode() -> TitleDenoiserBypass {
    let cur = BYPASS.load(Acquire);
    if cur != UNSET {
        return TitleDenoiserBypass::from_u8(cur);
    }
    let val = TitleDenoiserBypass::from_setting(std::env::var("LARP_DENOISE_SKIP_TITLE").ok().as_deref())
        .unwrap_or_default() as u8;
    let _ = BYPASS.compare_exchange(UNSET, val, Release, Acquire);
    TitleDenoiserBypass::from_u8(BYPASS.load(Acquire))
}

pub fn set_bypass_mode(bypass: TitleDenoiserBypass) {
    BYPASS.store(bypass as u8, Release);
    tracing::info!(?bypass, "denoiser: title denoiser bypass policy updated");
}

/// Live telemetry for `overlay/perf.rs` and the `F1/F10` upper hover strip.
/// Returns `(mode, Some(gpu_ms))` when active and a timing sample has landed.
pub fn telemetry() -> (RayDenoiserMode, Option<f32>) {
    let m = RayDenoiserMode::from_u8(DENOISE_MODE_ID.load(Relaxed));
    if m == RayDenoiserMode::Off {
        return (m, None);
    }
    let raw = DENOISE_GPU_MS_X100.load(Relaxed);
    let ms = (raw != u32::MAX).then_some(raw as f32 / 100.0);
    (m, ms)
}

/// Availability diagnostic shown when `DLSS-RR` cannot run on the active GPU/upscaler.
pub fn dlss_rr_unavailable_reason() -> Option<String> {
    dlss_rr::unavailability_reason()
}

/// Short human-readable status line for the `F1/F10` upper hover strip.
pub fn hover_status() -> String {
    let (m, ms) = telemetry();
    match m {
        RayDenoiserMode::Off => "Title built-in denoisers active (0.00 ms extra, 0 extra VRAM).".to_owned(),
        RayDenoiserMode::Raw => match ms {
            Some(v) => format!("Raw (No Denoise) active · {v:.2} ms (title spatial blur bypassed, 0 extra VRAM)."),
            None => "Raw (No Denoise) active (title spatial blur bypassed, 0 extra VRAM).".to_owned(),
        },
        RayDenoiserMode::DlssRr => {
            if let Some(reason) = dlss_rr::unavailability_reason() {
                reason
            } else if let Some(v) = ms {
                format!("DLSS Ray Reconstruction (DLSS-RR) active · {v:.2} ms (preset {}, resets NGX history on switch).", crate::rr::preset_letter())
            } else {
                format!("DLSS Ray Reconstruction (DLSS-RR) active · preset {} · waiting for first RT frame.", crate::rr::preset_letter())
            }
        }
        RayDenoiserMode::NrdReblur => match ms {
            Some(v) => format!("NRD ReBLUR active · {v:.2} ms (all GPUs & upscalers)."),
            None => "NRD ReBLUR active (embedded DXIL, all GPUs & upscalers).".to_owned(),
        },
        RayDenoiserMode::FfxDenoiser => match ms {
            Some(v) => format!("FidelityFX 1.3 active · {v:.2} ms (reflections + shadows)."),
            None => "FidelityFX 1.3 active (embedded DXIL, reflections + shadows).".to_owned(),
        },
    }
}

/// Releases every transient history texture, descriptor ring, and GPU timer immediately.
pub(crate) fn release_all_histories() {
    reblur::release();
    ffx::release();
    dlss_rr::release();
    timer_release();
    *CAMERA.lock().unwrap_or_else(|e| e.into_inner()) = CameraTracker::default();
}

// ============================================================================
// Title denoiser pass classification & safe bypass policy
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TitlePass {
    SpatialFilterStd,
    SpatialFilter,
    TemporalResolve2,
    TemporalResolve1Alpha,
    GiTemporal,
    ShadowPoisson,
    ShadowPoissonPacked,
    ShadowLdsPacked,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BypassAction {
    KeepTitle,
    TapOnly,
    PassThroughRaw,
    ReplaceWithReblur,
    ReplaceWithFfxRefl,
    ReplaceWithFfxShadow,
    SkipTitleAfterViewExtract,
}

pub(crate) fn classify_title_pass(hash: &str, name: &str) -> Option<TitlePass> {
    match hash {
        "63381c3250b287fa" => Some(TitlePass::SpatialFilterStd),
        "ff6fdf23ce0b9048" => Some(TitlePass::SpatialFilter),
        "71883e40620a567a" => Some(TitlePass::TemporalResolve2),
        "34992f2b65a789a5" => Some(TitlePass::TemporalResolve1Alpha),
        "34fb51b8a0312e82" => Some(TitlePass::GiTemporal),
        "0ea6fac38d096770" => Some(TitlePass::ShadowLdsPacked),
        _ => {
            if crate::rt_shadow_denoise::is_poisson_shadow_name(name) {
                Some(TitlePass::ShadowPoisson)
            } else if crate::rt_shadow_denoise::is_poisson_packed_name(name) {
                Some(TitlePass::ShadowPoissonPacked)
            } else {
                None
            }
        }
    }
}

/// Pure bypass decision preserving strict safety invariants:
/// - `Off` mode ALWAYS returns `KeepTitle`.
/// - `AutoSpatial` NEVER skips `TemporalResolve2_Opaque_FrameStatistics`.
/// - `Aggressive` skips `TemporalResolve2` only when no frame-stat UAV is bound downstream.
pub(crate) fn bypass_decision(
    pass: TitlePass,
    mode: RayDenoiserMode,
    bypass: TitleDenoiserBypass,
    has_frame_stat_uav: bool,
) -> BypassAction {
    if mode == RayDenoiserMode::Off {
        return BypassAction::KeepTitle;
    }
    match pass {
        TitlePass::GiTemporal => {
            if mode == RayDenoiserMode::DlssRr {
                BypassAction::TapOnly
            } else {
                BypassAction::KeepTitle
            }
        }
        TitlePass::SpatialFilterStd | TitlePass::SpatialFilter => {
            match mode {
                RayDenoiserMode::Off => BypassAction::KeepTitle,
                RayDenoiserMode::Raw => BypassAction::PassThroughRaw,
                RayDenoiserMode::NrdReblur => BypassAction::ReplaceWithReblur,
                RayDenoiserMode::FfxDenoiser => BypassAction::ReplaceWithFfxRefl,
                RayDenoiserMode::DlssRr => {
                    if bypass == TitleDenoiserBypass::Off {
                        BypassAction::TapOnly
                    } else {
                        BypassAction::PassThroughRaw
                    }
                }
            }
        }
        TitlePass::TemporalResolve2 | TitlePass::TemporalResolve1Alpha => {
            if bypass == TitleDenoiserBypass::Aggressive
                && !has_frame_stat_uav
                && (mode != RayDenoiserMode::DlssRr || dlss_rr_scope() == DlssRrScope::Full)
            {
                BypassAction::SkipTitleAfterViewExtract
            } else {
                BypassAction::KeepTitle
            }
        }
        TitlePass::ShadowPoisson => {
            if mode == RayDenoiserMode::Raw {
                BypassAction::PassThroughRaw
            } else if bypass == TitleDenoiserBypass::Off {
                BypassAction::KeepTitle
            } else if mode == RayDenoiserMode::FfxDenoiser {
                BypassAction::ReplaceWithFfxShadow
            } else {
                BypassAction::KeepTitle
            }
        }
        TitlePass::ShadowPoissonPacked | TitlePass::ShadowLdsPacked => {
            // Packed integer shadow masks keep the title shader (with `/9` fix on PoissonPacked)
            // so we never reinterpret bit-packed penumbra fields as linear floats.
            BypassAction::KeepTitle
        }
    }
}

// ============================================================================
// Camera matrix & temporal history reset tracker
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct CameraState {
    pub prev_view_proj: [[f32; 4]; 4],
    pub inv_curr_view_proj: [[f32; 4]; 4],
    pub cam_pos: [f32; 3],
    pub has_camera: bool,
    pub frame_index: u32,
    pub reset: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct CameraTracker {
    prev_wtv: Option<[[f32; 4]; 4]>,
    prev_vtc: Option<[[f32; 4]; 4]>,
    prev_pos: Option<[f32; 3]>,
    last_mode: RayDenoiserMode,
    last_size: [u32; 2],
    last_frame: u64,
    frame_index: u32,
    reset_frames_left: u8,
}

impl Default for CameraTracker {
    fn default() -> Self {
        Self {
            prev_wtv: None,
            prev_vtc: None,
            prev_pos: None,
            last_mode: RayDenoiserMode::Off,
            last_size: [0, 0],
            last_frame: u64::MAX,
            frame_index: 0,
            reset_frames_left: 2,
        }
    }
}

impl CameraTracker {
    pub(crate) fn advance(
        &mut self,
        mode: RayDenoiserMode,
        size: [u32; 2],
        frame: u64,
        view: Option<crate::rr::View>,
        view_to_clip: Option<[[f32; 4]; 4]>,
    ) -> CameraState {
        let mut reset = self.reset_frames_left > 0;
        if self.last_mode != mode || self.last_size != size {
            reset = true;
            self.reset_frames_left = 2;
            self.prev_wtv = None;
            self.prev_vtc = None;
            self.prev_pos = None;
        }
        if let (Some(prev_pos), Some(v)) = (self.prev_pos, view) {
            let dx = v.position[0] - prev_pos[0];
            let dy = v.position[1] - prev_pos[1];
            let dz = v.position[2] - prev_pos[2];
            if dx * dx + dy * dy + dz * dz > CAMERA_CUT_DISTANCE_SQ {
                reset = true;
                self.reset_frames_left = 2;
            }
        }
        if let (Some(prev_wtv), Some(v)) = (self.prev_wtv, view) {
            // Check sudden camera forward-axis flip (row 2 of rotation block).
            let dot = prev_wtv[2][0] * v.world_to_view[2][0]
                + prev_wtv[2][1] * v.world_to_view[2][1]
                + prev_wtv[2][2] * v.world_to_view[2][2];
            if dot < 0.0 {
                reset = true;
                self.reset_frames_left = 2;
            }
        }

        let (prev_view_proj, inv_curr_view_proj, cam_pos, has_camera) = match (view, view_to_clip) {
            (Some(v), Some(vtc)) => {
                let curr_vp = mat4_mul(v.world_to_view, vtc);
                let prev_vp = match (self.prev_wtv, self.prev_vtc) {
                    (Some(pwtv), Some(pvtc)) => mat4_mul(pwtv, pvtc),
                    _ => curr_vp,
                };
                if let Some(inv_vp) = mat4_inverse(curr_vp) {
                    (prev_vp, inv_vp, v.position, true)
                } else {
                    (identity(), identity(), v.position, false)
                }
            }
            _ => (identity(), identity(), [0.0; 3], false),
        };

        if self.last_frame != frame {
            self.last_frame = frame;
            self.frame_index = self.frame_index.wrapping_add(1);
            if self.reset_frames_left > 0 {
                self.reset_frames_left -= 1;
            }
            if let Some(v) = view {
                self.prev_wtv = Some(v.world_to_view);
                self.prev_pos = Some(v.position);
            }
            if let Some(vtc) = view_to_clip {
                self.prev_vtc = Some(vtc);
            }
        }
        self.last_mode = mode;
        self.last_size = size;

        CameraState { prev_view_proj, inv_curr_view_proj, cam_pos, has_camera, frame_index: self.frame_index, reset }
    }
}

static CAMERA: Mutex<CameraTracker> = Mutex::new(CameraTracker {
    prev_wtv: None,
    prev_vtc: None,
    prev_pos: None,
    last_mode: RayDenoiserMode::Off,
    last_size: [0, 0],
    last_frame: u64::MAX,
    frame_index: 0,
    reset_frames_left: 2,
});

pub(crate) fn reset_camera_history() {
    *CAMERA.lock().unwrap_or_else(|e| e.into_inner()) = CameraTracker::default();
}

const fn identity() -> [[f32; 4]; 4] {
    [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

fn mat4_mul(a: [[f32; 4]; 4], b: [[f32; 4]; 4]) -> [[f32; 4]; 4] {
    let mut out = [[0.0f32; 4]; 4];
    for r in 0..4 {
        for c in 0..4 {
            out[r][c] = (0..4).map(|k| a[r][k] * b[k][c]).sum();
        }
    }
    out
}

fn mat4_inverse(m: [[f32; 4]; 4]) -> Option<[[f32; 4]; 4]> {
    let a = [
        m[0][0], m[0][1], m[0][2], m[0][3],
        m[1][0], m[1][1], m[1][2], m[1][3],
        m[2][0], m[2][1], m[2][2], m[2][3],
        m[3][0], m[3][1], m[3][2], m[3][3],
    ];
    let mut inv = [0.0f64; 16];
    let f = |i: usize| f64::from(a[i]);

    inv[0] = f(5)*f(10)*f(15) - f(5)*f(11)*f(14) - f(9)*f(6)*f(15) + f(9)*f(7)*f(14) + f(13)*f(6)*f(11) - f(13)*f(7)*f(10);
    inv[4] = -f(4)*f(10)*f(15) + f(4)*f(11)*f(14) + f(8)*f(6)*f(15) - f(8)*f(7)*f(14) - f(12)*f(6)*f(11) + f(12)*f(7)*f(10);
    inv[8] = f(4)*f(9)*f(15) - f(4)*f(11)*f(13) - f(8)*f(5)*f(15) + f(8)*f(7)*f(13) + f(12)*f(5)*f(11) - f(12)*f(7)*f(9);
    inv[12] = -f(4)*f(9)*f(14) + f(4)*f(10)*f(13) + f(8)*f(5)*f(14) - f(8)*f(6)*f(13) - f(12)*f(5)*f(10) + f(12)*f(6)*f(9);
    inv[1] = -f(1)*f(10)*f(15) + f(1)*f(11)*f(14) + f(9)*f(2)*f(15) - f(9)*f(3)*f(14) - f(13)*f(2)*f(11) + f(13)*f(3)*f(10);
    inv[5] = f(0)*f(10)*f(15) - f(0)*f(11)*f(14) - f(8)*f(2)*f(15) + f(8)*f(3)*f(14) + f(12)*f(2)*f(11) - f(12)*f(3)*f(10);
    inv[9] = -f(0)*f(9)*f(15) + f(0)*f(11)*f(13) + f(8)*f(1)*f(15) - f(8)*f(3)*f(13) - f(12)*f(1)*f(11) + f(12)*f(3)*f(9);
    inv[13] = f(0)*f(9)*f(14) - f(0)*f(10)*f(13) - f(8)*f(1)*f(14) + f(8)*f(2)*f(13) + f(12)*f(1)*f(10) - f(12)*f(2)*f(9);
    inv[2] = f(1)*f(6)*f(15) - f(1)*f(7)*f(14) - f(5)*f(2)*f(15) + f(5)*f(3)*f(14) + f(13)*f(2)*f(7) - f(13)*f(3)*f(6);
    inv[6] = -f(0)*f(6)*f(15) + f(0)*f(7)*f(14) + f(4)*f(2)*f(15) - f(4)*f(3)*f(14) - f(12)*f(2)*f(7) + f(12)*f(3)*f(6);
    inv[10] = f(0)*f(5)*f(15) - f(0)*f(7)*f(13) - f(4)*f(1)*f(15) + f(4)*f(3)*f(13) + f(12)*f(1)*f(7) - f(12)*f(3)*f(5);
    inv[14] = -f(0)*f(5)*f(14) + f(0)*f(6)*f(13) + f(4)*f(1)*f(14) - f(4)*f(2)*f(13) - f(12)*f(1)*f(6) + f(12)*f(2)*f(5);
    inv[3] = -f(1)*f(6)*f(11) + f(1)*f(7)*f(10) + f(5)*f(2)*f(11) - f(5)*f(3)*f(10) - f(9)*f(2)*f(7) + f(9)*f(3)*f(6);
    inv[7] = f(0)*f(6)*f(11) - f(0)*f(7)*f(10) - f(4)*f(2)*f(11) + f(4)*f(3)*f(10) + f(8)*f(2)*f(7) - f(8)*f(3)*f(6);
    inv[11] = -f(0)*f(5)*f(11) + f(0)*f(7)*f(9) + f(4)*f(1)*f(11) - f(4)*f(3)*f(9) - f(8)*f(1)*f(7) + f(8)*f(3)*f(5);
    inv[15] = f(0)*f(5)*f(10) - f(0)*f(6)*f(9) - f(4)*f(1)*f(10) + f(4)*f(2)*f(9) + f(8)*f(1)*f(6) - f(8)*f(2)*f(5);

    let det = f(0) * inv[0] + f(1) * inv[4] + f(2) * inv[8] + f(3) * inv[12];
    if !det.is_finite() || det.abs() < 1e-12 {
        return None;
    }
    let idet = 1.0 / det;
    let mut out = [[0.0f32; 4]; 4];
    for r in 0..4 {
        for c in 0..4 {
            out[r][c] = (inv[r * 4 + c] * idet) as f32;
        }
    }
    Some(out)
}

// ============================================================================
// Shared D3D12 compute helpers (descriptor ring, pipelines, timestamp timer)
// ============================================================================

pub(crate) struct Pipeline {
    pub root: ID3D12RootSignature,
    pub pso: ID3D12PipelineState,
}

// SAFETY: D3D12 root signatures and PSOs are immutable & free-threaded.
unsafe impl Send for Pipeline {}
unsafe impl Sync for Pipeline {}

impl Pipeline {
    pub(crate) fn from_dxil(device: &ID3D12Device, code: &[u8], name: &str) -> Result<Self, String> {
        if !shaders::is_valid_dxil_container(code) {
            return Err(format!("{name}: embedded DXIL blob is empty or invalid"));
        }
        // SAFETY: validated DXIL container with embedded `RTS0` root signature.
        unsafe {
            let root: ID3D12RootSignature = device
                .CreateRootSignature(0, code)
                .map_err(|e| format!("{name} CreateRootSignature: {e}"))?;
            let pso: ID3D12PipelineState = device
                .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                    ..Default::default()
                })
                .map_err(|e| format!("{name} CreateComputePipelineState: {e}"))?;
            Ok(Self { root, pso })
        }
    }
}

pub(crate) struct DescriptorRing {
    per_slot: u32,
    name: &'static str,
    heap: Option<ID3D12DescriptorHeap>,
    tokens: Vec<Arc<()>>,
    next: usize,
}

// SAFETY: D3D12 descriptor heaps are free-threaded; reached under mutexes.
unsafe impl Send for DescriptorRing {}

impl DescriptorRing {
    pub(crate) fn new(per_slot: u32, name: &'static str) -> Self {
        Self { per_slot, name, heap: None, tokens: Vec::new(), next: 0 }
    }

    pub(crate) fn take(&mut self, list: &HostList, device: &ID3D12Device) -> Result<(ID3D12DescriptorHeap, usize), String> {
        if let Some(heap) = &self.heap {
            let len = self.tokens.len();
            if let Some(slot) = (0..len).map(|i| (self.next + i) % len).find(|&s| Arc::strong_count(&self.tokens[s]) == 1) {
                std::sync::atomic::fence(Acquire);
                self.next = (slot + 1) % len;
                list.hold(Box::new(self.tokens[slot].clone()));
                return Ok((heap.clone(), slot));
            }
        }
        let slots = if self.tokens.is_empty() { DEFAULT_RING_SLOTS } else { self.tokens.len() * 2 };
        if slots > MAX_RING_SLOTS {
            return Err(format!("{} descriptor ring exhausted ({MAX_RING_SLOTS} slots in flight)", self.name));
        }
        let heap: ID3D12DescriptorHeap = unsafe {
            device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                NumDescriptors: slots as u32 * self.per_slot,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                ..Default::default()
            })
        }
        .map_err(|e| format!("{} CreateDescriptorHeap: {e}", self.name))?;
        self.tokens = (0..slots).map(|_| Arc::new(())).collect();
        self.next = 1 % slots;
        self.heap = Some(heap.clone());
        list.hold(Box::new(self.tokens[0].clone()));
        Ok((heap, 0))
    }
}

pub(crate) fn create_rw_texture(device: &ID3D12Device, size: [u32; 2], format: DXGI_FORMAT) -> Result<ID3D12Resource, String> {
    let mut tex: Option<ID3D12Resource> = None;
    unsafe {
        device.CreateCommittedResource(
            &DEFAULT_HEAP,
            D3D12_HEAP_FLAG_NONE,
            &D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Width: u64::from(size[0]),
                Height: size[1],
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: format,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                ..Default::default()
            },
            D3D12_RESOURCE_STATE_ALL_SHADER_RESOURCE,
            None,
            &mut tex,
        )
    }
    .map_err(|e| format!("denoiser CreateCommittedResource {}x{}: {e}", size[0], size[1]))?;
    let tex = tex.ok_or_else(|| "denoiser CreateCommittedResource returned null".to_owned())?;
    crate::hostmem::committed(crate::hostmem::Pool::RayReconstruction, &DEFAULT_HEAP, &tex);
    Ok(tex)
}

pub(crate) fn srv_2d_desc(format: DXGI_FORMAT) -> D3D12_SHADER_RESOURCE_VIEW_DESC {
    D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: format,
        ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            Texture2D: D3D12_TEX2D_SRV { MipLevels: 1, PlaneSlice: 0, ..Default::default() },
        },
    }
}

pub(crate) fn null_srv_desc(format: DXGI_FORMAT) -> D3D12_SHADER_RESOURCE_VIEW_DESC {
    srv_2d_desc(format)
}

pub(crate) fn uav_2d_desc(format: DXGI_FORMAT) -> D3D12_UNORDERED_ACCESS_VIEW_DESC {
    D3D12_UNORDERED_ACCESS_VIEW_DESC {
        Format: format,
        ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
        Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_UAV::default() },
    }
}

pub(crate) fn safe_hit_srv_format(fmt: DXGI_FORMAT) -> DXGI_FORMAT {
    match fmt.0 {
        39..=41 => DXGI_FORMAT_R32_FLOAT,
        53 | 54 => DXGI_FORMAT_R16_FLOAT,
        _ => fmt,
    }
}

pub(crate) fn safe_depth_srv_format(fmt: DXGI_FORMAT) -> DXGI_FORMAT {
    match fmt.0 {
        39..=41 => DXGI_FORMAT_R32_FLOAT,
        19..=21 => DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS,
        44..=46 => DXGI_FORMAT_R24_UNORM_X8_TYPELESS,
        53 | 55 | 56 => DXGI_FORMAT_R16_UNORM,
        _ => fmt,
    }
}

pub(crate) fn safe_color_srv_format(fmt: DXGI_FORMAT) -> DXGI_FORMAT {
    match fmt.0 {
        9 => DXGI_FORMAT_R16G16B16A16_FLOAT,
        1 => DXGI_FORMAT_R32G32B32A32_FLOAT,
        23 => DXGI_FORMAT_R10G10B10A2_UNORM,
        27 => DXGI_FORMAT_R8G8B8A8_UNORM,
        _ => fmt,
    }
}

pub(crate) fn can_uav_color_target(tex: &ID3D12Resource) -> Option<DXGI_FORMAT> {
    // SAFETY: live D3D12 resource.
    let desc = unsafe { tex.GetDesc() };
    if (desc.Flags.0 & D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS.0) == 0 {
        return None;
    }
    match desc.Format.0 {
        29 | 91 => None, // sRGB formats cannot bind as UAV
        9 => Some(DXGI_FORMAT_R16G16B16A16_FLOAT),
        1 => Some(DXGI_FORMAT_R32G32B32A32_FLOAT),
        23 => Some(DXGI_FORMAT_R10G10B10A2_UNORM),
        27 => Some(DXGI_FORMAT_R8G8B8A8_UNORM),
        2 | 10 | 24 | 26 | 28 => Some(desc.Format),
        _ => None,
    }
}

pub(crate) fn can_uav_shadow_target(tex: &ID3D12Resource) -> Option<DXGI_FORMAT> {
    // SAFETY: live D3D12 resource.
    let desc = unsafe { tex.GetDesc() };
    if (desc.Flags.0 & D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS.0) == 0 {
        return None;
    }
    match desc.Format.0 {
        39 | 40 => Some(DXGI_FORMAT_R32_FLOAT),
        53 | 55 => Some(DXGI_FORMAT_R16_FLOAT),
        60 => Some(DXGI_FORMAT_R8_UNORM),
        41 | 54 | 56 | 61 => Some(desc.Format),
        _ => None,
    }
}

pub(crate) fn copy_resource_into(raw: &ID3D12GraphicsCommandList, src: &ID3D12Resource, src_layout: u32, dst: &ID3D12Resource) {
    let [se, sl] = around(src, ALL_SUBRESOURCES, src_layout, ACCESS_COPY_SOURCE);
    let [de, dl] = around(dst, ALL_SUBRESOURCES, LAYOUT_SHADER_RESOURCE, ACCESS_COPY_DEST);
    record_textures(raw, &[se, de]);
    unsafe { raw.CopyResource(dst, src); }
    record_textures(raw, &[sl, dl]);
}

pub(crate) struct PassInputs<'a> {
    pub size: [u32; 2],
    pub noisy: &'a ID3D12Resource,
    pub noisy_layout: u32,
    pub target: &'a ID3D12Resource,
    pub target_layout: u32,
    pub normals_rough: &'a ID3D12Resource,
    pub depth: Option<&'a ID3D12Resource>,
    pub depth_layout: Option<u32>,
    pub hit: Option<&'a ID3D12Resource>,
    pub hit_layout: Option<u32>,
    pub mv: Option<&'a ID3D12Resource>,
    pub mv_layout: Option<u32>,
    pub mv_scale: [f32; 2],
    pub depth_inverted: bool,
    pub prev_view_proj: [[f32; 4]; 4],
    pub inv_curr_view_proj: [[f32; 4]; 4],
    pub cam_pos: [f32; 3],
    pub has_camera: bool,
    pub frame_index: u32,
    pub reset: bool,
}

pub(crate) struct ShadowInputs<'a> {
    pub size: [u32; 2],
    pub noisy: &'a ID3D12Resource,
    pub noisy_layout: u32,
    pub target: &'a ID3D12Resource,
    pub target_layout: u32,
    pub depth: Option<&'a ID3D12Resource>,
    pub depth_layout: Option<u32>,
    pub normals_rough: Option<&'a ID3D12Resource>,
    pub reset: bool,
}

// ============================================================================
// Lightweight 4-slot D3D12 timestamp pair ring (active ONLY when mode != Off)
// ============================================================================

const TIMER_SLOTS: usize = 4;

struct GpuTimer {
    heap: ID3D12QueryHeap,
    readback: ID3D12Resource,
    tokens: [Arc<()>; TIMER_SLOTS],
    written: [bool; TIMER_SLOTS],
    next: usize,
    freq: u64,
}

// SAFETY: D3D12 query heap and readback buffer are reached under `TIMER`.
unsafe impl Send for GpuTimer {}

static TIMER: Mutex<Option<GpuTimer>> = Mutex::new(None);

fn timer_release() {
    if let Some(old) = TIMER.lock().unwrap_or_else(|e| e.into_inner()).take() {
        crate::host::retire_release(4096, old);
    }
}

fn timer_ensure(device: &ID3D12Device, host: &crate::host::Host) -> Option<GpuTimer> {
    let (_, freq) = host.queue_clock(crate::queues::GRAPHICS)?;
    if freq == 0 {
        return None;
    }
    let mut heap: Option<ID3D12QueryHeap> = None;
    unsafe {
        device.CreateQueryHeap(
            &D3D12_QUERY_HEAP_DESC {
                Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP,
                Count: (TIMER_SLOTS * 2) as u32,
                NodeMask: 0,
            },
            &mut heap,
        )
    }
    .ok()?;
    let heap = heap?;
    let readback_props = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_READBACK,
        CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_UNKNOWN,
        MemoryPoolPreference: D3D12_MEMORY_POOL_UNKNOWN,
        CreationNodeMask: 0,
        VisibleNodeMask: 0,
    };
    let mut readback: Option<ID3D12Resource> = None;
    unsafe {
        device.CreateCommittedResource(
            &readback_props,
            D3D12_HEAP_FLAG_NONE,
            &D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                Width: (TIMER_SLOTS * 2 * std::mem::size_of::<u64>()) as u64,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: DXGI_FORMAT_UNKNOWN,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                ..Default::default()
            },
            D3D12_RESOURCE_STATE_COPY_DEST,
            None,
            &mut readback,
        )
    }
    .ok()?;
    Some(GpuTimer {
        heap,
        readback: readback?,
        tokens: std::array::from_fn(|_| Arc::new(())),
        written: [false; TIMER_SLOTS],
        next: 0,
        freq,
    })
}

pub(crate) fn with_gpu_timer<R>(list: &HostList, mode: RayDenoiserMode, body: impl FnOnce() -> R) -> R {
    if mode == RayDenoiserMode::Off {
        return body();
    }
    let Some(host) = crate::host::host() else {
        return body();
    };
    let slot_opt = {
        let mut guard = TIMER.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            *guard = timer_ensure(&host.device, host);
        }
        guard.as_mut().and_then(|t| {
            let idx = t.next;
            if Arc::strong_count(&t.tokens[idx]) != 1 {
                return None;
            }
            if t.written[idx] {
                let byte_off = idx * 2 * std::mem::size_of::<u64>();
                let mut ptr = std::ptr::null_mut();
                let range = D3D12_RANGE { Begin: byte_off, End: byte_off + 16 };
                if unsafe { t.readback.Map(0, Some(&range), Some(&mut ptr)) }.is_ok() && !ptr.is_null() {
                    let vals = unsafe { std::slice::from_raw_parts(ptr.cast::<u8>().add(byte_off).cast::<u64>(), 2) };
                    if vals[1] >= vals[0] && t.freq > 0 {
                        let ms = ((vals[1] - vals[0]) as f64 * 1000.0) / t.freq as f64;
                        let x100 = (ms * 100.0).round().clamp(0.0, 99999.0) as u32;
                        DENOISE_GPU_MS_X100.store(x100, Relaxed);
                        DENOISE_MODE_ID.store(mode as u8, Relaxed);
                    }
                    unsafe { t.readback.Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 })) };
                }
            }
            t.next = (idx + 1) % TIMER_SLOTS;
            t.written[idx] = true;
            let token = t.tokens[idx].clone();
            list.hold(Box::new(token));
            Some((t.heap.clone(), t.readback.clone(), idx))
        })
    };

    let Some((heap, readback, idx)) = slot_opt else {
        return body();
    };
    list.keep(&heap);
    list.keep(&readback);
    let q0 = (idx * 2) as u32;
    let raw = list.raw();
    unsafe { raw.EndQuery(&heap, D3D12_QUERY_TYPE_TIMESTAMP, q0); }
    let out = body();
    unsafe {
        raw.EndQuery(&heap, D3D12_QUERY_TYPE_TIMESTAMP, q0 + 1);
        raw.ResolveQueryData(&heap, D3D12_QUERY_TYPE_TIMESTAMP, q0, 2, &readback, (idx * 16) as u64);
    }
    out
}

// ============================================================================
// Reflection & shadow interception entry points called from `draw.rs`
// ============================================================================

pub(crate) fn is_color_reflection_format(fmt: i32) -> bool {
    matches!(fmt, 2 | 10 | 26 | 28)
}

pub(crate) fn is_float_shadow_format(fmt: i32) -> bool {
    matches!(fmt, 41 | 54 | 56 | 61)
}

pub(crate) fn note_gi_seen() {
    dlss_rr::note_gi_pass(crate::queue::presented() + 1);
}

#[allow(dead_code)]
pub(crate) fn skipped_title_passes() -> u32 {
    SKIPPED_TITLE_PASSES.load(Relaxed)
}

#[derive(Clone, Copy)]
struct UpscaleFrame {
    mv_res: usize,
    view_to_clip: Option<[[f32; 4]; 4]>,
    mv_scale: [f32; 2],
    depth_inverted: bool,
    frame: u64,
}

static UPSCALE_FRAME: Mutex<Option<UpscaleFrame>> = Mutex::new(None);
static REJECT_LOGGED: [AtomicBool; 5] = [const { AtomicBool::new(false) }; 5];

pub(crate) fn log_reject_once(mode: RayDenoiserMode, reason: &str) {
    let idx = (mode as usize).min(4);
    if !REJECT_LOGGED[idx].swap(true, Relaxed) {
        tracing::info!(?mode, reason, "denoiser: SpatialFilter not replaced on this frame");
    }
}

pub(crate) fn note_upscale_frame(
    mv_res: usize,
    view_to_clip: Option<[[f32; 4]; 4]>,
    mv_scale: [f32; 2],
    depth_inverted: bool,
) {
    if !crate::rr::any_external_denoiser() {
        return;
    }
    let now = crate::queue::presented() + 1;
    *UPSCALE_FRAME.lock().unwrap_or_else(|e| e.into_inner()) = Some(UpscaleFrame {
        mv_res,
        view_to_clip,
        mv_scale,
        depth_inverted,
        frame: now,
    });
}

pub(crate) fn try_run_reflection(
    list: &HostList,
    action: BypassAction,
    noisy_title: usize,
    target_title: usize,
    hit_title: Option<usize>,
) -> bool {
    let now = crate::queue::presented() + 1;
    let mode = mode();
    if matches!(action, BypassAction::TapOnly) {
        if mode == RayDenoiserMode::DlssRr {
            dlss_rr::note_raw_reflection(noisy_title, now);
        }
        return false;
    }
    if matches!(action, BypassAction::SkipTitleAfterViewExtract) {
        SKIPPED_TITLE_PASSES.fetch_add(1, Relaxed);
        return true;
    }
    if matches!(action, BypassAction::PassThroughRaw) {
        if mode == RayDenoiserMode::DlssRr {
            dlss_rr::note_raw_reflection(noisy_title, now);
        }
        let (Some(noisy_copy), Some(target_copy)) = (
            crate::resource::host_copy(noisy_title as crate::object::This),
            crate::resource::host_copy(target_title as crate::object::This),
        ) else {
            return false;
        };
        let (Some(noisy_layout), Some(target_layout)) = (
            list.layout_of_now(&noisy_copy, 0),
            list.layout_of_now(&target_copy, 0),
        ) else {
            return false;
        };
        let nd = unsafe { noisy_copy.texture.GetDesc() };
        let size = [nd.Width as u32, nd.Height];
        let run = || raw::record_passthrough(list, &noisy_copy.texture, noisy_layout, &target_copy.texture, target_layout);
        let res = if mode == RayDenoiserMode::Raw {
            with_gpu_timer(list, mode, run)
        } else {
            run()
        };
        return match res {
            Ok(()) => {
                log_replaced_once(mode, size);
                SKIPPED_TITLE_PASSES.fetch_add(1, Relaxed);
                true
            }
            Err(why) => {
                log_reject_once(mode, &why);
                false
            }
        };
    }
    if !matches!(action, BypassAction::ReplaceWithReblur | BypassAction::ReplaceWithFfxRefl) {
        return false;
    }

    let (Some(noisy_copy), Some(target_copy)) = (
        crate::resource::host_copy(noisy_title as crate::object::This),
        crate::resource::host_copy(target_title as crate::object::This),
    ) else {
        log_reject_once(mode, "missing_host_copy");
        return false;
    };
    let (Some(noisy_layout), Some(target_layout)) = (
        list.layout_of_now(&noisy_copy, 0),
        list.layout_of_now(&target_copy, 0),
    ) else {
        log_reject_once(mode, "missing_resource_layout");
        return false;
    };
    let nd = unsafe { noisy_copy.texture.GetDesc() };
    let td = unsafe { target_copy.texture.GetDesc() };
    // Silently skip 1x1 dummy SpatialFilter dispatches so they never log false rejections.
    if is_dummy_dims(nd.Width, nd.Height) || is_dummy_dims(td.Width, td.Height) {
        return false;
    }
    if nd.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D
        || td.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D
        || nd.Width != td.Width
        || nd.Height != td.Height
        || nd.SampleDesc.Count != 1
        || td.SampleDesc.Count != 1
        || !is_color_reflection_format(nd.Format.0)
        || !is_color_reflection_format(td.Format.0)
    {
        log_reject_once(mode, &format!("unsupported_format_or_dims({},{})", nd.Format.0, td.Format.0));
        return false;
    }
    if can_uav_color_target(&target_copy.texture).is_none() {
        log_reject_once(mode, "no_uav");
        return false;
    }
    let size = [nd.Width as u32, nd.Height];
    let Some((normals_rough, depth_opt, view_opt)) = crate::rr::latest_denoise_guides(list, size) else {
        log_reject_once(mode, "gbuffer_not_captured");
        return false;
    };

    let hit_copy = hit_title.and_then(|r| crate::resource::host_copy(r as crate::object::This));
    let hit_layout = hit_copy.as_ref().and_then(|c| list.layout_of_now(c, 0));
    let depth_layout = depth_opt.as_ref().and_then(|c| list.layout_of_now(c, 0));
    // Frame-0 / missing-guide guard: require depth and specular hitT to be bound and tracked
    // before replacing the title SpatialFilter pass.
    if depth_opt.is_none() || depth_layout.is_none() {
        log_reject_once(mode, "missing_depth");
        return false;
    }
    if hit_copy.is_none() || hit_layout.is_none() {
        log_reject_once(mode, "missing_hit");
        return false;
    }
    let upscale = *UPSCALE_FRAME.lock().unwrap_or_else(|e| e.into_inner());
    let fresh_upscale = upscale.filter(|u| now.saturating_sub(u.frame) <= 4);
    let mv_copy = fresh_upscale
        .filter(|u| u.mv_res != 0)
        .and_then(|u| crate::resource::host_copy(u.mv_res as crate::object::This));
    let mv_layout = mv_copy.as_ref().and_then(|c| list.layout_of_now(c, 0));
    let mv_scale = fresh_upscale.map_or([1.0, 1.0], |u| u.mv_scale);
    // Title uses Reversed-Z (0.0 = far sky, 1.0 = near camera); default inverted when stale/missing.
    let depth_inverted = fresh_upscale.is_none_or(|u| u.depth_inverted);
    let vtc = fresh_upscale.and_then(|u| u.view_to_clip);

    let mut guard = CAMERA.lock().unwrap_or_else(|e| e.into_inner());
    let cam = guard.advance(mode, size, now, view_opt, vtc);
    drop(guard);

    let inputs = PassInputs {
        size,
        noisy: &noisy_copy.texture,
        noisy_layout,
        target: &target_copy.texture,
        target_layout,
        normals_rough: &normals_rough,
        depth: depth_opt.as_ref().filter(|_| depth_layout.is_some()).map(|c| &c.texture),
        depth_layout,
        hit: hit_copy.as_ref().filter(|_| hit_layout.is_some()).map(|c| &c.texture),
        hit_layout,
        mv: mv_copy.as_ref().filter(|_| mv_layout.is_some()).map(|c| &c.texture),
        mv_layout,
        mv_scale,
        depth_inverted,
        prev_view_proj: cam.prev_view_proj,
        inv_curr_view_proj: cam.inv_curr_view_proj,
        cam_pos: cam.cam_pos,
        has_camera: cam.has_camera,
        frame_index: cam.frame_index,
        reset: cam.reset,
    };

    let res = with_gpu_timer(list, mode, || match action {
        BypassAction::ReplaceWithReblur => reblur::record(list, &inputs),
        BypassAction::ReplaceWithFfxRefl => ffx::record_reflection(list, &inputs),
        _ => unreachable!(),
    });
    match res {
        Ok(()) => {
            log_replaced_once(mode, size);
            SKIPPED_TITLE_PASSES.fetch_add(1, Relaxed);
            true
        }
        Err(why) => {
            static LAST_ERR: Mutex<String> = Mutex::new(String::new());
            let mut last = LAST_ERR.lock().unwrap_or_else(|e| e.into_inner());
            if *last != why {
                tracing::warn!(?mode, "denoiser: falling back to title pass ({why})");
                why.clone_into(&mut last);
            }
            false
        }
    }
}

pub(crate) fn try_run_shadow(
    list: &HostList,
    noisy_title: usize,
    target_title: usize,
) -> bool {
    let mode = mode();
    if !matches!(mode, RayDenoiserMode::FfxDenoiser | RayDenoiserMode::Raw)
        || bypass_mode() == TitleDenoiserBypass::Off
    {
        return false;
    }
    let (Some(noisy_copy), Some(target_copy)) = (
        crate::resource::host_copy(noisy_title as crate::object::This),
        crate::resource::host_copy(target_title as crate::object::This),
    ) else {
        return false;
    };
    let (Some(noisy_layout), Some(target_layout)) = (
        list.layout_of_now(&noisy_copy, 0),
        list.layout_of_now(&target_copy, 0),
    ) else {
        return false;
    };
    if mode == RayDenoiserMode::Raw {
        return raw::record_passthrough(list, &noisy_copy.texture, noisy_layout, &target_copy.texture, target_layout).is_ok();
    }
    let nd = unsafe { noisy_copy.texture.GetDesc() };
    let td = unsafe { target_copy.texture.GetDesc() };
    // Silently skip 1x1 dummy SpatialFilter dispatches so they never log false rejections.
    if is_dummy_dims(nd.Width, nd.Height) || is_dummy_dims(td.Width, td.Height) {
        return false;
    }
    if nd.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D
        || td.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D
        || nd.Width != td.Width
        || nd.Height != td.Height
        || !is_float_shadow_format(nd.Format.0)
        || !is_float_shadow_format(td.Format.0)
        || can_uav_shadow_target(&target_copy.texture).is_none()
    {
        return false;
    }
    let size = [nd.Width as u32, nd.Height];
    let guides = crate::rr::latest_denoise_guides(list, size);
    let (normals_rough, depth_opt) = match guides {
        Some((n, d, _)) => (Some(n), d),
        None => (None, None),
    };
    let depth_layout = depth_opt.as_ref().and_then(|c| list.layout_of_now(c, 0));
    let now = crate::queue::presented() + 1;
    let cam = {
        let mut tracker = CAMERA.lock().unwrap_or_else(|e| e.into_inner());
        tracker.advance(RayDenoiserMode::FfxDenoiser, size, now, None, None)
    };
    let inputs = ShadowInputs {
        size,
        noisy: &noisy_copy.texture,
        noisy_layout,
        target: &target_copy.texture,
        target_layout,
        depth: depth_opt.as_ref().filter(|_| depth_layout.is_some()).map(|c| &c.texture),
        depth_layout,
        normals_rough: normals_rough.as_ref(),
        reset: cam.reset,
    };
    ffx::record_shadow(list, &inputs).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_ray_denoiser_legacy_dlss_rr_compat() {
        assert_eq!(resolve_mode_from_env(None, None, None), RayDenoiserMode::Off);
        assert_eq!(resolve_mode_from_env(None, Some("1"), None), RayDenoiserMode::DlssRr);
        assert_eq!(resolve_mode_from_env(None, None, Some("on")), RayDenoiserMode::DlssRr);
        assert_eq!(
            resolve_mode_from_env(Some("nrd_reblur"), Some("1"), Some("1")),
            RayDenoiserMode::NrdReblur
        );
        assert_eq!(
            resolve_mode_from_env(Some("ffx"), Some("1"), None),
            RayDenoiserMode::FfxDenoiser
        );
        assert_eq!(
            resolve_mode_from_env(Some("raw"), Some("1"), None),
            RayDenoiserMode::Raw
        );
        assert_eq!(
            resolve_mode_from_env(Some("off"), Some("1"), None),
            RayDenoiserMode::Off
        );
    }

    #[test]
    fn test_raw_mode_bypasses_spatial_with_zero_history_alloc() {
        assert_eq!(
            bypass_decision(TitlePass::SpatialFilterStd, RayDenoiserMode::Raw, TitleDenoiserBypass::AutoSpatial, false),
            BypassAction::PassThroughRaw
        );
        assert_eq!(
            bypass_decision(TitlePass::SpatialFilter, RayDenoiserMode::DlssRr, TitleDenoiserBypass::AutoSpatial, false),
            BypassAction::PassThroughRaw
        );
        assert_eq!(
            bypass_decision(TitlePass::ShadowPoisson, RayDenoiserMode::Raw, TitleDenoiserBypass::AutoSpatial, false),
            BypassAction::PassThroughRaw
        );
        // Unconditional Raw bypass even when Skip title denoiser == Off.
        assert_eq!(
            bypass_decision(TitlePass::SpatialFilterStd, RayDenoiserMode::Raw, TitleDenoiserBypass::Off, false),
            BypassAction::PassThroughRaw
        );
        assert_eq!(
            bypass_decision(TitlePass::SpatialFilterStd, RayDenoiserMode::NrdReblur, TitleDenoiserBypass::Off, false),
            BypassAction::ReplaceWithReblur
        );
        assert_eq!(
            bypass_decision(TitlePass::SpatialFilterStd, RayDenoiserMode::FfxDenoiser, TitleDenoiserBypass::Off, false),
            BypassAction::ReplaceWithFfxRefl
        );
        assert_eq!(
            bypass_decision(TitlePass::ShadowPoisson, RayDenoiserMode::Raw, TitleDenoiserBypass::Off, false),
            BypassAction::PassThroughRaw
        );
        release_all_histories();
        assert!(reblur::is_released());
        assert!(ffx::is_released());
    }

    #[test]
    fn test_depth_format_to_srv_mapping() {
        assert_eq!(safe_depth_srv_format(DXGI_FORMAT(39)), DXGI_FORMAT_R32_FLOAT);
        assert_eq!(safe_depth_srv_format(DXGI_FORMAT(40)), DXGI_FORMAT_R32_FLOAT);
        assert_eq!(safe_depth_srv_format(DXGI_FORMAT(19)), DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS);
        assert_eq!(safe_depth_srv_format(DXGI_FORMAT(20)), DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS);
        assert_eq!(safe_depth_srv_format(DXGI_FORMAT(44)), DXGI_FORMAT_R24_UNORM_X8_TYPELESS);
        assert_eq!(safe_depth_srv_format(DXGI_FORMAT(45)), DXGI_FORMAT_R24_UNORM_X8_TYPELESS);
        assert_eq!(safe_depth_srv_format(DXGI_FORMAT(55)), DXGI_FORMAT_R16_UNORM);
    }

    #[test]
    fn test_ray_denoiser_history_reset_conditions() {
        let mut tracker = CameraTracker::default();
        let make_view = |pos: [f32; 3], z_sign: f32| crate::rr::View {
            world_to_view: [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, z_sign, 0.0],
                [0.0, 0.0, 0.0, 1.0],
            ],
            view_to_world: identity(),
            position: pos,
            scale: [1.0, 1.0],
        };
        let s0 = tracker.advance(RayDenoiserMode::NrdReblur, [640, 368], 1, Some(make_view([0.0, 0.0, 0.0], 1.0)), None);
        assert!(s0.reset, "activation frame 0 must reset history");
        let s1 = tracker.advance(RayDenoiserMode::NrdReblur, [640, 368], 2, Some(make_view([0.1, 0.0, 0.0], 1.0)), None);
        assert!(s1.reset, "activation frame 1 must reset history");
        let s2 = tracker.advance(RayDenoiserMode::NrdReblur, [640, 368], 3, Some(make_view([0.2, 0.0, 0.0], 1.0)), None);
        assert!(!s2.reset, "steady-state frame must accumulate history");
        let s_res = tracker.advance(RayDenoiserMode::NrdReblur, [1280, 720], 4, Some(make_view([0.3, 0.0, 0.0], 1.0)), None);
        assert!(s_res.reset, "resolution change must reset history");
        let _ = tracker.advance(RayDenoiserMode::NrdReblur, [1280, 720], 5, Some(make_view([0.4, 0.0, 0.0], 1.0)), None);
        let _ = tracker.advance(RayDenoiserMode::NrdReblur, [1280, 720], 6, Some(make_view([0.5, 0.0, 0.0], 1.0)), None);
        let s_cut = tracker.advance(RayDenoiserMode::NrdReblur, [1280, 720], 7, Some(make_view([12.0, 0.0, 0.0], 1.0)), None);
        assert!(s_cut.reset, "camera cut > 5m must reset history");
        let _ = tracker.advance(RayDenoiserMode::NrdReblur, [1280, 720], 8, Some(make_view([12.1, 0.0, 0.0], 1.0)), None);
        let _ = tracker.advance(RayDenoiserMode::NrdReblur, [1280, 720], 9, Some(make_view([12.2, 0.0, 0.0], 1.0)), None);
        let s_mode = tracker.advance(RayDenoiserMode::FfxDenoiser, [1280, 720], 10, Some(make_view([12.3, 0.0, 0.0], 1.0)), None);
        assert!(s_mode.reset, "mode switch must reset history");
    }

    #[test]
    fn test_ray_denoiser_zero_alloc_when_off() {
        assert_eq!(
            bypass_decision(TitlePass::SpatialFilterStd, RayDenoiserMode::Off, TitleDenoiserBypass::AutoSpatial, false),
            BypassAction::KeepTitle
        );
        assert_eq!(
            bypass_decision(TitlePass::ShadowPoisson, RayDenoiserMode::Off, TitleDenoiserBypass::Aggressive, false),
            BypassAction::KeepTitle
        );
        release_all_histories();
        assert!(reblur::is_released());
        assert!(ffx::is_released());
        assert!(TIMER.lock().unwrap().is_none());
    }

    #[test]
    fn test_embedded_denoise_dxil_valid() {
        for (name, blob) in shaders::ALL {
            assert!(
                shaders::is_valid_dxil_container(blob),
                "embedded DXIL shader `{name}` ({} bytes) must be a valid DXBC/DXIL container with RTS0",
                blob.len()
            );
        }
    }

    #[test]
    fn test_title_bypass_preserves_observe_rr_extraction() {
        assert_eq!(
            bypass_decision(TitlePass::TemporalResolve2, RayDenoiserMode::NrdReblur, TitleDenoiserBypass::AutoSpatial, false),
            BypassAction::KeepTitle,
            "AutoSpatial must keep TemporalResolve2_Opaque_FrameStatistics active"
        );
        assert_eq!(
            bypass_decision(TitlePass::TemporalResolve2, RayDenoiserMode::FfxDenoiser, TitleDenoiserBypass::AutoSpatial, false),
            BypassAction::KeepTitle
        );
        assert_eq!(
            bypass_decision(TitlePass::TemporalResolve2, RayDenoiserMode::NrdReblur, TitleDenoiserBypass::Aggressive, true),
            BypassAction::KeepTitle,
            "Aggressive must fall back safely when a frame-stat UAV is bound downstream"
        );
        assert_eq!(
            bypass_decision(TitlePass::TemporalResolve2, RayDenoiserMode::NrdReblur, TitleDenoiserBypass::Aggressive, false),
            BypassAction::SkipTitleAfterViewExtract
        );
        assert_eq!(
            bypass_decision(TitlePass::SpatialFilterStd, RayDenoiserMode::NrdReblur, TitleDenoiserBypass::AutoSpatial, false),
            BypassAction::ReplaceWithReblur
        );
        assert_eq!(
            bypass_decision(TitlePass::SpatialFilterStd, RayDenoiserMode::FfxDenoiser, TitleDenoiserBypass::AutoSpatial, false),
            BypassAction::ReplaceWithFfxRefl
        );
        assert_eq!(
            bypass_decision(TitlePass::ShadowPoissonPacked, RayDenoiserMode::FfxDenoiser, TitleDenoiserBypass::AutoSpatial, false),
            BypassAction::KeepTitle,
            "Packed integer shadow masks must not be interpreted as float"
        );
    }

    #[test]
    fn test_reversed_z_sky_mask_and_gloss_conversion() {
        assert!(!is_sky_depth(0.98, true), "near vehicle depth must not be masked on Reversed-Z");
        assert!(is_sky_depth(0.0, true));
        assert!(is_sky_depth(1e-5, true));
        assert!(!is_sky_depth(0.001, true));
        assert!(is_sky_depth(1.0, false));
        assert!((gloss_to_roughness(0.9) - 0.1).abs() < 1e-5);
        assert!((gloss_to_roughness(0.0) - 1.0).abs() < 1e-5);
    }

    #[test]
    fn test_dummy_dims_skip_and_per_mode_log_slots() {
        assert!(is_dummy_dims(1, 1));
        assert!(is_dummy_dims(1, 544));
        assert!(!is_dummy_dims(960, 544));
        assert_eq!(SAID_REPLACED.len(), 5);
        assert_ne!(RayDenoiserMode::Raw as usize, RayDenoiserMode::NrdReblur as usize);
        assert_ne!(RayDenoiserMode::NrdReblur as usize, RayDenoiserMode::FfxDenoiser as usize);
    }

    #[test]
    fn test_frame_zero_history_seed_and_hdr_sanitizer() {
        let mut tracker = CameraTracker::default();
        let f0 = tracker.advance(RayDenoiserMode::NrdReblur, [960, 544], 1, None, None);
        assert!(f0.reset, "activation frame 0 must seed history with 100% current radiance");
        let f1 = tracker.advance(RayDenoiserMode::NrdReblur, [960, 544], 2, None, None);
        assert!(f1.reset, "activation frame 1 must keep history seeded");
        let f2 = tracker.advance(RayDenoiserMode::NrdReblur, [960, 544], 3, None, None);
        assert!(!f2.reset, "frame 2 begins temporal accumulation");
        assert_eq!(sanitize_hdr_channel(f32::NAN), 0.0);
        assert_eq!(sanitize_hdr_channel(f32::INFINITY), 0.0);
        assert_eq!(sanitize_hdr_channel(-2.0), 0.0);
        assert_eq!(sanitize_hdr_channel(99_999.0), 65_000.0);
        assert_eq!(sanitize_hdr_channel(12.5), 12.5);
    }

    #[test]
    fn test_should_auto_enable_dlss_rr_tier_matrix() {
        // Master default stays false until live visual A/B completes.
        const { assert!(!AUTO_DLSS_RR_DEFAULT_ENABLED) };
        assert!(!should_auto_enable_dlss_rr("NVIDIA GeForce RTX 4080", 16384, 3));
        // Eligibility matrix once flipped on:
        assert!(!auto_dlss_rr_eligible("NVIDIA GeForce RTX 3060", 12288, 3));
        assert!(!auto_dlss_rr_eligible("NVIDIA GeForce RTX 4080", 16384, 1));
        assert!(auto_dlss_rr_eligible("NVIDIA GeForce RTX 4080", 16384, 2));
        assert!(auto_dlss_rr_eligible("NVIDIA GeForce RTX 4080", 16384, 3));
        assert!(auto_dlss_rr_eligible("NVIDIA GeForce RTX 3080", 12288, 3));
        assert!(auto_dlss_rr_eligible("NVIDIA GeForce RTX 5090", 32768, 3));
        assert!(!auto_dlss_rr_eligible("AMD Radeon RX 7900 XTX", 24576, 3));
    }
}
