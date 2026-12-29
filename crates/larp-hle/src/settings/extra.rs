//! The new look's rows for what the layer reads at its start from
//! elsewhere than the settings file: the start options kept in the menu's
//! own file (read by `larp run` before the title starts, the environment
//! and the command line going first), the mouse and camera lines of
//! `controls.ini` (read by `crate::modules::gameinput`), and NVIDIA's
//! shader heap (read at the start, set by `larp nv-profile` as
//! Administrator).

use std::sync::Mutex;

use crate::modules::gameinput::mouse;

use super::State;
use super::menu;

/// Where a row gets and sets its value.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Store {
    /// The menu's own file, by its key.
    Menu,
    /// Live controls, shared with key rebinds and mouse hotkeys.
    Sensitivity,
    InvertY,
    WheelInvert,
    ScopeZoom,
    KeyboardLayout,
    KeyboardDriving,
    MenuControls,
    WeaponWheelMouse,
    WheelScrollReverse,
    VehicleAutoCenter,
    MouseCamera,
    /// One of `mouse`'s number options, by its key.
    Number,
}

/// A row backed by the menu file or the live controls store.
pub(super) struct Start {
    pub(super) key: &'static str,
    pub(super) store: Store,
    /// Its values as kept and the message key of each one's name (or the
    /// name itself when it has no key); the first is the default.
    pub(super) values: &'static [(&'static str, &'static str)],
    /// The variable or option of the command line that goes first.
    pub(super) first: Option<&'static str>,
}

const OFF_ON: &[(&str, &str)] = &[("0", "menu.choice.off"), ("1", "menu.choice.on")];
const ON_OFF: &[(&str, &str)] = &[("1", "menu.choice.on"), ("0", "menu.choice.off")];
const AUTO_OFF_ON: &[(&str, &str)] = &[
    ("-1", "menu.choice.auto"),
    ("0", "menu.choice.off"),
    ("1", "menu.choice.on"),
];

/// Every start option, by its key in `LAYOUT` (`+key`).
pub(super) const STARTS: &[Start] = &[
    Start {
        key: "vehicle_auto_center",
        store: Store::VehicleAutoCenter,
        values: &[("auto", "menu.choice.auto"), ("1", "menu.choice.on"), ("0", "menu.choice.off")],
        first: None,
    },
    Start {
        key: "mouse_camera",
        store: Store::MouseCamera,
        values: &[("direct", "look.mouse_camera.direct"), ("stick", "look.mouse_camera.stick")],
        first: Some("LARP_MOUSE_CAMERA"),
    },
    Start {
        key: "sensitivity",
        store: Store::Sensitivity,
        values: &[("1", "1"), ("0.25", "0.25"), ("0.5", "0.5"), ("0.75", "0.75"), ("1.25", "1.25"), ("1.5", "1.5"), ("2", "2"), ("3", "3")],
        first: None,
    },
    Start { key: "invert_y", store: Store::InvertY, values: OFF_ON, first: None },
    Start { key: "wheel_invert", store: Store::WheelInvert, values: OFF_ON, first: None },
    Start { key: "scroll_scope_zoom", store: Store::ScopeZoom, values: ON_OFF, first: None },
    Start {
        key: "keyboard_layout",
        store: Store::KeyboardLayout,
        values: &[
            ("auto", "look.keyboard_layout.auto"),
            ("qwerty", "QWERTY"),
            ("azerty", "AZERTY"),
            ("qwertz", "QWERTZ"),
        ],
        first: Some("LARP_KEYBOARD_LAYOUT"),
    },
    Start { key: "keyboard_driving", store: Store::KeyboardDriving, values: OFF_ON, first: None },
    Start { key: "menu_controls", store: Store::MenuControls, values: ON_OFF, first: None },
    Start { key: "weapon_wheel_mouse", store: Store::WeaponWheelMouse, values: ON_OFF, first: None },
    Start { key: "wheel_scroll_reverse", store: Store::WheelScrollReverse, values: OFF_ON, first: None },
    Start { key: "wheel_slot_keys", store: Store::Number, values: ON_OFF, first: None },
    Start { key: "wheel_slot_cycle", store: Store::Number, values: ON_OFF, first: None },
    Start { key: "lmb_melee", store: Store::Number, values: OFF_ON, first: None },
    Start { key: "aim_toggle", store: Store::Number, values: OFF_ON, first: None },
    Start { key: "sprint_toggle", store: Store::Number, values: OFF_ON, first: None },
    Start {
        key: "walk_scale",
        store: Store::Number,
        values: &[("0.4", "40 %"), ("0.2", "20 %"), ("0.3", "30 %"), ("0.5", "50 %"), ("0.6", "60 %"), ("0.7", "70 %"), ("0.8", "80 %")],
        first: None,
    },
    Start {
        key: "ads_sensitivity",
        store: Store::Number,
        values: &[("1", "1"), ("0.25", "0.25"), ("0.5", "0.5"), ("0.75", "0.75"), ("1.25", "1.25"), ("1.5", "1.5"), ("2", "2")],
        first: None,
    },
    Start { key: "flight_mouse", store: Store::Number, values: OFF_ON, first: None },
    Start {
        key: "stick_drag_range",
        store: Store::Number,
        values: &[("400", "400"), ("100", "100"), ("200", "200"), ("300", "300"), ("600", "600"), ("800", "800"), ("1200", "1200")],
        first: None,
    },
    Start { key: "map_mouse", store: Store::Number, values: ON_OFF, first: None },
    Start { key: "map_wheel_invert", store: Store::Number, values: OFF_ON, first: None },
    Start { key: "map_drag_invert", store: Store::Number, values: OFF_ON, first: None },
    Start {
        key: "map_drag_sens",
        store: Store::Number,
        values: &[("2.5", "2.5"), ("0.5", "0.5"), ("1", "1"), ("1.5", "1.5"), ("2", "2"), ("3.5", "3.5"), ("5", "5"), ("8", "8")],
        first: None,
    },
    Start { key: "invert_y_flight", store: Store::Number, values: AUTO_OFF_ON, first: None },
    Start { key: "invert_y_drag", store: Store::Number, values: AUTO_OFF_ON, first: None },
    Start {
        key: "vehicle_auto_center_delay",
        store: Store::Number,
        values: &[("1.5", "1.5 s"), ("0.5", "0.5 s"), ("1", "1.0 s"), ("2", "2.0 s"), ("3", "3.0 s"), ("5", "5.0 s")],
        first: None,
    },
    Start {
        key: "controls",
        store: Store::Menu,
        values: &[("auto", "menu.choice.auto"), ("mnk", "look.controls.mnk"), ("pad", "look.controls.pad")],
        first: Some("LARP_CONTROLS"),
    },
    Start {
        key: "prompts",
        store: Store::Menu,
        values: &[("auto", "menu.choice.auto"), ("xbox", "Xbox"), ("playstation", "PlayStation"), ("keys", "look.prompts.keys")],
        first: Some("LARP_PROMPTS"),
    },
    Start { key: "pad_vibration", store: Store::Menu, values: ON_OFF, first: Some("LARP_PAD_VIBRATION") },
    Start {
        key: "ds_triggers",
        store: Store::Menu,
        values: &[("auto", "menu.choice.auto"), ("1", "menu.choice.on"), ("0", "menu.choice.off")],
        first: Some("LARP_DS_TRIGGERS"),
    },
    Start {
        key: "ds_trigger_strength",
        store: Store::Menu,
        values: &[
            ("strong", "look.intensity.strong"),
            ("medium", "look.intensity.medium"),
            ("weak", "look.intensity.weak"),
            ("off", "menu.choice.off"),
        ],
        first: Some("LARP_DS_TRIGGER_STRENGTH"),
    },
    Start {
        key: "ds_lightbar",
        store: Store::Menu,
        values: &[
            ("dynamic", "look.lightbar.dynamic"),
            ("off", "menu.choice.off"),
            ("blue", "look.lightbar.blue"),
            ("red", "look.lightbar.red"),
            ("amber", "look.lightbar.amber"),
            ("magenta", "look.lightbar.magenta"),
            ("white", "look.lightbar.white"),
        ],
        first: Some("LARP_DS_LIGHTBAR"),
    },
    Start {
        key: "ds_haptics",
        store: Store::Menu,
        values: &[("auto", "menu.choice.auto"), ("1", "menu.choice.on"), ("0", "menu.choice.off")],
        first: Some("LARP_DS_HAPTICS"),
    },
    Start {
        key: "haptics_gain",
        store: Store::Menu,
        values: &[
            ("8", "+8 dB"),
            ("0", "0 dB"),
            ("4", "+4 dB"),
            ("6", "+6 dB"),
            ("10", "+10 dB"),
            ("12", "+12 dB"),
            ("14", "+14 dB"),
        ],
        first: Some("LARP_HAPTICS_GAIN_DB"),
    },
    Start { key: "mfg_unlocker", store: Store::Menu, values: OFF_ON, first: Some("LARP_MFG_UNLOCKER") },
    Start { key: "weather_fix", store: Store::Menu, values: OFF_ON, first: Some("LARP_WEATHER_FIX") },
    Start { key: "rain_fix", store: Store::Menu, values: OFF_ON, first: Some("LARP_RAIN_FIX") },
    Start {
        key: "fg_backend",
        store: Store::Menu,
        values: &[("auto", "menu.choice.auto"), ("ngx", "NGX"), ("streamline", "Streamline")],
        first: Some("LARP_FG_BACKEND"),
    },
    Start {
        key: "fsr_version",
        store: Store::Menu,
        values: &[("auto", "menu.choice.auto"), ("3.1", "FSR 3.1"), ("4.0", "FSR 4.0")],
        first: Some("LARP_FSR_VERSION"),
    },
    Start {
        key: "fsr_fg_version",
        store: Store::Menu,
        values: &[("auto", "menu.choice.auto"), ("3.1", "FSR 3.1"), ("4.0", "FSR 4.0")],
        first: Some("LARP_FSR_FG_VERSION"),
    },
    Start { key: "reflex_sleep", store: Store::Menu, values: ON_OFF, first: Some("LARP_REFLEX_SLEEP") },
    Start {
        key: "ray_denoiser",
        store: Store::Menu,
        values: &[
            ("off", "Off (Title)"),
            ("raw", "Raw (No Denoise)"),
            ("dlss_rr", "DLSS Ray Reconstruction (DLSS-RR)"),
            ("nrd_reblur", "NRD ReBLUR"),
            ("ffx", "FidelityFX 1.3"),
        ],
        first: Some("LARP_RAY_DENOISER"),
    },
    Start {
        key: "rr_preset",
        store: Store::Menu,
        values: &[
            ("auto", "Auto"),
            ("d", "D (Transformer v1)"),
            ("e", "E (DoF + SSS)"),
            ("f", "F (DLSS 4.5 Gen 2)"),
        ],
        first: Some("LARP_RR_PRESET"),
    },
    Start {
        key: "dlss_rr_scope",
        store: Store::Menu,
        values: &[
            ("reflections", "Reflections Only"),
            ("reflections_gi", "Reflections + GI"),
            ("full", "Full"),
        ],
        first: Some("LARP_DLSS_RR_SCOPE"),
    },
    Start {
        key: "denoise_skip_title",
        store: Store::Menu,
        values: &[
            ("spatial", "Auto (Spatial Only)"),
            ("off", "Off (Keep Title)"),
            ("aggressive", "Aggressive (Spatial + Temporal)"),
        ],
        first: Some("LARP_DENOISE_SKIP_TITLE"),
    },
    Start {
        key: "perf_overlay",
        store: Store::Menu,
        values: &[("0", "menu.choice.off"), ("bar", "Bar"), ("2", "Standard"), ("3", "Expert")],
        first: Some("LARP_PERF_OVERLAY"),
    },
    Start { key: "advisor", store: Store::Menu, values: ON_OFF, first: Some("LARP_NO_ADVISOR") },
    Start {
        key: "display_mode",
        store: Store::Menu,
        values: &[("windowed", "look.display.windowed"), ("borderless", "look.display.borderless")],
        first: Some("LARP_DISPLAY_MODE"),
    },
    Start { key: "hdr", store: Store::Menu, values: OFF_ON, first: Some("LARP_HDR") },
    Start { key: "stretch", store: Store::Menu, values: OFF_ON, first: Some("LARP_STRETCH") },
    Start {
        key: "stream_budget",
        store: Store::Menu,
        values: &[("", "menu.value.default"), ("2000", "2000 MB"), ("3000", "3000 MB"), ("4000", "4000 MB"), ("5000", "5000 MB"), ("6000", "6000 MB")],
        first: Some("--stream-budget"),
    },
    Start {
        key: "card_budget",
        store: Store::Menu,
        values: &[("", "menu.value.default"), ("4096", "4096 MB"), ("6144", "6144 MB"), ("8192", "8192 MB"), ("10240", "10240 MB"), ("12288", "12288 MB")],
        first: Some("--card-budget"),
    },
];

/// The options that decide what the keys of a situation do: both menus show
/// them over its keys.
pub(super) fn of_group(group: mouse::Group) -> &'static [&'static str] {
    use mouse::Group;
    match group {
        Group::OnFoot => &["sprint_toggle", "lmb_melee", "walk_scale"],
        Group::Aiming => &["aim_toggle", "scroll_scope_zoom"],
        Group::Wheel => &["wheel_slot_cycle", "wheel_slot_keys", "weapon_wheel_mouse", "wheel_scroll_reverse"],
        Group::Driving => &["keyboard_driving", "vehicle_auto_center", "vehicle_auto_center_delay"],
        Group::Aircraft => &["flight_mouse", "invert_y_flight"],
        Group::Menus => &["menu_controls"],
        Group::Map => &["map_mouse", "map_wheel_invert", "map_drag_invert", "map_drag_sens"],
        Group::Prompts => &["stick_drag_range", "invert_y_drag"],
        Group::Hotkeys
        | Group::Ui
        | Group::Base
        | Group::Focusing
        | Group::Swimming
        | Group::Quick
        | Group::VehicleMenu
        | Group::Phone
        | Group::Arcade => &[],
    }
}

/// The label or the about text of `STARTS[i]`.
pub(super) fn text_of(i: usize, part: &str) -> &'static str {
    larp_core::i18n::lookup(&format!("look.start.{}.{part}", STARTS[i].key)).unwrap_or(STARTS[i].key)
}

/// What the option `key` does; `keyboard_driving` names its keys.
pub(super) fn about(key: &str) -> String {
    let message = format!("look.start.{key}.about");
    if key == "keyboard_driving" {
        let keys = ["drive_gas", "drive_brake", "handbrake", "on_foot_mode"].map(mouse::format_binding);
        return larp_core::i18n::format(&message, &[&keys[0], &keys[1], &keys[2], &keys[3]]);
    }
    larp_core::i18n::lookup(&message).unwrap_or(key).to_owned()
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum FactTone {
    /// Highlighted provenance or impact (cyan/green label, bright value).
    Accent,
    /// Attention / yielded / disabled note (amber label, text value).
    Notice,
    /// Secondary reference metadata (muted label, crisp value).
    Muted,
}

#[derive(Clone, Debug)]
pub(super) struct KeyFact {
    pub(super) label: String,
    pub(super) value: String,
    pub(super) tone: FactTone,
}

impl KeyFact {
    fn new(label: impl Into<String>, value: impl Into<String>, tone: FactTone) -> Self {
        Self { label: label.into(), value: value.into(), tone }
    }

    /// Splits a localized `"Label: value"` (or full-width `"Label：value"`) line into a structured fact.
    fn from_localized(text: String, tone: FactTone) -> Self {
        if let Some((l, r)) = text.split_once(':') {
            Self::new(format!("{}:", l.trim()), r.trim().to_owned(), tone)
        } else if let Some((l, r)) = text.split_once('：') {
            Self::new(format!("{}：", l.trim()), r.trim().to_owned(), tone)
        } else {
            Self::new(String::new(), text, tone)
        }
    }
}

/// The notes on the keys of `meta`: warnings first (conflicts / inactive),
/// then each metadata fact on its own structured line.
pub(super) struct KeyNotes {
    pub(super) warnings: Vec<String>,
    pub(super) facts: Vec<KeyFact>,
}

pub(super) fn key_notes(meta: &mouse::ControlMeta) -> KeyNotes {
    use larp_core::i18n::format;
    let uses = mouse::other_uses(meta.key);
    let mut warnings = Vec::new();
    if let Some(option) = mouse::turned_off(meta) {
        warnings.push(format("look.rebind.off", &[&name_of(option)]));
    }
    let clashes: Vec<String> = uses.iter().filter(|u| u.clash).map(|u| format!("{} ({})", u.text, name(u.group.title_key()))).collect();
    // A key may have twenty uses: where they are says enough.
    let mut elsewhere: Vec<&str> = Vec::new();
    for group in uses.iter().filter(|u| !u.clash).map(|u| name(u.group.title_key())) {
        if !elsewhere.contains(&group) {
            elsewhere.push(group);
        }
    }
    if !clashes.is_empty() {
        warnings.push(format("look.rebind.conflict", &[&clashes.join(", ")]));
    }
    let res = mouse::resolved_binding(meta.key);
    let keys = mouse::key_names_of(meta.key);
    let mut facts = Vec::new();
    match res.source {
        mouse::Source::Ui(parent) => {
            let pname = mouse::short_source_name(parent);
            facts.push(KeyFact::new(
                larp_core::i18n::text("look.rebind.inherited_label"),
                format("look.rebind.inherited_value", &[&pname]),
                FactTone::Accent,
            ));
        }
        mouse::Source::Base(base) => {
            facts.push(KeyFact::new(
                larp_core::i18n::text("look.rebind.fallback_label"),
                format("look.rebind.fallback_value", &[&mouse::short_source_name(base)]),
                FactTone::Accent,
            ));
        }
        mouse::Source::Disabled => {
            let status_key = if mouse::blocks_base_on_none(meta.key) {
                if mouse::has_ui_parent(meta.key) {
                    "look.rebind.status_off_ui_base"
                } else {
                    "look.rebind.status_off_base"
                }
            } else if mouse::has_ui_parent(meta.key) {
                "look.rebind.status_off_ui"
            } else {
                "look.rebind.status_unbound"
            };
            facts.push(KeyFact::new(
                larp_core::i18n::text("look.rebind.status_label"),
                larp_core::i18n::text(status_key),
                FactTone::Notice,
            ));
        }
        _ => {}
    }
    if !res.yielded.is_empty() {
        let y: Vec<String> = res
            .yielded
            .iter()
            .map(|&(vk, other)| format!("{} -> {}", mouse::vk_name(vk), mouse::meta(other).map_or(other, mouse::control_label)))
            .collect();
        facts.push(KeyFact::new(larp_core::i18n::text("look.rebind.yielded_label"), y.join(", "), FactTone::Notice));
    }
    if matches!(meta.group, mouse::Group::Ui | mouse::Group::Base) {
        let (inherited, overridden, disabled) = mouse::shared_usage_summary(meta.key);
        let total = inherited.len() + overridden.len() + disabled.len();
        if total > 0 {
            facts.push(KeyFact::new(
                larp_core::i18n::text("look.rebind.used_by_label"),
                format(
                    "look.rebind.used_by_value",
                    &[&inherited.len(), &overridden.len(), &disabled.len()],
                ),
                FactTone::Accent,
            ));
        }
    }
    if keys.len() > 1 {
        facts.push(KeyFact::from_localized(
            format("look.rebind.first_key", &[&keys[0]]),
            FactTone::Accent,
        ));
    }
    if !elsewhere.is_empty() {
        facts.push(KeyFact::from_localized(
            format("look.rebind.elsewhere", &[&elsewhere.join(", ")]),
            FactTone::Muted,
        ));
    }
    facts.push(KeyFact::from_localized(
        format("look.rebind.default", &[&mouse::default_binding(meta.key)]),
        FactTone::Muted,
    ));
    KeyNotes { warnings, facts }
}

/// The label of the option `key`.
fn name_of(key: &str) -> &str {
    larp_core::i18n::lookup(&format!("look.start.{key}.label")).unwrap_or(key)
}

/// The value of a [`Store::Number`] row as shown.
pub(super) fn number_shown(i: usize) -> String {
    let o = &STARTS[i];
    let at = nearest(o, mouse::option(o.key));
    at.custom.map_or_else(|| name(o.values[at.index].1).to_owned(), |v| v.to_string())
}

pub(super) fn start(key: &str) -> Option<usize> {
    STARTS.iter().position(|s| s.key == key)
}

/// A value's name as shown.
pub(super) fn name(text: &'static str) -> &'static str {
    larp_core::i18n::lookup(text).unwrap_or(text)
}

/// The restart hint for a row depends on whether its setting takes effect live.
pub(super) fn live_now(o: &Start) -> bool {
    match o.store {
        Store::VehicleAutoCenter => crate::vehicle::auto_center_hook_active(),
        Store::KeyboardDriving => crate::vehicle::known_build_loaded(),
        Store::Sensitivity
        | Store::InvertY
        | Store::WheelInvert
        | Store::ScopeZoom
        | Store::KeyboardLayout
        | Store::MenuControls
        | Store::WeaponWheelMouse
        | Store::WheelScrollReverse
        | Store::Number => true,
        Store::MouseCamera => false,
        Store::Menu => matches!(
            o.key,
            "display_mode"
                | "pad_vibration"
                | "ds_trigger_strength"
                | "ds_lightbar"
                | "haptics_gain"
                | "reflex_sleep"
                | "perf_overlay"
                | "ray_denoiser"
                | "rr_preset"
                | "dlss_rr_scope"
                | "denoise_skip_title"
        ) || (o.key == "ds_haptics" && crate::modules::gameinput::dualsense_haptics_live())
            || (o.key == "prompts" && crate::modules::gameinput::prompt_style_mode_live()),
    }
}

pub(super) struct Selection {
    /// Where to open the chooser, even when the live value falls between presets.
    pub(super) index: usize,
    pub(super) custom: Option<f32>,
}

impl Selection {
    pub(super) fn selected(&self, index: usize) -> bool {
        self.custom.is_none() && self.index == index
    }
}

/// Reads the startup env/CLI value for a `Store::Menu` start row so F10 reflects
/// what the launcher configured before the user edits the row in-game.
fn startup_menu_index(o: &Start) -> Option<usize> {
    let raw = match o.key {
        "display_mode" => std::env::var("LARP_DISPLAY_MODE")
            .ok()
            .map(|v| {
                if v.trim().eq_ignore_ascii_case("fullscreen") {
                    "borderless".to_owned()
                } else {
                    v
                }
            })
            .or_else(|| {
                std::env::var("VICTORY_FULLSCREEN")
                    .ok()
                    .filter(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "on" | "yes"))
                    .map(|_| "borderless".to_owned())
            }),
        "stream_budget" => {
            let mut args = std::env::args();
            let mut from_arg = None;
            while let Some(a) = args.next() {
                if a == "--stream-budget" {
                    from_arg = args.next();
                    break;
                }
                if let Some(rest) = a.strip_prefix("--stream-budget=") {
                    from_arg = Some(rest.to_owned());
                    break;
                }
            }
            from_arg.or_else(|| std::env::var("LARP_STREAM_BUDGET").ok())
        }
        "card_budget" => {
            let mut args = std::env::args();
            let mut from_arg = None;
            while let Some(a) = args.next() {
                if a == "--card-budget" {
                    from_arg = args.next();
                    break;
                }
                if let Some(rest) = a.strip_prefix("--card-budget=") {
                    from_arg = Some(rest.to_owned());
                    break;
                }
            }
            from_arg
        }
        "advisor" => std::env::var("LARP_NO_ADVISOR").ok().map(|v| {
            let off = matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "on" | "yes");
            if off { "0".to_owned() } else { "1".to_owned() }
        }),
        "fsr_version" | "fsr_fg_version" => o
            .first
            .and_then(|var| std::env::var(var).ok())
            .map(|v| {
                let lower = v.trim().to_ascii_lowercase();
                if lower.starts_with('4') {
                    "4.0".to_owned()
                } else if lower.starts_with('3') {
                    "3.1".to_owned()
                } else if lower == "default" || lower == "auto" {
                    "auto".to_owned()
                } else {
                    v
                }
            }),
        "fg_backend" => std::env::var("LARP_FG_BACKEND").ok().map(|v| {
            let lower = v.trim().to_ascii_lowercase();
            if lower == "default" || lower == "auto" {
                "auto".to_owned()
            } else {
                lower
            }
        }),
        _ => o.first.filter(|f| !f.starts_with("--")).and_then(|var| std::env::var(var).ok()),
    }?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(idx) = o.values.iter().position(|(v, _)| v.eq_ignore_ascii_case(trimmed)) {
        return Some(idx);
    }
    let normalized = match trimmed.to_ascii_lowercase().as_str() {
        "true" | "on" | "yes" => Some("1"),
        "false" | "off" | "no" => Some("0"),
        _ => None,
    };
    normalized.and_then(|n| o.values.iter().position(|(v, _)| *v == n))
}

/// The choice nearest to `now`, with `now` itself when it is none of them.
fn nearest(o: &Start, now: f32) -> Selection {
    let (index, distance) = o.values.iter().enumerate()
        .map(|(i, (value, _))| (i, (value.parse::<f32>().expect("numeric choice") - now).abs()))
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .expect("numeric choices");
    Selection { index, custom: (distance != 0.0).then_some(now) }
}

/// Read the active value once for both the label and the chooser.
pub(super) fn selection(s: &State, i: usize) -> Selection {
    let o = &STARTS[i];
    let index = match o.store {
        Store::Sensitivity => return nearest(o, mouse::look_sensitivity()),
        Store::Number => return nearest(o, mouse::option(o.key)),
        Store::InvertY => usize::from(mouse::look_invert_y()),
        Store::WheelInvert => usize::from(mouse::wheel_invert()),
        Store::ScopeZoom => usize::from(!mouse::scope_wheel_zoom()),
        Store::KeyboardLayout => {
            let value = mouse::keyboard_layout().as_str();
            o.values.iter().position(|&(v, _)| v == value).unwrap_or(0)
        }
        Store::KeyboardDriving => usize::from(mouse::keyboard_driving_wanted()),
        Store::MenuControls => usize::from(!mouse::menu_controls()),
        Store::WeaponWheelMouse => usize::from(!mouse::weapon_wheel_mouse()),
        Store::WheelScrollReverse => usize::from(mouse::wheel_scroll_reverse()),
        Store::VehicleAutoCenter => {
            let value = mouse::vehicle_auto_center_mode().ini_value();
            o.values.iter().position(|&(v, _)| v == value).unwrap_or(0)
        }
        Store::MouseCamera => usize::from(!mouse::mouse_camera_direct()),
        Store::Menu => match o.key {
            "reflex_sleep" => usize::from(!larp_gpu::reflex::sleep_enabled()),
            "perf_overlay" => larp_gpu::overlay::perf::tier() as usize,
            "ray_denoiser" => larp_gpu::denoise::mode() as usize,
            "rr_preset" => {
                let raw = menu::value(s, "rr_preset");
                match raw.as_deref().map(str::trim) {
                    Some("d" | "D") => 1,
                    Some("e" | "E") => 2,
                    Some("f" | "F") => 3,
                    Some("auto") => 0,
                    _ => match std::env::var("LARP_RR_PRESET").ok().as_deref().map(str::trim) {
                        Some("d" | "D") => 1,
                        Some("e" | "E") => 2,
                        Some("f" | "F") => 3,
                        _ => 0,
                    },
                }
            }
            "dlss_rr_scope" => larp_gpu::denoise::dlss_rr_scope() as usize,
            "denoise_skip_title" => larp_gpu::denoise::bypass_mode() as usize,
            "prompts" if crate::modules::gameinput::prompt_style_mode_live() => {
                let live = crate::modules::gameinput::prompt_style_mode_value();
                o.values.iter().position(|(v, _)| *v == live).unwrap_or(0)
            }
            _ => {
                if s.sync.active() && !s.menu.edited_starts.contains(o.key) {
                    if let Some(idx) = startup_menu_index(o) {
                        idx
                    } else if matches!(
                        o.key,
                        "display_mode"
                            | "hdr"
                            | "mfg_unlocker"
                            | "weather_fix"
                            | "rain_fix"
                            | "fg_backend"
                            | "fsr_version"
                            | "fsr_fg_version"
                            | "controls"
                            | "prompts"
                            | "stream_budget"
                    ) {
                        0
                    } else {
                        menu::value(s, o.key)
                            .and_then(|k| o.values.iter().position(|(v, _)| *v == k))
                            .unwrap_or(0)
                    }
                } else {
                    menu::value(s, o.key)
                        .and_then(|k| o.values.iter().position(|(v, _)| *v == k))
                        .unwrap_or(0)
                }
            }
        },
    };
    Selection { index, custom: None }
}

/// The preset index used by menu navigation.
pub(super) fn current(s: &State, i: usize) -> usize {
    selection(s, i).index
}

/// Whether what goes first (the environment, the command line) fixes the option.
pub(super) fn fixed(s: &State, i: usize) -> bool {
    if s.sync.active() {
        return false;
    }
    match STARTS[i].first {
        Some(first) if first.starts_with("--") => std::env::args().any(|a| a == first || a.starts_with(&format!("{first}="))),
        Some(var) => std::env::var_os(var).is_some_and(|v| !v.is_empty()) && !SET_BY_MENU.lock().unwrap_or_else(|e| e.into_inner()).contains(&var),
        None => false,
    }
}

/// The variables `larp run` set from the menu's file (not fixed by the user).
static SET_BY_MENU: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());

/// Notes that `var` was set from the menu's file at the start.
pub fn set_by_menu(var: &'static str) {
    SET_BY_MENU.lock().unwrap_or_else(|e| e.into_inner()).push(var);
}

/// A start option set to its value `to` and kept.
pub(super) fn set(s: &mut State, i: usize, to: usize) {
    let o = &STARTS[i];
    let value = o.values[to].0;
    let saved = match o.store {
        Store::Sensitivity => Some(mouse::set_sensitivity(value.parse().expect("numeric sensitivity choice"))),
        Store::InvertY => Some(mouse::set_invert_y(value == "1")),
        Store::WheelInvert => Some(mouse::set_wheel_invert(value == "1")),
        Store::ScopeZoom => Some(mouse::set_scope_wheel_zoom(value == "1")),
        Store::KeyboardLayout => Some(mouse::set_keyboard_layout(
            mouse::KeyboardLayout::parse(value).unwrap_or(mouse::KeyboardLayout::Auto),
        )),
        Store::KeyboardDriving => Some(mouse::set_keyboard_driving(value == "1")),
        Store::MenuControls => Some(mouse::set_menu_controls(value == "1")),
        Store::WeaponWheelMouse => Some(mouse::set_weapon_wheel_mouse(value == "1")),
        Store::WheelScrollReverse => Some(mouse::set_wheel_scroll_reverse(value == "1")),
        Store::VehicleAutoCenter => Some(mouse::set_vehicle_auto_center_mode(
            mouse::AutoCenterMode::parse(value).expect("vehicle auto-center choice"),
        )),
        Store::MouseCamera => Some(mouse::set_mouse_camera_direct(value == "direct")),
        Store::Number => Some(mouse::set_option(o.key, value)),
        Store::Menu => None,
    };
    if let Some(result) = saved {
        s.sync.record(o.key, value);
        match result {
            Ok(_) => println!(
                "settings       menu: {} -> {}{}",
                o.key,
                name(o.values[to].1),
                if live_now(o) { "" } else { " at the next start" }
            ),
            Err(e) => {
                println!("settings       menu: Could not save controls.ini ({e}).");
                s.menu.note = Some(larp_core::i18n::format("look.controls.save_failed", &[&e]));
            }
        }
        return;
    }
    s.menu.edited_starts.insert(o.key);
    menu::set_value(s, o.key, (to != 0 && !value.is_empty()).then_some(value));
    s.sync.record(o.key, value);
    if o.key == "perf_overlay" {
        if let Some(t) = larp_gpu::overlay::scene::PerfTier::from_setting(Some(value)) {
            larp_gpu::overlay::perf::set_tier(t);
        }
        return;
    }
    if o.key == "ray_denoiser" {
        if let Some(m) = larp_gpu::denoise::RayDenoiserMode::from_setting(Some(value)) {
            larp_gpu::denoise::set_mode(m);
            // Keep legacy dlss_rr key in sync so older tools see the change cleanly.
            menu::set_value(s, "dlss_rr", Some(if m == larp_gpu::denoise::RayDenoiserMode::DlssRr { "on" } else { "off" }));
        }
        return;
    }
    if o.key == "rr_preset" {
        if let Some(p) = larp_gpu::rr::preset_from_setting(Some(value)) {
            larp_gpu::rr::set_preset(p);
        }
        return;
    }
    if o.key == "dlss_rr_scope" {
        if let Some(sc) = larp_gpu::denoise::DlssRrScope::from_setting(Some(value)) {
            larp_gpu::denoise::set_dlss_rr_scope(sc);
        }
        return;
    }
    if o.key == "denoise_skip_title" {
        if let Some(bp) = larp_gpu::denoise::TitleDenoiserBypass::from_setting(Some(value)) {
            larp_gpu::denoise::set_bypass_mode(bp);
        }
        return;
    }
    if o.key == "display_mode" {
        // Also at once, as Alt+Enter does.
        let now = larp_gpu::set_borderless(value == "borderless");
        println!("settings       menu: display_mode -> {}{}", name(o.values[to].1), if now { "" } else { " at the next start" });
        return;
    }
    if o.key == "pad_vibration" {
        crate::modules::gameinput::set_vibration(value != "0");
        println!("settings       menu: pad_vibration -> {}", name(o.values[to].1));
        return;
    }
    if o.key == "ds_trigger_strength" {
        crate::modules::gameinput::set_dualsense_trigger_intensity(value);
        println!("settings       menu: ds_trigger_strength -> {}", name(o.values[to].1));
        return;
    }
    if o.key == "ds_lightbar" {
        crate::modules::gameinput::set_dualsense_lightbar((value != "dynamic").then_some(value));
        println!("settings       menu: ds_lightbar -> {}", name(o.values[to].1));
        return;
    }
    if o.key == "ds_haptics" {
        let now = crate::modules::gameinput::set_dualsense_haptics(value);
        println!(
            "settings       menu: ds_haptics -> {}{}",
            name(o.values[to].1),
            if now { "" } else { " at the next start" }
        );
        return;
    }
    if o.key == "haptics_gain" {
        if let Ok(db) = value.parse::<f32>() {
            crate::modules::gameinput::set_dualsense_haptics_gain_db(db);
        }
        println!("settings       menu: haptics_gain -> {}", name(o.values[to].1));
        return;
    }
    if o.key == "prompts" {
        let now = crate::modules::gameinput::set_prompt_style_mode(value);
        println!(
            "settings       menu: prompts -> {}{}",
            name(o.values[to].1),
            if now { "" } else { " at the next start" }
        );
        return;
    }
    if o.key == "reflex_sleep" {
        larp_gpu::reflex::set_sleep_enabled(value != "0");
        println!("settings       menu: reflex_sleep -> {}", name(o.values[to].1));
        return;
    }
    println!("settings       menu: {} at the next start -> {}", o.key, name(o.values[to].1));
}

// ---------------------------------------------------------------- restart

/// Starts larp again with the same command line and ends this run. The
/// variables `larp run` set from the menu's file are left out, so the new
/// run reads that file again. False if the new run could not be started.
pub(super) fn restart() -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    let mut cmd = std::process::Command::new(exe);
    cmd.args(std::env::args_os().skip(1));
    for var in SET_BY_MENU.lock().unwrap_or_else(|e| e.into_inner()).iter() {
        cmd.env_remove(var);
    }
    match cmd.spawn() {
        Ok(_) => {
            println!("settings       menu: restarting");
            crate::modules::gameinput::shutdown();
            std::process::exit(0);
        }
        Err(e) => {
            println!("settings       menu: restart not started ({e})");
            false
        }
    }
}

// ------------------------------------------------------------ shader heap

/// NVIDIA's shader heap for larp.exe as read at the start: none if it
/// could not be read (no NVIDIA driver), else the profile's size in MiB
/// (none: the driver's default, 512).
static HEAP: Mutex<Option<Option<u32>>> = Mutex::new(None);

/// The shader heap as `larp run` read it at the start.
pub fn shader_heap_is(read: Option<Option<u32>>) {
    *HEAP.lock().unwrap_or_else(|e| e.into_inner()) = read;
}

pub(super) fn heap() -> Option<Option<u32>> {
    *HEAP.lock().unwrap_or_else(|e| e.into_inner())
}

/// The sizes `larp nv-profile` sets.
pub(super) const HEAPS: [u32; 2] = [1024, 2048];

/// The heap's size asked of `larp nv-profile` in this run, if any.
static ASKED: Mutex<Option<u32>> = Mutex::new(None);

pub(super) fn asked() -> Option<u32> {
    *ASKED.lock().unwrap_or_else(|e| e.into_inner())
}

#[link(name = "shell32")]
unsafe extern "system" {
    fn ShellExecuteW(
        hwnd: *mut std::ffi::c_void,
        verb: *const u16,
        file: *const u16,
        params: *const u16,
        dir: *const u16,
        show: i32,
    ) -> isize;
}

/// Runs `larp nv-profile --mb <mb>` as Administrator (Windows asks first)
/// for larp.exe and the title's executable. True if it was started.
pub(super) fn set_heap(mb: u32) -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    let mut params = format!("nv-profile --mb {mb}");
    // `larp run <title exe> ...`: the title's executable by its name.
    if let Some(title) = std::env::args().nth(2).as_deref().and_then(|a| std::path::Path::new(a).file_name().map(|n| n.to_string_lossy().into_owned()))
        && title.to_ascii_lowercase().ends_with(".exe")
    {
        params.push_str(&format!(" --exe \"{title}\""));
    }
    let wide = |t: &str| t.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (verb, file, params) = (wide("runas"), wide(&exe.to_string_lossy()), wide(&params));
    // SAFETY: zero-ended strings that live through the call; no window.
    let r = unsafe { ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), file.as_ptr(), params.as_ptr(), std::ptr::null(), 0) };
    let started = r > 32;
    if started {
        *ASKED.lock().unwrap_or_else(|e| e.into_inner()) = Some(mb);
    }
    println!("settings       menu: shader heap {mb} MiB {}", if started { "asked as Administrator" } else { "not asked (refused)" });
    started
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hdr_is_a_persistent_start_option() {
        let hdr = STARTS
            .iter()
            .find(|o| o.key == "hdr")
            .expect("HDR start option");
        assert_eq!(hdr.store, Store::Menu);
        assert_eq!(hdr.values, OFF_ON);
        assert_eq!(hdr.first, Some("LARP_HDR"));
    }

    #[test]
    fn every_start_option_has_a_default_first_and_distinct_values() {
        for o in STARTS {
            let mut seen: Vec<&str> = Vec::new();
            for (v, _) in o.values {
                assert!(!seen.contains(v), "{}: {v} twice", o.key);
                seen.push(v);
            }
        }
    }

    #[test]
    fn dualsense_start_options_have_expected_defaults_and_env_vars() {
        let triggers = &STARTS[start("ds_triggers").expect("ds_triggers")];
        assert_eq!(triggers.values.iter().map(|v| v.0).collect::<Vec<_>>(), ["auto", "1", "0"]);
        assert_eq!(triggers.first, Some("LARP_DS_TRIGGERS"));

        let strength = &STARTS[start("ds_trigger_strength").expect("ds_trigger_strength")];
        assert_eq!(
            strength.values.iter().map(|v| v.0).collect::<Vec<_>>(),
            ["strong", "medium", "weak", "off"]
        );
        assert_eq!(strength.first, Some("LARP_DS_TRIGGER_STRENGTH"));

        let lightbar = &STARTS[start("ds_lightbar").expect("ds_lightbar")];
        assert_eq!(
            lightbar.values.iter().map(|v| v.0).collect::<Vec<_>>(),
            ["dynamic", "off", "blue", "red", "amber", "magenta", "white"]
        );
        assert_eq!(lightbar.first, Some("LARP_DS_LIGHTBAR"));

        let haptics = &STARTS[start("ds_haptics").expect("ds_haptics")];
        assert_eq!(haptics.values.iter().map(|v| v.0).collect::<Vec<_>>(), ["auto", "1", "0"]);
        assert_eq!(haptics.first, Some("LARP_DS_HAPTICS"));

        let gain = &STARTS[start("haptics_gain").expect("haptics_gain")];
        assert_eq!(
            gain.values.iter().map(|v| v.0).collect::<Vec<_>>(),
            ["8", "0", "4", "6", "10", "12", "14"]
        );
        assert_eq!(gain.first, Some("LARP_HAPTICS_GAIN_DB"));
    }

    #[test]
    fn user_facing_feature_toggles_are_exposed_in_starts() {
        let weather = &STARTS[start("weather_fix").expect("weather_fix")];
        assert_eq!(weather.values, OFF_ON);
        assert_eq!(weather.first, Some("LARP_WEATHER_FIX"));
        assert!(!live_now(weather));

        let fg_backend = &STARTS[start("fg_backend").expect("fg_backend")];
        assert_eq!(fg_backend.values.iter().map(|v| v.0).collect::<Vec<_>>(), ["auto", "ngx", "streamline"]);
        assert_eq!(fg_backend.first, Some("LARP_FG_BACKEND"));

        let fsr_ver = &STARTS[start("fsr_version").expect("fsr_version")];
        assert_eq!(fsr_ver.values.iter().map(|v| v.0).collect::<Vec<_>>(), ["auto", "3.1", "4.0"]);
        assert_eq!(fsr_ver.first, Some("LARP_FSR_VERSION"));

        let fsr_fg_ver = &STARTS[start("fsr_fg_version").expect("fsr_fg_version")];
        assert_eq!(fsr_fg_ver.values.iter().map(|v| v.0).collect::<Vec<_>>(), ["auto", "3.1", "4.0"]);
        assert_eq!(fsr_fg_ver.first, Some("LARP_FSR_FG_VERSION"));

        let reflex_sleep = &STARTS[start("reflex_sleep").expect("reflex_sleep")];
        assert_eq!(reflex_sleep.values, ON_OFF);
        assert_eq!(reflex_sleep.first, Some("LARP_REFLEX_SLEEP"));
        assert!(live_now(reflex_sleep));
    }
}
