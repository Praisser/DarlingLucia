//! Two-way Launcher <-> in-game F1/F10 settings sync (`LARP_LAUNCHER_SYNC=1`).
//!
//! The runtime writes only the keys edited in F10 during a session to
//! `f10-sync.json` (`LARP_F10_SYNC_PATH`) via atomic `.tmp` + rename. After the
//! session ends the launcher reads that delta, maps each key it knows back into
//! its own [`GraphicsConfig`], and leaves the rest alone.

use crate::config::{data_root, GraphicsConfig};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

/// The delta file the runtime writes for this launcher.
pub fn sync_path() -> PathBuf {
    data_root().join("data").join("f10-sync.json")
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
pub fn clear() {
    let _ = fs::remove_file(sync_path());
}

/// Reads this session's delta, if the runtime wrote one.
pub fn read_changes() -> Option<BTreeMap<String, String>> {
    let raw = fs::read_to_string(sync_path()).ok()?;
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

/// The launcher's combined upscaler value for a runtime family (`dlss`/`fsr`)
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
        _ => return None,
    })
}

fn upscaler_mode_of(launcher_value: &str) -> &'static str {
    match launcher_value {
        "dlaa" => "native",
        "ultra-quality" => "ultra quality",
        "balanced" | "fsr-balanced" => "balanced",
        "performance" | "fsr-performance" => "performance",
        "ultra-performance" => "ultra performance",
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
                "0.75" | "0.5" | "0.25" => Some(v),
                _ => None,
            }
            .map(|l| g.lod_scale = l.into()),
            "display_mode" => matches!(v, "windowed" | "borderless").then(|| g.window_mode = v.into()),
            "hdr" => on_off(v).map(|on| g.hdr_output = on),
            "console" => matches!(v, "series-s" | "series-x").then(|| g.console_profile = v.into()),
            "controls" => match v {
                "auto" | "mnk" => Some(v),
                "pad" => Some("gamepad"),
                _ => None,
            }
            .map(|c| g.control_mode = c.into()),
            "stream_budget" => match v {
                "" | "default" => Some(0),
                _ => v.parse::<u32>().ok().filter(|mb| [2048, 2500, 3072, 4096, 6144].contains(mb)),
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
    let base = data_root().join("data");
    let mut fallback: Option<PathBuf> = None;
    if let Ok(rd) = fs::read_dir(&base) {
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

fn write_ini_updates(path: &std::path::Path, updates: &[(&str, &str)], default_header: Option<&str>) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let existing = fs::read_to_string(path).unwrap_or_default();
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
                if let Some((k, _)) = trimmed.split_once('=') {
                    let key_low = k.trim().to_ascii_lowercase();
                    if let Some((orig_k, new_v)) = remaining.remove(&key_low) {
                        out_lines.push(format!("{orig_k} = {new_v}"));
                        continue;
                    }
                }
            }
            out_lines.push(line.to_string());
        }
    }

    for (_, (orig_k, new_v)) in remaining {
        out_lines.push(format!("{orig_k} = {new_v}"));
    }

    let content = format!("{}\n", out_lines.join("\n"));
    let tmp = path.with_extension("ini.tmp");
    fs::write(&tmp, content).map_err(|e| e.to_string())?;
    fs::rename(&tmp, path).map_err(|e| e.to_string())?;
    Ok(())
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
    /// World CPU sliders (skuza-oss/vodka v0.5.0): the runtime's choice text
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
    pub advisor: bool,
    pub stretch: bool,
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
        advisor: get_bool(&m, "advisor", true),
        stretch: get_bool(&m, "stretch", false),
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
    }
}

#[tauri::command]
pub fn save_f10_menu(cfg: F10MenuConfig) -> Result<(), String> {
    let dir = title_data_dir().ok_or_else(|| {
        "Launch the title once first so its data folder is initialized.".to_string()
    })?;
    let b = |v: bool| if v { "1" } else { "0" };

    write_ini_updates(
        &dir.join("settings.ini"),
        &[
            ("language", &cfg.language),
            ("upscaler_sharpening", &cfg.upscaler_sharpening),
            ("exposure", &cfg.exposure),
            ("fov_third_on_foot", &cfg.fov_third_on_foot),
            ("fov_third_vehicle", &cfg.fov_third_vehicle),
            ("fov_first_on_foot", &cfg.fov_first_on_foot),
            ("fov_first_vehicle", &cfg.fov_first_vehicle),
            ("draw_scale", &cfg.draw_scale),
            ("crowd_density", &cfg.crowd_density),
            ("traffic_density", &cfg.traffic_density),
        ],
        Some("[picture]"),
    )?;

    write_ini_updates(
        &dir.join("menu_style.ini"),
        &[
            ("weather_fix", b(cfg.weather_fix)),
            ("reflex_sleep", b(cfg.reflex_sleep)),
            ("fg_backend", &cfg.fg_backend),
            ("fsr_version", &cfg.fsr_version),
            ("fsr_fg_version", &cfg.fsr_fg_version),
            ("perf_overlay", b(cfg.perf_overlay)),
            ("advisor", b(cfg.advisor)),
            ("stretch", b(cfg.stretch)),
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
        ],
        None,
    )?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn changes(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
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
}
