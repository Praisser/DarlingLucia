//! DLSS Ray Reconstruction (`NVSDK_NGX_Feature_SuperSamplingDenoising = 13`) in place of
//! DLSS Super Resolution when `LARP_RR=1` or `settings.ini` enables `ray_reconstruction`.
//!
//! Converts the title's G-buffer targets into linear diffuse albedo (`RGBA16F`),
//! integrated specular albedo (`RGBA16F`, `EnvBRDFApprox2`), and world-space normals + linear
//! roughness (`RGBA16F`, decoded from 24-bit octahedral normals and `1 - gloss`). Falls back to
//! DLSS Super Resolution transparently on any frame whose G-buffer or HDR input is absent.

mod convert;
pub(crate) mod gbuffer;
pub(crate) mod motion;
pub(crate) mod water;

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering::*};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::{
    D3D12_HEAP_FLAG_NONE, D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_DESC,
    D3D12_RESOURCE_DIMENSION_TEXTURE2D, D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE,
    D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST,
    D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE, ID3D12Resource,
};
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::host::{HostList, transition};

pub const BUILT_IN: &str = "pass:29/28/28/28/34/28,albedo:0,specular:2f0sq,normals:1oct24,roughness:1gloss";

const FFX_HDR: u32 = 1 << 0;
const GIVE_UP_AFTER: u64 = 30;

// These caches hold title addresses, not resource identities. Allow a tighter
// window but never extend the existing four-frame lifetime.
const MAX_FRESH_FRAMES: u64 = 4;

fn guide_age_limit(value: &str) -> u64 {
    value.trim().parse::<u64>().unwrap_or(MAX_FRESH_FRAMES).clamp(1, MAX_FRESH_FRAMES)
}

fn fresh_frames() -> u64 {
    static LIMIT: OnceLock<u64> = OnceLock::new();
    *LIMIT.get_or_init(|| guide_age_limit(&std::env::var("LARP_RR_FRESH_FRAMES").unwrap_or_default()))
}

/// Override from `settings.rs`: 0 = unset (use env), 1 = off, 2 = on.
static ASKED_OVERRIDE: AtomicU8 = AtomicU8::new(0);
static GIVEN_UP: AtomicBool = AtomicBool::new(false);
static FAILED_IN_A_ROW: AtomicU64 = AtomicU64::new(0);
static USED: AtomicU64 = AtomicU64::new(0);
static FELL_BACK: AtomicU64 = AtomicU64::new(0);
static LAST_TAKEN: AtomicU8 = AtomicU8::new(0);
static SWITCHES: AtomicU64 = AtomicU64::new(0);
static HIT: Mutex<Option<(usize, u64)>> = Mutex::new(None);
struct HitSnapshot {
    texture: ID3D12Resource,
    size: [u32; 2],
    format: DXGI_FORMAT,
    frame: u64,
}
// SAFETY: D3D12 resources are free-threaded; accessed under `HIT_SNAPSHOT` lock.
unsafe impl Send for HitSnapshot {}
static HIT_SNAPSHOT: Mutex<Option<HitSnapshot>> = Mutex::new(None);
static VIEW: Mutex<Option<(View, u64)>> = Mutex::new(None);

/// Maps any float or typeless-float format (1-, 2-, or 4-channel, plus R11G11B10F)
/// to a readable float SRV format for reflection hit distance.
pub(super) fn hit_srv_format(format: DXGI_FORMAT) -> Option<DXGI_FORMAT> {
    Some(match format {
        DXGI_FORMAT_R16_FLOAT | DXGI_FORMAT_R16_TYPELESS => DXGI_FORMAT_R16_FLOAT,
        DXGI_FORMAT_R32_FLOAT | DXGI_FORMAT_R32_TYPELESS => DXGI_FORMAT_R32_FLOAT,
        DXGI_FORMAT_R16G16_FLOAT | DXGI_FORMAT_R16G16_TYPELESS => DXGI_FORMAT_R16G16_FLOAT,
        DXGI_FORMAT_R32G32_FLOAT | DXGI_FORMAT_R32G32_TYPELESS => DXGI_FORMAT_R32G32_FLOAT,
        DXGI_FORMAT_R16G16B16A16_FLOAT | DXGI_FORMAT_R16G16B16A16_TYPELESS => {
            DXGI_FORMAT_R16G16B16A16_FLOAT
        }
        DXGI_FORMAT_R32G32B32A32_FLOAT | DXGI_FORMAT_R32G32B32A32_TYPELESS => {
            DXGI_FORMAT_R32G32B32A32_FLOAT
        }
        DXGI_FORMAT_R11G11B10_FLOAT => DXGI_FORMAT_R11G11B10_FLOAT,
        _ => return None,
    })
}

fn env_flag(name: &str) -> Option<bool> {
    let v = std::env::var(name).ok()?;
    let t = v.trim();
    if t.eq_ignore_ascii_case("1") || t.eq_ignore_ascii_case("on") || t.eq_ignore_ascii_case("true") {
        Some(true)
    } else if t.eq_ignore_ascii_case("0") || t.eq_ignore_ascii_case("off") || t.eq_ignore_ascii_case("false") {
        Some(false)
    } else {
        None
    }
}

pub fn ask(on: Option<bool>) {
    let code = match on {
        None => 0,
        Some(false) => 1,
        Some(true) => 2,
    };
    ASKED_OVERRIDE.store(code, Relaxed);
    if !asked() {
        // Keep allocated 5-guide textures alive across quick Off <-> DLSS-RR toggles
        // when resolution is unchanged; only reset per-frame resource pointers.
        reset_guides(None);
    }
}

pub fn asked() -> bool {
    crate::denoise::mode() == crate::denoise::RayDenoiserMode::DlssRr
}

pub(crate) fn any_external_denoiser() -> bool {
    crate::denoise::mode() != crate::denoise::RayDenoiserMode::Off
}

/// Reuses `rr::gbuffer` + `rr::convert` to supply linearized `Normals+Roughness`,
/// optional matching `Depth`, and latest `View` matrices for `NRD ReBLUR` / `FidelityFX 1.3`.
pub(crate) fn latest_denoise_guides(
    list: &HostList,
    want_size: [u32; 2],
) -> Option<(ID3D12Resource, Option<std::sync::Arc<crate::resource::HostTexture>>, Option<View>)> {
    let map = map()?.ok()?;
    let now = crate::queue::presented() + 1;
    let bound = gbuffer::latest_for(want_size)?;
    let limit = fresh_frames();
    let fresh = now.saturating_sub(limit)..=now;
    if !fresh.contains(&bound.frame) {
        return None;
    }
    let mut held = Vec::new();
    let get_slot = |slot: usize, name: &str, held: &mut Vec<crate::resource::Held>| -> Option<ID3D12Resource> {
        let &addr = bound.slots.get(slot)?;
        prepared_texture(list, addr, name, held, [1, 1]).ok()
    };
    let albedo_in = get_slot(map.albedo, "albedo", &mut held)?;
    let normals_in = get_slot(map.normals, "normals", &mut held)?;
    let rough_in = get_slot(map.roughness_slot(), "roughness", &mut held)?;
    let specular_in = get_slot(map.specular, "specular", &mut held)?;
    let inputs = [
        convert::Input { texture: &albedo_in, view_format: map.pass[map.albedo] },
        convert::Input { texture: &normals_in, view_format: map.pass[map.normals] },
        convert::Input { texture: &rough_in, view_format: map.pass[map.roughness_slot()] },
        convert::Input { texture: &specular_in, view_format: map.pass[map.specular] },
    ];
    if map.plain_normals_refused(convert::view_format(&inputs[1]).0 as u32).is_some() {
        return None;
    }
    let view = view(&fresh);
    let made = convert::record(list, bound.size, convert::Kinds::of(map), &inputs, None, None, None, None, None, view).ok()?;
    let depth_copy = (bound.depth != 0)
        .then(|| crate::resource::host_copy(bound.depth as crate::object::This))
        .flatten();
    Some((made.normals, depth_copy, view))
}

pub(crate) fn latest_hit_resource() -> Option<usize> {
    let now = crate::queue::presented() + 1;
    let fresh = now.saturating_sub(fresh_frames())..=now;
    let &(res, frame) = HIT.lock().unwrap_or_else(|e| e.into_inner()).as_ref()?;
    fresh.contains(&frame).then_some(res)
}

pub fn ready() -> bool {
    asked()
        && crate::rt::active()
        && crate::dlss::upscaler() == crate::dlss::DLSS
        && crate::dlss::rr_available()
        && !GIVEN_UP.load(Relaxed)
}

pub fn status() -> String {
    if !crate::dlss::rr_available() {
        return "Unavailable (NGX SuperSamplingDenoising missing; check bin/dlss/nvngx_dlssd.dll).".to_owned();
    }
    if GIVEN_UP.load(Relaxed) {
        return "Fell back to DLSS SR after driver refusals.".to_owned();
    }
    if !asked() {
        return "Off (DLSS Super Resolution active).".to_owned();
    }
    let used = USED.load(Relaxed);
    let fell = FELL_BACK.load(Relaxed);
    if used > 0 {
        format!("Active ({used} upscalings, {fell} SR fallbacks).")
    } else {
        "On (waiting for G-buffer pass).".to_owned()
    }
}

const RR_PRESET_UNSET: u32 = u32::MAX;
static RR_PRESET: AtomicU32 = AtomicU32::new(RR_PRESET_UNSET);

pub(crate) fn parse_rr_preset(raw: &str) -> u32 {
    match raw.trim().to_ascii_lowercase().as_str() {
        "default" => 0,
        "d" | "4" => 4,
        "e" | "5" => 5,
        "f" | "6" | "auto" | "" => 6,
        _ => 6,
    }
}

pub fn preset_from_setting(raw: Option<&str>) -> Option<u32> {
    let s = raw?.trim().to_ascii_lowercase();
    match s.as_str() {
        "auto" => Some(6),
        "d" | "4" => Some(4),
        "e" | "5" => Some(5),
        "f" | "6" => Some(6),
        _ => None,
    }
}

#[allow(dead_code)]
pub fn preset_ini_value(p: u32) -> &'static str {
    match p {
        4 => "d",
        5 => "e",
        6 => "f",
        _ => "auto",
    }
}

pub fn preset_letter() -> &'static str {
    match preset() {
        4 => "D",
        5 => "E",
        6 => "F",
        _ => "Auto",
    }
}

#[allow(dead_code)]
pub(crate) fn reset_refusal_latch() {
    GIVEN_UP.store(false, Relaxed);
    FAILED_IN_A_ROW.store(0, Relaxed);
}

pub fn set_preset(p: u32) {
    let clamped = match p {
        0 | 4 | 5 | 6 => p,
        _ => 6,
    };
    RR_PRESET.store(clamped, Release);
    reset_refusal_latch();
    tracing::info!(preset = preset_letter(), "Ray Reconstruction: preset updated");
}

pub(crate) fn preset() -> u32 {
    let cur = RR_PRESET.load(Acquire);
    if cur != RR_PRESET_UNSET {
        return cur;
    }
    let raw = std::env::var("LARP_DLSS_RR_PRESET")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| std::env::var("LARP_RR_PRESET").ok())
        .unwrap_or_default();
    let val = parse_rr_preset(&raw);
    let _ = RR_PRESET.compare_exchange(RR_PRESET_UNSET, val, Release, Acquire);
    RR_PRESET.load(Acquire)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Roughness {
    Packed,
    Slot(usize),
    Gloss(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Normals {
    Plain,
    Oct24,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Specular {
    Albedo,
    F0,
    F0Squared,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Map {
    pub pass: Vec<u32>,
    pub albedo: usize,
    pub specular: usize,
    pub specular_kind: Specular,
    pub normals: usize,
    pub normals_kind: Normals,
    pub roughness: Roughness,
    pub specular_motion: Option<usize>,
}

fn slot_and_suffix(key: &str, value: &str) -> Result<(usize, String), String> {
    let digits = value.chars().take_while(char::is_ascii_digit).count();
    let slot = value[..digits].parse::<usize>().map_err(|_| format!("{key}: `{value}` is not a slot number"))?;
    Ok((slot, value[digits..].trim().to_ascii_lowercase()))
}

impl Map {
    pub(crate) fn parse(spec: &str) -> Result<Map, String> {
        let mut pass = None;
        let (mut albedo, mut specular, mut normals, mut roughness, mut specular_motion) = (None, None, None, None, None);
        for part in spec.split(',').map(str::trim).filter(|p| !p.is_empty()) {
            let (key, value) = part.split_once(':').ok_or_else(|| format!("`{part}` is not key:value"))?;
            let (key, value) = (key.trim().to_ascii_lowercase(), value.trim());
            let plain = |v: &str| match slot_and_suffix(&key, v)? {
                (n, s) if s.is_empty() => Ok(n),
                (_, s) => Err(format!("{key}: `{s}` after the slot means nothing here")),
            };
            match key.as_str() {
                "pass" => {
                    let formats = value
                        .split('/')
                        .map(|f| match f.trim() {
                            "_" => Ok(0),
                            f => f.parse::<u32>().map_err(|_| format!("pass: `{f}` is not a format number")),
                        })
                        .collect::<Result<Vec<_>, _>>()?;
                    pass = Some(formats);
                }
                "albedo" => albedo = Some(plain(value)?),
                "specular" => {
                    let (n, s) = slot_and_suffix(&key, value)?;
                    let kind = match s.as_str() {
                        "" => Specular::Albedo,
                        "f0" => Specular::F0,
                        "f0sq" => Specular::F0Squared,
                        _ => return Err(format!("specular: `{s}` is not f0 or f0sq")),
                    };
                    specular = Some((n, kind));
                }
                "normals" => {
                    let (n, s) = slot_and_suffix(&key, value)?;
                    let kind = match s.as_str() {
                        "" => Normals::Plain,
                        "oct24" => Normals::Oct24,
                        _ => return Err(format!("normals: `{s}` is not oct24")),
                    };
                    normals = Some((n, kind));
                }
                "roughness" => {
                    let (n, s) = slot_and_suffix(&key, value)?;
                    if !matches!(s.as_str(), "" | "a" | "gloss") {
                        return Err(format!("roughness: `{s}` is not a or gloss"));
                    }
                    roughness = Some((n, s));
                }
                "specmv" => specular_motion = Some(plain(value)?),
                _ => return Err(format!("unknown key `{key}`")),
            }
        }
        let missing = |name: &str| format!("no {name}");
        let pass = pass.ok_or_else(|| missing("pass"))?;
        let albedo = albedo.ok_or_else(|| missing("albedo"))?;
        let (specular, specular_kind) = specular.ok_or_else(|| missing("specular"))?;
        let (normals, normals_kind) = normals.ok_or_else(|| missing("normals"))?;
        let (rough_slot, how) = roughness.ok_or_else(|| missing("roughness"))?;
        let red_free = normals_kind == Normals::Oct24;
        let roughness = match (how.as_str(), rough_slot == normals) {
            ("a", true) if red_free => return Err(format!("roughness:{rough_slot}a conflicts with oct24 normals")),
            ("a", true) => Roughness::Packed,
            ("a", false) => return Err(format!("roughness:{rough_slot}a must match normals slot ({normals})")),
            (_, true) if !red_free => return Err(format!("roughness:{rough_slot} collides with plain normals")),
            ("gloss", _) => Roughness::Gloss(rough_slot),
            _ => Roughness::Slot(rough_slot),
        };
        let map = Map { pass, albedo, specular, specular_kind, normals, normals_kind, roughness, specular_motion };
        for (name, slot) in map.slots() {
            match map.pass.get(slot) {
                None => return Err(format!("{name}:{slot}: slot past pass length {}", map.pass.len())),
                Some(0) => return Err(format!("{name}:{slot}: null slot")),
                Some(_) => {}
            }
        }
        Ok(map)
    }

    fn slots(&self) -> impl Iterator<Item = (&'static str, usize)> {
        let roughness = match self.roughness {
            Roughness::Packed => None,
            Roughness::Slot(s) | Roughness::Gloss(s) => Some(("roughness", s)),
        };
        [("albedo", self.albedo), ("specular", self.specular), ("normals", self.normals)]
            .into_iter()
            .chain(roughness)
            .chain(self.specular_motion.map(|s| ("specmv", s)))
    }

    fn roughness_slot(&self) -> usize {
        match self.roughness {
            Roughness::Packed => self.normals,
            Roughness::Slot(s) | Roughness::Gloss(s) => s,
        }
    }

    pub(crate) fn converts(&self) -> bool {
        self.normals_kind != Normals::Plain
            || self.specular_kind != Specular::Albedo
            || matches!(self.roughness, Roughness::Gloss(_))
            || self.roughness_slot() == self.normals && self.roughness != Roughness::Packed
            || self.pass.get(self.albedo).is_some_and(|&f| srgb(f))
    }

    fn plain_normals_refused(&self, format: u32) -> Option<String> {
        (self.normals_kind == Normals::Plain && !matches!(format, 2 | 6 | 10))
            .then(|| format!("format {format} is not RGB16F, RGBA16F or RGBA32F"))
    }
}

fn map() -> Option<Result<&'static Map, &'static str>> {
    static MAP: OnceLock<Option<Result<Map, String>>> = OnceLock::new();
    MAP.get_or_init(|| {
        let raw = std::env::var("LARP_RR_GBUFFER").ok();
        let spec = raw.as_deref().unwrap_or(BUILT_IN).trim();
        if spec.eq_ignore_ascii_case("none") {
            None
        } else {
            Some(Map::parse(spec))
        }
    })
    .as_ref()
    .map(|r| r.as_ref().map_err(String::as_str))
}

fn srgb(format: u32) -> bool {
    matches!(format, 29 | 72 | 75 | 78 | 91 | 93 | 99)
}

pub(crate) fn typeless(format: u32) -> bool {
    matches!(format, 1 | 5 | 9 | 15 | 19 | 23 | 27 | 33 | 39 | 48 | 53 | 60 | 70 | 73 | 76 | 79 | 82 | 83 | 90 | 92 | 94 | 97)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct View {
    pub world_to_view: [[f32; 4]; 4],
    pub view_to_world: [[f32; 4]; 4],
    pub position: [f32; 3],
    pub scale: [f32; 2],
}

impl View {
    pub(crate) fn of_constants(words: &[u32]) -> Option<View> {
        if words.len() < 51 {
            return None;
        }
        let w = |i: usize| f32::from_bits(words[i]);
        let block = |at: usize| -> [[f32; 4]; 4] { std::array::from_fn(|r| std::array::from_fn(|c| w(at + r * 4 + c))) };
        let (rotation, inverse) = (block(0), block(32));
        let dot = |a: &[f32; 4], b: &[f32; 4]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        let rotation_rows = (0..3).all(|i| {
            (0..3).all(|j| (dot(&rotation[i], &rotation[j]) - f32::from(u8::from(i == j))).abs() < 1e-3) && rotation[i][3] == 0.0
        });
        let no_translation = rotation[3] == [0.0, 0.0, 0.0, 1.0] && inverse[3] == [0.0, 0.0, 0.0, 1.0];
        let transposed = (0..3).all(|i| (0..3).all(|j| (rotation[i][j] - inverse[j][i]).abs() < 1e-4));
        let scale = [w(16), w(21)].map(|s| if s.is_finite() && s > 0.0 { s } else { 0.0 });
        if !(rotation_rows && no_translation && transposed) {
            return None;
        }
        let position = [-w(48), -w(49), -w(50)];
        if !position.iter().all(|p| p.is_finite()) {
            return None;
        }
        let mut world_to_view = rotation;
        // Convert RH (-Z forward) to LH (+Z forward) matching view_to_clip[2][3] = +1.0.
        for r in 0..3 {
            world_to_view[r][2] = -world_to_view[r][2];
        }
        // Row-vector convention (`v_row * M`): row 3 holds `-pos * R` in f64 so `[pos, 1] * WTV == [0, 0, 0, 1]`.
        for j in 0..3 {
            let dot = f64::from(position[0]) * f64::from(world_to_view[0][j])
                + f64::from(position[1]) * f64::from(world_to_view[1][j])
                + f64::from(position[2]) * f64::from(world_to_view[2][j]);
            world_to_view[3][j] = (-dot) as f32;
        }
        world_to_view[3][3] = 1.0;
        let mut view_to_world = inverse;
        for c in 0..3 {
            view_to_world[2][c] = -view_to_world[2][c];
        }
        Some(View { world_to_view, view_to_world, position, scale })
    }
}

pub(crate) fn note_view(words: &[u32]) {
    if let Some(view) = View::of_constants(words) {
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Relaxed) {
            tracing::info!(forward = ?view.view_to_world[2], position = ?view.position, "Ray Reconstruction: captured camera view");
        }
        *VIEW.lock().unwrap_or_else(|e| e.into_inner()) = Some((view, crate::queue::presented() + 1));
    }
}

#[cfg(test)]
pub(crate) fn note_hit_distance(resource: usize) {
    *HIT.lock().unwrap_or_else(|e| e.into_inner()) = Some((resource, crate::queue::presented() + 1));
}

/// Snapshots the reflection hit-distance texture (`SpatialFilter_Std` offset 16)
/// immediately on `list` before the title can alias-reuse its memory, while also
/// recording the title address for fallback/external denoisers.
pub(crate) fn note_hit_distance_snapshot(list: &HostList, resource: usize) {
    let frame = crate::queue::presented() + 1;
    *HIT.lock().unwrap_or_else(|e| e.into_inner()) = Some((resource, frame));
    if hit_off() || resource == 0 || (!ready() && !any_external_denoiser()) {
        return;
    }
    let Some(held) = crate::resource::held_texture(resource) else {
        return;
    };
    let this = held.get();
    let Some(src) = crate::resource::host_resource(this) else {
        return;
    };
    // SAFETY: live D3D12 resource kept alive by `held`.
    let desc = unsafe { src.GetDesc() };
    if desc.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D
        || desc.DepthOrArraySize != 1
        || desc.SampleDesc.Count != 1
        || desc.Width == 0
        || desc.Height == 0
        || desc.Flags.contains(D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE)
    {
        return;
    }
    let Some(view_fmt) = hit_srv_format(desc.Format) else {
        return;
    };
    let size = [desc.Width as u32, desc.Height];
    let Some(host) = crate::host::host() else {
        return;
    };

    let dst = {
        let mut slot = HIT_SNAPSHOT.lock().unwrap_or_else(|e| e.into_inner());
        let reusable = slot
            .as_ref()
            .filter(|s| s.size == size && s.format == desc.Format)
            .map(|s| s.texture.clone());
        if let Some(tex) = reusable {
            if let Some(s) = slot.as_mut() {
                s.frame = frame;
            }
            tex
        } else {
            let copy_desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Width: desc.Width,
                Height: desc.Height,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: desc.Format,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Flags: D3D12_RESOURCE_FLAG_NONE,
                ..Default::default()
            };
            let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
            let mut made: Option<ID3D12Resource> = None;
            // SAFETY: plain default-heap committed resource creation.
            let ok = unsafe {
                host.device.CreateCommittedResource(
                    &heap,
                    D3D12_HEAP_FLAG_NONE,
                    &copy_desc,
                    D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                    None,
                    &mut made,
                )
            }
            .is_ok();
            let Some(tex) = made.filter(|_| ok) else {
                return;
            };
            crate::hostmem::committed(crate::hostmem::Pool::RayReconstruction, &heap, &tex);
            if let Some(old) = slot.replace(HitSnapshot {
                texture: tex.clone(),
                size,
                format: desc.Format,
                frame,
            }) {
                crate::host::retire(old);
            }
            static SAID: AtomicBool = AtomicBool::new(false);
            if !SAID.swap(true, Relaxed) {
                tracing::info!(
                    size = format_args!("{}x{}", size[0], size[1]),
                    format = desc.Format.0,
                    srv_format = view_fmt.0,
                    "Ray Reconstruction: snapshotting reflection hit distance at dispatch"
                );
            }
            tex
        }
    };

    const COPY_SOURCE: u32 = 0x800;
    crate::list::uses(list, this, COPY_SOURCE);
    let raw = list.raw();
    // SAFETY: open command list; `src` is readable as copy source via title barrier,
    // `dst` rests in `NON_PIXEL_SHADER_RESOURCE` and returns to it after the copy.
    unsafe {
        raw.ResourceBarrier(&[transition(
            &dst,
            D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
            D3D12_RESOURCE_STATE_COPY_DEST,
        )]);
        raw.CopyResource(&dst, src);
        raw.ResourceBarrier(&[transition(
            &dst,
            D3D12_RESOURCE_STATE_COPY_DEST,
            D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
        )]);
    }
    list.keep(&dst);
    list.keep(src);
    list.hold(Box::new(held));
}

/// Whether `LARP_RR_<name>` turns a part of the
/// guides off: read once, as the environment is the launch's.
fn turned_off(cell: &OnceLock<bool>, larp: &str) -> bool {
    *cell.get_or_init(|| env_flag(larp) == Some(false))
}

fn camera_off() -> bool {
    static OFF: OnceLock<bool> = OnceLock::new();
    turned_off(&OFF, "LARP_RR_CAMERA")
}

fn translation_off() -> bool {
    static OFF: OnceLock<bool> = OnceLock::new();
    turned_off(&OFF, "LARP_RR_TRANSLATION")
}

fn hit_off() -> bool {
    static OFF: OnceLock<bool> = OnceLock::new();
    turned_off(&OFF, "LARP_RR_HIT")
}

fn view(fresh: &std::ops::RangeInclusive<u64>) -> Option<View> {
    if camera_off() {
        return None;
    }
    let (mut v, frame) = (*VIEW.lock().unwrap_or_else(|e| e.into_inner()))?;
    if !fresh.contains(&frame) {
        return None;
    }
    if translation_off() {
        v.world_to_view[3] = [0.0, 0.0, 0.0, 1.0];
    }
    Some(v)
}

// Only a successful evaluation publishes its history. A failed RR attempt
// can still be followed by a successful SR evaluation in the same dispatch.
#[derive(Debug, Clone, Copy)]
#[repr(u8)]
pub(crate) enum Denoiser {
    Sr = 1,
    Rr,
    Fsr,
    Ditto,
    XeSs,
}

fn has_evaluated() -> bool {
    let last = LAST_TAKEN.load(Relaxed);
    last == Denoiser::Sr as u8 || last == Denoiser::Rr as u8
}

pub(crate) fn switching(next: Denoiser) -> bool {
    let last = LAST_TAKEN.load(Relaxed);
    last != 0 && last != next as u8
}

pub(crate) fn took(next: Denoiser) {
    let before = LAST_TAKEN.swap(next as u8, Relaxed);
    if before != 0 && before != next as u8 {
        let switches = SWITCHES.fetch_add(1, Relaxed) + 1;
        if switches <= 10 || switches.is_multiple_of(100) {
            tracing::info!(switches, to = ?next, "upscaler: switched denoiser");
        }
    }
}

pub(crate) fn eval_succeeded() {
    FAILED_IN_A_ROW.store(0, Relaxed);
    USED.fetch_add(1, Relaxed);
}

pub(crate) fn creation_failed() {
    let _ = fallback("NGX could not create the Ray Reconstruction feature");
}

// The dispatch reset arrives after this frame's bindings. Keep them on
// a camera cut, but discard every address before a target rebuild.
pub(crate) fn reset_guides(keep_frame: Option<u64>) {
    gbuffer::reset(keep_frame);
    let _ = HIT.lock().unwrap_or_else(|e| e.into_inner()).take_if(|(_, frame)| Some(*frame) != keep_frame);
    if let Some(old) = HIT_SNAPSHOT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take_if(|s| Some(s.frame) != keep_frame)
    {
        crate::host::retire(old);
    }
    let _ = VIEW.lock().unwrap_or_else(|e| e.into_inner()).take_if(|(_, frame)| Some(*frame) != keep_frame);
    water::forget(|frame| Some(frame) != keep_frame);
}

pub(crate) fn release_guides() {
    reset_guides(None);
    convert::release_targets();
    motion::clear();
    water::release();
}

pub(crate) fn eval_failed(code: u32) {
    const NGX_INVALID_PARAM: u32 = 0xBAD0_000A;
    if code == NGX_INVALID_PARAM && preset() < 6 {
        let prev = preset_letter();
        set_preset(6);
        FAILED_IN_A_ROW.store(0, Relaxed);
        static LOGGED: AtomicBool = AtomicBool::new(false);
        if !LOGGED.swap(true, Relaxed) {
            tracing::warn!(
                from = prev,
                to = "F",
                code = format_args!("{code:#x}"),
                "Ray Reconstruction: EvaluateFeature returned 0xbad0000a on non-default preset; falling back to Preset F"
            );
        }
        return;
    }
    let _ = fallback(&format!("NGX EvaluateFeature refused Ray Reconstruction ({code:#x})"));
    if FAILED_IN_A_ROW.fetch_add(1, Relaxed) + 1 >= GIVE_UP_AFTER && !GIVEN_UP.swap(true, Relaxed) {
        tracing::warn!("Ray Reconstruction: {GIVE_UP_AFTER} consecutive NGX refusals; falling back to DLSS SR for this run");
    }
}

pub(crate) struct Guides {
    pub albedo: ID3D12Resource,
    pub specular: ID3D12Resource,
    pub normals: ID3D12Resource,
    pub roughness: Option<ID3D12Resource>,
    pub hit: Option<ID3D12Resource>,
    pub reactive: Option<ID3D12Resource>,
    pub sanitized_color: Option<ID3D12Resource>,
    pub specular_mv: Option<ID3D12Resource>,
    pub water: Option<water::Taken>,
    pub packed: bool,
    pub converted: bool,
    pub view: Option<View>,
    _held: Vec<crate::resource::Held>,
}

fn fallback(why: &str) -> Option<Guides> {
    FELL_BACK.fetch_add(1, Relaxed);
    static LAST: Mutex<String> = Mutex::new(String::new());
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if *last != why {
        tracing::warn!(
            used = USED.load(Relaxed),
            fell_back = FELL_BACK.load(Relaxed),
            "Ray Reconstruction: {why}; DLSS SR upscales this frame"
        );
        why.clone_into(&mut last);
    }
    None
}

fn prepared_texture(
    list: &HostList,
    resource: usize,
    name: &str,
    held: &mut Vec<crate::resource::Held>,
    least: [u32; 2],
) -> Result<ID3D12Resource, String> {
    let Some(pinned) = crate::resource::held_texture(resource) else {
        return Err(format!("{name}: texture released"));
    };
    let this = pinned.get();
    held.push(pinned);
    let Some(tex) = crate::dlss::input_resource(list, this) else {
        return Err(format!("{name}: no host copy"));
    };
    // SAFETY: live D3D12 resource.
    let desc = unsafe { tex.GetDesc() };
    if desc.Width < u64::from(least[0]) || desc.Height < least[1] {
        return Err(format!("{name} is {}x{}, smaller than render {}x{}", desc.Width, desc.Height, least[0], least[1]));
    }
    list.keep(tex);
    Ok(tex.clone())
}

pub(crate) fn gather(
    list: &HostList,
    render: [u32; 2],
    flags: u32,
    color: Option<&ID3D12Resource>,
    depth: Option<&ID3D12Resource>,
    reactive_in: Option<&ID3D12Resource>,
    transparency_in: Option<&ID3D12Resource>,
) -> Option<Guides> {
    if !ready() {
        return None;
    }
    let map = match map() {
        None => return fallback("LARP_RR_GBUFFER=none disables G-buffer detection"),
        Some(Err(why)) => return fallback(&format!("LARP_RR_GBUFFER invalid: {why}")),
        Some(Ok(map)) => map,
    };
    if flags & FFX_HDR == 0 {
        return fallback("colour input is not HDR");
    }
    let now = crate::queue::presented() + 1;
    let bound = if let Some(bound) = gbuffer::latest_for(render) {
        bound
    } else if let Some(other) = gbuffer::latest() {
        return fallback(&format!(
            "G-buffer size {}x{} != render {}x{}",
            other.size[0], other.size[1], render[0], render[1]
        ));
    } else {
        return fallback(&format!("G-buffer {} not yet seen", gbuffer::pass_key(&map.pass)));
    };
    let limit = fresh_frames();
    let fresh = now.saturating_sub(limit)..=now;
    if !fresh.contains(&bound.frame) {
        return fallback(&format!("G-buffer {} not bound in the last {limit} frames", gbuffer::pass_key(&map.pass)));
    }
    let mut held = Vec::new();
    let mut hit_tex = None;
    if !hit_off() {
        // Prefer the dispatch-time snapshot taken before alias reuse.
        if let Some(snap) = HIT_SNAPSHOT
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .filter(|s| fresh.contains(&s.frame))
            .map(|s| s.texture.clone())
        {
            list.keep(&snap);
            hit_tex = Some(snap);
        } else {
            let noted = *HIT.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((res, frame)) = noted
                && fresh.contains(&frame)
                && let Ok(tex) = prepared_texture(list, res, "specular hit distance", &mut held, [1, 1])
                && hit_srv_format(unsafe { tex.GetDesc() }.Format).is_some()
            {
                hit_tex = Some(tex);
            }
        }
    }
    let water = water::take(render);
    let mut slot_tex = |slot: usize, name: &str| -> Result<ID3D12Resource, String> {
        let &addr = bound.slots.get(slot).ok_or_else(|| format!("{name}: slot {slot} missing"))?;
        prepared_texture(list, addr, name, &mut held, render)
    };
    let view = view(&fresh);
    if map.converts() {
        let mut cache: Vec<(usize, ID3D12Resource)> = Vec::new();
        let mut get_slot = |slot: usize, name: &str| -> Result<ID3D12Resource, String> {
            if let Some((_, t)) = cache.iter().find(|(s, _)| *s == slot) {
                return Ok(t.clone());
            }
            let t = slot_tex(slot, name)?;
            cache.push((slot, t.clone()));
            Ok(t)
        };
        let albedo_in = match get_slot(map.albedo, "albedo") {
            Ok(t) => t,
            Err(why) => return fallback(&why),
        };
        let normals_in = match get_slot(map.normals, "normals") {
            Ok(t) => t,
            Err(why) => return fallback(&why),
        };
        let rough_in = match get_slot(map.roughness_slot(), "roughness") {
            Ok(t) => t,
            Err(why) => return fallback(&why),
        };
        let specular_in = match get_slot(map.specular, "specular") {
            Ok(t) => t,
            Err(why) => return fallback(&why),
        };
        let inputs = [
            convert::Input { texture: &albedo_in, view_format: map.pass[map.albedo] },
            convert::Input { texture: &normals_in, view_format: map.pass[map.normals] },
            convert::Input { texture: &rough_in, view_format: map.pass[map.roughness_slot()] },
            convert::Input { texture: &specular_in, view_format: map.pass[map.specular] },
        ];
        if let Some(why) = map.plain_normals_refused(convert::view_format(&inputs[1]).0 as u32) {
            return fallback(&format!("normals: {why}"));
        }
        let specular_mv = map
            .specular_motion
            .and_then(|slot| slot_tex(slot, "specular motion vectors").ok())
            .filter(|t| matches!(unsafe { t.GetDesc() }.Format.0, 16 | 34));
        let made = match convert::record(
            list,
            render,
            convert::Kinds::of(map),
            &inputs,
            hit_tex.as_ref(),
            color,
            depth,
            reactive_in,
            transparency_in,
            view,
        ) {
            Ok(m) => m,
            Err(why) => return fallback(&why),
        };
        // The hit distance and reactive mask are made only where their input is.
        let convert::Outputs { albedo, specular, normals, hit, reactive, sanitized_color } = made;
        return Some(Guides {
            albedo,
            specular,
            normals,
            roughness: None,
            hit,
            reactive,
            sanitized_color,
            specular_mv,
            water,
            packed: true,
            converted: true,
            view,
            _held: held,
        });
    }
    let albedo = match slot_tex(map.albedo, "albedo") {
        Ok(t) => t,
        Err(why) => return fallback(&why),
    };
    let specular = match slot_tex(map.specular, "specular") {
        Ok(t) => t,
        Err(why) => return fallback(&why),
    };
    let normals = match slot_tex(map.normals, "normals") {
        Ok(t) => t,
        Err(why) => return fallback(&why),
    };
    let roughness = match map.roughness {
        Roughness::Packed => None,
        Roughness::Slot(s) | Roughness::Gloss(s) => match slot_tex(s, "roughness") {
            Ok(t) => Some(t),
            Err(why) => return fallback(&why),
        },
    };
    let specular_mv = map.specular_motion.and_then(|s| slot_tex(s, "specular motion vectors").ok());
    let hit = hit_tex.filter(|t| {
        // SAFETY: live texture.
        let desc = unsafe { t.GetDesc() };
        desc.Width >= u64::from(render[0]) && desc.Height >= render[1]
    });
    Some(Guides {
        albedo,
        specular,
        normals,
        roughness,
        hit,
        reactive: None,
        sanitized_color: None,
        specular_mv,
        water,
        packed: map.roughness == Roughness::Packed,
        converted: false,
        view,
        _held: held,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fade_override_can_only_shorten_the_guide_lifetime() {
        for value in ["", "invalid", "-1", "4", "30", "600"] {
            assert_eq!(guide_age_limit(value), 4);
        }
        assert_eq!(guide_age_limit(" 2 "), 2);
        assert_eq!(guide_age_limit("0"), 1);
    }

    #[test]
    fn built_in_map_matches_default_gbuffer() {
        let map = Map::parse(BUILT_IN).unwrap();
        assert_eq!(map.pass, vec![29, 28, 28, 28, 34, 28]);
        assert_eq!((map.albedo, map.specular, map.normals), (0, 2, 1));
        assert_eq!((map.normals_kind, map.specular_kind, map.roughness), (Normals::Oct24, Specular::F0Squared, Roughness::Gloss(1)));
        assert!(map.converts());
        assert_eq!(map.roughness_slot(), 1);
    }

    #[test]
    fn invalid_mapped_slots_are_rejected_including_optional_inputs() {
        for (suffix, expected) in [
            ("roughness:1", "roughness:1: null slot"),
            ("roughness:3gloss", "roughness:3: slot past pass length 3"),
            ("roughness:0a,specmv:1", "specmv:1: null slot"),
            ("roughness:0a,specmv:3", "specmv:3: slot past pass length 3"),
        ] {
            let spec = format!("pass:10/_/28,albedo:2,specular:2,normals:0,{suffix}");
            assert_eq!(Map::parse(&spec).unwrap_err(), expected);
        }
    }

    #[test]
    fn switching_triggers_reset_only_when_changing_mode() {
        LAST_TAKEN.store(0, Relaxed);
        assert!(!has_evaluated());
        assert!(!switching(Denoiser::Rr) && !switching(Denoiser::Sr));
        took(Denoiser::Sr);
        assert!(has_evaluated());
        assert!(!switching(Denoiser::Sr));
        assert!(switching(Denoiser::Rr));
        took(Denoiser::Rr);
        assert!(has_evaluated());
        assert!(!switching(Denoiser::Rr));
        assert!(switching(Denoiser::Sr));
        for next in [Denoiser::Fsr, Denoiser::XeSs, Denoiser::Ditto] {
            assert!(switching(next));
            // Unsuccessful attempts leave RR history current.
            assert!(!switching(Denoiser::Rr));
            took(next);
            assert!(!switching(next));
            assert!(switching(Denoiser::Rr) && switching(Denoiser::Sr));
            took(Denoiser::Rr);
        }
        LAST_TAKEN.store(0, Relaxed);
    }

    #[test]
    fn default_rr_preset_is_f() {
        assert_eq!(preset(), 6);
    }

    #[test]
    fn test_rr_preset_parsing_d_e_f_and_auto() {
        assert_eq!(parse_rr_preset("auto"), 6);
        assert_eq!(parse_rr_preset("d"), 4);
        assert_eq!(parse_rr_preset("D"), 4);
        assert_eq!(parse_rr_preset("e"), 5);
        assert_eq!(parse_rr_preset("f"), 6);
        // Never allow SR presets J/K/L/M to leak into RR preset selection.
        assert_eq!(parse_rr_preset("k"), 6);
        assert_eq!(parse_rr_preset("m"), 6);
        assert_eq!(preset_from_setting(Some("auto")), Some(6));
        assert_eq!(preset_from_setting(Some("d")), Some(4));
        assert_eq!(preset_from_setting(Some("e")), Some(5));
        assert_eq!(preset_from_setting(Some("f")), Some(6));
        assert_eq!(preset_from_setting(Some("k")), None);

        // Changing preset clears any 30-refusal fallback latch.
        GIVEN_UP.store(true, Relaxed);
        FAILED_IN_A_ROW.store(30, Relaxed);
        set_preset(4);
        assert!(!GIVEN_UP.load(Relaxed));
        assert_eq!(FAILED_IN_A_ROW.load(Relaxed), 0);
        set_preset(6);
    }

    #[test]
    fn view_world_to_view_maps_camera_position_to_origin() {
        // 90-deg yaw rotation around Z: view_to_world rows, world_to_view = transpose.
        let r = [
            [0.0f32, -1.0, 0.0, 0.0],
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ];
        let inv = [
            [0.0f32, 1.0, 0.0, 0.0],
            [-1.0, 0.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ];
        let eye = [12.5f32, -34.25, 7.75];
        let mut words = vec![0u32; 51];
        for row in 0..4 {
            for col in 0..4 {
                words[row * 4 + col] = r[row][col].to_bits();
                words[32 + row * 4 + col] = inv[row][col].to_bits();
            }
        }
        words[16] = 1.0f32.to_bits();
        words[21] = 1.0f32.to_bits();
        // Title CBV stores `-eye` in words[48..51].
        words[48] = (-eye[0]).to_bits();
        words[49] = (-eye[1]).to_bits();
        words[50] = (-eye[2]).to_bits();

        let view = View::of_constants(&words).expect("valid camera constants");
        assert_eq!(view.position, eye);
        assert_eq!(view.world_to_view[2][2], -1.0, "RH->LH column 2 negated");
        assert_eq!(view.view_to_world[2][2], -1.0, "RH->LH row 2 negated");
        let p = [eye[0], eye[1], eye[2], 1.0f32];
        let mut transformed = [0.0f32; 4];
        for j in 0..4 {
            transformed[j] = (0..4).map(|i| p[i] * view.world_to_view[i][j]).sum();
        }
        for (actual, expected) in transformed.iter().zip([0.0f32, 0.0, 0.0, 1.0]) {
            assert!((actual - expected).abs() < 1e-5, "got {transformed:?}");
        }
    }

    #[test]
    fn rr_defaults_off_and_release_guides_clears_state() {
        ASKED_OVERRIDE.store(0, Relaxed);
        if std::env::var_os("LARP_DLSS_RR").is_none()
            && std::env::var_os("LARP_RR").is_none()
        {
            assert!(!asked(), "DLSS-RR must default OFF");
        }
        assert!(!ready(), "RR must be inert when NGX/RT/DLSS are inactive");
        note_hit_distance(0x1234);
        assert!(HIT.lock().unwrap().is_some());
        release_guides();
        assert!(HIT.lock().unwrap().is_none());
        assert!(VIEW.lock().unwrap().is_none());
    }

    #[test]
    fn hit_srv_format_accepts_one_two_and_four_channel_floats() {
        assert_eq!(hit_srv_format(DXGI_FORMAT_R16_FLOAT), Some(DXGI_FORMAT_R16_FLOAT));
        assert_eq!(hit_srv_format(DXGI_FORMAT_R32_FLOAT), Some(DXGI_FORMAT_R32_FLOAT));
        assert_eq!(hit_srv_format(DXGI_FORMAT_R16G16_FLOAT), Some(DXGI_FORMAT_R16G16_FLOAT));
        assert_eq!(hit_srv_format(DXGI_FORMAT_R16G16_TYPELESS), Some(DXGI_FORMAT_R16G16_FLOAT));
        assert_eq!(hit_srv_format(DXGI_FORMAT_R32G32_FLOAT), Some(DXGI_FORMAT_R32G32_FLOAT));
        assert_eq!(hit_srv_format(DXGI_FORMAT_R11G11B10_FLOAT), Some(DXGI_FORMAT_R11G11B10_FLOAT));
        assert_eq!(hit_srv_format(DXGI_FORMAT_R8_UNORM), None);
        assert_eq!(hit_srv_format(DXGI_FORMAT_R32_UINT), None);
    }

    #[test]
    fn eval_failed_0xbad0000a_on_preset_d_falls_back_to_preset_f_without_latch() {
        set_preset(4);
        FAILED_IN_A_ROW.store(0, Relaxed);
        GIVEN_UP.store(false, Relaxed);
        eval_failed(0xBAD0_000A);
        assert_eq!(preset(), 6);
        assert_eq!(FAILED_IN_A_ROW.load(Relaxed), 0);
        assert!(!GIVEN_UP.load(Relaxed));
    }
}
