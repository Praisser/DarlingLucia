//! The layer's settings for the title (`larp_game::settings`): the
//! settings file beside the saves, the values it gives put into the
//! title's settings blocks at the title's own points, and the menu over
//! the game that changes them (F1 / F10, [`input`]).
//!
//! How a value reaches the title: at the entry of every
//! `frame_settings_mgr_apply` ([`applying`]), the block the title is about
//! to make current gets every value of ours, so the boot apply has them
//! before anything reads them. What this run puts in is fixed at the start
//! for an option that takes effect at the next start. An option that takes
//! effect while the title runs is changed the way the title's menu pages
//! change a setting: at the entry of the condition of the settings
//! manager's update ([`asking`]), which the title asks every frame, a copy
//! of the current block with the new value goes to the manager's set. The set keeps it as
//! pending, which the update then commits through the apply, or, for a
//! field of the title's restart list, as restart-pending with a frame
//! reset asked for, which the render thread commits at its next frame
//! boundary before it makes the renderer's resources again
//! (`larp_game::settings::When::Reset`).

mod extra;
mod file;
mod hold;
mod look;
mod menu;
mod pointer;
mod sync;

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicUsize, Ordering};

use larp_game::hooks::SettingsManager;
use larp_game::settings::{BLOCK_SIZE, Kind, SETTINGS, Setting, Target, When, size, size_of};

pub use menu::{
    BACK, CLEAR_KEYS, CONFIRM, DOWN, FAST_DOWN, FAST_UP, FIRST_PERSON, LEFT, NEXT_PAGE,
    NEXT_SECTION, PREV_PAGE, PREV_SECTION, REMOVE_KEY, RESET, RESET_ALL, RIGHT, SEARCH, TOGGLE,
    UP, from_pad, input_with_state, is_open, is_rebind_active, set_preview_peek,
};
/// Every option, as of a file that sets none.
#[cfg(test)]
fn test_opts() -> Vec<Opt> {
    let opt = |def| Opt { def, wanted: None, running: None, queued: None, title: None, env: None, env_locked: false };
    larp_game::settings::SETTINGS.iter().map(opt).collect()
}

#[cfg(test)]
pub(crate) use menu::{SWALLOW_MAX, Swallow};
pub(crate) use pointer::on_message as on_pointer;

/// Shows `keys` over the slots of the title's weapon wheel, or nothing.
pub(crate) fn show_slot_keys(keys: Option<[String; 8]>) {
    match keys {
        Some(keys) => {
            larp_gpu::overlay::show_on_wheel(std::sync::Arc::new(move |w, h| look::paint_slot_keys(&keys, w, h)));
        }
        None => larp_gpu::overlay::hide_on_wheel(),
    }
}

/// An option's value: one of its choices, or `None`, the title's own (the
/// layer's, for one of the layer's options).
type Pick = Option<usize>;

struct Opt {
    def: &'static Setting,
    /// The file's value.
    wanted: Pick,
    /// What this run puts into the title: the file's value at the start for
    /// an option that takes effect at the next start, the last one given to
    /// the title for one that takes effect at once.
    running: Pick,
    /// A change of an option that takes effect at once, waiting for the
    /// manager's next update.
    queued: Option<Pick>,
    /// The title's own value as its blocks carry it where ours is not in
    /// them (read at its first apply for every option).
    title: Option<f64>,
    /// The environment's value, when a variable sets the option: its text
    /// and the number.
    env: Option<(String, f64)>,
    /// True when `env` locks the option in F10 (standalone CLI env override).
    /// False under `LARP_LAUNCHER_SYNC=1`, where the launcher's value seeds
    /// F10 without locking it and F10 edits sync back via `f10-sync.json`.
    env_locked: bool,
}

impl Opt {
    /// Whether this option is locked read-only in the F1/F10 overlay.
    pub(super) fn is_env_locked(&self) -> bool {
        self.env.is_some() && self.env_locked
    }

    fn choice_count(&self) -> usize {
        if self.def.target == Target::FrameGeneration {
            self.def.choices.len().min(1 + larp_gpu::dlssfg::menu_limit())
        } else {
            self.def.choices.len()
        }
    }

    /// Whether the title keeps something here that is no level of a hidden
    /// quality field, so the place is not ours to write.
    fn no_level(&self) -> bool {
        larp_game::settings::HIDDEN_QUALITY.contains(&self.def.key)
            && self.title.is_some_and(|v| ![0.0, 1.0, 2.0, 3.0].contains(&v))
    }

    /// The number this run writes, if any.
    fn written(&self) -> Option<f64> {
        if self.no_level() {
            return None;
        }
        self.env
            .as_ref()
            .map(|e| e.1)
            .or_else(|| self.running.map(|i| self.def.choices[i].value))
    }

    /// When a change takes effect in this run. One of the layer's own
    /// options does not go through the title's settings manager.
    fn when(&self, live: bool) -> When {
        let generator = self.def.target == Target::FrameGenerator;
        if (generator || self.def.target == Target::FrameGeneration)
            && larp_gpu::dlssfg::requires_restart(generator,
                generator && self.wanted.is_some_and(|i| self.def.choices[i].value == 5.0))
        {
            return When::Start("changing the frame generation swap chain requires restarting");
        }
        match self.def.when {
            When::Now | When::Reset if !live && self.def.target.in_block() => {
                When::Start("live settings changes are not supported on this build")
            }
            When::Reset if matches!(self.def.target, Target::Upscaler | Target::UpscalerScale) && !larp_gpu::dlss::live() => {
                When::Start("upscaler cannot switch live on this build")
            }
            When::Now if self.def.target == Target::DlssRr && larp_gpu::dlss::rr_gated() => {
                When::Start("Requires RT ON + DLSS")
            }
            w => w,
        }
    }

    fn text(&self, pick: Pick) -> String {
        match pick {
            Some(i) => self.def.choices[i].text.to_owned(),
            None if let Some(ours) = self.def.target.layer_default() => format!("default ({ours})"),
            None => match self.title {
                Some(v) => format!("title ({})", self.number(v)),
                None => "title".to_owned(),
            },
        }
    }

    /// Display text for the F1 / F10 overlay menu (localised, unlike [`Self::text`]).
    fn display_text(&self, pick: Pick) -> String {
        match pick {
            Some(i) => display_choice(self.def.target, self.def.choices[i].text),
            None if let Some(ours) = self.def.target.layer_default() => {
                let default_word = larp_core::i18n::text("menu.value.default");
                let ours_label = match self.def.target {
                    Target::Upscaler | Target::FrameGenerator => {
                        larp_core::i18n::text("menu.default.dlss_or_fsr").to_owned()
                    }
                    _ => display_choice(self.def.target, ours),
                };
                format!("{default_word} ({ours_label})")
            }
            None => {
                let title_word = larp_core::i18n::text("menu.value.title");
                match self.title {
                    Some(v) => format!("{title_word} ({})", display_choice(self.def.target, &self.number(v))),
                    None => title_word.to_owned(),
                }
            }
        }
    }

    /// A number as its choice's text if one has it.
    fn number(&self, v: f64) -> String {
        if let Some(c) = self.def.choices.iter().find(|c| (c.value - v).abs() < 1e-4) {
            return c.text.to_owned();
        }
        if let Target::OutputSize { .. } = self.def.target {
            let (w, h) = size_of(v);
            return format!("{w}x{h}");
        }
        let t = format!("{v:.3}");
        t.trim_end_matches('0').trim_end_matches('.').to_owned()
    }
}

struct State {
    path: PathBuf,
    file: file::File,
    opts: Vec<Opt>,
    menu: menu::Menu,
    sync: sync::SyncLog,
    /// The title's settings manager as the hooks found it, and whether its
    /// update is hooked (changes at once).
    manager: Option<&'static SettingsManager>,
    live: bool,
    /// The title's first apply was seen.
    applied: bool,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
/// A change waits for the manager's update: the one thing the update's
/// hook reads while none does.
static QUEUED: AtomicBool = AtomicBool::new(false);
static LIVE: AtomicBool = AtomicBool::new(false);
// Zero means the title controls its own LOD scale, or the global is unavailable.
static LOD_WANT: AtomicU32 = AtomicU32::new(0);
static LOD_SCALE_AT: AtomicUsize = AtomicUsize::new(0);
static LOD_SAID: AtomicU8 = AtomicU8::new(0);
/// Whether the F1 / F10 settings menu overlay is currently open (lock-free read).
static MENU_OPEN: AtomicBool = AtomicBool::new(false);
/// Whether `frame_render_phases_create` was hooked for this build, and whether
/// it has returned at least once (so `When::Reset` changes can safely reset the
/// renderer without dereferencing unbuilt render phases at `+0x577d480`).
static RENDER_PHASES_HOOKED: AtomicBool = AtomicBool::new(false);
static RENDER_PHASES_BUILT: AtomicBool = AtomicBool::new(false);

/// Marks that `frame_render_phases_create` is hooked so `When::Reset` live
/// settings wait until [`note_render_phases_built`] is called.
pub fn render_phases_hooked() {
    RENDER_PHASES_HOOKED.store(true, Ordering::Release);
}

/// Marks that `frame_render_phases_create` has completed and the title can now
/// safely accept `When::Reset` settings changes.
pub fn note_render_phases_built() {
    RENDER_PHASES_BUILT.store(true, Ordering::Release);
}

fn reset_ready() -> bool {
    !RENDER_PHASES_HOOKED.load(Ordering::Acquire) || RENDER_PHASES_BUILT.load(Ordering::Acquire)
}

fn live_option_text(opt: &Opt) -> String {
    opt.queued
        .map(|pick| opt.text(pick))
        .or_else(|| opt.env.as_ref().map(|(text, _)| text.clone()))
        .unwrap_or_else(|| opt.text(opt.running))
}

pub(crate) fn test_frame_cap_status() -> Option<String> {
    let state = state();
    let s = state.as_ref().filter(|s| s.live && s.applied)?;
    let opt = s.opts.iter().find(|opt| opt.def.key == "frame_rate")?;
    Some(live_option_text(opt))
}

/// Route the test overlay through the same live settings queue as F10.
pub(crate) fn test_set_frame_cap(step: i32, fixed: Option<u32>) -> Result<String, &'static str> {
    let mut state = state();
    let s = state.as_mut().filter(|s| s.live && s.applied).ok_or("Live settings are unavailable")?;
    let index = s.opts.iter().position(|opt| opt.def.key == "frame_rate").ok_or("Frame cap is unavailable")?;
    let opt = &mut s.opts[index];
    let choices = opt.def.choices;
    let pick = if let Some(value) = fixed {
        choices.iter().position(|choice| choice.value == f64::from(value)).ok_or("Unsupported frame cap")?
    } else {
        let current = opt.queued.flatten().map(|i| choices[i].value).or_else(|| opt.written()).or(opt.title);
        let index = choices.iter().position(|choice| Some(choice.value) == current);
        match index {
            Some(index) => (index as i32 + if step < 0 { -1 } else { 1 }).rem_euclid(choices.len() as i32) as usize,
            None if step < 0 => choices.len() - 1,
            None => 0,
        }
    };
    // An explicit test-menu action takes over from the launcher's initial cap.
    opt.env = None;
    if opt.wanted == Some(pick) {
        opt.queued = Some(Some(pick));
        QUEUED.store(true, Ordering::Release);
    } else {
        menu::change(s, index, Some(pick));
    }
    Ok(choices[pick].text.to_owned())
}

pub(crate) fn lod_scale_status() -> Option<String> {
    let state = state();
    let s = state.as_ref().filter(|s| s.live && s.applied)?;
    let opt = s.opts.iter().find(|opt| opt.def.key == "lod_scale")?;
    Some(live_option_text(opt))
}

pub(crate) fn cycle_lod_scale(step: i32) -> Result<String, &'static str> {
    let mut state = state();
    let s = state.as_mut().filter(|s| s.live && s.applied).ok_or("Live settings are unavailable")?;
    let index = s.opts.iter().position(|opt| opt.def.key == "lod_scale").ok_or("LOD scale is unavailable")?;
    let opt = &s.opts[index];
    if opt.env.is_some() {
        return Err("LOD scale is set by the launcher or environment");
    }
    let choices = opt.def.choices;
    let current = opt.queued.unwrap_or(opt.wanted).map(|i| i as i32).unwrap_or(-1);
    let next = (current + if step < 0 { -1 } else { 1 } + 1).rem_euclid(choices.len() as i32 + 1) - 1;
    let pick = usize::try_from(next).ok();
    menu::change(s, index, pick);
    Ok(pick.map_or("Default", |i| choices[i].text).to_owned())
}

pub(super) fn menu_open() -> bool {
    MENU_OPEN.load(Ordering::Relaxed)
}

pub(super) fn set_menu_open(open: bool) {
    MENU_OPEN.store(open, Ordering::Relaxed);
}

#[cfg(test)]
pub(crate) fn set_menu_open_for_test(open: bool) {
    set_menu_open(open);
}

fn state() -> std::sync::MutexGuard<'static, Option<State>> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// The choice of `s` whose text is `value` (any case) or whose number it
/// is; `Some(None)` for `default`, `None` if it is neither.
fn parse(s: &Setting, value: &str) -> Option<Pick> {
    if value.eq_ignore_ascii_case("default") {
        return Some(None);
    }
    if let Some(i) = s
        .choices
        .iter()
        .position(|c| c.text.eq_ignore_ascii_case(value))
    {
        return Some(Some(i));
    }
    let n = value.parse::<f64>().ok()?;
    s.choices
        .iter()
        .position(|c| (c.value - n).abs() < 1e-4)
        .map(Some)
}

/// Resolves per-run `LARP_SET_<KEY>` overrides for settings targeting title fields
/// without a dedicated environment variable.
fn env_override(s: &Setting, get: impl FnOnce(&str) -> Option<String>) -> Option<(String, f64)> {
    if !matches!(s.target, Target::Field { .. }) {
        return None;
    }
    let var = format!("LARP_SET_{}", s.key.to_ascii_uppercase());
    let text = get(&var)?;
    let trimmed = text.trim();
    let Some(i) = parse(s, trimmed).flatten() else {
        tracing::warn!("settings: {var}={text} is not a value this option takes, not used");
        return None;
    };
    Some((trimmed.to_owned(), s.choices[i].value))
}

/// The environment's value for `s`, if a variable fixes it.
fn env(s: &Setting) -> Option<(String, f64)> {
    env_with(s, |name| std::env::var(name).ok())
}

/// A scale written as a percentage (`"75%"`) or a fraction (`"0.75"`), within
/// `min..=max`.
fn parse_scale_env(text: &str, min: f64, max: f64) -> Option<f64> {
    let t = text.trim();
    let v = if let Some(pct) = t.strip_suffix('%') {
        pct.trim().parse::<f64>().ok()? / 100.0
    } else {
        t.parse::<f64>().ok()?
    };
    (v.is_finite() && (min..=max).contains(&v)).then_some(v)
}

fn env_with(s: &Setting, mut get: impl FnMut(&str) -> Option<String>) -> Option<(String, f64)> {
    let Some(var) = s.env else {
        return env_override(s, get);
    };
    let text = if matches!(s.target, Target::OutputSize { .. }) {
        ["LARP_NATIVE_OUTPUT", "LARP_NATIVE_SIZE", var]
            .into_iter()
            .find_map(get)?
    } else {
        get(var)?
    };
    let value = match s.target {
        Target::UpscalerScale => text
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|v| (0.33..=1.0).contains(v)),
        Target::Field { kind: Kind::F32, .. } => {
            parse(s, text.trim()).flatten().map(|i| s.choices[i].value)
        }
        Target::Field { .. } => text
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|r| (1..=1000).contains(r))
            .map(f64::from),
        // One of the option's own values, by its text, or its number; off
        // also leaves the title's upscaler unhooked
        // (`larp_gpu::dlss::wanted`).
        Target::Upscaler | Target::FrameGenerator => match text.trim() {
            "0" if s.target == Target::Upscaler => Some(0.0),
            "1" => Some(1.0),
            "2" => Some(2.0),
            "3" => Some(3.0),
            "4" => Some(4.0),
            "5" if s.target == Target::FrameGenerator => Some(5.0),
            t => s.choices.iter().find(|c| c.text.eq_ignore_ascii_case(t)).map(|c| c.value),
        },
        // A strength from 0 to 1, or off.
        Target::Sharpening => match text.trim() {
            t if t.eq_ignore_ascii_case("off") => Some(0.0),
            t => t.parse::<f64>().ok().filter(|v| (0.0..=1.0).contains(v)),
        },
        Target::Exposure => match text.trim() {
            t if t.eq_ignore_ascii_case("off") => Some(0.0),
            t => t.parse::<f64>().ok().filter(|v| (-2.0..=2.0).contains(v)),
        },
        Target::FrameWarpReach => larp_gpu::framewarp::parse_reach_env(&text).map(f64::from),
        // One of the option's own values, by its text.
        Target::Reflex | Target::FrameWarp | Target::Fov(_) => s.choices.iter().find(|c| c.text.eq_ignore_ascii_case(text.trim())).map(|c| c.value),
        // The same, or the variable's numbers: 0 none, 1 or 2 one picture
        // to each frame, 3 two, 4 three.
        Target::FrameGeneration => match text.trim() {
            "0" => Some(0.0),
            "1" | "2" => Some(1.0),
            "3" => Some(2.0),
            "4" => Some(3.0),
            t => s.choices.iter().find(|c| c.text.eq_ignore_ascii_case(t)).map(|c| c.value),
        },
        // One of the title's sizes, by its text (`2560x1440`).
        Target::OutputSize { .. } => s.choices.iter().find(|c| c.text.eq_ignore_ascii_case(text.trim())).map(|c| c.value),
        // The levels down, 0 to 2 (0 or 1 for a switch), or one of the
        // option's own values.
        Target::TextureDetail | Target::FirstPerson => match text.trim() {
            "0" => Some(0.0),
            "1" => Some(1.0),
            "2" if s.target == Target::TextureDetail => Some(2.0),
            t => s.choices.iter().find(|c| c.text.eq_ignore_ascii_case(t)).map(|c| c.value),
        },
        Target::NvapiCvv | Target::DlssRr => match text.trim().to_ascii_lowercase().as_str() {
            "0" | "off" | "false" | "no" => Some(0.0),
            "1" | "on" | "true" | "yes" => Some(1.0),
            _ => None,
        },
        Target::Language => {
            let trimmed = text.trim();
            if trimmed.eq_ignore_ascii_case("auto") || trimmed.eq_ignore_ascii_case("system") {
                Some(-1.0)
            } else {
                larp_core::i18n::language_tag(trimmed)
                    .and_then(|tag| s.choices.iter().find(|c| c.text.eq_ignore_ascii_case(tag)))
                    .map(|c| c.value)
            }
        }
        Target::DrawScale => parse_scale_env(&text, 0.20, 1.50),
        Target::CrowdDensity | Target::TrafficDensity => parse_scale_env(&text, 0.0, 1.50),
    };
    match value {
        Some(v) => Some((text.trim().to_owned(), v)),
        None => {
            tracing::warn!("settings: {var}={text} is not a value this option takes, not used");
            None
        }
    }
}

/// Gives the layer the value of one of its own options that takes effect
/// while the title runs (`None`: its default); nothing for the others.
fn ours(target: Target, value: Option<f64>) {
    use larp_gpu::reflex::{self, Mode};
    match target {
        Target::Reflex => reflex::set(match value {
            Some(0.0) => Mode::Off,
            Some(2.0) => Mode::Boost,
            _ => Mode::On,
        }),
        Target::FrameWarp => larp_gpu::framewarp::set_mode(larp_gpu::framewarp::Mode::from_u8(
            value.map_or(0, |v| v as u8),
        )),
        Target::FrameWarpReach => larp_gpu::framewarp::set_reach(value.map(|v| v as f32)),
        Target::FrameGeneration => {
            larp_gpu::dlssfg::ask(value.unwrap_or(0.0) as u32);
        }
        Target::Upscaler => larp_gpu::dlss::ask_upscaler(value.map(|v| v as u32)),
        Target::UpscalerScale => larp_gpu::dlss::ask_scale(value.unwrap_or(0.5)),
        Target::Sharpening => larp_gpu::sharpen::ask(value.unwrap_or(0.0)),
        Target::Exposure => larp_gpu::planes::ask_exposure(value.unwrap_or(0.0)),
        Target::FrameGenerator => larp_gpu::dlssfg::ask_generator(value.map(|v| v as u32)),
        Target::TextureDetail => larp_gpu::cardmem::ask_texture_drop(value.unwrap_or(0.0) as u32),
        Target::NvapiCvv => larp_gpu::nvapi::ask(value.is_some_and(|v| v >= 0.5)),
        Target::DlssRr => larp_gpu::dlss::ask_rr_from_legacy_setting(value.is_some_and(|v| v >= 0.5)),
        Target::FirstPerson => crate::firstperson::set(value == Some(1.0)),
        Target::Fov(view) => crate::fov::set(view, value.map(|v| v as f32)),
        Target::Language => {
            const LANG_TAGS: [&str; 9] =
                ["en", "de", "fr", "pl", "tr", "zh-CN", "zh-TW", "es", "pt-BR"];
            let tag = match value {
                Some(v) if v >= 0.0 => LANG_TAGS.get(v as usize).copied(),
                _ => None,
            };
            larp_core::i18n::set_language(tag);
        }
        Target::CrowdDensity => crate::population::set_crowd(value.map(|v| v as f32)),
        Target::TrafficDensity => crate::population::set_traffic(value.map(|v| v as f32)),
        Target::Field { .. } | Target::OutputSize { .. } | Target::DrawScale => {}
    }
}

fn display_choice(target: Target, text: &str) -> String {
    if target == Target::Language {
        return larp_core::i18n::language_name(text).unwrap_or(text).to_owned();
    }
    let key = match text {
        "off" => Some("menu.choice.off"),
        "on" => Some("menu.choice.on"),
        "low" => Some("menu.choice.low"),
        "medium" => Some("menu.choice.medium"),
        "high" => Some("menu.choice.high"),
        "ultra" => Some("menu.choice.ultra"),
        "native" => Some("menu.choice.native"),
        "ultra quality" => Some("menu.choice.ultra_quality"),
        "quality" => Some("menu.choice.quality"),
        "balanced" => Some("menu.choice.balanced"),
        "performance" => Some("menu.choice.performance"),
        "ultra performance" => Some("menu.choice.ultra_performance"),
        "boost" => Some("menu.choice.boost"),
        "full" => Some("menu.choice.full"),
        "1 level down" => Some("menu.choice.1_level_down"),
        "2 levels down" => Some("menu.choice.2_levels_down"),
        "auto" => Some("menu.choice.auto"),
        _ => None,
    };
    key.map_or_else(|| text.to_owned(), |k| larp_core::i18n::text(k).to_owned())
}

/// How one of the layer's own options stands, where it can say: a line
/// for the menu, empty with nothing to say.
fn ours_status(target: Target) -> String {
    match target {
        Target::Reflex => larp_gpu::reflex::status(),
        Target::FrameWarp | Target::FrameWarpReach => larp_gpu::framewarp::status(),
        Target::FrameGeneration => larp_gpu::dlssfg::status(),
        Target::Upscaler | Target::UpscalerScale => larp_gpu::dlss::status(),
        Target::Sharpening => larp_gpu::sharpen::status(),
        Target::Exposure => larp_gpu::planes::exposure_status(),
        Target::FrameGenerator => larp_gpu::dlssfg::status(),
        Target::TextureDetail => larp_gpu::cardmem::texture_drop_status(),
        Target::NvapiCvv => larp_gpu::nvapi::status(),
        Target::DlssRr => larp_gpu::dlss::rr_status(),
        Target::CrowdDensity => crate::population::crowd_status(),
        Target::TrafficDensity => crate::population::traffic_status(),
        Target::Language
        | Target::FirstPerson
        | Target::Fov(_)
        | Target::DrawScale
        | Target::Field { .. }
        | Target::OutputSize { .. } => String::new(),
    }
}

pub use extra::{set_by_menu, shader_heap_is};

/// The menu's own file beside the settings file (`menu::menu_file`).
fn menu_path(settings: &Path) -> PathBuf {
    settings.with_file_name("menu_style.ini")
}

/// The menu's own file as key and value.
fn menu_values(settings: &Path) -> std::collections::BTreeMap<String, String> {
    let text = std::fs::read_to_string(menu_path(settings)).unwrap_or_default();
    text.trim_start_matches('\u{FEFF}')
        .lines()
        .filter_map(|l| {
            let (k, v) = l.split_once('=')?;
            Some((k.trim().trim_start_matches('\u{FEFF}').to_owned(), v.trim().to_owned()))
        })
        .filter(|(k, v)| !k.is_empty() && !v.is_empty())
        .collect()
}

/// A value of the menu's own file beside `settings`.
pub fn menu_value(settings: &Path, key: &str) -> Option<String> {
    menu_values(settings).remove(key)
}

/// The console chosen in the settings menu for the next start: true for
/// Series S, false for Series X, none if not chosen.
pub fn chosen_console(settings: &Path) -> Option<bool> {
    match menu_value(settings, "console")?.as_str() {
        "series-s" => Some(true),
        "series-x" => Some(false),
        _ => None,
    }
}

static CONSOLE_FROM_COMMAND_LINE: AtomicBool = AtomicBool::new(false);

/// Whether the command line chose the console (the menu's choice is then
/// not used).
pub fn console_from_command_line(given: bool) {
    CONSOLE_FROM_COMMAND_LINE.store(given, Ordering::Relaxed);
}

/// Writes the file's text, through a new file put in its place.
fn save(path: &Path, text: &str) -> std::io::Result<()> {
    let new = path.with_extension("ini.new");
    std::fs::write(&new, text)?;
    std::fs::rename(&new, path)
}

/// Reads the settings file at `path`, writing it with its defaults first
/// if there is none, and says in the log what it changes. Call before the
/// title runs.
/// Returns the explicitly requested output resolution `(width, height)` from
/// `LARP_RESOLUTION` or `settings.ini`, or `None` when left at default.
pub fn requested_resolution() -> Option<(u32, u32)> {
    let guard = state();
    let s = guard.as_ref()?;
    for o in &s.opts {
        if matches!(o.def.target, Target::OutputSize { .. }) {
            let val = o
                .env
                .as_ref()
                .map(|(_, v)| *v)
                .or_else(|| o.running.map(|i| o.def.choices[i].value));
            if let Some(v) = val {
                return Some(size_of(v));
            }
        }
    }
    None
}

pub fn load(path: PathBuf) {
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let text = file::default_text();
            match save(&path, &text) {
                Ok(()) => println!(
                    "settings       {} written with its defaults",
                    path.display()
                ),
                Err(e) => tracing::warn!(
                    "settings: {} not written ({e}), the defaults are used",
                    path.display()
                ),
            }
            text
        }
        Err(e) => {
            tracing::warn!(
                "settings: {} not read ({e}), the defaults are used",
                path.display()
            );
            String::new()
        }
    };
    let file = file::File::parse(&text);
    let sync_on = sync::enabled();
    let mut opts: Vec<Opt> = SETTINGS
        .iter()
        .map(|def| {
            let env_val = env(def);
            let env_locked = env_val.is_some() && !sync_on;
            Opt {
                def,
                wanted: None,
                running: None,
                queued: None,
                title: None,
                env: env_val,
                env_locked,
            }
        })
        .collect();
    for line in file.strays() {
        tracing::warn!(
            "settings: {} line {line}: not a `key = value` line, ignored",
            path.display()
        );
    }
    for e in file.entries() {
        let Some(o) = opts.iter_mut().find(|o| o.def.key == e.key) else {
            tracing::warn!(
                "settings: {} line {}: unknown key `{}`, ignored",
                path.display(),
                e.line,
                e.key
            );
            continue;
        };
        match parse(o.def, e.value) {
            Some(pick) => o.wanted = pick,
            None => tracing::warn!(
                "settings: {} line {}: `{}` is not a value of {} ({}), ignored",
                path.display(),
                e.line,
                e.value,
                e.key,
                file::values(o.def)
            ),
        }
    }
    for o in &mut opts {
        if sync_on && let Some((_, val)) = o.env {
            let tol = if o.def.target == Target::UpscalerScale { 1e-3 } else { 1e-4 };
            if let Some(idx) = o.def.choices.iter().position(|c| (c.value - val).abs() < tol) {
                o.wanted = Some(idx);
                o.running = Some(idx);
                o.env = None;
            } else {
                o.running = o.wanted;
            }
        } else {
            o.running = o.wanted;
        }
        if o.def.target != Target::Language || o.written().is_some() {
            ours(o.def.target, o.written());
        }
    }
    let set: Vec<String> = opts
        .iter()
        .filter(|o| o.wanted.is_some())
        .map(|o| format!("{}={}", o.def.key, o.text(o.wanted)))
        .collect();
    let fixed: Vec<String> = opts
        .iter()
        .filter_map(|o| {
            o.env.as_ref().map(|(t, _)| {
                let var = o
                    .def
                    .env
                    .map_or_else(|| format!("LARP_SET_{}", o.def.key.to_ascii_uppercase()), str::to_owned);
                format!("{}={t} ({var})", o.def.key)
            })
        })
        .collect();
    println!(
        "settings       {}: {}{}",
        path.display(),
        if set.is_empty() {
            "every option at default (the title's own values)".to_owned()
        } else {
            format!(
                "{} of {} options set: {}",
                set.len(),
                opts.len(),
                set.join(", ")
            )
        },
        if fixed.is_empty() {
            String::new()
        } else {
            format!("; fixed by the environment: {}", fixed.join(", "))
        }
    );
    for o in opts.iter().filter(|o| matches!(o.def.target, Target::OutputSize { .. })) {
        if let Some(value) = o.written() {
            let (width, height) = size_of(value);
            larp_gpu::set_present_size(width, height);
        }
        let given = match (&o.env, o.running) {
            (Some((_, v)), _) => format!("{} from {}", o.number(*v), o.def.env.unwrap_or_default()),
            (None, Some(i)) => format!("{} from {}", o.def.choices[i].text, path.display()),
            (None, None) => "the title's own, its saved setting".to_owned(),
        };
        println!("resolution     the title's output size this run: {given}");
    }
    let saved_menu = menu_values(&path);
    if let Some(v) = saved_menu.get("interface_blur") {
        larp_gpu::overlay::scene::set_interface_blur(v != "0");
    }
    if let Some(v) = saved_menu.get("expert_layout") {
        larp_gpu::overlay::scene::set_expert_layout(
            larp_gpu::overlay::scene::ExpertLayout::from_setting(Some(v)),
        );
    }
    if let Some(v) = saved_menu.get("controller_overlay_shortcuts") {
        set_controller_shortcuts(v != "0");
    }
    if std::env::var_os("LARP_PERF_OVERLAY").is_none_or(|v| v.is_empty())
        && let Some(t) = saved_menu
            .get("perf_overlay")
            .and_then(|v| larp_gpu::overlay::scene::PerfTier::from_setting(Some(v)))
    {
        larp_gpu::overlay::perf::set_tier(t);
    }
    crate::modules::dstorage::init_disk_cache_from_settings(
        saved_menu.get("dstorage_disk_cache").map(String::as_str),
    );
    // Telemetry logging never persists across restarts.
    larp_gpu::overlay::scene::set_telemetry_logging_state(false, 0);

    let sync = sync::SyncLog::new(&path, sync_on);
    *state() = Some(State {
        path,
        file,
        opts,
        menu: menu::Menu::default(),
        sync,
        manager: None,
        live: false,
        applied: false,
    });
    #[cfg(windows)]
    {
        larp_gpu::on_presenter_message(Some(
            crate::modules::gameinput::mouse::handle_window_message,
        ));
    }
}

/// Persists the F3 overlay tier to `menu_style.ini` when toggled in play.
pub fn persist_perf_tier(tier: larp_gpu::overlay::scene::PerfTier) {
    if let Some(mut guard) = state().as_mut() {
        let val = (tier != larp_gpu::overlay::scene::PerfTier::Off).then_some(tier.as_setting());
        menu::set_value(&mut guard, "perf_overlay", val);
    }
}

static CONTROLLER_SHORTCUTS_ON: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(true);

pub fn controller_shortcuts_on() -> bool {
    CONTROLLER_SHORTCUTS_ON.load(std::sync::atomic::Ordering::Acquire)
}

pub fn set_controller_shortcuts(on: bool) {
    CONTROLLER_SHORTCUTS_ON.store(on, std::sync::atomic::Ordering::Release);
}

/// The title's settings manager is hooked: its apply always, its update's
/// condition if `live` (else every change waits for the next start).
pub fn hooked(manager: &'static SettingsManager, live: bool) {
    LIVE.store(live, Ordering::Relaxed);
    if let Some(s) = state().as_mut() {
        s.manager = Some(manager);
        s.live = live;
    }
    #[cfg(feature = "diagnostics")]
    if live {
        let _ = count::TABLE.set(manager);
        larp_gpu::on_report(count::report);
    }
}

/// Whether the title's update's condition is hooked: a change made while
/// the title runs takes effect at once, and [`asking`] (with the LOD
/// scale's hold in it) runs every frame.
pub fn live() -> bool {
    LIVE.load(Ordering::Relaxed)
}

/// Where the title keeps its world LOD scale, in the image
/// (`larp_game::hooks::LodScale`).
pub fn lod_scale_at(at: usize) {
    LOD_SCALE_AT.store(at, Ordering::Relaxed);
}

/// The value the `lod_scale` option asks this run for, `None` for the
/// title's own: as much of it as the hold needs (`0` = nothing asked).
fn lod_want(want: Option<f64>) {
    LOD_WANT.store(want.map_or(0, |v| (v as f32).to_bits()), Ordering::Relaxed);
}

/// One look at the title's world LOD scale and its correction: the value
/// found before the write, when it wrote. Nothing is touched while nothing
/// is asked for, and an equal value is not written again.
fn lod_hold(want: u32, at: usize) -> Option<u32> {
    if want == 0 || at == 0 {
        return None;
    }
    // SAFETY: the global the table names, in the image at `at` (the caller
    // stored the table's RVA plus the base, before the title ran): a f32,
    // read and written here as the u32 the title's own store makes it.
    let was = unsafe { (at as *const u32).read_volatile() };
    if was == want {
        return None;
    }
    // SAFETY: as above; the same width and alignment the title stores it
    // with.
    unsafe { (at as *mut u32).write_volatile(want) };
    Some(was)
}

/// The title's world LOD scale as it stands.
fn lod_now(at: usize) -> Option<f32> {
    // SAFETY: as in [`lod_hold`]: the title's own f32 global at `at`.
    (at != 0).then(|| f32::from_bits(unsafe { (at as *const u32).read_volatile() }))
}

/// Whether a correction may be said: sixteen lines a run, then silence.
fn lod_say(said: &AtomicU8) -> bool {
    let n = said.load(Ordering::Relaxed);
    if n >= 16 {
        return false;
    }
    said.store(n + 1, Ordering::Relaxed);
    true
}

/// One hold of the title's world LOD scale: what the `lod_scale` option
/// asked for is put back whenever the title has replaced it (its LOD
/// start-up stores 1.0 at +0x1df504d, a subsystem init 0.0 at +0x5c7c855,
/// and the per-frame consumer divides by it, so 0.0 is worse than 1.0).
///
/// Called at the entry of the settings manager update's condition, which
/// the title asks every frame in the world, so the correction lands before
/// the next frame; from a thread's loop when that condition is not watched
/// (no hook of it in this build).
pub fn lod_scale_once() {
    let at = LOD_SCALE_AT.load(Ordering::Relaxed);
    let mut want = LOD_WANT.load(Ordering::Relaxed);
    if hold::on() {
        want = hold::scale(want, || lod_now(at));
    }
    larp_gpu::cardmem::note_world_lod(want);
    let Some(was) = lod_hold(want, at) else {
        return;
    };
    // The steps of `hold` say themselves.
    if !hold::on() && lod_say(&LOD_SAID) {
        tracing::info!(
            "settings: object detail distance put back to {} (the title's LOD start-up stored {})",
            f32::from_bits(want),
            f32::from_bits(was)
        );
    }
}

/// Diagnostics: what the hooks of the manager's update and of its condition
/// saw since the last report, so a run's log says whether a change made in
/// the menu was given, held by a flag of the manager ([`asking`] gives
/// nothing while either is set), and committed by an update.
#[cfg(feature = "diagnostics")]
mod count {
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

    use larp_game::hooks::SettingsManager;

    /// The manager's offsets, read at every entry without the state's lock.
    pub(super) static TABLE: OnceLock<&'static SettingsManager> = OnceLock::new();
    /// Updates entered, and times the update's condition was asked.
    static CALLS: AtomicU64 = AtomicU64::new(0);
    static ASKED: AtomicU64 = AtomicU64::new(0);
    /// Of them, with the pending flag set and with the restart flag set at
    /// entry, whether or not a change of ours waited.
    static PENDING: AtomicU64 = AtomicU64::new(0);
    static RESTART: AtomicU64 = AtomicU64::new(0);
    /// Of them, with a change of ours waiting, and of those held by a flag.
    static WAITING: AtomicU64 = AtomicU64::new(0);
    static HELD: AtomicU64 = AtomicU64::new(0);
    /// Sets of ours given, and of those the title took as no change.
    static GIVEN: AtomicU64 = AtomicU64::new(0);
    static UNCHANGED: AtomicU64 = AtomicU64::new(0);

    /// At the update's entry.
    ///
    /// # Safety
    /// As [`super::updating`].
    pub(super) unsafe fn entered(manager: usize) {
        CALLS.fetch_add(1, Relaxed);
        let Some(m) = TABLE.get() else { return };
        // SAFETY: the manager's flag bytes (the caller; offsets of the table).
        let (pending, restart) = unsafe {
            (
                ((manager + m.pending_flag_at) as *const u8).read() != 0,
                ((manager + m.restart_flag_at) as *const u8).read() != 0,
            )
        };
        PENDING.fetch_add(u64::from(pending), Relaxed);
        RESTART.fetch_add(u64::from(restart), Relaxed);
    }

    pub(super) fn asked() {
        ASKED.fetch_add(1, Relaxed);
    }

    pub(super) fn waiting() {
        WAITING.fetch_add(1, Relaxed);
    }

    pub(super) fn held() {
        HELD.fetch_add(1, Relaxed);
    }

    pub(super) fn given(changed: bool) {
        GIVEN.fetch_add(1, Relaxed);
        UNCHANGED.fetch_add(u64::from(!changed), Relaxed);
    }

    /// The report's line: when the update ran or a change of ours waits.
    pub(super) fn report() {
        let take = |c: &AtomicU64| c.swap(0, Relaxed);
        let (calls, asked) = (take(&CALLS), take(&ASKED));
        let (pending, restart) = (take(&PENDING), take(&RESTART));
        let (waiting, held) = (take(&WAITING), take(&HELD));
        let (given, unchanged) = (take(&GIVEN), take(&UNCHANGED));
        let queued = super::QUEUED.load(Relaxed);
        if calls == 0 && given == 0 && !queued {
            return;
        }
        tracing::debug!(
            "settings manager's update since the last report: {calls} calls, at entry the pending flag set in \
             {pending} and the restart flag in {restart}; its condition asked {asked} times, {waiting} with a \
             change of ours waiting, {held} of them held by a flag; {given} sets given ({unchanged} taken as no \
             change); a change of ours waiting now: {}",
            if queued { "yes" } else { "no" }
        );
    }
}

/// Reads a field of a settings block.
///
/// # Safety
/// `block` must be a settings block of [`BLOCK_SIZE`] bytes.
unsafe fn read(block: *const u8, at: usize, kind: Kind) -> f64 {
    // SAFETY: inside the block, by the caller and the table.
    unsafe {
        let p = block.add(at);
        match kind {
            Kind::Bool => f64::from(p.read()),
            Kind::U32 => f64::from(p.cast::<u32>().read_unaligned()),
            Kind::I32 => f64::from(p.cast::<i32>().read_unaligned()),
            Kind::F32 => f64::from(p.cast::<f32>().read_unaligned()),
        }
    }
}

/// Writes a field of a settings block.
///
/// # Safety
/// As [`read`], and the block writable.
unsafe fn write(block: *mut u8, at: usize, kind: Kind, v: f64) {
    // SAFETY: inside the block, by the caller and the table.
    unsafe {
        let p = block.add(at);
        match kind {
            Kind::Bool => p.write(u8::from(v != 0.0)),
            Kind::U32 => p.cast::<u32>().write_unaligned(v as u32),
            Kind::I32 => p.cast::<i32>().write_unaligned(v as i32),
            Kind::F32 => p.cast::<f32>().write_unaligned(v as f32),
        }
    }
}

/// The value an option has in a settings block; `None` for one of the
/// layer's own options.
///
/// # Safety
/// As [`read`].
unsafe fn get(block: *const u8, target: Target) -> Option<f64> {
    // SAFETY: the caller's block; the offsets lie inside it (the table).
    unsafe {
        match target {
            Target::Field { at, kind } => Some(read(block, at, kind)),
            Target::OutputSize { width_at, height_at } => Some(size(
                read(block, width_at, Kind::U32) as u32,
                read(block, height_at, Kind::U32) as u32,
            )),
            Target::UpscalerScale
            | Target::Reflex
            | Target::FrameWarp
            | Target::FrameWarpReach
            | Target::Upscaler
            | Target::Sharpening
            | Target::Exposure
            | Target::FrameGeneration
            | Target::FrameGenerator
            | Target::TextureDetail
            | Target::NvapiCvv
            | Target::DlssRr
            | Target::FirstPerson
            | Target::Fov(_)
            | Target::Language
            | Target::DrawScale
            | Target::CrowdDensity
            | Target::TrafficDensity => None,
        }
    }
}

/// Puts an option's value into a settings block; nothing for one of the
/// layer's own options.
///
/// # Safety
/// As [`write`].
unsafe fn put(block: *mut u8, target: Target, v: f64) {
    // SAFETY: the caller's block; the offsets lie inside it (the table).
    unsafe {
        match target {
            Target::Field { at, kind } => write(block, at, kind, v),
            Target::OutputSize { width_at, height_at } => {
                let (w, h) = size_of(v);
                write(block, width_at, Kind::U32, f64::from(w));
                write(block, height_at, Kind::U32, f64::from(h));
                // When rendering below 4K (e.g. 2560x1440 or 1920x1080 on Series X), enable
                // the title's legacy 4K UI layout flag (+0x638) and size (+0x63C/+0x640) so
                // HUD/menus scale properly and match the patched UI memory pool (Issues #7, #14).
                if (w, h) != (3840, 2160) {
                    write(block, 0x638, Kind::Bool, 1.0);
                    write(block, 0x63C, Kind::U32, 3840.0);
                    write(block, 0x640, Kind::U32, 2160.0);
                }
            }
            Target::UpscalerScale
            | Target::Reflex
            | Target::FrameWarp
            | Target::FrameWarpReach
            | Target::Upscaler
            | Target::Sharpening
            | Target::Exposure
            | Target::FrameGeneration
            | Target::FrameGenerator
            | Target::TextureDetail
            | Target::NvapiCvv
            | Target::DlssRr
            | Target::FirstPerson
            | Target::Fov(_)
            | Target::Language
            | Target::DrawScale
            | Target::CrowdDensity
            | Target::TrafficDensity => {}
        }
    }
}

/// The title's fields the draw distance scale moves ([`Target::DrawScale`]).
fn is_draw_scale_controlled(key: &str) -> bool {
    matches!(key, "lod_scale" | "grass_lod" | "small_cull_threshold")
}

/// The draw distance scale this run writes, if any.
fn draw_scale_value(opts: &[Opt]) -> Option<f64> {
    opts.iter().find(|o| o.def.target == Target::DrawScale).and_then(Opt::written)
}

/// The value draw scale `scale` makes of field `key` whose title value is `base`.
fn draw_scaled(key: &str, base: f64, scale: f64) -> f64 {
    match key {
        "lod_scale" if base > 0.0 => (base * scale).clamp(0.15, 4.0),
        "grass_lod" if base > 0.0 => (base * scale).clamp(0.10, 4.0),
        "small_cull_threshold" if scale < 1.0 => {
            if base > 0.0 {
                (base / scale).min(4.0)
            } else {
                ((1.0 - scale) * 2.5).clamp(0.0, 4.0)
            }
        }
        _ => base,
    }
}

/// Scales the draw-distance fields not set on their own rows (`lod_scale`,
/// `grass_lod`, and inversely `small_cull_threshold` below 1.0) from the
/// title's values, or puts the title's back when `scale` is `None`. The
/// world LOD scale is held at the scaled value ([`lod_scale_once`]) as an
/// explicit `lod_scale` is.
///
/// # Safety
/// `block` must be a writable settings block of [`BLOCK_SIZE`] bytes.
unsafe fn apply_draw_scale(block: *mut u8, opts: &[Opt], scale: Option<f64>) {
    for o in opts {
        if !is_draw_scale_controlled(o.def.key) || o.written().is_some() {
            continue;
        }
        let Some(base) = o.title else {
            continue;
        };
        let val = scale.map_or(base, |s| draw_scaled(o.def.key, base, s));
        if o.def.key == "lod_scale" {
            lod_want(scale.map(|_| val));
        }
        // SAFETY: `o.def.target` is a field of the table, inside `block` (the caller's).
        unsafe { put(block, o.def.target, val) };
    }
}

/// At the entry of `frame_settings_mgr_apply(manager, block, flag)`: our
/// values into `block`, which the title is about to make current; the
/// title's own values read from it first where ours are not in it.
///
/// # Safety
/// `block` must be the title's settings block, [`BLOCK_SIZE`] bytes,
/// writable, and not read by another thread meanwhile.
pub unsafe fn applying(block: *mut u8) {
    // The in-game Vibration & Haptics Strength (0..=10), whether or not a
    // setting of ours is written.
    // SAFETY: caller's settings block, BLOCK_SIZE bytes.
    let strength = unsafe { block.add(0x230).cast::<u32>().read_unaligned() };
    crate::modules::gameinput::set_feedback_strength(strength);
    let mut guard = state();
    let Some(s) = guard.as_mut() else { return };
    // SAFETY: caller's writable settings block.
    unsafe { applying_state(s, block) };
}

unsafe fn applying_state(s: &mut State, block: *mut u8) {
    let first = !s.applied;
    s.applied = true;
    let draw_scale = draw_scale_value(&s.opts);
    let upscaler_active = s
        .opts
        .iter()
        .any(|o| o.def.target == Target::Upscaler && o.written().is_some_and(|v| v > 0.0));
    let mut ours = Vec::new();
    let mut frame_rate_over_30 = false;
    let mut sync_interval_written = false;
    let mut sync_interval_target = None;
    for o in &mut s.opts {
        if o.def.key == "sync_interval" {
            sync_interval_target = Some(o.def.target);
            sync_interval_written = o.written().is_some();
        }
        if o.def.key == "frame_rate" {
            let cap = o.written().map(|v| v.round() as u32);
            frame_rate_over_30 = cap.is_some_and(|fps| fps > 30);
            larp_gpu::frame::apply_live_fps(cap);
        }
        if o.def.key == "lod_scale" {
            lod_want(o.written());
        }
        // SAFETY: the caller's block.
        let Some(was) = (unsafe { get(block, o.def.target) }) else {
            continue;
        };
        if first {
            o.title = Some(was);
        }
        match o.written() {
            // (a field the draw scale moves keeps the title's value it was
            // scaled from, not the scaled one the block holds since)
            None => {
                if o.title.is_none() || !(draw_scale.is_some() && is_draw_scale_controlled(o.def.key)) {
                    o.title = Some(was);
                }
            }
            Some(v) => {
                if o.def.key == "taa"
                    && v == 0.0
                    && upscaler_active
                    && std::env::var("LARP_ALLOW_TAA_OFF").as_deref() != Ok("1")
                {
                    static GUARDED: std::sync::Once = std::sync::Once::new();
                    GUARDED.call_once(|| {
                        tracing::info!(
                            "taa=0 guarded while upscaler active; set LARP_ALLOW_TAA_OFF=1 to override"
                        );
                    });
                    continue;
                }
                // SAFETY: as above, and writable (the caller).
                unsafe { put(block, o.def.target, v) };
                if first {
                    ours.push(format!(
                        "{} {} (the title's {})",
                        o.def.key,
                        o.number(v),
                        o.number(was)
                    ));
                }
                if o.def.env == Some("LARP_FRAME_RATE") && o.env.is_some() && was != v {
                    println!(
                        "frame rate     the title's settings held a cap of {was} frames a second: made {v} (LARP_FRAME_RATE)"
                    );
                }
            }
        }
    }
    // Issue #14: On Xbox Series profiles the title's default `video.vSync` (sync_interval,
    // +0x664) is 2 (half-refresh 30 FPS). When the user raises frame_rate above 30 without
    // explicitly pinning sync_interval, drop sync_interval to 0 (matching tearing=true flip-model
    // presentation) so the title does not quantize frames to 33.3 ms / 66.7 ms (20 FPS snap).
    if frame_rate_over_30 && !sync_interval_written {
        if let Some(target) = sync_interval_target {
            // SAFETY: caller's writable settings block; target offset is verified in the table.
            let was = unsafe { get(block, target) };
            if was.is_some_and(|w| w > 0.0) {
                // SAFETY: as above.
                unsafe { put(block, target, 0.0) };
                if first {
                    ours.push(format!("sync_interval 0 (the title's {})", was.unwrap_or(2.0) as u32));
                }
            }
        }
    }
    if let Some(scale) = draw_scale {
        // SAFETY: the caller's block, writable.
        unsafe { apply_draw_scale(block, &s.opts, Some(scale)) };
        if first {
            ours.push(format!("draw_scale {}%", (scale * 100.0).round() as u32));
        }
    }
    if first {
        println!(
            "settings       the title's first settings apply: {}",
            if ours.is_empty() {
                "nothing of ours in it".to_owned()
            } else {
                format!("ours put in: {}", ours.join(", "))
            }
        );
    }
}

/// At the entry of `frame_settings_mgr_update(manager)`, in a diagnostics
/// build: counted.
///
/// # Safety
/// `manager` must be the title's settings manager.
#[cfg(feature = "diagnostics")]
pub unsafe fn updating(manager: usize) {
    // SAFETY: the caller's.
    unsafe { count::entered(manager) };
}

/// At the entry of `frame_settings_mgr_needs_update(manager)`: a change
/// waiting to take effect in this run goes to the manager's set in a copy
/// of its current block, unless the manager holds a pending or a
/// restart-pending block of its own (then at a later frame).
///
/// The place is the title's: the manager's update is a node of a job
/// graph the title begins every frame, and this function is the node's
/// condition. With the settings file idle and nothing pending it answers
/// no and the update is not entered, which is every frame of the world;
/// the update itself is no place to hand a change over. The condition is
/// asked every frame, after the frame before's run of the graph was waited
/// for and before this one's update can be queued, so the set races with
/// no update, and its answer then has the pending flag the set raised:
/// the update commits the change in the same frame. A change of the
/// restart list needs no update (`larp_game::settings::When::Reset`).
///
/// The frame's ask is also where the world LOD scale is held
/// ([`lod_scale_once`]): before any return, so a frame that hands nothing
/// over still corrects the scale the title's LOD start-up or its
/// subsystem init has replaced.
///
/// # Safety
/// `manager` must be the title's settings manager, at the entry of its
/// update's condition.
pub unsafe fn asking(manager: usize) {
    hold::frame(LOD_WANT.load(Ordering::Relaxed));
    // SAFETY: caller's settings manager at the entry of its update condition.
    unsafe { hand_over(manager, reset_ready()) };
    lod_scale_once();
}

/// [`asking`]'s hand-over of queued changes to the title's settings manager.
/// Changes that trigger a renderer reset (`When::Reset`) remain queued until
/// `reset_ready` is true (render phases built), avoiding a null deref at
/// `+0x577d480` if changed before world entry.
///
/// # Safety
/// As [`asking`].
unsafe fn hand_over(manager: usize, reset_ready: bool) {
    #[cfg(feature = "diagnostics")]
    count::asked();
    if !QUEUED.load(Ordering::Acquire) {
        return;
    }
    #[cfg(feature = "diagnostics")]
    count::waiting();
    let mut guard = state();
    let Some(s) = guard.as_mut() else { return };
    let Some(m) = s.manager else { return };
    // SAFETY: the manager's flag bytes (the caller; offsets of the table).
    let busy = unsafe {
        ((manager + m.pending_flag_at) as *const u8).read() != 0
            || ((manager + m.restart_flag_at) as *const u8).read() != 0
    };
    if busy {
        #[cfg(feature = "diagnostics")]
        count::held();
        return;
    }
    // Aligned as the title's own blocks; a copy the title only reads.
    let mut copy = vec![0u128; BLOCK_SIZE.div_ceil(16)];
    let block = copy.as_mut_ptr().cast::<u8>();
    // SAFETY: the manager's current block, BLOCK_SIZE bytes; written only
    // on this thread (by the apply).
    unsafe {
        std::ptr::copy_nonoverlapping((manager + m.current_at) as *const u8, block, BLOCK_SIZE)
    };
    let mut given = Vec::new();
    let mut waits = false;
    let mut redraw_scale = false;
    let mut live_frame_rate = None;
    for o in &mut s.opts {
        if !reset_ready && o.def.when == When::Reset && o.queued.is_some() {
            waits = true;
            continue;
        }
        let Some(pick) = o.queued.take() else {
            continue;
        };
        o.running = pick;
        if o.def.key == "frame_rate" {
            // Default restores title pacing, even when the block contains a numeric cap.
            live_frame_rate = Some(o.written().map(|v| v.round() as u32));
        }
        if o.def.target == Target::DrawScale {
            redraw_scale = true;
            given.push(format!("draw_scale={}", pick.map_or("default", |i| o.def.choices[i].text)));
        } else if o.def.target.in_block()
            && !o.no_level()
            && let Some(v) = pick.map(|i| o.def.choices[i].value).or(o.title)
        {
            // SAFETY: our copy, BLOCK_SIZE bytes.
            unsafe { put(block, o.def.target, v) };
            given.push(format!("{}={}", o.def.key, o.number(v)));
            if is_draw_scale_controlled(o.def.key) {
                if o.def.key == "lod_scale" {
                    lod_want(o.written());
                }
                redraw_scale |= pick.is_none();
            }
        }
    }
    if redraw_scale {
        let scale = draw_scale_value(&s.opts);
        // SAFETY: our copy, BLOCK_SIZE bytes.
        unsafe { apply_draw_scale(block, &s.opts, scale) };
    }
    QUEUED.store(waits, Ordering::Release);
    drop(guard);
    if let Some(fps) = live_frame_rate {
        larp_gpu::frame::apply_live_fps(fps);
    }
    if given.is_empty() {
        return;
    }
    // SAFETY: the manager's vtable and its set slot (the table); the set
    // reads the copy (frame_settings_copy into its pending block) and does
    // not keep it.
    let changed = unsafe {
        let vtable = *(manager as *const usize);
        let set: extern "system" fn(usize, usize) -> u8 =
            std::mem::transmute(*((vtable + m.set_slot) as *const usize));
        set(manager, block as usize)
    };
    #[cfg(feature = "diagnostics")]
    count::given(changed & 1 != 0);
    println!(
        "settings       given at once to the title's settings manager ({}): {}{}",
        thread(),
        given.join(", "),
        if changed & 1 != 0 {
            ""
        } else {
            "; it took no change"
        }
    );
    drop(copy);
}

/// The calling thread, for the log.
fn thread() -> String {
    // SAFETY: a plain query.
    let id = unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() };
    format!("thread {id}")
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use super::env_with;

    #[test]
    fn lod_hold_restores_the_requested_scale_after_title_resets() {
        let requested = 0.75_f32.to_bits();
        let mut scale = 1.0_f32.to_bits();
        let address = std::ptr::addr_of_mut!(scale) as usize;
        assert_eq!(super::lod_hold(requested, address), Some(1.0_f32.to_bits()));
        assert_eq!(scale, requested);
        assert_eq!(super::lod_hold(requested, address), None);
        scale = 0;
        assert_eq!(super::lod_hold(requested, address), Some(0));
        assert_eq!(scale, requested);
        assert_eq!(super::lod_hold(0, address), None);
    }

    #[test]
    fn launcher_lod_override_uses_the_supported_fractions() {
        let lod = SETTINGS.iter().find(|s| s.key == "lod_scale").unwrap();
        for (text, value) in [("0.75", 0.75), ("0.5", 0.5)] {
            assert_eq!(env_with(lod, |name| {
                assert_eq!(name, "LARP_LOD_SCALE");
                Some(text.to_owned())
            }), Some((text.to_owned(), value)));
        }
        assert_eq!(env_with(lod, |_| Some("0.65".to_owned())), None);
        let frame_rate = SETTINGS.iter().find(|s| s.key == "frame_rate").unwrap();
        assert_eq!(env_with(frame_rate, |_| Some("123".to_owned())), Some(("123".to_owned(), 123.0)));
        assert_eq!(env_with(frame_rate, |_| Some("123.5".to_owned())), None);
    }

    use larp_game::settings::{BLOCK_SIZE, SETTINGS, Target};

    use super::{Opt, Pick, State, applying, draw_scaled, env_override, file, get, menu, parse_scale_env, put, state, sync};

    /// The title's first [`applying`] of a block holding its own `taa`:
    /// with `taa` at default the block keeps the title's value (nothing of
    /// ours goes in); an explicit 0, 1 or 2 is written over it. Either way
    /// the title's value is read first. The only test of this module that
    /// sets [`super::STATE`].
    #[test]
    fn taa_at_default_leaves_the_titles_value_untouched() {
        let taa = SETTINGS
            .iter()
            .find(|s| s.key == "taa")
            .expect("setting exists");
        let values: Vec<f64> = taa.choices.iter().map(|c| c.value).collect();
        assert_eq!(values, [0.0, 1.0, 2.0]);
        // Non-zero title value (`1` or `2` depending on profile).
        const TITLE: f64 = 2.0;
        // With `taa` at `pick`: the block's `taa` after the apply, and the
        // title's value as read.
        let apply = |pick: Pick| {
            *state() = Some(State {
                path: PathBuf::new(),
                file: file::File::parse(""),
                opts: vec![Opt {
                    def: taa,
                    wanted: pick,
                    running: pick,
                    queued: None,
                    title: None,
                    env: None,
                    env_locked: false,
                }],
                menu: menu::Menu::default(),
                sync: sync::SyncLog::new(Path::new(""), false),
                manager: None,
                live: false,
                applied: false,
            });
            let mut copy = vec![0u128; BLOCK_SIZE.div_ceil(16)];
            let block = copy.as_mut_ptr().cast::<u8>();
            // SAFETY: our copy, BLOCK_SIZE bytes, on this thread only.
            let after = unsafe {
                put(block, taa.target, TITLE);
                applying(block);
                get(block, taa.target)
            };
            let title = state().take().and_then(|s| s.opts[0].title);
            (after, title)
        };
        assert_eq!(apply(None), (Some(TITLE), Some(TITLE)));
        for (i, c) in taa.choices.iter().enumerate() {
            assert_eq!(apply(Some(i)), (Some(c.value), Some(TITLE)), "taa {}", c.text);
        }
    }

    #[test]
    fn a_hidden_quality_field_is_written_only_over_one_of_its_levels() {
        for key in larp_game::settings::HIDDEN_QUALITY {
            let def = SETTINGS.iter().find(|s| s.key == key).expect(key);
            let opt = |title| Opt {
                def,
                wanted: Some(3),
                running: Some(3),
                queued: None,
                title,
                env: None,
                env_locked: false,
            };
            for own in [None, Some(0.0), Some(1.0), Some(2.0), Some(3.0)] {
                assert_eq!(opt(own).written(), Some(3.0), "{key} over {own:?}");
            }
            for own in [-1.0, 4.0, 640.0] {
                assert_eq!(opt(Some(own)).written(), None, "{key} over {own}");
            }
        }
    }

    #[test]
    fn draw_scale_moves_distances_and_culling_and_parses_percentages() {
        assert!((draw_scaled("lod_scale", 1.0, 0.5) - 0.5).abs() < 1e-9);
        assert_eq!(draw_scaled("lod_scale", 1.0, 0.1), 0.15, "clamped");
        assert_eq!(draw_scaled("lod_scale", 0.0, 0.5), 0.0, "a zero base is left");
        assert!((draw_scaled("grass_lod", 2.0, 1.5) - 3.0).abs() < 1e-9);
        assert!((draw_scaled("small_cull_threshold", 1.0, 0.5) - 2.0).abs() < 1e-9);
        assert!((draw_scaled("small_cull_threshold", 0.0, 0.6) - 1.0).abs() < 1e-9);
        assert_eq!(draw_scaled("small_cull_threshold", 1.0, 1.25), 1.0, "only below 100%");
        assert_eq!(draw_scaled("taa", 1.0, 0.5), 1.0);
        assert_eq!(parse_scale_env("75%", 0.2, 1.5), Some(0.75));
        assert_eq!(parse_scale_env(" 1.25 ", 0.2, 1.5), Some(1.25));
        assert_eq!(parse_scale_env("10%", 0.2, 1.5), None);
        assert_eq!(parse_scale_env("0%", 0.0, 1.5), Some(0.0));
        assert_eq!(parse_scale_env("lots", 0.0, 1.5), None);
    }

    #[test]
    fn larp_set_key_overrides_field_settings_only() {
        let field_setting = SETTINGS
            .iter()
            .find(|s| s.env.is_none() && matches!(s.target, Target::Field { .. }) && s.choices.len() >= 2)
            .expect("table has a field setting without a dedicated env var");
        let expected_var = format!("LARP_SET_{}", field_setting.key.to_ascii_uppercase());
        let choice = &field_setting.choices[1];

        let mut seen_var = None;
        let resolved = env_override(field_setting, |name| {
            seen_var = Some(name.to_owned());
            Some(format!(" {} ", choice.text.to_ascii_uppercase()))
        });
        assert_eq!(seen_var.as_deref(), Some(expected_var.as_str()));
        assert_eq!(resolved, Some((choice.text.to_ascii_uppercase(), choice.value)));

        // "default" or invalid choices do not produce an env override.
        assert_eq!(env_override(field_setting, |_| Some("default".to_owned())), None);
        assert_eq!(env_override(field_setting, |_| Some("not_a_valid_choice".to_owned())), None);

        // Non-field targets ignore LARP_SET_<KEY>.
        if let Some(non_field) = SETTINGS
            .iter()
            .find(|s| !matches!(s.target, Target::Field { .. }) && !s.choices.is_empty())
        {
            assert_eq!(
                env_override(non_field, |_| Some(non_field.choices[0].text.to_owned())),
                None
            );
        }
    }

    #[test]
    fn launcher_sync_unlocks_env_seeded_opt_and_writes_f10_sync_json() {
        let fg = SETTINGS
            .iter()
            .find(|s| s.key == "frame_generation")
            .expect("frame_generation setting");
        let idx_2x = fg.choices.iter().position(|c| c.text == "2x").expect("2x choice");
        let idx_4x = fg.choices.iter().position(|c| c.text == "4x").expect("4x choice");

        let dir = std::env::temp_dir().join(format!(
            "minixs-settings-sync-test-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let settings_path = dir.join("title").join("settings.ini");
        std::fs::create_dir_all(settings_path.parent().unwrap()).expect("create test title dir");
        let sync_path = dir.join("f10-sync.json");

        // Legacy (env_locked = true): locked by env.
        let locked_opt = Opt {
            def: fg,
            wanted: None,
            running: None,
            queued: None,
            title: None,
            env: Some(("2x".to_owned(), fg.choices[idx_2x].value)),
            env_locked: true,
        };
        assert!(locked_opt.is_env_locked());

        // Launcher sync (env_locked = false): seeded from env, editable in F10, writes f10-sync.json.
        let mut s = State {
            path: settings_path.clone(),
            file: file::File::parse(""),
            opts: vec![Opt {
                def: fg,
                wanted: Some(idx_2x),
                running: Some(idx_2x),
                queued: None,
                title: None,
                env: Some(("2x".to_owned(), fg.choices[idx_2x].value)),
                env_locked: false,
            }],
            menu: menu::Menu::default(),
            sync: sync::SyncLog::with_path(sync_path.clone(), true),
            manager: None,
            live: false,
            applied: false,
        };
        assert!(!s.opts[0].is_env_locked());
        menu::change(&mut s, 0, Some(idx_4x));
        assert!(s.opts[0].env.is_none());
        assert_eq!(s.opts[0].wanted, Some(idx_4x));
        let ini = std::fs::read_to_string(&settings_path).expect("settings.ini written");
        assert!(ini.contains("frame_generation = 4x"), "unexpected ini: {ini}");
        let json = std::fs::read_to_string(&sync_path).expect("f10-sync.json written");
        assert!(json.contains("\"version\": 1"), "unexpected json: {json}");
        assert!(json.contains("\"frame_generation\": \"4x\""), "unexpected json: {json}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sync_interval_zero_writes_zero_and_is_not_overridden_by_frame_rate() {
        let sync_def = SETTINGS.iter().find(|s| s.key == "sync_interval").expect("sync_interval");
        let fps_def = SETTINGS.iter().find(|s| s.key == "frame_rate").expect("frame_rate");
        let idx_0 = sync_def.choices.iter().position(|c| c.text == "0").expect("0 choice");
        let idx_60 = fps_def.choices.iter().position(|c| c.text == "60").expect("60 choice");

        let mut s = State {
            path: PathBuf::new(),
            file: file::File::parse("sync_interval = 0\nframe_rate = 60\n"),
            opts: vec![
                Opt {
                    def: sync_def,
                    wanted: Some(idx_0),
                    running: Some(idx_0),
                    queued: None,
                    title: None,
                    env: None,
                    env_locked: false,
                },
                Opt {
                    def: fps_def,
                    wanted: Some(idx_60),
                    running: Some(idx_60),
                    queued: None,
                    title: None,
                    env: None,
                    env_locked: false,
                },
            ],
            menu: menu::Menu::default(),
            sync: sync::SyncLog::new(Path::new(""), false),
            manager: None,
            live: false,
            applied: false,
        };
        assert_eq!(s.opts[0].written(), Some(0.0));

        let mut block = vec![0u8; BLOCK_SIZE];
        // Pre-seed title's default sync_interval = 2 at +0x664.
        // SAFETY: block has BLOCK_SIZE bytes and sync_def.target is in bounds.
        unsafe { put(block.as_mut_ptr(), sync_def.target, 2.0) };
        unsafe { super::applying_state(&mut s, block.as_mut_ptr()) };

        let written = unsafe { get(block.as_ptr().cast_mut(), sync_def.target) };
        assert_eq!(written, Some(0.0));
    }

    #[test]
    fn frame_rate_over_30_with_unset_sync_interval_writes_zero_and_respects_explicit_one() {
        let sync_def = SETTINGS.iter().find(|s| s.key == "sync_interval").expect("sync_interval");
        let fps_def = SETTINGS.iter().find(|s| s.key == "frame_rate").expect("frame_rate");
        let idx_1 = sync_def.choices.iter().position(|c| c.text == "1").expect("1 choice");
        let idx_60 = fps_def.choices.iter().position(|c| c.text == "60").expect("60 choice");

        let make_state = |sync_choice: Option<usize>| State {
            path: PathBuf::new(),
            file: file::File::parse("frame_rate = 60\n"),
            opts: vec![
                Opt {
                    def: sync_def,
                    wanted: sync_choice,
                    running: sync_choice,
                    queued: None,
                    title: None,
                    env: None,
                    env_locked: false,
                },
                Opt {
                    def: fps_def,
                    wanted: Some(idx_60),
                    running: Some(idx_60),
                    queued: None,
                    title: None,
                    env: None,
                    env_locked: false,
                },
            ],
            menu: menu::Menu::default(),
            sync: sync::SyncLog::new(Path::new(""), false),
            manager: None,
            live: false,
            applied: false,
        };

        let mut block = vec![0u8; BLOCK_SIZE];
        unsafe { put(block.as_mut_ptr(), sync_def.target, 2.0) };
        let mut s_unset = make_state(None);
        unsafe { super::applying_state(&mut s_unset, block.as_mut_ptr()) };
        assert_eq!(unsafe { get(block.as_ptr(), sync_def.target) }, Some(0.0));

        unsafe { put(block.as_mut_ptr(), sync_def.target, 2.0) };
        let mut s_one = make_state(Some(idx_1));
        unsafe { super::applying_state(&mut s_one, block.as_mut_ptr()) };
        assert_eq!(unsafe { get(block.as_ptr(), sync_def.target) }, Some(1.0));
    }

    #[test]
    fn taa_zero_is_guarded_when_upscaler_active() {
        let taa_def = SETTINGS.iter().find(|s| s.key == "taa").expect("taa");
        let up_def = SETTINGS.iter().find(|s| s.key == "upscaler").expect("upscaler");
        let idx_taa_off = taa_def.choices.iter().position(|c| c.value == 0.0).expect("taa 0");
        let idx_dlss = up_def.choices.iter().position(|c| c.value > 0.0).expect("active upscaler");

        let mut s = State {
            path: PathBuf::new(),
            file: file::File::parse("taa = 0\nupscaler = dlss\n"),
            opts: vec![
                Opt {
                    def: taa_def,
                    wanted: Some(idx_taa_off),
                    running: Some(idx_taa_off),
                    queued: None,
                    title: None,
                    env: None,
                    env_locked: false,
                },
                Opt {
                    def: up_def,
                    wanted: Some(idx_dlss),
                    running: Some(idx_dlss),
                    queued: None,
                    title: None,
                    env: None,
                    env_locked: false,
                },
            ],
            menu: menu::Menu::default(),
            sync: sync::SyncLog::new(Path::new(""), false),
            manager: None,
            live: false,
            applied: false,
        };
        let mut block = vec![0u8; BLOCK_SIZE];
        unsafe { put(block.as_mut_ptr(), taa_def.target, 1.0) };
        unsafe { super::applying_state(&mut s, block.as_mut_ptr()) };
        assert_eq!(unsafe { get(block.as_ptr(), taa_def.target) }, Some(1.0));
    }
}
