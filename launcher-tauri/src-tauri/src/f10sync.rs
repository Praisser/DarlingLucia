//! Two-way Launcher <-> in-game F1/F10 settings sync (`LARP_LAUNCHER_SYNC=1`).
//!
//! The runtime writes only the keys edited in F10 during a session to
//! `f10-sync.json` (`LARP_F10_SYNC_PATH`) via atomic `.tmp` + rename. After the
//! session ends the launcher reads that delta, maps each key it knows back into
//! its own [`GraphicsConfig`], and leaves the rest alone.

use crate::config::GraphicsConfig;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

/// The delta file the runtime writes for this launcher.
pub fn sync_path(settings: &crate::config::LauncherSettings) -> PathBuf {
    crate::config::effective_saves_dir(settings).join("f10-sync.json")
}

#[derive(Debug, Deserialize)]
struct SyncFile {
    version: u32,
    #[serde(default)]
    changes: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncOutcome {
    /// `key = value` pairs taken into the launcher's settings.
    pub applied: Vec<String>,
    /// F10 keys the launcher has no matching option for (kept in-game only).
    pub skipped: Vec<String>,
}

/// Removes a stale delta before a session so only this session's edits are read.
pub fn clear(path: &std::path::Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("Could not clear previous F10 changes: {e}")),
    }
}

/// Reads this session's delta, if the runtime wrote one.
pub fn read_changes(path: &std::path::Path) -> Option<BTreeMap<String, String>> {
    let raw = fs::read_to_string(path).ok()?;
    let parsed: SyncFile = serde_json::from_str(&raw).ok()?;
    (parsed.version == 1 && !parsed.changes.is_empty()).then_some(parsed.changes)
}

fn resolution_from_dims(dims: &str) -> Option<&'static str> {
    Some(match dims {
        "1280x720" => "720p",
        "1664x936" => "936p",
        "1920x1080" => "1080p",
        "2560x1440" => "1440p",
        "3440x1440" => "3440x1440",
        "3840x2160" => "4k",
        _ => return None,
    })
}

fn upscaler_is_fsr(launcher_value: &str) -> bool {
    launcher_value.starts_with("fsr-")
}

fn upscaler_is_xess(launcher_value: &str) -> bool {
    launcher_value.starts_with("xess-")
}

/// The launcher's combined upscaler value for a runtime family (`dlss`/`fsr`/`xess`)
/// and mode text (`quality`, `ultra performance`, `native`, ...).
fn upscaler_value(family: &str, mode: &str) -> Option<&'static str> {
    Some(match (family, mode) {
        ("dlss", "native") => "dlaa",
        ("dlss", "ultra quality") => "ultra-quality",
        ("dlss", "quality") => "quality",
        ("dlss", "balanced") => "balanced",
        ("dlss", "performance") => "performance",
        ("dlss", "ultra performance") => "ultra-performance",
        ("fsr", "quality") => "fsr-quality",
        ("fsr", "balanced") => "fsr-balanced",
        ("fsr", "performance") => "fsr-performance",
        ("xess", "native") => "xess-native",
        ("xess", "ultra quality") => "xess-ultra-quality",
        ("xess", "quality") => "xess-quality",
        ("xess", "balanced") => "xess-balanced",
        ("xess", "performance") => "xess-performance",
        ("xess", "ultra performance") => "xess-ultra-performance",
        _ => return None,
    })
}

fn upscaler_mode_of(launcher_value: &str) -> &'static str {
    match launcher_value {
        "dlaa" | "xess-native" => "native",
        "ultra-quality" | "xess-ultra-quality" => "ultra quality",
        "balanced" | "fsr-balanced" | "xess-balanced" => "balanced",
        "performance" | "fsr-performance" | "xess-performance" => "performance",
        "ultra-performance" | "xess-ultra-performance" => "ultra performance",
        _ => "quality",
    }
}

fn on_off(v: &str) -> Option<bool> {
    match v.trim().to_ascii_lowercase().as_str() {
        "1" | "on" | "true" | "yes" => Some(true),
        "0" | "off" | "false" | "no" => Some(false),
        _ => None,
    }
}

/// Reconcile both launch inputs before persisting the session result.
/// Keep default markers so a stale INI entry cannot resurrect an override.
pub fn reconcile(cfg: &mut crate::config::LauncherSettings, changes: &BTreeMap<String, String>) -> SyncOutcome {
    let mut outcome = apply_changes(&mut cfg.graphics, changes);
    for (key, value) in changes {
        let Some(item) = F10_SCHEMA.iter().find(|it| it.key == key) else {
            continue;
        };
        let clean = if is_default(value) {
            "default".to_owned()
        } else if item.page == "launcher_env" && matches!(key.as_str(), "console" | "stream_budget")
            && item.choices.contains(&value.as_str())
        {
            value.clone()
        } else if let Some(clean) = sanitize_ini_value(key, value) {
            clean
        } else {
            continue;
        };
        cfg.f10_overrides.insert(key.clone(), clean);
        // Some INI-only rows have no corresponding quick setting.
        let line = format!("{key} = {}", value.trim());
        if let Some(index) = outcome.skipped.iter().position(|s| s == &line) {
            outcome.applied.push(outcome.skipped.remove(index));
        }
    }
    outcome
}

/// Maps the runtime's F10 keys into the launcher's graphics settings.
pub fn apply_changes(g: &mut GraphicsConfig, changes: &BTreeMap<String, String>) -> SyncOutcome {
    let mut out = SyncOutcome::default();
    // The upscaler family and mode are two F10 rows but one launcher option.
    let family = changes.get("upscaler").map(String::as_str);
    let mode = changes.get("upscaler_mode").map(String::as_str);
    if family.is_some() || mode.is_some() {
        let family = family.filter(|f| *f != "default").unwrap_or(if g.upscaler == "off" {
            "dlss"
        } else if upscaler_is_fsr(&g.upscaler) {
            "fsr"
        } else if upscaler_is_xess(&g.upscaler) {
            "xess"
        } else {
            "dlss"
        });
        let mode = mode.filter(|m| *m != "default").unwrap_or_else(|| upscaler_mode_of(&g.upscaler));
        let next = if family == "off" { Some("off") } else { upscaler_value(family, mode) };
        match next {
            Some(v) => {
                g.upscaler = v.into();
                out.applied.push(format!("upscaler = {v}"));
            }
            None => out.skipped.push(format!("upscaler = {family} {mode}")),
        }
    }
    for (key, value) in changes {
        let v = value.trim();
        let taken = match key.as_str() {
            "upscaler" | "upscaler_mode" => continue,
            "frame_rate" => match v {
                "default" => Some("0"),
                "30" | "40" | "60" | "90" | "120" | "144" | "1000" => Some(v),
                _ => None,
            }
            .map(|cap| g.frame_cap = cap.into()),
            "frame_generator" => match v {
                "default" => Some("auto"),
                "dlss" | "fsr" | "mvfg" | "ditto" | "xess" => Some(v),
                _ => None,
            }.map(|generator| g.fg_backend = generator.into()),
            "frame_generation" => match v {
                "off" | "default" => {
                    g.fg_enabled = false;
                    Some(())
                }
                "2x" | "3x" | "4x" => {
                    g.fg_enabled = true;
                    g.fg_mode = v.into();
                    Some(())
                }
                _ => None,
            },
            "resolution" => resolution_from_dims(v).map(|r| g.resolution = r.into()),
            "texture_detail" => matches!(v, "default" | "full" | "1 level down" | "2 levels down")
                .then(|| g.texture_detail = v.into()),
            "lod_scale" => match v {
                "default" | "1" => Some("default"),
                "0.75" | "0.5" | "0.25" | "1.5" | "2" | "4" => Some(v),
                _ => None,
            }
            .map(|l| g.lod_scale = l.into()),
            "display_mode" => matches!(v, "windowed" | "borderless").then(|| g.window_mode = v.into()),
            "dlss_rr" => on_off(v).or_else(|| is_default(v).then_some(false)).map(|on| {
                g.dlss_ray_reconstruction = on;
            }),
            "ray_denoiser" => match v {
                "beer_rr" => { g.dlss_ray_reconstruction = true; Some(()) }
                "off" | "raw" | "nrd_reblur" | "ffx" => { g.dlss_ray_reconstruction = false; Some(()) }
                _ => None,
            },
            "nvapi_cvv" => on_off(v).or_else(|| is_default(v).then_some(false)).map(|on| g.nvapi_cvv = on),
            "hdr" => on_off(v).map(|on| g.hdr_output = on),
            "console" => matches!(v, "series-s" | "series-x").then(|| g.console_profile = v.into()),
            "controls" => match v {
                "auto" | "mnk" => Some(v),
                "pad" => Some("gamepad"),
                _ => None,
            }
            .map(|c| g.control_mode = c.into()),
            "stream_budget" => match v {
                "" | "default" | "auto" => Some(0),
                _ => v.parse::<u32>().ok().filter(|mb| [2048, 2500, 3072, 4096, 4608, 6144].contains(mb)),
            }
            .map(|mb| g.stream_budget_mb = mb),
            _ => None,
        };
        let line = format!("{key} = {v}");
        if taken.is_some() {
            out.applied.push(line);
        } else {
            out.skipped.push(line);
        }
    }
    out
}

/// Resolves the active title data folder (`%LOCALAPPDATA%\DarlingLucia\data\<title_id>`)
/// dynamically without hardcoding any title identifier.
fn title_data_dir() -> Option<PathBuf> {
    title_at(&crate::config::current_saves_dir())
}

pub(crate) fn title_at(base: &std::path::Path) -> Option<PathBuf> {
    let mut fallback: Option<PathBuf> = None;
    if let Ok(rd) = fs::read_dir(base) {
        for entry in rd.flatten() {
            let p = entry.path();
            if !p.is_dir() {
                continue;
            }
            if p.join("settings.ini").is_file() || p.join("saves").is_dir() {
                return Some(p);
            }
            if fallback.is_none() {
                fallback = Some(p);
            }
        }
    }
    fallback
}

fn parse_ini_map(path: &std::path::Path) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let Ok(raw) = fs::read_to_string(path) else {
        return map;
    };
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with(';') || trimmed.starts_with('#') || trimmed.starts_with('[') {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once('=') {
            map.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    map
}

/// The launcher's word for "the title's own value": no line in `settings.ini`.
pub fn is_default(v: &str) -> bool {
    let v = v.trim();
    v.is_empty() || v.eq_ignore_ascii_case("default")
}

fn write_ini_updates(
    path: &std::path::Path,
    updates: &[(&str, &str)],
    default_header: Option<&str>,
) -> Result<(), String> {
    write_ini_updates_inner(path, updates, default_header, false)
}

fn write_ini_updates_inner(
    path: &std::path::Path,
    updates: &[(&str, &str)],
    default_header: Option<&str>,
    clean_settings_ini: bool,
) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let existing = match fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e.to_string()),
    };
    let mut remaining: BTreeMap<String, (&str, &str)> = updates
        .iter()
        .map(|&(k, v)| (k.to_ascii_lowercase(), (k, v)))
        .collect();

    let mut out_lines: Vec<String> = Vec::new();
    if existing.is_empty() {
        if let Some(hdr) = default_header {
            out_lines.push(hdr.to_string());
        }
    } else {
        for line in existing.lines() {
            let trimmed = line.trim();
            if !trimmed.is_empty() && !trimmed.starts_with(';') && !trimmed.starts_with('#') && !trimmed.starts_with('[') {
                if let Some((k, old_v)) = trimmed.split_once('=') {
                    let key_trim = k.trim();
                    let key_low = key_trim.to_ascii_lowercase();
                    if clean_settings_ini && !is_settings_ini_key(&key_low) {
                        // Keep future runtime options, excluding known launcher-only leaks.
                        if !matches!(key_low.as_str(), "hdr" | "alpha_shadows")
                            && !F10_SCHEMA.iter().any(|it| it.key.eq_ignore_ascii_case(&key_low)) {
                            out_lines.push(line.to_owned());
                        }
                        continue;
                    }
                    if let Some((orig_k, new_v)) = remaining.remove(&key_low) {
                        // `default` hands the option back to the title: drop its line.
                        if !is_default(new_v) {
                            if clean_settings_ini {
                                if let Some(clean_v) = sanitize_ini_value(orig_k, new_v) {
                                    out_lines.push(format!("{orig_k} = {clean_v}"));
                                }
                            } else {
                                out_lines.push(format!("{orig_k} = {new_v}"));
                            }
                        }
                        continue;
                    }
                    if updates.iter().any(|(k, _)| k.eq_ignore_ascii_case(key_trim)) {
                        continue; // A duplicate line must not undo a replacement or deletion.
                    }
                    if clean_settings_ini {
                        if let Some(clean_v) = sanitize_ini_value(key_trim, old_v.trim()) {
                            out_lines.push(format!("{key_trim} = {clean_v}"));
                        } else if !is_default(old_v) {
                            out_lines.push(line.to_owned());
                        }
                        continue;
                    }
                }
            }
            out_lines.push(line.to_string());
        }
    }

    for (_, (orig_k, new_v)) in remaining {
        if !is_default(new_v) {
            if clean_settings_ini {
                if let Some(clean_v) = sanitize_ini_value(orig_k, new_v) {
                    out_lines.push(format!("{orig_k} = {clean_v}"));
                }
            } else {
                out_lines.push(format!("{orig_k} = {new_v}"));
            }
        }
    }

    let content = format!("{}\n", out_lines.join("\n"));
    crate::settings_store::atomic(path, content.as_bytes())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct F10MenuConfig {
    // settings.ini
    pub language: String,
    pub upscaler_sharpening: String,
    pub exposure: String,
    pub fov_third_on_foot: String,
    pub fov_third_vehicle: String,
    pub fov_first_on_foot: String,
    pub fov_first_vehicle: String,
    /// World CPU sliders: the runtime's choice text
    /// (`"20%"`..`"150%"`) or `"default"`.
    pub draw_scale: String,
    pub crowd_density: String,
    pub traffic_density: String,
    // menu_style.ini
    pub weather_fix: bool,
    pub reflex_sleep: bool,
    pub fg_backend: String,
    pub fsr_version: String,
    pub fsr_fg_version: String,
    pub perf_overlay: bool,
    #[serde(default)]
    pub perf_overlay_compact: bool,
    pub advisor: bool,
    pub stretch: bool,
    #[serde(default)]
    pub controls: String,
    pub prompts: String,
    pub ds_triggers: String,
    pub ds_trigger_strength: String,
    pub ds_lightbar: String,
    pub ds_haptics: String,
    pub haptics_gain: String,
    // controls.ini
    pub sensitivity: String,
    pub invert_y: bool,
    pub wheel_invert: bool,
    pub scroll_scope_zoom: bool,
    pub keyboard_layout: String,
    pub vehicle_auto_center: String,
    pub mouse_camera: String,
    #[serde(default)]
    pub keyboard_driving: bool,
    #[serde(default)]
    pub menu_controls: bool,
    #[serde(default)]
    pub weapon_wheel_mouse: bool,
    #[serde(default)]
    pub wheel_scroll_reverse: bool,
    #[serde(default)]
    pub wheel_slot_keys: bool,
    #[serde(default)]
    pub wheel_slot_cycle: bool,
    #[serde(default)]
    pub lmb_melee: bool,
    #[serde(default)]
    pub aim_toggle: bool,
    #[serde(default)]
    pub sprint_toggle: bool,
    #[serde(default)]
    pub walk_scale: String,
    #[serde(default)]
    pub ads_sensitivity: String,
    #[serde(default)]
    pub flight_mouse: bool,
    #[serde(default)]
    pub stick_drag_range: String,
    #[serde(default)]
    pub map_mouse: bool,
    #[serde(default)]
    pub map_wheel_invert: bool,
    #[serde(default)]
    pub map_drag_invert: bool,
    #[serde(default)]
    pub map_drag_sens: String,
    #[serde(default)]
    pub invert_y_flight: String,
    #[serde(default)]
    pub invert_y_drag: String,
    #[serde(default)]
    pub vehicle_auto_center_delay: String,
}

fn get_or(map: &BTreeMap<String, String>, key: &str, def: &str) -> String {
    map.get(key)
        .filter(|v| !v.is_empty())
        .cloned()
        .unwrap_or_else(|| def.to_string())
}

fn get_bool(map: &BTreeMap<String, String>, key: &str, def: bool) -> bool {
    map.get(key).and_then(|v| on_off(v)).unwrap_or(def)
}

#[tauri::command]
pub fn load_f10_menu() -> F10MenuConfig {
    let (s, m, c) = match title_data_dir() {
        Some(dir) => (
            parse_ini_map(&dir.join("settings.ini")),
            parse_ini_map(&dir.join("menu_style.ini")),
            parse_ini_map(&dir.join("controls.ini")),
        ),
        None => (BTreeMap::new(), BTreeMap::new(), BTreeMap::new()),
    };

    F10MenuConfig {
        language: get_or(&s, "language", "default"),
        upscaler_sharpening: get_or(&s, "upscaler_sharpening", "default"),
        exposure: get_or(&s, "exposure", "default"),
        fov_third_on_foot: get_or(&s, "fov_third_on_foot", "default"),
        fov_third_vehicle: get_or(&s, "fov_third_vehicle", "default"),
        fov_first_on_foot: get_or(&s, "fov_first_on_foot", "default"),
        fov_first_vehicle: get_or(&s, "fov_first_vehicle", "default"),
        draw_scale: get_or(&s, "draw_scale", "default"),
        crowd_density: get_or(&s, "crowd_density", "default"),
        traffic_density: get_or(&s, "traffic_density", "default"),
        weather_fix: get_bool(&m, "weather_fix", false),
        reflex_sleep: get_bool(&m, "reflex_sleep", true),
        fg_backend: get_or(&m, "fg_backend", "auto"),
        fsr_version: get_or(&m, "fsr_version", "auto"),
        fsr_fg_version: get_or(&m, "fsr_fg_version", "auto"),
        perf_overlay: get_bool(&m, "perf_overlay", false),
        perf_overlay_compact: get_bool(&m, "perf_overlay_compact", false),
        advisor: get_bool(&m, "advisor", true),
        stretch: get_bool(&m, "stretch", false),
        controls: get_or(&m, "controls", "auto"),
        prompts: get_or(&m, "prompts", "auto"),
        ds_triggers: get_or(&m, "ds_triggers", "auto"),
        ds_trigger_strength: get_or(&m, "ds_trigger_strength", "strong"),
        ds_lightbar: get_or(&m, "ds_lightbar", "dynamic"),
        ds_haptics: get_or(&m, "ds_haptics", "auto"),
        haptics_gain: get_or(&m, "haptics_gain", "8"),
        sensitivity: get_or(&c, "sensitivity", "1"),
        invert_y: get_bool(&c, "invert_y", false),
        wheel_invert: get_bool(&c, "wheel_invert", false),
        scroll_scope_zoom: get_bool(&c, "scroll_scope_zoom", true),
        keyboard_layout: get_or(&c, "keyboard_layout", "auto"),
        vehicle_auto_center: get_or(&c, "vehicle_auto_center", "auto"),
        mouse_camera: get_or(&c, "mouse_camera", "direct"),
        keyboard_driving: get_bool(&c, "keyboard_driving", false),
        menu_controls: get_bool(&c, "menu_controls", true),
        weapon_wheel_mouse: get_bool(&c, "weapon_wheel_mouse", true),
        wheel_scroll_reverse: get_bool(&c, "wheel_scroll_reverse", false),
        wheel_slot_keys: get_bool(&c, "wheel_slot_keys", true),
        wheel_slot_cycle: get_bool(&c, "wheel_slot_cycle", true),
        lmb_melee: get_bool(&c, "lmb_melee", false),
        aim_toggle: get_bool(&c, "aim_toggle", false),
        sprint_toggle: get_bool(&c, "sprint_toggle", false),
        walk_scale: get_or(&c, "walk_scale", "0.4"),
        ads_sensitivity: get_or(&c, "ads_sensitivity", "1"),
        flight_mouse: get_bool(&c, "flight_mouse", false),
        stick_drag_range: get_or(&c, "stick_drag_range", "400"),
        map_mouse: get_bool(&c, "map_mouse", true),
        map_wheel_invert: get_bool(&c, "map_wheel_invert", false),
        map_drag_invert: get_bool(&c, "map_drag_invert", false),
        map_drag_sens: get_or(&c, "map_drag_sens", "2.5"),
        invert_y_flight: get_or(&c, "invert_y_flight", "-1"),
        invert_y_drag: get_or(&c, "invert_y_drag", "-1"),
        vehicle_auto_center_delay: get_or(&c, "vehicle_auto_center_delay", "1.5"),
    }
}

#[tauri::command]
pub fn save_f10_menu(cfg: F10MenuConfig) -> Result<(), String> {
    crate::settings_store::with_settings(|settings| save_controls(&settings, cfg))
}

fn save_controls(settings: &crate::config::LauncherSettings, cfg: F10MenuConfig) -> Result<(), String> {
    let dir = title_at(&crate::config::effective_saves_dir(settings)).ok_or_else(|| {
        "Launch the title once first so its data folder is initialized.".to_string()
    })?;
    let b = |v: bool| if v { "1" } else { "0" };

    // This command edits controls and menu style only. Picture options belong to the revisioned writer.
    write_ini_updates(
        &dir.join("menu_style.ini"),
        &[
            ("weather_fix", b(cfg.weather_fix)),
            ("reflex_sleep", b(cfg.reflex_sleep)),
            ("fg_backend", &cfg.fg_backend),
            ("fsr_version", &cfg.fsr_version),
            ("fsr_fg_version", &cfg.fsr_fg_version),
            ("perf_overlay", b(cfg.perf_overlay)),
            ("perf_overlay_compact", b(cfg.perf_overlay_compact)),
            ("advisor", b(cfg.advisor)),
            ("stretch", b(cfg.stretch)),
            ("controls", &cfg.controls),
            ("prompts", &cfg.prompts),
            ("ds_triggers", &cfg.ds_triggers),
            ("ds_trigger_strength", &cfg.ds_trigger_strength),
            ("ds_lightbar", &cfg.ds_lightbar),
            ("ds_haptics", &cfg.ds_haptics),
            ("haptics_gain", &cfg.haptics_gain),
        ],
        None,
    )?;

    write_ini_updates(
        &dir.join("controls.ini"),
        &[
            ("sensitivity", &cfg.sensitivity),
            ("invert_y", b(cfg.invert_y)),
            ("wheel_invert", b(cfg.wheel_invert)),
            ("scroll_scope_zoom", b(cfg.scroll_scope_zoom)),
            ("keyboard_layout", &cfg.keyboard_layout),
            ("vehicle_auto_center", &cfg.vehicle_auto_center),
            ("mouse_camera", &cfg.mouse_camera),
            ("keyboard_driving", b(cfg.keyboard_driving)),
            ("menu_controls", b(cfg.menu_controls)),
            ("weapon_wheel_mouse", b(cfg.weapon_wheel_mouse)),
            ("wheel_scroll_reverse", b(cfg.wheel_scroll_reverse)),
            ("wheel_slot_keys", b(cfg.wheel_slot_keys)),
            ("wheel_slot_cycle", b(cfg.wheel_slot_cycle)),
            ("lmb_melee", b(cfg.lmb_melee)),
            ("aim_toggle", b(cfg.aim_toggle)),
            ("sprint_toggle", b(cfg.sprint_toggle)),
            ("walk_scale", &cfg.walk_scale),
            ("ads_sensitivity", &cfg.ads_sensitivity),
            ("flight_mouse", b(cfg.flight_mouse)),
            ("stick_drag_range", &cfg.stick_drag_range),
            ("map_mouse", b(cfg.map_mouse)),
            ("map_wheel_invert", b(cfg.map_wheel_invert)),
            ("map_drag_invert", b(cfg.map_drag_invert)),
            ("map_drag_sens", &cfg.map_drag_sens),
            ("invert_y_flight", &cfg.invert_y_flight),
            ("invert_y_drag", &cfg.invert_y_drag),
            ("vehicle_auto_center_delay", &cfg.vehicle_auto_center_delay),
        ],
        None,
    )?;

    Ok(())
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct F10SchemaItem {
    pub key: &'static str,
    pub page: &'static str,     // "picture" | "untested" | "launcher_env"
    pub group: &'static str,    // "key" | "display" | "upscaling" | "camera" | "world" | "shadows_rt" | "lighting" | "textures" | "water_adv"
    pub label: &'static str,
    pub about: &'static str,
    pub choices: &'static [&'static str],
    pub when: &'static str,     // "now" | "reset" | "start"
    pub when_note: Option<&'static str>,
    pub env: Option<&'static str>,
    pub key_lever: bool,
    pub recommended: Option<&'static str>,
    pub perf_hint: Option<&'static str>,
}

const SW: &[&str] = &["off", "on"];
const Q: &[&str] = &["low", "medium", "high", "ultra"];
const DRAW: &[&str] = &["20%", "30%", "40%", "50%", "60%", "70%", "80%", "90%", "100%", "125%", "150%"];
const DENS: &[&str] = &["0%", "10%", "25%", "40%", "50%", "65%", "75%", "85%", "100%", "125%", "150%"];
const FOV_C: &[&str] = &["80", "85", "90", "95", "100", "105", "110", "115", "120"];
const LOD_C: &[&str] = &["0.25", "0.5", "0.75", "1", "1.5", "2", "4"];
const N03: &[&str] = &["0", "1", "2", "3"];
const N04: &[&str] = &["0", "1", "2", "3", "4"];
const GAMMA_C: &[&str] = &["0","1","2","3","4","5","6","7","8","9","10","11","12","13","14","15","16","17","18","19","20","21","22","23","24","25","26","27","28","29","30"];

#[allow(clippy::too_many_arguments)]
const fn item(
    key: &'static str,
    page: &'static str,
    group: &'static str,
    label: &'static str,
    about: &'static str,
    choices: &'static [&'static str],
    when: &'static str,
    env: Option<&'static str>,
) -> F10SchemaItem {
    F10SchemaItem {
        key, page, group, label, about, choices, when,
        when_note: None, env, key_lever: false, recommended: None, perf_hint: None,
    }
}

#[allow(clippy::too_many_arguments)]
const fn lever(
    key: &'static str,
    page: &'static str,
    group: &'static str,
    label: &'static str,
    about: &'static str,
    choices: &'static [&'static str],
    when: &'static str,
    when_note: Option<&'static str>,
    env: Option<&'static str>,
    recommended: Option<&'static str>,
    perf_hint: Option<&'static str>,
) -> F10SchemaItem {
    F10SchemaItem {
        key, page, group, label, about, choices, when, when_note, env,
        key_lever: true, recommended, perf_hint,
    }
}

pub const F10_SCHEMA: &[F10SchemaItem] = &[
    // 4 Engine, Audio & Runtime Levers
    lever("console", "launcher_env", "key", "Console Profile", "Target console asset and memory budget profile chosen at startup.", &["series-s", "series-x"], "start", Some("Requires restart to switch console asset pool."), Some("LARP_CONSOLE"), Some("series-s"), Some("-2.2 GB VRAM & smoother streaming on 8-12 GB GPUs.")),
    lever("stream_budget", "launcher_env", "textures", "Stream Budget (MiB)", "Memory ceiling for world asset streaming (2048-4096 MiB recommended).", &["2048", "2500", "3072", "4096", "4608", "6144"], "start", Some("Safe floor is 2048 MiB on 16 GB RAM."), Some("LARP_STREAM_BUDGET_MB"), Some("2048"), Some("Bounds streaming VRAM and prevents commit spikes on 16 GB RAM.")),
    lever("LARP_SUBRENDER_WORKERS", "launcher_env", "key", "Subrender Workers", "Command-list recording worker threads (3 to 8; 5 keeps side-by-side compute active).", &["3", "4", "5", "6", "7", "8"], "start", Some("Applied at startup."), Some("LARP_SUBRENDER_WORKERS"), Some("5"), Some("Valid range is 3-8; 5 threads keeps the title's async compute active.")),
    lever("LARP_DSP_CONVOLVE", "launcher_env", "key", "Audio Reverb DSP", "Audio convolution reverb mode (dry recommended to reduce CPU overhead).", &["dry", "on", "off"], "start", Some("Applied at startup."), Some("LARP_DSP_CONVOLVE"), Some("dry"), Some("Saves CPU FFT convolution (+1-2.8 FPS) with full stem loudness.")),
    item("LARP_HOLD_FPS", "launcher_env", "world", "Hold 30 FPS (Experimental)", "Draws detailed objects less far away while the game runs under 30 FPS, and brings your own distance back when there is time to spare (default OFF).", &["0","1"], "start", Some("LARP_HOLD_FPS")),
    item("LARP_STREAM_POOL_RAISE", "launcher_env", "textures", "Larger Texture Pool (Experimental)", "Keeps more textures loaded than the console does. For cards of 16 GB or more in a PC with 24 GB of RAM or more, with the Series X profile and Stream Budget on Auto. Uses more memory (default OFF).", &["0","1"], "start", Some("LARP_STREAM_POOL_RAISE")),
    item("perf_overlay", "launcher_env", "display", "Performance Overlay at Start (F3)", "Selects the F3 native frosted-glass performance overlay tier (0, bar, 2, 3).", &["0","bar","1","2","3"], "now", Some("LARP_PERF_OVERLAY")),
    item("perf_overlay_compact", "launcher_env", "display", "Compact FPS-Only Overlay (F3)", "Shows only a small single-line FPS and frame-time bar when the F3 performance overlay is open (default OFF).", &["0","1"], "now", Some("LARP_PERF_OVERLAY_COMPACT")),
    item("interface_blur", "launcher_env", "display", "Interface Blur", "Dual-filter Kawase blur behind Standard HUD, Expert HUD, and Settings modal.", &["1","0"], "now", None),
    item("expert_layout", "launcher_env", "display", "Expert HUD Layout", "Places Tier 3 Diagnostic card Adjacent or Split.", &["adjacent","split"], "now", None),
    item("controller_overlay_shortcuts", "launcher_env", "display", "Controller Overlay Shortcuts", "Hold RB + D-Pad Up/Down/X for overlay, settings, and CSV logging.", &["1","0"], "now", None),
    item("dstorage_disk_cache", "launcher_env", "textures", "Disk Decompression Cache", "Fixed-8 GB one-time hot-hash DirectStorage SSD cache or Off (Zero SSD).", &["hot_hash","off"], "now", Some("LARP_DSTORAGE_HOT_HASH")),
    item("advisor", "launcher_env", "display", "In-Game Performance Advisor", "Shows short tips in-game when a setting or memory limit is holding frame rate back (default ON).", &["1","0"], "start", Some("LARP_NO_ADVISOR")),
    item("stretch", "launcher_env", "display", "Stretch Aspect Ratio", "Stretches the rendered picture to fill ultrawide or non-16:9 displays instead of letterboxing.", &["0","1"], "start", Some("LARP_STRETCH")),
    item("fg_backend", "launcher_env", "upscaling", "DLSS Frame Gen Backend", "Selects NGX or Streamline backend for NVIDIA frame generation (default Auto).", &["auto","ngx","streamline"], "start", Some("LARP_FG_BACKEND")),
    item("fsr_version", "launcher_env", "upscaling", "FSR Upscaler Version", "Selects AMD FSR 3.1 or FSR 4.0 upscaler when FSR is active (default Auto).", &["auto","3.1","4.0"], "start", Some("LARP_FSR_VERSION")),
    item("fsr_fg_version", "launcher_env", "upscaling", "FSR Frame Gen Version", "Selects AMD FSR 3.1 or FSR 4.0 frame generation when FSR FG is active (default Auto).", &["auto","3.1","4.0"], "start", Some("LARP_FSR_FG_VERSION")),
    item("card_budget", "launcher_env", "textures", "GPU VRAM Budget (MiB)", "Overrides the VRAM ceiling reported to the texture pager (leave Default unless troubleshooting).", &["4096","6144","8192","10240","12288"], "start", Some("LARP_CARD_BUDGET_MB")),
    item("ds_trigger_strength", "launcher_env", "key", "DualSense Trigger Strength", "Adaptive trigger resistance intensity on DualSense controllers.", &["strong","medium","weak","off"], "now", Some("LARP_DS_TRIGGER_STRENGTH")),
    item("haptics_gain", "launcher_env", "key", "DualSense Haptics Gain (dB)", "Boosts or lowers DualSense actuator haptic audio loudness (default +8 dB).", &["0","4","6","8","10","12","14"], "now", Some("LARP_HAPTICS_GAIN_DB")),

    // Display & Upscaling (22)
    item("language", "picture", "display", "Menu Language", "Display language for the menu, performance overlay and advisor.", &["en","de","fr","pl","tr","zh-CN","zh-TW","es","pt-BR"], "now", Some("LARP_LANGUAGE")),
    item("resolution", "picture", "display", "Resolution", "Output size the title renders at: window, back buffers and output-sized targets.", &["3840x2400","3840x2160","7680x2160","5120x2160","5120x1440","3840x1600","3440x1440","2880x1800","2560x1600","2560x1080","2560x1440","1920x1200","1920x1080","1664x936","1280x720"], "start", Some("LARP_RESOLUTION")),
    lever("frame_rate", "picture", "display", "Frame-Rate Cap", "Frames a second the title aims for and minimum game clock step.", &["30","40","60","90","120","144","1000"], "now", None, Some("LARP_FRAME_RATE"), Some("30"), Some("30-60 FPS cap stabilizes frame pacing on mid-range GPUs.")),
    lever("upscaler", "picture", "upscaling", "Upscaler", "Upscaling backend: NVIDIA DLSS, AMD FSR, DittoSR, Intel XeSS, or title's own (off).", &["off","dlss","fsr","dittosr","xess"], "reset", Some("Applies on launch / renderer reset."), Some("LARP_UPSCALER"), Some("dlss"), Some("DLSS Preset K removes water/edge shimmer on NVIDIA GPUs.")),
    lever("upscaler_mode", "picture", "upscaling", "Upscaler Mode", "Internal render scale while DLSS, FSR, DittoSR or XeSS upscales.", &["native","ultra quality","quality","balanced","performance","ultra performance"], "reset", Some("Applies on launch / renderer reset."), Some("LARP_UPSCALER_SCALE"), Some("performance"), Some("Performance (~50% render scale) saves ~30-35% GPU fragment time.")),
    item("ray_denoiser", "picture", "upscaling", "Ray Denoiser", "Unified ray denoiser backend (Off, Raw, Beer RR / DLSS-RR, embedded NRD ReBLUR, embedded AMD FidelityFX 1.3). Only Beer RR requires RT ON + DLSS + nvngx_dlssd.dll.", &["off","raw","beer_rr","nrd_reblur","ffx"], "now", Some("LARP_RAY_DENOISER")),
    item("rr_preset", "picture", "upscaling", "DLSS-RR Preset", "NVIDIA DLSS Ray Reconstruction preset (Auto, D, E, F). Recreates NGX RR feature live.", &["auto","d","e","f"], "reset", Some("LARP_RR_PRESET")),
    item("beer_rr_scope", "picture", "upscaling", "Beer RR Scope", "Scope for Beer RR (DLSS-RR) denoising. Reflections Only avoids static-surface GI flicker.", &["reflections","reflections_gi","full"], "now", Some("LARP_BEER_RR_SCOPE")),
    item("denoise_skip_title", "picture", "upscaling", "Skip Title Denoiser", "Bypasses redundant title spatial filters when an external denoiser is active. Auto keeps TemporalResolve2 active for camera matrices.", &["spatial","off","aggressive"], "now", Some("LARP_DENOISE_SKIP_TITLE")),
    item("dlss_rr", "picture", "upscaling", "DLSS Ray Reconstruction (Legacy)", "Legacy alias mapped to Ray Denoiser = Beer RR when Ray Denoiser is unset.", SW, "now", Some("LARP_DLSS_RR")),
    item("upscaler_sharpening", "picture", "upscaling", "Upscaler Sharpening", "Sharpening of the upscaled picture (FSR or NVIDIA Image Scaling).", &["off","0.1","0.2","0.3","0.4","0.5","0.6","0.7","0.8","0.9","1"], "now", Some("LARP_SHARPENING")),
    item("exposure", "picture", "lighting", "Exposure (EV)", "Live brightness offset in EV for the finished picture (-2.0 to +2.0 EV).", &["-2.0","-1.5","-1.0","-0.75","-0.5","-0.25","0.0","+0.25","+0.5","+0.75","+1.0","+1.5","+2.0"], "now", Some("LARP_EXPOSURE")),
    item("frame_generation", "picture", "upscaling", "Frame Generation", "Generated frames inserted between title frames (2x to 4x).", &["off","2x","3x","4x"], "now", Some("LARP_FRAME_GENERATION")),
    item("frame_generator", "picture", "upscaling", "Frame Generator", "Backend generating intermediate frames: DLSS, FSR, MVFG, DittoSR, or Intel XeSS.", &["dlss","fsr","mvfg","ditto","xess"], "now", Some("LARP_FRAME_GENERATOR")),
    item("reflex", "picture", "upscaling", "NVIDIA Reflex", "Low-latency pacing mode for NVIDIA GPUs.", &["off","on","boost"], "now", Some("LARP_REFLEX")),
    item("reflex_with_xefg", "launcher_env", "upscaling", "Force Reflex With XeSS FG", "Override automatic Reflex pause while Intel XeLL paces XeSS FG (default OFF).", &["0","1"], "start", Some("LARP_REFLEX_WITH_XEFG")),
    item("frame_warp", "picture", "upscaling", "Reflex 2 Frame Warp (Experimental)", "Experimental. Warps the 3D view to your aim. RTX, nvngx_latewarp.dll and an upscaler. Off by default.", SW, "now", Some("LARP_FRAME_WARP")),
    item("frame_warp_reach", "picture", "upscaling", "Frame Warp Reach", "Max degrees Frame Warp may turn a frame (default 1.9°).", &["1.0","1.5","1.9","2.5","3.0","4.0"], "now", Some("LARP_FRAME_WARP_MAX_DEG")),
    item("nvapi_cvv", "picture", "shadows_rt", "NVAPI CPU-Visible VRAM", "Opt-in NVAPI CPU-visible VRAM for Resizable BAR NVIDIA GPUs when D3D12 GPU_UPLOAD is unavailable.", SW, "start", Some("LARP_CVV")),
    item("scaling_mode", "picture", "upscaling", "Render Scale (Title)", "The title's own render size ratio when DLSS/FSR is off.", &["1/1","1/2","2/3","3/4","4/5","5/6","7/8","9/10","11/12","14/15","29/30"], "reset", None),
    item("taa", "picture", "upscaling", "Temporal Anti-Aliasing", "The title's TAA2 pass (0 off, above 0 on).", &["0","1","2"], "reset", None),
    item("gamma", "picture", "display", "Gamma", "Output gamma curve step (15 = 2.4 gamma).", GAMMA_C, "now", None),
    item("sync_interval", "picture", "display", "Sync Interval", "Display refreshes per frame when frame-rate cap is 0.", &["0","1","2","3","4"], "reset", None),
    item("desired_fps", "untested", "display", "Desired Frame Rate", "Secondary frame rate kept beside the cap.", &["30","40","60"], "now", None),
    item("graphics_quality_preset", "untested", "display", "Graphics Quality Preset", "Title's internal graphics preset index.", N03, "now", None),
    item("vrs_enabled", "untested", "display", "Variable-Rate Shading", "Hardware variable-rate shading.", SW, "now", None),
    item("map_msaa", "untested", "display", "Map Multisampling", "Multisample anti-aliasing on the world map.", SW, "now", None),

    // Camera, FOV & World (15)
    item("first_person", "picture", "camera", "First-Person View", "Camera from the character's eyes on foot and driving (also F7).", SW, "now", Some("LARP_FIRST_PERSON")),
    item("fov_third_on_foot", "picture", "camera", "FOV: Third Person (On Foot)", "Horizontal FOV at 16:9 behind the character on foot.", FOV_C, "now", None),
    item("fov_third_vehicle", "picture", "camera", "FOV: Third Person (Vehicle)", "Horizontal FOV at 16:9 behind a vehicle.", FOV_C, "now", None),
    item("fov_first_on_foot", "picture", "camera", "FOV: First Person (On Foot)", "Horizontal FOV at 16:9 in first-person on foot.", FOV_C, "now", None),
    item("fov_first_vehicle", "picture", "camera", "FOV: First Person (Vehicle)", "Horizontal FOV at 16:9 in first-person in a vehicle.", FOV_C, "now", None),
    item("draw_scale", "picture", "world", "Draw Distance", "Scales object/grass distances and raises small-object cull below 100% live.", DRAW, "now", Some("LARP_DRAW_SCALE")),
    item("crowd_density", "picture", "world", "Crowd Density", "Scales ambient and scenario pedestrian density live (0% to 150%).", DENS, "now", Some("LARP_CROWD_DENSITY")),
    item("traffic_density", "picture", "world", "Traffic Density", "Scales road and parked vehicle density live (0% to 150%).", DENS, "now", Some("LARP_TRAFFIC_DENSITY")),
    lever("lod_scale", "picture", "world", "Object Detail Distance (LOD)", "Lower values reduce the distance at which detailed world objects are drawn.", LOD_C, "now", None, Some("LARP_LOD_SCALE"), Some("0.5"), Some("Cuts draw calls ~30-35% (+3-4 FPS in heavy city driving).")),
    lever("small_cull_threshold", "untested", "world", "Small Object Cull Size", "Size under which small objects are not drawn.", &["0","0.5","1","2","4"], "now", None, None, Some("2"), Some("Culls tiny distant props to lower CPU draw submissions.")),
    item("imposter_quality", "untested", "world", "Imposter Quality", "Quality of flat stand-ins for distant world objects.", Q, "now", None),
    item("vehicle_lod_bias", "untested", "world", "Vehicle Detail Bias", "Detail bias of vehicles.", &["-1","-0.5","0","0.5","1"], "now", None),
    item("vehicle_hd_count", "untested", "world", "High-Detail Vehicles", "Vehicles rendered in high detail at once.", &["0","1","2","3","4","6","8"], "now", None),
    item("damage_models_enabled", "untested", "world", "Damage Models", "Damage models of vehicles and objects.", SW, "now", None),

    // Shadows & Ray Tracing (16)
    lever("rt_directional_shadows", "untested", "shadows_rt", "Ray-Traced Sun Shadows", "Ray-traced shadows from the sun.", Q, "now", None, None, Some("low"), Some("High BVH/GPU cost; keep low on 8-12 GB cards.")),
    lever("rt_local_shadows", "untested", "shadows_rt", "Ray-Traced Local Shadows", "Ray-traced shadows from local lights.", Q, "now", None, None, Some("low"), Some("Saves 2-4 ms GPU frame time in dense night scenes.")),
    item("rt_lod_light_shadows", "untested", "shadows_rt", "Ray-Traced Distant Lights", "Ray-traced shadows of distant lights.", SW, "now", None),
    item("rt_dynamic_shadows", "untested", "shadows_rt", "Ray-Traced Moving Shadows", "Ray-traced shadows of moving objects.", SW, "now", None),
    item("bvh_quality", "untested", "shadows_rt", "Ray-Tracing BVH Quality", "Quality of ray-tracing acceleration structures.", Q, "now", None),
    item("directional_shadow_quality", "untested", "shadows_rt", "Sun Shadow Quality", "Quality of directional sun shadows.", Q, "reset", None),
    item("local_shadow_quality", "untested", "shadows_rt", "Local Shadow Quality", "Quality of rasterized shadows from local lights.", Q, "reset", None),
    item("directional_screen_space_shadow_quality", "untested", "shadows_rt", "Sun Screen-Space Shadows", "Quality of sun screen-space shadows.", N03, "now", None),
    item("shadow_alpha_shadow_quality", "untested", "shadows_rt", "See-Through Shadow Quality", "Quality of shadows of see-through surfaces.", Q, "now", None),
    item("shadow_alpha_tinted_shadows", "untested", "shadows_rt", "Tinted See-Through Shadows", "Tinted shadows of see-through surfaces.", SW, "now", None),
    item("shadow_grass_shadows", "untested", "shadows_rt", "Grass Shadows", "Quality of grass shadows.", Q, "now", None),
    item("shadow_long_shadows", "untested", "shadows_rt", "Long Shadows", "Extended shadows at low sun angles.", SW, "now", None),
    item("shadow_particle_shadows", "untested", "shadows_rt", "Particle Shadows", "Shadows cast by particles.", SW, "now", None),
    item("shadow_soft_shadows", "untested", "shadows_rt", "Soft Shadows", "Soft shadow filtering quality.", Q, "reset", None),
    item("world_height_shadow_quality", "untested", "shadows_rt", "Height-Map Shadow Quality", "Quality of world height-map shadows.", N03, "now", None),
    item("async_compute_enabled", "untested", "shadows_rt", "Asynchronous Compute", "Lets the title schedule work on its async compute queue.", SW, "now", None),

    // Lighting, Reflections & Atmosphere (14)
    lever("global_illumination_quality", "untested", "lighting", "Global Illumination", "Quality of indirect global illumination.", Q, "reset", Some("Applies on launch / renderer reset - avoid toggling mid-world."), None, Some("low"), Some("Major GPU frame-time lever; requires renderer reset.")),
    lever("reflection_quality", "untested", "lighting", "Reflection Quality", "Quality of world reflections.", Q, "reset", Some("Applies on launch / renderer reset."), None, Some("low"), Some("Cuts SSR/probe pass cost in wet urban scenes.")),
    lever("volumetrics_quality", "untested", "lighting", "Volumetrics Quality", "Quality of volumetric effects (fog, light shafts).", Q, "now", None, None, Some("low"), Some("Reduces volumetric raymarch overhead ~8-12%.")),
    item("volumetrics_lighting_quality", "untested", "lighting", "Volumetric Lighting", "Quality of lighting evaluated inside volumetrics.", Q, "reset", None),
    item("volumetrics_raymarch_quality", "untested", "lighting", "Fog Detail", "Steps taken through fog and light shafts. The game itself uses Medium.", Q, "reset", None),
    item("volumetrics_raymarch_resolution_unclamped", "untested", "lighting", "Volumetric Full Resolution", "Ray marching of volumetric effects at unclamped resolution.", SW, "reset", None),
    item("ambient_lighting_quality", "untested", "lighting", "Ambient Lighting", "Quality of indirect ambient light. The game itself uses Medium.", Q, "reset", None),
    item("lighting_quality", "untested", "lighting", "Lighting Quality", "Quality of direct lighting.", Q, "now", None),
    item("particle_lighting_quality", "untested", "lighting", "Particle Lighting", "Quality of the light on smoke, dust and spray. The game itself uses Low.", Q, "reset", None),
    item("mirror_quality", "untested", "lighting", "Mirror Quality", "Quality of mirror reflections.", Q, "reset", None),
    item("ssro_sample_count", "untested", "lighting", "Screen-Space Samples", "Samples for screen-space reflection and occlusion.", &["1","2","4","8"], "now", None),
    item("subsurface_scatter_quality", "untested", "lighting", "Subsurface Scattering", "Quality of subsurface scattering on skin and foliage.", Q, "reset", None),
    item("alpha_transmission", "untested", "lighting", "Light Through Thin Surfaces", "Quality of light through leaves and cloth.", Q, "now", None),
    item("timecycle_quality", "untested", "lighting", "Time-of-Day Quality", "Quality of time-of-day atmospheric effects.", Q, "now", None),
    item("transfer_queues_enabled", "untested", "lighting", "Transfer Queues", "Lets the title use dedicated transfer queues.", SW, "now", None),

    // Textures & Streaming (23)
    lever("texture_detail", "picture", "textures", "Texture Detail", "Streamed textures one or two levels coarser than requested.", &["full","1 level down","2 levels down"], "now", None, Some("LARP_TEXTURE_DETAIL"), Some("full"), Some("One level down cuts ~75% nearest-mip VRAM & eases 16 GB RAM commit pressure.")),
    item("texture_quality", "untested", "textures", "Texture Quality", "Base texture quality tier.", Q, "now", None),
    item("texture_streaming_quality", "untested", "textures", "Texture Streaming Quality", "Quality of texture streaming.", Q, "now", None),
    item("max_tex_upgrades_per_frame", "untested", "textures", "Texture Upgrades / Frame", "Maximum texture upgrades per frame.", &["1","2","5","10","20","40"], "now", None),
    item("manual_mip_bias", "untested", "textures", "Texture Level Bias", "Manual mip bias (below 0 sharper, above 0 blurrier).", &["-2","-1","-0.5","0","0.5","1"], "now", None),
    item("decoration_resolution_shift", "untested", "textures", "Decoration Texture Shift", "Resolution of decoration textures as a power-of-two shift down.", N03, "reset", None),
    item("ped_max_texture_quality", "untested", "textures", "People Texture Limit", "Highest texture quality of people.", Q, "now", None),
    item("ped_prop_max_texture_quality", "untested", "textures", "People Props Texture Limit", "Highest texture quality of people's props.", Q, "now", None),
    item("vehicle_max_texture_quality", "untested", "textures", "Vehicle Texture Limit", "Highest texture quality of vehicles.", Q, "now", None),
    item("weapon_max_texture_quality", "untested", "textures", "Weapon Texture Limit", "Highest texture quality of weapons.", Q, "now", None),
    item("tex_lod_scale_global", "untested", "textures", "Texture Distance: All", "Texture detail distance scale across all textures.", LOD_C, "now", None),
    item("tex_lod_scale_mat_high", "untested", "textures", "Texture Distance: High Mat.", "Texture detail distance scale for high-detail materials.", &["0.0625","0.125","0.1875","0.25","0.375","0.5","1"], "now", None),
    item("tex_lod_scale_mat_med", "untested", "textures", "Texture Distance: Med Mat.", "Texture detail distance scale for medium-detail materials.", &["0.125","0.25","0.375","0.5","0.75","1","2"], "now", None),
    item("tex_lod_scale_mat_low", "untested", "textures", "Texture Distance: Low Mat.", "Texture detail distance scale for low-detail materials.", LOD_C, "now", None),
    item("tex_lod_scale_buildings", "untested", "textures", "Texture Distance: Buildings", "Texture detail distance scale for buildings.", LOD_C, "now", None),
    item("tex_lod_scale_objects", "untested", "textures", "Texture Distance: Objects", "Texture detail distance scale for objects.", LOD_C, "now", None),
    item("tex_lod_scale_hd", "untested", "textures", "Texture Distance: HD Models", "Texture detail distance scale for high-detail models.", LOD_C, "now", None),
    item("tex_lod_scale_orphan_hd", "untested", "textures", "Texture Distance: Lone HD", "Texture detail distance scale for unparented HD models.", LOD_C, "now", None),
    item("tex_lod_scale_lod", "untested", "textures", "Texture Distance: Distant", "Texture detail distance scale for distant models.", &["0.5","1","1.5","2","3","4","8"], "now", None),
    item("tex_lod_scale_slod1", "untested", "textures", "Texture Distance: Far 1", "Texture detail distance scale for far models, level 1.", &["1","2","3","4","6","8","16"], "now", None),
    item("tex_lod_scale_slod2", "untested", "textures", "Texture Distance: Far 2", "Texture detail distance scale for far models, level 2.", &["2","4","6","8","12","16","32"], "now", None),
    item("tex_lod_scale_slod3", "untested", "textures", "Texture Distance: Far 3", "Texture detail distance scale for far models, level 3.", &["4","8","12","16","24","32","64"], "now", None),
    item("tex_lod_scale_slod4", "untested", "textures", "Texture Distance: Far 4", "Texture detail distance scale for far models, level 4.", &["8","16","24","32","48","64","128"], "now", None),

    // Water, Foliage & Detail (24)
    lever("grass_lod", "untested", "world", "Grass Detail Distance", "Distance scale of grass detail.", LOD_C, "now", None, None, Some("0.5"), Some("0.5 halves foliage geometry outdoors.")),
    item("water_quality", "untested", "water_adv", "Water Quality", "Overall water quality.", Q, "now", None),
    item("water_lighting_quality", "untested", "water_adv", "Water Lighting Quality", "Quality of water lighting.", Q, "reset", None),
    item("water_reflection_res_x", "untested", "water_adv", "Water Reflection Width", "Width of water reflections.", &["256","512","1024","2048"], "now", None),
    item("water_reflection_res_y", "untested", "water_adv", "Water Reflection Height", "Height of water reflections.", &["128","256","512","1024"], "now", None),
    item("water_reflection_ssr", "untested", "water_adv", "Water Screen-Space Reflection", "Screen-space reflections on water.", SW, "now", None),
    item("water_simulation_quality", "untested", "water_adv", "Water Simulation Quality", "Fluid simulation quality of water.", Q, "reset", None),
    item("water_surface_wave_sim_quality", "untested", "water_adv", "Water Wave Simulation", "Surface wave simulation quality.", Q, "now", None),
    item("water_tessellation_quality", "untested", "water_adv", "Water Tessellation", "Tessellation quality of water.", Q, "now", None),
    item("tree_quality", "untested", "water_adv", "Tree Quality", "Quality of trees.", Q, "now", None),
    item("tree_tessellation_enabled", "untested", "water_adv", "Tree Tessellation", "Tessellation of trees.", SW, "now", None),
    item("particle_quality", "untested", "water_adv", "Particle Quality", "Quality of particles.", Q, "now", None),
    item("decal_quality", "untested", "water_adv", "Decal Quality", "Quality of decals.", Q, "now", None),
    item("deepsurface_quality", "untested", "water_adv", "Deep Surface Quality", "Quality of deformable surfaces (mud, sand, snow).", Q, "reset", None),
    item("tessellation", "untested", "water_adv", "Tessellation", "Hardware tessellation level.", Q, "now", None),
    item("pom_quality", "untested", "water_adv", "Parallax Occlusion", "Quality of parallax occlusion mapping.", Q, "now", None),
    item("fur_display_quality", "untested", "water_adv", "Fur Display Quality", "Quality of fur rendering.", Q, "now", None),
    item("hair_gpu_memory_budget", "untested", "water_adv", "Hair Memory Budget", "VRAM budget allocated for hair.", Q, "now", None),
    item("hair_simulation_quality", "untested", "water_adv", "Hair Simulation Quality", "Physics simulation quality of hair.", Q, "now", None),
    item("motion_blur", "picture", "water_adv", "Motion Blur", "The title's motion blur.", SW, "reset", None),
    item("motion_blur_limit", "picture", "water_adv", "Motion Blur Limit", "Longest motion blur length (default 16).", &["4","8","12","16","24","32"], "now", None),
    item("motion_blur_scale", "picture", "water_adv", "Motion Blur Scale", "Strength multiplier on motion blur (default 1).", &["0.25","0.5","0.75","1","1.5","2"], "now", None),
    item("lens_flares_screen_res_div_exponent", "untested", "water_adv", "Lens Flare Resolution Shift", "Lens flare buffer resolution power-of-two shift.", N04, "now", None),
    item("sharpen_intensity", "untested", "water_adv", "Sharpening Strength (Adv.)", "Secondary sharpening strength in advanced block.", &["0","0.25","0.5","0.75","1","1.25","1.5","2"], "now", None),
];

#[tauri::command]
pub fn get_f10_schema() -> &'static [F10SchemaItem] {
    F10_SCHEMA
}

#[tauri::command]
pub fn load_f10_all() -> Result<BTreeMap<String, String>, String> {
    crate::settings_store::with_settings(|cfg| {
        let dir = title_at(&crate::config::effective_saves_dir(&cfg));
        let mut merged = cfg.f10_overrides;
        if let Some(dir) = dir {
            for (k, v) in parse_ini_map(&dir.join("settings.ini")) {
                if !v.is_empty() {
                    merged.entry(k).or_insert(v);
                }
            }
        }
        // Legacy profiles may only have graphics fields. Display their
        // effective values until the user explicitly edits the matching row.
        let g = cfg.graphics;
        for (key, value) in [
            ("LARP_SUBRENDER_WORKERS", g.recording_workers),
            ("LARP_DSP_CONVOLVE", g.reverb),
            ("lod_scale", g.lod_scale),
            ("texture_detail", g.texture_detail),
            ("frame_generation", if g.fg_enabled { g.fg_mode } else { "off".into() }),
            ("stream_budget", if g.stream_budget_mb == 0 { "auto".into() } else { g.stream_budget_mb.to_string() }),
        ] {
            merged.entry(key.into()).or_insert(value);
        }
        Ok(merged)
    })
}

pub fn is_settings_ini_key(key: &str) -> bool {
    let low = key.trim().to_ascii_lowercase();
    F10_SCHEMA.iter().any(|it| it.page != "launcher_env" && it.key == low)
}

pub fn sanitize_ini_value(key: &str, raw: &str) -> Option<String> {
    let low_key = key.trim().to_ascii_lowercase();
    let item = F10_SCHEMA
        .iter()
        .find(|it| it.page != "launcher_env" && it.key == low_key)?;
    let trimmed = raw.trim();
    if is_default(trimmed) {
        return None;
    }
    let low_val = trimmed.to_ascii_lowercase();

    // Normalize on/off switch keys (never write true/false/1/0 to settings.ini).
    if item.choices == SW {
        return match low_val.as_str() {
            "true" | "1" | "on" | "yes" => Some("on".to_owned()),
            "false" | "0" | "off" | "no" => Some("off".to_owned()),
            _ => None,
        };
    }

    let mapped: &str = match item.key {
        "language" => match low_val.as_str() {
            "en-us" | "en_us" => "en",
            _ => trimmed,
        },
        "upscaler" => match low_val.as_str() {
            "fsr3" => "fsr",
            _ => trimmed,
        },
        "upscaler_mode" => match low_val.as_str() {
            "dlaa" => "native",
            _ => trimmed,
        },
        "upscaler_sharpening" => match low_val.as_str() {
            "0.25" => "0.2",
            _ => trimmed,
        },
        "texture_detail" => match low_val.as_str() {
            "medium" => "1 level down",
            "low" => "2 levels down",
            "high" | "ultra" => "full",
            _ => trimmed,
        },
        "texture_quality" => match low_val.as_str() {
            "16x" => "ultra",
            "8x" => "high",
            "4x" => "medium",
            "2x" => "low",
            _ => trimmed,
        },
        "grass_lod" | "lod_scale" => match low_val.as_str() {
            "low" => "0.5",
            "medium" => "1",
            "high" => "1.5",
            "ultra" => "2",
            "0.8" => "0.75",
            "0.9" | "1.15" | "1.0" => "1",
            _ => trimmed,
        },
        "small_cull_threshold" => match low_val.as_str() {
            "3" | "3.0" => "2",
            _ => trimmed,
        },
        "rt_local_shadows" | "alpha_transmission" => match low_val.as_str() {
            "false" | "off" | "0" => "low",
            "true" | "on" | "1" => "medium",
            _ => trimmed,
        },
        "ssro_sample_count" => match low_val.as_str() {
            "low" => "1",
            "medium" => "2",
            "high" => "4",
            "ultra" => "8",
            _ => trimmed,
        },
        "max_tex_upgrades_per_frame" => match low_val.as_str() {
            "12" => "10",
            "16" => "20",
            _ => trimmed,
        },
        "gamma" => match low_val.as_str() {
            "2.2" | "2.4" => "15",
            _ => trimmed,
        },
        "graphics_quality_preset" => match low_val.as_str() {
            "low" => "0",
            "balanced" | "medium" => "1",
            "high" => "2",
            "ultra" => "3",
            _ => trimmed,
        },
        "motion_blur_scale" => match low_val.as_str() {
            "0" | "0.0" => "0.25",
            _ => trimmed,
        },
        "scaling_mode" => match low_val.as_str() {
            "aspect" => "1/1",
            _ => trimmed,
        },
        "sharpen_intensity" => match low_val.as_str() {
            "0.15" => "0",
            _ => trimmed,
        },
        "sync_interval" => trimmed,
        "taa" => match low_val.as_str() {
            "low" | "off" => "0",
            "medium" => "1",
            "high" => "2",
            _ => trimmed,
        },
        "vehicle_lod_bias" => match low_val.as_str() {
            "0.25" => "0",
            _ => trimmed,
        },
        "draw_scale" | "crowd_density" | "traffic_density" => {
            if let Some(exact) = item.choices.iter().find(|c| c.eq_ignore_ascii_case(trimmed)) {
                return Some((*exact).to_owned());
            }
            if let Ok(num) = trimmed.trim_end_matches('%').parse::<f64>() {
                let pct = if trimmed.ends_with('%') { num } else { num * 100.0 };
                let best = item
                    .choices
                    .iter()
                    .filter_map(|c| c.trim_end_matches('%').parse::<f64>().ok().map(|v| (c, (v - pct).abs())))
                    .min_by(|a, b| a.1.total_cmp(&b.1));
                if let Some((choice, _)) = best {
                    return Some((*choice).to_owned());
                }
            }
            return None;
        }
        _ => trimmed,
    };

    item.choices
        .iter()
        .find(|c| c.eq_ignore_ascii_case(mapped))
        .map(|c| (*c).to_owned())
}

#[tauri::command]
pub fn save_f10_all(values: BTreeMap<String, String>, base: crate::config::LauncherSettings,
    settings: crate::config::LauncherSettings) -> Result<crate::config::LauncherSettings, String> {
    crate::settings_store::save(base, settings, Some(values))
}

pub(crate) fn apply_overrides(cfg: &mut crate::config::LauncherSettings, values: BTreeMap<String, String>) {
    let valid: BTreeMap<String, String> = values
        .into_iter()
        .filter_map(|(k, v)| {
            let item = F10_SCHEMA.iter().find(|it| it.key == k)?;
            if item.page == "launcher_env" {
                let value = match (k.as_str(), v.as_str()) {
                    ("reflex_with_xefg" | "LARP_HOLD_FPS" | "LARP_STREAM_POOL_RAISE" | "perf_overlay" | "perf_overlay_compact" | "advisor" | "stretch", "on") => "1",
                    ("reflex_with_xefg" | "LARP_HOLD_FPS" | "LARP_STREAM_POOL_RAISE" | "perf_overlay" | "perf_overlay_compact" | "advisor" | "stretch", "off") => "0",
                    ("stream_budget" | "card_budget", "auto") => "default",
                    _ => v.trim(),
                };
                (is_default(value) || item.choices.contains(&value)).then(|| (k, value.to_owned()))
            } else if is_default(&v) {
                Some((k, "default".to_owned()))
            } else {
                sanitize_ini_value(&k, &v).map(|clean| (k, clean))
            }
        })
        .collect();

    // Use the same conversion as exit synchronization. Otherwise a stale
    // graphics value can override the INI through the next launch environment.
    apply_changes(&mut cfg.graphics, &valid);
    if let Some(v) = valid.get("LARP_SUBRENDER_WORKERS") {
        cfg.graphics.recording_workers.clone_from(v);
    }
    if let Some(v) = valid.get("LARP_DSP_CONVOLVE") {
        cfg.graphics.reverb.clone_from(v);
    }
    cfg.f10_overrides.extend(valid);
}

pub(crate) fn flush_at(dir: &std::path::Path, values: &BTreeMap<String, String>) -> Result<(), String> {
    let sanitized: Vec<(&str, String)> = values
        .iter()
        .filter(|(k, _)| is_settings_ini_key(k))
        .filter_map(|(k, v)| {
            if is_default(v) {
                Some((k.as_str(), "default".to_owned()))
            } else {
                sanitize_ini_value(k, v).map(|clean| (k.as_str(), clean))
            }
        })
        .collect();
    let pairs: Vec<(&str, &str)> = sanitized.iter().map(|(k, v)| (*k, v.as_str())).collect();
    write_ini_updates_inner(&dir.join("settings.ini"), &pairs, Some("[picture]"), true)
}

#[cfg(test)]
mod tests_catalog {
    use super::*;

    #[test]
    fn launcher_only_and_graphics_choices_stay_in_sync() {
        let mut cfg = crate::config::LauncherSettings::default();
        let rows = |workers: &str, reverb: &str, budget: &str| BTreeMap::from([
            ("LARP_SUBRENDER_WORKERS".into(), workers.into()),
            ("LARP_DSP_CONVOLVE".into(), reverb.into()),
            ("stream_budget".into(), budget.into()),
            ("reflex_with_xefg".into(), "on".into()),
            ("lod_scale".into(), "1.5".into()),
        ]);
        apply_overrides(&mut cfg, rows("8", "dry", "4608"));
        assert_eq!(cfg.graphics.recording_workers, "8");
        assert_eq!(cfg.graphics.reverb, "dry");
        assert_eq!(cfg.graphics.stream_budget_mb, 4608);
        assert_eq!(cfg.graphics.lod_scale, "1.5");
        assert_eq!(cfg.f10_overrides["reflex_with_xefg"], "1");
        apply_overrides(&mut cfg, rows("default", "default", "auto"));
        assert_eq!(cfg.graphics.recording_workers, "default");
        assert_eq!(cfg.graphics.reverb, "default");
        assert_eq!(cfg.graphics.stream_budget_mb, 0);
    }

    #[test]
    fn f10_schema_has_unique_entries() {
        let mut keys = std::collections::BTreeSet::new();
        for item in F10_SCHEMA {
            assert!(keys.insert(item.key), "duplicate F10 key: {}", item.key);
        }
        assert_eq!(F10_SCHEMA.len(), 139);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn changes(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
    }

    #[test]
    fn persistence_repeated_defaults_remove_duplicate_keys_and_preserve_future_options() {
        let dir = std::env::temp_dir().join(format!("f10-defaults-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.ini");
        fs::write(&path, "frame_generation = 4x\nFRAME_GENERATION = 2x\nfuture_option = keep\n").unwrap();
        let overrides = changes(&[("frame_generation", "default")]);
        for _ in 0..2 { flush_at(&dir, &overrides).unwrap(); }
        assert_eq!(fs::read_to_string(&path).unwrap(), "future_option = keep\n");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn default_drops_the_line_from_settings_ini() {
        let dir = std::env::temp_dir().join(format!("dl-ini-default-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let ini = dir.join("settings.ini");
        fs::write(&ini, "[picture]\nstream_budget = 4096\nlod_scale = 0.5\n").unwrap();
        write_ini_updates(&ini, &[("stream_budget", "default"), ("grass_lod", "default"), ("lod_scale", "1")], None).unwrap();
        let text = fs::read_to_string(&ini).unwrap();
        let _ = fs::remove_dir_all(&dir);
        assert!(!text.contains("stream_budget"), "{text}");
        assert!(!text.contains("grass_lod"), "{text}");
        assert!(text.contains("lod_scale = 1"), "{text}");
    }

    #[test]
    fn default_means_title_value() {
        assert!(is_default("default"));
        assert!(is_default(" Default "));
        assert!(is_default(""));
        assert!(!is_default("2048"));
    }

    #[test]
    fn world_sliders_round_trip_through_settings_ini() {
        let dir = std::env::temp_dir().join(format!("f10sync-world-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.ini");
        fs::write(&path, "[picture]\nexposure = +0.5\ndraw_scale = 100%\n").unwrap();
        write_ini_updates(&path, &[("draw_scale", "70%"), ("crowd_density", "50%"), ("traffic_density", "default")], Some("[picture]"))
            .unwrap();
        let map = parse_ini_map(&path);
        assert_eq!(get_or(&map, "draw_scale", "default"), "70%");
        assert_eq!(get_or(&map, "crowd_density", "default"), "50%");
        assert_eq!(get_or(&map, "traffic_density", "default"), "default");
        assert_eq!(get_or(&map, "exposure", "default"), "+0.5", "other rows kept");
        let raw = fs::read_to_string(&path).unwrap();
        assert_eq!(raw.matches("draw_scale").count(), 1, "updated in place, not appended twice");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn exit_changes_survive_relaunch_and_default_reset() {
        let mut cfg = crate::config::LauncherSettings {
            f10_overrides: changes(&[("frame_generation", "2x"), ("upscaler", "dlss"), ("lod_scale", "0.5")]),
            ..Default::default()
        };
        reconcile(&mut cfg, &changes(&[("frame_generation", "4x"), ("upscaler", "fsr"), ("dlss_rr", "off")]));
        let mut cfg: crate::config::LauncherSettings = serde_json::from_str(&serde_json::to_string(&cfg).unwrap()).unwrap();
        assert_eq!(cfg.graphics.fg_mode, "4x");
        assert!(cfg.graphics.fg_enabled);
        assert_eq!(cfg.f10_overrides["frame_generation"], "4x");
        assert_eq!(cfg.f10_overrides["upscaler"], "fsr");
        assert_eq!(cfg.graphics.upscaler, "fsr-performance");
        for mode in ["off", "default"] {
            reconcile(&mut cfg, &changes(&[("frame_generation", mode)]));
            assert!(!cfg.graphics.fg_enabled);
            assert_eq!(cfg.f10_overrides["frame_generation"], mode);
        }
        reconcile(&mut cfg, &changes(&[("frame_generation", "invalid")]));
        assert_eq!(cfg.f10_overrides["frame_generation"], "default");
        assert_eq!(cfg.f10_overrides["lod_scale"], "0.5");
    }

    #[test]
    fn maps_known_f10_keys_and_skips_the_rest() {
        let mut g = GraphicsConfig::default();
        let out = apply_changes(
            &mut g,
            &changes(&[
                ("frame_rate", "144"),
                ("frame_generation", "2x"),
                ("resolution", "2560x1440"),
                ("texture_detail", "full"),
                ("lod_scale", "1"),
                ("display_mode", "windowed"),
                ("hdr", "1"),
                ("console", "series-x"),
                ("controls", "pad"),
                ("stream_budget", "3000"),
                ("sensitivity", "1.25"),
            ]),
        );
        assert_eq!(g.frame_cap, "144");
        assert!(g.fg_enabled);
        assert_eq!(g.fg_mode, "2x");
        assert_eq!(g.resolution, "1440p");
        assert_eq!(g.texture_detail, "full");
        assert_eq!(g.lod_scale, "default");
        assert_eq!(g.window_mode, "windowed");
        assert!(g.hdr_output);
        assert_eq!(g.console_profile, "series-x");
        assert_eq!(g.control_mode, "gamepad");
        assert_eq!(g.stream_budget_mb, 2048, "3000 MB has no launcher option");
        assert_eq!(out.applied.len(), 9);
        assert!(out.skipped.iter().any(|s| s.starts_with("stream_budget")));
        assert!(out.skipped.iter().any(|s| s.starts_with("sensitivity")));
    }

    #[test]
    fn upscaler_family_and_mode_combine_into_one_launcher_value() {
        let mut g = GraphicsConfig::default();
        assert_eq!(g.upscaler, "performance");
        apply_changes(&mut g, &changes(&[("upscaler_mode", "quality")]));
        assert_eq!(g.upscaler, "quality");
        apply_changes(&mut g, &changes(&[("upscaler", "fsr")]));
        assert_eq!(g.upscaler, "fsr-quality");
        apply_changes(&mut g, &changes(&[("upscaler", "dlss"), ("upscaler_mode", "native")]));
        assert_eq!(g.upscaler, "dlaa");
        apply_changes(&mut g, &changes(&[("upscaler", "off")]));
        assert_eq!(g.upscaler, "off");
        let out = apply_changes(&mut g, &changes(&[("upscaler", "fsr"), ("upscaler_mode", "native")]));
        assert_eq!(g.upscaler, "off", "FSR native has no launcher option");
        assert_eq!(out.skipped.len(), 1);
    }

    #[test]
    fn frame_cap_default_and_uncapped_map_back() {
        let mut g = GraphicsConfig::default();
        apply_changes(&mut g, &changes(&[("frame_rate", "1000")]));
        assert_eq!(g.frame_cap, "1000");
        apply_changes(&mut g, &changes(&[("frame_rate", "default"), ("frame_generation", "off")]));
        assert_eq!(g.frame_cap, "0");
        assert!(!g.fg_enabled);
    }

    #[test]
    fn settings_ini_sanitization_and_unknown_key_stripping() {
        for item in F10_SCHEMA {
            if item.page == "launcher_env" {
                assert!(!is_settings_ini_key(item.key), "{} must not write to settings.ini", item.key);
                continue;
            }
            assert!(is_settings_ini_key(item.key));
            for choice in item.choices {
                let clean = sanitize_ini_value(item.key, choice)
                    .unwrap_or_else(|| panic!("{} choice '{}' rejected", item.key, choice));
                assert_ne!(clean, "true");
                assert_ne!(clean, "false");
            }
        }
        assert_eq!(sanitize_ini_value("rt_dynamic_shadows", "false").as_deref(), Some("off"));
        assert_eq!(sanitize_ini_value("frame_warp", "true").as_deref(), Some("on"));
        assert_eq!(sanitize_ini_value("language", "en-US").as_deref(), Some("en"));
        assert_eq!(sanitize_ini_value("upscaler_sharpening", "0.25").as_deref(), Some("0.2"));
        assert_eq!(sanitize_ini_value("texture_detail", "medium").as_deref(), Some("1 level down"));
        assert_eq!(sanitize_ini_value("texture_quality", "16x").as_deref(), Some("ultra"));
        assert_eq!(sanitize_ini_value("grass_lod", "low").as_deref(), Some("0.5"));
        assert_eq!(sanitize_ini_value("lod_scale", "0.8").as_deref(), Some("0.75"));
        assert_eq!(sanitize_ini_value("small_cull_threshold", "3.0").as_deref(), Some("2"));
        assert_eq!(sanitize_ini_value("rt_local_shadows", "false").as_deref(), Some("low"));
        assert_eq!(sanitize_ini_value("ssro_sample_count", "low").as_deref(), Some("1"));
        assert_eq!(sanitize_ini_value("max_tex_upgrades_per_frame", "12").as_deref(), Some("10"));
        assert_eq!(sanitize_ini_value("gamma", "2.2").as_deref(), Some("15"));
        assert_eq!(sanitize_ini_value("graphics_quality_preset", "low").as_deref(), Some("0"));
        assert_eq!(sanitize_ini_value("motion_blur_scale", "0.0").as_deref(), Some("0.25"));
        assert_eq!(sanitize_ini_value("scaling_mode", "aspect").as_deref(), Some("1/1"));
        assert_eq!(sanitize_ini_value("sharpen_intensity", "0.15").as_deref(), Some("0"));
        assert_eq!(sanitize_ini_value("sync_interval", "0").as_deref(), Some("0"));
        assert_eq!(sanitize_ini_value("taa", "medium").as_deref(), Some("1"));
        assert_eq!(sanitize_ini_value("vehicle_lod_bias", "0.25").as_deref(), Some("0"));
        assert_eq!(sanitize_ini_value("hdr", "on"), None);
        assert_eq!(sanitize_ini_value("alpha_shadows", "off"), None);

        let dir = std::env::temp_dir().join(format!("dl-f10-clean-{}", std::process::id()));
        let ini = dir.join("settings.ini");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            &ini,
            "[picture]\nlanguage = en-US\nrt_dynamic_shadows = false\nhdr = on\nalpha_shadows = off\n",
        )
        .unwrap();
        write_ini_updates_inner(&ini, &[("first_person", "true")], Some("[picture]"), true).unwrap();
        let saved = std::fs::read_to_string(&ini).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(saved.contains("language = en\n"));
        assert!(saved.contains("rt_dynamic_shadows = off\n"));
        assert!(saved.contains("first_person = on\n"));
        assert!(!saved.contains("hdr ="));
        assert!(!saved.contains("alpha_shadows"));
    }
}
