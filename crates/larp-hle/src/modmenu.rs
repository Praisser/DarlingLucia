//! Native D3D12 in-game Mod Menu for DarlingLucia v2.
//!
//! Toggled with `F4` (`0x73`) or `Insert` (`0x2D`), hidden with `F8` (`0x77`) or `Esc`.
//! Rendered once per state change via Windows GDI into an RGBA buffer and composited over
//! the live swapchain frame through `larp_gpu::overlay::show_painted`. When closed, the
//! overlay takes zero GPU time and only checks one hotkey edge per poll.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::modules::gameinput::mouse::{self, AutoCenterMode, Profile};
use crate::settings::{BACK, CONFIRM, DOWN, LEFT, RIGHT, UP};

mod aile;
mod gameplay;
mod preferences;
use aile::{Entry, Tab};
use preferences::{HIDE_KEYS, KEYS, Preferences, SCALE_LABELS};

const VK_F8: u8 = 0x77;
const VK_NUMPAD2: u8 = 0x62;
const VK_NUMPAD4: u8 = 0x64;
const VK_NUMPAD5: u8 = 0x65;
const VK_NUMPAD6: u8 = 0x66;
const VK_NUMPAD8: u8 = 0x68;
const VK_BACKSPACE: u8 = 0x08;
const VK_P: u8 = 0x50;
const VK_SLASH: u8 = 0xBF;

const REPEAT_AFTER: Duration = Duration::from_millis(320);
const REPEAT_EVERY: Duration = Duration::from_millis(85);
const MAX_VISIBLE: usize = 11;
const MAX_ACTIVITY: usize = 32;

const SENS_STEPS: &[f32] = &[0.25, 0.50, 0.75, 1.00, 1.25, 1.50, 2.00, 2.50, 3.00];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    Main,
    Aile(Tab),
    Visuals,
    Camera,
    SkipQol,
    Mods,
    Recipes,
    Favorites,
    ActivityLog,
    Settings,
}

impl Page {
    fn title(self) -> &'static str {
        match self {
            Self::Main => "All categories",
            Self::Aile(tab) => tab.label(),
            Self::Visuals => "Visuals & performance",
            Self::Camera => "Camera & controls",
            Self::SkipQol => "Quality of life",
            Self::Mods => "Native mod files",
            Self::Recipes => "Custom presets",
            Self::Favorites => "Favorites",
            Self::ActivityLog => "Activity",
            Self::Settings => "Overlay settings",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActionId {
    OpenPage(Page),
    Gameplay(Tab, Entry),
    TogglePerfHud,
    FrameCap,
    LodScale,
    ToggleFirstPerson,
    ToggleMnk,
    ToggleMouseCamera,
    StepSensitivity,
    ToggleInvertY,
    CycleAutoCenter,
    ToggleControlsProfile,
    ToggleSkipBink,
    ResetControls,
    CyclePosition,
    CycleOpacity,
    CycleScale,
    CycleHotkey,
    ToggleController,
    ToggleAdult,
    CycleQuickHide,
    ResetPreferences,
    ClearFavorites,
    Recipe(RecipeAction),
    InfoOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecipeAction {
    FrameCap(u32),
    FirstPerson(bool),
    PerformanceHud(bool),
    SkipMovies(bool),
}

impl RecipeAction {
    fn parse(value: &str) -> Option<Self> {
        let (key, value) = value.trim().split_once(':')?;
        let value = value.trim();
        let on = || match value { "on" => Some(true), "off" => Some(false), _ => None };
        match key.trim() {
            "frame-cap" => match value.parse().ok()? { fps @ (30 | 40 | 60) => Some(Self::FrameCap(fps)), _ => None },
            "first-person" => Some(Self::FirstPerson(on()?)),
            "performance-hud" => Some(Self::PerformanceHud(on()?)),
            "skip-movies" => Some(Self::SkipMovies(on()?)),
            _ => None,
        }
    }

    fn apply(self) -> Result<(), &'static str> {
        match self {
            Self::FrameCap(fps) => { crate::settings::test_set_frame_cap(0, Some(fps))?; }
            Self::FirstPerson(on) => crate::firstperson::set(on),
            Self::PerformanceHud(on) => {
                if larp_gpu::overlay::perf::visible() != on { larp_gpu::overlay::perf::toggle(); }
            }
            Self::SkipMovies(on) => crate::modules::files::set_skip_bink_live(on),
        }
        Ok(())
    }
}

const SEARCH_ACTIONS: &[ActionId] = &[
    ActionId::TogglePerfHud, ActionId::FrameCap, ActionId::ToggleFirstPerson, ActionId::ToggleMnk,
    ActionId::ToggleMouseCamera, ActionId::StepSensitivity, ActionId::ToggleInvertY, ActionId::CycleAutoCenter,
    ActionId::ToggleControlsProfile, ActionId::ToggleSkipBink, ActionId::ResetControls, ActionId::CyclePosition,
    ActionId::CycleOpacity, ActionId::ClearFavorites, ActionId::CycleScale, ActionId::CycleHotkey,
    ActionId::ToggleController, ActionId::ToggleAdult, ActionId::CycleQuickHide, ActionId::ResetPreferences,
];

fn data_file(name: &str) -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("LARP_DATA_DIR")?).join(name))
}

fn load_recipes() -> Vec<(String, RecipeAction)> {
    let Some(path) = data_file("mod-menu-presets.ini") else { return Vec::new() };
    let Ok(contents) = std::fs::read_to_string(path) else { return Vec::new() };
    contents.lines().filter_map(|line| {
        let (title, action) = line.split_once('=')?;
        let title = title.trim();
        if title.is_empty() || title.starts_with(['#', ';']) || title.chars().count() > 64 { return None; }
        Some((title.to_owned(), RecipeAction::parse(action)?))
    }).take(32).collect()
}

#[derive(Debug, Clone)]
struct RowItem {
    id: ActionId,
    label: String,
    right: String,
    description: String,
    is_submenu: bool,
    active_on: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MenuPos {
    Left,
    Center,
    Right,
}

impl MenuPos {
    fn label(self) -> &'static str {
        match self {
            Self::Left => "Left",
            Self::Center => "Center",
            Self::Right => "Right",
        }
    }

    fn next(self) -> Self {
        match self {
            Self::Left => Self::Center,
            Self::Center => Self::Right,
            Self::Right => Self::Left,
        }
    }
}

struct MenuState {
    open: bool,
    swallow_after_close: bool,
    page: Page,
    cursor: usize,
    scroll: usize,
    held_toggle: bool,
    held_hide: bool,
    held_fav: bool,
    held_slash: bool,
    held_quick_hide: bool,
    held_nav: u32,
    repeat_at: Option<Instant>,
    favorites: Vec<ActionId>,
    activity: VecDeque<String>,
    pos: MenuPos,
    opacity_idx: usize,
    search_mode: bool,
    search_query: String,
    held_search_vk: u8,
    mods_cache: Vec<String>,
    recipes: Vec<(String, RecipeAction)>,
    prefs: Preferences,
}

impl Default for MenuState {
    fn default() -> Self {
        Self {
            open: false,
            swallow_after_close: false,
            page: Page::Main,
            cursor: 0,
            scroll: 0,
            held_toggle: false,
            held_hide: false,
            held_fav: false,
            held_slash: false,
            held_quick_hide: false,
            held_nav: 0,
            repeat_at: None,
            favorites: vec![ActionId::TogglePerfHud, ActionId::ToggleFirstPerson],
            activity: VecDeque::from(["Mod menu initialized (F4 / Insert).".to_owned()]),
            pos: MenuPos::Left,
            opacity_idx: 1, // 92%
            search_mode: false,
            search_query: String::new(),
            held_search_vk: 0,
            mods_cache: Vec::new(),
            recipes: Vec::new(),
            prefs: Preferences::default(),
        }
    }
}

fn enabled_by_env() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("DARLINGLUCIA_MOD_MENU")
            .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false" | "off" | "no"))
    })
}

static USES_F3: AtomicBool = AtomicBool::new(false);
static OPEN: AtomicBool = AtomicBool::new(false);
static HOTKEY_IDX: AtomicUsize = AtomicUsize::new(0);

fn state() -> &'static Mutex<MenuState> {
    static STATE: OnceLock<Mutex<MenuState>> = OnceLock::new();
    STATE.get_or_init(|| {
        let prefs = Preferences::load();
        USES_F3.store(prefs.uses_f3(), Ordering::Relaxed);
        HOTKEY_IDX.store(prefs.hotkey, Ordering::Relaxed);
        Mutex::new(MenuState { prefs, pos: prefs.pos, opacity_idx: prefs.opacity, ..MenuState::default() })
    })
}

pub(crate) fn is_open() -> bool {
    OPEN.load(Ordering::Acquire)
}

pub(crate) fn hotkey_vks() -> &'static [u8] {
    if !enabled_by_env() {
        return &[];
    }
    let _ = state();
    let idx = HOTKEY_IDX.load(Ordering::Relaxed);
    let mut prefs = Preferences::default();
    if idx < KEYS.len() {
        prefs.hotkey = idx;
    }
    prefs.menu_keys()
}

pub(crate) fn uses_f3() -> bool {
    if !enabled_by_env() { return false; }
    let _ = state();
    USES_F3.load(Ordering::Relaxed)
}

fn scan_mods_folder() -> Vec<String> {
    let mut found = Vec::new();
    let mut dirs = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(bin) = exe.parent()
    {
        dirs.push(bin.join("mods"));
        if let Some(root) = bin.parent() {
            dirs.push(root.join("mods"));
        }
    }
    for d in dirs {
        if let Ok(entries) = std::fs::read_dir(&d) {
            for e in entries.flatten() {
                let p = e.path();
                if p.is_file()
                    && p.extension()
                        .is_some_and(|x| x.eq_ignore_ascii_case("dll") || x.eq_ignore_ascii_case("asi"))
                {
                    let name = e.file_name().to_string_lossy().into_owned();
                    if !found.contains(&name) {
                        found.push(name);
                    }
                }
            }
        }
    }
    found.sort();
    found
}

pub(crate) fn tick_persistent() {
    if enabled_by_env() {
        gameplay::tick();
    }
}

/// Polled from `gameinput::menu_input`. Returns `true` when the Mod Menu is open
/// (or swallowing release keys right after closing) so the game receives no input.
pub(crate) fn input(held_actions: u32, keyboard_actions: u32, anything_held: bool, raw_vks: &[u8]) -> bool {
    if !enabled_by_env() {
        return false;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());

    let toggle_down = st.prefs.menu_key_down(raw_vks);
    let toggle_pressed = !st.held_toggle && toggle_down;
    st.held_toggle = toggle_down;

    let hide_down = raw_vks.contains(&VK_F8);
    let hide_pressed = !st.held_hide && hide_down;
    st.held_hide = hide_down;
    let slash_down = raw_vks.contains(&VK_SLASH);
    let slash_pressed = !st.held_slash && slash_down;
    st.held_slash = slash_down;
    let quick_hide = raw_vks.contains(&st.prefs.hide_key());
    let quick_pressed = quick_hide && !st.held_quick_hide;
    st.held_quick_hide = quick_hide;
    if quick_pressed && st.prefs.adult {
        st.prefs.adult = false;
        st.save_preferences();
        st.log_activity("NSFW visibility hidden");
        st.close();
        return true;
    }

    if toggle_pressed {
        if st.open {
            st.close();
        } else {
            st.open_menu();
        }
        return true;
    }

    if !st.open {
        if st.swallow_after_close {
            if !anything_held {
                st.swallow_after_close = false;
            }
            return true;
        }
        return false;
    }

    if hide_pressed {
        st.close();
        return true;
    }

    // Search mode (`/`).
    if st.search_mode {
        if raw_vks.contains(&0x1B) {
            st.search_mode = false;
            st.search_query.clear();
            st.cursor = 0;
            st.scroll = 0;
            st.redraw();
            return true;
        }
        let key = raw_vks.first().copied().unwrap_or(0);
        if key != 0 && key != st.held_search_vk {
            st.held_search_vk = key;
            if key == VK_BACKSPACE {
                st.search_query.pop();
            } else if key == 0x0D {
                st.search_mode = false;
            } else if (0x41..=0x5A).contains(&key) || (0x30..=0x39).contains(&key) || key == 0x20 {
                if st.search_query.len() < 24 {
                    st.search_query.push((key as char).to_ascii_lowercase());
                }
            }
            st.cursor = 0;
            st.scroll = 0;
            st.redraw();
        } else if key == 0 {
            st.held_search_vk = 0;
        }
        return true;
    }

    if slash_pressed {
        st.search_mode = true;
        st.search_query.clear();
        st.held_search_vk = VK_SLASH;
        st.redraw();
        return true;
    }

    // Favorite toggle (`P`).
    let fav_down = raw_vks.contains(&VK_P);
    let fav_pressed = !st.held_fav && fav_down;
    st.held_fav = fav_down;
    if fav_pressed {
        st.toggle_favorite_selected();
        st.redraw();
        return true;
    }

    // Map arrow keys + numpad + gamepad into navigation mask.
    let mut nav = (if st.prefs.controller { held_actions } else { keyboard_actions }) & (UP | DOWN | LEFT | RIGHT | CONFIRM | BACK);
    if raw_vks.contains(&VK_NUMPAD8) {
        nav |= UP;
    }
    if raw_vks.contains(&VK_NUMPAD2) {
        nav |= DOWN;
    }
    if raw_vks.contains(&VK_NUMPAD4) {
        nav |= LEFT;
    }
    if raw_vks.contains(&VK_NUMPAD6) {
        nav |= RIGHT;
    }
    if raw_vks.contains(&VK_NUMPAD5) {
        nav |= CONFIRM;
    }
    if raw_vks.contains(&VK_BACKSPACE) {
        nav |= BACK;
    }

    let now = Instant::now();
    let newly_pressed = nav & !st.held_nav;
    let mut fire = newly_pressed;
    let dirs = nav & (UP | DOWN | LEFT | RIGHT);
    if dirs == 0 {
        st.repeat_at = None;
    } else if newly_pressed & (UP | DOWN | LEFT | RIGHT) != 0 {
        st.repeat_at = Some(now + REPEAT_AFTER);
    } else if let Some(at) = st.repeat_at
        && now >= at
    {
        fire |= dirs;
        st.repeat_at = Some(now + REPEAT_EVERY);
    }
    st.held_nav = nav;

    if fire != 0 {
        st.handle_nav(fire);
    }
    true
}

impl MenuState {
    fn open_menu(&mut self) {
        self.open = true;
        OPEN.store(true, Ordering::Release);
        self.page = Page::Main;
        self.cursor = 0;
        self.scroll = 0;
        self.search_mode = false;
        self.search_query.clear();
        self.mods_cache = scan_mods_folder();
        self.recipes = load_recipes();
        tracing::info!(target: "aile_menu", event = "open");
        self.redraw();
    }

    fn close(&mut self) {
        self.open = false;
        OPEN.store(false, Ordering::Release);
        self.swallow_after_close = true;
        self.search_mode = false;
        self.search_query.clear();
        tracing::info!(target: "aile_menu", event = "close");
        larp_gpu::overlay::hide();
    }

    fn log_activity(&mut self, msg: impl Into<String>) {
        if self.activity.len() >= MAX_ACTIVITY {
            self.activity.pop_back();
        }
        self.activity.push_front(msg.into());
    }

    fn opacity_alpha(&self) -> u8 {
        match self.opacity_idx {
            0 => 216,
            1 => 235,
            _ => 255,
        }
    }

    fn save_preferences(&mut self) {
        self.prefs.pos = self.pos;
        self.prefs.opacity = self.opacity_idx;
        USES_F3.store(self.prefs.uses_f3(), Ordering::Relaxed);
        HOTKEY_IDX.store(self.prefs.hotkey, Ordering::Relaxed);
        if let Err(err) = self.prefs.save() {
            self.log_activity(format!("Preferences could not be saved: {err}"));
        }
    }

    fn opacity_label(&self) -> &'static str {
        match self.opacity_idx {
            0 => "85%",
            1 => "92%",
            _ => "100%",
        }
    }

    fn build_item(&self, id: ActionId) -> RowItem {
        let preference = |label: &str, value: &str, description: &str, active_on| RowItem {
            id, label: label.into(), right: value.into(), description: description.into(), is_submenu: false, active_on,
        };
        match id {
            ActionId::OpenPage(Page::Aile(tab)) => {
                let live = gameplay::supported_count(tab);
                RowItem {
                    id,
                    label: tab.label().into(),
                    right: if live > 0 { format!("{live} live  >") } else { ">".into() },
                    description: tab.reason().into(),
                    is_submenu: true,
                    active_on: if live > 0 { Some(true) } else { None },
                }
            }
            ActionId::Gameplay(tab, entry) => {
                if let Some((right, description, active_on)) = gameplay::row_presentation(entry.id) {
                    RowItem {
                        id,
                        label: entry.label.into(),
                        right,
                        description,
                        is_submenu: false,
                        active_on,
                    }
                } else {
                    RowItem {
                        id,
                        label: entry.label.into(),
                        right: "Unavailable".into(),
                        description: tab.reason().into(),
                        is_submenu: false,
                        active_on: None,
                    }
                }
            }
            ActionId::CycleScale => preference("UI Scale", SCALE_LABELS[self.prefs.scale], "Change the size of the overlay in-game.", None),
            ActionId::CycleHotkey => preference("Menu Hotkey", KEYS[self.prefs.hotkey], "Cycle the menu binding. F3 controls the performance HUD when it isn’t assigned to the menu.", None),
            ActionId::ToggleController => preference("Controller Navigation", if self.prefs.controller { "ON" } else { "OFF" },
                "Use the D-pad or left stick to navigate with A and B. Keyboard navigation always works.", Some(self.prefs.controller)),
            ActionId::ToggleAdult => preference("Show NSFW Tab", if self.prefs.adult { "ON" } else { "OFF" },
                "Opt in to the adult-only category. Appearance actions require verified title support and a compatible pack.", Some(self.prefs.adult)),
            ActionId::CycleQuickHide => preference("NSFW Quick Hide", HIDE_KEYS[self.prefs.quick_hide],
                "Close the menu and hide the NSFW tab until it is enabled again.", None),
            ActionId::ResetPreferences => preference("Reset Menu Preferences", "Apply", "Restore the default bindings, scale, placement and visibility.", None),
            ActionId::OpenPage(Page::Visuals) => RowItem {
                id,
                label: "Visuals & Performance".into(),
                right: ">".into(),
                description: "Toggle live performance HUD and open display settings.".into(),
                is_submenu: true,
                active_on: None,
            },
            ActionId::OpenPage(Page::Camera) => RowItem {
                id,
                label: "Camera & Controls".into(),
                right: ">".into(),
                description: "First-person camera, mouse mode, sensitivity, and vehicle camera.".into(),
                is_submenu: true,
                active_on: None,
            },
            ActionId::OpenPage(Page::SkipQol) => RowItem {
                id,
                label: "Skip & Quality of Life".into(),
                right: ">".into(),
                description: "Skip upcoming Bink cutscenes/movies and reset controls.".into(),
                is_submenu: true,
                active_on: None,
            },
            ActionId::OpenPage(Page::Mods) => RowItem {
                id,
                label: "Native Mod Files".into(),
                right: ">".into(),
                description: "Inspect the native mod files detected by this runtime.".into(),
                is_submenu: true,
                active_on: None,
            },
            ActionId::OpenPage(Page::Recipes) => RowItem {
                id,
                label: "Custom Presets".into(),
                right: ">".into(),
                description: "Apply named actions from your isolated mod-menu-presets.ini.".into(),
                is_submenu: true,
                active_on: None,
            },
            ActionId::OpenPage(Page::Favorites) => RowItem {
                id,
                label: "Favorites".into(),
                right: ">".into(),
                description: "Quick access to toggles you starred with [P].".into(),
                is_submenu: true,
                active_on: None,
            },
            ActionId::OpenPage(Page::ActivityLog) => RowItem {
                id,
                label: "Activity Log".into(),
                right: ">".into(),
                description: "Review recent mod menu actions from this session.".into(),
                is_submenu: true,
                active_on: None,
            },
            ActionId::OpenPage(Page::Settings) => RowItem {
                id,
                label: "Settings".into(),
                right: ">".into(),
                description: "Adjust overlay position, opacity, and saved favorites.".into(),
                is_submenu: true,
                active_on: None,
            },
            ActionId::TogglePerfHud => RowItem {
                id,
                label: "Performance HUD (F3)".into(),
                right: if larp_gpu::overlay::perf::visible() { "ON" } else { "OFF" }.into(),
                description: "Show or hide the real-time FPS, frametime, and VRAM panel.".into(),
                is_submenu: false,
                active_on: Some(larp_gpu::overlay::perf::visible()),
            },
            ActionId::FrameCap => RowItem {
                id,
                label: "Frame-Rate Cap".into(),
                right: crate::settings::test_frame_cap_status().unwrap_or_else(|| "Unavailable".into()),
                description: "Cycle 30, 40, and 60 FPS through the game's live settings.".into(),
                is_submenu: false,
                active_on: None,
            },
            ActionId::LodScale => RowItem {
                id,
                label: "Object Detail Distance".into(),
                right: crate::settings::lod_scale_status().unwrap_or_else(|| "Unavailable".into()),
                description: "Cycle world LOD scales. Lower values reduce the distance for detailed objects.".into(),
                is_submenu: false,
                active_on: None,
            },
            ActionId::ToggleFirstPerson => {
                let on = crate::firstperson::on();
                RowItem {
                    id,
                    label: "First-Person Camera (F7)".into(),
                    right: if on { "ON" } else { "OFF" }.into(),
                    description: "Switch between first-person and third-person camera live.".into(),
                    is_submenu: false,
                    active_on: Some(on),
                }
            }
            ActionId::ToggleMnk => {
                let on = mouse::live_enabled();
                RowItem {
                    id,
                    label: "Mouse & Keyboard".into(),
                    right: if on { "ON" } else { "OFF" }.into(),
                    description: "Enable or disable native Raw Input mouse and keyboard control.".into(),
                    is_submenu: false,
                    active_on: Some(on),
                }
            }
            ActionId::ToggleMouseCamera => {
                let direct = mouse::mouse_camera_direct();
                RowItem {
                    id,
                    label: "Direct 1:1 Mouse Camera".into(),
                    right: if direct { "Direct" } else { "Stick" }.into(),
                    description: "Toggle direct camera look vs emulated right-stick movement.".into(),
                    is_submenu: false,
                    active_on: Some(direct),
                }
            }
            ActionId::StepSensitivity => {
                let s = mouse::look_sensitivity();
                RowItem {
                    id,
                    label: "Mouse Sensitivity".into(),
                    right: format!("< {s:.2}x >"),
                    description: "Press Left / Right or Enter to adjust mouse look speed.".into(),
                    is_submenu: false,
                    active_on: None,
                }
            }
            ActionId::ToggleInvertY => {
                let on = mouse::look_invert_y();
                RowItem {
                    id,
                    label: "Invert Mouse Y".into(),
                    right: if on { "ON" } else { "OFF" }.into(),
                    description: "Invert vertical camera look axis.".into(),
                    is_submenu: false,
                    active_on: Some(on),
                }
            }
            ActionId::CycleAutoCenter => {
                let mode = mouse::vehicle_auto_center_mode();
                let lbl = match mode {
                    AutoCenterMode::Auto => "Auto",
                    AutoCenterMode::Off => "Off",
                    AutoCenterMode::On => "On",
                };
                RowItem {
                    id,
                    label: "Vehicle Camera Auto-Center".into(),
                    right: format!("< {lbl} >"),
                    description: "Control whether the camera auto-centers while driving.".into(),
                    is_submenu: false,
                    active_on: None,
                }
            }
            ActionId::ToggleControlsProfile => RowItem {
                id,
                label: "Switch Controls Profile".into(),
                right: mouse::profile().label().replace(" (default)", ""),
                description: "Press Enter to cycle between Modern PC, Enhanced PC, and Classic PC keybinds.".into(),
                is_submenu: false,
                active_on: None,
            },
            ActionId::ToggleSkipBink => {
                let on = crate::modules::files::skip_bink_live();
                RowItem {
                    id,
                    label: "Skip Upcoming Movies".into(),
                    right: if on { "ON" } else { "OFF" }.into(),
                    description: "Skip non-looping Bink movies opened after enabling this toggle.".into(),
                    is_submenu: false,
                    active_on: Some(on),
                }
            }
            ActionId::ResetControls => RowItem {
                id,
                label: "Reset Controls to Default".into(),
                right: "Apply".into(),
                description: "Restore default mouse & keyboard bindings in controls.ini.".into(),
                is_submenu: false,
                active_on: None,
            },
            ActionId::CyclePosition => RowItem {
                id,
                label: "Overlay Position".into(),
                right: format!("< {} >", self.pos.label()),
                description: "Anchor the mod menu on the Left, Center, or Right of the screen.".into(),
                is_submenu: false,
                active_on: None,
            },
            ActionId::CycleOpacity => RowItem {
                id,
                label: "Overlay Opacity".into(),
                right: format!("< {} >", self.opacity_label()),
                description: "Adjust panel background transparency over the game.".into(),
                is_submenu: false,
                active_on: None,
            },
            ActionId::ClearFavorites => RowItem {
                id,
                label: "Clear All Favorites".into(),
                right: format!("({})", self.favorites.len()),
                description: "Remove every starred shortcut from the Favorites category.".into(),
                is_submenu: false,
                active_on: None,
            },
            ActionId::OpenPage(Page::Main) | ActionId::InfoOnly => RowItem {
                id: ActionId::InfoOnly,
                label: "—".into(),
                right: String::new(),
                description: String::new(),
                is_submenu: false,
                active_on: None,
            },
            ActionId::Recipe(recipe) => RowItem {
                id, label: self.recipes.iter().find(|(_, action)| *action == recipe)
                    .map_or_else(|| format!("{recipe:?}"), |(label, _)| label.clone()), right: "Apply".into(),
                description: "Apply this preset using a built-in runtime control.".into(),
                is_submenu: false, active_on: None,
            },
        }
    }

    fn rows(&self) -> Vec<RowItem> {
        let mut items = match self.page {
            Page::Main => self.aile_tabs().map(Page::Aile)
                .chain([Page::Favorites, Page::ActivityLog, Page::Settings])
                .map(|page| self.build_item(ActionId::OpenPage(page))).collect(),
            Page::Aile(tab) => tab.actions().iter().map(|&entry| self.build_item(ActionId::Gameplay(tab, entry))).collect(),
            Page::Visuals => vec![self.build_item(ActionId::TogglePerfHud), self.build_item(ActionId::FrameCap), self.build_item(ActionId::LodScale)],
            Page::Camera => vec![
                self.build_item(ActionId::ToggleFirstPerson),
                self.build_item(ActionId::ToggleMnk),
                self.build_item(ActionId::ToggleMouseCamera),
                self.build_item(ActionId::StepSensitivity),
                self.build_item(ActionId::ToggleInvertY),
                self.build_item(ActionId::CycleAutoCenter),
                self.build_item(ActionId::ToggleControlsProfile),
            ],
            Page::SkipQol => vec![
                self.build_item(ActionId::ToggleSkipBink),
                self.build_item(ActionId::ResetControls),
            ],
            Page::Mods => {
                if self.mods_cache.is_empty() {
                    vec![RowItem {
                        id: ActionId::InfoOnly,
                        label: "No .dll / .asi mods found in mods\\".into(),
                        right: String::new(),
                        description: "Drop .dll or .asi trainers into the mods\\ folder via the DarlingLucia Launcher.".into(),
                        is_submenu: false,
                        active_on: None,
                    }]
                } else {
                    self.mods_cache
                        .iter()
                        .map(|name| RowItem {
                            id: ActionId::InfoOnly,
                            label: name.clone(),
                            right: "Found".into(),
                            description: "File detected on disk. The test launcher disables native mod loading.".into(),
                            is_submenu: false,
                            active_on: None,
                        })
                        .collect()
                }
            }
            Page::Recipes => {
                if self.recipes.is_empty() {
                    vec![RowItem {
                        id: ActionId::InfoOnly, label: "No custom presets".into(), right: String::new(),
                        description: "Add allowlisted actions to Test State / Data / mod-menu-presets.ini.".into(),
                        is_submenu: false, active_on: None,
                    }]
                } else {
                    self.recipe_rows().collect()
                }
            },
            Page::Favorites => {
                if self.favorites.is_empty() {
                    vec![RowItem {
                        id: ActionId::InfoOnly,
                        label: "No favorites yet".into(),
                        right: String::new(),
                        description: "Highlight any toggle and press [P] to pin it here.".into(),
                        is_submenu: false,
                        active_on: None,
                    }]
                } else {
                    self.favorites.iter().map(|&id| self.build_item(id)).collect()
                }
            }
            Page::ActivityLog => self
                .activity
                .iter()
                .map(|msg| RowItem {
                    id: ActionId::InfoOnly,
                    label: msg.clone(),
                    right: String::new(),
                    description: "Session activity log (newest first).".into(),
                    is_submenu: false,
                    active_on: None,
                })
                .collect(),
            Page::Settings => vec![
                self.build_item(ActionId::OpenPage(Page::Visuals)),
                self.build_item(ActionId::OpenPage(Page::Camera)),
                self.build_item(ActionId::OpenPage(Page::SkipQol)),
                self.build_item(ActionId::OpenPage(Page::Mods)),
                self.build_item(ActionId::OpenPage(Page::Recipes)),
                self.build_item(ActionId::CycleHotkey),
                self.build_item(ActionId::ToggleController),
                self.build_item(ActionId::CycleScale),
                self.build_item(ActionId::CyclePosition),
                self.build_item(ActionId::CycleOpacity),
                self.build_item(ActionId::ToggleAdult),
                self.build_item(ActionId::CycleQuickHide),
                self.build_item(ActionId::ResetPreferences),
                self.build_item(ActionId::ClearFavorites),
            ],
        };

        if !self.search_query.is_empty() {
            let q = self.search_query.to_ascii_lowercase();
            let gameplay = self.aile_tabs().flat_map(|tab| tab.actions().iter().map(move |&action| ActionId::Gameplay(tab, action)));
            items = SEARCH_ACTIONS.iter().copied().chain(gameplay).map(|id| self.build_item(id)).chain(self.recipe_rows())
                .filter(|it| it.label.to_ascii_lowercase().contains(&q)).collect();
            if items.is_empty() {
                items.push(RowItem {
                    id: ActionId::InfoOnly,
                    label: format!("No matches for '{}'", self.search_query),
                    right: String::new(),
                    description: "Press Esc to clear search.".into(),
                    is_submenu: false,
                    active_on: None,
                });
            }
        }
        items
    }

    fn recipe_rows(&self) -> impl Iterator<Item = RowItem> + '_ {
        self.recipes.iter().map(|(label, action)| RowItem { label: label.clone(), ..self.build_item(ActionId::Recipe(*action)) })
    }

    fn aile_tabs(&self) -> impl Iterator<Item = Tab> + '_ {
        Tab::ALL.into_iter().filter(|tab| *tab != Tab::Adult || self.prefs.adult)
    }

    fn toggle_favorite_selected(&mut self) {
        let rows = self.rows();
        let Some(item) = rows.get(self.cursor) else {
            return;
        };
        let blocked_fav = match item.id {
            ActionId::OpenPage(_) | ActionId::InfoOnly | ActionId::Recipe(_) => true,
            ActionId::Gameplay(_, entry) => !gameplay::is_supported(entry.id),
            _ => false,
        };
        if blocked_fav {
            return;
        }
        if let Some(pos) = self.favorites.iter().position(|&x| x == item.id) {
            self.favorites.remove(pos);
            self.log_activity(format!("Removed '{}' from Favorites", item.label));
        } else {
            self.favorites.push(item.id);
            self.log_activity(format!("Added '{}' to Favorites", item.label));
        }
    }

    fn handle_nav(&mut self, fire: u32) {
        let rows = self.rows();
        let count = rows.len().max(1);

        if fire & BACK != 0 {
            if !self.search_query.is_empty() {
                self.search_query.clear();
                self.cursor = 0;
                self.scroll = 0;
                self.redraw();
            } else if self.page != Page::Main {
                self.page = Page::Main;
                self.cursor = 0;
                self.scroll = 0;
                self.redraw();
            } else {
                self.close();
            }
            return;
        }

        if fire & UP != 0 {
            self.cursor = if self.cursor == 0 { count - 1 } else { self.cursor - 1 };
            self.adjust_scroll(count);
            self.redraw();
            return;
        }
        if fire & DOWN != 0 {
            self.cursor = (self.cursor + 1) % count;
            self.adjust_scroll(count);
            self.redraw();
            return;
        }

        let Some(selected) = rows.get(self.cursor).cloned() else {
            return;
        };

        let delta: i32 = if fire & RIGHT != 0 {
            1
        } else if fire & LEFT != 0 {
            -1
        } else {
            0
        };

        if fire & CONFIRM != 0 || delta != 0 {
            self.activate(selected.id, delta);
            self.redraw();
        }
    }

    fn adjust_scroll(&mut self, count: usize) {
        if count <= MAX_VISIBLE {
            self.scroll = 0;
        } else if self.cursor < self.scroll {
            self.scroll = self.cursor;
        } else if self.cursor >= self.scroll + MAX_VISIBLE {
            self.scroll = self.cursor + 1 - MAX_VISIBLE;
        }
    }

    fn activate(&mut self, id: ActionId, delta: i32) {
        let step = |i: usize, count: usize| (i as i32 + if delta < 0 { -1 } else { 1 }).rem_euclid(count as i32) as usize;
        match id {
            ActionId::OpenPage(p) if delta == 0 => {
                self.page = p;
                self.cursor = 0;
                self.scroll = 0;
                if p == Page::Mods {
                    self.mods_cache = scan_mods_folder();
                }
            }
            ActionId::TogglePerfHud => {
                larp_gpu::overlay::perf::toggle();
                self.log_activity(format!("Performance HUD -> {}", if larp_gpu::overlay::perf::visible() { "ON" } else { "OFF" }));
            }
            ActionId::FrameCap => {
                match crate::settings::test_set_frame_cap(delta, None) {
                    Ok(cap) => self.log_activity(format!("Frame cap -> {cap} FPS (queued)")),
                    Err(error) => self.log_activity(error),
                }
            }
            ActionId::LodScale => match crate::settings::cycle_lod_scale(delta) {
                Ok(scale) => self.log_activity(format!("Object detail distance set to {scale}")),
                Err(error) => self.log_activity(error),
            },
            ActionId::ToggleFirstPerson => {
                let next = !crate::firstperson::on();
                crate::firstperson::set(next);
                self.log_activity(format!("First-Person Camera -> {}", if next { "ON" } else { "OFF" }));
            }
            ActionId::ToggleMnk => {
                let next = !mouse::live_enabled();
                let _ = mouse::set_live_enabled(next);
                self.log_activity(format!("Mouse & Keyboard -> {}", if next { "ON" } else { "OFF" }));
            }
            ActionId::ToggleMouseCamera => {
                let next = !mouse::mouse_camera_direct();
                let _ = mouse::set_mouse_camera_direct(next);
                self.log_activity(format!("Mouse Camera -> {}", if next { "Direct" } else { "Stick" }));
            }
            ActionId::StepSensitivity => {
                let cur = mouse::look_sensitivity();
                let idx = SENS_STEPS
                    .iter()
                    .enumerate()
                    .min_by(|(_, a), (_, b)| (*a - cur).abs().total_cmp(&(*b - cur).abs()))
                    .map_or(3, |(i, _)| i);
                let step = if delta < 0 {
                    idx.saturating_sub(1)
                } else {
                    (idx + 1) % SENS_STEPS.len()
                };
                let next = SENS_STEPS[step];
                let _ = mouse::set_sensitivity(next);
                self.log_activity(format!("Mouse Sensitivity -> {next:.2}x"));
            }
            ActionId::ToggleInvertY => {
                let next = !mouse::look_invert_y();
                let _ = mouse::set_invert_y(next);
                self.log_activity(format!("Invert Mouse Y -> {}", if next { "ON" } else { "OFF" }));
            }
            ActionId::CycleAutoCenter => {
                let next = match mouse::vehicle_auto_center_mode() {
                    AutoCenterMode::Auto => AutoCenterMode::Off,
                    AutoCenterMode::Off => AutoCenterMode::On,
                    AutoCenterMode::On => AutoCenterMode::Auto,
                };
                let _ = mouse::set_vehicle_auto_center_mode(next);
                self.log_activity(format!("Vehicle Auto-Center -> {next:?}"));
            }
            ActionId::ToggleControlsProfile => {
                let next = match mouse::profile() {
                    Profile::Modern => Profile::Enhanced,
                    Profile::Enhanced => Profile::Classic,
                    Profile::Classic | Profile::Custom => Profile::Modern,
                };
                let _ = mouse::set_profile(next);
                self.log_activity(format!(
                    "Controls Profile -> {}",
                    next.label().replace(" (default)", "")
                ));
            }
            ActionId::ToggleSkipBink => {
                let next = !crate::modules::files::skip_bink_live();
                crate::modules::files::set_skip_bink_live(next);
                self.log_activity(format!("Skip Upcoming Movies -> {}", if next { "ON" } else { "OFF" }));
            }
            ActionId::ResetControls => {
                let _ = mouse::reset_defaults();
                self.log_activity("Controls reset to defaults");
            }
            ActionId::CyclePosition => {
                self.pos = self.pos.next();
                self.log_activity(format!("Menu Position -> {}", self.pos.label()));
                self.save_preferences();
            }
            ActionId::CycleOpacity => {
                self.opacity_idx = (self.opacity_idx + 1) % 3;
                self.log_activity(format!("Menu Opacity -> {}", self.opacity_label()));
                self.save_preferences();
            }
            ActionId::CycleHotkey => {
                self.prefs.hotkey = step(self.prefs.hotkey, KEYS.len());
                self.save_preferences();
            }
            ActionId::ToggleController => {
                self.prefs.controller = !self.prefs.controller;
                self.save_preferences();
            }
            ActionId::CycleScale => {
                self.prefs.scale = step(self.prefs.scale, SCALE_LABELS.len());
                self.save_preferences();
            }
            ActionId::ToggleAdult => {
                self.prefs.adult = !self.prefs.adult;
                self.save_preferences();
            }
            ActionId::CycleQuickHide => {
                self.prefs.quick_hide = step(self.prefs.quick_hide, HIDE_KEYS.len());
                self.save_preferences();
            }
            ActionId::ResetPreferences => {
                self.prefs = Preferences::default();
                self.pos = self.prefs.pos;
                self.opacity_idx = self.prefs.opacity;
                self.log_activity("Menu preferences restored");
                self.save_preferences();
            }
            ActionId::Gameplay(tab, entry) => {
                if tab != Tab::Adult || self.prefs.adult {
                    if let Some(msg) = gameplay::execute(entry.id, delta) {
                        self.log_activity(msg);
                    } else {
                        let reason = tab.reason();
                        self.log_activity(format!("Unavailable · {} · {reason}", entry.label));
                        tracing::info!(target: "aile_menu", action = entry.id, result = "unavailable", reason);
                    }
                }
            }
            ActionId::ClearFavorites => {
                self.favorites.clear();
                self.log_activity("Cleared all favorites");
            }
            ActionId::Recipe(recipe) => {
                match recipe.apply() {
                    Ok(()) => self.log_activity(format!("Preset applied: {recipe:?}")),
                    Err(error) => self.log_activity(error),
                }
            }
            ActionId::OpenPage(_) | ActionId::InfoOnly => {}
        }
    }

    fn redraw(&self) {
        let rows = self.rows();
        let snapshot = PaintSnapshot {
            page_title: if self.search_query.is_empty() && !self.search_mode {
                self.page.title().to_owned()
            } else { "Search actions".to_owned() },
            rows,
            cursor: self.cursor,
            scroll: self.scroll,
            alpha: self.opacity_alpha(),
            search_mode: self.search_mode,
            search_query: self.search_query.clone(),
            activity: self.activity.front().cloned().unwrap_or_default(),
            favorites: self.favorites.clone(),
            scale_factor: self.prefs.scale_factor(),
        };
        let painter: larp_gpu::overlay::Painter = Arc::new(move |w, h| paint_overlay(&snapshot, w, h));
        use larp_gpu::overlay::PaintedAlignment;
        larp_gpu::overlay::show_painted_aligned(painter, match self.pos {
            MenuPos::Left => PaintedAlignment::Left,
            MenuPos::Center => PaintedAlignment::Center,
            MenuPos::Right => PaintedAlignment::Right,
        });
    }
}

struct PaintSnapshot {
    page_title: String,
    rows: Vec<RowItem>,
    cursor: usize,
    scroll: usize,
    alpha: u8,
    search_mode: bool,
    search_query: String,
    activity: String,
    favorites: Vec<ActionId>,
    scale_factor: f32,
}

#[cfg(windows)]
fn paint_overlay(snap: &PaintSnapshot, out_w: u32, out_h: u32) -> Option<(u32, u32, Vec<[u8; 4]>)> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::null_mut;
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::Graphics::Gdi::*;

    if out_w < 480 || out_h < 360 {
        return None;
    }

    fn wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
    }
    const fn bgr(r: u8, g: u8, b: u8) -> u32 {
        (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
    }

    let visible = snap.rows.len().min(MAX_VISIBLE).max(1);
    let panel_w: i32 = 485;
    let header_h: i32 = 72;
    let sub_h: i32 = 34;
    let row_h: i32 = 34;
    let desc_h: i32 = 50;
    let hints_h: i32 = 30;
    let foot_h: i32 = 26;
    let panel_h: i32 = header_h + sub_h + (visible as i32) * row_h + desc_h + hints_h + foot_h + 2;

    let scale = ((out_w - 24) as f32 / panel_w as f32)
        .min((out_h - 24) as f32 / panel_h as f32)
        .min((out_h as f32 / 900.0).clamp(0.88, 1.55) * snap.scale_factor);
    let px = |n: i32| (n as f32 * scale).round() as i32;
    let w = px(panel_w) as u32;
    let h = px(panel_h) as u32;

    // SAFETY: standard Win32 memory DC + top-down 32-bit DIBSection cleaned up before return.
    unsafe {
        let dc = CreateCompatibleDC(null_mut());
        if dc.is_null() {
            return None;
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32), // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..std::mem::zeroed()
            },
            ..std::mem::zeroed()
        };
        let mut bits: *mut std::ffi::c_void = null_mut();
        let bmp = CreateDIBSection(dc, &raw const bmi, DIB_RGB_COLORS, &raw mut bits, null_mut(), 0);
        if bmp.is_null() || bits.is_null() {
            DeleteDC(dc);
            return None;
        }
        let old_bmp = SelectObject(dc, bmp);

        let face = wide("Segoe UI");
        let title_face = wide("Georgia");
        let quality = ANTIALIASED_QUALITY as u32;
        let font_title = CreateFontW(px(-30), 0, 0, 0, 400, 0, 0, 0, 0, 0, 0, quality, 0, title_face.as_ptr());
        let font_sub = CreateFontW(px(-13), 0, 0, 0, 700, 0, 0, 0, 0, 0, 0, quality, 0, face.as_ptr());
        let font_row = CreateFontW(px(-16), 0, 0, 0, 500, 0, 0, 0, 0, 0, 0, quality, 0, face.as_ptr());
        let font_small = CreateFontW(px(-13), 0, 0, 0, 400, 0, 0, 0, 0, 0, 0, quality, 0, face.as_ptr());

        let fill = |x0: i32, y0: i32, x1: i32, y1: i32, col: u32| {
            let r = RECT { left: px(x0), top: px(y0), right: px(x1), bottom: px(y1) };
            SetDCBrushColor(dc, col);
            FillRect(dc, &raw const r, GetStockObject(DC_BRUSH) as HBRUSH);
        };
        let draw_txt = |font: HFONT, text: &str, x0: i32, y0: i32, x1: i32, y1: i32, col: u32, align: u32| {
            let prev = SelectObject(dc, font);
            SetBkMode(dc, TRANSPARENT as i32);
            SetTextColor(dc, col);
            let mut r = RECT { left: px(x0), top: px(y0), right: px(x1), bottom: px(y1) };
            let mut wtxt = wide(text);
            let layout = if align & DT_WORDBREAK != 0 { 0 } else { DT_VCENTER | DT_SINGLELINE };
            DrawTextW(dc, wtxt.as_mut_ptr(), -1, &raw mut r, align | layout | DT_END_ELLIPSIS | DT_NOPREFIX);
            SelectObject(dc, prev);
        };

        let text = bgr(244, 239, 248);
        let muted = bgr(180, 182, 204);
        let accent = bgr(255, 203, 175);
        let line = bgr(58, 61, 89);
        fill(0, 0, panel_w, panel_h, line);
        fill(1, 1, panel_w - 1, panel_h - 1, bgr(19, 22, 40));
        fill(1, 1, panel_w - 1, header_h, bgr(28, 29, 51));
        for x in 1..panel_w - 1 {
            let fade = x * 100 / panel_w;
            fill(x, 1, x + 1, 4, bgr(255 - (15 * fade / 100) as u8, 209 - (53 * fade / 100) as u8, 172 + (6 * fade / 100) as u8));
        }
        draw_txt(font_title, "Aile", 19, 8, panel_w - 120, 48, text, DT_LEFT);
        draw_txt(font_sub, "DARLINGLUCIA  /  TEST MOD MENU", 20, 48, panel_w - 120, 66, accent, DT_LEFT);
        draw_txt(font_small, "F8  Hide", panel_w - 96, 17, panel_w - 18, 40, muted, DT_RIGHT);

        let sub_y = header_h;
        fill(1, sub_y, panel_w - 1, sub_y + sub_h, bgr(34, 37, 62));
        draw_txt(font_sub, &snap.page_title, 20, sub_y, panel_w - 90, sub_y + sub_h, text, DT_LEFT);
        let counter = format!("{} / {}", (snap.cursor + 1).min(snap.rows.len()), snap.rows.len());
        draw_txt(font_sub, &counter, panel_w - 84, sub_y, panel_w - 20, sub_y + sub_h, muted, DT_RIGHT);

        let list_y = sub_y + sub_h;
        let end = (snap.scroll + MAX_VISIBLE).min(snap.rows.len());
        for (slot, idx) in (snap.scroll..end).enumerate() {
            let y0 = list_y + (slot as i32) * row_h;
            let y1 = y0 + row_h;
            let item = &snap.rows[idx];
            let selected = idx == snap.cursor;
            if selected {
                fill(1, y0, panel_w - 1, y1, bgr(60, 47, 72));
                fill(1, y0, 4, y1, bgr(249, 175, 187));
            } else {
                fill(16, y1 - 1, panel_w - 16, y1, bgr(42, 44, 69));
            }
            let right_col = if item.active_on == Some(true) { bgr(156, 226, 190) } else if selected { accent } else { muted };
            let label = if snap.favorites.contains(&item.id) { format!("★  {}", item.label) } else { item.label.clone() };
            let label_end = if item.right.is_empty() { panel_w - 20 } else { panel_w - 145 };
            draw_txt(font_row, &label, 20, y0, label_end, y1, text, DT_LEFT);
            if !item.right.is_empty() {
                let value = if item.is_submenu && item.right == ">" { "›" } else { &item.right };
                draw_txt(font_sub, value, panel_w - 140, y0, panel_w - 20, y1, right_col, DT_RIGHT);
            }
        }

        let desc_y = list_y + (visible as i32) * row_h;
        fill(1, desc_y, panel_w - 1, desc_y + desc_h, bgr(24, 27, 47));
        fill(1, desc_y, panel_w - 1, desc_y + 1, line);
        let desc = snap.rows.get(snap.cursor).map_or("", |r| r.description.as_str());
        draw_txt(font_small, desc, 20, desc_y + 9, panel_w - 20, desc_y + desc_h - 4, muted, DT_WORDBREAK);

        let hints_y = desc_y + desc_h;
        fill(1, hints_y, panel_w - 1, hints_y + hints_h, bgr(35, 32, 54));
        let hints = if snap.search_mode {
            format!("Search: {}_   [Enter] Done   [Esc] Clear", snap.search_query)
        } else {
            "↑↓ Browse    Enter Select    Esc Back    / Search    P Favorite".to_owned()
        };
        draw_txt(font_small, &hints, 20, hints_y, panel_w - 20, hints_y + hints_h, accent, DT_LEFT);
        let foot_y = hints_y + hints_h;
        draw_txt(font_small, &snap.activity, 20, foot_y, panel_w - 20, panel_h - 1, muted, DT_LEFT);
        GdiFlush();

        // Copy BGRA pixels -> RGBA with panel alpha.
        let count = (w as usize) * (h as usize);
        let src = std::slice::from_raw_parts(bits.cast::<[u8; 4]>(), count);
        let mut out = vec![[0u8; 4]; count];
        let body_alpha = snap.alpha;
        for y in 0..(h as usize) {
            let a = if y < (px(header_h) as usize) { 252 } else { body_alpha };
            let row_off = y * (w as usize);
            for x in 0..(w as usize) {
                let p = src[row_off + x];
                out[row_off + x] = [p[2], p[1], p[0], a];
            }
        }

        SelectObject(dc, old_bmp);
        DeleteObject(font_title);
        DeleteObject(font_sub);
        DeleteObject(font_row);
        DeleteObject(font_small);
        DeleteObject(bmp);
        DeleteDC(dc);

        Some((w, h, out))
    }
}

#[cfg(not(windows))]
fn paint_overlay(_snap: &PaintSnapshot, _out_w: u32, _out_h: u32) -> Option<(u32, u32, Vec<[u8; 4]>)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn navigation_favorites_and_search_work() {
        let mut st = MenuState { open: true, ..MenuState::default() };
        assert_eq!(st.page, Page::Main);
        assert_eq!(st.rows().len(), 10);
        assert_eq!(st.rows()[1].label, "Vehicle Spawner");
        assert!(!st.rows().iter().any(|row| row.label == "NSFW"));
        st.prefs.adult = true;
        assert_eq!(st.rows()[7].label, "NSFW");
        st.prefs.adult = false;

        // Open Player, then confirm an unavailable action.
        st.handle_nav(CONFIRM);
        assert_eq!(st.page, Page::Aile(Tab::Player));
        assert_eq!(st.rows()[0].right, "Unavailable");
        st.handle_nav(CONFIRM);
        assert!(st.activity[0].contains("Restore health"));

        // Filter via search.
        st.search_query = "invert".into();
        let filtered = st.rows();
        assert_eq!(filtered.len(), 1);
        assert!(filtered[0].label.contains("Invert"));

        // Clear search with BACK, then return to MAIN with BACK.
        st.handle_nav(BACK);
        assert!(st.search_query.is_empty());
        st.handle_nav(BACK);
        assert_eq!(st.page, Page::Main);

        // Paint produces non-empty RGBA buffer on Windows.
        let snap = PaintSnapshot {
            page_title: st.page.title().to_owned(),
            rows: st.rows(),
            cursor: st.cursor,
            scroll: st.scroll,
            alpha: st.opacity_alpha(),
            search_mode: false,
            search_query: String::new(),
            activity: String::new(),
            favorites: Vec::new(),
            scale_factor: 1.0,
        };
        #[cfg(windows)]
        {
            let (w, h, px) = paint_overlay(&snap, 1920, 1080).expect("GDI overlay paint");
            assert_eq!(px.len(), (w * h) as usize);
            assert!(w >= 300 && h >= 200);
            let (small_w, small_h, _) = paint_overlay(&snap, 480, 360).expect("Small GDI overlay paint");
            assert!(small_w <= 456 && small_h <= 336);
            if let Some(path) = std::env::var_os("DL_TEST_OVERLAY_PREVIEW") {
                let mut bmp = Vec::with_capacity(px.len() * 4 + 54);
                bmp.extend(b"BM");
                bmp.extend(((px.len() * 4 + 54) as u32).to_le_bytes());
                bmp.extend(0_u32.to_le_bytes());
                bmp.extend(54_u32.to_le_bytes());
                bmp.extend(40_u32.to_le_bytes());
                bmp.extend(w.to_le_bytes());
                bmp.extend((-(h as i32)).to_le_bytes());
                bmp.extend(1_u16.to_le_bytes());
                bmp.extend(32_u16.to_le_bytes());
                bmp.extend([0; 24]);
                for [r, g, b, _] in px { bmp.extend([b, g, r, 255]); }
                std::fs::write(path, bmp).expect("Write test overlay artwork");
            }
        }
    }

    #[test]
    fn preset_actions_validate_and_set_runtime_state() {
        assert_eq!(RecipeAction::parse("frame-cap:40"), Some(RecipeAction::FrameCap(40)));
        assert_eq!(RecipeAction::parse("frame-cap:999"), None);
        assert_eq!(RecipeAction::parse("skip-movies:maybe"), None);
        let initial = crate::modules::files::skip_bink_live();
        let change = RecipeAction::SkipMovies(!initial);
        change.apply().unwrap();
        assert_eq!(crate::modules::files::skip_bink_live(), !initial);
        change.apply().unwrap();
        assert_eq!(crate::modules::files::skip_bink_live(), !initial);
        RecipeAction::SkipMovies(initial).apply().unwrap();
    }

    #[test]
    fn opt_in_controls_adult_search_and_preferences_are_bounded() {
        let mut menu = MenuState { search_query: "private dance".into(), ..MenuState::default() };
        assert!(menu.rows()[0].label.starts_with("No matches"));
        menu.prefs.adult = true;
        assert_eq!(menu.rows().len(), 2);
        let prefs = Preferences::parse("hotkey=3\nquick_hide=99\nscale=99\ncontroller=off\nadult=on");
        assert!(prefs.uses_f3() && prefs.adult && !prefs.controller);
        assert_eq!(prefs.hide_key(), 0x75);
        assert_eq!(prefs.scale_factor(), 1.0);
    }
}
