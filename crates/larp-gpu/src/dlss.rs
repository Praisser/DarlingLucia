//! NVIDIA DLSS or AMD FSR in place of the title's FidelityFX upscaler
//! (on by default; `LARP_UPSCALER=off` leaves the title as it is).
//!
//! The title calls FidelityFX through four imports of
//! `amd_fidelityfx_loader_xbox.dll`; `apps/larp` puts [`create_context`],
//! [`destroy_context`], [`query`] and [`dispatch`] in their slots, so the
//! console's FidelityFX code never runs. The descriptions are FidelityFX's
//! public API (`ffx_api.h`, `ffx_upscale.h`): a context is an object of
//! ours, made for DLSS or for FSR ([`crate::fsr`]) as the upscaler taken
//! when the title makes it. On a DLSS context the jitter queries are
//! answered as FSR answers them, and a dispatch is a DLSS evaluation
//! recorded into the title's host list where the dispatch stands; on an
//! FSR context both are AMD's runtime's. The title picks the FidelityFX path
//! only on a Series S; `apps/larp` detours its pick, after [`prepare`]
//! or [`crate::fsr::prepare`] said one of the two is ready.
//!
//! DittoSR ([`DITTO`]) is a third answer, on the FSR path with its own
//! FidelityFX runtime ([`crate::ffx::Library::Ditto`]).
//!
//! Which upscaler answers (the title's own, DLSS or FSR), and at what part
//! of the output size the title renders for DLSS or FSR, is asked for at any
//! time ([`ask_upscaler`], [`ask_scale`]: the layer's settings) and taken up
//! where the title takes up its own
//! settings: at its start and at its frame reset, which makes the
//! render-size targets, the upscaler and its context again from sizes it
//! asks for anew: every reset
//! destroys the title's FidelityFX context and makes it again (its callback
//! 18, "FidelityFX upscaler (FSR)"), so a change between DLSS and FSR is
//! a context of the other kind. The reset's
//! callback that sets those sizes is detoured ([`resetting`]) and what is
//! asked is taken there, so every size the reset reads is the new one and
//! none read before it is; outside a reset the title is answered as it was
//! at the last. A change asks the title for the reset by the request its
//! own settings raise, on the title's render thread as it begins a frame
//! ([`render_frame_begins`]). The thread matters: the render thread tests
//! the request twice at a frame's end, before and after it lets the update
//! thread go on. A reset found at the first test runs while the update
//! thread waits; one found only at the second runs while the update thread
//! builds the next frame, which is then recorded with pointers the reset
//! freed (the cascade shadows' shader instance, for one). Raised on the
//! render thread at its frame's begin, the request is there at the first test.
//!
//! NGX is called by function pointer from the driver's core library
//! (`_nvngx.dll`), not linked: nothing of NVIDIA's is part of this program.
//! Its parameter maps are a C++ interface, called through its table of
//! virtual functions, whose layout is checked at start ([`Layout`]).

pub(crate) mod exposure;
pub(crate) mod mask_combine;
pub(crate) mod sanitize;

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D12::{
    D3D12_COMMAND_LIST_TYPE_DIRECT, D3D12_COMMAND_QUEUE_DESC, D3D12_FENCE_FLAG_NONE, ID3D12CommandAllocator, ID3D12CommandQueue,
    ID3D12Device, ID3D12Fence, ID3D12GraphicsCommandList, ID3D12Resource,
};
use windows::core::Interface;

use crate::object::This;

/// The title's upscaler is answered by DLSS or FSR where the host has one
/// (checked when the title loads; with neither, the title keeps its own).
/// `LARP_UPSCALER=off` leaves the title's own, unhooked.
pub fn wanted() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_UPSCALER").map_or(true, |v| !v.trim().eq_ignore_ascii_case("off")))
}

/// The upscalers: the title's own (TAA2), DLSS, FSR, DittoSR, XeSS.
pub const OWN: u32 = 0;
pub const DLSS: u32 = 1;
pub const FSR: u32 = 2;
pub const DITTO: u32 = 3;
pub const XESS: u32 = 4;
/// Asked for: the default ([`ask_upscaler`]).
const DEFAULT: u32 = u32::MAX;

/// What is asked for: the upscaler, and the render size as a part of the
/// output size (an `f32`'s bits).
static ASKED_UPSCALER: AtomicU32 = AtomicU32::new(DEFAULT);
static ASKED_SCALE: AtomicU32 = AtomicU32::new(0x3F00_0000);

/// What the title is answered with: the scale's bits, the upscaler above
/// them ([`UPSCALER_SHIFT`]); nothing until the title first asks.
static TAKEN: AtomicU64 = AtomicU64::new(NOT_TAKEN);
const NOT_TAKEN: u64 = u64::MAX;
const UPSCALER_SHIFT: u32 = 32;

/// Why DLSS, FSR, DittoSR and XeSS, by their number less one, cannot answer in this run.
static MISSING: [OnceLock<String>; 4] = [const { OnceLock::new() }; 4];

/// The title's request for its frame reset (`g_frame_reset_request`, a
/// byte), as an address; 0 where the reset is not hooked, and what is asked
/// later than the start is then for the next start.
static RESET_REQUEST: AtomicUsize = AtomicUsize::new(0);

/// The title's render thread tells its frames' begins
/// ([`render_frame_begins`]); without them the request is not raised.
static RENDER_THREAD: AtomicBool = AtomicBool::new(false);

/// Why neither DLSS nor FSR answers in this run, where neither can.
static NOT_USED: OnceLock<String> = OnceLock::new();

/// Both sides of the title's render size are multiples of this: it makes
/// targets of a half, a quarter and a sixteenth of the size rounding down
/// and counts the 16-pixel tiles they hold rounding up.
const GRID: i32 = 16;

/// Whether `upscaler` can answer in this run.
fn ready(upscaler: u32) -> bool {
    match upscaler {
        DLSS => NGX.get().is_some(),
        FSR => crate::fsr::ready(crate::ffx::Library::Amd),
        DITTO => crate::fsr::ready(crate::ffx::Library::Ditto),
        XESS => crate::xess::ready(),
        _ => true,
    }
}

fn name(upscaler: u32) -> &'static str {
    match upscaler {
        DLSS => "DLSS",
        FSR => "FSR",
        DITTO => "DittoSR",
        XESS => "XeSS",
        _ => "the title's own",
    }
}

/// The upscaler of what is asked or taken.
fn upscaler_of(taken: u64) -> u32 {
    (taken >> UPSCALER_SHIFT) as u32
}

fn resolve_upscaler(asked: u32, is_ready: impl Fn(u32) -> bool) -> (u32, bool) {
    match asked {
        DEFAULT => ([DLSS, FSR].into_iter().find(|&u| is_ready(u)).unwrap_or(OWN), false),
        DLSS if !is_ready(DLSS) && is_ready(FSR) => (FSR, true),
        u if is_ready(u) => (u, false),
        _ => (OWN, false),
    }
}

/// The upscaler asked for, as it can answer: the default is DLSS where it
/// is ready, else FSR where it is, else the title's own; explicit `DLSS`
/// falls back to `FSR` when DLSS is unavailable on this GPU and FSR is ready;
/// any other asked upscaler that is not ready leaves the title's own
/// ([`status`] says why).
fn asked_upscaler() -> u32 {
    let (resolved, fell_back_to_fsr) = resolve_upscaler(ASKED_UPSCALER.load(Relaxed), ready);
    if fell_back_to_fsr {
        static LOGGED: AtomicBool = AtomicBool::new(false);
        if !LOGGED.swap(true, Relaxed) {
            tracing::info!("DLSS Super Resolution unavailable; falling back to FSR (see startup capability result)");
        }
    }
    resolved
}

fn asked_for() -> u64 {
    u64::from(ASKED_SCALE.load(Relaxed)) | u64::from(asked_upscaler()) << UPSCALER_SHIFT
}

/// Whether DLSS Ray Reconstruction (`LARP_DLSS_RR`) was asked for (default OFF).
static RR_ASKED: AtomicBool = AtomicBool::new(false);

fn parse_rr_flag(v: &str) -> Option<bool> {
    match v.trim().to_ascii_lowercase().as_str() {
        "0" | "off" | "false" | "no" => Some(false),
        "1" | "on" | "true" | "yes" => Some(true),
        _ => None,
    }
}

/// Checks for `nvngx_dlssd.dll` in `LARP_DLSS_PATH` or next to the host binary.
pub fn rr_dll_present() -> bool {
    let custom = std::env::var("LARP_DLSS_PATH")
        .ok()
        .filter(|p| !p.trim().is_empty())
        .map(std::path::PathBuf::from);
    if let Some(dir) = custom
        && (dir.join("nvngx_dlssd.dll").is_file() || dir.join("dlss").join("nvngx_dlssd.dll").is_file())
    {
        return true;
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        return dir.join("nvngx_dlssd.dll").is_file() || dir.join("dlss").join("nvngx_dlssd.dll").is_file();
    }
    false
}

#[cfg(test)]
fn rr_active_gate(asked: bool, rt_on: bool, dlss_active: bool) -> bool {
    asked && rt_on && dlss_active
}

/// Returns whether the DLSS-RR toggle is currently gated off because RT or DLSS is inactive.
pub fn rr_gated() -> bool {
    !crate::rt::active() || upscaler() != DLSS
}

fn rr_init_env() {
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| {
        if let Ok(raw) = std::env::var("LARP_DLSS_RR")
            && let Some(on) = parse_rr_flag(&raw)
        {
            RR_ASKED.store(on, Relaxed);
        }
    });
}

/// Asks for DLSS Ray Reconstruction (`LARP_DLSS_RR`, default OFF).
pub fn ask_rr(on: bool) {
    RR_ASKED.store(on, Relaxed);
    crate::denoise::set_mode(if on {
        crate::denoise::RayDenoiserMode::DlssRr
    } else {
        crate::denoise::RayDenoiserMode::Off
    });
}

/// Applies legacy `dlss_rr=on|off` from `settings.ini` ONLY when `ray_denoiser`
/// / `LARP_RAY_DENOISER` was not explicitly chosen.
pub fn ask_rr_from_legacy_setting(on: bool) {
    RR_ASKED.store(on, Relaxed);
    if !crate::denoise::has_explicit_mode() {
        crate::denoise::set_mode(if on {
            crate::denoise::RayDenoiserMode::DlssRr
        } else {
            crate::denoise::RayDenoiserMode::Off
        });
    }
}

/// For the settings menu: current status of the DLSS Ray Reconstruction toggle.
pub fn rr_status() -> String {
    rr_init_env();
    let rt_on = crate::rt::active();
    let dlss_active = upscaler() == DLSS && ready(DLSS);
    if !rt_on || !dlss_active {
        return "Requires RT ON + DLSS".to_owned();
    }
    if !rr_available() {
        return if rr_dll_present() {
            "Unavailable (NGX SuperSamplingDenoising unsupported by driver)".to_owned()
        } else {
            "Unavailable (nvngx_dlssd.dll missing; check bin\\ or bin\\dlss\\)".to_owned()
        };
    }
    if crate::rr::asked() {
        crate::rr::status()
    } else {
        "Off (default; nvngx_dlssd detected)".to_owned()
    }
}

/// Asks for an upscaler: [`OWN`], [`DLSS`] or [`FSR`]; `None` (or any other
/// number) for the default. From any thread, taken at the title's frame
/// reset (module comment).
pub fn ask_upscaler(which: Option<u32>) {
    let which = which.filter(|w| matches!(*w, OWN | DLSS | FSR | DITTO | XESS)).unwrap_or(DEFAULT);
    ASKED_UPSCALER.store(which, Relaxed);
}

/// `upscaler` ([`DLSS`] or [`FSR`]) cannot answer in this run: why, for
/// [`status`].
pub fn missing(upscaler: u32, why: &str) {
    if let Some(slot) = upscaler.checked_sub(1).and_then(|i| MISSING.get(i as usize)) {
        let _ = slot.set(why.to_owned());
    }
}

/// Asks for a render size of `scale` of the output size (to the title's
/// grid: [`render_size`]); from any thread, taken at the title's frame
/// reset.
pub fn ask_scale(scale: f64) {
    ASKED_SCALE.store((scale as f32).to_bits(), Relaxed);
}

/// The title's frame reset is hooked ([`resetting`] is called from it) and
/// its request is the byte at `request`.
pub fn reset_hooked(request: usize) {
    RESET_REQUEST.store(request, Relaxed);
}

/// The begin of the render thread's frames is hooked
/// ([`render_frame_begins`] is called from it).
pub fn render_thread_hooked() {
    RENDER_THREAD.store(true, Relaxed);
}

/// Neither DLSS nor FSR can answer in this run: why, for [`status`].
pub fn not_used(why: &str) {
    let _ = NOT_USED.set(why.to_owned());
}

/// What is asked for is taken while the title runs.
pub fn live() -> bool {
    NOT_USED.get().is_none() && RESET_REQUEST.load(Relaxed) != 0 && RENDER_THREAD.load(Relaxed)
}

/// For the settings menu: how the upscaler stands against what was asked
/// for: which answers (and FSR's version), why one asked is not there, or
/// when what is asked is taken; empty with nothing to say.
pub fn status() -> String {
    if let Some(why) = NOT_USED.get() {
        return larp_core::i18n::format("status.not_there", &[why]);
    }
    let mut said = Vec::new();
    let asked = ASKED_UPSCALER.load(Relaxed);
    if matches!(asked, DLSS | FSR | DITTO | XESS) && !ready(asked) {
        let why = MISSING[asked as usize - 1]
            .get()
            .map(String::as_str)
            .unwrap_or_else(|| larp_core::i18n::text("status.not_readied"));
        said.push(larp_core::i18n::format("status.upscaler_missing", &[&name(asked), &why]));
    }
    match TAKEN.load(Relaxed) {
        taken if taken != NOT_TAKEN && taken != asked_for() => {
            let key = if live() { "status.waits_frame_reset" } else { "status.taken_next_start" };
            said.push(larp_core::i18n::text(key).to_owned());
        }
        taken => match upscaler_of(if taken == NOT_TAKEN { asked_for() } else { taken }) {
            DLSS => said.push(larp_core::i18n::text("status.dlss_answers").to_owned()),
            DITTO => said.push(match crate::fsr::version(crate::ffx::Library::Ditto) {
                Some(v) => larp_core::i18n::format("status.ditto_version_answers", &[&v]),
                None => larp_core::i18n::text("status.ditto_answers").to_owned(),
            }),
            FSR => said.push(match crate::fsr::version(crate::ffx::Library::Amd) {
                Some(v) => larp_core::i18n::format("status.fsr_version_answers", &[&v]),
                None => larp_core::i18n::text("status.fsr_answers").to_owned(),
            }),
            XESS => said.push(
                crate::xess::version()
                    .map_or_else(|| "XeSS answers.".to_owned(), |v| format!("XeSS {v} answers.")),
            ),
            _ => {}
        },
    }
    said.join(" ")
}

/// What the title is answered with: at its first question what is asked,
/// from then on what its last frame reset took ([`resetting`]).
fn taken() -> u64 {
    let asked = asked_for();
    match TAKEN.compare_exchange(NOT_TAKEN, asked, Relaxed, Relaxed) {
        Ok(_) => asked,
        Err(taken) => taken,
    }
}

/// The title's render thread begins a frame: while what is asked is not
/// what the title was answered with, its request for the frame reset is
/// raised, here and on this thread so that the frame's end finds it at its
/// first test (module comment), and at every frame until the reset has
/// taken it.
pub fn render_frame_begins() {
    let request = RESET_REQUEST.load(Relaxed);
    let taken = TAKEN.load(Relaxed);
    if request != 0 && taken != NOT_TAKEN && taken != asked_for() {
        // SAFETY: the title's global in its mapped image, a byte its own
        // code sets to 1 (`frame_reset_request`) and reads on its update
        // and render threads.
        unsafe { (request as *mut u8).write_volatile(1) };
    }
}

/// The upscaler that answers as the title was last told, or as asked
/// before it was told anything (for the settings menu): [`OWN`], [`DLSS`]
/// or [`FSR`].
pub(crate) fn upscaler() -> u32 {
    upscaler_of(match TAKEN.load(Relaxed) {
        NOT_TAKEN => asked_for(),
        taken => taken,
    })
}

/// The render size as a part of the output's that the title was last told;
/// 1 before it was told anything, and with its own upscaler, which does not
/// go by what is asked here.
pub(crate) fn answered_scale() -> f32 {
    match TAKEN.load(Relaxed) {
        NOT_TAKEN => 1.0,
        taken if upscaler_of(taken) == OWN => 1.0,
        taken => f32::from_bits(taken as u32),
    }
}

/// DLSS or FSR answers as the title was last told, or as asked before it
/// was told anything (for the settings menu).
pub(crate) fn on() -> bool {
    upscaler() != OWN
}

/// The title's frame reset is about to set its output and render size, the
/// first thing it makes again: what is asked is taken from here on.
pub fn resetting() {
    crate::slotfree::frame_reset();
    let asked = asked_for();
    let was = TAKEN.swap(asked, Relaxed);
    crate::rr::release_guides();
    mask_combine::clear();
    sanitize::clear();
    exposure::clear();
    if was != asked {
        tracing::info!(
            upscaler = name(upscaler_of(asked)),
            scale = f32::from_bits(asked as u32),
            "upscaler: the settings' choice taken at the title's frame reset"
        );
    }
}

/// DLSS or FSR answers in place of the title's own upscaler (for the
/// detour of its pick): the layer answers the title's FidelityFX path.
pub fn answers() -> bool {
    upscaler_of(taken()) != OWN
}

/// The render size on the path DLSS or FSR answers for an output of `width` x
/// `height`: each side the scale taken of the output's, to the nearest
/// line of the title's grid ([`GRID`]) that is not past the output's.
pub fn render_size(width: i32, height: i32) -> (i32, i32) {
    let scale = f64::from(f32::from_bits(taken() as u32));
    let side = |output: i32| {
        let lines = (f64::from(output) * scale / f64::from(GRID) + 0.5).floor() as i32;
        lines.min(output / GRID).max(1) * GRID
    };
    (side(width), side(height))
}

// FidelityFX API constants (`ffx_api.h`, `ffx_upscale.h`).
const FFX_OK: u32 = 0;
const FFX_ERROR: u32 = 1;
const FFX_UNKNOWN_DESCTYPE: u32 = 2;
const FFX_PARAMETER: u32 = 6;
const CREATE_UPSCALE: u64 = 0x0001_0000;
const DISPATCH_UPSCALE: u64 = 0x0001_0001;
const QUERY_PHASE_COUNT: u64 = 0x0001_0004;
const QUERY_JITTER_OFFSET: u64 = 0x0001_0005;
const QUERY_GPU_MEMORY: u64 = 0x0001_0008;
/// `FFX_UPSCALE_ENABLE_*` create flags.
const FFX_HDR: u32 = 1 << 0;
const FFX_DISPLAY_RESOLUTION_MV: u32 = 1 << 1;
const FFX_MV_JITTERED: u32 = 1 << 2;
const FFX_DEPTH_INVERTED: u32 = 1 << 3;
const FFX_AUTO_EXPOSURE: u32 = 1 << 5;

// NGX constants (`nvsdk_ngx_defs.h`).
const NGX_VERSION_API: u32 = 0x15;
const NGX_ENGINE_CUSTOM: i32 = 0;
const NGX_FEATURE_SUPER_SAMPLING: i32 = 1;
const NGX_FEATURE_SUPER_SAMPLING_DENOISING: i32 = 13;
const DLSS_IS_HDR: i32 = 1 << 0;
const DLSS_MV_LOW_RES: i32 = 1 << 1;
const DLSS_MV_JITTERED: i32 = 1 << 2;
const DLSS_DEPTH_INVERTED: i32 = 1 << 3;
const DLSS_AUTO_EXPOSURE: i32 = 1 << 6;
/// `NVSDK_NGX_DLSS_Hint_Render_Preset_E`: CNN preset.
#[cfg_attr(not(test), allow(dead_code))]
const PRESET_E: u32 = 5;
/// `NVSDK_NGX_DLSS_Hint_Render_Preset_F`: CNN preset that reads the binary SR bias mask.
const PRESET_F: u32 = 6;
/// `NVSDK_NGX_DLSS_Hint_Render_Preset_K`: Transformer preset defaulted on pre-Ada NVIDIA GPUs.
const PRESET_K: u32 = 11;
/// `NVSDK_NGX_DLSS_Hint_Render_Preset_M`: Transformer v2 preset defaulted on Ada+ NVIDIA GPUs.
const PRESET_M: u32 = 13;

/// Whether DLSS Super Resolution should bind `DLSS.Input.Bias.Current.Color.Mask`
/// for `preset`. Preset F is the only SR preset that reads the binary bias mask
/// cleanly; `LARP_DLSS_SR_MASK=force` forces it on any preset, `0`/`off` disables.
fn sr_bias_mask_wanted(preset: u32) -> bool {
    static FORCE: OnceLock<Option<bool>> = OnceLock::new();
    let mode = *FORCE.get_or_init(|| {
        let raw = std::env::var("LARP_DLSS_SR_MASK").ok()?;
        match raw.trim().to_ascii_lowercase().as_str() {
            "force" | "all" | "1" | "on" | "true" | "yes" => Some(true),
            "0" | "off" | "false" | "no" => Some(false),
            _ => None,
        }
    });
    match mode {
        Some(v) => v,
        None => preset == PRESET_F,
    }
}

/// `NVSDK_NGX_SUCCEED`.
pub(crate) fn succeeded(result: u32) -> bool {
    result & 0xFFF0_0000 != 0xBAD0_0000
}

// The core's exports (`nvsdk_ngx.h`; `__cdecl`, the Win64 convention).
type InitProjectId = unsafe extern "C" fn(
    project: *const u8,
    engine: i32,
    engine_version: *const u8,
    data_path: *const u16,
    device: *mut c_void,
    version: u32,
    info: *const CommonInfo,
) -> u32;
pub(crate) type GetParams = unsafe extern "C" fn(out: *mut *mut Params) -> u32;
pub(crate) type DestroyParams = unsafe extern "C" fn(params: *mut Params) -> u32;
pub(crate) type CreateFeature =
    unsafe extern "C" fn(list: *mut c_void, feature: i32, params: *mut Params, handle: *mut *mut c_void) -> u32;
pub(crate) type EvaluateFeature =
    unsafe extern "C" fn(list: *mut c_void, handle: *const c_void, params: *const Params, progress: *const c_void) -> u32;
pub(crate) type ReleaseFeature = unsafe extern "C" fn(handle: *mut c_void) -> u32;
type LogCallback = unsafe extern "C" fn(message: *const u8, level: u32, feature: i32);

/// `NVSDK_NGX_FeatureCommonInfo`.
#[repr(C)]
struct CommonInfo {
    paths: *const *const u16,
    path_count: u32,
    internal: *mut c_void,
    log: Option<LogCallback>,
    log_level: u32,
    other_sinks_off: bool,
}

/// `NVSDK_NGX_Parameter`: a C++ object, its virtual function table first.
#[repr(C)]
pub(crate) struct Params {
    vtable: *const usize,
}

/// Where each `Set` and `Get` overload of `NVSDK_NGX_Parameter` is in its
/// table. Declared: `Set` for u64, f32, f64, u32, i32, D3D11, D3D12,
/// pointer, the same eight `Get`, then `Reset`. MSVC places the overloads
/// of one name in reverse order of declaration; which layout the core has
/// is found at start ([`probe`]).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Layout {
    set_u32: usize,
    set_i32: usize,
    set_f32: usize,
    set_d3d12: usize,
    set_pointer: usize,
    get_u32: usize,
    get_i32: usize,
    get_f32: usize,
    name: &'static str,
}

const LAYOUTS: [Layout; 2] = [
    Layout {
        set_u32: 4,
        set_i32: 3,
        set_f32: 6,
        set_d3d12: 1,
        set_pointer: 0,
        get_u32: 12,
        get_i32: 11,
        get_f32: 14,
        name: "overloads in reverse order",
    },
    Layout {
        set_u32: 3,
        set_i32: 4,
        set_f32: 1,
        set_d3d12: 6,
        set_pointer: 7,
        get_u32: 11,
        get_i32: 12,
        get_f32: 9,
        name: "overloads in declared order",
    },
];

/// A parameter map of NGX's and the layout of its table.
#[derive(Clone, Copy)]
pub(crate) struct Map {
    pub(crate) params: *mut Params,
    pub(crate) layout: Layout,
}

impl Map {
    fn slot(&self, index: usize) -> usize {
        // SAFETY: a live map from the core; its table has 17 entries and
        // every index here is below that.
        unsafe { (*self.params).vtable.add(index).read() }
    }

    pub(crate) fn set_u32(&self, name: &std::ffi::CStr, value: u32) {
        // SAFETY: the table's entry for this overload ([`Layout`]).
        let f: unsafe extern "C" fn(*mut Params, *const u8, u32) =
            unsafe { std::mem::transmute(self.slot(self.layout.set_u32)) };
        // SAFETY: a live map and a terminated name.
        unsafe { f(self.params, name.as_ptr().cast(), value) };
    }

    pub(crate) fn set_i32(&self, name: &std::ffi::CStr, value: i32) {
        // SAFETY: as `set_u32`.
        let f: unsafe extern "C" fn(*mut Params, *const u8, i32) =
            unsafe { std::mem::transmute(self.slot(self.layout.set_i32)) };
        // SAFETY: as `set_u32`.
        unsafe { f(self.params, name.as_ptr().cast(), value) };
    }

    pub(crate) fn set_f32(&self, name: &std::ffi::CStr, value: f32) {
        // SAFETY: as `set_u32`.
        let f: unsafe extern "C" fn(*mut Params, *const u8, f32) =
            unsafe { std::mem::transmute(self.slot(self.layout.set_f32)) };
        // SAFETY: as `set_u32`.
        unsafe { f(self.params, name.as_ptr().cast(), value) };
    }

    pub(crate) fn set_resource(&self, name: &std::ffi::CStr, value: *mut c_void) {
        // SAFETY: as `set_u32`.
        let f: unsafe extern "C" fn(*mut Params, *const u8, *mut c_void) =
            unsafe { std::mem::transmute(self.slot(self.layout.set_d3d12)) };
        // SAFETY: as `set_u32`; NGX holds no reference to the resource.
        unsafe { f(self.params, name.as_ptr().cast(), value) };
    }

    /// A pointer the feature reads at its evaluation (a matrix): it must stay
    /// valid until then.
    pub(crate) fn set_pointer(&self, name: &std::ffi::CStr, value: *const c_void) {
        // SAFETY: as `set_u32`.
        let f: unsafe extern "C" fn(*mut Params, *const u8, *const c_void) =
            unsafe { std::mem::transmute(self.slot(self.layout.set_pointer)) };
        // SAFETY: as `set_u32`.
        unsafe { f(self.params, name.as_ptr().cast(), value) };
    }

    /// A `Get` overload into eight bytes (wider than any of the kinds read).
    fn get(&self, index: usize, name: &std::ffi::CStr) -> Option<u64> {
        let mut out = 0u64;
        // SAFETY: the table's entry; every overload takes a pointer to at
        // most eight bytes.
        let f: unsafe extern "C" fn(*const Params, *const u8, *mut u64) -> u32 =
            unsafe { std::mem::transmute(self.slot(index)) };
        // SAFETY: a live map, a terminated name and eight writable bytes.
        let result = unsafe { f(self.params, name.as_ptr().cast(), &mut out) };
        succeeded(result).then_some(out)
    }

    pub(crate) fn get_i32(&self, name: &std::ffi::CStr) -> Option<i32> {
        self.get(self.layout.get_i32, name).map(|v| v as u32 as i32)
    }

    pub(crate) fn get_u32(&self, name: &std::ffi::CStr) -> Option<u32> {
        self.get(self.layout.get_u32, name).map(|v| v as u32)
    }
}

/// The core's functions and what init gave.
pub(crate) struct Ngx {
    pub(crate) capability: GetParams,
    pub(crate) allocate: GetParams,
    pub(crate) destroy: DestroyParams,
    pub(crate) create: CreateFeature,
    pub(crate) evaluate: EvaluateFeature,
    pub(crate) release: ReleaseFeature,
    pub(crate) layout: Layout,
    preset: u32,
    negate_jitter: bool,
    rr_available: bool,
}

pub fn rr_available() -> bool {
    NGX.get().is_some_and(|ngx| ngx.rr_available)
}

/// Whether DLSS Ray Reconstruction is both requested (`LARP_DLSS_RR=1`) and
/// ready at startup (RT ON + DLSS selected + `nvngx_dlssd.dll` available).
pub fn rr_at_start() -> bool {
    rr_init_env();
    crate::rr::asked() && crate::rt::active() && asked_upscaler() == DLSS && rr_available()
}

fn rr_runtime_present(model: Option<&str>) -> bool {
    const DLL: &str = "nvngx_dlssd.dll";
    let name = wide(DLL);
    // SAFETY: terminated UTF-16 module name; leaves NGX in charge of loading it.
    let loaded = unsafe { windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(name.as_ptr()) };
    !loaded.is_null()
        || model.is_some_and(|dir| {
            let p = std::path::Path::new(dir);
            p.join(DLL).is_file() || p.join("dlss").join(DLL).is_file()
        })
        || std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p.to_path_buf())).is_some_and(|dir| {
            dir.join(DLL).is_file() || dir.join("dlss").join(DLL).is_file()
        })
        || std::path::Path::new(DLL).is_file()
}

// SAFETY: function pointers into the core, and plain values.
unsafe impl Send for Ngx {}
// SAFETY: as above; calls into NGX go under [`LOCK`].
unsafe impl Sync for Ngx {}

static NGX: OnceLock<Ngx> = OnceLock::new();

/// NGX, once [`prepare`] made it ready.
pub(crate) fn ngx() -> Option<&'static Ngx> {
    NGX.get()
}

/// NGX's calls are not thread-safe: every one goes under this.
static LOCK: Mutex<()> = Mutex::new(());

pub(crate) fn lock() -> std::sync::MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// A UTF-16 string, terminated.
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// The folders the registry names for NGX's core, in the order NVIDIA's
/// own loader reads them (`nvsdk_ngx_loader.h`): the driver's keys (a
/// driver installed into the driver store), then the older location, which
/// is the one Wine and Proton set. The loader's first source, a query of
/// the adapter for the same path, is not made.
fn core_folders() -> Vec<String> {
    [
        (r"SYSTEM\CurrentControlSet\Services\nvlddmkm\Parameters\NGXCore", "NGXPath"),
        (r"SYSTEM\CurrentControlSet\Services\nvlddmkm\NGXCore", "NGXPath"),
        (r"SOFTWARE\NVIDIA Corporation\Global\NGXCore", "FullPath"),
    ]
    .into_iter()
    .filter_map(|(key, value)| registry_text(key, value))
    .collect()
}

/// A text value under `HKEY_LOCAL_MACHINE`.
fn registry_text(key: &str, value: &str) -> Option<String> {
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
    let key = wide(key);
    let value = wide(value);
    let mut buffer = vec![0u16; 1024];
    let mut bytes = (buffer.len() * 2) as u32;
    // SAFETY: terminated strings and a buffer of `bytes` bytes.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if status != 0 {
        return None;
    }
    let len = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
    Some(String::from_utf16_lossy(&buffer[..len]))
}

/// Loads NGX's core: from the registry's folders, else by name.
fn load_core() -> Result<(usize, String), String> {
    use windows_sys::Win32::System::LibraryLoader::LoadLibraryW;
    crate::dlssfg::load_mfg_unlocker();
    let mut tried = Vec::new();
    let named = core_folders().into_iter().map(|folder| format!(r"{}\_nvngx.dll", folder.trim_end_matches('\\')));
    for path in named.chain(["_nvngx.dll".to_owned(), "nvngx.dll".to_owned()]) {
        let w = wide(&path);
        // SAFETY: a terminated path.
        let module = unsafe { LoadLibraryW(w.as_ptr()) };
        if !module.is_null() {
            return Ok((module as usize, path));
        }
        tried.push(path);
    }
    Err(format!("no NGX core ({})", tried.join(", ")))
}

fn export(module: usize, name: &std::ffi::CStr) -> Result<usize, String> {
    use windows_sys::Win32::System::LibraryLoader::GetProcAddress;
    // SAFETY: a loaded module and a terminated name.
    match unsafe { GetProcAddress(module as _, name.as_ptr().cast()) } {
        Some(f) => Ok(f as usize),
        None => Err(format!("the NGX core has no {}", name.to_string_lossy())),
    }
}

/// NGX's own log lines (`LARP_DLSS_LOG=1`).
unsafe extern "C" fn ngx_log(message: *const u8, _level: u32, _feature: i32) {
    if message.is_null() {
        return;
    }
    // SAFETY: NGX passes a terminated string, valid for the call.
    let text = unsafe { std::ffi::CStr::from_ptr(message.cast()) };
    tracing::debug!("NGX: the library says: {}", text.to_string_lossy().trim_end());
}

/// Which layout the core's parameter maps have: an integer and a float set
/// and read back on a map of its own. None if neither layout reads them.
fn probe(allocate: GetParams, destroy: DestroyParams) -> Option<Layout> {
    for layout in LAYOUTS {
        let mut params = std::ptr::null_mut();
        // SAFETY: the core's export; it writes the map's pointer.
        if !succeeded(unsafe { allocate(&mut params) }) || params.is_null() {
            return None;
        }
        let map = Map { params, layout };
        map.set_u32(c"larp.probe.u32", 0x1234_5678);
        map.set_f32(c"larp.probe.f32", 2.5);
        let whole = map.get_u32(c"larp.probe.u32") == Some(0x1234_5678)
            && map.get(layout.get_f32, c"larp.probe.f32").map(|v| v as u32) == Some(2.5f32.to_bits());
        // SAFETY: a map from `allocate`.
        unsafe { destroy(params) };
        if whole {
            return Some(layout);
        }
    }
    None
}

/// Live-overridable DLSS SR render preset (`0` = unset / use `ngx.preset`).
static SR_PRESET_OVERRIDE: AtomicU32 = AtomicU32::new(0);

/// Live F10 DLSS Super Resolution preset setter (`1..=15` for `A..=O`, `0` = auto).
pub fn set_sr_preset(preset: u32) {
    let clamped = if (1..=15).contains(&preset) { preset } else { 0 };
    SR_PRESET_OVERRIDE.store(clamped, Relaxed);
    tracing::info!(preset = sr_preset_letter(), "DLSS SR: render preset updated");
}

/// Parses an INI/UI SR preset value (`"auto"`, `"e"`, `"j"`, `"k"`, `"m"`, `"1"..="15"`).
pub fn sr_preset_from_setting(raw: Option<&str>) -> Option<u32> {
    let s = raw?.trim().to_ascii_lowercase();
    if s == "auto" || s == "default" {
        return Some(0);
    }
    if let Ok(n) = s.parse::<u32>() {
        return (1..=15).contains(&n).then_some(n);
    }
    match s.as_bytes() {
        [c @ b'a'..=b'o'] => Some(u32::from(c - b'a') + 1),
        _ => None,
    }
}

/// Active DLSS SR preset code (live override if set, else startup/env default).
pub fn sr_preset() -> u32 {
    let live = SR_PRESET_OVERRIDE.load(Relaxed);
    if live != 0 {
        live
    } else {
        NGX.get().map_or(PRESET_K, |ngx| ngx.preset)
    }
}

/// Display label for the active DLSS SR preset (`"K"`, `"M"`, `"E"`, etc.).
pub fn sr_preset_letter() -> String {
    preset_name(sr_preset())
}

const fn default_preset(pre_ada_nvidia: bool) -> u32 {
    if pre_ada_nvidia { PRESET_K } else { PRESET_M }
}

/// The preset asked (`LARP_DLSS_PRESET`: a letter or the number), else K on Turing/Ampere and M on Ada+.
fn resolve_preset(value: Option<&str>, pre_ada_nvidia: bool) -> u32 {
    let fallback = default_preset(pre_ada_nvidia);
    let Some(v) = value.map(str::trim) else {
        return fallback;
    };
    match v.parse::<u32>() {
        Ok(n) => n,
        Err(_) => match v.to_ascii_uppercase().as_bytes() {
            [c @ b'A'..=b'O'] => u32::from(c - b'A') + 1,
            _ => fallback,
        },
    }
}

fn preset_name(preset: u32) -> String {
    match preset {
        1..=15 => char::from(b'A' + (preset - 1) as u8).to_string(),
        n => n.to_string(),
    }
}

pub(crate) fn model_dir() -> Option<std::path::PathBuf> {
    if let Some(path) = std::env::var_os("LARP_DLSS_PATH").filter(|v| !v.is_empty()) {
        return Some(path.into());
    }
    let exe = std::env::current_exe().ok()?;
    let bin = exe.parent()?;
    [bin.join("dlss"), bin.join("streamline"), bin.to_owned()]
        .into_iter().find(|dir| dir.join("nvngx_dlss.dll").is_file())
}

/// Makes NGX ready on the host device, before the title runs: loads the
/// core, initialises it with a project identifier, asks whether DLSS is
/// there and checks the parameter maps' layout. Ok: the line to print;
/// Err: why DLSS is not used.
pub fn prepare() -> Result<String, String> {
    let _zone = larp_tracy::zone!("upscaler: prepare");
    let host = crate::host::host().ok_or("no host D3D12 device")?;
    let (module, core) = load_core()?;
    let init = export(module, c"NVSDK_NGX_D3D12_Init_ProjectID")?;
    let get_capability = export(module, c"NVSDK_NGX_D3D12_GetCapabilityParameters")?;
    let allocate = export(module, c"NVSDK_NGX_D3D12_AllocateParameters")?;
    let destroy = export(module, c"NVSDK_NGX_D3D12_DestroyParameters")?;
    let create = export(module, c"NVSDK_NGX_D3D12_CreateFeature")?;
    let evaluate = export(module, c"NVSDK_NGX_D3D12_EvaluateFeature")?;
    let release = export(module, c"NVSDK_NGX_D3D12_ReleaseFeature")?;
    // SAFETY: the core's exports, of these signatures (`nvsdk_ngx.h`).
    let (init, get_capability, allocate, destroy, create, evaluate, release): (
        InitProjectId,
        GetParams,
        GetParams,
        DestroyParams,
        CreateFeature,
        EvaluateFeature,
        ReleaseFeature,
    ) = unsafe {
        (
            std::mem::transmute::<usize, InitProjectId>(init),
            std::mem::transmute::<usize, GetParams>(get_capability),
            std::mem::transmute::<usize, GetParams>(allocate),
            std::mem::transmute::<usize, DestroyParams>(destroy),
            std::mem::transmute::<usize, CreateFeature>(create),
            std::mem::transmute::<usize, EvaluateFeature>(evaluate),
            std::mem::transmute::<usize, ReleaseFeature>(release),
        )
    };
    // The model's folder (plus any Reflex 2 latewarp folder), searched after the program's own.
    let model = model_dir().map(|dir| dir.to_string_lossy().into_owned());
    let mut extra_dirs: Vec<String> = Vec::new();
    for extra in [
        std::env::var("LARP_LATEWARP_PATH").ok(),
        std::env::var("LARP_STREAMLINE_DIR").ok(),
        crate::framewarp::latewarp_search_dir(),
    ]
    .into_iter()
    .flatten()
    {
        let t = extra.trim();
        if !t.is_empty() && !model.iter().chain(&extra_dirs).any(|d| d.eq_ignore_ascii_case(t)) {
            extra_dirs.push(t.to_owned());
        }
    }
    // Kept for the run: NGX may look in these folders after init returns.
    let paths: &'static [*const u16] = Box::leak(
        model
            .iter()
            .chain(&extra_dirs)
            .map(|p| Box::leak(wide(p).into_boxed_slice()).as_ptr())
            .collect::<Vec<_>>()
            .into_boxed_slice(),
    );
    let log = std::env::var_os("LARP_DLSS_LOG").is_some_and(|v| v == "1");
    let info: &'static CommonInfo = Box::leak(Box::new(CommonInfo {
        paths: if paths.is_empty() { std::ptr::null() } else { paths.as_ptr() },
        path_count: paths.len() as u32,
        internal: std::ptr::null_mut(),
        log: log.then_some(ngx_log as LogCallback),
        log_level: u32::from(log),
        other_sinks_off: false,
    }));
    // NGX writes its own files (logs) under this folder.
    let data = wide(&std::env::temp_dir().to_string_lossy());
    // A project identifier of ours (GUID form), engine "custom".
    const PROJECT: &std::ffi::CStr = c"6e0c1f52-5b0a-4c1e-9d63-2f1a7c9b4d10";
    // SAFETY: the export, with terminated strings, the live host device and
    // an information block that outlives the call.
    let result = unsafe {
        init(
            PROJECT.as_ptr().cast(),
            NGX_ENGINE_CUSTOM,
            c"1.0".as_ptr().cast(),
            data.as_ptr(),
            host.device.as_raw(),
            NGX_VERSION_API,
            info,
        )
    };
    if !succeeded(result) {
        return Err(format!("NGX init refused ({result:#x}; core {core})"));
    }
    let layout = probe(allocate, destroy).ok_or("NGX's parameter maps have neither known layout")?;
    let mut caps = std::ptr::null_mut();
    // SAFETY: the export; it writes the map's pointer.
    let result = unsafe { get_capability(&mut caps) };
    if !succeeded(result) || caps.is_null() {
        return Err(format!("NGX gave no capability parameters ({result:#x})"));
    }
    let map = Map { params: caps, layout };
    let available = map.get_i32(c"SuperSampling.Available");
    let old_driver = map.get_i32(c"SuperSampling.NeedsUpdatedDriver");
    let init_result = map.get_i32(c"SuperSampling.FeatureInitResult");
    let rr_capable = map.get_i32(c"SuperSamplingDenoising.Available") == Some(1);
    let rr_available = rr_capable && rr_runtime_present(model.as_deref());
    // SAFETY: a map from `get_capability`, which the caller destroys.
    unsafe { destroy(caps) };
    if old_driver.is_some_and(|v| v != 0) {
        return Err("DLSS needs a newer driver".to_owned());
    }
    if available != Some(1) {
        let reason = match init_result.map(|v| v as u32) {
            Some(0xbad00004) => "FeatureNotFound 0xBAD00004, check nvngx_dlss.dll and the Streamline search paths",
            Some(0xbad00001) => "FeatureNotSupported 0xBAD00001",
            _ => "NGX capability check failed",
        };
        return Err(format!(
            "DLSS is not available ({reason}, SuperSampling.Available {available:?}, FeatureInitResult {init_result:?}; \
             model folder {})",
            model.as_deref().unwrap_or("none: LARP_DLSS_PATH unset")
        ));
    }
    let pre_ada_nvidia = host.is_pre_ada_nvidia();
    let env_preset = std::env::var("LARP_DLSS_PRESET").ok();
    let preset = resolve_preset(env_preset.as_deref(), pre_ada_nvidia);
    let auto_pre_ada = env_preset.is_none() && pre_ada_nvidia;
    let negate_jitter = std::env::var("LARP_DLSS_JITTER").as_deref() == Ok("negate");
    let _ = NGX.set(Ngx {
        capability: get_capability,
        allocate,
        destroy,
        create,
        evaluate,
        release,
        layout,
        preset,
        negate_jitter,
        rr_available,
    });
    Ok(format!(
        "NGX core {core}, model folder {}, preset {}{}, RR {}, parameter maps with {}{}",
        model.as_deref().unwrap_or("none (the program's own)"),
        preset_name(preset),
        if auto_pre_ada { " (default for pre-Ada NVIDIA)" } else { "" },
        if rr_available { "available" } else { "unavailable" },
        layout.name,
        if negate_jitter { ", jitter negated (LARP_DLSS_JITTER=negate)" } else { "" }
    ))
}

/// The title's mode pick went through the detour: `picked` is what the
/// title's function gave, `answered` what the title is told.
pub fn mode_picked(picked: u32, answered: u32) {
    static SAID: AtomicBool = AtomicBool::new(false);
    if picked != answered && !SAID.swap(true, Relaxed) {
        tracing::debug!(picked, answered, "upscaler: the title's mode pick answered with FidelityFX in place of its own, run by DLSS or FSR");
    }
    FORCED.fetch_add(u64::from(picked != answered), Relaxed);
}

/// A DLSS feature and the parameter map it is evaluated with. Released
/// when the last share goes: the context's, and each host list's that
/// evaluated it ([`crate::host::HostList::hold`]), let go once it has run.
struct Feature {
    handle: usize,
    params: usize,
    /// Render and output size it was made for.
    render: [u32; 2],
    output: [u32; 2],
    /// Made to find the exposure itself (the context's flag, or a dispatch
    /// without an exposure texture).
    auto_exposure: bool,
    sr_preset: u32,
    rr_preset: u32,
    last_evaluated: AtomicU64,
}

impl Feature {
    fn needs_reset(&self, dispatch: u64, reset: bool) -> bool {
        reset || self.last_evaluated.load(Relaxed).checked_add(1) != Some(dispatch)
    }

    fn evaluated(&self, dispatch: u64, result: u32) {
        self.last_evaluated.store(if succeeded(result) { dispatch } else { 0 }, Relaxed);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct FeatureRequest {
    render: [u32; 2],
    output: [u32; 2],
    auto_exposure: bool,
    packed: Option<bool>,
    sr_preset: u32,
    rr_preset: u32,
}

struct FeatureSlot<T = Feature> {
    feature: Option<Arc<T>>,
    refused: Option<FeatureRequest>,
    idle: SrIdle,
}

impl<T> Default for FeatureSlot<T> {
    fn default() -> Self {
        Self { feature: None, refused: None, idle: SrIdle::default() }
    }
}

impl Drop for Feature {
    fn drop(&mut self) {
        let Some(ngx) = NGX.get() else { return };
        let _held = lock();
        // SAFETY: a handle and a map from the core, used by nothing that is
        // still to run (every list that evaluated it held a share).
        unsafe {
            let result = (ngx.release)(self.handle as *mut c_void);
            if !succeeded(result) {
                tracing::warn!(result = format_args!("{result:#x}"), "DLSS: a feature could not be released");
            }
            (ngx.destroy)(self.params as *mut Params);
        }
        RELEASED.fetch_add(1, Relaxed);
    }
}

/// A context the title made.
struct Context {
    flags: u32,
    max_render: [u32; 2],
    max_upscale: [u32; 2],
    /// Shared with the thread that fills it first ([`make_first_ahead`]).
    feature: Arc<Mutex<FeatureSlot>>,
    rr_feature: Mutex<FeatureSlot>,
    dispatches: AtomicU64,
    /// Made for FSR: the runtime's side ([`crate::fsr`]); none, for DLSS/XeSS.
    fsr: Option<crate::fsr::Context>,
    /// Made for XeSS: the runtime's side ([`crate::xess`]).
    xess: Option<crate::xess::Context>,
}

/// Since the start: features made and released, the detour's answers that
/// were not the title's.
static CREATED: AtomicU64 = AtomicU64::new(0);
static RELEASED: AtomicU64 = AtomicU64::new(0);
static FORCED: AtomicU64 = AtomicU64::new(0);
/// Since the last report: evaluations, failed evaluations or creations,
/// resets asked, dispatches with nothing recorded (no host list or
/// resource), dispatches without an exposure texture, queries by type
/// (phase count, jitter, memory, other), and descriptions not known.
static EVALUATED: AtomicU64 = AtomicU64::new(0);
static FAILED: AtomicU64 = AtomicU64::new(0);
static RESETS: AtomicU64 = AtomicU64::new(0);
static SKIPPED: AtomicU64 = AtomicU64::new(0);
static NO_EXPOSURE: AtomicU64 = AtomicU64::new(0);
static QUERIES: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
/// The last dispatch's render and output size.
static SIZES: [AtomicU32; 4] = [const { AtomicU32::new(0) }; 4];
/// The jitter passed since the last report: x and y, least and most.
static JITTER: Mutex<Option<[f32; 4]>> = Mutex::new(None);
/// Diagnostics: the pre-exposure passed since the last report, least and
/// most, and how many were not finite.
#[cfg(feature = "diagnostics")]
static PRE_EXPOSURE: Mutex<Option<([f32; 2], u64)>> = Mutex::new(None);

/// Diagnostics: what a dispatch asks, as far as it stays the same from
/// frame to frame: the five resources (colour, depth, motion vectors,
/// exposure, output), the render and output sizes, a reset, and whether
/// the pre-exposure and the frame's time are finite and above 0.
#[cfg(feature = "diagnostics")]
#[derive(Clone, Copy, PartialEq, Eq)]
struct Asked {
    resources: [usize; 5],
    sizes: [u32; 4],
    reset: bool,
    sound: [bool; 2],
}

/// Diagnostics: a line at each dispatch that asks something other than the
/// one before it ([`Asked`]), the first 200: the log then has the frame at
/// which the title changed a resource, asked a reset or passed a value no
/// evaluation can use (a picture that goes black and stays so after a
/// change of scene is one of these, or is not the upscaler's).
#[cfg(feature = "diagnostics")]
fn asked(now: Asked, pre_exposure: f32, frame_ms: f32) {
    static LAST: Mutex<Option<Asked>> = Mutex::new(None);
    static SAID: AtomicU64 = AtomicU64::new(0);
    {
        let mut p = PRE_EXPOSURE.lock().unwrap_or_else(|e| e.into_inner());
        let p = p.get_or_insert(([f32::MAX, f32::MIN], 0));
        if pre_exposure.is_finite() {
            p.0 = [p.0[0].min(pre_exposure), p.0[1].max(pre_exposure)];
        } else {
            p.1 += 1;
        }
    }
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if *last == Some(now) {
        return;
    }
    let first = last.is_none();
    *last = Some(now);
    drop(last);
    if first || SAID.fetch_add(1, Relaxed) >= 200 {
        return;
    }
    let [colour, depth, vectors, exposure, output] = now.resources;
    tracing::debug!(
        frame = crate::frame::current(),
        colour = format_args!("{colour:#x}"),
        depth = format_args!("{depth:#x}"),
        motion_vectors = format_args!("{vectors:#x}"),
        exposure = format_args!("{exposure:#x}"),
        output = format_args!("{output:#x}"),
        render = format_args!("{}x{}", now.sizes[0], now.sizes[1]),
        upscale = format_args!("{}x{}", now.sizes[2], now.sizes[3]),
        reset = now.reset,
        pre_exposure,
        frame_ms,
        "upscaler: a dispatch asks other than the one before it"
    );
}

fn header_type(desc: *const u8) -> u64 {
    // SAFETY: the title passes a description, its type first.
    unsafe { desc.cast::<u64>().read_unaligned() }
}

fn read<T: Copy>(desc: *const u8, offset: usize) -> T {
    // SAFETY: a field of the description the title passed, by the layout
    // of `ffx_upscale.h`.
    unsafe { desc.add(offset).cast::<T>().read_unaligned() }
}

/// `ffxCreateContext(context, description, allocator)`: a context for the
/// upscaler taken ([`upscaler_of`]), fixed for its life; with the title's
/// own taken (the title took the FidelityFX path itself), for the default.
/// A context is written whatever the runtime answered: the title does not
/// test the result (`gctx_ffx_fsr_create_context_q`).
pub extern "system" fn create_context(context: *mut *mut c_void, desc: *const u8, _alloc: *const c_void) -> u32 {
    let _zone = larp_tracy::zone!("upscaler: create context");
    if context.is_null() || desc.is_null() {
        return FFX_PARAMETER;
    }
    if header_type(desc) != CREATE_UPSCALE {
        once_unknown("create", header_type(desc));
        return FFX_UNKNOWN_DESCTYPE;
    }
    let upscaler = match upscaler_of(taken()) {
        OWN => [DLSS, FSR, DITTO, XESS].into_iter().find(|&u| ready(u)).unwrap_or(DLSS),
        u => u,
    };
    let (fsr, xess, code) = match upscaler {
        FSR | DITTO => {
            let library = if upscaler == DITTO { crate::ffx::Library::Ditto } else { crate::ffx::Library::Amd };
            let (fsr, code) = crate::fsr::create(library, desc);
            (Some(fsr), None, code)
        }
        XESS => {
            let (xess, code) = crate::xess::create(desc);
            (None, Some(xess), code)
        }
        _ => (None, None, FFX_OK),
    };
    let ctx = Context {
        flags: read(desc, 0x10),
        max_render: [read(desc, 0x14), read(desc, 0x18)],
        max_upscale: [read(desc, 0x1C), read(desc, 0x20)],
        feature: Arc::default(),
        rr_feature: Mutex::new(FeatureSlot::default()),
        dispatches: AtomicU64::new(0),
        fsr,
        xess,
    };
    tracing::info!(
        upscaler = name(upscaler),
        flags = format_args!("{:#x}", ctx.flags),
        hdr = ctx.flags & FFX_HDR != 0,
        depth_inverted = ctx.flags & FFX_DEPTH_INVERTED != 0,
        auto_exposure = ctx.flags & FFX_AUTO_EXPOSURE != 0,
        max_render = format_args!("{}x{}", ctx.max_render[0], ctx.max_render[1]),
        max_upscale = format_args!("{}x{}", ctx.max_upscale[0], ctx.max_upscale[1]),
        "upscaler: the title made its FidelityFX context"
    );
    if ctx.fsr.is_none() && ctx.xess.is_none() {
        make_first_ahead(&ctx);
    }
    // SAFETY: the title's slot for the context.
    unsafe { context.write(Box::into_raw(Box::new(ctx)).cast()) };
    code
}

/// `ffxDestroyContext(context, allocator)`.
pub extern "system" fn destroy_context(context: *mut *mut c_void, _alloc: *const c_void) -> u32 {
    if context.is_null() {
        return FFX_PARAMETER;
    }
    // SAFETY: the title's slot, holding what `create_context` wrote.
    let ctx = unsafe { context.read() };
    if ctx.is_null() {
        return FFX_PARAMETER;
    }
    // SAFETY: made by `create_context`; the title destroys it once.
    drop(unsafe { Box::from_raw(ctx.cast::<Context>()) });
    // SAFETY: the title's slot.
    unsafe { context.write(std::ptr::null_mut()) };
    crate::rr::release_guides();
    mask_combine::clear();
    sanitize::clear();
    exposure::clear();
    tracing::debug!("upscaler: the title destroyed its FidelityFX context");
    FFX_OK
}

/// FSR's Halton number (`ffx_fsr3upscaler.cpp` `halton`).
fn halton(index: i32, base: i32) -> f32 {
    let (mut f, mut result) = (1.0f32, 0.0f32);
    let mut current = index;
    while current > 0 {
        f /= base as f32;
        result += f * (current % base) as f32;
        current = (current as f32 / base as f32).floor() as i32;
    }
    result
}

/// `ffxQuery(context, description)`: on an FSR context the runtime's
/// answer ([`crate::fsr::query`]), else answered here.
pub extern "system" fn query(context: *mut *mut c_void, desc: *mut u8) -> u32 {
    if desc.is_null() {
        return FFX_PARAMETER;
    }
    // SAFETY: the title's slot, holding what `create_context` wrote.
    let ctx = if context.is_null() { std::ptr::null_mut() } else { unsafe { context.read() } };
    if !ctx.is_null() {
        // SAFETY: made by `create_context`, alive until the title destroys
        // it.
        let ctx = unsafe { &*ctx.cast::<Context>() };
        if let Some(fsr) = &ctx.fsr
            && let Some(code) = crate::fsr::query(fsr, desc)
        {
            let i = match header_type(desc) {
                QUERY_PHASE_COUNT => 0,
                QUERY_JITTER_OFFSET => 1,
                _ => 2,
            };
            QUERIES[i].fetch_add(1, Relaxed);
            return code;
        }
    }
    let desc = desc.cast_const();
    match header_type(desc) {
        QUERY_PHASE_COUNT => {
            QUERIES[0].fetch_add(1, Relaxed);
            let render: u32 = read(desc, 0x10);
            let display: u32 = read(desc, 0x14);
            let out: *mut i32 = read(desc, 0x18);
            if render == 0 || out.is_null() {
                return FFX_PARAMETER;
            }
            // As FSR: 8 times the ratio of pixel areas, with NVIDIA's DLSS minimum floor
            // (16 phases for DLSS SR, 32 phases for Ray Reconstruction).
            let by_size = (8.0f32 * (display as f32 / render as f32).powf(2.0)).ceil() as i32;
            let count = if crate::rr::ready() {
                by_size.max(32)
            } else {
                by_size.max(16)
            };
            // SAFETY: the title's out pointer.
            unsafe { out.write(count) };
            FFX_OK
        }
        QUERY_JITTER_OFFSET => {
            QUERIES[1].fetch_add(1, Relaxed);
            let index: i32 = read(desc, 0x10);
            let count: i32 = read(desc, 0x14);
            let (x, y): (*mut f32, *mut f32) = (read(desc, 0x18), read(desc, 0x20));
            if count <= 0 || x.is_null() || y.is_null() {
                return FFX_PARAMETER;
            }
            let i = index.rem_euclid(count) + 1;
            // SAFETY: the title's out pointers.
            unsafe {
                x.write(halton(i, 2) - 0.5);
                y.write(halton(i, 3) - 0.5);
            }
            FFX_OK
        }
        QUERY_GPU_MEMORY => {
            QUERIES[2].fetch_add(1, Relaxed);
            let out: *mut u64 = read(desc, 0x10);
            if out.is_null() {
                return FFX_PARAMETER;
            }
            // SAFETY: `FfxApiEffectMemoryUsage`: total, aliasable.
            unsafe {
                out.write_unaligned(0);
                out.add(1).write_unaligned(0);
            }
            FFX_OK
        }
        other => {
            QUERIES[3].fetch_add(1, Relaxed);
            once_unknown("query", other);
            FFX_UNKNOWN_DESCTYPE
        }
    }
}

fn once_unknown(call: &str, kind: u64) {
    static SAID: AtomicBool = AtomicBool::new(false);
    if !SAID.swap(true, Relaxed) {
        tracing::warn!(call, kind = format_args!("{kind:#x}"), "DLSS: a FidelityFX description of a kind not answered (said once)");
    }
}

fn once_failed(what: &str, result: u32) {
    FAILED.fetch_add(1, Relaxed);
    static SAID: AtomicBool = AtomicBool::new(false);
    if !SAID.swap(true, Relaxed) {
        tracing::error!(
            what,
            result = format_args!("{result:#x}"),
            "DLSS: a call failed; the title's upscaled picture is not written (said once; counted)"
        );
    }
}

/// The perf-quality value for a render-to-output ratio. A size on the
/// title's grid ([`GRID`]) lies a little to either side of its mode's
/// ratio.
fn perf_quality(ratio: f32) -> i32 {
    match ratio {
        r if r >= 0.98 => 5,  // DLAA
        r if r >= 0.65 => 2,  // MaxQuality (0.667)
        r if r >= 0.57 => 1,  // Balanced (0.58)
        r if r >= 0.49 => 0,  // MaxPerf (0.5)
        _ => 3,               // UltraPerformance (0.333)
    }
}

fn sr_override(value: &str) -> Option<bool> {
    parse_rr_flag(value)
}

fn int8_module_loaded() -> bool {
    unsafe extern "system" {
        fn GetModuleHandleW(lpModuleName: *const u16) -> *mut core::ffi::c_void;
    }
    use windows::core::w;
    for name in [
        w!("dlss_unlocked.dll"),
        w!("dlssg_for_sm86.dll"),
        w!("nvngx_dlss_int8.dll"),
        w!("MFGUnlocker.dll"),
    ] {
        // SAFETY: static null-terminated wide string passed to GetModuleHandleW.
        if unsafe { !GetModuleHandleW(name.as_ptr()).is_null() } {
            return true;
        }
    }
    false
}

fn int8_acceleration_detected_with(env_val: Option<&str>, module_loaded: bool) -> bool {
    if env_val.and_then(parse_rr_flag) == Some(true) {
        return true;
    }
    if env_val.and_then(parse_rr_flag) == Some(false) {
        return false;
    }
    module_loaded
}

fn int8_acceleration_detected() -> bool {
    static DETECTED: OnceLock<bool> = OnceLock::new();
    *DETECTED.get_or_init(|| {
        let env = std::env::var("LARP_DLSS_INT8").ok();
        let on = int8_acceleration_detected_with(env.as_deref(), int8_module_loaded());
        if on {
            tracing::info!("DLSS INT8 acceleration detected");
        }
        on
    })
}

/// LARP_DLSS_KEEP_SR: 1/true/on/yes keeps SR resident, 0/false/off/no
/// releases it on the first RR success. Unset or unrecognized selects auto
/// (keeps SR resident when INT8 acceleration is detected).
fn keep_sr_with_rr() -> Option<bool> {
    static KEEP: OnceLock<Option<bool>> = OnceLock::new();
    *KEEP.get_or_init(|| {
        std::env::var("LARP_DLSS_KEEP_SR")
            .ok()
            .and_then(|s| sr_override(&s))
            .or_else(|| int8_acceleration_detected().then_some(true))
    })
}

enum SrBackoff {
    Armed,
    Released(Instant),
    Disabled,
}

static SR_BACKOFF: Mutex<SrBackoff> = Mutex::new(SrBackoff::Armed);

impl SrBackoff {
    fn created(&mut self, started: Instant) {
        if let Self::Released(released) = *self
            && let Some(elapsed) = started.checked_duration_since(released)
        {
            if elapsed < Duration::from_secs(15) {
                *self = Self::Disabled;
                tracing::info!("DLSS: SR needed again soon after release, keeping it resident for this session");
            } else {
                *self = Self::Armed;
            }
        }
    }
}

#[derive(Default)]
struct SrIdle {
    last_rr: u64,
    clean: u32,
    since: Option<Instant>,
}

impl SrIdle {
    // Brief fades can alternate RR and SR. Require
    // both elapsed time and consecutive successes before querying DXGI.
    fn after_rr(
        &mut self,
        dispatch: u64,
        keep: Option<bool>,
        now: Instant,
        backoff: &Mutex<SrBackoff>,
        room: impl FnOnce() -> bool,
    ) -> bool {
        if let Some(keep) = keep {
            return !keep;
        }
        if self.last_rr.checked_add(1) != Some(dispatch) {
            *self = Self::default();
        }
        self.last_rr = dispatch;
        self.clean = self.clean.saturating_add(1);
        let since = *self.since.get_or_insert(now);
        if self.clean < 4 || now.duration_since(since) < Duration::from_secs(3) {
            return false;
        }
        *self = Self::default();
        let mut backoff = backoff.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(*backoff, SrBackoff::Disabled) || room() {
            return false;
        }
        *backoff = SrBackoff::Released(now);
        true
    }
}

fn keep_sr_room(budget: u64, used: u64) -> bool {
    budget >= 10 << 30 && budget.saturating_sub(used) >= 1 << 30
}

fn release_idle<T>(slot: &Mutex<FeatureSlot<T>>, release: impl FnOnce(&mut SrIdle) -> bool) -> bool {
    let mut slot = slot.lock().unwrap_or_else(|e| e.into_inner());
    if slot.feature.is_none() || !release(&mut slot.idle) {
        return false;
    }
    let feature = slot.feature.take();
    drop(slot);
    drop(feature);
    true
}

fn ensure_feature(
    ngx: &Ngx,
    ctx: &Context,
    slot: &Mutex<FeatureSlot>,
    list: &crate::host::HostList,
    raw: *mut c_void,
    render: [u32; 2],
    request: FeatureRequest,
) -> (Option<Arc<Feature>>, bool) {
    let mut slot = slot.lock().unwrap_or_else(|e| e.into_inner());
    slot.idle = SrIdle::default();
    let fits = slot.feature.as_ref().is_some_and(|f| {
        f.output == request.output
            && render[0] <= f.render[0]
            && render[1] <= f.render[1]
            && (f.auto_exposure || !request.auto_exposure)
            && f.sr_preset == request.sr_preset
            && f.rr_preset == request.rr_preset
    });
    if fits {
        return (slot.feature.clone(), false);
    }
    if slot.refused == Some(request) {
        let old = slot.feature.take();
        drop(slot);
        drop(old);
        return (None, false);
    }
    crate::cardzones::own(list, CARD_UPSCALING);
    let made = {
        let _held = lock();
        make_feature(ngx, ctx.flags, raw, request)
    };
    slot.refused = made.is_none().then_some(request);
    let feature = made.map(Arc::new);
    let old = std::mem::replace(&mut slot.feature, feature.clone());
    drop(slot);
    drop(old);
    (feature, true)
}

const RR_PRESET_E: u32 = 5;
const RR_PRESET_F: u32 = 6;
const RR_PRESET_F_MIN_DRIVER: u32 = 58_000;

static TITLE_MASKS_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Whether title reactive/transparency masks are enabled (`LARP_UPSCALER_MASKS`, default `true`).
pub fn upscaler_masks_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("LARP_UPSCALER_MASKS")
            .ok()
            .is_none_or(|v| !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
    })
}

/// Records whether the title's mask pass is active for the current frame.
pub fn set_title_masks_active(v: bool) {
    TITLE_MASKS_ACTIVE.store(v, Relaxed);
}

/// Returns whether the title's mask pass is active.
pub fn title_masks_active() -> bool {
    TITLE_MASKS_ACTIVE.load(Relaxed)
}

/// Exposure contract for NGX SR and RR: never set `DLSS_AUTO_EXPOSURE`
/// simultaneously with `ExposureTexture`; use `DLSS_AUTO_EXPOSURE` whenever
/// the title asked for auto-exposure without an explicit exposure texture, or
/// when no exposure texture is available.
pub(crate) fn resolve_exposure_contract(
    _rr: bool,
    ctx_auto_exposure: bool,
    exposure_given: bool,
) -> (bool, bool) {
    if exposure_given {
        (false, true)
    } else {
        (ctx_auto_exposure || !exposure_given, false)
    }
}

/// Driver-gates RR Preset F (`6`) to NVIDIA driver `>= 580.00` (`58000`).
pub(crate) fn rr_render_preset_for_driver(preset: u32, driver_version: Option<u32>) -> (u32, bool) {
    if preset == RR_PRESET_F && driver_version.is_some_and(|v| v > 0 && v < RR_PRESET_F_MIN_DRIVER) {
        (RR_PRESET_E, true)
    } else {
        (preset, false)
    }
}

fn view_to_clip(planes: [f32; 2], fov: f32, aspect: f32, depth_inverted: bool) -> Option<[[f32; 4]; 4]> {
    const FAR_LIMIT: f32 = 1.0e6;
    let near = planes[0].min(planes[1]);
    let far = planes[0].max(planes[1]);
    if !(near.is_finite()
        && !far.is_nan()
        && near > 0.0
        && near < far
        && fov.is_finite()
        && fov > 0.01
        && fov < 3.1
        && aspect.is_finite()
        && aspect > 0.1
        && aspect < 10.0)
    {
        return None;
    }
    let sx = 1.0 / ((fov / 2.0).tan() * aspect);
    let sy = 1.0 / (fov / 2.0).tan();
    let (a, b) = match (far >= FAR_LIMIT, depth_inverted) {
        (false, false) => (far / (far - near), -near * far / (far - near)),
        (false, true) => (-near / (far - near), near * far / (far - near)),
        (true, false) => (1.0, -near),
        (true, true) => (0.0, near),
    };
    Some([
        [sx, 0.0, 0.0, 0.0],
        [0.0, sy, 0.0, 0.0],
        [0.0, 0.0, a, 1.0],
        [0.0, 0.0, b, 0.0],
    ])
}

/// Has the run's first feature made on a thread of its own while the title
/// loads. The title says its sizes a minute or more before it first
/// dispatches, and the first feature of its sizes on a PC has NVIDIA's driver
/// compile the network (kept on disk from then on), seconds in which the
/// title's first picture stands still. A dispatch meanwhile waits at the slot
/// as it would for its own feature, and one that asks for another feature
/// makes that, as before. Not with Ray Reconstruction, which has a feature of
/// its own. `LARP_DLSS_AHEAD=0` leaves the first dispatch to make it.
fn make_first_ahead(ctx: &Context) {
    static DONE: AtomicBool = AtomicBool::new(false);
    let Some(ngx) = NGX.get() else { return };
    if !crate::switch_on("LARP_DLSS_AHEAD")
        || crate::rr::asked()
        || ctx.max_render.contains(&0)
        || ctx.max_upscale.contains(&0)
        || DONE.swap(true, Relaxed)
    {
        return;
    }
    let (slot, flags) = (Arc::clone(&ctx.feature), ctx.flags);
    // What the title's first dispatch will ask for: its context's sizes.
    let request = FeatureRequest {
        render: ctx.max_render,
        output: ctx.max_upscale,
        auto_exposure: flags & FFX_AUTO_EXPOSURE != 0,
        packed: None,
        sr_preset: sr_preset(),
        rr_preset: 0,
    };
    let work = move || {
        let since = Instant::now();
        let Some(host) = crate::host::host() else { return };
        let made = fill_ahead(&slot, || {
            on_own_list(&host.device, |list| {
                let _held = lock();
                make_feature(ngx, flags, list.as_raw(), request)
            })
        });
        tracing::info!(made, ms = since.elapsed().as_millis() as u64, "DLSS: the first feature, while the title loads");
    };
    // No thread: the first dispatch makes it.
    let _ = std::thread::Builder::new().name("larp dlss ahead".to_owned()).spawn(work);
}

/// Fills an empty `slot`, and says whether it did.
fn fill_ahead<T>(slot: &Mutex<FeatureSlot<T>>, make: impl FnOnce() -> Option<T>) -> bool {
    let mut slot = slot.lock().unwrap_or_else(|e| e.into_inner());
    if slot.feature.is_some() || slot.refused.is_some() {
        return false;
    }
    slot.feature = make().map(Arc::new);
    slot.feature.is_some()
}

/// Runs what `record` puts on a list, on a queue of its own (the title's are
/// not held up), and waits for the card: what `record` gave, if it all ran.
fn on_own_list<T>(device: &ID3D12Device, record: impl FnOnce(&ID3D12GraphicsCommandList) -> Option<T>) -> Option<T> {
    let run = || -> windows::core::Result<Option<T>> {
        // SAFETY: plain objects of the host's device, kept until the card is
        // done with them.
        unsafe {
            let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                ..Default::default()
            })?;
            let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
            let list: ID3D12GraphicsCommandList =
                device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)?;
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
            let Some(made) = record(&list) else { return Ok(None) };
            list.Close()?;
            queue.ExecuteCommandLists(&[Some(list.cast()?)]);
            queue.Signal(&fence, 1)?;
            // No event: waits here.
            fence.SetEventOnCompletion(1, windows::Win32::Foundation::HANDLE::default())?;
            Ok(Some(made))
        }
    };
    run().unwrap_or_else(|e| {
        tracing::warn!(error = %e, "DLSS: the first feature was not made while the title loads");
        None
    })
}

/// Makes a feature on `list` for a render size up to `render` and an output
/// of `output`, with the title's context `title_flags`.
fn make_feature(
    ngx: &Ngx,
    title_flags: u32,
    list: *mut c_void,
    request: FeatureRequest,
) -> Option<Feature> {
    let FeatureRequest { render, output, auto_exposure, packed, sr_preset: req_sr_preset, rr_preset } = request;
    let started = Instant::now();
    let _zone = larp_tracy::zone!("upscaler: make the feature");
    let mut params = std::ptr::null_mut();
    // SAFETY: the export; it writes the map's pointer.
    let result = unsafe { (ngx.allocate)(&mut params) };
    if !succeeded(result) || params.is_null() {
        once_failed("allocating a parameter map", result);
        return None;
    }
    let map = Map { params, layout: ngx.layout };
    let quality = perf_quality(render[0] as f32 / output[0].max(1) as f32);
    let mut flags = 0;
    if title_flags & FFX_HDR != 0 {
        flags |= DLSS_IS_HDR;
    }
    if title_flags & FFX_DISPLAY_RESOLUTION_MV == 0 {
        flags |= DLSS_MV_LOW_RES;
    }
    if title_flags & FFX_MV_JITTERED != 0 {
        flags |= DLSS_MV_JITTERED;
    }
    if title_flags & FFX_DEPTH_INVERTED != 0 {
        flags |= DLSS_DEPTH_INVERTED;
    }
    if auto_exposure {
        flags |= DLSS_AUTO_EXPOSURE;
    }
    map.set_u32(c"CreationNodeMask", 1);
    map.set_u32(c"VisibilityNodeMask", 1);
    map.set_u32(c"Width", render[0]);
    map.set_u32(c"Height", render[1]);
    map.set_u32(c"OutWidth", output[0]);
    map.set_u32(c"OutHeight", output[1]);
    map.set_i32(c"PerfQualityValue", quality);
    map.set_i32(c"DLSS.Feature.Create.Flags", flags);
    map.set_i32(c"DLSS.Enable.Output.Subrects", 0);
    map.set_i32(c"FreeMemOnReleaseFeature", 1);
    let (feature_id, hints, preset_val) = if let Some(is_packed) = packed {
        map.set_i32(c"DLSS.Denoise.Mode", 1);
        map.set_i32(c"DLSS.Roughness.Mode", i32::from(is_packed));
        map.set_i32(c"DLSS.Use.HW.Depth", 1);
        (
            NGX_FEATURE_SUPER_SAMPLING_DENOISING,
            [
                c"RayReconstruction.Hint.Render.Preset.DLAA",
                c"RayReconstruction.Hint.Render.Preset.Quality",
                c"RayReconstruction.Hint.Render.Preset.Balanced",
                c"RayReconstruction.Hint.Render.Preset.Performance",
                c"RayReconstruction.Hint.Render.Preset.UltraPerformance",
                c"RayReconstruction.Hint.Render.Preset.UltraQuality",
            ],
            {
                let driver_ver = crate::host::host().and_then(|h| h.nvidia_driver_version());
                let (effective, clamped) = rr_render_preset_for_driver(rr_preset, driver_ver);
                if clamped {
                    static SAID_CLAMP: AtomicBool = AtomicBool::new(false);
                    if !SAID_CLAMP.swap(true, Relaxed) {
                        tracing::info!(?driver_ver, "Ray Reconstruction: NVIDIA driver < 580.00; clamping Preset F to Preset E");
                    }
                }
                effective
            },
        )
    } else {
        (
            NGX_FEATURE_SUPER_SAMPLING,
            [
                c"DLSS.Hint.Render.Preset.DLAA",
                c"DLSS.Hint.Render.Preset.Quality",
                c"DLSS.Hint.Render.Preset.Balanced",
                c"DLSS.Hint.Render.Preset.Performance",
                c"DLSS.Hint.Render.Preset.UltraPerformance",
                c"DLSS.Hint.Render.Preset.UltraQuality",
            ],
            if req_sr_preset != 0 { req_sr_preset } else { ngx.preset },
        )
    };
    for hint in hints {
        map.set_u32(hint, preset_val);
    }
    let mut handle = std::ptr::null_mut();
    // (What the feature takes of the card is in no pool of the account:
    // the system's figures around its making say it.)
    let memory = |when| {
        if let Some(host) = crate::host::host() {
            host.log_video_memory(when);
        }
    };
    memory("right before the DLSS feature is made");
    // SAFETY: an open host list, a map of the core's and its out pointer.
    let result = unsafe { (ngx.create)(list, feature_id, params, &mut handle) };
    memory("right after the DLSS feature is made");
    if !succeeded(result) || handle.is_null() {
        // SAFETY: a map from `allocate`.
        unsafe { (ngx.destroy)(params) };
        once_failed("creating the feature", result);
        return None;
    }
    CREATED.fetch_add(1, Relaxed);
    if packed.is_none() {
        SR_BACKOFF.lock().unwrap_or_else(|e| e.into_inner()).created(started);
    }
    tracing::info!(
        render = format_args!("{}x{}", render[0], render[1]),
        output = format_args!("{}x{}", output[0], output[1]),
        perf_quality = quality,
        preset = preset_name(preset_val),
        rr = packed.is_some(),
        flags = format_args!("{flags:#x}"),
        "DLSS: feature made"
    );
    Some(Feature {
        handle: handle as usize,
        params: params as usize,
        render,
        output,
        auto_exposure,
        sr_preset: req_sr_preset,
        rr_preset,
        last_evaluated: AtomicU64::new(0),
    })
}

/// A title resource's host copy, made readable as a draw's shader view is
/// (`draw.rs` `readable`): the title hands its upscaler inputs in a layout
/// shaders read them in.
fn input(list: &crate::host::HostList, resource: This) -> Option<*mut c_void> {
    input_resource(list, resource).map(ID3D12Resource::as_raw)
}

/// As [`input`], the host copy itself (for [`crate::fsr`]).
pub(crate) fn input_resource<'a>(list: &crate::host::HostList, resource: This) -> Option<&'a ID3D12Resource> {
    const NON_PIXEL_SHADER_RESOURCE: u32 = 0x40;
    if resource.is_null() {
        return None;
    }
    let aliased = crate::resource::alias_of(resource).is_some_and(|source| crate::texture::alias(list, resource, source));
    #[cfg(feature = "diagnostics")]
    if !aliased
        && let Some(t) = crate::resource::host_resource(resource)
        && crate::texture::title_written(t)
    {
        crate::texture::used(resource);
    }
    #[cfg(not(feature = "diagnostics"))]
    let _ = aliased;
    crate::list::uses(list, resource, NON_PIXEL_SHADER_RESOURCE);
    crate::resource::host_resource(resource)
}

/// The output's host copy: the title hands its upscaler an output in the
/// unordered access layout.
fn output(list: &crate::host::HostList, resource: This) -> Option<*mut c_void> {
    output_resource(list, resource).map(ID3D12Resource::as_raw)
}

/// As [`output`], the host copy itself (for [`crate::fsr`]).
pub(crate) fn output_resource<'a>(list: &crate::host::HostList, resource: This) -> Option<&'a ID3D12Resource> {
    const UNORDERED_ACCESS: u32 = 0x8;
    if resource.is_null() {
        return None;
    }
    crate::list::uses(list, resource, UNORDERED_ACCESS);
    crate::resource::host_resource(resource)
}

/// What the card's time in the feature's making and evaluation goes under
/// (`crate::cardzones`).
pub(crate) const CARD_UPSCALING: &str = "layer: DLSS upscaling";

/// `ffxDispatch(context, description)`: on an FSR context the runtime's
/// dispatch ([`crate::fsr::dispatch`]), else DLSS evaluated where the
/// title's list stands.
pub extern "system" fn dispatch(context: *mut *mut c_void, desc: *const u8) -> u32 {
    let _zone = larp_tracy::zone!("upscaler: evaluate");
    if context.is_null() || desc.is_null() {
        return FFX_PARAMETER;
    }
    if header_type(desc) != DISPATCH_UPSCALE {
        once_unknown("dispatch", header_type(desc));
        return FFX_UNKNOWN_DESCTYPE;
    }
    // SAFETY: the title's slot, holding what `create_context` wrote.
    let ctx = unsafe { context.read() };
    if ctx.is_null() {
        return FFX_PARAMETER;
    }
    // SAFETY: made by `create_context`, alive until the title destroys it.
    let ctx = unsafe { &*ctx.cast::<Context>() };
    let title_list = read::<usize>(desc, 0x10) as This;
    // `FfxApiResource`: the resource first, 0x30 bytes each.
    let resource = |offset: usize| read::<usize>(desc, offset) as This;
    let (color, depth, vectors, exposure, reactive, transparency, out) = (
        resource(0x18),
        resource(0x48),
        resource(0x78),
        resource(0xA8),
        resource(0xD8),
        resource(0x108),
        resource(0x138),
    );
    let reactive_state: u32 = read(desc, 0xD8 + 0x28);
    let transparency_state: u32 = read(desc, 0x108 + 0x28);
    let mut jitter: [f32; 2] = [read(desc, 0x168), read(desc, 0x16C)];
    if ctx.fsr.is_none() && NGX.get().is_some_and(|ngx| ngx.negate_jitter) {
        jitter = [-jitter[0], -jitter[1]];
    }
    let scale: [f32; 2] = [read(desc, 0x170), read(desc, 0x174)];
    let render: [u32; 2] = [read(desc, 0x178), read(desc, 0x17C)];
    let upscale: [u32; 2] = [read(desc, 0x180), read(desc, 0x184)];
    let frame_ms: f32 = read(desc, 0x190);
    let pre_exposure: f32 = read(desc, 0x194);
    let reset = read::<u8>(desc, 0x198) != 0;
    let dispatch_flags: u32 = read(desc, 0x1AC);
    if dispatch_flags != 0 && ctx.fsr.is_none() {
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Relaxed) {
            tracing::warn!(flags = format_args!("{dispatch_flags:#x}"), "DLSS: a dispatch has FidelityFX flags DLSS has no input for (said once)");
        }
    }
    for (i, v) in render.iter().chain(&upscale).enumerate() {
        SIZES[i].store(*v, Relaxed);
    }
    {
        let mut j = JITTER.lock().unwrap_or_else(|e| e.into_inner());
        let j = j.get_or_insert([f32::MAX, f32::MIN, f32::MAX, f32::MIN]);
        *j = [j[0].min(jitter[0]), j[1].max(jitter[0]), j[2].min(jitter[1]), j[3].max(jitter[1])];
    }
    {
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Relaxed) {
            tracing::debug!(
                render = format_args!("{}x{}", render[0], render[1]),
                upscale = format_args!("{}x{}", upscale[0], upscale[1]),
                jitter = format_args!("{} {}", jitter[0], jitter[1]),
                motion_scale = format_args!("{} {}", scale[0], scale[1]),
                frame_ms,
                pre_exposure,
                reset,
                exposure_given = !exposure.is_null(),
                upscaler = if ctx.fsr.is_some() {
                    "FSR"
                } else if ctx.xess.is_some() {
                    "XeSS"
                } else {
                    "DLSS"
                },
                "upscaler: the title's first upscaler dispatch"
            );
        }
    }
    #[cfg(feature = "diagnostics")]
    asked(
        Asked {
            resources: [color, depth, vectors, exposure, out].map(|r| r as usize),
            sizes: [render[0], render[1], upscale[0], upscale[1]],
            reset,
            sound: [pre_exposure.is_finite() && pre_exposure > 0.0, frame_ms.is_finite() && frame_ms > 0.0],
        },
        pre_exposure,
        frame_ms,
    );
    if let Some(fsr) = &ctx.fsr {
        return crate::fsr::dispatch(fsr, ctx.flags, desc, title_list);
    }
    if let Some(xess) = &ctx.xess {
        let mut code = FFX_ERROR;
        let mut ran = false;
        crate::list::with_state(title_list, |list, state| {
            ran = true;
            let reset = reset || crate::rr::switching(crate::rr::Denoiser::XeSs);
            let asked = crate::xess::Dispatch {
                color,
                depth,
                vectors,
                exposure,
                output: out,
                jitter,
                vectors_scale: scale,
                render,
                upscale,
                pre_exposure,
                reset,
            };
            if crate::xess::dispatch(xess, list, state, &asked).is_err() {
                return;
            }
            code = FFX_OK;
            crate::rr::took(crate::rr::Denoiser::XeSs);
            crate::dlssfg::dispatched(
                list,
                title_list,
                &crate::dlssfg::Dispatched {
                    depth,
                    vectors,
                    render,
                    upscale,
                    vectors_scale: scale,
                    jitter,
                    reset,
                    planes: [read::<f32>(desc, 0x19C), read::<f32>(desc, 0x1A0)],
                    fov: read::<f32>(desc, 0x1A4),
                    depth_inverted: ctx.flags & FFX_DEPTH_INVERTED != 0,
                    vectors_jittered: ctx.flags & FFX_MV_JITTERED != 0,
                    vectors_at_output: ctx.flags & FFX_DISPLAY_RESOLUTION_MV != 0,
                },
            );
        });
        if !ran {
            static SAID: AtomicBool = AtomicBool::new(false);
            if !SAID.swap(true, Relaxed) {
                tracing::warn!(
                    list = format_args!("{:#x}", title_list as usize),
                    "XeSS: a dispatch recorded nothing; the list the title named has no host list (said once)"
                );
            }
        }
        return code;
    }
    let Some(ngx) = NGX.get() else { return FFX_ERROR };
    let mut code = FFX_ERROR;
    let mut ran = false;
    let (title_color, title_depth, title_vectors, title_out) = (color, depth, vectors, out);
    let dispatch_id = ctx.dispatches.fetch_add(1, Relaxed) + 1;
    crate::list::with_state(title_list, |list, state| {
        ran = true;
        if crate::prep_meter::wave10::options().dlss {
            crate::cardzones::own(list, "w10 DLSS inputs");
        }
        let color_res = input_resource(list, title_color).cloned();
        let depth_res = input_resource(list, title_depth).cloned();
        let vectors_res = input_resource(list, title_vectors).cloned();
        let found = (input(list, color), input(list, depth), input(list, vectors), output(list, out));
        let (Some(color), Some(depth), Some(vectors), Some(out)) = found else {
            SKIPPED.fetch_add(1, Relaxed);
            static SAID: AtomicBool = AtomicBool::new(false);
            if !SAID.swap(true, Relaxed) {
                tracing::warn!(
                    colour = found.0.is_some(),
                    depth = found.1.is_some(),
                    motion_vectors = found.2.is_some(),
                    output = found.3.is_some(),
                    "DLSS: a dispatch recorded nothing; a resource the title named has no host copy (false), and the \
                     output keeps what it had (said once; counted)"
                );
            }
            return;
        };
        let mv_size = if ctx.flags & FFX_DISPLAY_RESOLUTION_MV != 0 { upscale } else { render };
        let sanitized = sanitize::record_pair(list, color_res.as_ref(), vectors_res.as_ref(), render, mv_size);
        let clean_color_res = sanitized.as_ref().and_then(|s| s.color.clone());
        let clean_vectors_res = sanitized.as_ref().and_then(|s| s.vectors.clone());
        let clean_color = clean_color_res.as_ref().map_or(color, Interface::as_raw);
        let clean_vectors = clean_vectors_res.as_ref().map_or(vectors, Interface::as_raw);

        let title_exposure = input(list, exposure);
        let safe_jitter = sanitize_jitter(jitter);
        let safe_scale = sanitize_mv_scale(scale);
        let (safe_pre_exposure, safe_frame_ms) = sanitize_scalars(pre_exposure, frame_ms);
        let scene_exposure_res = if title_exposure.is_none()
            && (ctx.flags & FFX_AUTO_EXPOSURE == 0)
            && (ctx.flags & FFX_HDR != 0)
        {
            clean_color_res
                .as_ref()
                .or(color_res.as_ref())
                .and_then(|c| exposure::record(list, c, render, safe_frame_ms, reset))
        } else {
            None
        };
        let exposure = title_exposure.or_else(|| scene_exposure_res.as_ref().map(Interface::as_raw));
        if exposure.is_none() {
            NO_EXPOSURE.fetch_add(1, Relaxed);
        }
        let raw = list.raw().as_raw();
        let wanted_render = [ctx.max_render[0].max(render[0]), ctx.max_render[1].max(render[1])];
        let (sr_auto_exposure, sr_bind_exposure) =
            resolve_exposure_contract(false, ctx.flags & FFX_AUTO_EXPOSURE != 0, exposure.is_some());
        let (rr_auto_exposure, rr_bind_exposure) =
            resolve_exposure_contract(true, ctx.flags & FFX_AUTO_EXPOSURE != 0, exposure.is_some());
        let auto_exposure = sr_auto_exposure;
        if reset {
            crate::rr::reset_refusal_latch();
        }
        let planes = [read::<f32>(desc, 0x19C), read::<f32>(desc, 0x1A0)];
        let fov = read::<f32>(desc, 0x1A4);
        let depth_inverted = ctx.flags & FFX_DEPTH_INVERTED != 0;
        let vtc = view_to_clip(planes, fov, render[0] as f32 / render[1].max(1) as f32, depth_inverted);
        crate::denoise::note_upscale_frame(title_vectors as usize, vtc, safe_scale, depth_inverted);
        let (reactive_res, transparency_res) = if upscaler_masks_enabled() {
            (
                (!reactive.is_null()).then(|| input_resource(list, reactive).cloned()).flatten(),
                (!transparency.is_null()).then(|| input_resource(list, transparency).cloned()).flatten(),
            )
        } else {
            (None, None)
        };

        if crate::rr::ready()
            && let Some(guides) = crate::rr::gather(
                list,
                render,
                ctx.flags,
                clean_color_res.as_ref().or(color_res.as_ref()),
                depth_res.as_ref(),
                reactive_res.as_ref(),
                transparency_res.as_ref(),
            )
        {
            let wtv = guides.view.map(|v| v.world_to_view);
            if guides.hit.is_none() || wtv.is_none() || vtc.is_none() {
                static SAID_SKIP_EVAL: AtomicBool = AtomicBool::new(false);
                if !SAID_SKIP_EVAL.swap(true, Relaxed) {
                    tracing::info!(
                        has_hit = guides.hit.is_some(),
                        has_wtv = wtv.is_some(),
                        has_vtc = vtc.is_some(),
                        "Ray Reconstruction: waiting for mandatory hit/camera guides before NGX evaluate (SR fallback without counting refusal)"
                    );
                }
            } else {
            let rr_request = FeatureRequest {
                render: wanted_render,
                output: upscale,
                auto_exposure: rr_auto_exposure,
                packed: Some(guides.packed),
                sr_preset: 0,
                rr_preset: crate::rr::preset(),
            };
            let (rr_feature, rr_made) = ensure_feature(ngx, ctx, &ctx.rr_feature, list, raw, render, rr_request);
            if let Some(rr_feature) = rr_feature {
                let rr_reset = reset || rr_made || crate::rr::switching(crate::rr::Denoiser::Rr);
                let specular_mv = guides.specular_mv.clone().or_else(|| {
                    let depth_tex = depth_res.as_ref()?;
                    let vec_tex = clean_vectors_res.as_ref().or(vectors_res.as_ref())?;
                    crate::rr::motion::record(
                        list,
                        &guides,
                        crate::rr::motion::Inputs {
                            dispatch: dispatch_id,
                            reset: rr_reset,
                            render,
                            projection: vtc,
                            scale: safe_scale,
                            depth: depth_tex,
                            vectors: vec_tex,
                            glass: transparency_res.as_ref(),
                        },
                    )
                });
                let rr_bias = guides.reactive.clone().or_else(|| {
                    mask_combine::record_combined(
                        list,
                        reactive_res.as_ref(),
                        transparency_res.as_ref(),
                        clean_color_res.as_ref().or(color_res.as_ref()),
                        render,
                        true,
                    )
                });
                let map = Map { params: rr_feature.params as *mut Params, layout: ngx.layout };
                crate::cardzones::own(list, CARD_UPSCALING);
                let (result, rr_reset) = {
                    let _held = lock();
                    let rr_reset = rr_feature.needs_reset(dispatch_id, rr_reset);
                    map.set_resource(c"Color", guides.sanitized_color.as_ref().map_or(clean_color, Interface::as_raw));
                    map.set_resource(c"Output", out);
                    map.set_resource(c"Depth", depth);
                    map.set_resource(c"MotionVectors", clean_vectors);
                    map.set_resource(c"ExposureTexture", if rr_bind_exposure { exposure.unwrap_or(std::ptr::null_mut()) } else { std::ptr::null_mut() });
                    map.set_f32(c"Jitter.Offset.X", safe_jitter[0]);
                    map.set_f32(c"Jitter.Offset.Y", safe_jitter[1]);
                    map.set_f32(c"MV.Scale.X", safe_scale[0]);
                    map.set_f32(c"MV.Scale.Y", safe_scale[1]);
                    map.set_i32(c"Reset", i32::from(rr_reset));
                    map.set_f32(c"Sharpness", 0.0);
                    map.set_u32(c"DLSS.Render.Subrect.Dimensions.Width", render[0]);
                    map.set_u32(c"DLSS.Render.Subrect.Dimensions.Height", render[1]);
                    map.set_f32(c"DLSS.Pre.Exposure", safe_pre_exposure);
                    map.set_f32(c"DLSS.Exposure.Scale", 1.0);
                    map.set_f32(c"FrameTimeDeltaInMsec", safe_frame_ms);
                    map.set_resource(c"GBuffer.DiffuseAlbedo", guides.albedo.as_raw());
                    map.set_resource(c"GBuffer.SpecularAlbedo", guides.specular.as_raw());
                    map.set_resource(c"GBuffer.Normals", guides.normals.as_raw());
                    map.set_resource(c"GBuffer.Roughness", guides.roughness.as_ref().map_or(std::ptr::null_mut(), Interface::as_raw));
                    map.set_resource(c"DLSSD.SpecularHitDistance", guides.hit.as_ref().map_or(std::ptr::null_mut(), Interface::as_raw));
                    map.set_resource(c"DLSS.Input.Bias.Current.Color.Mask", rr_bias.as_ref().map_or(std::ptr::null_mut(), Interface::as_raw));
                    map.set_resource(c"TransparencyMask", transparency_res.as_ref().map_or(std::ptr::null_mut(), Interface::as_raw));
                    map.set_resource(c"GBuffer.SpecularMvec", specular_mv.as_ref().map_or(std::ptr::null_mut(), Interface::as_raw));
                    map.set_pointer(c"WorldToViewMatrix", wtv.as_ref().map_or(std::ptr::null(), |m| m.as_ptr().cast()));
                    map.set_pointer(c"ViewToClipMatrix", vtc.as_ref().map_or(std::ptr::null(), |m| m.as_ptr().cast()));
                    // SAFETY: open host list, live RR feature, guide textures and parameter map.
                    let result = crate::denoise::with_gpu_timer(list, crate::denoise::RayDenoiserMode::DlssRr, || unsafe {
                        (ngx.evaluate)(raw, rr_feature.handle as *const c_void, map.params, std::ptr::null())
                    });
                    rr_feature.evaluated(dispatch_id, result);
                    (result, rr_reset)
                };
                state.after_foreign(list);
                list.hold(Box::new(rr_feature));
                if succeeded(result) {
                    release_idle(&ctx.feature, |idle| {
                        idle.after_rr(dispatch_id, keep_sr_with_rr(), Instant::now(), &SR_BACKOFF, || {
                            crate::cardmem::figures().is_none_or(|f| keep_sr_room(f.budget, f.used))
                        })
                    });
                    crate::rr::took(crate::rr::Denoiser::Rr);
                    crate::rr::eval_succeeded();
                    EVALUATED.fetch_add(1, Relaxed);
                    RESETS.fetch_add(u64::from(rr_reset), Relaxed);
                    code = FFX_OK;
                    crate::sharpen::record(list, state, out, ctx.flags & FFX_HDR != 0);
                    crate::dlssfg::dispatched_with_vectors(
                        list,
                        title_list,
                        &crate::dlssfg::Dispatched {
                            depth: title_depth,
                            vectors: title_vectors,
                            render,
                            upscale,
                            vectors_scale: scale,
                            jitter,
                            reset: rr_reset,
                            planes,
                            fov,
                            depth_inverted,
                            vectors_jittered: ctx.flags & FFX_MV_JITTERED != 0,
                            vectors_at_output: ctx.flags & FFX_DISPLAY_RESOLUTION_MV != 0,
                        },
                        clean_vectors_res.as_ref(),
                    );
                    crate::cardzones::own(list, crate::cardzones::AFTER_UPSCALER);
                    return;
                }
                once_failed("evaluating RR", result);
                static SAID_RR_INPUTS: AtomicBool = AtomicBool::new(false);
                if !SAID_RR_INPUTS.swap(true, Relaxed) {
                    tracing::warn!(
                        result = format_args!("{result:#x}"),
                        preset = crate::rr::preset_letter(),
                        has_color = !color.is_null(),
                        has_out = !out.is_null(),
                        has_depth = !depth.is_null(),
                        has_mv = !vectors.is_null(),
                        has_exposure = exposure.is_some(),
                        has_hit = guides.hit.is_some(),
                        has_reactive = guides.reactive.is_some(),
                        has_spec_mv = guides.specular_mv.is_some(),
                        has_wtv = wtv.is_some(),
                        has_vtc = vtc.is_some(),
                        "Ray Reconstruction: EvaluateFeature diagnostic input state"
                    );
                }
                crate::rr::eval_failed(result);
            } else if rr_made {
                state.after_foreign(list);
                crate::cardzones::own(list, crate::cardzones::AFTER_UPSCALER);
                crate::rr::creation_failed();
            }
            }
        }

        let sr_request = FeatureRequest {
            render: wanted_render,
            output: upscale,
            auto_exposure,
            packed: None,
            sr_preset: sr_preset(),
            rr_preset: 0,
        };
        let (feature, made_here) = ensure_feature(ngx, ctx, &ctx.feature, list, raw, render, sr_request);
        let Some(feature) = feature else {
            if made_here {
                // A failed creation may have set heaps, a root signature or
                // a pipeline of NGX's: the title's next draw sets its own.
                state.after_foreign(list);
                crate::cardzones::own(list, crate::cardzones::AFTER_UPSCALER);
            }
            return;
        };
        let sr_bias_mask = if sr_bias_mask_wanted(sr_request.sr_preset) {
            mask_combine::record_sr(
                list,
                (reactive, reactive_state),
                (transparency, transparency_state),
                render,
            )
        } else {
            std::ptr::null_mut()
        };
        let map = Map { params: feature.params as *mut Params, layout: ngx.layout };
        crate::cardzones::own(list, CARD_UPSCALING);
        let capture = crate::neon::inspect(dispatch_id, [title_color,title_depth,title_vectors,title_out],
            render, upscale, ctx.flags & FFX_DISPLAY_RESOLUTION_MV != 0,
            jitter != safe_jitter || scale != safe_scale || pre_exposure != safe_pre_exposure || frame_ms != safe_frame_ms);
        if let Some(id) = capture {
            crate::neon::guides(list,id,title_depth,title_vectors);
            if crate::shader_replace::neon()[9] || crate::neon::signs() { crate::neon::record(list, title_color, id, false, render); }
        }
        let sr_reset = reset || crate::rr::switching(crate::rr::Denoiser::Sr);
        let (result, sr_reset) = {
            let _held = lock();
            let sr_reset = feature.needs_reset(dispatch_id, sr_reset);
            map.set_resource(c"Color", clean_color);
            map.set_resource(c"Output", out);
            map.set_resource(c"Depth", depth);
            map.set_resource(c"MotionVectors", clean_vectors);
            map.set_resource(c"ExposureTexture", if sr_bind_exposure { exposure.unwrap_or(std::ptr::null_mut()) } else { std::ptr::null_mut() });
            map.set_resource(c"DLSS.Input.Bias.Current.Color.Mask", sr_bias_mask);
            map.set_resource(c"TransparencyMask", std::ptr::null_mut());
            map.set_f32(c"Jitter.Offset.X", safe_jitter[0]);
            map.set_f32(c"Jitter.Offset.Y", safe_jitter[1]);
            map.set_f32(c"MV.Scale.X", safe_scale[0]);
            map.set_f32(c"MV.Scale.Y", safe_scale[1]);
            map.set_i32(c"Reset", i32::from(sr_reset));
            map.set_f32(c"Sharpness", 0.0);
            map.set_u32(c"DLSS.Render.Subrect.Dimensions.Width", render[0]);
            map.set_u32(c"DLSS.Render.Subrect.Dimensions.Height", render[1]);
            map.set_f32(c"DLSS.Pre.Exposure", safe_pre_exposure);
            map.set_f32(c"DLSS.Exposure.Scale", 1.0);
            map.set_f32(c"FrameTimeDeltaInMsec", safe_frame_ms);
            // SAFETY: an open host list, a live feature and its map.
            let result = unsafe { (ngx.evaluate)(raw, feature.handle as *const c_void, map.params, std::ptr::null()) };
            feature.evaluated(dispatch_id, result);
            (result, sr_reset)
        };
        if crate::prep_meter::wave10::options().dlss {
            crate::cardzones::own(list, "w10 DLSS post");
        }
        // NGX left the list in a state of its own.
        state.after_foreign(list);
        // The list's run needs the feature: released only after it.
        list.hold(Box::new(feature));
        if succeeded(result) {
            EVALUATED.fetch_add(1, Relaxed);
            crate::rr::took(crate::rr::Denoiser::Sr);
            RESETS.fetch_add(u64::from(sr_reset), Relaxed);
            code = FFX_OK;
            if let Some(id) = capture {
                if crate::shader_replace::neon()[9] || crate::neon::signs() { crate::neon::record(list, title_out, id, true, upscale); }
            }
            crate::calm::record(
                list,
                state,
                out,
                &crate::calm::Vectors {
                    texture: vectors,
                    grid: if ctx.flags & FFX_DISPLAY_RESOLUTION_MV != 0 { upscale } else { render },
                    scale: safe_scale,
                    jittered: ctx.flags & FFX_MV_JITTERED != 0,
                },
                ctx.flags & FFX_HDR != 0,
                sr_reset,
            );
            crate::sharpen::record(list, state, out, ctx.flags & FFX_HDR != 0);
            // The frame's depth, motion vectors and camera, for the frame
            // generated at its present.
            crate::dlssfg::dispatched_with_vectors(
                list,
                title_list,
                &crate::dlssfg::Dispatched {
                    depth: title_depth,
                    vectors: title_vectors,
                    render,
                    upscale,
                    vectors_scale: scale,
                    jitter,
                    reset: sr_reset,
                    planes,
                    fov,
                    depth_inverted,
                    vectors_jittered: ctx.flags & FFX_MV_JITTERED != 0,
                    vectors_at_output: ctx.flags & FFX_DISPLAY_RESOLUTION_MV != 0,
                },
                clean_vectors_res.as_ref(),
            );
        } else {
            once_failed("evaluating", result);
        }
        crate::cardzones::own(list, crate::cardzones::AFTER_UPSCALER);
    });
    if !ran {
        SKIPPED.fetch_add(1, Relaxed);
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Relaxed) {
            tracing::warn!(
                list = format_args!("{:#x}", title_list as usize),
                "DLSS: a dispatch recorded nothing; the list the title named has no host list, and the output keeps \
                 what it had (said once; counted)"
            );
        }
    }
    code
}

// SAFETY: two integers that name NGX objects; they are used under `LOCK`.
unsafe impl Send for Feature {}
// SAFETY: as above.
unsafe impl Sync for Feature {}

/// The report's line (diagnostics builds): what was counted since the last.
#[cfg(feature = "diagnostics")]
pub(crate) fn report(frames: f64) {
    if NGX.get().is_none() && !crate::fsr::ready(crate::ffx::Library::Amd) && !crate::fsr::ready(crate::ffx::Library::Ditto) {
        return;
    }
    let per = |v: &AtomicU64| v.swap(0, Relaxed) as f64 / frames;
    let jitter = JITTER.lock().unwrap_or_else(|e| e.into_inner()).take();
    let jitter = jitter.map_or("none".to_owned(), |j| format!("x {:.3}..{:.3}, y {:.3}..{:.3}", j[0], j[1], j[2], j[3]));
    let s: Vec<u32> = SIZES.iter().map(|v| v.load(Relaxed)).collect();
    let pre = PRE_EXPOSURE.lock().unwrap_or_else(|e| e.into_inner()).take();
    let pre = pre.map_or("none".to_owned(), |(p, bad)| format!("{}..{}, {bad} not finite", p[0], p[1]));
    let fsr = crate::fsr::report(frames);
    let xess = crate::xess::report(frames);
    tracing::debug!(
        "  upscaler (LARP_UPSCALER) per frame: DLSS {:.2} evaluated, {:.2} failed, {:.2} resets, {:.2} dispatches \
         with nothing recorded (no host list or resource), {:.2} without an exposure texture; {fsr}; {xess}; queries {:.2} \
         phase counts, {:.2} jitters, {:.2} memory, {:.2} other; jitter passed {jitter}; pre-exposure passed {pre}; \
         last render {}x{}, output {}x{}; since the start {} DLSS features made, {} released, {} mode picks answered \
         with FidelityFX",
        per(&EVALUATED),
        per(&FAILED),
        per(&RESETS),
        per(&SKIPPED),
        per(&NO_EXPOSURE),
        per(&QUERIES[0]),
        per(&QUERIES[1]),
        per(&QUERIES[2]),
        per(&QUERIES[3]),
        s[0],
        s[1],
        s[2],
        s[3],
        CREATED.load(Relaxed),
        RELEASED.load(Relaxed),
        FORCED.load(Relaxed),
    );
}

fn allow_taa_off() -> bool {
    static ALLOW: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ALLOW.get_or_init(|| {
        std::env::var("LARP_ALLOW_TAA_OFF")
            .ok()
            .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "on" | "yes"))
    })
}

/// Replaces non-finite jitter offsets with `0.0` before passing to NGX.
fn sanitize_jitter(jitter: [f32; 2]) -> [f32; 2] {
    let _ = allow_taa_off();
    jitter.map(|v| if v.is_finite() { v } else { 0.0 })
}

/// Replaces zero (`±0.0`) or non-finite motion-vector scale components with `1.0`
/// before passing to NGX, preserving valid negative scales.
fn sanitize_mv_scale(scale: [f32; 2]) -> [f32; 2] {
    scale.map(|v| if v.is_finite() && v != 0.0 { v } else { 1.0 })
}

/// Replaces non-positive/non-finite pre-exposure and negative/non-finite frame deltas.
fn sanitize_scalars(pre_exposure: f32, frame_ms: f32) -> (f32, f32) {
    let pre = if pre_exposure.is_finite() && pre_exposure > 0.0 {
        pre_exposure
    } else {
        1.0
    };
    let delta = if frame_ms.is_finite() && frame_ms >= 0.0 {
        frame_ms
    } else {
        16.667
    };
    (pre, delta)
}

#[cfg(test)]
mod tests {
    use super::{
        DEFAULT, DITTO, DLSS, FSR, OWN, PRESET_E, PRESET_K, PRESET_M, RR_PRESET_E, RR_PRESET_F,
        int8_acceleration_detected_with, parse_rr_flag, resolve_exposure_contract, resolve_preset,
        resolve_upscaler, rr_active_gate, rr_render_preset_for_driver, sanitize_jitter, sanitize_mv_scale,
        sanitize_scalars, view_to_clip,
    };

    #[test]
    fn dlss_rr_toggle_defaults_off_and_requires_rt_and_dlss() {
        assert_eq!(parse_rr_flag("0"), Some(false));
        assert_eq!(parse_rr_flag("off"), Some(false));
        assert_eq!(parse_rr_flag("1"), Some(true));
        assert_eq!(parse_rr_flag("on"), Some(true));
        assert_eq!(parse_rr_flag("garbage"), None);

        assert!(!rr_active_gate(false, true, true));
        assert!(!rr_active_gate(true, false, true));
        assert!(!rr_active_gate(true, true, false));
        assert!(rr_active_gate(true, true, true));
    }

    #[test]
    fn dlss_falls_back_to_fsr_when_dlss_unavailable_and_fsr_ready() {
        // Explicit DLSS with !dlss_ready && fsr_ready falls back cleanly to FSR and flags the log.
        assert_eq!(resolve_upscaler(DLSS, |u| matches!(u, FSR | OWN)), (FSR, true));
        // Explicit DLSS with dlss_ready stays DLSS.
        assert_eq!(resolve_upscaler(DLSS, |u| matches!(u, DLSS | FSR | OWN)), (DLSS, false));
        // Explicit DLSS with neither DLSS nor FSR falls back to OWN without the FSR fallback flag.
        assert_eq!(resolve_upscaler(DLSS, |u| u == OWN), (OWN, false));
        // Explicit OWN (e.g. LARP_UPSCALER=off / own) stays OWN even when FSR is ready.
        assert_eq!(resolve_upscaler(OWN, |u| matches!(u, FSR | OWN)), (OWN, false));
        // Explicit FSR or DITTO do not cross-fallback when unavailable.
        assert_eq!(resolve_upscaler(FSR, |u| matches!(u, DLSS | OWN)), (OWN, false));
        assert_eq!(resolve_upscaler(DITTO, |u| matches!(u, FSR | OWN)), (OWN, false));
        // Default resolution picks FSR when !dlss_ready && fsr_ready without triggering the DLSS fallback note.
        assert_eq!(resolve_upscaler(DEFAULT, |u| matches!(u, FSR | OWN)), (FSR, false));
    }

    #[test]
    fn resolve_preset_defaults_pre_ada_nvidia_to_k_and_honors_explicit_overrides() {
        assert_eq!(resolve_preset(None, true), PRESET_K);
        assert_eq!(resolve_preset(None, false), PRESET_M);
        assert_eq!(resolve_preset(Some("invalid"), true), PRESET_K);
        assert_eq!(resolve_preset(Some("invalid"), false), PRESET_M);
        assert_eq!(resolve_preset(Some("M"), true), PRESET_M);
        assert_eq!(resolve_preset(Some(" e "), false), PRESET_E);
        assert_eq!(resolve_preset(Some("K"), true), PRESET_K);
        assert_eq!(resolve_preset(Some("13"), true), 13);
    }

    #[test]
    fn int8_acceleration_guard_respects_env_and_module_detection() {
        assert!(int8_acceleration_detected_with(Some("1"), false));
        assert!(!int8_acceleration_detected_with(Some("0"), true));
        assert!(int8_acceleration_detected_with(None, true));
        assert!(!int8_acceleration_detected_with(None, false));
    }

    #[test]
    fn sanitizes_nonfinite_and_out_of_range_dlss_scalars() {
        assert_eq!(sanitize_jitter([0.25, -0.5]), [0.25, -0.5]);
        assert_eq!(sanitize_jitter([f32::NAN, f32::INFINITY]), [0.0, 0.0]);
        assert_eq!(sanitize_jitter([f32::NEG_INFINITY, 0.125]), [0.0, 0.125]);

        assert_eq!(sanitize_mv_scale([1.0, 2.0]), [1.0, 2.0]);
        assert_eq!(sanitize_mv_scale([-1.0, -0.5]), [-1.0, -0.5]);
        assert_eq!(sanitize_mv_scale([0.0, -0.0]), [1.0, 1.0]);
        assert_eq!(sanitize_mv_scale([f32::NAN, f32::INFINITY]), [1.0, 1.0]);
        assert_eq!(sanitize_mv_scale([f32::NEG_INFINITY, -0.25]), [1.0, -0.25]);

        assert_eq!(sanitize_scalars(2.5, 8.3), (2.5, 8.3));
        assert_eq!(sanitize_scalars(1.0, 0.0), (1.0, 0.0));
        assert_eq!(sanitize_scalars(0.0, -1.0), (1.0, 16.667));
        assert_eq!(sanitize_scalars(-0.5, f32::NAN), (1.0, 16.667));
        assert_eq!(sanitize_scalars(f32::NAN, f32::INFINITY), (1.0, 16.667));
        assert_eq!(sanitize_scalars(f32::INFINITY, f32::NEG_INFINITY), (1.0, 16.667));
    }

    #[test]
    fn the_first_feature_is_made_ahead_only_into_an_empty_slot() {
        use super::{FeatureSlot, Mutex, fill_ahead};
        let slot = Mutex::new(FeatureSlot::<u32>::default());
        assert!(!fill_ahead(&slot, || None), "a failure leaves the first dispatch to try");
        assert!(slot.lock().unwrap().refused.is_none());
        assert!(fill_ahead(&slot, || Some(1)));
        assert!(!fill_ahead(&slot, || panic!("the dispatch came first")));
        assert_eq!(slot.lock().unwrap().feature.as_deref(), Some(&1));
    }

    #[test]
    fn sr_on_8gb_requires_three_seconds_of_consecutive_rr_before_release() {
        use super::{Arc, Duration, FeatureSlot, Instant, Mutex, SrBackoff, SrIdle, keep_sr_room, release_idle};
        let in_flight = Arc::new(());
        let slot = Mutex::new(FeatureSlot { feature: Some(in_flight.clone()), ..Default::default() });
        let backoff = Mutex::new(SrBackoff::Armed);
        let start = Instant::now();
        let rr = |dispatch, ms| {
            release_idle(&slot, |idle: &mut SrIdle| {
                idle.after_rr(dispatch, None, start + Duration::from_millis(ms), &backoff, || keep_sr_room(7 << 30, 5 << 30))
            })
        };
        assert!(!rr(1, 0));
        assert!(!rr(2, 3000));
        assert!(!rr(4, 4000));
        assert!(!rr(5, 4022));
        assert!(!rr(6, 4044));
        assert!(!rr(7, 4066));
        assert!(!rr(8, 6999));
        assert_eq!(Arc::strong_count(&in_flight), 2);
        assert!(rr(9, 7000));
        assert_eq!(Arc::strong_count(&in_flight), 1);
        assert!(!rr(10, 7016));
    }

    #[test]
    fn sr_on_12gb_stays_until_headroom_changes() {
        use super::{Duration, Instant, Mutex, SrBackoff, SrIdle, keep_sr_room};
        let gb = 1u64 << 30;
        let (budget, used) = (101 * gb / 10, 88 * gb / 10);
        assert!(keep_sr_room(budget, used));
        assert!(keep_sr_room(10 * gb, 9 * gb));
        assert!(!keep_sr_room(10 * gb - 1, 0));
        assert!(!keep_sr_room(budget, budget + 1));
        let mut idle = SrIdle::default();
        let backoff = Mutex::new(SrBackoff::Armed);
        let start = Instant::now();
        let mut queries = 0;
        for dispatch in 0..=60 {
            let now = start + Duration::from_millis(dispatch * 100);
            assert!(!idle.after_rr(dispatch + 1, None, now, &backoff, || {
                queries += 1;
                keep_sr_room(budget, used)
            }));
        }
        assert_eq!(queries, 1);
        assert!(idle.after_rr(62, None, start + Duration::from_millis(6100), &backoff, || {
            keep_sr_room(budget, budget - gb + 1)
        }));
    }

    #[test]
    fn quick_sr_recreation_disables_auto_release_across_contexts_for_the_session() {
        use super::{Duration, Instant, Mutex, SrBackoff, SrIdle};
        let start = Instant::now();
        for (delay_ms, release_again) in [(14_999, false), (15_000, true)] {
            let backoff = Mutex::new(SrBackoff::Armed);
            let run = |now: Instant, backoff: &Mutex<SrBackoff>| {
                let mut idle = SrIdle::default();
                (1..=4).any(|n| idle.after_rr(n, None, now + Duration::from_secs(n - 1), backoff, || false))
            };
            assert!(run(start, &backoff));
            let released = start + Duration::from_secs(3);
            backoff.lock().unwrap().created(released + Duration::from_millis(delay_ms));
            assert_eq!(run(released + Duration::from_secs(30), &backoff), release_again);
            if !release_again {
                backoff.lock().unwrap().created(released + Duration::from_secs(60));
                assert!(!run(released + Duration::from_secs(120), &backoff));
            }
        }
    }

    #[test]
    fn sr_explicit_overrides_bypass_the_budget_and_grace_period() {
        use super::{Instant, Mutex, SrBackoff, SrIdle, sr_override};
        let backoff = Mutex::new(SrBackoff::Disabled);
        for (value, keep) in [
            ("1", true), (" true ", true), ("ON", true), ("Yes", true),
            ("0", false), ("False", false), ("off", false), (" no ", false),
        ] {
            let mut idle = SrIdle::default();
            let setting = sr_override(value);
            assert_eq!(setting, Some(keep));
            for dispatch in 1..=5 {
                assert_eq!(idle.after_rr(dispatch, setting, Instant::now(), &backoff, || panic!("unexpected query")), !keep);
            }
        }
        assert_eq!(sr_override(""), None);
        assert_eq!(sr_override("auto"), None);
    }

    #[test]
    fn test_ray_denoiser_dlss_rr_overrides_legacy_dlss_rr_off() {
        crate::denoise::set_mode(crate::denoise::RayDenoiserMode::DlssRr);
        super::ask_rr_from_legacy_setting(false);
        assert_eq!(crate::denoise::mode(), crate::denoise::RayDenoiserMode::DlssRr);
        assert!(crate::rr::asked());
        crate::denoise::set_mode(crate::denoise::RayDenoiserMode::Off);
    }

    #[test]
    fn sr_preset_from_setting_parses_letters_numbers_and_auto() {
        assert_eq!(super::sr_preset_from_setting(Some("auto")), Some(0));
        assert_eq!(super::sr_preset_from_setting(Some("k")), Some(PRESET_K));
        assert_eq!(super::sr_preset_from_setting(Some("M")), Some(PRESET_M));
        assert_eq!(super::sr_preset_from_setting(Some("e")), Some(PRESET_E));
        assert_eq!(super::sr_preset_from_setting(Some("11")), Some(PRESET_K));
        assert_eq!(super::sr_preset_from_setting(Some("z")), None);
        assert_eq!(super::sr_preset_from_setting(Some("0")), None);
    }

    #[test]
    fn view_to_clip_signs_and_infinite_far_match_lh_contract() {
        let near = 0.1f32;
        let far = 1000.0f32;
        let inv = view_to_clip([near, far], 1.0, 16.0 / 9.0, true).unwrap();
        assert!(inv[2][2] < 0.0 && (inv[2][2] - (-near / (far - near))).abs() < 1e-6);
        assert!((inv[3][2] - (near * far / (far - near))).abs() < 1e-4);
        assert_eq!(inv[2][3], 1.0);

        let std = view_to_clip([near, far], 1.0, 16.0 / 9.0, false).unwrap();
        assert!((std[2][2] - (far / (far - near))).abs() < 1e-6);
        assert!((std[3][2] - (-near * far / (far - near))).abs() < 1e-4);
        assert_eq!(std[2][3], 1.0);

        let inf_inv = view_to_clip([near, f32::INFINITY], 1.0, 1.0, true).unwrap();
        assert_eq!(inf_inv[2][2], 0.0);
        assert_eq!(inf_inv[3][2], near);
        let inf_std = view_to_clip([near, f32::INFINITY], 1.0, 1.0, false).unwrap();
        assert_eq!(inf_std[2][2], 1.0);
        assert_eq!(inf_std[3][2], -near);
    }

    #[test]
    fn resolve_exposure_contract_never_sets_auto_exposure_with_texture() {
        assert_eq!(resolve_exposure_contract(true, true, true), (false, true));
        assert_eq!(resolve_exposure_contract(true, true, false), (true, false));
        assert_eq!(resolve_exposure_contract(true, false, false), (true, false));
        assert_eq!(resolve_exposure_contract(true, false, true), (false, true));
        assert_eq!(resolve_exposure_contract(false, true, true), (false, true));
        assert_eq!(resolve_exposure_contract(false, true, false), (true, false));
        assert_eq!(resolve_exposure_contract(false, false, false), (true, false));
    }

    #[test]
    fn rr_preset_f_clamps_below_driver_580() {
        assert_eq!(rr_render_preset_for_driver(RR_PRESET_F, Some(57_642)), (RR_PRESET_E, true));
        assert_eq!(rr_render_preset_for_driver(RR_PRESET_F, Some(58_000)), (RR_PRESET_F, false));
        assert_eq!(rr_render_preset_for_driver(RR_PRESET_F, None), (RR_PRESET_F, false));
    }
}
