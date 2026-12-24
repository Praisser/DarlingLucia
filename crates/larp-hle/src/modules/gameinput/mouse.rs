//! Full Mouse & Keyboard support for `larp` (`LARP_CONTROLS=auto|mnk|pad`).
//!
//! - Raw Input (`WM_INPUT`) mouse look mapped smoothly to the right analog stick
//! - Mouse buttons: LMB = Right Trigger (Shoot/Gas), RMB = Left Trigger (Aim/Brake),
//!   MMB = Right Stick Click, XButton1 = LB, XButton2 = RB
//! - Scroll wheel (`WM_MOUSEWHEEL`) for weapon/radio cycling (`LARP_WHEEL_SCROLL_INVERT`)
//! - Natural PC action-game keybinds + customizable `controls.ini` beside `larp`
//! - Auto cursor capture on window click (when in `mnk` mode or no controller used),
//!   auto release on focus loss, `F1`/`F10` menu open, or `Alt+Tab`
//! - While captured, the OS cursor is centre-locked (`ClipCursor` 1x1) so relative
//!   Raw Input look does not stall at the window edges
//! - On the world map the mouse is let go and drives the map (`crate::mapmouse`:
//!   click = waypoint, drag = pan, wheel = zoom); it is taken back when the map closes

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::sync::atomic::{
    AtomicBool, AtomicI32, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering,
};
use std::time::Instant;

mod controls;

pub(crate) use controls::{
    CONTROLS, ControlMeta, Group, Profile, Resolved, Source, glyph_of as control_glyph,
    has_fallback, is_keyboard_only_control, meta, ui_parent,
};
use controls::{
    EARLIER_NAMES, FORMAT, PRESET_ADDITIONS, PREVIOUS_CLASSIC_FLIGHT, PREVIOUS_ENHANCED_FORMAT2,
    keys_of, keys_text,
};

use super::scopezoom::ScopeZoom;
use super::{
    A, B, DOWN, LEFT, LEFT_SHOULDER, LEFT_STICK, MENU, PadState, RIGHT, RIGHT_SHOULDER, RIGHT_STICK,
    UP, VIEW, X, Y, KeyState,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ControlsMode {
    Auto,
    Mnk,
    Pad,
}

pub fn controls_mode() -> ControlsMode {
    static MODE: OnceLock<ControlsMode> = OnceLock::new();
    *MODE.get_or_init(|| {
        let v = std::env::var("LARP_CONTROLS")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        match v.as_str() {
            "mnk" | "kbm" | "kb" | "mouse" | "keyboard" => ControlsMode::Mnk,
            "pad" | "controller" | "gamepad" => ControlsMode::Pad,
            _ => ControlsMode::Auto,
        }
    })
}

pub fn mnk_enabled() -> bool {
    if controls_mode() == ControlsMode::Pad {
        return false;
    }
    if !STORE_INIT.load(Ordering::Acquire) {
        let _ = store();
    }
    MNK_LIVE_ENABLED.load(Ordering::Relaxed)
}

static RAW_DX: AtomicI32 = AtomicI32::new(0);
static RAW_DY: AtomicI32 = AtomicI32::new(0);
/// True once the dedicated `HWND_MESSAGE` raw-input thread ([`start_raw_input_thread`])
/// owns the process's mouse raw-input registration (`RIDEV_INPUTSINK`): mouse
/// `WM_INPUT` then arrives on that thread in real time instead of behind the
/// title's once-per-frame message pump.
static RAW_THREAD_ACTIVE: AtomicBool = AtomicBool::new(false);
/// When the raw-input thread last woke the captured window (µs, [`super::now`]).
static RAW_THREAD_WAKE_US: AtomicU64 = AtomicU64::new(0);
static WHEEL_ACCUM: AtomicI32 = AtomicI32::new(0);
static MOUSE_BUTTONS: AtomicU32 = AtomicU32::new(0);
static MOUSE_CLICKED: AtomicBool = AtomicBool::new(false);
static MOUSE_DX: AtomicI32 = AtomicI32::new(0);
static MOUSE_DY: AtomicI32 = AtomicI32::new(0);
static LAST_CURSOR_POS: AtomicU64 = AtomicU64::new(u64::MAX);
static LAST_CURSOR_HWND: AtomicUsize = AtomicUsize::new(0);
static CAPTURED: AtomicBool = AtomicBool::new(false);
static RAW_INPUT_HWND: Mutex<usize> = Mutex::new(0);
static CAPTURE_HWND: AtomicUsize = AtomicUsize::new(0);
#[cfg(windows)]
static CAPTURE_STATE_LOCK: Mutex<()> = Mutex::new(());
static STORE_INIT: AtomicBool = AtomicBool::new(false);
static MNK_LIVE_ENABLED: AtomicBool = AtomicBool::new(true);
static RAW_DEFAULT_LAYOUT: AtomicBool = AtomicBool::new(false);
static REBIND_CAPTURING: AtomicBool = AtomicBool::new(false);
static REBIND_MOUSE_VK: AtomicU8 = AtomicU8::new(0);
/// The wheel's turn over the open settings menu, 120 a notch ([`take_menu_wheel`]).
static MENU_WHEEL: AtomicI32 = AtomicI32::new(0);
static CONFIG_REV: AtomicU64 = AtomicU64::new(0);
static SENS_BITS: AtomicU32 = AtomicU32::new(0);
static INVERT_Y: AtomicBool = AtomicBool::new(false);
static MAP_MOUSE_ENABLED: AtomicBool = AtomicBool::new(true);
static MAP_WHEEL_INVERT: AtomicBool = AtomicBool::new(false);
static MAP_DRAG_INVERT: AtomicBool = AtomicBool::new(false);
static MAP_DRAG_SENS_BITS: AtomicU32 = AtomicU32::new(0);
const TRI_AUTO_BITS: u32 = (-1.0f32).to_bits();
static INVERT_Y_FLIGHT_BITS: AtomicU32 = AtomicU32::new(TRI_AUTO_BITS);
static INVERT_Y_DRAG_BITS: AtomicU32 = AtomicU32::new(TRI_AUTO_BITS);
static AUTO_CENTER_DELAY_BITS: AtomicU32 = AtomicU32::new(0);
static ALWAYS_SHOW_VITALS: AtomicBool = AtomicBool::new(false);
static ALWAYS_SHOW_VITALS_GEN: AtomicU64 = AtomicU64::new(0);
static VITALS_TOGGLE_HELD: AtomicBool = AtomicBool::new(false);

pub(crate) fn map_mouse_enabled() -> bool {
    let _ = store();
    MNK_LIVE_ENABLED.load(Ordering::Relaxed) && MAP_MOUSE_ENABLED.load(Ordering::Relaxed)
}

pub(crate) fn map_wheel_invert() -> bool {
    let _ = store();
    WHEEL_INVERT.load(Ordering::Relaxed) ^ MAP_WHEEL_INVERT.load(Ordering::Relaxed)
}

pub(crate) fn map_drag_invert() -> bool {
    let _ = store();
    MAP_DRAG_INVERT.load(Ordering::Relaxed)
}

pub(crate) fn map_drag_sens() -> f32 {
    let _ = store();
    let v = f32::from_bits(MAP_DRAG_SENS_BITS.load(Ordering::Relaxed));
    if v.is_finite() && v > 0.0 { v } else { 2.5 }
}

fn tri_option(bits: &AtomicU32) -> f32 {
    f32::from_bits(bits.load(Ordering::Relaxed))
}

fn effective_invert_y(bits: &AtomicU32, base: bool) -> bool {
    let v = tri_option(bits);
    if v > 0.5 {
        true
    } else if v >= -0.5 {
        false
    } else {
        base
    }
}

pub(crate) fn vehicle_auto_center_delay_secs() -> f32 {
    let _ = store();
    let v = f32::from_bits(AUTO_CENTER_DELAY_BITS.load(Ordering::Relaxed));
    if v.is_finite() && v > 0.0 { v } else { 1.5 }
}

pub(crate) fn vehicle_auto_center_delay_us() -> u64 {
    (vehicle_auto_center_delay_secs() * 1_000_000.0).round() as u64
}

pub(crate) fn always_show_vitals() -> bool {
    ALWAYS_SHOW_VITALS.load(Ordering::Relaxed)
}

pub(crate) fn always_show_vitals_gen() -> u64 {
    ALWAYS_SHOW_VITALS_GEN.load(Ordering::Relaxed)
}

pub(crate) fn toggle_always_show_vitals() -> bool {
    let next = !ALWAYS_SHOW_VITALS.load(Ordering::Relaxed);
    ALWAYS_SHOW_VITALS.store(next, Ordering::Relaxed);
    ALWAYS_SHOW_VITALS_GEN.fetch_add(1, Ordering::Relaxed);
    next
}

static WHEEL_INVERT: AtomicBool = AtomicBool::new(false);
/// `scroll_scope_zoom` in `controls.ini` (on by default): through a sniper/marksman
/// scope, wheel up/down sends D-pad Up/Down zoom notches (`super::scopezoom`).
static SCOPE_WHEEL_ZOOM: AtomicBool = AtomicBool::new(true);
static SCOPE_ZOOM: Mutex<ScopeZoom> = Mutex::new(ScopeZoom::new());
/// Keyboard layout mode (`keyboard_layout` in `controls.ini` / `LARP_KEYBOARD_LAYOUT`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum KeyboardLayout {
    /// Physical key positions by hardware scancode (`WASD` ergonomics on QWERTY, AZERTY, QWERTZ).
    #[default]
    Auto = 0,
    /// Match OS virtual keys literally (standard QWERTY / custom OS layout).
    Qwerty = 1,
    /// French / Belgian AZERTY (physical scancodes + VK fallback + AZERTY keycap labels).
    Azerty = 2,
    /// German / Central European QWERTZ (physical scancodes + VK fallback + QWERTZ keycap labels).
    Qwertz = 3,
}

impl KeyboardLayout {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Qwerty => "qwerty",
            Self::Azerty => "azerty",
            Self::Qwertz => "qwertz",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" | "physical" | "scancode" => Some(Self::Auto),
            "qwerty" | "us" | "vk" => Some(Self::Qwerty),
            "azerty" | "fr" | "french" => Some(Self::Azerty),
            "qwertz" | "de" | "german" => Some(Self::Qwertz),
            _ => None,
        }
    }

    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Qwerty,
            2 => Self::Azerty,
            3 => Self::Qwertz,
            _ => Self::Auto,
        }
    }
}

static KEYBOARD_LAYOUT: AtomicU8 = AtomicU8::new(KeyboardLayout::Auto as u8);

/// Standard PS/2 Set-1 letter scancodes mapped to their US-QWERTY physical
/// virtual-key position. Intentionally excludes `M` (`0x32` on US, `0x27` on
/// AZERTY) so `M` (World Map) always follows the printed `M` key across
/// QWERTY, AZERTY, and QWERTZ.
const LETTER_POSITIONS: &[(u32, u8)] = &[
    (0x10, b'Q'), (0x11, b'W'), (0x12, b'E'), (0x13, b'R'), (0x14, b'T'),
    (0x15, b'Y'), (0x16, b'U'), (0x17, b'I'), (0x18, b'O'), (0x19, b'P'),
    (0x1E, b'A'), (0x1F, b'S'), (0x20, b'D'), (0x21, b'F'), (0x22, b'G'),
    (0x23, b'H'), (0x24, b'J'), (0x25, b'K'), (0x26, b'L'),
    (0x2C, b'Z'), (0x2D, b'X'), (0x2E, b'C'), (0x2F, b'V'), (0x30, b'B'),
    (0x31, b'N'),
];

fn physical_letter_vk(scan_code: u32) -> Option<u8> {
    if scan_code == 0 || (scan_code & 0xFFFF_FF00) != 0 {
        return None;
    }
    LETTER_POSITIONS
        .iter()
        .find_map(|&(s, vk)| (s == scan_code).then_some(vk))
}

fn layout_fallback_vk(vk: u8, layout: KeyboardLayout) -> u8 {
    match layout {
        KeyboardLayout::Azerty => match vk {
            b'Z' => b'W',
            b'Q' => b'A',
            b'W' => b'Z',
            b'A' => b'Q',
            other => other,
        },
        KeyboardLayout::Qwertz => match vk {
            b'Y' => b'Z',
            b'Z' => b'Y',
            other => other,
        },
        KeyboardLayout::Auto | KeyboardLayout::Qwerty => vk,
    }
}

/// Maps a pressed `KeyState` to its canonical US-position virtual key under `layout`.
/// Keys in `LETTER_POSITIONS` match by physical scancode ONLY (so on AZERTY the key
/// printed `Q` at physical `A` (`0x1E`) moves left and never triggers `Q` cover).
fn effective_vk(key: &KeyState, layout: KeyboardLayout) -> u8 {
    if layout == KeyboardLayout::Qwerty {
        return key.virtual_key;
    }
    if let Some(phys) = physical_letter_vk(key.scan_code) {
        return phys;
    }
    layout_fallback_vk(key.virtual_key, layout)
}

/// Formats a canonical US-position VK for display under `layout` (e.g. `W` -> `Z` on AZERTY).
fn display_vk_for_layout(vk: u8, layout: KeyboardLayout) -> String {
    let shown = match layout {
        KeyboardLayout::Azerty => match vk {
            b'W' => b'Z',
            b'A' => b'Q',
            b'Q' => b'A',
            b'Z' => b'W',
            other => other,
        },
        KeyboardLayout::Qwertz => match vk {
            b'Y' => b'Z',
            b'Z' => b'Y',
            other => other,
        },
        KeyboardLayout::Auto | KeyboardLayout::Qwerty => vk,
    };
    vk_name(shown)
}

/// Maps a captured `KeyState` during interactive F10 rebinding to the canonical VK
/// stored in `controls.ini`, matching the active keyboard layout.
pub(super) fn canonical_rebind_vk(key: &KeyState) -> u8 {
    normalize_rebind_vk(effective_vk(key, keyboard_layout()))
}
/// Vehicle camera auto-center mode (`vehicle_auto_center` / `LARP_VEHICLE_AUTO_CENTER`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum AutoCenterMode {
    /// Stock title behavior: auto-center vehicle camera normally.
    On = 0,
    /// Hold camera free for 1.5 s after mouse motion, then auto-center smoothly (PC feel).
    #[default]
    Auto = 1,
    /// Never auto-center vehicle camera while in a vehicle.
    Off = 2,
}

impl AutoCenterMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::On => "on",
            Self::Auto => "auto",
            Self::Off => "off",
        }
    }

    pub fn ini_value(self) -> &'static str {
        match self {
            Self::On => "1",
            Self::Auto => "auto",
            Self::Off => "0",
        }
    }

    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Auto,
            2 => Self::Off,
            _ => Self::On,
        }
    }

    pub fn parse(v: &str) -> Option<Self> {
        match v.trim().to_ascii_lowercase().as_str() {
            "auto" | "delay" | "pc" => Some(Self::Auto),
            "0" | "off" | "false" | "no" => Some(Self::Off),
            "1" | "on" | "true" | "yes" => Some(Self::On),
            _ => None,
        }
    }
}

static VEHICLE_AUTO_CENTER_MODE: AtomicU8 = AtomicU8::new(AutoCenterMode::Auto as u8);
/// Start-time `mouse_camera` configuration (`direct` vs `stick`), mirrored from
/// `LARP_MOUSE_CAMERA` env or `controls.ini`; sampled once at boot by `mousehook`.
/// Defaults to `direct` when mouse & keyboard is enabled.
static MOUSE_CAMERA_DIRECT_CONFIG: AtomicBool = AtomicBool::new(true);
static MOUSE_CAMERA_BOOT: OnceLock<bool> = OnceLock::new();
/// `lmb_melee` / `LARP_LMB_MELEE` (off by default): on foot and unarmed, the
/// left mouse button also presses X (melee). Needs the weapon read
/// (`crate::vehicle::is_unarmed`, supported build).
static LMB_MELEE: AtomicBool = AtomicBool::new(false);
/// `ads_sensitivity` / `LARP_ADS_SENS` (1.0 by default: no change): the look
/// sensitivity multiplier while aiming a weapon on foot (stick and direct camera).
static ADS_SENS_BITS: AtomicU32 = AtomicU32::new(0);
/// Aiming a weapon on foot now (set by `mnk_pad`).
static ARMED_AIMING: AtomicBool = AtomicBool::new(false);
/// `walk_scale` / `LARP_WALK_SCALE`: the left stick's length while the walk key is held.
static WALK_SCALE_BITS: AtomicU32 = AtomicU32::new(0);
const DEFAULT_WALK_SCALE: f32 = 0.4;
/// `menu_controls` / `LARP_MENU_CONTROLS` (on by default): the `menu_*` binds in
/// menus and on the phone.
static MENU_CONTROLS: AtomicBool = AtomicBool::new(true);
/// `weapon_wheel_mouse` / `LARP_WEAPON_WHEEL_MOUSE` (on by default): the mouse
/// steers the right stick inside the weapon wheel.
static WEAPON_WHEEL_MOUSE: AtomicBool = AtomicBool::new(true);
/// `wheel_scroll_reverse` (off by default): `wheel_prev` / `wheel_next` swap,
/// so the weapon wheel turns the other way.
static WHEEL_SCROLL_REVERSE: AtomicBool = AtomicBool::new(false);
static KEYBOARD_DRIVING: AtomicBool = AtomicBool::new(false);
/// The capture was let go because the world map opened; taken back when it closes.
static MAP_RELEASED: AtomicBool = AtomicBool::new(false);
/// The window had the mouse when it lost the focus: it takes it back when the
/// focus returns other than by a click.
static FOCUS_RELEASED: AtomicBool = AtomicBool::new(false);
/// `wheel_slot_keys` / `LARP_WHEEL_SLOT_KEYS` (on by default): the weapon
/// wheel shows the key of each slot that has one.
static WHEEL_SLOT_KEYS: AtomicBool = AtomicBool::new(true);
/// `wheel_slot_cycle` / `LARP_WHEEL_SLOT_CYCLE` (on by default): pressing the
/// slot key of the weapon in hand draws the slot's next item, then the fists.
static WHEEL_SLOT_CYCLE: AtomicBool = AtomicBool::new(true);
/// The player let the mouse go with `release_mouse`: it stays free until they
/// take it back.
static KEY_RELEASED: AtomicBool = AtomicBool::new(false);
/// Capture handoff across the F1 / F10 settings menu open/close lifecycle
/// (matching `MAP_RELEASED`): 0 = idle, 1 = hotkey released capture before the
/// 8 ms poll thread opened the menu, 2 = menu observed open (re-capture on close).
const MENU_CAP_IDLE: u8 = 0;
const MENU_CAP_F10_PENDING: u8 = 1;
const MENU_CAP_OPEN: u8 = 2;
static MENU_CAPTURE: AtomicU8 = AtomicU8::new(MENU_CAP_IDLE);
/// True while the player holds `right_stick_mouse` (default Alt) under
/// `LARP_MOUSE_CAMERA=direct` to steer the 360-degree Right Stick with the mouse.
static RIGHT_STICK_MOUSE_ACTIVE: AtomicBool = AtomicBool::new(false);
/// Cached map-open flag updated every 8 ms poll so high-rate `WM_INPUT` packets
/// avoid calling `mapmouse::is_map_active()` during live captured gameplay (with
/// a 50 ms staleness guard for hybrid `HOST_PAD_USED` sessions).
static MAP_OPEN_HINT: AtomicBool = AtomicBool::new(false);
static LAST_MAP_POLL_US: AtomicU64 = AtomicU64::new(0);
const MAP_HINT_MAX_AGE_US: u64 = 50_000;

pub fn right_stick_mouse_active() -> bool {
    RIGHT_STICK_MOUSE_ACTIVE.load(Ordering::Relaxed)
}

pub fn parse_mouse_camera(v: &str) -> Option<bool> {
    match v.trim().to_ascii_lowercase().as_str() {
        "direct" | "1" | "native" => Some(true),
        "stick" | "0" | "off" | "false" | "no" | "emulated" => Some(false),
        _ => None,
    }
}

pub fn mouse_camera_env() -> Option<bool> {
    std::env::var("LARP_MOUSE_CAMERA")
        .ok()
        .as_deref()
        .and_then(parse_mouse_camera)
}

const MIN_SENS: f32 = 0.05;
const MAX_SENS: f32 = 10.0;

/// The keys that fly an aircraft from the pilot's seat (`flight_*`,
/// `flight_gear` in `controls.ini`). All unbound by default (the Modern PC
/// profile): mouse & keyboard then flies as before, through the on-foot keys.
#[derive(Clone, Debug, Default, PartialEq)]
struct FlightBinds {
    throttle_up: Vec<u8>,
    throttle_down: Vec<u8>,
    yaw_left: Vec<u8>,
    yaw_right: Vec<u8>,
    pitch_down: Vec<u8>,
    pitch_up: Vec<u8>,
    roll_left: Vec<u8>,
    roll_right: Vec<u8>,
    fire: Vec<u8>,
    gear: Vec<u8>,
    /// Held while the mouse flies (`flight_mouse`): it turns the camera.
    look: Vec<u8>,
}

impl FlightBinds {
    fn all(&self) -> impl Iterator<Item = u8> + '_ {
        [
            &self.throttle_up,
            &self.throttle_down,
            &self.yaw_left,
            &self.yaw_right,
            &self.pitch_down,
            &self.pitch_up,
            &self.roll_left,
            &self.roll_right,
            &self.fire,
            &self.gear,
            &self.look,
        ]
        .into_iter()
        .flatten()
        .copied()
    }

    /// Any flight key is bound: only then is the pilot's seat read and flown.
    fn any(&self) -> bool {
        self.all().next().is_some()
    }

    fn claims(&self, vk: u8) -> bool {
        self.all().any(|k| vk_matches(k, vk))
    }

    fn isolated_bits(&self) -> u32 {
        let mut bits = 0u32;
        if !self.yaw_left.is_empty() {
            bits |= X;
        }
        if !self.yaw_right.is_empty() {
            bits |= B;
        }
        if !self.fire.is_empty() {
            bits |= RIGHT_SHOULDER;
        }
        if !self.gear.is_empty() {
            bits |= LEFT_STICK;
        }
        bits
    }
}

pub(crate) const VK_WHEEL_UP: u8 = 0xE8;
pub(crate) const VK_WHEEL_DOWN: u8 = 0xE9;

const MB_LEFT: u32 = 1 << 0;
const MB_RIGHT: u32 = 1 << 1;
const MB_MIDDLE: u32 = 1 << 2;
const MB_X1: u32 = 1 << 3;
const MB_X2: u32 = 1 << 4;
const MB_WHEEL_UP: u32 = 1 << 5;
const MB_WHEEL_DOWN: u32 = 1 << 6;

#[derive(Clone, Debug, Default, PartialEq)]
struct MenuBinds {
    select: Vec<u8>,
    back: Vec<u8>,
    tab_prev: Vec<u8>,
    tab_next: Vec<u8>,
    up: Vec<u8>,
    down: Vec<u8>,
    left: Vec<u8>,
    right: Vec<u8>,
    x: Vec<u8>,
    y: Vec<u8>,
    /// Held: the mouse places the right stick.
    look: Vec<u8>,
}

impl MenuBinds {
    /// Each bind with the pad button it presses.
    fn buttons(&self) -> [(&[u8], u32); 10] {
        [
            (&self.select, A),
            (&self.back, B),
            (&self.tab_prev, LEFT_SHOULDER),
            (&self.tab_next, RIGHT_SHOULDER),
            (&self.up, UP),
            (&self.down, DOWN),
            (&self.left, LEFT),
            (&self.right, RIGHT),
            (&self.x, X),
            (&self.y, Y),
        ]
    }

    fn all(&self) -> impl Iterator<Item = u8> + '_ {
        self.buttons().into_iter().flat_map(|(vks, _)| vks).chain(&self.look).copied()
    }

    /// Any menu key is bound: only then do menus read keys of their own.
    fn any(&self) -> bool {
        self.all().next().is_some()
    }

    fn claims(&self, vk: u8) -> bool {
        self.all().any(|k| vk_matches(k, vk))
    }
}

/// The keys of the world map (`map_*`). Its mouse buttons and wheel reach it
/// as window messages (`crate::mapmouse`), its keyboard keys by [`mnk_pad`].
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct MapBinds {
    select: Vec<u8>,
    drag: Vec<u8>,
    action: Vec<u8>,
    back: Vec<u8>,
    tab_prev: Vec<u8>,
    tab_next: Vec<u8>,
    zoom_in: Vec<u8>,
    zoom_out: Vec<u8>,
    side_menu: Vec<u8>,
    list_up: Vec<u8>,
    list_down: Vec<u8>,
    list_left: Vec<u8>,
    list_right: Vec<u8>,
}

/// What a key does on the world map.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MapAction {
    Button(u32),
    ZoomIn,
    ZoomOut,
}

impl MapBinds {
    fn actions(&self) -> [(&[u8], MapAction); 12] {
        use MapAction::{Button, ZoomIn, ZoomOut};
        [
            (&self.select, Button(A)),
            (&self.action, Button(X)),
            (&self.back, Button(B)),
            (&self.tab_prev, Button(LEFT_SHOULDER)),
            (&self.tab_next, Button(RIGHT_SHOULDER)),
            (&self.side_menu, Button(RIGHT)),
            (&self.list_up, Button(UP)),
            (&self.list_down, Button(DOWN)),
            (&self.list_left, Button(LEFT)),
            (&self.list_right, Button(RIGHT)),
            (&self.zoom_in, ZoomIn),
            (&self.zoom_out, ZoomOut),
        ]
    }

    /// What `vk` does on the map besides dragging it.
    pub(crate) fn action(&self, vk: u8) -> Option<MapAction> {
        self.actions().into_iter().find(|(vks, _)| vks.contains(&vk)).map(|(_, action)| action)
    }

    pub(crate) fn drags(&self, vk: u8) -> bool {
        self.drag.contains(&vk)
    }

    fn keyboard(&self) -> impl Iterator<Item = u8> + '_ {
        self.actions().into_iter().flat_map(|(vks, _)| vks).copied().filter(|&vk| !is_mouse_vk(vk))
    }

    /// Any keyboard key is bound: only then does the map take keys from gameplay.
    fn any_keyboard(&self) -> bool {
        self.keyboard().next().is_some()
    }

    fn claims(&self, vk: u8) -> bool {
        self.keyboard().any(|k| vk_matches(k, vk))
    }
}

pub(crate) fn map_binds() -> MapBinds {
    load_config().map.clone()
}

/// The keys of prompts outside menus ([`PromptKeys`]).
#[derive(Clone, Debug, Default, PartialEq)]
struct PromptBinds {
    /// By [`PromptKey`].
    presses: [Vec<u8>; PROMPT_KEYS],
    up: Vec<u8>,
    down: Vec<u8>,
}

impl PromptBinds {
    fn any(&self) -> bool {
        self.presses.iter().chain([&self.up, &self.down]).any(|vks| !vks.is_empty())
    }
}

/// The keys that press a button only while a prompt asks for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PromptKey {
    Click,
    Back,
    Left,
    Right,
    FocusMain,
    FocusA,
    FocusB,
    FocusY,
    SwimUp,
    SwimDown,
    QuickPrev,
    QuickNext,
    QuickX,
    QuickMenu,
    /// The menus' own keys, for a thing in the player's hands ([`holds_thing`]).
    UiSelect,
    UiBack,
    UiPrev,
    UiNext,
    PhoneSelect,
    CatchPhoto,
    QuickB,
    Interact,
}

const PROMPT_KEYS: usize = 22;

const PROMPT_KEY_NAMES: [&str; PROMPT_KEYS] = [
    "Click",
    "Back",
    "Left",
    "Right",
    "FocusMain",
    "FocusA",
    "FocusB",
    "FocusY",
    "SwimUp",
    "SwimDown",
    "QuickPrev",
    "QuickNext",
    "QuickX",
    "QuickMenu",
    "UiSelect",
    "UiBack",
    "UiPrev",
    "UiNext",
    "PhoneSelect",
    "CatchPhoto",
    "QuickB",
    "Interact",
];

/// The rows of the fallback section, each a button of the pad. Triggers have
/// [`BASE_LT`] and [`BASE_RT`] for a bit.
const BASE: [(&str, larp_core::pad::PadControl, u32); 16] = {
    use larp_core::pad::PadControl as C;
    [
        ("base_a", C::A, A),
        ("base_b", C::B, B),
        ("base_x", C::X, X),
        ("base_y", C::Y, Y),
        ("base_lb", C::LeftShoulder, LEFT_SHOULDER),
        ("base_rb", C::RightShoulder, RIGHT_SHOULDER),
        ("base_lt", C::LeftTrigger, BASE_LT),
        ("base_rt", C::RightTrigger, BASE_RT),
        ("base_up", C::Up, UP),
        ("base_down", C::Down, DOWN),
        ("base_left", C::Left, LEFT),
        ("base_right", C::Right, RIGHT),
        ("base_ls", C::LeftStick, LEFT_STICK),
        ("base_rs", C::RightStick, RIGHT_STICK),
        ("base_menu", C::Menu, MENU),
        ("base_view", C::View, VIEW),
    ]
};
const BASE_LT: u32 = 1 << 30;
const BASE_RT: u32 = 1 << 31;
/// The most fallback keys read: [`Situation::base`] has a bit for each.
const BASE_KEYS: usize = 64;

/// The fallback keys `(key, button)`, in the order of [`BASE`]. Where two
/// buttons of one key are on screen at once it is the first.
fn base_keys(keys: impl Fn(&str) -> Vec<u8>) -> Vec<(u8, u32)> {
    let mut found: Vec<(u8, u32)> = Vec::new();
    for (key, _, bit) in BASE {
        for vk in keys(key) {
            if found.len() < BASE_KEYS && !found.contains(&(vk, bit)) {
                found.push((vk, bit));
            }
        }
    }
    found
}

/// Which of the fallback keys have a job while the title shows these prompts:
/// those of a button on screen. A key whose job in play is that button or
/// another one on screen keeps it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OnFootAction {
    Sprint,
    Jump,
    Reload,
    Interact,
    Cover,
    Crouch,
}

fn active_on_foot_scheme() -> crate::vehicle::ControlScheme {
    crate::vehicle::control_scheme().unwrap_or(crate::vehicle::ControlScheme::Classic)
}

fn on_foot_action_button(
    action: OnFootAction,
    scheme: crate::vehicle::ControlScheme,
    raw_default_layout: bool,
) -> u32 {
    use crate::vehicle::ControlScheme as S;
    if raw_default_layout || scheme == S::Classic {
        match action {
            OnFootAction::Sprint => A,
            OnFootAction::Jump => X,
            OnFootAction::Reload => B,
            OnFootAction::Interact => RIGHT,
            OnFootAction::Cover => RIGHT_SHOULDER,
            OnFootAction::Crouch => LEFT_STICK,
        }
    } else {
        match action {
            OnFootAction::Sprint => LEFT_STICK,
            OnFootAction::Jump => A,
            OnFootAction::Reload => X,
            OnFootAction::Interact => RIGHT,
            OnFootAction::Cover => RIGHT_SHOULDER,
            OnFootAction::Crouch => B,
        }
    }
}

fn swap_button_pair(bits: u32, a: u32, b: u32) -> u32 {
    let has_a = bits & a != 0;
    let has_b = bits & b != 0;
    let mut out = bits & !(a | b);
    if has_a {
        out |= b;
    }
    if has_b {
        out |= a;
    }
    out
}

fn swap_left_handed_buttons(bits: u32, swap_shoulders: bool, swap_stick_clicks: bool) -> u32 {
    let mut out = bits;
    if swap_shoulders {
        out = swap_button_pair(out, LEFT_SHOULDER, RIGHT_SHOULDER);
    }
    if swap_stick_clicks {
        out = swap_button_pair(out, LEFT_STICK, RIGHT_STICK);
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SchemeAdapter {
    scheme: crate::vehicle::ControlScheme,
    raw_default_layout: bool,
}

impl SchemeAdapter {
    fn current(cfg: &Bindings) -> Self {
        Self::new(active_on_foot_scheme(), cfg.raw_default_layout)
    }

    const fn new(scheme: crate::vehicle::ControlScheme, raw_default_layout: bool) -> Self {
        Self { scheme, raw_default_layout }
    }

    fn is_left_handed(self) -> bool {
        !self.raw_default_layout && self.scheme == crate::vehicle::ControlScheme::LeftHanded
    }

    fn action_button(self, action: OnFootAction) -> u32 {
        on_foot_action_button(action, self.scheme, self.raw_default_layout)
    }

    fn swap_buttons(self, bits: u32, swap_shoulders: bool, swap_stick_clicks: bool) -> u32 {
        if self.is_left_handed() {
            swap_left_handed_buttons(bits, swap_shoulders, swap_stick_clicks)
        } else {
            bits
        }
    }

    fn swap_triggers(self, lt: &mut f32, rt: &mut f32) {
        if self.is_left_handed() {
            std::mem::swap(lt, rt);
        }
    }

    fn swap_sticks(self, lx: &mut f32, ly: &mut f32, rx: &mut f32, ry: &mut f32) {
        if self.is_left_handed() {
            std::mem::swap(lx, rx);
            std::mem::swap(ly, ry);
        }
    }
}

fn base_wanted(cfg: &Bindings, shown: &[&[larp_core::pad::PadControl]], driving: bool) -> u64 {
    let adapter = SchemeAdapter::current(cfg);
    let asked = BASE
        .iter()
        .filter(|(_, control, _)| shown.iter().any(|icon| icon.contains(control)))
        .fold(0, |all, &(_, _, bit)| all | bit);
    let isolated = if driving { cfg.drive.isolated_bits() } else { 0 };
    let plays = |vk: u8| -> u32 {
        let mut buttons = cfg
            .buttons
            .iter()
            .filter(|&&(key, _)| vk_matches(key, vk))
            .fold(0, |all, &(_, bit)| all | bit);
        buttons = cfg
            .on_foot_buttons
            .iter()
            .map(|&(key, action)| (key, adapter.action_button(action)))
            .filter(|&(key, bit)| (bit & isolated) == 0 && vk_matches(key, vk))
            .fold(buttons, |all, (_, bit)| all | bit);
        if !driving && has_key(&cfg.melee_vks, vk) {
            buttons |= melee_button();
        }
        let also = [(&cfg.aim_vks, BASE_LT), (&cfg.shoot_vks, BASE_RT), (&cfg.focus_vks, LEFT_STICK | RIGHT_STICK)];
        let mut all = also.iter().filter(|(vks, _)| has_key(vks, vk)).fold(buttons, |all, &(_, bit)| all | bit);
        if !driving && adapter.is_left_handed() {
            all = adapter.swap_buttons(all, true, true);
            all = swap_button_pair(all, BASE_LT, BASE_RT);
        }
        all
    };
    let wanted = cfg.base.iter().enumerate().filter(|&(_, &(vk, bit))| asked & bit != 0 && plays(vk) & asked == 0);
    wanted.fold(0, |all, (at, _)| all | 1 << at)
}

/// A fallback key keeps the job it had when it was pressed until it is let go.
#[derive(Debug, Default)]
struct BaseLatch {
    down: u64,
    kept: u64,
}

impl BaseLatch {
    fn update(&mut self, wanted: u64, down: u64) -> u64 {
        self.kept = (self.kept & self.down & down) | (wanted & down & !self.down);
        self.down = down;
        self.kept
    }
}

fn base_control_name(bit: u32) -> &'static str {
    BASE.iter().find(|&&(_, _, b)| b == bit).map_or("base_unknown", |&(name, _, _)| name)
}

fn base_pad_control(bit: u32) -> Option<larp_core::pad::PadControl> {
    BASE.iter().find(|&&(_, _, b)| b == bit).map(|&(_, control, _)| control)
}

fn active_prompt_names(prompted: &[Option<u32>; PROMPT_KEYS]) -> Vec<String> {
    prompted
        .iter()
        .enumerate()
        .filter_map(|(i, bit)| {
            let bit = (*bit)?;
            let btn = base_pad_control(bit)
                .map(|c| format!("{c:?}"))
                .unwrap_or_else(|| format!("{bit:#x}"));
            Some(format!("{}={btn}", PROMPT_KEY_NAMES[i]))
        })
        .collect()
}

fn held_key_names(keys: &[KeyState], mb: u32) -> Vec<String> {
    let layout = keyboard_layout();
    let mut out = Vec::new();
    for k in keys {
        let vk = effective_vk(k, layout);
        if vk != 0 {
            let name = display_vk_for_layout(vk, layout);
            if !out.contains(&name) {
                out.push(name);
            }
        }
    }
    for (bit, vk) in [
        (MB_LEFT, 0x01),
        (MB_RIGHT, 0x02),
        (MB_MIDDLE, 0x04),
        (MB_X1, 0x05),
        (MB_X2, 0x06),
        (MB_WHEEL_UP, VK_WHEEL_UP),
        (MB_WHEEL_DOWN, VK_WHEEL_DOWN),
    ] {
        if (mb & bit) != 0 {
            let name = display_vk_for_layout(vk, layout);
            if !out.contains(&name) {
                out.push(name);
            }
        }
    }
    out
}

fn format_hud_slots(slots: &[(String, String, String)]) -> Vec<String> {
    slots
        .iter()
        .filter(|(p, s, t)| !p.is_empty() || !s.is_empty() || !t.is_empty())
        .map(|(p, s, t)| match (s.is_empty(), t.is_empty()) {
            (true, true) => p.clone(),
            (false, true) => format!("{p} [{s}]"),
            (true, false) => format!("{p} ({t})"),
            (false, false) => format!("{p} [{s}] ({t})"),
        })
        .collect()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct BaseAuditExtra {
    seat: crate::vehicle::Seat,
    aiming: bool,
    unarmed: Option<bool>,
    diegetic_minigame: bool,
    loadout_prompt: bool,
    cinematic_alt: bool,
    ui: crate::mousehook::UiState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BaseDisplayHit {
    control: &'static str,
    pad: larp_core::pad::PadControl,
    vk: u8,
    alt_vk: Option<u8>,
}

fn active_base_fallbacks(
    situation: &Situation,
    cfg: &Bindings,
    prompt: &PromptPress,
    wheel_held: &[u8],
    keys: &[KeyState],
    mb: u32,
) -> Vec<(&'static str, u8, u32)> {
    if situation.base == 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    for &(vk, _) in &cfg.base {
        if !bound_vk_held(keys, mb, vk) {
            continue;
        }
        let bit = situation.base_button(cfg, prompt, wheel_held, vk);
        if bit != 0 && !out.iter().any(|&(_, existing_vk, existing_bit)| existing_vk == vk && existing_bit == bit) {
            out.push((base_control_name(bit), vk, bit));
        }
    }
    out
}

fn displayed_base_fallbacks(
    display: &Situation,
    cfg: &Bindings,
    occupied: &[(u8, u32)],
    shown: &[&[larp_core::pad::PadControl]],
) -> Vec<BaseDisplayHit> {
    if display.base == 0 || shown.is_empty() {
        return Vec::new();
    }
    let with_base = display.prompt_keys_with_occupied(cfg, occupied);
    let no_base = Situation { base: 0, ..*display };
    let without_base = no_base.prompt_keys_with_occupied(cfg, occupied);
    let empty_prompt = PromptPress::default();
    let mut hits = Vec::new();
    for (control, pad, bit) in BASE {
        if !shown.iter().any(|icon| icon.contains(&pad)) {
            continue;
        }
        let Some(first_vk) = with_base
            .iter()
            .find(|(c, _)| *c == pad)
            .and_then(|(_, vks)| vks.first().copied())
        else {
            continue;
        };
        let alt_vk = without_base
            .iter()
            .find(|(c, _)| *c == pad)
            .and_then(|(_, vks)| vks.first().copied());
        if alt_vk == Some(first_vk) {
            continue;
        }
        if display.base_button(cfg, &empty_prompt, &[], first_vk) == bit {
            hits.push(BaseDisplayHit { control, pad, vk: first_vk, alt_vk });
        }
    }
    hits
}

#[derive(Default)]
struct BaseFallbackAudit {
    pressed: Vec<(u8, u32)>,
    last_display_key: Option<(Situation, Vec<(u8, u32)>, u64)>,
    last_displayed: Vec<BaseDisplayHit>,
    last_logged_prompt_gen: u64,
}

impl BaseFallbackAudit {
    const fn new() -> Self {
        Self {
            pressed: Vec::new(),
            last_display_key: None,
            last_displayed: Vec::new(),
            last_logged_prompt_gen: 0,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn record_presses(
        &mut self,
        situation: &Situation,
        cfg: &Bindings,
        prompt: &PromptPress,
        wheel_held: &[u8],
        keys: &[KeyState],
        mb: u32,
        shown: &[&[larp_core::pad::PadControl]],
        extra: BaseAuditExtra,
    ) -> Vec<(&'static str, u8, u32)> {
        let active = active_base_fallbacks(situation, cfg, prompt, wheel_held, keys, mb);
        let fresh: Vec<_> = active
            .iter()
            .copied()
            .filter(|&(_, vk, bit)| !self.pressed.contains(&(vk, bit)))
            .collect();
        self.pressed = active.iter().map(|&(_, vk, bit)| (vk, bit)).collect();
        if fresh.is_empty() {
            return fresh;
        }
        let (_, snap) = crate::vehicle::latest_prompt_context_with_gen();
        let hud_text = format_hud_slots(&snap.hud_slots);
        let ui_text: Vec<String> = snap.ui_prompts.iter().map(|(t, h)| format!("{t} ({h:#010x})")).collect();
        let interactions: Vec<String> = snap.interactions.iter().map(|h| format!("{h:#010x}")).collect();
        let hud_hashes: Vec<String> = crate::mousehook::latest_hud_hashes().iter().map(|h| format!("{h:#010x}")).collect();
        let camera = crate::vehicle::latest_camera_diag();
        let active_prompts = active_prompt_names(&situation.prompted);
        let held = held_key_names(keys, mb);
        let no_base = Situation { base: 0, ..*situation };
        let without_base = no_base.prompt_keys_with_occupied(cfg, &[]);
        for &(control, vk, bit) in &fresh {
            let pad = base_pad_control(bit);
            let alt = pad.and_then(|c| {
                without_base
                    .iter()
                    .find(|(p, _)| *p == c)
                    .and_then(|(_, vks)| vks.first().copied())
            });
            let kind = match alt {
                None => "only".to_owned(),
                Some(alt_vk) => format!("over_play:{}", shown_vk(alt_vk)),
            };
            tracing::info!(
                control,
                pad = ?pad,
                key = %shown_vk(vk),
                raw_key = %vk_name(vk),
                kind,
                hud_text = ?hud_text,
                ui_text = ?ui_text,
                interactions = ?interactions,
                active_prompts = ?active_prompts,
                ?shown,
                held = ?held,
                context = ?situation.context,
                seat = ?extra.seat,
                in_vehicle = situation.in_vehicle,
                driving = situation.driving,
                flying = situation.flying,
                wheel = ?situation.open_wheel,
                wheel_items_tab = situation.wheel_items_tab,
                partner = situation.partner_open,
                quick = situation.is_quick_open(),
                map = situation.map_open,
                cinematic = situation.cinematic,
                cinematic_alt = extra.cinematic_alt,
                aiming = extra.aiming,
                unarmed = ?extra.unarmed,
                minigame = extra.diegetic_minigame,
                loadout = extra.loadout_prompt,
                can_open = situation.can_open,
                ui = ?extra.ui,
                hud_hashes = ?hud_hashes,
                camera = %camera,
                "base fallback press"
            );
        }
        fresh
    }

    #[allow(clippy::too_many_arguments)]
    fn record_displayed(
        &mut self,
        sit: &Situation,
        cfg: &Bindings,
        occupied: &[(u8, u32)],
        keys: &[KeyState],
        mb: u32,
        shown: &[&[larp_core::pad::PadControl]],
        extra: BaseAuditExtra,
        prompt_gen: u64,
    ) -> bool {
        let tracked_gen = if self.last_displayed.is_empty() { 0 } else { prompt_gen };
        if self
            .last_display_key
            .as_ref()
            .is_some_and(|(prev_sit, prev_occ, prev_gen)| {
                prev_sit == sit && prev_occ.as_slice() == occupied && *prev_gen == tracked_gen
            })
        {
            return false;
        }
        let hits = displayed_base_fallbacks(sit, cfg, occupied, shown);
        let new_tracked_gen = if hits.is_empty() { 0 } else { prompt_gen };
        self.last_display_key = Some((*sit, occupied.to_vec(), new_tracked_gen));
        let hits_changed = hits != self.last_displayed;
        let prompt_changed = !hits.is_empty() && prompt_gen != self.last_logged_prompt_gen;
        if !hits_changed && !prompt_changed {
            return false;
        }
        self.last_displayed = hits.clone();
        if hits.is_empty() {
            return false;
        }
        let (snap_gen, snap) = crate::vehicle::latest_prompt_context_with_gen();
        let effective_gen = prompt_gen.max(snap_gen);
        self.last_logged_prompt_gen = effective_gen;
        self.last_display_key = Some((*sit, occupied.to_vec(), effective_gen));
        let summary: Vec<String> = hits
            .iter()
            .map(|h| match h.alt_vk {
                None => format!("{}={:?}={} (only)", h.control, h.pad, shown_vk(h.vk)),
                Some(alt) => format!(
                    "{}={:?}={} (over_play:{})",
                    h.control,
                    h.pad,
                    shown_vk(h.vk),
                    shown_vk(alt)
                ),
            })
            .collect();
        let hud_text = format_hud_slots(&snap.hud_slots);
        let ui_text: Vec<String> = snap.ui_prompts.iter().map(|(t, h)| format!("{t} ({h:#010x})")).collect();
        let interactions: Vec<String> = snap.interactions.iter().map(|h| format!("{h:#010x}")).collect();
        let hud_hashes: Vec<String> = crate::mousehook::latest_hud_hashes().iter().map(|h| format!("{h:#010x}")).collect();
        let camera = crate::vehicle::latest_camera_diag();
        let active_prompts = active_prompt_names(&sit.prompted);
        let occ_keys: Vec<String> = occupied.iter().map(|&(vk, _)| shown_vk(vk)).collect();
        let held = held_key_names(keys, mb);
        tracing::info!(
            hits = ?summary,
            hud_text = ?hud_text,
            ui_text = ?ui_text,
            interactions = ?interactions,
            active_prompts = ?active_prompts,
            ?shown,
            occupied = ?occ_keys,
            held = ?held,
            context = ?sit.context,
            seat = ?extra.seat,
            in_vehicle = sit.in_vehicle,
            driving = sit.driving,
            flying = sit.flying,
            wheel = ?sit.open_wheel,
            wheel_items_tab = sit.wheel_items_tab,
            partner = sit.partner_open,
            quick = sit.is_quick_open(),
            map = sit.map_open,
            cinematic = sit.cinematic,
            cinematic_alt = extra.cinematic_alt,
            aiming = extra.aiming,
            unarmed = ?extra.unarmed,
            minigame = extra.diegetic_minigame,
            loadout = extra.loadout_prompt,
            can_open = sit.can_open,
            ui = ?extra.ui,
            hud_hashes = ?hud_hashes,
            camera = %camera,
            "base fallback shown"
        );
        true
    }
}

static BASE_FALLBACK_AUDIT: Mutex<BaseFallbackAudit> = Mutex::new(BaseFallbackAudit::new());

/// Keys that each hold a button or trigger of the pad, in one situation.
#[derive(Clone, Debug, Default, PartialEq)]
struct PadBinds(Vec<(Vec<u8>, Press)>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Press {
    Button(u32),
    LeftTrigger,
    RightTrigger,
}

impl PadBinds {
    fn all(&self) -> impl Iterator<Item = u8> + '_ {
        self.0.iter().flat_map(|(vks, _)| vks).copied()
    }

    fn any(&self) -> bool {
        self.all().next().is_some()
    }

    fn claims(&self, vk: u8) -> bool {
        self.all().any(|k| vk_matches(k, vk))
    }

    fn apply(&self, keys: &[KeyState], mb: u32, buttons: &mut u32, left_trigger: &mut f32, right_trigger: &mut f32) {
        for (_, press) in self.0.iter().filter(|(vks, _)| any_bound_vk_held(keys, mb, vks)) {
            match press {
                Press::Button(bit) => *buttons |= bit,
                Press::LeftTrigger => *left_trigger = 1.0,
                Press::RightTrigger => *right_trigger = 1.0,
            }
        }
    }
}

/// The keys that drive (`keyboard_driving`).
#[derive(Clone, Debug, Default, PartialEq)]
struct DriveBinds {
    gas: Vec<u8>,
    brake: Vec<u8>,
    steer_left: Vec<u8>,
    steer_right: Vec<u8>,
    lean_forward: Vec<u8>,
    lean_back: Vec<u8>,
    /// The vehicle's handbrake (Xbox A). In the cinematic camera its key keeps
    /// the on-foot job, so holding Space (Xbox X) switches Auto Drive.
    handbrake: Vec<u8>,
    fire: Vec<u8>,
    horn: Vec<u8>,
    /// D-pad Left: radio on foot, the indicator and vehicle menu at the wheel.
    radio: Vec<u8>,
    headlights: Vec<u8>,
    /// Xbox X, whatever it does there.
    x: Vec<u8>,
    /// Xbox B: cinematic camera (hold) and driving B prompts.
    cinematic: Vec<u8>,
    /// D-pad Right: unhook trailers / jet skis or vehicle contextual actions.
    right: Vec<u8>,
    isolated_disabled: u32,
    headlights_disabled: bool,
}

impl DriveBinds {
    fn isolated_bits(&self) -> u32 {
        let mut bits = self.isolated_disabled;
        if !self.handbrake.is_empty() {
            bits |= A;
        }
        if !self.fire.is_empty() {
            bits |= RIGHT_SHOULDER;
        }
        if !self.horn.is_empty() {
            bits |= LEFT_STICK;
        }
        if !self.headlights.is_empty() || self.headlights_disabled {
            bits |= headlights_button();
        }
        if !self.x.is_empty() {
            bits |= X;
        }
        if !self.cinematic.is_empty() {
            bits |= B;
        }
        if !self.right.is_empty() {
            bits |= RIGHT;
        }
        bits
    }

    /// Whether the wheel takes `vk` from its on-foot action. In the cinematic
    /// camera the handbrake and drive-by keys leave it there, for the Auto
    /// Drive and camera speed prompts. While the D-pad Down quick options bar
    /// is open, `cinematic` yields so `quick_b` ("Remove
    /// Markers") owns B cleanly.
    fn claims(&self, vk: u8, cinematic: bool, quick_open: bool) -> bool {
        let takes = |vks: &[u8]| vks.iter().any(|&bound| vk_matches(bound, vk));
        [&self.gas, &self.brake, &self.steer_left, &self.steer_right, &self.lean_forward, &self.lean_back, &self.horn, &self.radio, &self.headlights, &self.x, &self.right]
            .into_iter()
            .any(|vks| takes(vks))
            || (!quick_open && takes(&self.cinematic))
            || (!cinematic && (takes(&self.handbrake) || takes(&self.fire)))
    }
}

/// Application hotkeys (`controls.ini`), keyboard keys only.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct HotkeyBinds {
    /// Opens and closes the settings menu. Never empty.
    pub(crate) settings_menu: Vec<u8>,
    pub(crate) perf_overlay: Vec<u8>,
    pub(crate) screenshot: Vec<u8>,
    pub(crate) first_person: Vec<u8>,
    auto_center: Vec<u8>,
    on_foot_mode: Vec<u8>,
    release_mouse: Vec<u8>,
    sensitivity_down: Vec<u8>,
    sensitivity_up: Vec<u8>,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct WheelBinds {
    prev: Vec<u8>,
    next: Vec<u8>,
    slots: [Vec<u8>; 8],
    /// The wheel's items and actions.
    items: PadBinds,
    /// Of `items`, the key that selects.
    select: Vec<u8>,
    /// Opens the wheel and closes it, without being held.
    toggle: Vec<u8>,
    /// Closes the wheel when `toggle` opened it.
    close: Vec<u8>,
    /// As `prev` / `next`, for the radio and vehicle menu, which the title
    /// shows in the same HUD component.
    radio_prev: Vec<u8>,
    radio_next: Vec<u8>,
    /// The radio and vehicle menu's other buttons.
    radio_items: PadBinds,
    /// In a vehicle: opens that menu and closes it, without being held.
    radio_toggle: Vec<u8>,
    /// As `toggle`, for the options of D-pad Down.
    quick_toggle: Vec<u8>,
    /// In a vehicle: holds D-pad Right and lets go of it.
    partner_toggle: Vec<u8>,
    /// Closes that menu when `radio_toggle` opened it.
    radio_close: Vec<u8>,
}

impl WheelBinds {
    /// The keys of a step back and one on, in a list (the radio menu) or round
    /// the wheel; `reverse` is `wheel_scroll_reverse`.
    fn steps(&self, list: bool, reverse: bool) -> (&[u8], &[u8]) {
        let (prev, next) = if list { (&self.radio_prev, &self.radio_next) } else { (&self.prev, &self.next) };
        if reverse { (next, prev) } else { (prev, next) }
    }

    fn claims_in_wheel(&self, vk: u8) -> bool {
        has_key(&self.prev, vk) || has_key(&self.next, vk) || has_key(&self.close, vk) || self.claims_slot(vk)
    }

    fn claims_in_radio(&self, vk: u8) -> bool {
        has_key(&self.radio_prev, vk) || has_key(&self.radio_next, vk) || self.radio_items.claims(vk) || has_key(&self.radio_close, vk)
    }

    fn claims_slot(&self, vk: u8) -> bool {
        self.slots.iter().any(|s| has_key(s, vk))
    }

    fn claims_active_slot(&self, vk: u8, direct: bool, unarmed_available: bool) -> bool {
        self.slots.iter().enumerate().any(|(idx, s)| {
            let active = if idx == usize::from(UNARMED_SECTOR) { unarmed_available } else { direct };
            active && has_key(s, vk)
        })
    }
}

/// Pad buttons explicitly disabled via `none` per context (blocking `base_*` fallback there).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct DisabledBase {
    menu: u32,
    phone: u32,
    map: u32,
    arcade: u32,
    wheel: u32,
    radio: u32,
    quick: u32,
    partner: u32,
    driving: u32,
}

#[derive(Clone, Debug, PartialEq)]
struct Bindings {
    /// [`base_keys`].
    base: Vec<(u8, u32)>,
    disabled_base: DisabledBase,
    /// Cross-context gameplay buttons active on foot and in vehicles (unless claimed).
    buttons: Vec<(u8, u32)>,
    on_foot_buttons: Vec<(u8, OnFootAction)>,
    raw_default_layout: bool,
    melee_vks: Vec<u8>,
    /// Keys that press LS + RS together (Focus / Special).
    focus_vks: Vec<u8>,
    /// Keys that toggle keeping the D-pad Down vitals/objective HUD permanently visible.
    vitals_toggle_vks: Vec<u8>,
    /// Keys that trigger WAiNK IT with a single press (auto-holding D-pad Up).
    waink_it_vks: Vec<u8>,
    aim_vks: Vec<u8>,
    shoot_vks: Vec<u8>,
    move_up: Vec<u8>,
    move_down: Vec<u8>,
    move_left: Vec<u8>,
    move_right: Vec<u8>,
    /// The right stick from keys: up, down, left, right.
    look: [Vec<u8>; 4],
    /// Modifier held under `LARP_MOUSE_CAMERA=direct` to steer the analog Right Stick
    /// with the mouse (minigames).
    right_stick_mouse_vks: Vec<u8>,
    /// Held: walk (the left stick shortened to `walk_scale`). None unless
    /// `walk` in controls.ini or `LARP_WALK_KEY` names keys.
    walk_vks: Vec<u8>,
    drive: DriveBinds,
    /// While aiming on foot: D-pad Up / Down (scope and binocular zoom).
    sprint_vks: Vec<u8>,
    crouch_vks: Vec<u8>,
    zoom_in_vks: Vec<u8>,
    zoom_out_vks: Vec<u8>,
    /// Held: the mouse places the left / right stick (puzzle drag). None by default.
    left_drag_vks: Vec<u8>,
    right_drag_vks: Vec<u8>,
    ui_back_vks: Vec<u8>,
    hotkeys: HotkeyBinds,
    /// Pilot-seat keys. None by default.
    flight: FlightBinds,
    menu: MenuBinds,
    /// The keys of a menu that is one row.
    menu_side: PadBinds,
    phone: PadBinds,
    /// Where it goes sideways, before `phone`.
    phone_side: PadBinds,
    map: MapBinds,
    prompt: PromptBinds,
    arcade: PadBinds,
    /// The D-pad of a game on a screen that asks for it.
    arcade_dpad: PadBinds,
    partner: PadBinds,
    wheel: WheelBinds,
}

fn parse_vk(name: &str) -> Option<u8> {
    let s = name.trim().to_ascii_uppercase();
    if s.len() == 1 {
        let b = s.as_bytes()[0];
        if b.is_ascii_alphanumeric() {
            return Some(b);
        }
    }
    if let Some(hex) = s.strip_prefix("0X") {
        if let Ok(v) = u8::from_str_radix(hex, 16) {
            return Some(v);
        }
    }
    match s.as_str() {
        "MOUSE1" | "LMB" | "LEFTMOUSE" => Some(0x01),
        "MOUSE2" | "RMB" | "RIGHTMOUSE" => Some(0x02),
        "MOUSE3" | "MMB" => Some(0x04),
        "MOUSE4" | "XBUTTON1" => Some(0x05),
        "MOUSE5" | "XBUTTON2" => Some(0x06),
        "WHEELUP" | "MWHEELUP" | "SCROLLUP" => Some(VK_WHEEL_UP),
        "WHEELDOWN" | "MWHEELDOWN" | "SCROLLDOWN" => Some(VK_WHEEL_DOWN),
        "SPACE" | "SPACEBAR" => Some(0x20),
        "SHIFT" => Some(0x10),
        "LSHIFT" | "LEFT_SHIFT" | "LEFTSHIFT" => Some(0xA0),
        "RSHIFT" | "RIGHT_SHIFT" | "RIGHTSHIFT" => Some(0xA1),
        "CTRL" | "CONTROL" => Some(0x11),
        "LCTRL" | "LCONTROL" | "LEFT_CTRL" | "LEFTCTRL" => Some(0xA2),
        "RCTRL" | "RCONTROL" | "RIGHT_CTRL" | "RIGHTCTRL" => Some(0xA3),
        "ALT" | "MENU" => Some(0x12),
        "LALT" | "LMENU" | "LEFT_ALT" | "LEFTALT" => Some(0xA4),
        "RALT" | "RMENU" | "RIGHT_ALT" | "RIGHTALT" => Some(0xA5),
        "TAB" => Some(0x09),
        "ENTER" | "RETURN" => Some(0x0D),
        "ESC" | "ESCAPE" => Some(0x1B),
        "BACKSPACE" | "BACK" => Some(0x08),
        "UP" | "ARROW_UP" => Some(0x26),
        "DOWN" | "ARROW_DOWN" => Some(0x28),
        "LEFT" | "ARROW_LEFT" => Some(0x25),
        "RIGHT" | "ARROW_RIGHT" => Some(0x27),
        "CAPSLOCK" | "CAPS" => Some(0x14),
        "INSERT" | "INS" => Some(0x2D),
        "DELETE" | "DEL" => Some(0x2E),
        "HOME" => Some(0x24),
        "END" => Some(0x23),
        "PAGEUP" | "PGUP" => Some(0x21),
        "PAGEDOWN" | "PGDN" => Some(0x22),
        "F1" => Some(0x70),
        "F2" => Some(0x71),
        "F3" => Some(0x72),
        "F4" => Some(0x73),
        "F5" => Some(0x74),
        "F6" => Some(0x75),
        "F7" => Some(0x76),
        "F8" => Some(0x77),
        "F9" => Some(0x78),
        "F10" => Some(0x79),
        "F11" => Some(0x7A),
        "F12" => Some(0x7B),
        "NUM0" | "NUMPAD0" => Some(0x60),
        "NUM1" | "NUMPAD1" => Some(0x61),
        "NUM2" | "NUMPAD2" => Some(0x62),
        "NUM3" | "NUMPAD3" => Some(0x63),
        "NUM4" | "NUMPAD4" => Some(0x64),
        "NUM5" | "NUMPAD5" => Some(0x65),
        "NUM6" | "NUMPAD6" => Some(0x66),
        "NUM7" | "NUMPAD7" => Some(0x67),
        "NUM8" | "NUMPAD8" => Some(0x68),
        "NUM9" | "NUMPAD9" => Some(0x69),
        "NUMMULTIPLY" | "NUMPADMULTIPLY" | "NUM*" => Some(0x6A),
        "NUMADD" | "NUMPADADD" | "NUMPLUS" | "NUM+" => Some(0x6B),
        "NUMSUBTRACT" | "NUMPADSUBTRACT" | "NUMMINUS" | "NUM-" => Some(0x6D),
        "NUMDECIMAL" | "NUMPADDECIMAL" | "NUM." => Some(0x6E),
        "NUMDIVIDE" | "NUMPADDIVIDE" | "NUM/" => Some(0x6F),
        "MINUS" | "-" => Some(0xBD),
        "EQUALS" | "PLUS" | "=" => Some(0xBB),
        "COMMA" | "," => Some(0xBC),
        "PERIOD" | "DOT" | "." => Some(0xBE),
        "SLASH" | "/" => Some(0xBF),
        "SEMICOLON" | ";" => Some(0xBA),
        "LBRACKET" | "[" => Some(0xDB),
        "RBRACKET" | "]" => Some(0xDD),
        "BACKSLASH" | "\\" => Some(0xDC),
        "GRAVE" | "TILDE" | "`" | "~" => Some(0xC0),
        "QUOTE" | "'" => Some(0xDE),
        _ => None,
    }
}

pub(crate) fn vk_name(vk: u8) -> String {
    if vk.is_ascii_uppercase() || vk.is_ascii_digit() {
        return (vk as char).to_string();
    }
    match vk {
        0x01 => "Mouse1".to_owned(),
        0x02 => "Mouse2".to_owned(),
        0x04 => "Mouse3".to_owned(),
        0x05 => "Mouse4".to_owned(),
        0x06 => "Mouse5".to_owned(),
        VK_WHEEL_UP => "WheelUp".to_owned(),
        VK_WHEEL_DOWN => "WheelDown".to_owned(),
        0x20 => "Space".to_owned(),
        0x10 => "Shift".to_owned(),
        0xA0 => "LShift".to_owned(),
        0xA1 => "RShift".to_owned(),
        0x11 => "Ctrl".to_owned(),
        0xA2 => "LCtrl".to_owned(),
        0xA3 => "RCtrl".to_owned(),
        0x12 => "Alt".to_owned(),
        0xA4 => "LAlt".to_owned(),
        0xA5 => "RAlt".to_owned(),
        0x09 => "Tab".to_owned(),
        0x0D => "Enter".to_owned(),
        0x1B => "Esc".to_owned(),
        0x08 => "Backspace".to_owned(),
        0x26 => "Up".to_owned(),
        0x28 => "Down".to_owned(),
        0x25 => "Left".to_owned(),
        0x27 => "Right".to_owned(),
        0x14 => "CapsLock".to_owned(),
        0x2D => "Insert".to_owned(),
        0x2E => "Delete".to_owned(),
        0x24 => "Home".to_owned(),
        0x23 => "End".to_owned(),
        0x21 => "PageUp".to_owned(),
        0x22 => "PageDown".to_owned(),
        0x70..=0x7B => format!("F{}", vk - 0x70 + 1),
        0x60..=0x69 => format!("Num{}", vk - 0x60),
        0x6A => "NumMultiply".to_owned(),
        0x6B => "NumAdd".to_owned(),
        0x6D => "NumSubtract".to_owned(),
        0x6E => "NumDecimal".to_owned(),
        0x6F => "NumDivide".to_owned(),
        0xBD => "Minus".to_owned(),
        0xBB => "Equals".to_owned(),
        0xBC => "Comma".to_owned(),
        0xBE => "Period".to_owned(),
        0xBF => "Slash".to_owned(),
        0xBA => "Semicolon".to_owned(),
        0xDB => "LBracket".to_owned(),
        0xDD => "RBracket".to_owned(),
        0xDC => "Backslash".to_owned(),
        0xC0 => "Grave".to_owned(),
        0xDE => "Quote".to_owned(),
        other => format!("0x{other:02X}"),
    }
}

fn normalize_rebind_vk(vk: u8) -> u8 {
    // Keep LShift/RShift, LCtrl/RCtrl, LAlt/RAlt distinct when rebinding;
    // generic Shift/Ctrl/Alt in presets/INIs still match either side via `vk_matches`.
    vk
}

pub(crate) fn parse_ini_text(text: &str) -> HashMap<String, String> {
    let mut custom = HashMap::new();
    for line in text.trim_start_matches('\u{FEFF}').lines() {
        let t = line.split([';', '#']).next().unwrap_or("").trim();
        if t.is_empty() || t.starts_with('[') {
            continue;
        }
        if let Some((k, v)) = t.split_once('=') {
            let key = k.trim().trim_start_matches('\u{FEFF}').to_ascii_lowercase();
            let val = v.trim().to_owned();
            if !key.is_empty() && !val.is_empty() {
                custom.insert(key, val);
            }
        }
    }
    custom
}

fn read_controls(path: &Path) -> Option<String> {
    std::fs::read(path)
        .ok()
        .map(|bytes| decode_controls(&bytes))
}

/// A `controls.ini`'s bytes as text, as [`read_controls`] decodes them.
fn decode_controls(bytes: &[u8]) -> String {
    let utf16 = |rest: &[u8], word: fn([u8; 2]) -> u16| {
        let words = rest.chunks_exact(2).map(|c| word([c[0], c[1]]));
        char::decode_utf16(words)
            .map(|c| c.unwrap_or('\u{FFFD}'))
            .collect()
    };
    match bytes {
        [0xFF, 0xFE, rest @ ..] => utf16(rest, u16::from_le_bytes),
        [0xFE, 0xFF, rest @ ..] => utf16(rest, u16::from_be_bytes),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

fn key_held_with_layout(keys: &[KeyState], vk: u8, layout: KeyboardLayout) -> bool {
    keys.iter().any(|k| vk_matches(vk, effective_vk(k, layout)))
}

/// Whether `key` is the bound key `bound`, under the keyboard layout in effect.
pub(super) fn key_is(bound: u8, key: &KeyState) -> bool {
    vk_matches(bound, effective_vk(key, KeyboardLayout::from_u8(KEYBOARD_LAYOUT.load(Ordering::Relaxed))))
}

/// Whether a key reported as `actual` is the bound key `bound`.
/// `gameinput::host::keys()` intentionally omits generic VK_SHIFT/CONTROL/MENU
/// (0x10..=0x12) and reports left/right virtual keys (0xA0..=0xA5) instead,
/// while window messages report the generic key.
pub(crate) fn vk_matches(bound: u8, actual: u8) -> bool {
    bound == actual || generic_modifier(bound) == Some(actual) || generic_modifier(actual) == Some(bound)
}

/// Whether `vk` is one of the bound keys `vks` ([`vk_matches`]).
fn has_key(vks: &[u8], vk: u8) -> bool {
    vks.iter().any(|&bound| vk_matches(bound, vk))
}

/// `vks` without mouse buttons and wheel notches.
fn keyboard_only(vks: Vec<u8>) -> Vec<u8> {
    vks.into_iter().filter(|&vk| !is_mouse_vk(vk)).collect()
}

/// Application hotkeys.
pub(crate) fn hotkeys() -> HotkeyBinds {
    load_config().hotkeys.clone()
}

/// `vk` as the key cap of the keyboard layout in effect reads.
fn shown_vk(vk: u8) -> String {
    display_vk_for_layout(vk, keyboard_layout())
}

/// `vks` for a hint, as "F1/F10"; "-" when none is bound.
fn key_names(vks: &[u8]) -> String {
    if vks.is_empty() { "-".to_owned() } else { vks.iter().map(|&vk| shown_vk(vk)).collect::<Vec<_>>().join("/") }
}

/// The `settings_menu` keys for a hint.
pub(crate) fn settings_menu_key_names() -> String {
    key_names(&hotkeys().settings_menu)
}

/// The `perf_overlay` keys for a hint.
pub(crate) fn perf_overlay_key_names() -> String {
    key_names(&hotkeys().perf_overlay)
}

/// Whether any of `vks` is held in `keys`.
pub(super) fn any_key_held(keys: &[KeyState], vks: &[u8]) -> bool {
    vks.iter().any(|&vk| key_held(keys, vk))
}

fn key_held(keys: &[KeyState], vk: u8) -> bool {
    let layout = KeyboardLayout::from_u8(KEYBOARD_LAYOUT.load(Ordering::Relaxed));
    key_held_with_layout(keys, vk, layout)
}

enum UndoSnapshot {
    Bindings {
        entries: HashMap<String, String>,
        profile: Profile,
    },
    Full {
        raw_text: String,
        entries: HashMap<String, String>,
        profile: Profile,
        sens: f32,
        invert_y: bool,
        wheel_invert: bool,
        scope_wheel_zoom: bool,
        keyboard_layout: KeyboardLayout,
        vehicle_auto_center: AutoCenterMode,
        mouse_camera_direct: bool,
        keyboard_driving: bool,
        menu_controls: bool,
        weapon_wheel_mouse: bool,
        wheel_scroll_reverse: bool,
        enabled: bool,
    },
}

struct LiveStore {
    path: PathBuf,
    loaded_from_disk: bool,
    raw_text: String,
    entries: HashMap<String, String>,
    bindings: Arc<Bindings>,
    sens: f32,
    invert_y: bool,
    wheel_invert: bool,
    scope_wheel_zoom: bool,
    keyboard_layout: KeyboardLayout,
    vehicle_auto_center: AutoCenterMode,
    mouse_camera_direct: bool,
    keyboard_driving: bool,
    menu_controls: bool,
    weapon_wheel_mouse: bool,
    wheel_scroll_reverse: bool,
    enabled: bool,
    profile: Profile,
    undo: Option<UndoSnapshot>,
}

fn default_controls_save_path() -> PathBuf {
    if let Ok(explicit) = std::env::var("LARP_CONTROLS_INI") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    let title_storage = crate::runtime::title().storage;
    if !title_storage.as_os_str().is_empty() {
        return title_storage.with_file_name("controls.ini");
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(bin) = exe.parent() {
            if bin
                .file_name()
                .is_some_and(|n| n.eq_ignore_ascii_case("bin"))
                && let Some(root) = bin.parent()
            {
                return root.join("controls.ini");
            }
            return bin.join("controls.ini");
        }
    }
    PathBuf::from("controls.ini")
}

/// The walk keys: `walk` in controls.ini, else `LARP_WALK_KEY`, else none.
fn walk_keys(custom: &HashMap<String, String>) -> Vec<u8> {
    if custom.contains_key("walk") {
        return keys_of(custom, "walk");
    }
    let from_env = std::env::var("LARP_WALK_KEY").ok().map(|keys| HashMap::from([("walk".to_owned(), keys)]));
    from_env.map_or_else(Vec::new, |entries| keys_of(&entries, "walk"))
}

fn build_bindings(custom: &HashMap<String, String>) -> Bindings {
    let keys = |key: &str| keys_of(custom, key);
    let mut buttons: Vec<(u8, u32)> = Vec::new();
    for (key, bit) in [
        ("menu", MENU),
        ("view", VIEW),
        ("enter_vehicle", Y),
        ("weapon_wheel", LEFT_SHOULDER),
        ("look_behind", RIGHT_STICK),
        ("dpad_up", UP),
        ("dpad_down", DOWN),
        ("dpad_left", LEFT),
        ("dpad_right", RIGHT),
    ] {
        buttons.extend(keys(key).into_iter().map(|vk| (vk, bit)));
    }
    let mut on_foot_buttons: Vec<(u8, OnFootAction)> = Vec::new();
    for (key, action) in [
        ("sprint", OnFootAction::Sprint),
        ("jump", OnFootAction::Jump),
        ("reload", OnFootAction::Reload),
        ("interact", OnFootAction::Interact),
        ("cover", OnFootAction::Cover),
        ("crouch", OnFootAction::Crouch),
    ] {
        on_foot_buttons.extend(keys(key).into_iter().map(|vk| (vk, action)));
    }
    let raw_default_layout = match custom.get("profile").and_then(|s| Profile::parse(s)) {
        Some(Profile::Classic) => true,
        Some(Profile::Modern | Profile::Enhanced) => false,
        Some(Profile::Custom) => {
            matches!(custom.get("custom_base").and_then(|s| Profile::parse(s)), Some(Profile::Classic))
        }
        None => keys("sprint").contains(&0x20) && keys("crouch").contains(&0x10),
    };
    let hotkey = |key: &str| keyboard_only(keys(key));
    // The settings menu must stay reachable: with no keyboard key bound, F10 opens it.
    let mut settings_menu = hotkey("settings_menu");
    if settings_menu.is_empty() {
        settings_menu.push(0x79);
    }
    let disabled_bits = |pairs: &[(&str, u32)]| -> u32 {
        pairs
            .iter()
            .filter(|&&(k, _)| controls::is_disabled(custom, k))
            .fold(0u32, |acc, &(_, bit)| acc | bit)
    };
    let disabled_base = DisabledBase {
        menu: disabled_bits(&[
            ("menu_select", A), ("menu_back", B), ("menu_x", X), ("menu_y", Y),
            ("menu_tab_prev", LEFT_SHOULDER), ("menu_tab_next", RIGHT_SHOULDER),
            ("menu_up", UP), ("menu_down", DOWN), ("menu_left", LEFT), ("menu_right", RIGHT),
        ]),
        phone: disabled_bits(&[
            ("phone_select", A), ("phone_back", B), ("phone_x", X), ("phone_y", Y),
            ("phone_tab_prev", LEFT_SHOULDER), ("phone_tab_next", RIGHT_SHOULDER),
            ("phone_up", UP), ("phone_down", DOWN), ("phone_left", LEFT), ("phone_right", RIGHT),
        ]),
        map: disabled_bits(&[
            ("map_select", A), ("map_back", B), ("map_action", X),
            ("map_tab_prev", LEFT_SHOULDER), ("map_tab_next", RIGHT_SHOULDER),
            ("map_zoom_out", BASE_LT), ("map_zoom_in", BASE_RT),
            ("map_list_up", UP), ("map_list_down", DOWN), ("map_list_left", LEFT),
            ("map_list_right", RIGHT), ("map_side_menu", RIGHT),
        ]),
        arcade: disabled_bits(&[
            ("arcade_a", A), ("arcade_b", B), ("arcade_x", X), ("arcade_y", Y), ("arcade_pause", VIEW),
            ("arcade_up", UP), ("arcade_down", DOWN), ("arcade_left", LEFT), ("arcade_right", RIGHT),
        ]),
        wheel: disabled_bits(&[
            ("wheel_a", A), ("wheel_b", B), ("wheel_x", X), ("wheel_y", Y),
            ("wheel_category", RIGHT_SHOULDER), ("wheel_item_prev", BASE_LT), ("wheel_item_next", BASE_RT),
        ]),
        radio: disabled_bits(&[
            ("radio_select", A), ("radio_close", B), ("radio_x", X),
            ("radio_station_prev", LEFT_SHOULDER), ("radio_station_next", RIGHT_SHOULDER),
            ("radio_lt", BASE_LT), ("radio_rt", BASE_RT),
        ]),
        quick: disabled_bits(&[
            ("quick_prev", LEFT_SHOULDER), ("quick_next", RIGHT_SHOULDER),
            ("quick_x", X), ("quick_b", B), ("quick_menu", MENU),
        ]),
        partner: disabled_bits(&[
            ("partner_a", A), ("partner_b", B), ("partner_x", X),
            ("partner_y", Y), ("partner_lb", LEFT_SHOULDER), ("partner_swap", RIGHT_SHOULDER),
        ]),
        driving: disabled_bits(&[("drive_x", X), ("drive_cinematic", B), ("drive_right", RIGHT)]),
    };
    let drive_isolated_disabled = disabled_bits(&[
        ("handbrake", A),
        ("drive_fire", RIGHT_SHOULDER),
        ("horn", LEFT_STICK),
        ("drive_x", X),
        ("drive_cinematic", B),
        ("drive_right", RIGHT),
    ]);

    let drive_headlights_disabled = controls::is_disabled(custom, "headlights");

    Bindings {
        disabled_base,
        buttons,
        on_foot_buttons,
        raw_default_layout,
        melee_vks: keys("melee"),
        focus_vks: keys("focus"),
        vitals_toggle_vks: keys("vitals_toggle"),
        waink_it_vks: keys("waink_it"),
        aim_vks: keys("aim_key"),
        shoot_vks: keys("shoot_key"),
        move_up: keys("move_up"),
        move_down: keys("move_down"),
        move_left: keys("move_left"),
        move_right: keys("move_right"),
        look: ["look_up", "look_down", "look_left", "look_right"].map(keys),
        right_stick_mouse_vks: keys("right_stick_mouse"),
        walk_vks: walk_keys(custom),
        drive: DriveBinds {
            gas: keys("drive_gas"),
            brake: keys("drive_brake"),
            steer_left: keys("steer_left"),
            steer_right: keys("steer_right"),
            lean_forward: keys("lean_forward"),
            lean_back: keys("lean_back"),
            handbrake: keys("handbrake"),
            fire: keys("drive_fire"),
            horn: keys("horn"),
            radio: keys("radio_wheel"),
            headlights: keys("headlights"),
            x: keys("drive_x"),
            cinematic: keys("drive_cinematic"),
            right: keys("drive_right"),
            isolated_disabled: drive_isolated_disabled,
            headlights_disabled: drive_headlights_disabled,
        },
        sprint_vks: keys("sprint"),
        crouch_vks: keys("crouch"),
        zoom_in_vks: keys("aim_zoom_in"),
        zoom_out_vks: keys("aim_zoom_out"),
        left_drag_vks: keys("left_stick_drag"),
        right_drag_vks: keys("right_stick_drag"),
        ui_back_vks: {
            let vks = keys("ui_back");
            if vks.is_empty() { keys("menu_back") } else { vks }
        },
        hotkeys: HotkeyBinds {
            settings_menu,
            perf_overlay: hotkey("perf_overlay"),
            screenshot: hotkey("screenshot"),
            first_person: hotkey("first_person"),
            auto_center: hotkey("auto_center"),
            on_foot_mode: hotkey("on_foot_mode"),
            release_mouse: hotkey("release_mouse"),
            sensitivity_down: hotkey("sensitivity_down"),
            sensitivity_up: hotkey("sensitivity_up"),
        },
        flight: FlightBinds {
            throttle_up: keys("flight_throttle_up"),
            throttle_down: keys("flight_throttle_down"),
            yaw_left: keys("flight_yaw_left"),
            yaw_right: keys("flight_yaw_right"),
            pitch_down: keys("flight_pitch_down"),
            pitch_up: keys("flight_pitch_up"),
            roll_left: keys("flight_roll_left"),
            roll_right: keys("flight_roll_right"),
            fire: keys("flight_fire"),
            gear: keys("flight_gear"),
            look: keys("flight_look"),
        },
        menu: MenuBinds {
            select: keys("menu_select"),
            back: keys("menu_back"),
            tab_prev: keys("menu_tab_prev"),
            tab_next: keys("menu_tab_next"),
            up: keys("menu_up"),
            down: keys("menu_down"),
            left: keys("menu_left"),
            right: keys("menu_right"),
            x: keys("menu_x"),
            y: keys("menu_y"),
            look: keys("menu_look").into_iter().filter(|&vk| !matches!(vk, VK_WHEEL_UP | VK_WHEEL_DOWN)).collect(),
        },
        menu_side: PadBinds(vec![
            (keys("menu_side_prev"), Press::Button(LEFT)),
            (keys("menu_side_next"), Press::Button(RIGHT)),
        ]),
        phone: PadBinds(vec![
            (keys("phone_select"), Press::Button(A)),
            (keys("phone_back"), Press::Button(B)),
            (keys("phone_left"), Press::Button(LEFT)),
            (keys("phone_right"), Press::Button(RIGHT)),
            (keys("phone_up"), Press::Button(UP)),
            (keys("phone_down"), Press::Button(DOWN)),
            (keys("phone_tab_prev"), Press::Button(LEFT_SHOULDER)),
            (keys("phone_tab_next"), Press::Button(RIGHT_SHOULDER)),
            (keys("phone_x"), Press::Button(X)),
            (keys("phone_y"), Press::Button(Y)),
        ]),
        phone_side: PadBinds(vec![
            (keys("phone_side_prev"), Press::Button(LEFT)),
            (keys("phone_side_next"), Press::Button(RIGHT)),
        ]),
        map: MapBinds {
            select: keys("map_select"),
            drag: keys("map_drag").into_iter().filter(|&vk| is_mouse_vk(vk)).collect(),
            action: keys("map_action"),
            back: keys("map_back"),
            tab_prev: keys("map_tab_prev"),
            tab_next: keys("map_tab_next"),
            zoom_in: keys("map_zoom_in"),
            zoom_out: keys("map_zoom_out"),
            side_menu: keys("map_side_menu"),
            list_up: keys("map_list_up"),
            list_down: keys("map_list_down"),
            list_left: keys("map_list_left"),
            list_right: keys("map_list_right"),
        },
        base: base_keys(keys),
        prompt: PromptBinds {
            presses: [
                "prompt_click",
                "prompt_back",
                "prompt_left",
                "prompt_right",
                "focus_main",
                "focus_a",
                "focus_b",
                "focus_y",
                "swim_up",
                "swim_down",
                "quick_prev",
                "quick_next",
                "quick_x",
                "quick_menu",
                "menu_select",
                "menu_back",
                "menu_tab_prev",
                "menu_tab_next",
                "phone_select",
                "catch_photo",
                "quick_b",
                "prompt_lb",
            ]
            .map(keys),
            up: keys("prompt_up"),
            down: keys("prompt_down"),
        },
        arcade: PadBinds(vec![
            (keys("arcade_a"), Press::Button(A)),
            (keys("arcade_b"), Press::Button(B)),
            (keys("arcade_x"), Press::Button(X)),
            (keys("arcade_y"), Press::Button(Y)),
            (keys("arcade_pause"), Press::Button(VIEW)),
        ]),
        arcade_dpad: PadBinds(vec![
            (keys("arcade_up"), Press::Button(UP)),
            (keys("arcade_down"), Press::Button(DOWN)),
            (keys("arcade_left"), Press::Button(LEFT)),
            (keys("arcade_right"), Press::Button(RIGHT)),
        ]),
        partner: PadBinds(vec![
            (keys("partner_a"), Press::Button(A)),
            (keys("partner_b"), Press::Button(B)),
            (keys("partner_x"), Press::Button(X)),
            (keys("partner_y"), Press::Button(Y)),
            (keys("partner_lb"), Press::Button(LEFT_SHOULDER)),
            (keys("partner_swap"), Press::Button(RIGHT_SHOULDER)),
        ]),
        wheel: WheelBinds {
            prev: keys("wheel_prev"),
            next: keys("wheel_next"),
            select: keys("wheel_select"),
            toggle: keys("weapon_wheel_toggle"),
            close: keys("wheel_close"),
            radio_prev: keys("radio_prev"),
            radio_next: keys("radio_next"),
            radio_items: PadBinds(vec![
                (keys("radio_select"), Press::Button(A)),
                (keys("radio_station_prev"), Press::Button(LEFT_SHOULDER)),
                (keys("radio_station_next"), Press::Button(RIGHT_SHOULDER)),
                (keys("radio_x"), Press::Button(X)),
                (keys("radio_lt"), Press::LeftTrigger),
                (keys("radio_rt"), Press::RightTrigger),
            ]),
            radio_toggle: keys("radio_toggle"),
            quick_toggle: keys("quick_toggle"),
            partner_toggle: keys("partner_toggle"),
            radio_close: keys("radio_close"),
            slots: [
                "wheel_slot_1",
                "wheel_slot_2",
                "wheel_slot_3",
                "wheel_slot_4",
                "wheel_slot_5",
                "wheel_slot_6",
                "wheel_slot_7",
                "wheel_slot_8",
            ]
            .map(keys),
            items: PadBinds(vec![
                (keys("wheel_item_prev"), Press::LeftTrigger),
                (keys("wheel_item_next"), Press::RightTrigger),
                (keys("wheel_category"), Press::Button(RIGHT_SHOULDER)),
                (keys("wheel_a"), Press::Button(A)),
                (keys("wheel_b"), Press::Button(B)),
                (keys("wheel_x"), Press::Button(X)),
                (keys("wheel_y"), Press::Button(Y)),
            ]),
        },
    }
}

/// Updates `key = value` inside an INI text in place while preserving comments,
/// sections, and unrelated lines. Removes duplicate `aliases` so old alias keys
/// cannot shadow a newly edited value.
fn upsert_ini_key(text: &str, key: &str, aliases: &[&str], value: &str) -> String {
    let matches_target = |k: &str| -> bool {
        k.eq_ignore_ascii_case(key) || aliases.iter().any(|a| k.eq_ignore_ascii_case(a))
    };
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut out_lines: Vec<String> = Vec::new();
    let mut replaced = false;
    for raw_line in text.trim_start_matches('\u{FEFF}').lines() {
        let trimmed = raw_line.trim();
        let code = trimmed.split([';', '#']).next().unwrap_or("").trim();
        if !code.is_empty()
            && !code.starts_with('[')
            && let Some((lhs, _)) = code.split_once('=')
            && matches_target(lhs.trim())
        {
            if !replaced {
                out_lines.push(format!("{key} = {value}"));
                replaced = true;
            }
            continue;
        }
        out_lines.push(raw_line.to_owned());
    }
    if !replaced {
        if out_lines.is_empty() {
            out_lines.push("# Mouse & Keyboard controls for DarlingLucia (editable live via F1/F10 -> Controls)".to_owned());
        }
        out_lines.push(format!("{key} = {value}"));
    }
    let mut joined = out_lines.join(eol);
    joined.push_str(eol);
    if text.starts_with('\u{FEFF}') {
        joined.insert(0, '\u{FEFF}');
    }
    joined
}

/// Publish a complete first save without replacing a file the store never read.
#[cfg(windows)]
fn publish_new(tmp: &Path, path: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::MoveFileW;

    // canonicalize supplies the extended-length prefix for long Windows paths.
    let from = tmp.canonicalize()?;
    let to = from.with_file_name(path.file_name().ok_or(std::io::ErrorKind::InvalidInput)?);
    let wide = |p: &Path| p.as_os_str().encode_wide().chain(std::iter::once(0)).collect::<Vec<_>>();
    let (from, to) = (wide(&from), wide(&to));
    // SAFETY: both buffers are NUL-terminated and live for the duration of the call.
    if unsafe { MoveFileW(from.as_ptr(), to.as_ptr()) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(windows))]
fn publish_new(tmp: &Path, path: &Path) -> std::io::Result<()> {
    std::fs::hard_link(tmp, path)
}

fn save_atomic(path: &Path, text: &str, can_replace: bool) -> std::io::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let mut attempt = 0;
    let (tmp, mut file) = loop {
        let mut name = path.as_os_str().to_owned();
        name.push(format!(".{}.{attempt}.new", std::process::id()));
        let tmp = PathBuf::from(name);
        match std::fs::File::create_new(&tmp) {
            Ok(file) => break (tmp, file),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => attempt += 1,
            Err(e) => return Err(e),
        }
    };
    let written = std::io::Write::write_all(&mut file, text.as_bytes());
    drop(file);
    let result = written.and_then(|()| {
        if can_replace { std::fs::rename(&tmp, path) } else { publish_new(&tmp, path) }
    });
    let _ = std::fs::remove_file(tmp);
    result
}

fn sync_atomics(s: &LiveStore) {
    SENS_BITS.store(s.sens.to_bits(), Ordering::Relaxed);
    INVERT_Y.store(s.invert_y, Ordering::Relaxed);
    WHEEL_INVERT.store(s.wheel_invert, Ordering::Relaxed);
    SCOPE_WHEEL_ZOOM.store(s.scope_wheel_zoom, Ordering::Relaxed);
    KEYBOARD_LAYOUT.store(s.keyboard_layout as u8, Ordering::Relaxed);
    VEHICLE_AUTO_CENTER_MODE.store(s.vehicle_auto_center as u8, Ordering::Relaxed);
    crate::vehicle::set_auto_center_mode(s.vehicle_auto_center);
    MOUSE_CAMERA_DIRECT_CONFIG.store(s.mouse_camera_direct, Ordering::Relaxed);
    KEYBOARD_DRIVING.store(s.keyboard_driving, Ordering::Relaxed);
    crate::vehicle::set_keyboard_driving(s.keyboard_driving);
    MENU_CONTROLS.store(s.menu_controls, Ordering::Relaxed);
    WEAPON_WHEEL_MOUSE.store(s.weapon_wheel_mouse, Ordering::Relaxed);
    WHEEL_SCROLL_REVERSE.store(s.wheel_scroll_reverse, Ordering::Relaxed);
    MNK_LIVE_ENABLED.store(s.enabled, Ordering::Relaxed);
    crate::vehicle::set_mnk_wants_classic(!s.bindings.raw_default_layout);
    if !s.enabled {
        crate::vehicle::set_mnk_input_active(false);
    }
    RAW_DEFAULT_LAYOUT.store(s.bindings.raw_default_layout, Ordering::Relaxed);
    CONFIG_REV.fetch_add(1, Ordering::Release);
    STORE_INIT.store(true, Ordering::Release);
}

fn store() -> &'static Mutex<LiveStore> {
    static STORE: OnceLock<Mutex<LiveStore>> = OnceLock::new();
    STORE.get_or_init(|| {
        let mut sens = std::env::var("LARP_MOUSE_SENS")
            .ok()
            .and_then(|s| s.trim().parse::<f32>().ok())
            .filter(|v| v.is_finite() && *v > 0.05)
            .unwrap_or(1.0);
        let mut invert_y = std::env::var("LARP_MOUSE_INVERT_Y")
            .is_ok_and(|v| v.trim() == "1");
        let mut wheel_inv = std::env::var("LARP_WHEEL_SCROLL_INVERT")
            .is_ok_and(|v| v.trim() == "1");
        let mut auto_center = std::env::var("LARP_VEHICLE_AUTO_CENTER")
            .ok()
            .and_then(|v| AutoCenterMode::parse(&v))
            .unwrap_or(AutoCenterMode::Auto);
        let mut mouse_camera_direct = mouse_camera_env().unwrap_or(true);
        let mut enabled = controls_mode() != ControlsMode::Pad;

        let mut custom: HashMap<String, String> = HashMap::new();
        let mut raw_text = String::new();
        let mut loaded_path: Option<PathBuf> = None;
        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Ok(explicit) = std::env::var("LARP_CONTROLS_INI") {
            let trimmed = explicit.trim();
            if !trimmed.is_empty() {
                candidates.push(PathBuf::from(trimmed));
            }
        }
        let title_storage = crate::runtime::title().storage;
        if !title_storage.as_os_str().is_empty() {
            candidates.push(title_storage.with_file_name("controls.ini"));
        }
        if let Ok(exe) = std::env::current_exe() {
            if let Some(root) = exe.parent().and_then(|p| p.parent()) {
                candidates.push(root.join("controls.ini"));
                if let Ok(entries) = std::fs::read_dir(root.join("data")) {
                    let mut subdirs: Vec<PathBuf> = entries
                        .flatten()
                        .map(|e| e.path())
                        .filter(|p| p.is_dir())
                        .collect();
                    subdirs.sort();
                    for sub in subdirs {
                        candidates.push(sub.join("controls.ini"));
                    }
                }
            }
            if let Some(bin) = exe.parent() {
                candidates.push(bin.join("controls.ini"));
            }
        }
        if let Ok(cwd) = std::env::current_dir() {
            candidates.push(cwd.join("controls.ini"));
        }
        let mut tried: Vec<String> = Vec::new();
        for path in &candidates {
            tried.push(path.display().to_string());
            if let Some(text) = read_controls(path) {
                custom = parse_ini_text(&text);
                raw_text = text;
                loaded_path = Some(path.clone());
                tracing::info!(
                    path = %path.display(),
                    entries = custom.len(),
                    "loaded custom controls.ini"
                );
                break;
            }
        }
        if custom.is_empty() {
            tracing::warn!(
                searched = %tried.join("; "),
                "no controls.ini found (default keybinds in use). To customise keys, copy controls.example.ini to controls.ini in your Larp folder (next to options.ini), or set LARP_CONTROLS_INI to its full path"
            );
        }

        if let Some(v) = custom
            .get("sensitivity")
            .or_else(|| custom.get("mouse_sensitivity"))
            .and_then(|s| s.parse::<f32>().ok())
        {
            if v.is_finite() && v >= 0.01 {
                sens = v;
            }
        }
        if let Some(v) = custom.get("invert_y") {
            invert_y = v == "1" || v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("on");
        }
        if let Some(v) = custom.get("wheel_invert") {
            wheel_inv = v == "1" || v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("on");
        }
        if let Some(v) = custom.get("vehicle_auto_center")
            && let Some(mode) = AutoCenterMode::parse(v)
        {
            auto_center = mode;
        }
        if mouse_camera_env().is_none()
            && let Some(v) = custom.get("mouse_camera")
            && let Some(direct) = parse_mouse_camera(v)
        {
            mouse_camera_direct = direct;
        }
        if controls_mode() == ControlsMode::Auto
            && let Some(v) = custom.get("enabled")
        {
            enabled = !(v == "0" || v.eq_ignore_ascii_case("false") || v.eq_ignore_ascii_case("off"));
        }
        let on_off = |v: &str| v == "1" || v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("on");
        let off_flag = |v: &str| v == "0" || v.eq_ignore_ascii_case("false") || v.eq_ignore_ascii_case("off");
        let menu_controls = custom
            .get("menu_controls")
            .map(|v| !off_flag(v))
            .unwrap_or_else(menu_controls_default);
        let weapon_wheel_mouse = custom
            .get("weapon_wheel_mouse")
            .map(|v| !off_flag(v))
            .unwrap_or_else(weapon_wheel_mouse_default);
        let wheel_scroll_reverse = custom.get("wheel_scroll_reverse").is_some_and(|v| on_off(v));
        for option in &OPTIONS {
            (option.store)(read_option(option, &custom));
        }
        let (lmb_melee, ads_sens, walk_scale) = (option("lmb_melee") != 0.0, option("ads_sensitivity"), option("walk_scale"));
        let (flight_mouse, drag_range) = (option("flight_mouse") != 0.0, option("stick_drag_range"));

        let profile = infer_profile(&custom);
        // A profile file from before a preset gained or updated flight keys: take the new ones
        // (in memory, and in the text written on the next save).
        let upgraded = upgrade_classic_profile(profile, &mut raw_text, &mut custom);
        if upgraded > 0 {
            tracing::info!(
                profile = profile.as_str(),
                upgraded,
                "controls profile: classic preset bindings updated (puzzle drag, flight keys)"
            );
        }
        if upgrade_format(&mut raw_text, &mut custom) {
            tracing::info!("controls.ini from an earlier version: every key it used is now in it by name");
        }
        let keyboard_driving = keyboard_driving_in(&custom, preset_behind(profile, &custom));
        let bindings = Arc::new(build_bindings(&custom));
        if lmb_melee || ads_sens != 1.0 || !bindings.walk_vks.is_empty() {
            tracing::info!(
                lmb_melee,
                ads_sensitivity = ads_sens,
                walk_keys = ?bindings.walk_vks.iter().map(|&vk| vk_name(vk)).collect::<Vec<_>>(),
                walk_scale,
                "mouse & keyboard extras on"
            );
        }
        if bindings.flight.any() || !bindings.left_drag_vks.is_empty() || !bindings.right_drag_vks.is_empty() {
            let names = |vks: &[u8]| vks.iter().map(|&vk| vk_name(vk)).collect::<Vec<_>>();
            tracing::info!(
                left_stick_drag = ?names(&bindings.left_drag_vks),
                right_stick_drag = ?names(&bindings.right_drag_vks),
                stick_drag_range = drag_range,
                flight_keys = bindings.flight.any(),
                flight_mouse,
                "mouse & keyboard: puzzle drag / pilot-seat flight keys"
            );
        }
        let scope_wheel_zoom = custom.get("scroll_scope_zoom").is_none_or(|v| on_off(v));
        let keyboard_layout = std::env::var("LARP_KEYBOARD_LAYOUT")
            .ok()
            .and_then(|v| KeyboardLayout::parse(&v))
            .or_else(|| custom.get("keyboard_layout").and_then(|v| KeyboardLayout::parse(v)))
            .unwrap_or(KeyboardLayout::Auto);
        tracing::info!(
            sensitivity = sens,
            invert_y,
            wheel_invert = wheel_inv,
            scroll_scope_zoom = scope_wheel_zoom,
            keyboard_layout = keyboard_layout.as_str(),
            binds = bindings.buttons.len(),
            profile = profile.as_str(),
            keyboard_driving,
            "mouse & keyboard config ready"
        );

        let live = LiveStore {
            loaded_from_disk: loaded_path.is_some(),
            path: loaded_path.unwrap_or_else(default_controls_save_path),
            raw_text,
            entries: custom,
            bindings,
            sens,
            invert_y,
            wheel_invert: wheel_inv,
            scope_wheel_zoom,
            keyboard_layout,
            vehicle_auto_center: auto_center,
            mouse_camera_direct,
            keyboard_driving,
            menu_controls,
            weapon_wheel_mouse,
            wheel_scroll_reverse,
            enabled,
            profile,
            undo: None,
        };
        sync_atomics(&live);
        Mutex::new(live)
    })
}

/// Returns the active bindings snapshot (cached per thread via `CONFIG_REV` so
/// the 8 ms poll never contends on `store()` unless settings were edited).
fn load_config() -> Arc<Bindings> {
    if !STORE_INIT.load(Ordering::Acquire) {
        let _ = store();
    }
    thread_local! {
        static CACHE: std::cell::RefCell<Option<(u64, Arc<Bindings>)>> = const { std::cell::RefCell::new(None) };
    }
    let rev = CONFIG_REV.load(Ordering::Acquire);
    CACHE.with(|cell| {
        if let Some((cached_rev, ref b)) = *cell.borrow()
            && cached_rev == rev
        {
            return Arc::clone(b);
        }
        let guard = store().lock().unwrap_or_else(|e| e.into_inner());
        let b = Arc::clone(&guard.bindings);
        let cur_rev = CONFIG_REV.load(Ordering::Acquire);
        drop(guard);
        *cell.borrow_mut() = Some((cur_rev, Arc::clone(&b)));
        b
    })
}

/// An option of `controls.ini` that is one number, or on (1) and off (0).
struct NumberOption {
    key: &'static str,
    /// The variable read when the file does not name it.
    env: &'static str,
    default: f32,
    range: (f32, f32),
    load: fn() -> f32,
    store: fn(f32),
}

static OPTIONS: [NumberOption; 16] = [
    NumberOption {
        key: "lmb_melee",
        env: "LARP_LMB_MELEE",
        default: 0.0,
        range: (0.0, 1.0),
        load: || f32::from(LMB_MELEE.load(Ordering::Relaxed)),
        store: |v| LMB_MELEE.store(v != 0.0, Ordering::Relaxed),
    },
    NumberOption {
        key: "aim_toggle",
        env: "LARP_AIM_TOGGLE",
        default: 0.0,
        range: (0.0, 1.0),
        load: || f32::from(AIM_TOGGLE.load(Ordering::Relaxed)),
        store: |v| AIM_TOGGLE.store(v != 0.0, Ordering::Relaxed),
    },
    NumberOption {
        key: "sprint_toggle",
        env: "LARP_SPRINT_TOGGLE",
        default: 0.0,
        range: (0.0, 1.0),
        load: || f32::from(SPRINT_TOGGLE.load(Ordering::Relaxed)),
        store: |v| SPRINT_TOGGLE.store(v != 0.0, Ordering::Relaxed),
    },
    NumberOption {
        key: "ads_sensitivity",
        env: "LARP_ADS_SENS",
        default: 1.0,
        range: (0.1, 2.0),
        load: ads_multiplier,
        store: |v| ADS_SENS_BITS.store(v.to_bits(), Ordering::Relaxed),
    },
    NumberOption {
        key: "walk_scale",
        env: "LARP_WALK_SCALE",
        default: DEFAULT_WALK_SCALE,
        range: (0.1, 0.95),
        load: walk_scale,
        store: |v| WALK_SCALE_BITS.store(v.to_bits(), Ordering::Relaxed),
    },
    NumberOption {
        key: "flight_mouse",
        env: "LARP_FLIGHT_MOUSE",
        default: 0.0,
        range: (0.0, 1.0),
        load: || f32::from(FLIGHT_MOUSE.load(Ordering::Relaxed)),
        store: |v| FLIGHT_MOUSE.store(v != 0.0, Ordering::Relaxed),
    },
    NumberOption {
        key: "wheel_slot_keys",
        env: "LARP_WHEEL_SLOT_KEYS",
        default: 1.0,
        range: (0.0, 1.0),
        load: || f32::from(WHEEL_SLOT_KEYS.load(Ordering::Relaxed)),
        store: |v| WHEEL_SLOT_KEYS.store(v != 0.0, Ordering::Relaxed),
    },
    NumberOption {
        key: "wheel_slot_cycle",
        env: "LARP_WHEEL_SLOT_CYCLE",
        default: 1.0,
        range: (0.0, 1.0),
        load: || f32::from(WHEEL_SLOT_CYCLE.load(Ordering::Relaxed)),
        store: |v| WHEEL_SLOT_CYCLE.store(v != 0.0, Ordering::Relaxed),
    },
    NumberOption {
        key: "stick_drag_range",
        env: "LARP_STICK_DRAG_RANGE",
        default: DEFAULT_DRAG_RANGE,
        range: (50.0, 5000.0),
        load: drag_range,
        store: |v| DRAG_RANGE_BITS.store(v.to_bits(), Ordering::Relaxed),
    },
    NumberOption {
        key: "map_mouse",
        env: "LARP_MAP_MOUSE",
        default: 1.0,
        range: (0.0, 1.0),
        load: || f32::from(MAP_MOUSE_ENABLED.load(Ordering::Relaxed)),
        store: |v| MAP_MOUSE_ENABLED.store(v != 0.0, Ordering::Relaxed),
    },
    NumberOption {
        key: "map_wheel_invert",
        env: "LARP_MAP_WHEEL_INVERT",
        default: 0.0,
        range: (0.0, 1.0),
        load: || f32::from(MAP_WHEEL_INVERT.load(Ordering::Relaxed)),
        store: |v| MAP_WHEEL_INVERT.store(v != 0.0, Ordering::Relaxed),
    },
    NumberOption {
        key: "map_drag_invert",
        env: "LARP_MAP_DRAG_INVERT",
        default: 0.0,
        range: (0.0, 1.0),
        load: || f32::from(MAP_DRAG_INVERT.load(Ordering::Relaxed)),
        store: |v| MAP_DRAG_INVERT.store(v != 0.0, Ordering::Relaxed),
    },
    NumberOption {
        key: "map_drag_sens",
        env: "LARP_MAP_DRAG_SENS",
        default: 2.5,
        range: (0.05, 50.0),
        load: map_drag_sens,
        store: |v| MAP_DRAG_SENS_BITS.store(v.to_bits(), Ordering::Relaxed),
    },
    NumberOption {
        key: "invert_y_flight",
        env: "LARP_INVERT_Y_FLIGHT",
        default: -1.0,
        range: (-1.0, 1.0),
        load: || tri_option(&INVERT_Y_FLIGHT_BITS),
        store: |v| INVERT_Y_FLIGHT_BITS.store(v.to_bits(), Ordering::Relaxed),
    },
    NumberOption {
        key: "invert_y_drag",
        env: "LARP_INVERT_Y_DRAG",
        default: -1.0,
        range: (-1.0, 1.0),
        load: || tri_option(&INVERT_Y_DRAG_BITS),
        store: |v| INVERT_Y_DRAG_BITS.store(v.to_bits(), Ordering::Relaxed),
    },
    NumberOption {
        key: "vehicle_auto_center_delay",
        env: "LARP_VEHICLE_AUTO_CENTER_DELAY",
        default: 1.5,
        range: (0.2, 10.0),
        load: vehicle_auto_center_delay_secs,
        store: |v| AUTO_CENTER_DELAY_BITS.store(v.to_bits(), Ordering::Relaxed),
    },
];

/// The value of `option` by `entries`, else by its variable, else its default.
fn read_option(option: &NumberOption, entries: &HashMap<String, String>) -> f32 {
    let number = |text: &str| match text.trim() {
        t if t.eq_ignore_ascii_case("on") || t.eq_ignore_ascii_case("true") => Some(1.0),
        t if is_off_word(t) => Some(0.0),
        t => t.parse::<f32>().ok().filter(|v| v.is_finite()),
    };
    entries
        .get(option.key)
        .and_then(|text| number(text))
        .or_else(|| std::env::var(option.env).ok().and_then(|text| number(&text)))
        .unwrap_or(option.default)
        .clamp(option.range.0, option.range.1)
}

/// The value now of the option `key` of [`OPTIONS`].
pub(crate) fn option(key: &str) -> f32 {
    OPTIONS.iter().find(|o| o.key == key).map_or(0.0, |o| (o.load)())
}

/// Allowed `(min, max)` range for continuous float settings that accept direct typed entry.
pub(crate) fn float_option_range(key: &str) -> Option<(f32, f32)> {
    if key == "sensitivity" {
        return Some((MIN_SENS, MAX_SENS));
    }
    match key {
        "ads_sensitivity" | "walk_scale" | "stick_drag_range" | "map_drag_sens" | "vehicle_auto_center_delay" => {
            OPTIONS.iter().find(|o| o.key == key).map(|o| o.range)
        }
        _ => None,
    }
}

/// Sets the option `key` of [`OPTIONS`] and saves `controls.ini`.
pub(crate) fn set_option(key: &str, value: &str) -> Result<PathBuf, String> {
    let option = OPTIONS.iter().find(|o| o.key == key).ok_or_else(|| format!("unknown option: {key}"))?;
    let res = mutate_option_and_save(|s| {
        s.entries.insert(key.to_owned(), value.to_owned());
        s.raw_text = upsert_ini_key(&s.raw_text, key, &[], value);
        (option.store)(read_option(option, &s.entries));
    });
    if key == "map_mouse" && !map_mouse_enabled() {
        crate::mapmouse::clear_mouse_state();
    }
    res
}

fn mutate_option_and_save(f: impl FnOnce(&mut LiveStore)) -> Result<PathBuf, String> {
    mutate_and_save(|s| {
        if matches!(s.undo, Some(UndoSnapshot::Full { .. })) {
            s.undo = None;
        }
        f(s);
    })
}

fn mutate_and_save(f: impl FnOnce(&mut LiveStore)) -> Result<PathBuf, String> {
    // Serialize writers through the rename, without making input polling wait for disk I/O.
    static SAVED: Mutex<bool> = Mutex::new(false);
    let mut saved = SAVED.lock().unwrap_or_else(|e| e.into_inner());
    let (path, text, loaded) = {
        let mut guard = store().lock().unwrap_or_else(|e| e.into_inner());
        f(&mut guard);
        guard.keyboard_driving = keyboard_driving_in(&guard.entries, base_preset(&guard));
        guard.bindings = Arc::new(build_bindings(&guard.entries));
        sync_atomics(&guard);
        (guard.path.clone(), guard.raw_text.clone(), guard.loaded_from_disk)
    };
    save_atomic(&path, &text, loaded || *saved).map_err(|e| e.to_string())?;
    *saved = true;
    Ok(path)
}

pub(crate) fn controls_path() -> PathBuf {
    store().lock().unwrap_or_else(|e| e.into_inner()).path.clone()
}

pub(crate) fn set_capturing_rebind(capturing: bool) {
    REBIND_CAPTURING.store(capturing, Ordering::Relaxed);
    REBIND_MOUSE_VK.store(0, Ordering::Relaxed);
}

pub(crate) fn take_rebind_mouse_vk() -> Option<u8> {
    match REBIND_MOUSE_VK.swap(0, Ordering::Relaxed) {
        0 => None,
        vk => Some(vk),
    }
}

/// The whole notches the wheel turned over the settings menu since the last
/// call, above zero for up.
pub(crate) fn take_menu_wheel() -> i32 {
    const NOTCH: i32 = 120;
    let turned = MENU_WHEEL.load(Ordering::Relaxed);
    MENU_WHEEL.fetch_sub(turned / NOTCH * NOTCH, Ordering::Relaxed);
    turned / NOTCH
}

pub(crate) fn live_enabled() -> bool {
    mnk_enabled()
}

pub(crate) fn set_live_enabled(on: bool) -> Result<PathBuf, String> {
    if controls_mode() == ControlsMode::Pad {
        return Err("fixed by LARP_CONTROLS=pad".to_owned());
    }
    mutate_option_and_save(|s| {
        s.enabled = on;
        let val = if on { "1" } else { "0" };
        s.entries.insert("enabled".to_owned(), val.to_owned());
        s.raw_text = upsert_ini_key(&s.raw_text, "enabled", &[], val);
    })
}

pub(crate) fn set_sensitivity(sens: f32) -> Result<PathBuf, String> {
    let clamped = sens.clamp(MIN_SENS, MAX_SENS);
    mutate_option_and_save(|s| {
        s.sens = clamped;
        let val = format!("{clamped:.2}");
        s.entries.insert("sensitivity".to_owned(), val.clone());
        s.entries.remove("mouse_sensitivity");
        s.raw_text = upsert_ini_key(&s.raw_text, "sensitivity", &["mouse_sensitivity"], &val);
    })
}

pub(crate) fn adjust_sensitivity(factor: f32) -> f32 {
    let cur = look_sensitivity();
    let next = (cur * factor).clamp(MIN_SENS, MAX_SENS);
    let _ = set_sensitivity(next);
    next
}

pub(crate) fn set_invert_y(on: bool) -> Result<PathBuf, String> {
    mutate_option_and_save(|s| {
        s.invert_y = on;
        let val = if on { "1" } else { "0" };
        s.entries.insert("invert_y".to_owned(), val.to_owned());
        s.raw_text = upsert_ini_key(&s.raw_text, "invert_y", &[], val);
    })
}

pub(crate) fn wheel_invert() -> bool {
    let _ = load_config();
    WHEEL_INVERT.load(Ordering::Relaxed)
}

pub(crate) fn set_wheel_invert(on: bool) -> Result<PathBuf, String> {
    mutate_option_and_save(|s| {
        s.wheel_invert = on;
        let val = if on { "1" } else { "0" };
        s.entries.insert("wheel_invert".to_owned(), val.to_owned());
        s.raw_text = upsert_ini_key(&s.raw_text, "wheel_invert", &[], val);
    })
}

pub(crate) fn scope_wheel_zoom() -> bool {
    let _ = load_config();
    SCOPE_WHEEL_ZOOM.load(Ordering::Relaxed)
}

pub(crate) fn set_scope_wheel_zoom(on: bool) -> Result<PathBuf, String> {
    mutate_option_and_save(|s| {
        s.scope_wheel_zoom = on;
        let val = if on { "1" } else { "0" };
        s.entries.insert("scroll_scope_zoom".to_owned(), val.to_owned());
        s.raw_text = upsert_ini_key(&s.raw_text, "scroll_scope_zoom", &[], val);
    })
}

pub(crate) fn keyboard_layout() -> KeyboardLayout {
    let _ = load_config();
    KeyboardLayout::from_u8(KEYBOARD_LAYOUT.load(Ordering::Relaxed))
}

pub(crate) fn set_keyboard_layout(layout: KeyboardLayout) -> Result<PathBuf, String> {
    mutate_option_and_save(|s| {
        s.keyboard_layout = layout;
        let val = layout.as_str();
        s.entries.insert("keyboard_layout".to_owned(), val.to_owned());
        s.raw_text = upsert_ini_key(&s.raw_text, "keyboard_layout", &[], val);
    })
}

pub(crate) fn set_vehicle_auto_center_mode(mode: AutoCenterMode) -> Result<PathBuf, String> {
    mutate_option_and_save(|s| {
        s.vehicle_auto_center = mode;
        let val = mode.ini_value();
        s.entries
            .insert("vehicle_auto_center".to_owned(), val.to_owned());
        s.raw_text = upsert_ini_key(&s.raw_text, "vehicle_auto_center", &[], val);
    })
}

pub(crate) fn mouse_camera_direct() -> bool {
    let _ = load_config();
    MOUSE_CAMERA_DIRECT_CONFIG.load(Ordering::Relaxed)
}

/// Start-time `LARP_MOUSE_CAMERA=direct` decision, evaluated once at boot for `mousehook`.
pub fn mouse_camera_direct_at_boot() -> bool {
    *MOUSE_CAMERA_BOOT.get_or_init(|| {
        let _ = load_config();
        MOUSE_CAMERA_DIRECT_CONFIG.load(Ordering::Relaxed)
    })
}

pub(crate) fn set_mouse_camera_direct(direct: bool) -> Result<PathBuf, String> {
    mutate_option_and_save(|s| {
        s.mouse_camera_direct = direct;
        let val = if direct { "direct" } else { "stick" };
        s.entries.insert("mouse_camera".to_owned(), val.to_owned());
        s.raw_text = upsert_ini_key(&s.raw_text, "mouse_camera", &[], val);
    })
}

pub(crate) fn set_keyboard_driving(on: bool) -> Result<PathBuf, String> {
    mutate_option_and_save(|s| {
        let val = if on { "1" } else { "0" };
        s.entries
            .insert("keyboard_driving".to_owned(), val.to_owned());
        s.raw_text = upsert_ini_key(&s.raw_text, "keyboard_driving", &[], val);
    })
}

/// Whether the Driving keys drive: as `controls.ini` says, else as
/// `LARP_KEYBOARD_DRIVING` says, else on with the Enhanced PC preset (`base`),
/// whose W and S are the pedals.
fn keyboard_driving_in(entries: &HashMap<String, String>, base: Profile) -> bool {
    let env = std::env::var("LARP_KEYBOARD_DRIVING").ok();
    keyboard_driving_from(entries.get("keyboard_driving").map(String::as_str), env.as_deref(), base)
}

fn keyboard_driving_from(file: Option<&str>, env: Option<&str>, base: Profile) -> bool {
    file.or(env.map(str::trim).filter(|v| !v.is_empty()))
        .map_or(base == Profile::Enhanced, |v| v == "1" || v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("on"))
}

/// `menu_controls` when `controls.ini` does not name it: on unless
/// `LARP_MENU_CONTROLS` turns it off.
fn menu_controls_default() -> bool {
    !std::env::var("LARP_MENU_CONTROLS").is_ok_and(|v| is_off_word(v.trim()))
}

/// `weapon_wheel_mouse` when `controls.ini` does not name it: on unless
/// `LARP_WEAPON_WHEEL_MOUSE` turns it off.
fn weapon_wheel_mouse_default() -> bool {
    !std::env::var("LARP_WEAPON_WHEEL_MOUSE").is_ok_and(|v| is_off_word(v.trim()))
}

fn is_off_word(v: &str) -> bool {
    v == "0" || v.eq_ignore_ascii_case("false") || v.eq_ignore_ascii_case("off")
}

pub(crate) fn menu_controls() -> bool {
    let _ = load_config();
    MENU_CONTROLS.load(Ordering::Relaxed)
}

pub(crate) fn set_menu_controls(on: bool) -> Result<PathBuf, String> {
    mutate_option_and_save(|s| {
        s.menu_controls = on;
        let val = if on { "1" } else { "0" };
        s.entries.insert("menu_controls".to_owned(), val.to_owned());
        s.raw_text = upsert_ini_key(&s.raw_text, "menu_controls", &[], val);
    })
}

pub(crate) fn weapon_wheel_mouse() -> bool {
    let _ = load_config();
    WEAPON_WHEEL_MOUSE.load(Ordering::Relaxed)
}

pub(crate) fn set_weapon_wheel_mouse(on: bool) -> Result<PathBuf, String> {
    mutate_option_and_save(|s| {
        s.weapon_wheel_mouse = on;
        let val = if on { "1" } else { "0" };
        s.entries
            .insert("weapon_wheel_mouse".to_owned(), val.to_owned());
        s.raw_text = upsert_ini_key(&s.raw_text, "weapon_wheel_mouse", &[], val);
    })
}

pub(crate) fn wheel_scroll_reverse() -> bool {
    let _ = load_config();
    WHEEL_SCROLL_REVERSE.load(Ordering::Relaxed)
}

pub(crate) fn set_wheel_scroll_reverse(on: bool) -> Result<PathBuf, String> {
    mutate_option_and_save(|s| {
        s.wheel_scroll_reverse = on;
        let val = if on { "1" } else { "0" };
        s.entries
            .insert("wheel_scroll_reverse".to_owned(), val.to_owned());
        s.raw_text = upsert_ini_key(&s.raw_text, "wheel_scroll_reverse", &[], val);
    })
}

/// The keys of `control_key` now.
pub(crate) fn control_vks(control_key: &str) -> Vec<u8> {
    let guard = store().lock().unwrap_or_else(|e| e.into_inner());
    match control_key {
        "settings_menu" => guard.bindings.hotkeys.settings_menu.clone(),
        "walk" => guard.bindings.walk_vks.clone(),
        _ => keys_of(&guard.entries, control_key),
    }
}

/// `vks` as the keyboard layout in effect names them.
fn names_of(vks: &[u8]) -> String {
    if vks.is_empty() {
        return larp_core::i18n::text("look.rebind.none").to_owned();
    }
    let layout = keyboard_layout();
    vks.iter().map(|&vk| display_vk_for_layout(vk, layout)).collect::<Vec<_>>().join(", ")
}

/// The names of the keys of `control_key`.
pub(crate) fn key_names_of(control_key: &str) -> Vec<String> {
    control_vks(control_key).into_iter().map(shown_vk).collect()
}

/// The option that is off and keeps the keys of `m` from doing anything.
pub(crate) fn turned_off(m: &ControlMeta) -> Option<&'static str> {
    let prompts = matches!(
        m.group,
        Group::Ui | Group::Menus | Group::Phone | Group::Arcade | Group::Focusing | Group::Swimming | Group::Quick
    ) && !matches!(m.key, "quick_toggle" | "partner_toggle")
        || m.key.starts_with("prompt_");
    if prompts && !menu_controls() {
        Some("menu_controls")
    } else if (m.group == Group::Driving || m.key == "radio_wheel") && !keyboard_driving_wanted() {
        Some("keyboard_driving")
    } else if m.key == "flight_look" && option("flight_mouse") == 0.0 {
        Some("flight_mouse")
    } else {
        None
    }
}

/// Why `vk` cannot be a key of `control_key`, if so.
pub(crate) fn refuses(control_key: &str, vk: u8) -> Option<String> {
    let wheel = matches!(vk, VK_WHEEL_UP | VK_WHEEL_DOWN);
    let key = match control_key {
        key if is_keyboard_only_control(key) && is_mouse_vk(vk) => "look.rebind.refuse.keyboard_only",
        "map_drag" if wheel || !is_mouse_vk(vk) => "look.rebind.refuse.mouse_only",
        "menu_look" | "left_stick_drag" | "right_stick_drag" | "right_stick_mouse" | "walk" | "flight_look" if wheel => {
            "look.rebind.refuse.no_wheel"
        }
        _ => return None,
    };
    Some(larp_core::i18n::text(key).to_owned())
}

/// Full resolution metadata for `control_key` (keys, source, yielded keys).
pub(crate) fn resolved_binding(control_key: &str) -> Resolved {
    let guard = store().lock().unwrap_or_else(|e| e.into_inner());
    controls::resolve(&guard.entries, control_key)
}

/// Short human name of a parent `ui_*` or `base_*` control for inline provenance.
pub(crate) fn short_source_name(parent_key: &'static str) -> &'static str {
    if let Some(short) = larp_core::i18n::lookup(&format!("controls.{parent_key}.short")) {
        return short;
    }
    match parent_key {
        "ui_select" => "UI Select",
        "ui_back" => "UI Back",
        "ui_x" => "UI X",
        "ui_y" => "UI Y",
        "ui_prev" => "UI Prev",
        "ui_next" => "UI Next",
        "ui_up" => "UI Up",
        "ui_down" => "UI Down",
        "ui_left" => "UI Left",
        "ui_right" => "UI Right",
        "base_a" => "Base A",
        "base_b" => "Base B",
        "base_x" => "Base X",
        "base_y" => "Base Y",
        "base_lb" => "Base LB",
        "base_rb" => "Base RB",
        "base_lt" => "Base LT",
        "base_rt" => "Base RT",
        "base_up" => "Base Up",
        "base_down" => "Base Down",
        "base_left" => "Base Left",
        "base_right" => "Base Right",
        "base_ls" => "Base L3",
        "base_rs" => "Base R3",
        "base_menu" => "Base Menu",
        "base_view" => "Base View",
        other => meta(other).map_or(other, control_label),
    }
}

pub(crate) fn blocks_base_on_none(control_key: &str) -> bool {
    controls::blocks_base_on_none(control_key)
}

pub(crate) fn has_ui_parent(control_key: &str) -> bool {
    controls::ui_parent(control_key).is_some()
}

fn format_resolved(control_key: &str, res: &Resolved, base_vks: &[u8]) -> String {
    match res.source {
        Source::Own | Source::Default => names_of(&res.keys),
        Source::Ui(parent) => {
            let keys = if res.keys.is_empty() {
                larp_core::i18n::text("look.rebind.none_yielded").to_owned()
            } else {
                names_of(&res.keys)
            };
            format!("{keys} <- {}", short_source_name(parent))
        }
        Source::Base(base) => format!("{} <- {}", names_of(base_vks), short_source_name(base)),
        Source::Disabled => {
            if controls::blocks_fallback_on_none(control_key) {
                larp_core::i18n::text("look.rebind.off_here").to_owned()
            } else if control_key == "settings_menu" {
                "F10".to_owned()
            } else {
                larp_core::i18n::text("look.rebind.none").to_owned()
            }
        }
        Source::Unset => {
            if control_key == "settings_menu" {
                "F10".to_owned()
            } else {
                larp_core::i18n::text("look.rebind.none").to_owned()
            }
        }
    }
}

/// The keys of `control_key` by name, including inline fallback provenance when inherited or disabled.
pub(crate) fn format_binding(control_key: &str) -> String {
    let (res, base_vks) = {
        let guard = store().lock().unwrap_or_else(|e| e.into_inner());
        let res = controls::resolve(&guard.entries, control_key);
        let base_vks = match res.source {
            Source::Base(b) => keys_of(&guard.entries, b),
            _ => Vec::new(),
        };
        (res, base_vks)
    };
    format_resolved(control_key, &res, &base_vks)
}

/// Usage summary for a shared `Group::Ui` or `Group::Base` row:
/// `(inheriting_keys, overridden_keys, disabled_keys)`.
pub(crate) fn shared_usage_summary(
    shared_key: &str,
) -> (Vec<&'static str>, Vec<&'static str>, Vec<&'static str>) {
    let guard = store().lock().unwrap_or_else(|e| e.into_inner());
    controls::shared_usage(&guard.entries, shared_key)
}

/// Whether `control_key` differs from the starting preset (resolved keys or disabled state).
pub(crate) fn is_modified(control_key: &str) -> bool {
    let guard = store().lock().unwrap_or_else(|e| e.into_inner());
    let base = preset_entries(base_preset(&guard));
    let cur = controls::resolve(&guard.entries, control_key);
    let def = controls::resolve(&base, control_key);
    cur.keys != def.keys
        || controls::is_disabled(&guard.entries, control_key) != controls::is_disabled(&base, control_key)
}

/// Every control that currently uses `vk`, with whether it is inherited (`true`) vs direct (`false`).
pub(crate) fn controls_using_vk(vk: u8) -> Vec<(&'static ControlMeta, bool)> {
    let guard = store().lock().unwrap_or_else(|e| e.into_inner());
    CONTROLS
        .iter()
        .filter_map(|m| {
            let res = controls::resolve(&guard.entries, m.key);
            let direct_hit = res.keys.iter().any(|&k| vk_matches(k, vk));
            let base_hit = matches!(res.source, Source::Base(b) if keys_of(&guard.entries, b).iter().any(|&k| vk_matches(k, vk)));
            if direct_hit || base_hit {
                let inherited = matches!(res.source, Source::Ui(_) | Source::Base(_));
                Some((m, inherited))
            } else {
                None
            }
        })
        .collect()
}

/// Whether a previous edit can be undone.
pub(crate) fn can_undo() -> bool {
    store().lock().unwrap_or_else(|e| e.into_inner()).undo.is_some()
}

fn is_binding_undo_key(key: &str) -> bool {
    if matches!(key, "profile" | "custom_base" | "format") || key.starts_with(KEPT_PREFIX) {
        return true;
    }
    CONTROLS.iter().any(|m| {
        m.key.eq_ignore_ascii_case(key) || m.aliases.iter().any(|a| a.eq_ignore_ascii_case(key))
    }) || EARLIER_NAMES.iter().any(|n| n.eq_ignore_ascii_case(key))
}

fn binding_undo_entries(entries: &HashMap<String, String>) -> HashMap<String, String> {
    entries
        .iter()
        .filter(|(k, _)| is_binding_undo_key(k))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

/// Undoes the last keybind / preset / category-reset / reset-all edit and saves `controls.ini`.
pub(crate) fn undo_last_edit() -> Result<PathBuf, String> {
    let res = mutate_and_save(|s| {
        match s.undo.take() {
            Some(UndoSnapshot::Bindings { entries, profile }) => {
                let remove_names: Vec<String> = s
                    .entries
                    .keys()
                    .filter(|k| is_binding_undo_key(k) && !entries.contains_key(*k))
                    .cloned()
                    .collect();
                if !remove_names.is_empty() {
                    let remove_refs: Vec<&str> = remove_names.iter().map(String::as_str).collect();
                    s.raw_text = remove_ini_keys(&s.raw_text, &remove_refs);
                    s.entries.retain(|k, _| !is_binding_undo_key(k) || entries.contains_key(k));
                }
                let mut pairs: Vec<(String, String)> = entries
                    .into_iter()
                    .filter(|(k, v)| s.entries.get(k) != Some(v))
                    .collect();
                pairs.sort_by(|a, b| a.0.cmp(&b.0));
                for (k, v) in pairs {
                    s.raw_text = upsert_ini_key(&s.raw_text, &k, &[], &v);
                    s.entries.insert(k, v);
                }
                s.profile = profile;
            }
            Some(UndoSnapshot::Full {
                raw_text,
                entries,
                profile,
                sens,
                invert_y,
                wheel_invert,
                scope_wheel_zoom,
                keyboard_layout,
                vehicle_auto_center,
                mouse_camera_direct,
                keyboard_driving,
                menu_controls,
                weapon_wheel_mouse,
                wheel_scroll_reverse,
                enabled,
            }) => {
                s.raw_text = raw_text;
                s.entries = entries;
                s.profile = profile;
                s.sens = sens;
                s.invert_y = invert_y;
                s.wheel_invert = wheel_invert;
                s.scope_wheel_zoom = scope_wheel_zoom;
                s.keyboard_layout = keyboard_layout;
                s.vehicle_auto_center = vehicle_auto_center;
                s.mouse_camera_direct = mouse_camera_direct;
                s.keyboard_driving = keyboard_driving;
                s.menu_controls = menu_controls;
                s.weapon_wheel_mouse = weapon_wheel_mouse;
                s.wheel_scroll_reverse = wheel_scroll_reverse;
                s.enabled = enabled;
                for option in &OPTIONS {
                    (option.store)(read_option(option, &s.entries));
                }
            }
            None => {}
        }
    });
    if !map_mouse_enabled() {
        crate::mapmouse::clear_mouse_state();
    }
    res
}

/// How many controls in `group` differ from the starting preset.
pub(crate) fn group_modified_count(group: Group) -> usize {
    let guard = store().lock().unwrap_or_else(|e| e.into_inner());
    let base = preset_entries(base_preset(&guard));
    CONTROLS
        .iter()
        .filter(|m| m.group == group)
        .filter(|m| {
            let cur = controls::resolve(&guard.entries, m.key);
            let def = controls::resolve(&base, m.key);
            cur.keys != def.keys
                || controls::is_disabled(&guard.entries, m.key) != controls::is_disabled(&base, m.key)
        })
        .count()
}

fn snapshot_undo(s: &mut LiveStore) {
    s.undo = Some(UndoSnapshot::Bindings {
        entries: binding_undo_entries(&s.entries),
        profile: s.profile,
    });
}

fn snapshot_undo_full(s: &mut LiveStore) {
    s.undo = Some(UndoSnapshot::Full {
        raw_text: s.raw_text.clone(),
        entries: s.entries.clone(),
        profile: s.profile,
        sens: s.sens,
        invert_y: s.invert_y,
        wheel_invert: s.wheel_invert,
        scope_wheel_zoom: s.scope_wheel_zoom,
        keyboard_layout: s.keyboard_layout,
        vehicle_auto_center: s.vehicle_auto_center,
        mouse_camera_direct: s.mouse_camera_direct,
        keyboard_driving: s.keyboard_driving,
        menu_controls: s.menu_controls,
        weapon_wheel_mouse: s.weapon_wheel_mouse,
        wheel_scroll_reverse: s.wheel_scroll_reverse,
        enabled: s.enabled,
    });
}

/// Resets every control in `group` back to the starting preset.
pub(crate) fn reset_group(group: Group) -> Result<(usize, PathBuf), String> {
    let mut changed = 0usize;
    let path = mutate_and_save(|s| {
        snapshot_undo(s);
        let base = preset_entries(base_preset(s));
        for m in CONTROLS.iter().filter(|m| m.group == group) {
            let cur = controls::resolve(&s.entries, m.key);
            let def = controls::resolve(&base, m.key);
            if cur.keys == def.keys
                && controls::is_disabled(&s.entries, m.key) == controls::is_disabled(&base, m.key)
            {
                continue;
            }
            changed += 1;
            for &alias in m.aliases {
                s.entries.remove(alias);
            }
            if let Some(v) = base.get(m.key) {
                s.raw_text = upsert_ini_key(&s.raw_text, m.key, m.aliases, v);
                s.entries.insert(m.key.to_owned(), v.clone());
            } else {
                let mut names = vec![m.key];
                names.extend_from_slice(m.aliases);
                s.raw_text = remove_ini_keys(&s.raw_text, &names);
                s.entries.remove(m.key);
            }
        }
        if changed > 0 && group != Group::Hotkeys {
            mark_custom(s);
        }
    })?;
    Ok((changed, path))
}

/// Preview of adopting shared UI buttons on a Custom config:
/// `(empty_ui_rows_filled, redundant_overrides_removed)`.
pub(crate) fn adopt_shared_ui_preview() -> (usize, usize) {
    let guard = store().lock().unwrap_or_else(|e| e.into_inner());
    compute_adopt_shared_ui(&guard.entries)
}

fn compute_adopt_shared_ui(entries: &HashMap<String, String>) -> (usize, usize) {
    let enhanced = preset_entries(Profile::Enhanced);
    let mut sim = entries.clone();
    let mut filled = 0usize;
    for m in CONTROLS.iter().filter(|m| m.group == Group::Ui) {
        if !sim.contains_key(m.key)
            && let Some(v) = enhanced.get(m.key)
        {
            sim.insert(m.key.to_owned(), v.clone());
            filled += 1;
        }
    }
    let mut removed = 0usize;
    for m in CONTROLS {
        if ui_parent(m.key).is_none() || !entries.contains_key(m.key) || controls::is_disabled(entries, m.key) {
            continue;
        }
        let before = controls::resolve(entries, m.key).keys;
        let mut trial = sim.clone();
        trial.remove(m.key);
        let after = controls::resolve(&trial, m.key).keys;
        if before == after {
            sim.remove(m.key);
            removed += 1;
        }
    }
    (filled, removed)
}

/// Fills empty `ui_*` rows from Enhanced PC and removes explicit overrides that
/// already resolve to the exact same keys via `ui_*`.
pub(crate) fn adopt_shared_ui() -> Result<(usize, usize, PathBuf), String> {
    let mut counts = (0usize, 0usize);
    let path = mutate_and_save(|s| {
        snapshot_undo(s);
        let enhanced = preset_entries(Profile::Enhanced);
        let mut filled = 0usize;
        for m in CONTROLS.iter().filter(|m| m.group == Group::Ui) {
            if !s.entries.contains_key(m.key)
                && let Some(v) = enhanced.get(m.key)
            {
                s.raw_text = upsert_ini_key(&s.raw_text, m.key, m.aliases, v);
                s.entries.insert(m.key.to_owned(), v.clone());
                filled += 1;
            }
        }
        let mut removed = 0usize;
        for m in CONTROLS {
            if ui_parent(m.key).is_none() || !s.entries.contains_key(m.key) || controls::is_disabled(&s.entries, m.key) {
                continue;
            }
            let before = controls::resolve(&s.entries, m.key).keys;
            let mut trial = s.entries.clone();
            trial.remove(m.key);
            let after = controls::resolve(&trial, m.key).keys;
            if before == after {
                let mut names = vec![m.key];
                names.extend_from_slice(m.aliases);
                s.raw_text = remove_ini_keys(&s.raw_text, &names);
                s.entries.remove(m.key);
                removed += 1;
            }
        }
        if (filled, removed) != (0, 0) {
            mark_custom(s);
        }
        counts = (filled, removed);
    })?;
    Ok((counts.0, counts.1, path))
}

/// The keys [`Edit::Default`] gives `control_key`, by name.
pub(crate) fn default_binding(control_key: &str) -> String {
    let (res, base_vks) = {
        let guard = store().lock().unwrap_or_else(|e| e.into_inner());
        let base = preset_entries(base_preset(&guard));
        let res = controls::resolve(&base, control_key);
        let base_vks = match res.source {
            Source::Base(b) => keys_of(&base, b),
            _ => Vec::new(),
        };
        (res, base_vks)
    };
    format_resolved(control_key, &res, &base_vks)
}

/// Another control with a key of one, for the settings.
pub(crate) struct KeyUse {
    /// As "E: Jump / Climb (X)".
    pub(crate) text: String,
    /// The situation it has the key in.
    pub(crate) group: Group,
    /// The two get in each other's way.
    pub(crate) clash: bool,
}

/// The controls that have a key of `control_key` too, clashes first.
pub(crate) fn other_uses(control_key: &str) -> Vec<KeyUse> {
    let guard = store().lock().unwrap_or_else(|e| e.into_inner());
    let Some(at) = CONTROLS.iter().position(|m| m.key == control_key) else { return Vec::new() };
    controls::sharers(&controls::all_keys(&guard.entries), at)
        .into_iter()
        .map(|s| KeyUse {
            text: format!("{}: {}", display_vk_for_layout(s.vk, guard.keyboard_layout), control_label(s.control)),
            group: s.control.group,
            clash: s.clash,
        })
        .collect()
}

/// Which of [`CONTROLS`] have a key that clashes with another's.
pub(crate) fn clashing() -> Vec<bool> {
    let guard = store().lock().unwrap_or_else(|e| e.into_inner());
    let keys = controls::all_keys(&guard.entries);
    (0..CONTROLS.len()).map(|at| controls::clashes(&keys, at)).collect()
}

/// What `m` is called: the table names the buttons as the title's Classic
/// control scheme has them, and the other schemes swap some.
pub(crate) fn control_label(m: &ControlMeta) -> &'static str {
    if RAW_DEFAULT_LAYOUT.load(Ordering::Relaxed) {
        match (crate::vehicle::classic_scheme(), m.key) {
            (Some(false), "sprint") => return larp_core::i18n::lookup("controls.sprint.alt_label").unwrap_or("Jump / Confirm"),
            (Some(false), "jump") => return larp_core::i18n::lookup("controls.jump.alt_label").unwrap_or("Melee"),
            (Some(false), "reload") => return larp_core::i18n::lookup("controls.reload.alt_label").unwrap_or("Crouch / Cancel"),
            (Some(false), "crouch") => return larp_core::i18n::lookup("controls.crouch.alt_label").unwrap_or("Sprint"),
            _ => {}
        }
    }
    larp_core::i18n::lookup(&format!("controls.{}.label", m.key)).unwrap_or(m.label)
}

/// How [`edit_control`] changes a control's keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Edit {
    /// This key alone.
    Set(u8),
    /// This key besides those it has.
    Add(u8),
    /// One key fewer, the last one added first.
    RemoveLast,
    /// No key.
    Clear,
    /// The keys of the preset in use, or of the one a Custom setup began as.
    Default,
}

/// Changes the keys of `control_key` and saves `controls.ini`; answers with
/// its keys as [`format_binding`] shows them.
pub(crate) fn edit_control(control_key: &str, edit: Edit) -> Result<(String, PathBuf), String> {
    let meta = meta(control_key).ok_or_else(|| format!("unknown control: {control_key}"))?;
    let path = mutate_and_save(|s| {
        snapshot_undo(s);
        let resolved = controls::resolve(&s.entries, meta.key);
        let fallback = has_fallback(meta.key);
        let write_value: Option<String> = match edit {
            Edit::Set(vk) => Some(keys_text(&[normalize_rebind_vk(vk)])),
            Edit::Add(vk) => {
                let mut vks = resolved.keys;
                let vk = normalize_rebind_vk(vk);
                if !vks.contains(&vk) {
                    vks.push(vk);
                }
                Some(keys_text(&vks))
            }
            Edit::RemoveLast => {
                let mut vks = resolved.keys;
                vks.pop();
                if vks.is_empty() && fallback && resolved.source == Source::Own {
                    None
                } else {
                    Some(keys_text(&vks))
                }
            }
            Edit::Clear => {
                if resolved.source == Source::Own && fallback {
                    // Step 1: drop direct override -> return to inherited fallback.
                    None
                } else {
                    // Step 2 (or no fallback): explicitly disable here (`none`).
                    Some("none".to_owned())
                }
            }
            Edit::Default => {
                let preset = preset_entries(base_preset(s));
                preset.get(meta.key).cloned()
            }
        };
        for &alias in meta.aliases {
            s.entries.remove(alias);
        }
        match write_value {
            Some(text) => {
                s.raw_text = upsert_ini_key(&s.raw_text, meta.key, meta.aliases, &text);
                s.entries.insert(meta.key.to_owned(), text);
            }
            None => {
                let mut names = vec![meta.key];
                names.extend_from_slice(meta.aliases);
                s.raw_text = remove_ini_keys(&s.raw_text, &names);
                s.entries.remove(meta.key);
            }
        }
        if !is_keyboard_only_control(meta.key) {
            mark_custom(s);
        }
    })?;
    Ok((format_binding(meta.key), path))
}

/// Whether an edit now would put away a Custom setup kept while a preset is on.
pub(crate) fn edit_replaces_custom() -> bool {
    let guard = store().lock().unwrap_or_else(|e| e.into_inner());
    guard.profile != Profile::Custom && guard.entries.keys().any(|k| k.starts_with(KEPT_PREFIX))
}

fn control_aliases(key: &str) -> &'static [&'static str] {
    meta(key).map_or(&[], |meta| meta.aliases)
}

fn has_binding(entries: &HashMap<String, String>, key: &str) -> bool {
    entries.contains_key(key)
        || control_aliases(key).iter().any(|alias| entries.contains_key(*alias))
}

/// Upgrades an older `controls.ini` through format steps up to [`FORMAT`].
fn upgrade_format(raw_text: &mut String, entries: &mut HashMap<String, String>) -> bool {
    let mut changed = false;
    while let Some(upgrade) = controls::upgrade(entries) {
        let was_unversioned = !entries.contains_key("format");
        for name in &upgrade.remove {
            entries.remove(*name);
        }
        *raw_text = remove_ini_keys(raw_text, &upgrade.remove);
        for (key, text) in upgrade.set {
            let aliases = control_aliases(key);
            for &alias in aliases {
                entries.remove(alias);
            }
            *raw_text = upsert_ini_key(raw_text, key, aliases, &text);
            entries.insert(key.to_owned(), text);
        }
        let next_ver = if was_unversioned { "2" } else { FORMAT };
        entries.insert("format".to_owned(), next_ver.to_owned());
        *raw_text = upsert_ini_key(raw_text, "format", &[], next_ver);
        changed = true;
    }
    changed
}

/// What `entries` bind, by whichever version's defaults they were written for.
fn bindings_of(entries: &HashMap<String, String>) -> Bindings {
    let mut entries = entries.clone();
    upgrade_format(&mut String::new(), &mut entries);
    build_bindings(&entries)
}

/// The entries of preset `p`.
fn preset_entries(p: Profile) -> HashMap<String, String> {
    p.preset()
        .iter()
        .copied()
        .chain([("format", FORMAT)])
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect()
}

/// Upgrades a stock `Profile::Classic` config that is missing newly added preset keys
/// or uses the previous Classic flight layout (`PREVIOUS_CLASSIC_FLIGHT`), without
/// clobbering custom user bindings.
fn upgrade_classic_profile(
    profile: Profile,
    raw_text: &mut String,
    entries: &mut HashMap<String, String>,
) -> usize {
    if profile == Profile::Enhanced && matches_previous_enhanced(entries) {
        apply_profile_to(raw_text, entries, Profile::Enhanced, Profile::Enhanced);
        let mut names = binding_key_names();
        names.extend(untouched_hotkeys(entries, Profile::Enhanced));
        for name in &names {
            entries.remove(*name);
        }
        *raw_text = remove_ini_keys(raw_text, &names);
        for &(k, v) in Profile::Enhanced.preset() {
            if !is_keyboard_only_control(k) || names.contains(&k) {
                entries.insert(k.to_owned(), v.to_owned());
                *raw_text = upsert_ini_key(raw_text, k, control_aliases(k), v);
            }
        }
        return Profile::Enhanced.preset().len();
    }
    if profile != Profile::Classic {
        return 0;
    }
    let upgrade_previous_classic = matches_previous_classic(entries);
    let mut upgraded = 0usize;
    for &(k, v) in Profile::Classic.preset() {
        if PRESET_ADDITIONS.contains(&k)
            && (!has_binding(entries, k) || upgrade_previous_classic)
        {
            let aliases = control_aliases(k);
            let had_alias = aliases.iter().any(|alias| entries.remove(*alias).is_some());
            if had_alias || entries.get(k).map(String::as_str) != Some(v) {
                entries.insert(k.to_owned(), v.to_owned());
                *raw_text = upsert_ini_key(raw_text, k, aliases, v);
                upgraded += 1;
            }
        }
    }
    upgraded
}

/// `entries` with every [`PRESET_ADDITIONS`] key it lacks set to `p`'s value.
fn with_preset_additions(entries: &HashMap<String, String>, p: Profile) -> HashMap<String, String> {
    let mut filled = entries.clone();
    for &(k, v) in p.preset() {
        if PRESET_ADDITIONS.contains(&k) && !has_binding(entries, k) {
            filled.insert(k.to_owned(), v.to_owned());
        }
    }
    filled
}

fn bindings_match_profile(a: &Bindings, b: &Bindings) -> bool {
    let mut a = a.clone();
    let mut b = b.clone();
    a.hotkeys = HotkeyBinds::default();
    b.hotkeys = HotkeyBinds::default();
    a == b
}

/// Recognizes stock Classic PC files written with the previous flight key layout
/// so they stay `Profile::Classic` and upgrade cleanly without clobbering custom edits.
fn matches_previous_classic(entries: &HashMap<String, String>) -> bool {
    let mut previous = preset_entries(Profile::Classic);
    let mut actual = with_preset_additions(entries, Profile::Classic);
    for &(key, value) in PREVIOUS_CLASSIC_FLIGHT {
        previous.insert(key.to_owned(), value.to_owned());
        if !has_binding(entries, key) {
            actual.insert(key.to_owned(), value.to_owned());
        }
    }
    bindings_match_profile(&bindings_of(&actual), &bindings_of(&previous))
}

/// Every `controls.ini` key (and alias) that binds a gameplay key or mouse button.
/// Application hotkeys are preserved across profile switches ([`untouched_hotkeys`]).
fn binding_key_names() -> Vec<&'static str> {
    let mut names: Vec<&'static str> = Vec::new();
    for m in CONTROLS.iter().filter(|m| m.group != Group::Hotkeys) {
        names.push(m.key);
        names.extend(m.aliases.iter().copied());
    }
    names.extend(EARLIER_NAMES);
    names
}

/// The hotkeys a preset moves that are still where `base` has them. A switch
/// of presets moves those, and leaves the ones the player set.
fn untouched_hotkeys(entries: &HashMap<String, String>, base: Profile) -> Vec<&'static str> {
    let base = preset_entries(base);
    let moved = Profile::ALL.iter().flat_map(|p| p.preset()).map(|&(key, _)| key).filter(|key| is_keyboard_only_control(key));
    moved.filter(|key| keys_of(entries, key) == keys_of(&base, key)).collect()
}

/// `text` without the lines that set any of `names` (comments and the rest stay).
fn remove_ini_keys(text: &str, names: &[&str]) -> String {
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let kept: Vec<&str> = text
        .trim_start_matches('\u{FEFF}')
        .lines()
        .filter(|raw_line| {
            let code = raw_line.split([';', '#']).next().unwrap_or("").trim();
            if code.is_empty() || code.starts_with('[') {
                return true;
            }
            match code.split_once('=') {
                Some((lhs, _)) => !names.iter().any(|n| lhs.trim().eq_ignore_ascii_case(n)),
                None => true,
            }
        })
        .collect();
    let mut joined = kept.join(eol);
    if !joined.is_empty() {
        joined.push_str(eol);
    }
    if text.starts_with('\u{FEFF}') {
        joined.insert(0, '\u{FEFF}');
    }
    joined
}

/// The profile a file's entries stand for. `profile = ...` is believed only
/// while the bindings still match it; a file without the key (every file
/// from before profiles) is the Modern PC default when it binds nothing,
/// Classic PC when it holds exactly that layout, and Custom otherwise.
fn matches_previous_enhanced(entries: &HashMap<String, String>) -> bool {
    let prev: HashMap<String, String> = PREVIOUS_ENHANCED_FORMAT2
        .iter()
        .copied()
        .chain([("format", "2")])
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
    bindings_match_profile(&bindings_of(&prev), &bindings_of(entries))
}

fn infer_profile(entries: &HashMap<String, String>) -> Profile {
    let matches = |p: Profile| {
        bindings_match_profile(
            &bindings_of(&preset_entries(p)),
            &bindings_of(&with_preset_additions(entries, p)),
        ) || (p == Profile::Classic && matches_previous_classic(entries))
            || (p == Profile::Enhanced && matches_previous_enhanced(entries))
    };
    match entries.get("profile").and_then(|v| Profile::parse(v)) {
        Some(Profile::Custom) => Profile::Custom,
        Some(p) => {
            if matches(p) {
                p
            } else {
                Profile::Custom
            }
        }
        None => [Profile::Modern, Profile::Enhanced, Profile::Classic]
            .into_iter()
            .find(|&p| matches(p))
            .unwrap_or(Profile::Custom),
    }
}

fn set_profile_entry(s: &mut LiveStore, p: Profile) {
    s.profile = p;
    s.entries.insert("profile".to_owned(), p.as_str().to_owned());
    s.raw_text = upsert_ini_key(&s.raw_text, "profile", &[], p.as_str());
}

/// Any edit of a single binding makes the profile Custom, and the file keeps
/// the preset it began as.
fn mark_custom(s: &mut LiveStore) {
    if s.profile != Profile::Custom {
        drop_kept_custom(&mut s.raw_text, &mut s.entries);
        let base = s.profile.as_str();
        s.entries.insert("custom_base".to_owned(), base.to_owned());
        s.raw_text = upsert_ini_key(&s.raw_text, "custom_base", &[], base);
    }
    set_profile_entry(s, Profile::Custom);
}

/// The preset in use, or the one the Custom setup began as.
fn base_preset(s: &LiveStore) -> Profile {
    preset_behind(s.profile, &s.entries)
}

fn preset_behind(profile: Profile, entries: &HashMap<String, String>) -> Profile {
    match profile {
        Profile::Custom => custom_base(entries),
        p => p,
    }
}

fn custom_base(entries: &HashMap<String, String>) -> Profile {
    entries.get("custom_base").and_then(|v| Profile::parse(v)).filter(|&p| p != Profile::Custom).unwrap_or(Profile::Modern)
}

/// Puts every gameplay key back to the preset the Custom setup began as. The
/// Custom setup is kept, as [`set_profile`] keeps it.
pub(crate) fn restore_preset() -> Result<(Profile, PathBuf), String> {
    let base = base_preset(&store().lock().unwrap_or_else(|e| e.into_inner()));
    set_profile(base).map(|path| (base, path))
}

/// Before the name of a key of the Custom setup kept while a preset is on.
const KEPT_PREFIX: &str = "custom.";

/// The keys of the Custom setup, out of the text and the entries.
fn drop_kept_custom(raw_text: &mut String, entries: &mut HashMap<String, String>) -> Vec<(String, String)> {
    let kept: Vec<(String, String)> =
        entries.extract_if(|k, _| k.starts_with(KEPT_PREFIX)).map(|(k, v)| (k[KEPT_PREFIX.len()..].to_owned(), v)).collect();
    let names: Vec<String> = kept.iter().map(|(k, _)| format!("{KEPT_PREFIX}{k}")).collect();
    *raw_text = remove_ini_keys(raw_text, &names.iter().map(String::as_str).collect::<Vec<_>>());
    kept
}

/// Makes `p` the active profile in the file's text and entries: a preset
/// replaces every binding (options such as sensitivity stay). Leaving Custom
/// keeps its bindings under [`KEPT_PREFIX`], and choosing it brings them back.
fn apply_profile_to(raw_text: &mut String, entries: &mut HashMap<String, String>, from: Profile, p: Profile) {
    if from != p {
        let mut names = binding_key_names();
        names.extend(untouched_hotkeys(entries, if from == Profile::Custom { custom_base(entries) } else { from }));
        let before: Vec<(String, String)> =
            entries.iter().filter(|(k, _)| names.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect();
        let kept = if p == Profile::Custom || from == Profile::Custom {
            drop_kept_custom(raw_text, entries)
        } else {
            Vec::new()
        };
        let had_kept = !kept.is_empty();
        let mut wanted: Vec<(String, String)> = match p {
            Profile::Custom if kept.is_empty() => before.clone(),
            Profile::Custom => kept,
            _ => p.preset().iter().map(|&(k, v)| (k.to_owned(), v.to_owned())).collect(),
        };
        if p == Profile::Custom && from != Profile::Custom && !had_kept && !entries.contains_key("custom_base") {
            entries.insert("custom_base".to_owned(), from.as_str().to_owned());
            *raw_text = upsert_ini_key(raw_text, "custom_base", &[], from.as_str());
        }
        if from == Profile::Custom {
            wanted.extend(before.iter().map(|(k, v)| (format!("{KEPT_PREFIX}{k}"), v.clone())));
        }
        wanted.retain(|(k, _)| !is_keyboard_only_control(k) || names.contains(&k.as_str()));
        wanted.sort_by_key(|(k, _)| {
            let bare = k.strip_prefix(KEPT_PREFIX);
            (bare.is_some(), CONTROLS.iter().position(|m| m.key == bare.unwrap_or(k)))
        });
        *raw_text = remove_ini_keys(raw_text, &names);
        entries.retain(|k, _| !names.contains(&k.as_str()));
        for (k, v) in wanted {
            *raw_text = upsert_ini_key(raw_text, &k, &[], &v);
            entries.insert(k, v);
        }
    }
    for (key, value) in [("format", FORMAT), ("profile", p.as_str())] {
        entries.insert(key.to_owned(), value.to_owned());
        *raw_text = upsert_ini_key(raw_text, key, &[], value);
    }
}

/// The active profile.
pub(crate) fn profile() -> Profile {
    store().lock().unwrap_or_else(|e| e.into_inner()).profile
}

/// Switches to profile `p` and saves `controls.ini`.
pub(crate) fn set_profile(p: Profile) -> Result<PathBuf, String> {
    mutate_and_save(|s| {
        snapshot_undo(s);
        apply_profile_to(&mut s.raw_text, &mut s.entries, s.profile, p);
        s.profile = p;
    })
}

fn default_controls_ini_text() -> String {
    let mut lines = vec![
        "# Mouse & Keyboard controls for DarlingLucia (editable live via F1/F10 -> Controls)".to_owned(),
        "enabled = 1".to_owned(),
        "sensitivity = 1.00".to_owned(),
        "invert_y = 0".to_owned(),
        "wheel_invert = 0".to_owned(),
        "scroll_scope_zoom = 1".to_owned(),
        "keyboard_layout = auto".to_owned(),
        "vehicle_auto_center = auto".to_owned(),
        format!("format = {FORMAT}"),
    ];
    for m in CONTROLS.iter().filter(|m| m.default_text != "none") {
        lines.push(format!("{} = {}", m.key, m.default_text));
    }
    let mut text = lines.join("\n");
    text.push('\n');
    text
}

/// `text` with the Custom setup `s` keeps while a preset is on, or the one it
/// is, so a reset does not lose it.
fn with_kept_custom(text: &str, s: &LiveStore) -> String {
    let mut names = binding_key_names();
    names.extend(untouched_hotkeys(&s.entries, custom_base(&s.entries)));
    let mut kept: Vec<(String, &String)> = if s.profile == Profile::Custom {
        s.entries
            .iter()
            .filter(|(k, _)| names.contains(&k.as_str()))
            .map(|(k, v)| (format!("{KEPT_PREFIX}{k}"), v))
            .collect()
    } else {
        s.entries.iter().filter(|(k, _)| k.starts_with(KEPT_PREFIX)).map(|(k, v)| (k.clone(), v)).collect()
    };
    if let Some(base) = s.entries.get("custom_base") {
        kept.push(("custom_base".to_owned(), base));
    }
    kept.sort();
    kept.iter().fold(text.to_owned(), |text, (k, v)| upsert_ini_key(&text, k, &[], v))
}

pub(crate) fn reset_defaults() -> Result<PathBuf, String> {
    mutate_and_save(|s| {
        snapshot_undo_full(s);
        let mut text = with_kept_custom(&default_controls_ini_text(), s);
        if keyboard_driving_in(&s.entries, Profile::Modern) {
            text = upsert_ini_key(&text, "keyboard_driving", &[], "1");
        }
        if !s.mouse_camera_direct {
            text = upsert_ini_key(&text, "mouse_camera", &[], "stick");
        } else {
            text = upsert_ini_key(&text, "mouse_camera", &[], "direct");
        }
        s.raw_text = text;
        s.entries = parse_ini_text(&s.raw_text);
        s.sens = 1.0;
        s.invert_y = false;
        s.wheel_invert = false;
        s.scope_wheel_zoom = true;
        s.keyboard_layout = KeyboardLayout::Auto;
        s.vehicle_auto_center = AutoCenterMode::Auto;
        // The reset text leaves these out, so the next start reads their
        // defaults: the live values follow now, not only after a restart.
        s.menu_controls = menu_controls_default();
        s.weapon_wheel_mouse = weapon_wheel_mouse_default();
        s.wheel_scroll_reverse = false;
        for option in &OPTIONS {
            (option.store)(read_option(option, &s.entries));
        }
        s.enabled = controls_mode() != ControlsMode::Pad;
        set_profile_entry(s, Profile::Modern);
    })
}

pub(crate) fn reset_standard_fps() -> Result<PathBuf, String> {
    mutate_and_save(|s| {
        snapshot_undo_full(s);
        let mut text = default_controls_ini_text();
        if keyboard_driving_in(&s.entries, Profile::Modern) {
            text = upsert_ini_key(&text, "keyboard_driving", &[], "1");
        }
        if !s.mouse_camera_direct {
            text = upsert_ini_key(&text, "mouse_camera", &[], "stick");
        } else {
            text = upsert_ini_key(&text, "mouse_camera", &[], "direct");
        }
        text = upsert_ini_key(&text, "crouch", &["ls"], "Shift");
        text = upsert_ini_key(&text, "sprint", &["a"], "Ctrl, Enter");
        s.raw_text = text;
        s.entries = parse_ini_text(&s.raw_text);
        s.sens = 1.0;
        s.invert_y = false;
        s.wheel_invert = false;
        s.scope_wheel_zoom = true;
        s.keyboard_layout = KeyboardLayout::Auto;
        s.vehicle_auto_center = AutoCenterMode::Auto;
        // The reset text leaves these out, so the next start reads their
        // defaults: the live values follow now, not only after a restart.
        s.menu_controls = menu_controls_default();
        s.weapon_wheel_mouse = weapon_wheel_mouse_default();
        s.wheel_scroll_reverse = false;
        for option in &OPTIONS {
            (option.store)(read_option(option, &s.entries));
        }
        s.enabled = controls_mode() != ControlsMode::Pad;
        set_profile_entry(s, Profile::Custom);
    })
}
/// What decides which of its binds a key is, besides the key: the menu, the
/// wheel, the seat and the prompts on screen. [`Situation::press`] gives the
/// keys held to the pad with it, and [`Situation::prompt_keys`] asks that for
/// each key, so a prompt names the key that does press its control.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Situation {
    context: MenuContext,
    /// The menu is one row.
    menu_sideways: bool,
    /// The menu asks for the right stick, up and down, to scroll a sub-panel.
    menu_scrolls: bool,
    menu_free_cam: bool,
    /// The game on a screen asks for the D-pad ([`ArcadeStick`]).
    arcade_dpad: bool,
    /// The phone shows its home screen, or one that asks for left and right.
    phone_sideways: bool,
    /// The phone asks for the right stick, up and down, to scroll.
    phone_scrolls: bool,
    map_open: bool,
    focus_tip: bool,
    /// The title shows one of its wheels, and which takes keys.
    wheel_open: bool,
    open_wheel: OpenWheel,
    wheel_items_tab: bool,
    wheel_dpad_ud: bool,
    partner_open: bool,
    /// Nothing is up that keeps a wheel from opening.
    can_open: bool,
    in_vehicle: bool,
    driving: bool,
    cinematic: bool,
    flying: bool,
    aim_zoom: bool,
    aim_scoped: bool,
    /// The wheel's slot keys equip: those of items, and that of the fists.
    slots_equip: bool,
    slot_holsters: bool,
    /// [`prompted_buttons`]'s.
    prompted: [Option<u32>; PROMPT_KEYS],
    /// The fallback keys that have a job here ([`base_wanted`]).
    base: u64,
}

impl Situation {
    /// On foot in play, with nothing on screen.
    const PLAY: Self = Self {
        context: MenuContext::None,
        menu_sideways: false,
        menu_scrolls: false,
        menu_free_cam: false,
        arcade_dpad: false,
        phone_sideways: false,
        phone_scrolls: false,
        map_open: false,
        focus_tip: false,
        wheel_open: false,
        open_wheel: OpenWheel::None,
        wheel_items_tab: false,
        wheel_dpad_ud: false,
        partner_open: false,
        can_open: true,
        in_vehicle: false,
        driving: false,
        cinematic: false,
        flying: false,
        aim_zoom: false,
        aim_scoped: false,
        slots_equip: true,
        slot_holsters: true,
        prompted: [None; PROMPT_KEYS],
        base: 0,
    };

    /// Those of everyday play, [`Self::PLAY`] first.
    fn usual() -> Vec<Self> {
        use larp_core::pad::PadControl as C;
        let play = Self::PLAY;
        let hud = Self { can_open: false, slots_equip: false, slot_holsters: false, ..play };
        let prompted = |shown: &[&[C]], phone: bool, aiming: bool| prompted_buttons(shown, phone, aiming, true);
        let mut all = vec![
            play,
            Self { context: MenuContext::Menu, ..hud },
            Self { context: MenuContext::Menu, focus_tip: true, ..hud },
            Self { context: MenuContext::Menu, menu_sideways: true, ..hud },
            Self { context: MenuContext::Menu, menu_scrolls: true, ..hud },
            Self { context: MenuContext::Menu, menu_free_cam: true, ..hud },
            Self { focus_tip: true, ..play },
            Self { context: MenuContext::Phone, ..hud },
            Self { context: MenuContext::Phone, phone_sideways: true, ..hud },
            Self { context: MenuContext::Phone, phone_scrolls: true, ..hud },
            Self { context: MenuContext::Phone, prompted: prompted(&[&[C::RightShoulder]], true, false), ..hud },
            Self { context: MenuContext::Phone, prompted: prompted(&[&[C::LeftShoulder]], true, false), ..hud },
            Self { context: MenuContext::Map, map_open: true, ..hud },
            Self { map_open: true, ..hud },
            Self { context: MenuContext::Arcade, ..hud },
            Self { context: MenuContext::Arcade, arcade_dpad: true, ..hud },
            Self { wheel_open: true, open_wheel: OpenWheel::Weapons, ..play },
            Self { wheel_open: true, open_wheel: OpenWheel::Weapons, wheel_items_tab: true, ..play },
            Self { wheel_open: true, open_wheel: OpenWheel::Weapons, wheel_items_tab: true, wheel_dpad_ud: true, ..play },
        ];
        let car = Self { in_vehicle: true, slots_equip: false, slot_holsters: false, ..play };
        for seat in [car, Self { driving: true, ..car }, Self { driving: true, cinematic: true, ..car }, Self { flying: true, ..car }] {
            all.extend([seat, Self { wheel_open: true, open_wheel: OpenWheel::Radio, ..seat }]);
        }
        let on_foot: [(&[&[C]], bool); 15] = [
            (&[&[C::A]], false),
            (&[&[C::A], &[C::View]], false),
            (&[&[C::A], &[C::B]], false),
            (&[&[C::RightShoulder]], false),
            (&[&[C::Left], &[C::Right]], false),
            (&[&[C::Left], &[C::Right], &[C::A]], false),
            (&[&[C::X], &[C::RightShoulder]], false),
            (&[&[C::X], &[C::LeftTrigger]], true),
            (&[&[C::A], &[C::LeftTrigger]], true),
            (&[&[C::X], &[C::Left], &[C::Right], &[C::LeftTrigger]], true),
            (&[&[C::B], &[C::LeftShoulder]], false),
            (&[&[C::B], &[C::RightShoulder]], false),
            (&[&[C::B], &[C::LeftShoulder], &[C::RightShoulder]], false),
            (&[&[C::Up], &[C::B]], false),
            (&[&[C::LeftShoulder]], false),
        ];
        all.extend(on_foot.map(|(shown, aiming)| Self { prompted: prompted(shown, false, aiming), ..play }));
        let quick = quick_buttons(&[&[C::X], &[C::LeftShoulder], &[C::RightShoulder], &[C::Menu]]);
        all.extend(quick.map(|prompted| Self { prompted, ..play }));
        all.push(Self { aim_zoom: true, ..play });
        all.push(Self { aim_zoom: true, aim_scoped: true, ..play });
        all.push(Self { partner_open: true, ..play });
        all.push(Self { partner_open: true, ..car });
        all
    }

    fn is_quick_open(&self) -> bool {
        self.prompted[PromptKey::QuickX as usize].is_some()
    }

    fn is_overlay(&self) -> bool {
        self.context != MenuContext::None
            || self.wheel_open
            || self.partner_open
            || self.is_quick_open()
    }

    /// Whether the situation takes `vk` from gameplay. `wheel_held`: the
    /// [`WheelLatch`]'s keys.
    fn claims(&self, cfg: &Bindings, prompt: &PromptPress, wheel_held: &[u8], vk: u8) -> bool {
        self.claims_own(cfg, prompt, wheel_held, vk) || self.base_button(cfg, prompt, wheel_held, vk) != 0
    }

    fn disabled_base_bits(&self, cfg: &Bindings) -> u32 {
        let mut bits = match self.context {
            MenuContext::Menu => cfg.disabled_base.menu,
            MenuContext::Phone => cfg.disabled_base.phone,
            MenuContext::Map => cfg.disabled_base.map,
            MenuContext::Arcade => cfg.disabled_base.arcade,
            MenuContext::None => 0,
        };
        if self.wheel_open {
            bits |= match self.open_wheel {
                OpenWheel::Radio => cfg.disabled_base.radio,
                _ => cfg.disabled_base.wheel,
            };
        }
        if self.partner_open {
            bits |= cfg.disabled_base.partner;
        }
        if self.is_quick_open() {
            bits |= cfg.disabled_base.quick;
        } else if self.driving && self.context == MenuContext::None && !self.wheel_open {
            bits |= cfg.disabled_base.driving;
        }
        bits
    }

    /// The button `vk` presses as a fallback: none where the situation, the
    /// wheel of a car or the stick of a plane has a job for the key, or where
    /// the button is explicitly disabled via `none` in this context.
    fn owns_aim_zoom(&self, cfg: &Bindings, vk: u8) -> bool {
        if !self.aim_zoom && !self.aim_scoped {
            return false;
        }
        if matches!(vk, VK_WHEEL_UP | VK_WHEEL_DOWN) {
            return wheel_zooms(cfg, SCOPE_WHEEL_ZOOM.load(Ordering::Relaxed), self.aim_zoom, self.aim_scoped);
        }
        self.aim_zoom && (has_key(&cfg.zoom_in_vks, vk) || has_key(&cfg.zoom_out_vks, vk))
    }

    fn base_button(&self, cfg: &Bindings, prompt: &PromptPress, wheel_held: &[u8], vk: u8) -> u32 {
        let blocked = self.disabled_base_bits(cfg);
        let found = cfg
            .base
            .iter()
            .enumerate()
            .find(|&(at, &(key, bit))| self.base & 1 << at != 0 && (bit & blocked) == 0 && vk_matches(key, vk));
        let taken = || {
            self.claims_own(cfg, prompt, wheel_held, vk)
                || self.holds_open(cfg, wheel_held, vk)
                || self.owns_aim_zoom(cfg, vk)
                || (self.driving && cfg.drive.claims(vk, self.cinematic, self.is_quick_open()))
                || (self.flying && cfg.flight.claims(vk))
        };
        found.filter(|_| !taken()).map_or(0, |(_, &(_, bit))| bit)
    }

    fn claims_own(&self, cfg: &Bindings, prompt: &PromptPress, wheel_held: &[u8], vk: u8) -> bool {
        match self.context {
            MenuContext::Menu
                if (!self.menu_free_cam || !cfg.move_stick(vk))
                    && (cfg.menu.claims(vk) || (self.menu_sideways && cfg.menu_side.claims(vk))) =>
            {
                return true;
            }
            MenuContext::Phone if cfg.phone.claims(vk) || (self.phone_sideways && cfg.phone_side.claims(vk)) => return true,
            MenuContext::Map if cfg.map.claims(vk) => return true,
            MenuContext::Arcade if cfg.arcade.claims(vk) || (self.arcade_dpad && cfg.arcade_dpad.claims(vk)) => return true,
            _ => {}
        }
        if self.holds_open(cfg, wheel_held, vk) {
            return false;
        }
        prompt.claims(&cfg.prompt, vk)
            || (self.partner_open && cfg.partner.claims(vk))
            || (self.map_open && is_mouse_vk(vk))
            || self.toggles(cfg, vk) != 0
            || (self.open_wheel == OpenWheel::Radio && cfg.wheel.claims_in_radio(vk))
            || (self.wheel_open && self.open_wheel != OpenWheel::Radio && cfg.wheel.claims_in_wheel(vk))
            || (self.open_wheel == OpenWheel::Weapons && (cfg.wheel.items.claims(vk) || has_key(&cfg.wheel.select, vk)))
            || (self.open_wheel == OpenWheel::Weapons
                && self.wheel_dpad_ud
                && (has_key(&cfg.move_up, vk) || has_key(&cfg.move_down, vk)))
            || (self.open_wheel == OpenWheel::None && has_key(wheel_held, vk))
            || cfg.wheel.claims_active_slot(vk, self.slots_equip, self.slot_holsters)
            || (self.can_open
                && !self.wheel_open
                && (has_key(&cfg.vitals_toggle_vks, vk)
                    || (!self.in_vehicle && has_key(&cfg.waink_it_vks, vk))))
    }

    /// The buttons a press of `vk` holds until the next one.
    fn toggles(&self, cfg: &Bindings, vk: u8) -> u32 {
        let wheel = &cfg.wheel;
        [
            (&wheel.toggle, !self.partner_open, LEFT_SHOULDER),
            (&wheel.quick_toggle, true, DOWN),
            (&wheel.radio_toggle, self.in_vehicle, LEFT),
            (&wheel.partner_toggle, true, RIGHT),
        ]
        .into_iter()
        .filter(|(vks, here, _)| self.can_open && *here && has_key(vks, vk))
        .fold(0, |bits, (_, _, bit)| bits | bit)
    }

    /// Whether `vk` is gameplay's key that opened the wheel and keeps it open,
    /// though the wheel has a job for it too.
    fn holds_open(&self, cfg: &Bindings, wheel_held: &[u8], vk: u8) -> bool {
        let opens = match self.open_wheel {
            OpenWheel::None => return false,
            OpenWheel::Weapons => LEFT_SHOULDER,
            OpenWheel::Radio => LEFT,
        };
        wheel_held.contains(&vk)
            && (cfg.buttons.contains(&(vk, opens)) || (opens == LEFT && self.driving && cfg.drive.radio.contains(&vk)))
    }

    /// The pad with `own` held for the situation's own binds and `left`, what
    /// those leave, for gameplay's. `toggled`: the buttons held by a
    /// toggle. What is a matter of time stays with
    /// the caller: the aim zoom, and the steps of the wheels.
    fn press(
        &self,
        cfg: &Bindings,
        prompt: &PromptPress,
        wheel_held: &[u8],
        toggled: u32,
        own: (&[KeyState], u32),
        left: (&[KeyState], u32),
    ) -> PadState {
        let (keys_l, mb_l) = own;
        let (keys_g, mb_g) = left;
        let on = |vks: &[u8]| -> f32 { if any_bound_vk_held(keys_g, mb_g, vks) { 1.0 } else { 0.0 } };
        let mut pad = PadState {
            // In the pilot's seat a trigger gives way to a flight binding on its key.
            left_trigger: trigger_for_seat(keys_g, mb_g, &cfg.aim_vks, self.flying, &cfg.flight),
            right_trigger: trigger_for_seat(keys_g, mb_g, &cfg.shoot_vks, self.flying, &cfg.flight),
            ..PadState::default()
        };
        let adapter = SchemeAdapter::current(cfg);
        let on_foot_play = !self.in_vehicle && self.context == MenuContext::None && !self.map_open;
        let PadState { buttons, left_trigger, right_trigger, left_x, left_y, right_y, .. } = &mut pad;
        *buttons = if self.flying {
            eval_flight_buttons(cfg, keys_g, mb_g)
        } else if self.driving && self.wheel_open {
            let free = Bindings { drive: DriveBinds { fire: Vec::new(), ..cfg.drive.clone() }, ..cfg.clone() };
            eval_buttons_in(&free, keys_g, mb_g, true, self.cinematic, self.is_quick_open())
        } else {
            eval_buttons_in(cfg, keys_g, mb_g, self.driving, self.cinematic, self.is_quick_open())
        };
        if on_foot_play {
            *buttons = adapter.swap_buttons(*buttons, true, !self.wheel_open);
            if !self.wheel_open {
                adapter.swap_triggers(left_trigger, right_trigger);
            }
        }
        match self.context {
            MenuContext::Menu | MenuContext::Phone => {
                let (keys_m, mb_m) = strip_keys(keys_l, mb_l, |vk| prompt.claims(&cfg.prompt, vk));
                if self.context == MenuContext::Menu {
                    let (keys_m, mb_m) = if self.menu_free_cam {
                        strip_keys(&keys_m, mb_m, |vk| cfg.move_stick(vk))
                    } else {
                        (keys_m, mb_m)
                    };
                    let side = |vk: u8| self.menu_sideways && cfg.menu_side.claims(vk);
                    let (keys_r, mb_r) = strip_keys(&keys_m, mb_m, side);
                    *buttons |= menu_bits(&cfg.menu, &keys_r, mb_r);
                    if self.menu_sideways {
                        cfg.menu_side.apply(&keys_m, mb_m, buttons, left_trigger, right_trigger);
                    }
                    if self.menu_scrolls {
                        *right_y = f32::from(*buttons & UP != 0) - f32::from(*buttons & DOWN != 0);
                    }
                } else {
                    let side = |vk: u8| self.phone_sideways && cfg.phone_side.claims(vk);
                    let (keys_p, mb_p) = strip_keys(&keys_m, mb_m, side);
                    cfg.phone.apply(&keys_p, mb_p, buttons, left_trigger, right_trigger);
                    if self.phone_sideways {
                        cfg.phone_side.apply(&keys_m, mb_m, buttons, left_trigger, right_trigger);
                    }
                    if self.phone_scrolls {
                        *right_y = f32::from(*buttons & UP != 0) - f32::from(*buttons & DOWN != 0);
                    }
                }
            }
            MenuContext::Arcade => {
                cfg.arcade.apply(keys_l, mb_l, buttons, left_trigger, right_trigger);
                if self.arcade_dpad {
                    cfg.arcade_dpad.apply(keys_l, mb_l, buttons, left_trigger, right_trigger);
                }
            }
            MenuContext::Map | MenuContext::None => {}
        }
        if self.map_open {
            // The mouse works the map whether or not keys do (`crate::mapmouse`,
            // which takes it before it gets here).
            let held = |&vk: &u8| (self.context == MenuContext::Map || is_mouse_vk(vk)) && bound_vk_held(keys_l, mb_l, vk);
            for (_, action) in cfg.map.actions().into_iter().filter(|(vks, _)| vks.iter().any(held)) {
                match action {
                    MapAction::Button(bit) => *buttons |= bit,
                    MapAction::ZoomIn => *right_trigger = 1.0,
                    MapAction::ZoomOut => *left_trigger = 1.0,
                }
            }
        }

        let base = cfg
            .base
            .iter()
            .filter(|&&(vk, _)| self.base != 0 && bound_vk_held(keys_l, mb_l, vk))
            .fold(0, |all, &(vk, _)| all | self.base_button(cfg, prompt, wheel_held, vk));
        *buttons |= base & !(BASE_LT | BASE_RT);
        if base & BASE_LT != 0 {
            *left_trigger = 1.0;
        }
        if base & BASE_RT != 0 {
            *right_trigger = 1.0;
        }

        *buttons |= prompt.buttons;
        *left_y = if prompt.left_y == 0.0 { on(&cfg.move_up) - on(&cfg.move_down) } else { prompt.left_y };
        *left_x = on(&cfg.move_right) - on(&cfg.move_left);
        if self.driving {
            apply_driving_overrides(
                cfg,
                keys_g,
                mb_g,
                self.wheel_open,
                self.cinematic,
                buttons,
                left_trigger,
                right_trigger,
                left_x,
                left_y,
            );
        } else if self.flying {
            apply_flight_overrides(cfg, keys_g, mb_g, buttons, left_trigger, right_trigger, left_x, left_y);
        }

        if self.partner_open {
            cfg.partner.apply(keys_l, mb_l, buttons, left_trigger, right_trigger);
        }
        if self.open_wheel != OpenWheel::None {
            let items = if self.open_wheel == OpenWheel::Radio { &cfg.wheel.radio_items } else { &cfg.wheel.items };
            let (keys_w, mb_w) = strip_keys(keys_l, mb_l, |vk| wheel_held.contains(&vk));
            items.apply(&keys_w, mb_w, buttons, left_trigger, right_trigger);
            if self.open_wheel == OpenWheel::Weapons
                && self.wheel_items_tab
                && any_bound_vk_held(&keys_w, mb_w, &cfg.wheel.select)
            {
                *buttons |= A;
            }
            if self.open_wheel == OpenWheel::Weapons && self.wheel_dpad_ud {
                if any_bound_vk_held(&keys_w, mb_w, &cfg.move_up) {
                    *buttons |= UP;
                }
                if any_bound_vk_held(&keys_w, mb_w, &cfg.move_down) {
                    *buttons |= DOWN;
                }
            }
        }
        let mut toggled = toggled;
        if on_foot_play {
            toggled = adapter.swap_buttons(toggled, true, false);
        }
        *buttons |= toggled;
        pad
    }

    fn press_of(&self, cfg: &Bindings, vk: u8) -> PadState {
        let (key, mb) = held_alone(vk);
        let keys = key.as_slice();
        let prompt = PromptKeys::new().update(&cfg.prompt, keys, mb, self.prompted, PromptTriggers::default(), Instant::now());
        self.live_press_of(cfg, vk, &prompt, &[])
    }

    fn live_press_of(&self, cfg: &Bindings, vk: u8, prompt: &PromptPress, wheel_held: &[u8]) -> PadState {
        let (key, mb) = held_alone(vk);
        let keys = key.as_slice();
        let (keys_g, mb_g) = strip_keys(keys, mb, |vk| self.claims(cfg, prompt, wheel_held, vk));
        let (zoom, (keys_g, mb_g)) = if self.aim_zoom || self.aim_scoped {
            let wheel_zooming = wheel_zooms(
                cfg,
                SCOPE_WHEEL_ZOOM.load(Ordering::Relaxed),
                self.aim_zoom,
                self.aim_scoped,
            );
            let wheel_up = mb_g & MB_WHEEL_UP != 0;
            let wheel_down = mb_g & MB_WHEEL_DOWN != 0;
            let (mut z, kept) = split_zoom(cfg, &keys_g, mb_g, self.aim_zoom, wheel_zooming);
            if wheel_zooming {
                if wheel_up {
                    z |= wheel_zoom_bits(cfg, 1);
                }
                if wheel_down {
                    z |= wheel_zoom_bits(cfg, -1);
                }
            }
            (z, kept)
        } else {
            (0, (keys_g, mb_g))
        };
        let mut pad = self.press(cfg, prompt, wheel_held, self.toggles(cfg, vk), (keys, mb), (&keys_g, mb_g));
        pad.buttons |= zoom;
        if self.open_wheel == OpenWheel::Radio {
            let (up, down) = cfg.wheel.steps(true, WHEEL_SCROLL_REVERSE.load(Ordering::Relaxed));
            pad.right_y = f32::from(up.contains(&vk)) - f32::from(down.contains(&vk));
        }
        if !self.in_vehicle && self.context == MenuContext::None && !self.map_open && !self.wheel_open {
            SchemeAdapter::current(cfg).swap_sticks(
                &mut pad.left_x,
                &mut pad.left_y,
                &mut pad.right_x,
                &mut pad.right_y,
            );
        }
        pad
    }

    /// The keys that press each control here, the one to show first: the
    /// situation's own, then gameplay's, then any other. A key that presses
    /// more than the control (`focus`) comes after those.
    #[cfg(test)]
    fn prompt_keys(&self, cfg: &Bindings) -> Vec<(larp_core::pad::PadControl, Vec<u8>)> {
        self.prompt_keys_with_occupied(cfg, &[])
    }

    fn prompt_keys_with_occupied(
        &self,
        cfg: &Bindings,
        occupied: &[(u8, u32)],
    ) -> Vec<(larp_core::pad::PadControl, Vec<u8>)> {
        let wheel = match self.open_wheel {
            OpenWheel::None => None,
            OpenWheel::Weapons => Some(&cfg.wheel.items),
            OpenWheel::Radio => Some(&cfg.wheel.radio_items),
        };
        let (drive, flight) = (&cfg.drive, &cfg.flight);
        let prompted = cfg.prompt.presses.iter().zip(self.prompted).filter(|(_, bit)| bit.is_some()).flat_map(|(vks, _)| vks);
        let mut own: Vec<u8> = prompted.copied().collect();
        match self.context {
            // The keys for left and right come before the wheel, which is one for up and down too.
            MenuContext::Menu if self.menu_sideways => {
                own.extend(cfg.menu.left.iter().chain(&cfg.menu.right).copied().chain(cfg.menu.all()).chain(cfg.menu_side.all()));
            }
            MenuContext::Menu => own.extend(cfg.menu.all()),
            MenuContext::Phone if self.phone_sideways => own.extend(cfg.phone_side.all().chain(cfg.phone.all())),
            MenuContext::Phone => own.extend(cfg.phone.all()),
            MenuContext::Arcade if self.arcade_dpad => own.extend(cfg.arcade.all().chain(cfg.arcade_dpad.all())),
            MenuContext::Arcade => own.extend(cfg.arcade.all()),
            MenuContext::Map | MenuContext::None => {}
        }
        if self.map_open {
            own.extend(cfg.map.actions().into_iter().flat_map(|(vks, _)| vks));
        }
        if self.partner_open {
            own.extend(cfg.partner.all());
        }
        if self.open_wheel == OpenWheel::Weapons && self.wheel_items_tab {
            own.extend(&cfg.wheel.select);
        }
        if self.open_wheel == OpenWheel::Weapons && self.wheel_dpad_ud {
            own.extend(cfg.move_up.iter().chain(&cfg.move_down));
        }
        own.extend(wheel.into_iter().flat_map(PadBinds::all));
        if self.open_wheel == OpenWheel::Radio {
            own.extend(cfg.wheel.radio_prev.iter().chain(&cfg.wheel.radio_next));
        }
        if self.driving {
            let keys = [&drive.gas, &drive.brake, &drive.handbrake, &drive.fire, &drive.horn, &drive.radio];
            own.extend(keys.into_iter().chain([&cfg.wheel.radio_toggle]).flatten());
            if !self.is_quick_open() {
                own.extend(&drive.cinematic);
            }
            own.extend([&drive.headlights, &drive.x, &drive.right].into_iter().flatten());
        } else if self.flying {
            own.extend(flight.all());
        } else if self.context == MenuContext::None && !self.map_open && !self.wheel_open {
            own.extend(cfg.aim_vks.iter().chain(&cfg.shoot_vks).copied());
            if self.aim_zoom {
                own.extend(cfg.zoom_in_vks.iter().chain(&cfg.zoom_out_vks).copied());
            }
            if self.aim_scoped && wheel_zooms(cfg, SCOPE_WHEEL_ZOOM.load(Ordering::Relaxed), self.aim_zoom, true) {
                own.extend([VK_WHEEL_UP, VK_WHEEL_DOWN]);
            }
        }
        // Before gameplay's: sprint is on A, and no key to answer a prompt with.
        own.extend(
            cfg.base
                .iter()
                .enumerate()
                .filter(|&(at, _)| self.base & (1 << at) != 0)
                .map(|(_, &(vk, _))| vk),
        );
        let play = play_keys_of(cfg);
        let presses: Vec<PadState> = (0..=u8::MAX).map(|vk| self.press_of(cfg, vk)).collect();
        play.iter()
            .map(|(control, vks)| {
                let mut found: Vec<u8> = Vec::new();
                for vk in own.iter().chain(vks).copied().chain(1..=u8::MAX) {
                    if control_pressed(*control, &presses[usize::from(vk)]) && !found.contains(&vk) {
                        found.push(vk);
                    }
                }
                let cbit = pad_control_bit(*control);
                let is_occupied = |vk: u8| {
                    occupied.iter().any(|&(held, mask)| (mask & cbit) != 0 && vk_matches(held, vk))
                };
                found.sort_by_key(|&vk| (is_occupied(vk), controls_pressed(&presses[usize::from(vk)]) > 1));
                (*control, found)
            })
            .collect()
    }

    /// [`Self::prompt_keys`] for the key caps.
    fn control_keys(&self, cfg: &Bindings) -> larp_game::prompts::ControlKeys {
        self.control_keys_with_occupied(cfg, &[])
    }

    fn control_keys_with_occupied(
        &self,
        cfg: &Bindings,
        occupied: &[(u8, u32)],
    ) -> larp_game::prompts::ControlKeys {
        use larp_core::pad::PadControl as C;
        let mut keys = self.prompt_keys_with_occupied(cfg, occupied);
        let mut alone = Vec::new();
        if self.context == MenuContext::Menu {
            // A menu offers directions together; one alone is in a text on
            // what a control does in play, as the game's settings have.
            alone = play_keys_of(cfg);
            alone.retain(|(control, _)| matches!(control, C::Up | C::Down | C::Left | C::Right));
            for (_, vks) in &mut alone {
                vks.retain(|&vk| !cfg.menu.claims(vk));
            }
            alone.retain(|(_, vks)| !vks.is_empty());
            // So is the left stick, where the menu's keys are the move keys.
            for ((_, vks), (_, play)) in keys.iter_mut().zip(play_keys_of(cfg)) {
                if vks.is_empty() {
                    *vks = play;
                }
            }
        }
        let mut blank = Vec::new();
        if self.focus_tip && !cfg.focus_vks.is_empty() {
            // One key is both clicks: the first icon names it for the two.
            for (_, vks) in keys.iter_mut().filter(|(control, _)| *control == C::LeftStick) {
                *vks = cfg.focus_vks.clone();
            }
            blank.push(C::RightStick);
        }
        larp_game::prompts::ControlKeys { keys, alone, blank }
    }
}

fn control_pressed(control: larp_core::pad::PadControl, pad: &PadState) -> bool {
    use larp_core::pad::PadControl as C;
    match control {
        C::LeftTrigger => pad.left_trigger > 0.5,
        C::RightTrigger => pad.right_trigger > 0.5,
        C::LeftStickUp => pad.left_y > 0.5,
        C::LeftStickDown => pad.left_y < -0.5,
        C::LeftStickLeft => pad.left_x < -0.5,
        C::LeftStickRight => pad.left_x > 0.5,
        C::RightStickUp => pad.right_y > 0.5,
        C::RightStickDown => pad.right_y < -0.5,
        C::RightStickLeft => pad.right_x < -0.5,
        C::RightStickRight => pad.right_x > 0.5,
        _ => pad_button(control).is_some_and(|bit| pad.buttons & bit != 0),
    }
}

fn pad_control_bit(control: larp_core::pad::PadControl) -> u32 {
    use larp_core::pad::PadControl as C;
    1u32 << match control {
        C::Menu => 0,
        C::View => 1,
        C::A => 2,
        C::B => 3,
        C::X => 4,
        C::Y => 5,
        C::Up => 6,
        C::Down => 7,
        C::Left => 8,
        C::Right => 9,
        C::LeftShoulder => 10,
        C::RightShoulder => 11,
        C::LeftStick => 12,
        C::RightStick => 13,
        C::LeftTrigger => 14,
        C::RightTrigger => 15,
        C::LeftStickUp => 16,
        C::LeftStickDown => 17,
        C::LeftStickLeft => 18,
        C::LeftStickRight => 19,
        C::RightStickUp => 20,
        C::RightStickDown => 21,
        C::RightStickLeft => 22,
        C::RightStickRight => 23,
    }
}

fn pad_control_mask(pad: &PadState) -> u32 {
    use larp_core::pad::PadControl as C;
    let mut mask = 0u32;
    for control in [
        C::Menu,
        C::View,
        C::A,
        C::B,
        C::X,
        C::Y,
        C::Up,
        C::Down,
        C::Left,
        C::Right,
        C::LeftShoulder,
        C::RightShoulder,
        C::LeftStick,
        C::RightStick,
        C::LeftTrigger,
        C::RightTrigger,
        C::LeftStickUp,
        C::LeftStickDown,
        C::LeftStickLeft,
        C::LeftStickRight,
        C::RightStickUp,
        C::RightStickDown,
        C::RightStickLeft,
        C::RightStickRight,
    ] {
        if control_pressed(control, pad) {
            mask |= pad_control_bit(control);
        }
    }
    mask
}

fn occupied_for_display(
    display: &Situation,
    live: &Situation,
    cfg: &Bindings,
    prompt_active: &PromptActiveVks,
    wheel_held: &[u8],
    keys: &[KeyState],
    mb: u32,
) -> Vec<(u8, u32)> {
    let mut out = Vec::new();
    for vk in VkSet::from_held(keys, mb).iter() {
        let fresh = pad_control_mask(&display.press_of(cfg, vk));
        if fresh == 0 {
            continue;
        }
        let vk_prompt = prompt_active.press_for_vk(vk);
        let actual = pad_control_mask(&live.live_press_of(cfg, vk, &vk_prompt, wheel_held));
        let blocked = fresh & !actual;
        if blocked != 0 {
            out.push((vk, blocked));
        }
    }
    out
}

/// How many controls are pressed.
fn controls_pressed(pad: &PadState) -> u32 {
    let analog = [pad.left_trigger, pad.right_trigger, pad.left_x, pad.left_y, pad.right_x, pad.right_y];
    pad.buttons.count_ones() + analog.iter().filter(|value| **value != 0.0).count() as u32
}

/// The keys each gamepad control is on, for the key-cap prompts
/// (`larp_game::prompts::use_bound_keys`), in each of the usual situations.
/// Where only the mouse or the `look_*` keys turn the right stick, its
/// directions keep their gamepad picture.
pub fn bound_keys() -> Vec<larp_game::prompts::ControlKeys> {
    usual_keys(&load_config())
}

/// [`bound_keys`] of each preset.
pub fn preset_keys() -> Vec<larp_game::prompts::ControlKeys> {
    [Profile::Modern, Profile::Enhanced, Profile::Classic]
        .into_iter()
        .flat_map(|preset| usual_keys(&build_bindings(&preset_entries(preset))))
        .collect()
}

fn usual_keys(cfg: &Bindings) -> Vec<larp_game::prompts::ControlKeys> {
    let mut sets = Vec::new();
    for keys in Situation::usual().iter().map(|situation| situation.control_keys(cfg)) {
        if !sets.contains(&keys) {
            sets.push(keys);
        }
    }
    sets
}

fn slot_key_label(vk: u8) -> String {
    match vk {
        0xC0 => "~".to_owned(),
        0xBA => ";".to_owned(),
        0xBB => "=".to_owned(),
        0xBC => ",".to_owned(),
        0xBD => "-".to_owned(),
        0xBE => ".".to_owned(),
        0xBF => "/".to_owned(),
        0xDB => "[".to_owned(),
        0xDC => "\\".to_owned(),
        0xDD => "]".to_owned(),
        0xDE => "'".to_owned(),
        _ => shown_vk(vk),
    }
}

/// Shows over the weapon wheel the first key of each of its slots, or
/// nothing: no `slots`, none with a key, or a controller in use.
fn show_slot_keys(slots: Option<&[Vec<u8>; 8]>) {
    static SHOWN: Mutex<Option<[String; 8]>> = Mutex::new(None);
    let keys = slots
        .filter(|_| WHEEL_SLOT_KEYS.load(Ordering::Relaxed))
        .filter(|_| larp_game::prompts::active_style() == larp_game::prompts::Style::KeyCaps)
        .map(|slots| slots.each_ref().map(|vks| vks.first().map_or_else(String::new, |&vk| slot_key_label(vk))))
        .filter(|keys| keys.iter().any(|key| !key.is_empty()));
    let mut shown = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
    if *shown != keys {
        crate::settings::show_slot_keys(keys.clone());
        *shown = keys;
    }
}

/// What [`show_prompt_keys`] gave the prompts last.
#[derive(Debug)]
struct PromptKeySets {
    /// The binds they are of.
    rev: Option<u64>,
    shown: Option<(Situation, Vec<(u8, u32)>)>,
    /// Those of [`bound_keys`], then those met since.
    sets: Vec<larp_game::prompts::ControlKeys>,
    /// The situations met, and which of `sets` is theirs.
    met: Vec<((Situation, Vec<(u8, u32)>), usize)>,
}

static PROMPT_KEY_SETS: Mutex<PromptKeySets> = Mutex::new(PromptKeySets { rev: None, shown: None, sets: Vec::new(), met: Vec::new() });

/// Has the prompts name the keys of play on foot.
pub(super) fn show_play_prompts() {
    show_slot_keys(None);
    PROMPT_KEY_SETS.lock().unwrap_or_else(|e| e.into_inner()).shown = None;
    larp_game::prompts::show_bound_keys(0);
}

const CLOSE_GLYPH_HOLD_MS: u64 = 160;

#[derive(Default)]
struct DisplayTransitionHold {
    last_overlay: Option<(Situation, Vec<(u8, u32)>)>,
    hold_until: Option<Instant>,
}

impl DisplayTransitionHold {
    const fn new() -> Self {
        Self { last_overlay: None, hold_until: None }
    }

    fn resolve(
        &mut self,
        sit: Situation,
        occupied: Vec<(u8, u32)>,
        shown_empty: bool,
        now: Instant,
    ) -> (Situation, Vec<(u8, u32)>) {
        if sit.is_overlay() {
            self.last_overlay = Some((sit, occupied.clone()));
            self.hold_until = None;
            return (sit, occupied);
        }
        if shown_empty {
            self.last_overlay = None;
            self.hold_until = None;
            return (sit, occupied);
        }
        if let Some(prev) = &self.last_overlay {
            let until = *self.hold_until.get_or_insert(now + std::time::Duration::from_millis(CLOSE_GLYPH_HOLD_MS));
            if now < until {
                return prev.clone();
            }
            self.last_overlay = None;
            self.hold_until = None;
        }
        (sit, occupied)
    }
}

static DISPLAY_HOLD: Mutex<DisplayTransitionHold> = Mutex::new(DisplayTransitionHold::new());

/// Has the prompts name the keys of `situation`, with the binds as they are now.
fn show_prompt_keys(cfg: &Bindings, situation: Situation, occupied: Vec<(u8, u32)>) {
    let mut given = PROMPT_KEY_SETS.lock().unwrap_or_else(|e| e.into_inner());
    let scheme_bits = active_on_foot_scheme() as u64;
    let rev = (CONFIG_REV.load(Ordering::Acquire) << 2) | scheme_bits;
    let rebound = given.rev != Some(rev);
    let key = (situation, occupied);
    if !rebound && given.shown.as_ref() == Some(&key) {
        return;
    }
    let full = given.sets.len() > usize::from(u8::MAX);
    if rebound || full {
        (given.rev, given.sets) = (Some(rev), usual_keys(cfg));
        given.met.clear();
    }
    let met = given.met.iter().find(|(at, _)| *at == key).map(|&(_, set)| set);
    let count = given.sets.len();
    let at = met.unwrap_or_else(|| {
        let keys = key.0.control_keys_with_occupied(cfg, &key.1);
        let set = given.sets.iter().position(|set| *set == keys).unwrap_or(count);
        if set == count {
            given.sets.push(keys);
        }
        given.met.push((key.clone(), set));
        set
    });
    if rebound || full || given.sets.len() > count {
        larp_game::prompts::use_bound_keys(given.sets.clone());
    }
    given.shown = Some(key);
    larp_game::prompts::show_bound_keys(at as u8);
}

/// The button bit of a control that is one.
fn pad_button(control: larp_core::pad::PadControl) -> Option<u32> {
    use larp_core::pad::PadControl as C;
    Some(match control {
        C::Menu => MENU,
        C::View => VIEW,
        C::A => A,
        C::B => B,
        C::X => X,
        C::Y => Y,
        C::Up => UP,
        C::Down => DOWN,
        C::Left => LEFT,
        C::Right => RIGHT,
        C::LeftShoulder => LEFT_SHOULDER,
        C::RightShoulder => RIGHT_SHOULDER,
        C::LeftStick => LEFT_STICK,
        C::RightStick => RIGHT_STICK,
        _ => return None,
    })
}

/// The keys of each gamepad control on foot.
fn play_keys_of(cfg: &Bindings) -> Vec<(larp_core::pad::PadControl, Vec<u8>)> {
    use larp_core::pad::PadControl as C;
    let adapter = SchemeAdapter::current(cfg);
    let left_handed = adapter.is_left_handed();
    let button = |control: C| -> (C, Vec<u8>) {
        let mut found: Vec<u8> = Vec::new();
        for (vk, bound) in cfg
            .on_foot_buttons
            .iter()
            .map(|&(vk, action)| (vk, adapter.action_button(action)))
            .chain(cfg.buttons.iter().copied())
        {
            let bound = adapter.swap_buttons(bound, true, true);
            if pad_button(control) == Some(bound) && !found.contains(&vk) {
                found.push(vk);
            }
        }
        (control, found)
    };
    let mut keys: Vec<(C, Vec<u8>)> = [
        C::Menu,
        C::View,
        C::A,
        C::B,
        C::X,
        C::Y,
        C::Up,
        C::Down,
        C::Left,
        C::Right,
        C::LeftShoulder,
        C::RightShoulder,
        C::LeftStick,
        C::RightStick,
    ]
    .map(button)
    .into();
    let (lt_vks, rt_vks) = if left_handed {
        (cfg.shoot_vks.clone(), cfg.aim_vks.clone())
    } else {
        (cfg.aim_vks.clone(), cfg.shoot_vks.clone())
    };
    let move_dirs = [cfg.move_up.clone(), cfg.move_down.clone(), cfg.move_left.clone(), cfg.move_right.clone()];
    let empty_dirs = [Vec::new(), Vec::new(), Vec::new(), Vec::new()];
    let ([lu, ld, ll, lr], [ru, rd, rl, rr]) = if left_handed { (empty_dirs, move_dirs) } else { (move_dirs, empty_dirs) };
    keys.extend([
        (C::LeftTrigger, lt_vks),
        (C::RightTrigger, rt_vks),
        (C::LeftStickUp, lu),
        (C::LeftStickDown, ld),
        (C::LeftStickLeft, ll),
        (C::LeftStickRight, lr),
        (C::RightStickUp, ru),
        (C::RightStickDown, rd),
        (C::RightStickLeft, rl),
        (C::RightStickRight, rr),
    ]);
    let wheel_toggle_control = if left_handed { C::RightShoulder } else { C::LeftShoulder };
    let also = [
        (wheel_toggle_control, &cfg.wheel.toggle),
        (if melee_button() == B { C::B } else { C::X }, &cfg.melee_vks),
    ];
    for (control, vks) in also {
        if let Some((_, bound)) = keys.iter_mut().find(|(c, _)| *c == control) {
            bound.extend(vks);
        }
    }
    keys
}

pub fn mouse_captured() -> bool {
    CAPTURED.load(Ordering::Relaxed)
}

pub(super) fn discard_motion() {
    RAW_DX.store(0, Ordering::Relaxed);
    RAW_DY.store(0, Ordering::Relaxed);
    WHEEL_ACCUM.store(0, Ordering::Relaxed);
    WHEEL_PULSER.lock().unwrap_or_else(|e| e.into_inner()).reset();
    WEAPON_WHEEL_STATE.lock().unwrap_or_else(|e| e.into_inner()).reset_active();
    crate::weapon_equip::clear_pending();
    *MENU_LATCH.lock().unwrap_or_else(|e| e.into_inner()) = MenuLatch::new();
    *WHEEL_LATCH.lock().unwrap_or_else(|e| e.into_inner()) = WheelLatch::new();
    {
        let mut wheels = WHEELS.lock().unwrap_or_else(|e| e.into_inner());
        wheels.weapons = WheelToggle::new();
        wheels.radio = WheelToggle::new();
        wheels.quick = WheelToggle::new();
        wheels.partner = WheelToggle::new();
        wheels.items_tab_active = false;
        wheels.category_held = false;
        wheels.category_toggled_at = None;
        wheels.back_was_down = VkSet::empty();
        wheels.back_held = VkSet::empty();
        wheels.partner_ignore = VkSet::empty();
    }
    *LATCHES.lock().unwrap_or_else(|e| e.into_inner()) = Latches::new();
    *PROMPT_STATE.lock().unwrap_or_else(|e| e.into_inner()) = PromptKeys::new();
    if crate::mousehook::log_hud() {
        *BASE_FALLBACK_AUDIT.lock().unwrap_or_else(|e| e.into_inner()) = BaseFallbackAudit::new();
    }
    *DISPLAY_HOLD.lock().unwrap_or_else(|e| e.into_inner()) = DisplayTransitionHold::new();
    *WAINK_HOLD.lock().unwrap_or_else(|e| e.into_inner()) = TimedHold::new(WAINK_HOLD_MS);
    *CINEMATIC_EXIT.lock().unwrap_or_else(|e| e.into_inner()) = TimedHold::new(CINEMATIC_EXIT_HOLD_MS);
    *DRAG.lock().unwrap_or_else(|e| e.into_inner()) = DragSticks::default();
    RIGHT_STICK_MOUSE_ACTIVE.store(false, Ordering::Relaxed);
    // F1/F10 or other blocked input stops calling `mnk_pad`, which is what
    // otherwise clears this. Leave it set and the Controls row (and `[` / `]`
    // adjustment) would read the ADS-scaled sensitivity.
    ARMED_AIMING.store(false, Ordering::Relaxed);
    SCOPE_ZOOM.lock().unwrap_or_else(|e| e.into_inner()).reset();
    crate::mousehook::clear_motion();
    let mut f = LOOK_FILTER.lock().unwrap_or_else(|e| e.into_inner());
    f.vx = 0.0;
    f.vy = 0.0;
    f.last = None;
    f.last_motion = None;
}

/// The saved look sensitivity (`controls.ini` `sensitivity`, `LARP_MOUSE_SENS`;
/// 1.0 by default). Used by F1/F10 Controls and the `[` / `]` adjustment; this is
/// never multiplied by `ads_sensitivity`.
pub fn look_sensitivity() -> f32 {
    let _ = load_config();
    f32::from_bits(SENS_BITS.load(Ordering::Relaxed)).max(0.01)
}

/// Runtime camera look: `look_sensitivity()` times `ads_sensitivity` while
/// aiming a weapon. Used by `mnk_pad` and the direct mouse camera.
pub fn camera_look_sensitivity() -> f32 {
    effective_look_sensitivity(
        look_sensitivity(),
        ads_multiplier(),
        ARMED_AIMING.load(Ordering::Relaxed),
    )
}

/// `base`, times `ads_mult` while aiming a weapon (`ads_sensitivity`).
fn effective_look_sensitivity(base: f32, ads_mult: f32, armed_aiming: bool) -> f32 {
    if armed_aiming { (base * ads_mult).max(0.01) } else { base.max(0.01) }
}

fn ads_multiplier() -> f32 {
    match ADS_SENS_BITS.load(Ordering::Relaxed) {
        0 => 1.0,
        bits => f32::from_bits(bits).clamp(0.1, 2.0),
    }
}

/// Whether the weapon-aware extras (`lmb_melee`, `ads_sensitivity`, scope zoom)
/// want the equipped weapon read (`crate::vehicle::install`).
pub fn weapon_read_wanted() -> bool {
    let _ = load_config();
    LMB_MELEE.load(Ordering::Relaxed)
        || ads_multiplier() != 1.0
        || SCOPE_WHEEL_ZOOM.load(Ordering::Relaxed)
}

/// The melee button: X, or B in the title's Classic control scheme, where X jumps.
fn melee_button() -> u32 {
    if crate::vehicle::classic_scheme() == Some(true) { B } else { X }
}

/// The headlights in a vehicle: B, or X in the title's Classic control scheme, where B is melee.
fn headlights_button() -> u32 {
    if crate::vehicle::classic_scheme() == Some(true) { X } else { B }
}

/// On foot and unarmed, LMB also presses the melee button when `lmb_melee` is
/// on. Unknown weapon state: nothing, so hip fire never reloads.
fn apply_lmb_melee(on_foot: bool, wheel_open: bool, shooting: bool, enabled: bool, unarmed: Option<bool>, buttons: &mut u32) {
    if enabled && on_foot && !wheel_open && shooting && unarmed == Some(true) {
        *buttons |= melee_button();
    }
}

/// How long after a choice between A and B a click still has to do with it: a
/// drink taken from the fridge is in the hand only seconds later.
const CHOICE_MS: u64 = 5000;

/// Whether a click may punch ([`apply_lmb_melee`]): not where it is something
/// else for the title (`taken`), nor just after a `choice` of A or B, from then
/// until it is let go. The melee button is another thing there: B, in the
/// Classic scheme, lets go of a pull-up bar and puts a drink down.
#[derive(Debug, Default)]
struct PunchLatch {
    taken: bool,
    choice: Option<Instant>,
}

impl PunchLatch {
    fn may_punch(&mut self, held: bool, taken: bool, choice: bool, now: Instant) -> bool {
        if choice {
            self.choice = Some(now);
        }
        let chosen = self.choice.is_some_and(|at| !past(at, CHOICE_MS, now));
        self.taken = taken || chosen || (self.taken && held);
        !self.taken
    }
}

/// Whether what is prompted is not a punch: RT, and B where B is the punch.
fn click_is_taken(shown: &[&[larp_core::pad::PadControl]], melee: u32) -> bool {
    use larp_core::pad::PadControl as C;
    let prompts = |c: C| shown.contains(&[c].as_slice());
    prompts(C::RightTrigger) || (melee == B && prompts(C::B))
}

/// Whether one of two things is chosen: A takes it, B leaves it.
fn offers_choice(shown: &[&[larp_core::pad::PadControl]]) -> bool {
    use larp_core::pad::PadControl as C;
    shown.contains(&[C::A].as_slice()) && shown.contains(&[C::B].as_slice())
}

fn walk_scale() -> f32 {
    match WALK_SCALE_BITS.load(Ordering::Relaxed) {
        0 => DEFAULT_WALK_SCALE,
        bits => f32::from_bits(bits),
    }
}

/// The left stick shortened to `scale` (its direction kept) while walking.
fn walk_stick(x: f32, y: f32, scale: f32) -> (f32, f32) {
    let len = x.hypot(y);
    if len <= 0.001 {
        return (x, y);
    }
    (x / len * scale, y / len * scale)
}

/// Vehicle camera auto-center mode (`vehicle_auto_center`, `LARP_VEHICLE_AUTO_CENTER`).
pub fn vehicle_auto_center_mode() -> AutoCenterMode {
    let _ = load_config();
    AutoCenterMode::from_u8(VEHICLE_AUTO_CENTER_MODE.load(Ordering::Relaxed))
}

/// Whether the title's vehicle camera auto-center is enabled (`on` or `auto`).
pub fn vehicle_auto_center() -> bool {
    vehicle_auto_center_mode() != AutoCenterMode::Off
}

/// Whether keyboard driving is asked for (`keyboard_driving`,
/// `LARP_KEYBOARD_DRIVING`; else on with the Enhanced PC preset only).
/// `crate::vehicle::keyboard_driving`
/// says whether it is on.
pub fn keyboard_driving_wanted() -> bool {
    let _ = load_config();
    KEYBOARD_DRIVING.load(Ordering::Relaxed)
}

/// Whether a key is bound that depends on where the player sits (the pilot's
/// seat keys, the toggle of the vehicle menu): `crate::vehicle` then reads it.
pub fn seat_wanted() -> bool {
    let cfg = load_config();
    mnk_enabled() && (cfg.flight.any() || !cfg.wheel.radio_toggle.is_empty())
}

/// Whether the mouse's vertical look is inverted (`invert_y`).
pub fn look_invert_y() -> bool {
    let _ = load_config();
    INVERT_Y.load(Ordering::Relaxed)
}

#[cfg(any(windows, test))]
fn needs_raw_input_registration(current_target: usize, hwnd: usize, force_retarget: bool) -> bool {
    if hwnd == 0 || current_target == hwnd {
        return false;
    }
    force_retarget || current_target == 0
}

#[cfg(any(windows, test))]
fn active_capture_matches(captured: bool, capture_hwnd: usize, hwnd: usize) -> bool {
    captured && hwnd != 0 && capture_hwnd == hwnd
}

#[cfg(any(windows, test))]
fn owns_window_focus(capture_hwnd: usize, raw_input_hwnd: usize, hwnd: usize) -> bool {
    if hwnd == 0 {
        return false;
    }
    if capture_hwnd != 0 {
        return capture_hwnd == hwnd;
    }
    raw_input_hwnd == 0 || raw_input_hwnd == hwnd
}

#[cfg(windows)]
thread_local! {
    static THREAD_HIDDEN_BY_HWND: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(windows)]
fn thread_hidden_by_hwnd() -> usize {
    THREAD_HIDDEN_BY_HWND.with(std::cell::Cell::get)
}

#[cfg(all(windows, test))]
fn set_thread_hidden_by_hwnd_for_test(hwnd: usize) {
    THREAD_HIDDEN_BY_HWND.with(|cell| cell.set(hwnd));
}

#[cfg(windows)]
fn is_captured() -> bool {
    CAPTURED.load(Ordering::Acquire)
}

#[cfg(windows)]
fn capture_hwnd() -> usize {
    CAPTURE_HWND.load(Ordering::Acquire)
}

#[cfg(windows)]
fn raw_input_hwnd() -> usize {
    *RAW_INPUT_HWND.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(windows)]
fn owns_capture(hwnd: usize) -> bool {
    active_capture_matches(is_captured(), capture_hwnd(), hwnd)
}

#[cfg(windows)]
fn hide_cursor_on_this_thread(hwnd: usize) {
    if hwnd == 0 {
        return;
    }
    let prev = THREAD_HIDDEN_BY_HWND.with(|cell| {
        let prev = cell.get();
        cell.set(hwnd);
        prev
    });
    if prev == 0 {
        os_hide_cursor();
    }
}

#[cfg(windows)]
fn show_cursor_on_this_thread() {
    if THREAD_HIDDEN_BY_HWND.with(|cell| cell.replace(0)) != 0 {
        os_show_cursor();
    }
}

#[cfg(windows)]
fn reconcile_thread_cursor() {
    let hidden_for = thread_hidden_by_hwnd();
    if hidden_for != 0 && !owns_capture(hidden_for) {
        show_cursor_on_this_thread();
    }
}

#[cfg(all(windows, test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MockOsOp {
    RegisterRaw(usize),
    ClipCenter(usize),
    HideCursor,
    ShowCursor,
    Unclip,
    PostCursorSync(usize),
}

#[cfg(all(windows, test))]
type RegisterHook = Arc<dyn Fn(usize) -> bool + Send + Sync>;

#[cfg(all(windows, test))]
struct MockOsState {
    register_result: bool,
    register_hook: Option<RegisterHook>,
    raw_mouse_delta: Option<(i32, i32)>,
    ops: Vec<MockOsOp>,
    thread_cursor_counts: HashMap<std::thread::ThreadId, (usize, usize)>,
}

#[cfg(all(windows, test))]
static MOCK_OS: Mutex<Option<MockOsState>> = Mutex::new(None);

#[cfg(all(windows, test))]
fn with_mock_os<R>(f: impl FnOnce(&mut MockOsState) -> R) -> Option<R> {
    let mut guard = MOCK_OS.lock().unwrap_or_else(|e| e.into_inner());
    guard.as_mut().map(f)
}

#[cfg(windows)]
fn os_register_raw_mouse(hwnd: windows_sys::Win32::Foundation::HWND) -> bool {
    #[cfg(test)]
    if let Some((default_ok, hook)) = with_mock_os(|mock| {
        mock.ops.push(MockOsOp::RegisterRaw(hwnd as usize));
        (mock.register_result, mock.register_hook.clone())
    }) {
        return hook.map_or(default_ok, |f| f(hwnd as usize));
    }
    // The dedicated thread owns the OS registration: a second registration
    // for the game window would take the mouse's reports away from it.
    if start_raw_input_thread() {
        return true;
    }
    use windows_sys::Win32::UI::Input::{RAWINPUTDEVICE, RegisterRawInputDevices};
    let rid = RAWINPUTDEVICE {
        usUsagePage: 0x01, // HID_USAGE_PAGE_GENERIC
        usUsage: 0x02,     // HID_USAGE_GENERIC_MOUSE
        dwFlags: 0,
        hwndTarget: hwnd,
    };
    unsafe { RegisterRawInputDevices(&rid, 1, size_of::<RAWINPUTDEVICE>() as u32) != 0 }
}

#[cfg(windows)]
fn os_clip_center(hwnd: windows_sys::Win32::Foundation::HWND) {
    #[cfg(test)]
    if with_mock_os(|mock| mock.ops.push(MockOsOp::ClipCenter(hwnd as usize))).is_some() {
        return;
    }
    clip_cursor_to_client_center(hwnd);
}

#[cfg(windows)]
fn os_hide_cursor() {
    #[cfg(test)]
    if with_mock_os(|mock| {
        mock.ops.push(MockOsOp::HideCursor);
        let counts = mock
            .thread_cursor_counts
            .entry(std::thread::current().id())
            .or_insert((0, 0));
        counts.0 += 1;
    })
    .is_some()
    {
        return;
    }
    use windows_sys::Win32::UI::WindowsAndMessaging::ShowCursor;
    unsafe {
        while ShowCursor(0) >= 0 {}
    }
}

#[cfg(windows)]
fn os_show_cursor() {
    #[cfg(test)]
    if with_mock_os(|mock| {
        mock.ops.push(MockOsOp::ShowCursor);
        let counts = mock
            .thread_cursor_counts
            .entry(std::thread::current().id())
            .or_insert((0, 0));
        counts.1 += 1;
    })
    .is_some()
    {
        return;
    }
    use windows_sys::Win32::UI::WindowsAndMessaging::ShowCursor;
    unsafe {
        while ShowCursor(1) < 0 {}
    }
}

#[cfg(windows)]
fn os_unclip() {
    #[cfg(test)]
    if with_mock_os(|mock| mock.ops.push(MockOsOp::Unclip)).is_some() {
        return;
    }
    use windows_sys::Win32::UI::WindowsAndMessaging::ClipCursor;
    unsafe {
        ClipCursor(std::ptr::null());
    }
}

#[cfg(windows)]
fn os_post_cursor_sync(hwnd: usize) {
    if hwnd == 0 {
        return;
    }
    #[cfg(test)]
    if with_mock_os(|mock| mock.ops.push(MockOsOp::PostCursorSync(hwnd))).is_some() {
        return;
    }
    use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_NULL};
    unsafe {
        let _ = PostMessageW(hwnd as windows_sys::Win32::Foundation::HWND, WM_NULL, 0, 0);
    }
}

/// Relative motion from one mouse `WM_INPUT`, on the game window's thread or
/// the dedicated raw-input thread.
fn add_raw_motion(dx: i32, dy: i32) {
    RAW_DX.fetch_add(dx, Ordering::Relaxed);
    RAW_DY.fetch_add(dy, Ordering::Relaxed);
    if dx != 0 || dy != 0 {
        note_mouse_delta(dx, dy);
        crate::vehicle::note_mouse_motion();
    }
    // The direct camera's share (LARP_MOUSE_CAMERA=direct; nothing otherwise).
    if !RIGHT_STICK_MOUSE_ACTIVE.load(Ordering::Relaxed) {
        crate::mousehook::add_motion(dx, dy);
    }
}

/// `LARP_MOUSE_RAW_THREAD=0` (`off`/`false`/`no`) keeps raw input on the game
/// window's own message pump.
fn raw_thread_enabled() -> bool {
    raw_thread_wanted(std::env::var("LARP_MOUSE_RAW_THREAD").ok().as_deref())
}

fn raw_thread_wanted(value: Option<&str>) -> bool {
    !value.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
}

/// Whether the raw-input thread's `WM_INPUT` counts for the look: the mouse is
/// captured by a window that is in the foreground (`RIDEV_INPUTSINK` delivers
/// reports in the background too).
#[cfg(any(windows, test))]
fn raw_thread_counts(captured: bool, capture_hwnd: usize, foreground: usize) -> bool {
    captured && capture_hwnd != 0 && capture_hwnd == foreground
}

/// The dedicated raw-input thread's `WM_INPUT`: the same motion as the game
/// window's, while the capture is ours and in front. When the map or F10 opens
/// while captured, the captured window is woken (`WM_NULL`, at most every
/// 50 ms) so [`handle_window_message`] lets the mouse go as it did when
/// `WM_INPUT` reached the window itself.
#[cfg(windows)]
fn raw_thread_input(lparam: isize) {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    let cap = capture_hwnd();
    // SAFETY: a plain query.
    let foreground = unsafe { GetForegroundWindow() } as usize;
    if !raw_thread_counts(is_captured(), cap, foreground) {
        return;
    }
    if MAP_OPEN_HINT.load(Ordering::Relaxed) || crate::settings::is_open() || crate::modmenu::is_open() {
        let now = super::now();
        let last = RAW_THREAD_WAKE_US.load(Ordering::Relaxed);
        if now.saturating_sub(last) >= 50_000 {
            RAW_THREAD_WAKE_US.store(now, Ordering::Relaxed);
            os_post_cursor_sync(cap);
        }
        return;
    }
    if let Some((dx, dy)) = os_raw_mouse_delta(lparam) {
        add_raw_motion(dx, dy);
    }
}

#[cfg(windows)]
unsafe extern "system" fn raw_wndproc(
    hwnd: windows_sys::Win32::Foundation::HWND,
    msg: u32,
    wparam: usize,
    lparam: isize,
) -> isize {
    use windows_sys::Win32::UI::WindowsAndMessaging::{DefWindowProcW, WM_INPUT};
    if msg == WM_INPUT {
        let _ = std::panic::catch_unwind(|| raw_thread_input(lparam));
    }
    // SAFETY: DefWindowProcW on WM_INPUT lets the system free the input buffer.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// Starts (once) a dedicated `HWND_MESSAGE` thread receiving mouse `WM_INPUT`
/// via `RIDEV_INPUTSINK`, so raw reports gather in real time (1000 Hz+)
/// instead of batched behind the title's once-per-frame message pump, which
/// gave zero-motion frames followed by double steps at locked frame rates.
/// Returns whether it holds the registration; on any failure the game
/// window's own registration is used as before.
#[cfg(windows)]
fn start_raw_input_thread() -> bool {
    static STARTED: OnceLock<bool> = OnceLock::new();
    *STARTED.get_or_init(|| {
        if !raw_thread_enabled() {
            tracing::info!("mouse: dedicated raw-input thread off (LARP_MOUSE_RAW_THREAD=0); using the game window's pump");
            return false;
        }
        let (tx, rx) = std::sync::mpsc::sync_channel::<Result<(), String>>(1);
        let spawned = std::thread::Builder::new().name("larp-raw-mouse".into()).spawn(move || {
            use windows_sys::Win32::Foundation::ERROR_CLASS_ALREADY_EXISTS;
            use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
            use windows_sys::Win32::System::Threading::{
                GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
            };
            use windows_sys::Win32::UI::Input::{RAWINPUTDEVICE, RIDEV_INPUTSINK, RegisterRawInputDevices};
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                CreateWindowExW, DispatchMessageW, GetMessageW, HWND_MESSAGE, MSG, RegisterClassExW, WNDCLASSEXW,
            };
            // SAFETY: plain calls; this light I/O thread above normal keeps
            // reports flowing under heavy CPU load.
            unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL) };
            let class_name: Vec<u16> = "LarpRawMouseInput\0".encode_utf16().collect();
            // SAFETY: null asks for the executable's own module.
            let hinstance = unsafe { GetModuleHandleW(std::ptr::null()) };
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                style: 0,
                lpfnWndProc: Some(raw_wndproc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinstance,
                hIcon: std::ptr::null_mut(),
                hCursor: std::ptr::null_mut(),
                hbrBackground: std::ptr::null_mut(),
                lpszMenuName: std::ptr::null(),
                lpszClassName: class_name.as_ptr(),
                hIconSm: std::ptr::null_mut(),
            };
            // SAFETY: a filled class with a static window procedure and a NUL-terminated name.
            if unsafe { RegisterClassExW(&wc) } == 0 {
                let err = std::io::Error::last_os_error();
                if err.raw_os_error() != Some(ERROR_CLASS_ALREADY_EXISTS as i32) {
                    let _ = tx.send(Err(format!("RegisterClassExW failed: {err}")));
                    return;
                }
            }
            // SAFETY: a hidden message-only window owned by this thread.
            let hwnd = unsafe {
                CreateWindowExW(
                    0,
                    class_name.as_ptr(),
                    std::ptr::null(),
                    0,
                    0,
                    0,
                    0,
                    0,
                    HWND_MESSAGE,
                    std::ptr::null_mut(),
                    hinstance,
                    std::ptr::null(),
                )
            };
            if hwnd.is_null() {
                let err = std::io::Error::last_os_error();
                let _ = tx.send(Err(format!("CreateWindowExW(HWND_MESSAGE) failed: {err}")));
                return;
            }
            let rid = RAWINPUTDEVICE { usUsagePage: 0x01, usUsage: 0x02, dwFlags: RIDEV_INPUTSINK, hwndTarget: hwnd };
            // SAFETY: the mouse's raw input for this thread's message-only window.
            if unsafe { RegisterRawInputDevices(&rid, 1, size_of::<RAWINPUTDEVICE>() as u32) } == 0 {
                let err = std::io::Error::last_os_error();
                let _ = tx.send(Err(format!("RegisterRawInputDevices failed: {err}")));
                return;
            }
            RAW_THREAD_ACTIVE.store(true, Ordering::Release);
            let _ = tx.send(Ok(()));
            // SAFETY: a zeroed MSG for GetMessageW to fill.
            let mut msg: MSG = unsafe { std::mem::zeroed() };
            // SAFETY: the message loop of this thread's own window.
            while unsafe { GetMessageW(&mut msg, hwnd, 0, 0) } > 0 {
                // SAFETY: a message GetMessageW returned.
                unsafe { DispatchMessageW(&msg) };
            }
            RAW_THREAD_ACTIVE.store(false, Ordering::Release);
        });
        let why = match spawned {
            Ok(_) => match rx.recv_timeout(std::time::Duration::from_millis(500)) {
                Ok(Ok(())) => {
                    tracing::info!("mouse: dedicated raw-input thread active (decoupled from the game window's pump)");
                    return true;
                }
                Ok(Err(why)) => why,
                Err(_) => "timed out starting".to_owned(),
            },
            Err(e) => format!("could not spawn: {e}"),
        };
        tracing::warn!(why, "mouse: dedicated raw-input thread unavailable; using the game window's pump");
        false
    }) && RAW_THREAD_ACTIVE.load(Ordering::Acquire)
}

#[cfg(windows)]
fn os_raw_mouse_delta(lparam: isize) -> Option<(i32, i32)> {
    #[cfg(test)]
    if let Some(delta) = with_mock_os(|mock| mock.raw_mouse_delta) {
        return delta;
    }
    use windows_sys::Win32::UI::Input::{
        GetRawInputData, HRAWINPUT, RAWINPUT, RAWINPUTHEADER, RID_INPUT, RIM_TYPEMOUSE,
    };
    let mut raw = std::mem::MaybeUninit::<RAWINPUT>::zeroed();
    let mut size = size_of::<RAWINPUT>() as u32;
    let got = unsafe {
        GetRawInputData(
            lparam as HRAWINPUT,
            RID_INPUT,
            raw.as_mut_ptr().cast(),
            &mut size,
            size_of::<RAWINPUTHEADER>() as u32,
        )
    };
    if got == u32::MAX {
        return None;
    }
    let raw = unsafe { raw.assume_init() };
    if raw.header.dwType != RIM_TYPEMOUSE {
        return None;
    }
    let m = unsafe { raw.data.mouse };
    if (m.usFlags & 1) != 0 {
        return None;
    }
    Some((m.lLastX, m.lLastY))
}

#[cfg(windows)]
pub fn register_raw_mouse(hwnd: windows_sys::Win32::Foundation::HWND) {
    let _ = register_raw_mouse_if_unset(hwnd as usize);
}

#[cfg(windows)]
fn register_raw_mouse_if_unset(hwnd: usize) -> bool {
    register_raw_mouse_inner(hwnd, false)
}

#[cfg(windows)]
fn register_raw_mouse_for(hwnd: usize) -> bool {
    register_raw_mouse_inner(hwnd, true)
}

#[cfg(windows)]
fn register_raw_mouse_inner(hwnd: usize, force_retarget: bool) -> bool {
    if hwnd == 0 || !mnk_enabled() {
        return false;
    }
    let _ = load_config();
    let raw_hwnd = hwnd as windows_sys::Win32::Foundation::HWND;
    let outcome = {
        let mut guard = RAW_INPUT_HWND.lock().unwrap_or_else(|e| e.into_inner());
        let current = *guard;
        if current == hwnd {
            return true;
        }
        if !needs_raw_input_registration(current, hwnd, force_retarget) {
            return false;
        }
        if os_register_raw_mouse(raw_hwnd) {
            *guard = hwnd;
            Ok(current)
        } else {
            Err(())
        }
    };
    match outcome {
        Ok(0) => {
            tracing::info!(
                hwnd = format_args!("{raw_hwnd:p}"),
                "mouse: Raw Input registered for KB+M camera control"
            );
            true
        }
        Ok(prev) => {
            tracing::info!(
                from = format_args!("{prev:#x}"),
                to = format_args!("{raw_hwnd:p}"),
                "mouse: Raw Input retargeted to foreground window"
            );
            true
        }
        Err(()) => {
            tracing::warn!(
                hwnd = format_args!("{raw_hwnd:p}"),
                "mouse: RegisterRawInputDevices failed"
            );
            false
        }
    }
}

#[cfg(windows)]
fn clear_raw_input_hwnd(hwnd: usize) -> bool {
    if hwnd == 0 {
        return false;
    }
    let mut guard = RAW_INPUT_HWND.lock().unwrap_or_else(|e| e.into_inner());
    if *guard == hwnd {
        *guard = 0;
        true
    } else {
        false
    }
}

/// Pins the OS cursor to a 1x1 clip at the client centre while captured.
/// Full-client `ClipCursor` lets the pointer ride the edges and stalls relative
/// Raw Input deltas; centre-lock matches relative-mouse behaviour.
#[cfg(windows)]
fn clip_cursor_to_client_center(hwnd: windows_sys::Win32::Foundation::HWND) {
    use windows_sys::Win32::Foundation::{POINT, RECT};
    use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
    use windows_sys::Win32::UI::WindowsAndMessaging::{ClipCursor, GetClientRect, SetCursorPos};
    unsafe {
        let mut rc = RECT::default();
        if GetClientRect(hwnd, &mut rc) == 0 {
            return;
        }
        if rc.right <= rc.left || rc.bottom <= rc.top {
            return;
        }
        let mut center = POINT {
            x: (rc.left + rc.right) / 2,
            y: (rc.top + rc.bottom) / 2,
        };
        ClientToScreen(hwnd, &mut center);
        let _ = SetCursorPos(center.x, center.y);
        let clip = RECT {
            left: center.x,
            top: center.y,
            right: center.x + 1,
            bottom: center.y + 1,
        };
        ClipCursor(&clip);
    }
}

fn note_mouse_delta(dx: i32, dy: i32) {
    MOUSE_DX.fetch_add(dx, Ordering::Relaxed);
    MOUSE_DY.fetch_add(dy, Ordering::Relaxed);
}

pub(super) fn take_activity() -> (bool, i32, i32) {
    (
        MOUSE_CLICKED.swap(false, Ordering::AcqRel),
        MOUSE_DX.swap(0, Ordering::Relaxed),
        MOUSE_DY.swap(0, Ordering::Relaxed),
    )
}

pub(super) fn reset_activity() {
    MOUSE_CLICKED.store(false, Ordering::Release);
    MOUSE_DX.store(0, Ordering::Relaxed);
    MOUSE_DY.store(0, Ordering::Relaxed);
    LAST_CURSOR_POS.store(u64::MAX, Ordering::Relaxed);
    LAST_CURSOR_HWND.store(0, Ordering::Relaxed);
}

#[cfg(windows)]
fn observe_window_mouse_activity(target: usize, message: u32, wparam: usize, lparam: isize) {
    use windows_sys::Win32::UI::WindowsAndMessaging as wm;
    match message {
        wm::WM_LBUTTONDOWN | wm::WM_RBUTTONDOWN | wm::WM_MBUTTONDOWN | wm::WM_XBUTTONDOWN => {
            MOUSE_CLICKED.store(true, Ordering::Release);
        }
        wm::WM_MOUSEWHEEL if ((wparam >> 16) as u16) as i16 != 0 => {
            MOUSE_CLICKED.store(true, Ordering::Release);
        }
        wm::WM_MOUSEMOVE if !CAPTURED.load(Ordering::Relaxed) => {
            let (x, y) = ((lparam as i16) as i32, ((lparam >> 16) as i16) as i32);
            let prev = LAST_CURSOR_POS.swap(
                ((x as u32 as u64) << 32) | (y as u32 as u64),
                Ordering::Relaxed,
            );
            if LAST_CURSOR_HWND.swap(target, Ordering::Relaxed) == target && prev != u64::MAX {
                note_mouse_delta(
                    x.saturating_sub((prev >> 32) as u32 as i32),
                    y.saturating_sub(prev as u32 as i32),
                );
            }
        }
        _ => {}
    }
}

/// Acquires, transfers, or releases relative mouse capture for `hwnd`.
///
/// Returns `true` when `capture` is `true` and `hwnd` holds active mouse capture
/// (with Raw Input registered to `hwnd`), or `false` when releasing capture
/// (`capture == false`) or when capture acquisition fails (`hwnd` is null,
/// KB+M is disabled, or `RegisterRawInputDevices` fails — leaving any existing
/// capture owner undisturbed).
#[cfg(windows)]
pub fn set_capture(hwnd: windows_sys::Win32::Foundation::HWND, capture: bool) -> bool {
    let target = hwnd as usize;
    if capture {
        if target == 0 {
            return false;
        }
        let _state_guard = CAPTURE_STATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        if !register_raw_mouse_for(target) {
            return false;
        }
        let hidden_here = thread_hidden_by_hwnd();
        let prev_hwnd = CAPTURE_HWND.swap(target, Ordering::AcqRel);
        let prev = CAPTURED.swap(true, Ordering::AcqRel);
        KEY_RELEASED.store(false, Ordering::Relaxed);
        if !prev {
            os_clip_center(hwnd);
            hide_cursor_on_this_thread(target);
            if prev_hwnd != 0 && prev_hwnd != target && hidden_here != prev_hwnd {
                os_post_cursor_sync(prev_hwnd);
            }
            tracing::debug!(
                hwnd = format_args!("{hwnd:p}"),
                "mouse: captured for camera look (centre-locked)"
            );
        } else if prev_hwnd != target {
            os_clip_center(hwnd);
            // Win32 ShowCursor maintains a per-thread display count: hide once on
            // this thread (or hand off ownership on the same thread without a second
            // hide) and post WM_NULL to prev_hwnd when it ran on another thread.
            hide_cursor_on_this_thread(target);
            if prev_hwnd != 0 && hidden_here != prev_hwnd {
                os_post_cursor_sync(prev_hwnd);
            }
            tracing::debug!(
                from = format_args!("{prev_hwnd:#x}"),
                to = format_args!("{hwnd:p}"),
                "mouse: capture transferred to foreground window"
            );
        } else {
            hide_cursor_on_this_thread(target);
        }
        true
    } else {
        let _state_guard = CAPTURE_STATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let current_hwnd = CAPTURE_HWND.load(Ordering::Acquire);
        if target != 0 && current_hwnd != 0 && current_hwnd != target {
            drop(_state_guard);
            reconcile_thread_cursor();
            return false;
        }
        let hidden_here = thread_hidden_by_hwnd();
        let prev_hwnd = CAPTURE_HWND.swap(0, Ordering::AcqRel);
        let prev = CAPTURED.swap(false, Ordering::AcqRel);
        if prev {
            os_unclip();
            if hidden_here != 0 {
                show_cursor_on_this_thread();
            }
            if prev_hwnd != 0 && hidden_here != prev_hwnd {
                os_post_cursor_sync(prev_hwnd);
            }
            MOUSE_BUTTONS.store(0, Ordering::Relaxed);
            RIGHT_STICK_MOUSE_ACTIVE.store(false, Ordering::Relaxed);
            LAST_CURSOR_POS.store(u64::MAX, Ordering::Relaxed);
            LAST_CURSOR_HWND.store(0, Ordering::Relaxed);
            discard_motion();
            tracing::debug!("mouse: released");
        } else if hidden_here != 0 {
            show_cursor_on_this_thread();
        }
        false
    }
}

/// Lets go of the mouse as the window loses the focus, and remembers that it
/// had it, itself or behind a menu or the map.
#[cfg(windows)]
fn release_on_focus_loss(hwnd: windows_sys::Win32::Foundation::HWND) {
    let had_it = owns_capture(hwnd as usize)
        || MAP_RELEASED.load(Ordering::Relaxed)
        || MENU_CAPTURE.load(Ordering::Relaxed) != MENU_CAP_IDLE;
    if had_it && !KEY_RELEASED.load(Ordering::Relaxed) {
        FOCUS_RELEASED.store(true, Ordering::Relaxed);
    }
    MAP_RELEASED.store(false, Ordering::Relaxed);
    MENU_CAPTURE.store(MENU_CAP_IDLE, Ordering::Relaxed);
    crate::mapmouse::on_focus_lost();
    reset_activity();
    set_capture(hwnd, false);
}

#[cfg(windows)]
fn is_settings_hotkey_message(message: u32, vk: u8, menu_vks: &[u8]) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging as wm;
    matches!(message, wm::WM_KEYDOWN | wm::WM_SYSKEYDOWN) && menu_vks.iter().any(|&bound| vk_matches(bound, vk))
}

/// The key of a key message, named as the binds name it ([`effective_vk`]);
/// 0 when it has none.
#[cfg(windows)]
fn message_vk(wparam: usize, lparam: isize) -> u8 {
    let key = KeyState {
        virtual_key: u8::try_from(wparam).unwrap_or(0),
        scan_code: (lparam as u32 >> 16) & 0xFF,
        ..KeyState::default()
    };
    effective_vk(&key, KeyboardLayout::from_u8(KEYBOARD_LAYOUT.load(Ordering::Relaxed)))
}

#[cfg(windows)]
pub fn handle_window_message(
    hwnd: windows_sys::Win32::Foundation::HWND,
    message: u32,
    wparam: usize,
    lparam: isize,
) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging as wm;

    reconcile_thread_cursor();

    let target = hwnd as usize;
    let cleared_raw_target = if matches!(message, wm::WM_DESTROY | wm::WM_NCDESTROY) {
        clear_raw_input_hwnd(target)
    } else {
        false
    };
    if crate::settings::is_open() && !REBIND_CAPTURING.load(Ordering::Relaxed) {
        if message == wm::WM_MOUSEWHEEL {
            MENU_WHEEL.fetch_add(i32::from((wparam >> 16) as u16 as i16), Ordering::Relaxed);
            return true;
        }
        if crate::settings::on_pointer(hwnd, message, wparam, lparam) {
            return true;
        }
    }
    if !mnk_enabled() {
        show_play_prompts();
        if owns_capture(target) {
            MAP_RELEASED.store(false, Ordering::Relaxed);
            MENU_CAPTURE.store(MENU_CAP_IDLE, Ordering::Relaxed);
            set_capture(hwnd, false);
        }
        return false;
    }
    if target != 0
        && !matches!(message, wm::WM_INPUT | wm::WM_DESTROY | wm::WM_NCDESTROY)
        && raw_input_hwnd() == 0
    {
        let _ = register_raw_mouse_if_unset(target);
    }
    observe_window_mouse_activity(target, message, wparam, lparam);

    // The world map (`crate::mapmouse`, supported build): while it is open the
    // mouse is let go and its messages drive the map; the capture comes back
    // with the first mouse move after the map closes.
    // Fast path for high-rate captured `WM_INPUT` packets: skip `mapmouse::is_map_active()`
    // when the 8 ms poll recently confirmed the map is closed.
    let hint_fresh = {
        let last = LAST_MAP_POLL_US.load(Ordering::Acquire);
        last != 0 && super::now().saturating_sub(last) <= MAP_HINT_MAX_AGE_US
    };
    let on_map = if message == wm::WM_INPUT
        && owns_capture(target)
        && !MAP_RELEASED.load(Ordering::Relaxed)
        && hint_fresh
        && !MAP_OPEN_HINT.load(Ordering::Relaxed)
    {
        false
    } else {
        crate::mapmouse::is_map_active()
    };
    let menu_open = crate::settings::is_open() || crate::modmenu::is_open();
    if menu_open {
        if owns_capture(target) {
            set_capture(hwnd, false);
            MENU_CAPTURE.store(MENU_CAP_OPEN, Ordering::Relaxed);
        } else if MENU_CAPTURE.load(Ordering::Relaxed) == MENU_CAP_F10_PENDING
            && owns_window_focus(capture_hwnd(), raw_input_hwnd(), target)
        {
            MENU_CAPTURE.store(MENU_CAP_OPEN, Ordering::Relaxed);
        }
    }
    if on_map {
        if owns_capture(target) {
            set_capture(hwnd, false);
            MAP_RELEASED.store(true, Ordering::Relaxed);
        }
        if !menu_open
            && !REBIND_CAPTURING.load(Ordering::Relaxed)
            && matches!(
                message,
                wm::WM_MOUSEMOVE
                    | wm::WM_LBUTTONDOWN
                    | wm::WM_LBUTTONUP
                    | wm::WM_RBUTTONDOWN
                    | wm::WM_RBUTTONUP
                    | wm::WM_MBUTTONDOWN
                    | wm::WM_MBUTTONUP
                    | wm::WM_XBUTTONDOWN
                    | wm::WM_XBUTTONUP
                    | wm::WM_MOUSEWHEEL
            )
            && owns_window_focus(capture_hwnd(), raw_input_hwnd(), target)
        {
            let release = matches!(message, wm::WM_LBUTTONUP | wm::WM_RBUTTONUP | wm::WM_MBUTTONUP | wm::WM_XBUTTONUP);
            if release && let Some((_, vk)) = crate::mapmouse::button_of(message, wparam) {
                let bit = MOUSE_VK_BITS.iter().find(|&&(v, _)| v == vk).map_or(0, |&(_, bit)| bit);
                MOUSE_BUTTONS.fetch_and(!bit, Ordering::Relaxed);
            }
            crate::mapmouse::on_message(hwnd, message, wparam, lparam);
            return false;
        }
        if !menu_open
            && message == wm::WM_SETCURSOR
            && (lparam as u16) == wm::HTCLIENT as u16
            && crate::mapmouse::pointer_on_map(hwnd)
            && owns_window_focus(capture_hwnd(), raw_input_hwnd(), target)
        {
            unsafe { wm::SetCursor(std::ptr::null_mut()) };
            return true;
        }
    } else if (MAP_RELEASED.load(Ordering::Relaxed)
        || MENU_CAPTURE.load(Ordering::Relaxed) == MENU_CAP_OPEN)
        && matches!(
            message,
            wm::WM_MOUSEMOVE
                | wm::WM_INPUT
                | wm::WM_RBUTTONDOWN
                | wm::WM_MBUTTONDOWN
                | wm::WM_XBUTTONDOWN
                | wm::WM_MOUSEWHEEL
        )
        && !menu_open
        && owns_window_focus(capture_hwnd(), raw_input_hwnd(), target)
        && set_capture(hwnd, true)
    {
        MAP_RELEASED.store(false, Ordering::Relaxed);
        MENU_CAPTURE.store(MENU_CAP_IDLE, Ordering::Relaxed);
    }

    let mouse_is_ours = owns_capture(target);
    match message {
        wm::WM_SIZE | wm::WM_MOVE => {
            if owns_capture(target) {
                os_clip_center(hwnd);
            }
            false
        }
        wm::WM_SETFOCUS => {
            if target != 0 {
                let _ = register_raw_mouse_for(target);
            }
            if owns_capture(target) {
                os_clip_center(hwnd);
            }
            false
        }
        wm::WM_KILLFOCUS => {
            if owns_window_focus(capture_hwnd(), raw_input_hwnd(), target) {
                release_on_focus_loss(hwnd);
            }
            false
        }
        wm::WM_ACTIVATE => {
            if (wparam & 0xFFFF) == 0 {
                if owns_window_focus(capture_hwnd(), raw_input_hwnd(), target) {
                    release_on_focus_loss(hwnd);
                }
            } else {
                if target != 0 {
                    let _ = register_raw_mouse_for(target);
                }
                // Back by Alt+Tab or the taskbar the mouse is the game's at
                // once, unless a menu or the map has the pointer until it
                // closes. A click in the window captures by itself, and one
                // on its frame does not.
                if FOCUS_RELEASED.swap(false, Ordering::Relaxed) {
                    let clicked = (wparam & 0xFFFF) == wm::WA_CLICKACTIVE as usize;
                    // A controller in use keeps the mouse free, as it does for a click.
                    if menu_open || on_map || !clicked && super::maps_keys() && !set_capture(hwnd, true) {
                        MENU_CAPTURE.store(MENU_CAP_OPEN, Ordering::Relaxed);
                    }
                }
                if owns_capture(target) {
                    os_clip_center(hwnd);
                }
            }
            false
        }
        wm::WM_DESTROY | wm::WM_NCDESTROY => {
            let cap = capture_hwnd();
            let owns_focus = if cap != 0 {
                cap == target
            } else {
                cleared_raw_target || owns_window_focus(0, raw_input_hwnd(), target)
            };
            if target != 0 && owns_focus {
                MAP_RELEASED.store(false, Ordering::Relaxed);
                MENU_CAPTURE.store(MENU_CAP_IDLE, Ordering::Relaxed);
                crate::mapmouse::on_focus_lost();
                reset_activity();
                set_capture(hwnd, false);
            }
            false
        }
        wm::WM_LBUTTONDOWN => {
            if REBIND_CAPTURING.load(Ordering::Relaxed) {
                REBIND_MOUSE_VK.store(0x01, Ordering::Relaxed);
                return true;
            }
            if menu_open {
                return false;
            }
            if !mouse_is_ours {
                if super::maps_keys() && set_capture(hwnd, true) {
                    MENU_CAPTURE.store(MENU_CAP_IDLE, Ordering::Relaxed);
                    return true;
                }
                return false;
            }
            MOUSE_BUTTONS.fetch_or(MB_LEFT, Ordering::Relaxed);
            false
        }
        wm::WM_LBUTTONUP => {
            if !is_captured() || owns_capture(target) {
                MOUSE_BUTTONS.fetch_and(!MB_LEFT, Ordering::Relaxed);
            }
            false
        }
        wm::WM_RBUTTONDOWN => {
            if REBIND_CAPTURING.load(Ordering::Relaxed) {
                REBIND_MOUSE_VK.store(0x02, Ordering::Relaxed);
                return true;
            }
            if mouse_is_ours {
                MOUSE_BUTTONS.fetch_or(MB_RIGHT, Ordering::Relaxed);
            }
            false
        }
        wm::WM_RBUTTONUP => {
            if !is_captured() || owns_capture(target) {
                MOUSE_BUTTONS.fetch_and(!MB_RIGHT, Ordering::Relaxed);
            }
            false
        }
        wm::WM_MBUTTONDOWN => {
            if REBIND_CAPTURING.load(Ordering::Relaxed) {
                REBIND_MOUSE_VK.store(0x04, Ordering::Relaxed);
                return true;
            }
            if mouse_is_ours {
                MOUSE_BUTTONS.fetch_or(MB_MIDDLE, Ordering::Relaxed);
            }
            false
        }
        wm::WM_MBUTTONUP => {
            if !is_captured() || owns_capture(target) {
                MOUSE_BUTTONS.fetch_and(!MB_MIDDLE, Ordering::Relaxed);
            }
            false
        }
        wm::WM_XBUTTONDOWN => {
            let hi = (wparam >> 16) as u16;
            if REBIND_CAPTURING.load(Ordering::Relaxed) {
                if hi == 1 {
                    REBIND_MOUSE_VK.store(0x05, Ordering::Relaxed);
                    return true;
                } else if hi == 2 {
                    REBIND_MOUSE_VK.store(0x06, Ordering::Relaxed);
                    return true;
                }
            }
            if mouse_is_ours {
                if hi == 1 {
                    MOUSE_BUTTONS.fetch_or(MB_X1, Ordering::Relaxed);
                } else if hi == 2 {
                    MOUSE_BUTTONS.fetch_or(MB_X2, Ordering::Relaxed);
                }
            }
            false
        }
        wm::WM_XBUTTONUP => {
            let hi = (wparam >> 16) as u16;
            if !is_captured() || owns_capture(target) {
                if hi == 1 {
                    MOUSE_BUTTONS.fetch_and(!MB_X1, Ordering::Relaxed);
                } else if hi == 2 {
                    MOUSE_BUTTONS.fetch_and(!MB_X2, Ordering::Relaxed);
                }
            }
            false
        }
        wm::WM_MOUSEWHEEL => {
            let delta = ((wparam >> 16) as u16) as i16;
            if REBIND_CAPTURING.load(Ordering::Relaxed) && delta != 0 {
                let vk = if delta > 0 { VK_WHEEL_UP } else { VK_WHEEL_DOWN };
                REBIND_MOUSE_VK.store(vk, Ordering::Relaxed);
                return true;
            }
            if mouse_is_ours {
                let signed = if WHEEL_INVERT.load(Ordering::Relaxed) {
                    -i32::from(delta)
                } else {
                    i32::from(delta)
                };
                WHEEL_ACCUM.fetch_add(signed, Ordering::Relaxed);
            }
            false
        }
        wm::WM_KEYDOWN | wm::WM_SYSKEYDOWN => {
            // The settings menu key (F1 / F10 by default) opens the menu and releases mouse capture cleanly
            // (re-capturing on close). The other hotkeys act on their first press.
            let is_repeat = (lparam & (1 << 30)) != 0;
            let hotkeys = hotkeys();
            let vk = message_vk(wparam, lparam);
            let pressed = |vks: &[u8]| vks.iter().any(|&bound| vk_matches(bound, vk));
            if is_settings_hotkey_message(message, vk, &hotkeys.settings_menu) {
                if owns_capture(target) && !menu_open {
                    set_capture(hwnd, false);
                    MENU_CAPTURE.store(MENU_CAP_F10_PENDING, Ordering::Relaxed);
                }
            } else if !is_repeat
                && !menu_open
                && !REBIND_CAPTURING.load(Ordering::Relaxed)
                && !pressed(&hotkeys.perf_overlay)
            {
                if pressed(&hotkeys.on_foot_mode) {
                    let next = !FORCE_ON_FOOT_MODE.fetch_xor(true, Ordering::SeqCst);
                    tracing::info!(active = next, "mouse: force on-foot mode toggled");
                    return true;
                } else if pressed(&hotkeys.release_mouse) {
                    if is_captured() {
                        if owns_capture(target) {
                            MENU_CAPTURE.store(MENU_CAP_IDLE, Ordering::Relaxed);
                            set_capture(hwnd, false);
                            KEY_RELEASED.store(true, Ordering::Relaxed);
                            return true;
                        }
                    } else if set_capture(hwnd, true) {
                        MENU_CAPTURE.store(MENU_CAP_IDLE, Ordering::Relaxed);
                        return true;
                    }
                } else if pressed(&hotkeys.auto_center)
                    && crate::vehicle::auto_center_hook_active()
                {
                    let next = crate::vehicle::cycle_auto_center();
                    let _ = set_vehicle_auto_center_mode(next);
                    return true;
                } else if owns_capture(target) {
                    if pressed(&hotkeys.sensitivity_down) {
                        let next = adjust_sensitivity(1.0 / 1.15);
                        tracing::info!(sensitivity = next, "mouse sensitivity decreased");
                        return true;
                    } else if pressed(&hotkeys.sensitivity_up) {
                        let next = adjust_sensitivity(1.15);
                        tracing::info!(sensitivity = next, "mouse sensitivity increased");
                        return true;
                    }
                }
            }
            false
        }
        wm::WM_INPUT => {
            if !owns_capture(target) {
                return false;
            }
            if let Some((dx, dy)) = os_raw_mouse_delta(lparam) {
                add_raw_motion(dx, dy);
            }
            false
        }
        _ => false,
    }
}

struct LookFilter {
    vx: f32,
    vy: f32,
    last: Option<Instant>,
    last_motion: Option<Instant>,
}

static LOOK_FILTER: Mutex<LookFilter> = Mutex::new(LookFilter {
    vx: 0.0,
    vy: 0.0,
    last: None,
    last_motion: None,
});

/// Converts raw mouse counts into a responsive right-stick vector using an
/// exponential velocity-filtered radial deadzone-clear curve (`0.24 + 0.76 * len.min(1.0)`).
/// Clearing the game's ~0.24 right-stick deadzone radially preserves exact aim
/// direction while keeping slow and fast mouse sweeps responsive.
fn smooth_mouse_stick(dx: f32, dy: f32, sens: f32, invert_y: bool) -> (f32, f32) {
    let now = Instant::now();
    let (vx, vy) = {
        let mut f = LOOK_FILTER.lock().unwrap_or_else(|e| e.into_inner());
        let dt = f
            .last
            .replace(now)
            .map(|t| now.duration_since(t).as_secs_f32())
            .unwrap_or(0.004)
            .clamp(0.001, 0.05);
        if dx != 0.0 || dy != 0.0 {
            f.last_motion = Some(now);
        }
        // Smooth exponential velocity decay (~20 ms tau) without an abrupt
        // 40 ms hard-zero cutoff so slow/careful analog stick turning
        // (e.g. safe dial minigames) decays cleanly instead of snapping.
        let weight = 1.0 - (-dt / 0.020).exp();
        // Scale so `sensitivity = 1.0` maps ~800 counts/sec to full stick deflection
        // (responsive PC-like feel; scales linearly with `sensitivity` in controls.ini).
        let scale = sens * 0.00125 / dt;
        let y_sign = if invert_y { 1.0 } else { -1.0 };
        let target_x = dx * scale;
        let target_y = dy * y_sign * scale;
        f.vx += weight * (target_x - f.vx);
        f.vy += weight * (target_y - f.vy);
        if dx == 0.0
            && dy == 0.0
            && f.last_motion
                .is_none_or(|t| now.duration_since(t).as_millis() >= 180)
            && f.vx.hypot(f.vy) < 0.015
        {
            f.vx = 0.0;
            f.vy = 0.0;
            return (0.0, 0.0);
        }
        (f.vx, f.vy)
    };

    let length = vx.hypot(vy);
    if length <= 0.001 {
        return (0.0, 0.0);
    }
    // Radial deadzone clear (0.24 floor, linear to 1.0) preserving exact angle
    // and clamping radially onto the unit circle (`hypot <= 1.0`).
    let mag = (0.24 + 0.76 * length.min(1.0)).min(1.0);
    let gain = mag / length;
    (vx * gain, vy * gain)
}

fn bound_vk_held(keys: &[KeyState], mb: u32, vk: u8) -> bool {
    match vk {
        0x01 => mb & MB_LEFT != 0,
        0x02 => mb & MB_RIGHT != 0,
        0x04 => mb & MB_MIDDLE != 0,
        0x05 => mb & MB_X1 != 0,
        0x06 => mb & MB_X2 != 0,
        VK_WHEEL_UP => mb & MB_WHEEL_UP != 0,
        VK_WHEEL_DOWN => mb & MB_WHEEL_DOWN != 0,
        _ => key_held(keys, vk),
    }
}

pub(crate) fn is_mouse_vk(vk: u8) -> bool {
    matches!(vk, 0x01 | 0x02 | 0x04 | 0x05 | 0x06 | VK_WHEEL_UP | VK_WHEEL_DOWN)
}

#[derive(Debug, Default)]
struct WheelPulser {
    remainder: i32,
    pending: i32,
    active_dir: i8,
    held_until: Option<Instant>,
    gap_until: Option<Instant>,
}

const WHEEL_NOTCH_DELTA: i32 = 120;
const WHEEL_PULSE_HOLD_MS: u64 = 32;
const WHEEL_PULSE_GAP_MS: u64 = 48;
const WHEEL_MAX_QUEUED: i32 = 8;

impl WheelPulser {
    const fn new() -> Self {
        Self {
            remainder: 0,
            pending: 0,
            active_dir: 0,
            held_until: None,
            gap_until: None,
        }
    }

    fn reset(&mut self) {
        self.remainder = 0;
        self.pending = 0;
        self.active_dir = 0;
        self.held_until = None;
        self.gap_until = None;
    }

    fn push_delta(&mut self, delta: i32) {
        if delta == 0 {
            return;
        }
        // A turn the other way drops what the old direction still had,
        // queued notches and the part of a notch alike (smooth wheels).
        if (delta > 0 && (self.pending < 0 || self.remainder < 0))
            || (delta < 0 && (self.pending > 0 || self.remainder > 0))
        {
            self.pending = 0;
            self.remainder = 0;
        }
        self.remainder = self.remainder.saturating_add(delta);
        let notches = self.remainder / WHEEL_NOTCH_DELTA;
        if notches != 0 {
            self.remainder -= notches * WHEEL_NOTCH_DELTA;
            self.pending = (self.pending + notches).clamp(-WHEEL_MAX_QUEUED, WHEEL_MAX_QUEUED);
        }
    }

    fn step(&mut self, now: Instant) -> (u32, i32) {
        if let Some(held) = self.held_until {
            if now < held {
                let bit = if self.active_dir > 0 { MB_WHEEL_UP } else { MB_WHEEL_DOWN };
                return (bit, 0);
            }
            self.held_until = None;
            // The poll that ends a notch reports it released even when a hitch
            // has also run out the gap, so each notch is its own press.
            return (0, 0);
        }
        if let Some(gap) = self.gap_until {
            if now < gap {
                return (0, 0);
            }
            self.gap_until = None;
            self.active_dir = 0;
        }
        if self.pending != 0 {
            let dir: i8 = if self.pending > 0 { 1 } else { -1 };
            self.pending -= i32::from(dir);
            self.active_dir = dir;
            self.held_until = Some(now + std::time::Duration::from_millis(WHEEL_PULSE_HOLD_MS));
            self.gap_until = Some(now + std::time::Duration::from_millis(WHEEL_PULSE_GAP_MS));
            let bit = if dir > 0 { MB_WHEEL_UP } else { MB_WHEEL_DOWN };
            return (bit, i32::from(dir));
        }
        (0, 0)
    }
}

static WHEEL_PULSER: Mutex<WheelPulser> = Mutex::new(WheelPulser::new());

/// A slot hotkey on the fists' sector puts the weapon away with a tap of LB
/// this long (shorter than the hold that opens the wheel).
const HOLSTER_TAP_MS: u64 = 80;

const EQUIP_ANSWER_MS: u64 = 600;
const HAND_SETTLE_MS: u64 = 1_000;

#[derive(Clone, Copy, Debug)]
struct SlotCycle {
    sector: u8,
    first: Option<u32>,
    target: Option<u32>,
    before: Option<(u8, u32)>,
    advanced: bool,
    refused: bool,
    at: Instant,
}
const LIST_PUSH_MS: u64 = 80;
const LIST_REST_MS: u64 = 60;
const LIST_QUEUED: i8 = 3;
const WEAPON_UNARMED: u32 = 0xa271_9263;
const UNARMED_SECTOR: u8 = 2;
const WHEEL_MOUSE_POINT: f32 = 0.6;

/// The mouse wheel in a list moved by a stick, which scrolls on for as long
/// as the stick is held: each notch is one push.
#[derive(Debug, Default)]
struct ListScroll {
    /// The notches yet to scroll: negative up, positive down.
    queue: i8,
    /// The push the stick gets now, and when it ends.
    pushing: Option<(f32, Instant)>,
    /// No new push before then.
    rest: Option<Instant>,
}

impl ListScroll {
    const fn new() -> Self {
        Self { queue: 0, pushing: None, rest: None }
    }

    /// The stick's Y now, with `notches` more to scroll (negative up).
    fn push(&mut self, notches: i8, now: Instant) -> f32 {
        if notches != 0 && notches.signum() != self.queue.signum() {
            self.queue = 0;
        }
        self.queue = (self.queue + notches).clamp(-LIST_QUEUED, LIST_QUEUED);
        if let Some((y, until)) = self.pushing {
            if now < until {
                return y;
            }
            self.pushing = None;
            self.rest = Some(now + std::time::Duration::from_millis(LIST_REST_MS));
        }
        if self.queue == 0 || self.rest.is_some_and(|until| now < until) {
            return 0.0;
        }
        let y = -f32::from(self.queue.signum());
        self.queue -= self.queue.signum();
        self.pushing = Some((y, now + std::time::Duration::from_millis(LIST_PUSH_MS)));
        y
    }
}

/// The button each [`PromptKey`] presses for the prompts on screen, if any.
///
/// A click is A where A is prompted, else RB, and the back key is B where A
/// is offered too. With a trigger prompted the mouse buttons are the triggers
/// (lifting weights holds both while A is pressed), except that LT without RT
/// is someone to focus on: `aiming`, the focus keys press the options. LT and
/// RB with B and no more is a drink in the hand, and the click is RB. On the
/// phone its select key is A; only a screen that prompts one shoulder button
/// and no A (a camera app) has it press that. A thing looked at in the hands,
/// and lying in bed, go by the menus' keys. A drawn weapon
/// (not `unarmed`) keeps every key but the left and right choice, those of
/// swimming, which shows X to come up and RB to dive, and that of a catch held
/// up for a photo, with the rod still out, which shows A and View.
fn prompted_buttons(
    shown: &[&[larp_core::pad::PadControl]],
    phone: bool,
    aiming: bool,
    unarmed: bool,
) -> [Option<u32>; PROMPT_KEYS] {
    prompted_buttons_for_scheme(shown, phone, aiming, unarmed, active_on_foot_scheme())
}

fn prompted_buttons_for_scheme(
    shown: &[&[larp_core::pad::PadControl]],
    phone: bool,
    aiming: bool,
    unarmed: bool,
    scheme: crate::vehicle::ControlScheme,
) -> [Option<u32>; PROMPT_KEYS] {
    use larp_core::pad::PadControl;
    let prompts = |c: PadControl| shown.contains(&[c].as_slice());
    let (a, b) = (prompts(PadControl::A), prompts(PadControl::B));
    let (lb, rb) = (prompts(PadControl::LeftShoulder), prompts(PadControl::RightShoulder));
    let (lt, rt) = (prompts(PadControl::LeftTrigger), prompts(PadControl::RightTrigger));
    let classic = scheme == crate::vehicle::ControlScheme::Classic;
    let left_handed = scheme == crate::vehicle::ControlScheme::LeftHanded;
    let (aim_trig, shoot_trig) = if left_handed { (rt, lt) } else { (lt, rt) };
    let mut out = [None; PROMPT_KEYS];
    let mut set = |key: PromptKey, wanted: bool, bit: u32| {
        if wanted && out[key as usize].is_none() {
            out[key as usize] = Some(bit);
        }
    };
    let shows = |c: PadControl| shown.iter().any(|icon| icon.contains(&c));
    if phone {
        set(PromptKey::PhoneSelect, unarmed && !lt && !rt && !a && lb && !rb, LEFT_SHOULDER);
        set(PromptKey::PhoneSelect, unarmed && !lt && !rt && !a && rb && !lb, RIGHT_SHOULDER);
        if !lb && !rb {
            set(PromptKey::Left, shows(PadControl::Left), LEFT);
            set(PromptKey::Right, shows(PadControl::Right), RIGHT);
        }
        return out;
    }
    set(PromptKey::CatchPhoto, shown.len() == 2 && a && prompts(PadControl::View), A);
    set(PromptKey::Interact, interacts_by_lb(shown), LEFT_SHOULDER);
    if unarmed && holds_thing(shown) {
        set(PromptKey::UiSelect, !rb, LEFT_SHOULDER);
        set(PromptKey::UiSelect, !lb, RIGHT_SHOULDER);
        set(PromptKey::UiBack, true, B);
        set(PromptKey::UiPrev, lb, LEFT_SHOULDER);
        set(PromptKey::UiNext, rb, RIGHT_SHOULDER);
        return out;
    }
    set(PromptKey::UiBack, unarmed && b && offers_phone(shown), B);
    set(PromptKey::Left, shows(PadControl::Left), LEFT);
    set(PromptKey::Right, shows(PadControl::Right), RIGHT);
    let swim_up_bit = if prompts(PadControl::X) {
        Some(X)
    } else if !classic && a {
        Some(A)
    } else {
        None
    };
    let swimming = swim_up_bit.is_some() && rb && !lb && !b && !aim_trig;
    let diving = unarmed && shown.len() == 1 && rb;
    set(PromptKey::SwimUp, swimming, swim_up_bit.unwrap_or(X));
    set(PromptKey::SwimDown, swimming || diving, RIGHT_SHOULDER);
    let drinking = b && rb && aim_trig && !shoot_trig && !lb && !a && !prompts(PadControl::X) && !prompts(PadControl::Y);
    if unarmed && (drinking || !aim_trig && !shoot_trig) {
        let back = a && b;
        set(PromptKey::Back, back, B);
        set(PromptKey::Click, a && (back || !aiming) && !swimming, A);
        set(PromptKey::Click, rb && (drinking || !aiming) && !swimming && !diving, RIGHT_SHOULDER);
    } else if unarmed && aiming && aim_trig && !shoot_trig {
        let options = if classic {
            [
                (PadControl::X, X, None),
                (PadControl::A, A, Some(PromptKey::FocusA)),
                (PadControl::Y, Y, Some(PromptKey::FocusY)),
                (PadControl::B, B, Some(PromptKey::FocusB)),
            ]
        } else {
            [
                (PadControl::A, A, None),
                (PadControl::B, B, Some(PromptKey::FocusA)),
                (PadControl::Y, Y, Some(PromptKey::FocusY)),
                (PadControl::X, X, Some(PromptKey::FocusB)),
            ]
        };
        for (control, bit, key) in options {
            set(PromptKey::FocusMain, prompts(control), bit);
            if let Some(key) = key {
                set(key, prompts(control) && !(shows(PadControl::Right) && key == PromptKey::FocusA), bit);
            }
        }
    }
    out
}

/// The buttons of the options shown while D-pad Down is held (markers among
/// them), on foot and in a vehicle: they prompt X, both shoulder buttons and
/// Menu, and some B, which nothing else does. `None` while they are not on
/// screen.
fn quick_buttons(shown: &[&[larp_core::pad::PadControl]]) -> Option<[Option<u32>; PROMPT_KEYS]> {
    use larp_core::pad::PadControl as C;
    let prompts = |c: C| shown.contains(&[c].as_slice());
    if ![C::X, C::LeftShoulder, C::RightShoulder, C::Menu].into_iter().all(prompts) || prompts(C::A) {
        return None;
    }
    let mut out = [None; PROMPT_KEYS];
    out[PromptKey::QuickPrev as usize] = Some(LEFT_SHOULDER);
    out[PromptKey::QuickNext as usize] = Some(RIGHT_SHOULDER);
    out[PromptKey::QuickX as usize] = Some(X);
    out[PromptKey::QuickMenu as usize] = Some(MENU);
    out[PromptKey::QuickB as usize] = prompts(C::B).then_some(B);
    Some(out)
}

/// [`quick_buttons`] or [`prompted_buttons`], where the prompts are for either.
fn prompted_here(
    shown: &[&[larp_core::pad::PadControl]],
    context: MenuContext,
    ui: crate::mousehook::UiState,
    on_foot: bool,
    aiming: bool,
    unarmed: bool,
) -> [Option<u32>; PROMPT_KEYS] {
    if ui.radial_wheel {
        return [None; PROMPT_KEYS];
    }
    let quick = quick_buttons(shown).filter(|_| context == MenuContext::None);
    let prompts = (on_foot || ui.phone) && !ui.menu && context != MenuContext::Arcade;
    quick.or_else(|| prompts.then(|| prompted_buttons(shown, ui.phone, aiming, unarmed))).unwrap_or([None; PROMPT_KEYS])
}

fn apply_diegetic_minigame_prompts(
    prompted: &mut [Option<u32>; PROMPT_KEYS],
    shown: &[&[larp_core::pad::PadControl]],
    minigame_active: bool,
) {
    use larp_core::pad::PadControl as C;
    if !minigame_active {
        return;
    }
    let has_trigger = shown
        .iter()
        .any(|icon| icon.contains(&C::LeftTrigger) || icon.contains(&C::RightTrigger));
    if has_trigger {
        return;
    }
    prompted[PromptKey::Click as usize].get_or_insert(A);
    prompted[PromptKey::Back as usize].get_or_insert(B);
    prompted[PromptKey::UiSelect as usize].get_or_insert(A);
    prompted[PromptKey::UiBack as usize].get_or_insert(B);
}

/// Where the title's components do not say what is up, its prompts do.
fn correct_by_prompts(ui: &mut crate::mousehook::UiState, shown: &[&[larp_core::pad::PadControl]]) {
    ui.phone &= ui.phone_screens.is_some_and(|n| n > 0) || !offers_phone(shown);
    ui.menu |= !ui.phone && !ui.radial_wheel && menu_prompted(shown);
}

/// Whether the prompts are those of a screen that works as a menu though the
/// title shows no menu component for it (the stash at a safe house): it
/// offers A, B and both shoulder buttons, and no trigger.
fn menu_prompted(shown: &[&[larp_core::pad::PadControl]]) -> bool {
    use larp_core::pad::PadControl as C;
    let prompts = |c: C| shown.contains(&[c].as_slice());
    let has_nav = shown.contains(&[C::Left, C::Right].as_slice())
        || shown.contains(&[C::Up, C::Down].as_slice());
    has_nav
        && [C::A, C::B, C::LeftShoulder, C::RightShoulder].into_iter().all(prompts)
        && !prompts(C::Y)
        && ![C::LeftTrigger, C::RightTrigger].into_iter().any(prompts)
}

fn partner_menu_prompted(shown: &[&[larp_core::pad::PadControl]]) -> bool {
    use larp_core::pad::PadControl as C;
    let prompts = |c: C| shown.contains(&[c].as_slice());
    let has_nav = shown.contains(&[C::Left, C::Right].as_slice())
        || shown.contains(&[C::Up, C::Down].as_slice());
    !has_nav
        && [C::A, C::Y, C::LeftShoulder, C::RightShoulder].into_iter().all(prompts)
        && ![C::LeftTrigger, C::RightTrigger].into_iter().any(prompts)
}

fn wheel_dpad_ud_prompted(shown: &[&[larp_core::pad::PadControl]]) -> bool {
    use larp_core::pad::PadControl as C;
    shown.contains(&[C::Up, C::Down].as_slice())
        || (shown.contains(&[C::Up].as_slice()) && shown.contains(&[C::Down].as_slice()))
}

fn items_tab(shown: &[&[larp_core::pad::PadControl]]) -> Option<bool> {
    use larp_core::pad::PadControl as C;
    let prompts = |c: C| shown.contains(&[c].as_slice());
    if !prompts(C::RightShoulder) {
        return None;
    }
    if prompts(C::A) {
        if prompts(C::B) && prompts(C::Y) {
            return Some(false);
        }
        if prompts(C::B) && !prompts(C::X) {
            return None;
        }
        return Some(true);
    }
    Some(false)
}

fn definite_weapons_tab(shown: &[&[larp_core::pad::PadControl]]) -> bool {
    use larp_core::pad::PadControl as C;
    let prompts = |c: C| shown.contains(&[c].as_slice());
    prompts(C::RightShoulder) && prompts(C::B) && prompts(C::Y)
}

/// Whether something to do here asks for LB (a thing to pick up). With RB
/// beside it, it is one of a pair that switches between choices.
fn prompts_lb(shown: &[&[larp_core::pad::PadControl]]) -> bool {
    use larp_core::pad::PadControl as C;
    let prompts = |c: C| shown.contains(&[c].as_slice());
    prompts(C::LeftShoulder) && !prompts(C::RightShoulder)
}

/// Whether [`PromptKey::Interact`] answers a prompt for LB. Not beside A or a
/// choice to the right, which the same key is for elsewhere, and not for the
/// title's tip on the weapon wheel, which has X and Y beside it.
fn suppress_loadout_lb_interact(prompted: &mut [Option<u32>; PROMPT_KEYS], loadout_prompt: bool) {
    if loadout_prompt && prompted[PromptKey::Interact as usize] == Some(LEFT_SHOULDER) {
        prompted[PromptKey::Interact as usize] = None;
    }
}

fn interacts_by_lb(shown: &[&[larp_core::pad::PadControl]]) -> bool {
    use larp_core::pad::PadControl as C;
    let prompts = |c: C| shown.contains(&[c].as_slice());
    let wheel_tip = prompts(C::X) && prompts(C::Y) && !prompts(C::B);
    prompts_lb(shown) && !prompts(C::A) && !wheel_tip && !shown.iter().any(|icon| icon.contains(&C::Right))
}

/// Whether the player looks at a thing in their hands, a book for one: B puts
/// it back, the shoulder buttons open it and turn its pages, and nothing asks
/// for A, a trigger or a direction.
fn holds_thing(shown: &[&[larp_core::pad::PadControl]]) -> bool {
    use larp_core::pad::PadControl as C;
    let prompts = |c: C| shown.contains(&[c].as_slice());
    prompts(C::B)
        && (prompts(C::LeftShoulder) || prompts(C::RightShoulder))
        && shown.iter().all(|icon| {
            matches!(icon, [C::B | C::X | C::Y | C::LeftShoulder | C::RightShoulder | C::Menu | C::View])
        })
}

/// Which of the two a game on a screen moves by: the D-pad from the first icon
/// of it to one of the left stick, or to the end of the game. The icons come
/// and go with each step of a puzzle.
#[derive(Debug, Default)]
struct ArcadeStick {
    dpad: bool,
}

impl ArcadeStick {
    fn dpad(&mut self, in_arcade: bool, shown: &[&[larp_core::pad::PadControl]]) -> bool {
        use larp_core::pad::PadControl as C;
        let shows = |any: &[C]| shown.iter().any(|icon| icon.iter().any(|c| any.contains(c)));
        let stick = shows(&[C::LeftStick, C::LeftStickUp, C::LeftStickDown, C::LeftStickLeft, C::LeftStickRight]);
        self.dpad = in_arcade && !stick && (self.dpad || shows(&[C::Up, C::Down, C::Left, C::Right]));
        self.dpad
    }
}

/// Whether the choice is between left and right alone.
fn asks_sideways(shown: &[&[larp_core::pad::PadControl]]) -> bool {
    use larp_core::pad::PadControl as C;
    shown.contains(&[C::Left, C::Right].as_slice()) && !shown.contains(&[C::Up, C::Down].as_slice())
}

/// Whether the phone's wheel should step Left/Right instead of Up/Down.
/// A real home screen at depth 1 advertises `X`; contextual non-root screens opened
/// directly at depth 1 (e.g. via Up on a notification) show only `A`/`B` and need Up/Down.
fn phone_is_sideways(
    ui: crate::mousehook::UiState,
    shown: &[&[larp_core::pad::PadControl]],
) -> bool {
    use larp_core::pad::PadControl as C;
    let on_home = ui.phone_screens == Some(1)
        && (ui.phone_top_screen == Some(crate::mousehook::PHONE_HOME_SCREEN)
            || ui.phone_focus_horizontal == Some(true)
            || shown.contains(&[C::X].as_slice()));
    ui.phone
        && ((on_home && ui.phone_focus_horizontal != Some(false))
            || (asks_sideways(shown) && !shown.contains(&[C::A].as_slice())))
}

/// Whether the right stick scrolls what is on screen.
fn asks_to_scroll(shown: &[&[larp_core::pad::PadControl]]) -> bool {
    use larp_core::pad::PadControl as C;
    shown.contains(&[C::RightStickUp, C::RightStickDown].as_slice())
}

fn asks_menu_free_cam(shown: &[&[larp_core::pad::PadControl]]) -> bool {
    use larp_core::pad::PadControl as C;
    let has = |target: &[C]| shown.contains(&target);
    has(&[C::LeftStickUp, C::LeftStickLeft, C::LeftStickDown, C::LeftStickRight])
        && has(&[C::RightStickUp, C::RightStickLeft, C::RightStickDown, C::RightStickRight])
        && has(&[C::LeftTrigger])
        && has(&[C::RightTrigger])
}

#[derive(Debug, Default)]
struct MenuFreeCam {
    active: bool,
}

impl MenuFreeCam {
    fn update(&mut self, in_menu: bool, shown: &[&[larp_core::pad::PadControl]]) -> bool {
        use larp_core::pad::PadControl as C;
        if !in_menu {
            self.active = false;
            return false;
        }
        if asks_menu_free_cam(shown) {
            self.active = true;
        } else if shown.contains(&[C::A].as_slice()) || shown.contains(&[C::B].as_slice()) {
            self.active = false;
        }
        self.active
    }
}

/// [`PromptKey::UiBack`] was B at the last poll.
static PROMPTED_UI_BACK: AtomicBool = AtomicBool::new(false);

/// Whether B is prompted still, beside nothing that another key goes back from.
fn still_back(shown: &[&[larp_core::pad::PadControl]]) -> bool {
    use larp_core::pad::PadControl as C;
    let prompts = |c: C| shown.contains(&[c].as_slice());
    prompts(C::B) && ![C::A, C::LeftTrigger, C::RightTrigger].into_iter().any(prompts)
}

/// Whether the phone is one of several things to choose. Without a screen open
/// it is not in the hand then, though its component is there (lying in bed).
fn offers_phone(shown: &[&[larp_core::pad::PadControl]]) -> bool {
    use larp_core::pad::PadControl as C;
    let prompts = |c: C| shown.contains(&[c].as_slice());
    prompts(C::Up) && (prompts(C::B) || prompts(C::X))
}

fn has_menu_chrome(shown: &[&[larp_core::pad::PadControl]]) -> bool {
    use larp_core::pad::PadControl as C;
    shown.len() >= 8 || shown.iter().any(|icon| icon.contains(&C::Menu) || icon.contains(&C::View))
}

/// Whether an on-screen prompt asks for directional right-stick input in play
/// (hotwiring, lockpicking, slim jim, dials, valves, dual-stick minigames).
/// Stick clicks (`RightStick` / Look Behind / Focus) do not count.
fn asks_right_stick_minigame(shown: &[&[larp_core::pad::PadControl]]) -> bool {
    use larp_core::pad::PadControl as C;
    const RIGHT_DIRS: [C; 4] = [C::RightStickUp, C::RightStickDown, C::RightStickLeft, C::RightStickRight];
    !has_menu_chrome(shown) && shown.iter().any(|icon| icon.iter().any(|c| RIGHT_DIRS.contains(c)))
}

fn asks_single_dir_right_stick(shown: &[&[larp_core::pad::PadControl]]) -> bool {
    use larp_core::pad::PadControl as C;
    const RIGHT_DIRS: [C; 4] = [C::RightStickUp, C::RightStickDown, C::RightStickLeft, C::RightStickRight];
    !has_menu_chrome(shown) && shown.iter().any(|icon| matches!(icon, [one] if RIGHT_DIRS.contains(one)))
}

fn asks_left_stick_minigame(shown: &[&[larp_core::pad::PadControl]]) -> bool {
    use larp_core::pad::PadControl as C;
    const LEFT_DIRS: [C; 4] = [C::LeftStickUp, C::LeftStickDown, C::LeftStickLeft, C::LeftStickRight];
    shown.iter().any(|icon| icon.iter().any(|c| LEFT_DIRS.contains(c)))
}

fn stick_minigame_mode(
    can_open: bool,
    wheel_open: bool,
    look_camera_active: bool,
    break_in: bool,
    fishing_reel: bool,
    shown: &[&[larp_core::pad::PadControl]],
) -> (bool, bool) {
    if !can_open || wheel_open {
        return (false, false);
    }
    let prompt_rs = asks_single_dir_right_stick(shown)
        || (!look_camera_active && asks_right_stick_minigame(shown));
    let asks_ls = asks_left_stick_minigame(shown);
    let auto_rs_drag = break_in || fishing_reel || prompt_rs;
    let suspend_driving = break_in || (asks_ls && prompt_rs);
    (auto_rs_drag, suspend_driving)
}

fn alt_uses_right_drag(
    alt_rs_held: bool,
    can_open: bool,
    wheel_open: bool,
    gameplay_camera_dominant: bool,
    shown: &[&[larp_core::pad::PadControl]],
) -> bool {
    alt_rs_held
        && can_open
        && !wheel_open
        && (!gameplay_camera_dominant || asks_right_stick_minigame(shown))
}

const MOUSE_BUTTON_VKS: [(u32, u8); 7] = [
    (MB_LEFT, 0x01),
    (MB_RIGHT, 0x02),
    (MB_MIDDLE, 0x04),
    (MB_X1, 0x05),
    (MB_X2, 0x06),
    (MB_WHEEL_UP, VK_WHEEL_UP),
    (MB_WHEEL_DOWN, VK_WHEEL_DOWN),
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct VkSet([u64; 4]);

impl VkSet {
    const fn empty() -> Self {
        Self([0; 4])
    }

    fn insert(&mut self, vk: u8) {
        self.0[usize::from(vk >> 6)] |= 1u64 << (vk & 63);
    }

    fn get(&self, vk: u8) -> bool {
        (self.0[usize::from(vk >> 6)] & (1u64 << (vk & 63))) != 0
    }

    fn is_empty(self) -> bool {
        self.0 == [0; 4]
    }

    fn difference(self, other: Self) -> Self {
        Self([
            self.0[0] & !other.0[0],
            self.0[1] & !other.0[1],
            self.0[2] & !other.0[2],
            self.0[3] & !other.0[3],
        ])
    }

    fn union_with(&mut self, other: Self) {
        for (dst, src) in self.0.iter_mut().zip(other.0) {
            *dst |= src;
        }
    }

    fn retain_in(&mut self, other: Self) {
        for (dst, src) in self.0.iter_mut().zip(other.0) {
            *dst &= src;
        }
    }

    fn has_match(&self, bound: u8) -> bool {
        match bound {
            0x10 => self.get(0x10) || self.get(0xA0) || self.get(0xA1),
            0x11 => self.get(0x11) || self.get(0xA2) || self.get(0xA3),
            0x12 => self.get(0x12) || self.get(0xA4) || self.get(0xA5),
            0xA0 | 0xA1 => self.get(bound) || self.get(0x10),
            0xA2 | 0xA3 => self.get(bound) || self.get(0x11),
            0xA4 | 0xA5 => self.get(bound) || self.get(0x12),
            vk => self.get(vk),
        }
    }

    fn from_held(keys: &[KeyState], mb: u32) -> Self {
        Self::from_held_with_layout(keys, mb, KeyboardLayout::from_u8(KEYBOARD_LAYOUT.load(Ordering::Relaxed)))
    }

    fn from_held_with_layout(keys: &[KeyState], mb: u32, layout: KeyboardLayout) -> Self {
        let mut set = Self::empty();
        for k in keys {
            let vk = effective_vk(k, layout);
            if vk != 0 {
                set.insert(vk);
            }
        }
        for &(bit, vk) in &MOUSE_BUTTON_VKS {
            if mb & bit != 0 {
                set.insert(vk);
            }
        }
        set
    }

    fn iter(self) -> impl Iterator<Item = u8> {
        self.0.into_iter().enumerate().flat_map(|(word_idx, mut word)| {
            let base = (word_idx as u8) << 6;
            std::iter::from_fn(move || {
                if word == 0 {
                    return None;
                }
                let bit = word.trailing_zeros() as u8;
                word &= word - 1;
                Some(base + bit)
            })
        })
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct PromptActiveVks {
    active: [Option<(u8, u32)>; PROMPT_KEYS],
}

impl PromptActiveVks {
    fn press_for_vk(&self, vk: u8) -> PromptPress {
        let mut out = PromptPress::default();
        for (at, slot) in self.active.iter().enumerate() {
            if let Some((active_vk, bit)) = *slot
                && vk_matches(active_vk, vk)
            {
                out.buttons |= bit;
                out.taken[at] = true;
            }
        }
        out
    }
}

/// What the keyboard and mouse do for a prompt on screen, outside the menus
/// the title shows as HUD components: a key presses the prompted button
/// ([`prompted_buttons`]), and where a click is A the wheel moves the choice
/// with the left stick, as the move keys do (D-pad Up would open the phone).
#[derive(Debug, Default)]
struct PromptKeys {
    prev_down: VkSet,
    /// The button each key presses, from its press to its release.
    pressed: [Option<u32>; PROMPT_KEYS],
    pressed_vk: [Option<u8>; PROMPT_KEYS],
    up_held: bool,
    down_held: bool,
    scroll: ListScroll,
    /// The back key held is an aim key too: it is B once it is let go.
    back_waits: bool,
    /// B is held until then for it.
    back_until: Option<Instant>,
    /// The mouse buttons are the triggers, until the click is let go.
    both: bool,
    /// RT was prompted since the click went down.
    shot: bool,
}

const WAINK_HOLD_MS: u64 = 750;
const CINEMATIC_EXIT_HOLD_MS: u64 = 1200;

#[derive(Debug)]
struct TimedHold {
    duration_ms: u64,
    was_down: bool,
    until: Option<Instant>,
    suppress_until_release: bool,
}

impl TimedHold {
    const fn new(duration_ms: u64) -> Self {
        Self {
            duration_ms,
            was_down: false,
            until: None,
            suppress_until_release: false,
        }
    }

    fn update(&mut self, down: bool, allowed: bool, now: Instant) -> (bool, bool) {
        if !down {
            self.suppress_until_release = false;
        }
        if !allowed {
            self.until = None;
            self.was_down = down;
            return (false, self.suppress_until_release);
        }
        if down && !self.was_down {
            self.until = Some(now + std::time::Duration::from_millis(self.duration_ms));
            self.suppress_until_release = true;
        }
        self.was_down = down;
        let hold = if self.until.is_some_and(|u| now < u) {
            true
        } else {
            self.until = None;
            false
        };
        (hold, true)
    }
}

static WAINK_HOLD: Mutex<TimedHold> = Mutex::new(TimedHold::new(WAINK_HOLD_MS));
static CINEMATIC_EXIT: Mutex<TimedHold> = Mutex::new(TimedHold::new(CINEMATIC_EXIT_HOLD_MS));

/// How long a back key that was let go holds B: longer than a slow frame.
const BACK_TAP_MS: u64 = 80;

/// The keys held that are a trigger in play and something else for a prompt.
#[derive(Clone, Copy, Debug, Default)]
struct PromptTriggers {
    /// A back key that aims.
    back: bool,
    /// A click key that shoots.
    click: bool,
    /// The title asks for both triggers, and for RT.
    asked: bool,
    rt: bool,
    /// There is something to drink in the hand.
    drink: bool,
}

impl PromptTriggers {
    fn new(cfg: &Bindings, keys: &[KeyState], mb: u32, shown: &[&[larp_core::pad::PadControl]]) -> Self {
        use larp_core::pad::PadControl as C;
        let held = |key: PromptKey, play: &[u8]| {
            cfg.prompt.presses[key as usize].iter().any(|vk| play.contains(vk) && bound_vk_held(keys, mb, *vk))
        };
        let prompts = |c: C| shown.contains(&[c].as_slice());
        Self {
            back: held(PromptKey::Back, &cfg.aim_vks),
            click: held(PromptKey::Click, &cfg.shoot_vks),
            asked: prompts(C::LeftTrigger) && prompts(C::RightTrigger),
            rt: prompts(C::RightTrigger),
            drink: prompts(C::B) && prompts(C::RightShoulder) && ![C::A, C::LeftShoulder, C::RightTrigger].into_iter().any(prompts),
        }
    }
}

/// One poll's answer of [`PromptKeys`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct PromptPress {
    buttons: u32,
    left_y: f32,
    /// The keys that are a prompt's now, not gameplay's, and the wheel.
    taken: [bool; PROMPT_KEYS],
    wheel: bool,
    /// The click and the back key are the triggers ([`PromptTriggers`]).
    both: bool,
}

impl PromptPress {
    fn claims(&self, cfg: &PromptBinds, vk: u8) -> bool {
        self.taken.iter().zip(&cfg.presses).any(|(&taken, vks)| taken && has_key(vks, vk))
            || (self.wheel && (has_key(&cfg.up, vk) || has_key(&cfg.down, vk)))
    }
}

impl PromptKeys {
    const fn new() -> Self {
        Self {
            prev_down: VkSet::empty(),
            pressed: [None; PROMPT_KEYS],
            pressed_vk: [None; PROMPT_KEYS],
            up_held: false,
            down_held: false,
            scroll: ListScroll::new(),
            back_waits: false,
            back_until: None,
            both: false,
            shot: false,
        }
    }

    fn mask_occupied_prompts(
        &self,
        cfg: &Bindings,
        keys: &[KeyState],
        mb: u32,
        prompted: &mut [Option<u32>; PROMPT_KEYS],
        triggers: PromptTriggers,
    ) {
        const CLICK: usize = PromptKey::Click as usize;
        const UI_SELECT: usize = PromptKey::UiSelect as usize;
        for (at, vks) in cfg.prompt.presses.iter().enumerate() {
            let Some(bit) = prompted[at] else { continue };
            if self.pressed[at].is_some() || vks.is_empty() {
                continue;
            }
            if triggers.drink
                && !self.shot
                && (at == CLICK || at == UI_SELECT)
                && bit == RIGHT_SHOULDER
            {
                continue;
            }
            if vks
                .iter()
                .any(|&vk| bound_vk_held(keys, mb, vk) && self.prev_down.has_match(vk))
            {
                prompted[at] = None;
            }
        }
    }

    fn active_vks(&self, prompted: [Option<u32>; PROMPT_KEYS]) -> PromptActiveVks {
        const BACK: usize = PromptKey::Back as usize;
        let mut out = PromptActiveVks::default();
        for at in 0..PROMPT_KEYS {
            let over = at >= PromptKey::FocusMain as usize
                && at != PromptKey::Interact as usize
                && prompted[at].is_none();
            let waits = at == BACK && self.back_waits;
            if !over && !waits
                && let (Some(vk), Some(bit)) = (self.pressed_vk[at], self.pressed[at])
            {
                out.active[at] = Some((vk, bit));
            }
        }
        out
    }

    /// `prompted` is [`prompted_buttons`]'s, all `None` where the keys are gameplay's.
    fn update(
        &mut self,
        cfg: &PromptBinds,
        keys: &[KeyState],
        mb: u32,
        prompted: [Option<u32>; PROMPT_KEYS],
        triggers: PromptTriggers,
        now: Instant,
    ) -> PromptPress {
        const CLICK: usize = PromptKey::Click as usize;
        const BACK: usize = PromptKey::Back as usize;
        let held = |vks: &[u8]| any_bound_vk_held(keys, mb, vks);
        let back_before = self.pressed[BACK];
        for (at, vks) in cfg.presses.iter().enumerate() {
            if let Some(active_vk) = self.pressed_vk[at]
                && !bound_vk_held(keys, mb, active_vk)
            {
                self.pressed[at] = None;
                self.pressed_vk[at] = None;
            }
            if self.pressed[at].is_none()
                && prompted[at].is_some()
                && let Some(&fresh_vk) = vks
                    .iter()
                    .find(|&&vk| bound_vk_held(keys, mb, vk) && !self.prev_down.has_match(vk))
            {
                self.pressed[at] = prompted[at];
                self.pressed_vk[at] = Some(fresh_vk);
            }
        }
        // Grabbing a pull-up bar shows A and B for a moment before it asks for
        // both triggers, and B lets go of it: the two keys together, or held
        // until it asks, are the triggers. So that key is B only when let go.
        self.both &= triggers.click;
        let offered = self.pressed[BACK].is_some() || self.pressed[CLICK] == Some(A);
        if offered && ((triggers.back && triggers.click) || triggers.asked) {
            if triggers.back {
                (self.pressed[BACK], self.pressed_vk[BACK], self.back_waits) = (None, None, false);
            }
            if triggers.click {
                (self.pressed[CLICK], self.pressed_vk[CLICK], self.both) = (None, None, true);
            }
        }
        // A click held before the drink is in the hand drinks once it is.
        let click_down = held(&cfg.presses[CLICK]);
        self.shot = click_down && (self.shot || triggers.rt);
        if triggers.drink && !self.shot {
            for at in [CLICK, PromptKey::UiSelect as usize] {
                if let Some(&vk) = cfg.presses[at].iter().find(|&&vk| bound_vk_held(keys, mb, vk))
                    && prompted[at] == Some(RIGHT_SHOULDER)
                    && self.pressed[at].is_none_or(|bit| bit == A)
                {
                    if self.pressed[CLICK] == Some(A) {
                        self.pressed[CLICK] = None;
                        self.pressed_vk[CLICK] = None;
                    }
                    self.pressed[at] = prompted[at];
                    self.pressed_vk[at] = Some(vk);
                }
            }
        }
        self.prev_down = VkSet::from_held(keys, mb);
        match (back_before, self.pressed[BACK]) {
            (None, Some(_)) => self.back_waits = triggers.back,
            (Some(_), None) if std::mem::take(&mut self.back_waits) => {
                self.back_until = Some(now + std::time::Duration::from_millis(BACK_TAP_MS));
            }
            _ => {}
        }
        let tapped = self.back_until.is_some_and(|until| now < until);
        let (up_now, down_now) = (held(&cfg.up), held(&cfg.down));
        let notches = i8::from(down_now && !self.down_held) - i8::from(up_now && !self.up_held);
        (self.up_held, self.down_held) = (up_now, down_now);
        let wheel = prompted[PromptKey::Click as usize] == Some(A);
        if !wheel {
            self.scroll = ListScroll::new();
        }
        let over = |at: usize| {
            at >= PromptKey::FocusMain as usize
                && at != PromptKey::Interact as usize
                && prompted[at].is_none()
        };
        let waits = |at: usize| at == BACK && self.back_waits;
        let pressed = (0..PROMPT_KEYS).filter(|&at| !over(at) && !waits(at)).filter_map(|at| self.pressed[at]);
        PromptPress {
            buttons: pressed.fold(if tapped { B } else { 0 }, |all, bit| all | bit),
            left_y: if wheel { self.scroll.push(notches, now) } else { 0.0 },
            taken: self.pressed.map(|bit| bit.is_some()),
            wheel,
            both: self.both,
        }
    }
}

static PROMPT_STATE: Mutex<PromptKeys> = Mutex::new(PromptKeys::new());

#[derive(Clone, Copy, Debug)]
struct WheelInput<'a> {
    keys: &'a [KeyState],
    mb: u32,
    open: bool,
    lb: bool,
    allow_hotkeys: bool,
    allow_vehicle_holster: bool,
    direct: bool,
    direct_unarmed: bool,
    cycle_slots: bool,
    keep_armed: bool,
    live: Option<LiveWheelTable>,
    mouse_enabled: bool,
    reverse: bool,
    on_foot: bool,
    items_tab: Option<bool>,
    weapon: Option<u32>,
    selected: Option<u32>,
    now: Instant,
}

#[derive(Debug, Default)]
struct WeaponWheelState {
    slot: u8,
    /// Sector equipped when the weapon wheel opened, so closing/cancelling the
    /// wheel reverts to it instead of equipping whatever sector was hovered.
    opened_slot: Option<u8>,
    slot_active: bool,
    mouse_pointed: bool,
    was_open: bool,
    was_items_tab: Option<bool>,
    list: bool,
    scroll: ListScroll,
    prev_held: bool,
    next_held: bool,
    slot_held: [bool; 8],
    holster_until: Option<Instant>,
    equip_request: Option<WheelItem>,
    unarmed_request: bool,
    prefer_request: Option<WheelItem>,
    cycle: Option<SlotCycle>,
    asked: Option<(u8, u32, Instant)>,
}

impl WeaponWheelState {
    const fn new() -> Self {
        Self {
            slot: 0,
            opened_slot: None,
            slot_active: false,
            mouse_pointed: false,
            was_open: false,
            was_items_tab: None,
            list: false,
            scroll: ListScroll::new(),
            prev_held: false,
            next_held: false,
            slot_held: [false; 8],
            holster_until: None,
            equip_request: None,
            unarmed_request: false,
            prefer_request: None,
            cycle: None,
            asked: None,
        }
    }

    fn reset_active(&mut self) {
        self.opened_slot = None;
        self.slot_active = false;
        self.mouse_pointed = false;
        self.was_open = false;
        self.was_items_tab = None;
        self.stop_list();
        self.prev_held = false;
        self.next_held = false;
        self.slot_held = [false; 8];
        self.holster_until = None;
        self.equip_request = None;
        self.prefer_request = None;
        self.cycle = None;
        self.asked = None;
    }

    /// Reverts the weapon wheel back to the sector that was equipped when it
    /// opened, returning `true` when the right stick needs a brief hold before
    /// LB releases so closing/cancelling keeps the current weapon.
    fn cancel_to_opened(&mut self) -> bool {
        if !self.was_open || self.list {
            return false;
        }
        let Some(orig) = self.opened_slot else {
            return false;
        };
        if (self.slot_active || self.mouse_pointed) && self.slot != orig {
            self.slot = orig;
            self.slot_active = true;
            self.mouse_pointed = false;
            true
        } else {
            false
        }
    }

    fn stop_list(&mut self) {
        self.list = false;
        self.scroll = ListScroll::new();
    }

    fn sector_stick(slot: u8) -> (f32, f32) {
        let angle = f32::from(slot % 8) * std::f32::consts::FRAC_PI_4;
        (angle.sin(), angle.cos())
    }

    fn sector_of(x: f32, y: f32) -> u8 {
        let steps = (x.atan2(y) / std::f32::consts::FRAC_PI_4).round() as i32;
        steps.rem_euclid(8) as u8
    }

    fn start_slot(live: Option<LiveWheelTable>, weapon: Option<u32>) -> Option<u8> {
        live.and_then(|t| t.start_sector(weapon))
            .or_else(|| (weapon == Some(WEAPON_UNARMED)).then_some(UNARMED_SECTOR))
    }

    fn held_in_slot(&self, sector: u8, live: &LiveWheelTable, now: Instant) -> Option<u32> {
        let hand = live.in_hand();
        let held = match self.cycle {
            Some(c) if !past(c.at, HAND_SETTLE_MS, now) || (c.refused && hand == c.before) => c.target.map(|w| (c.sector, w)),
            _ => hand,
        };
        held.filter(|&(at, _)| at == sector).map(|(_, weapon)| weapon)
    }

    fn put_away(&mut self, input: &WheelInput<'_>) -> bool {
        self.asked = None;
        match input.weapon {
            Some(WEAPON_UNARMED) if self.cycle.is_some_and(|c| c.advanced) && input.direct_unarmed => {
                self.unarmed_request = true;
                false
            }
            None | Some(WEAPON_UNARMED) => false,
            Some(_) => {
                self.holster_until = Some(input.now + std::time::Duration::from_millis(HOLSTER_TAP_MS));
                true
            }
        }
    }

    fn cycle_slot(&mut self, sector: u8, shown: LiveWheelSlot, live: &LiveWheelTable, input: &WheelInput<'_>) -> bool {
        let now = input.now;
        let items = live.items(sector);
        let place = |weapon: Option<u32>| items.iter().position(|i| Some(i.weapon_hash) == weapon);
        let ours = self.cycle.filter(|c| c.sector == sector);
        let held = place(self.held_in_slot(sector, live, now));
        let (first, next) = match held {
            None => {
                let restart = ours.filter(|c| c.target.is_none()).and_then(|c| place(c.first)).map_or(shown, |i| items[i]);
                (restart, Some(restart))
            }
            Some(at) => {
                let first = ours.filter(|c| place(c.target) == held).and_then(|c| place(c.first)).unwrap_or(at);
                let next = (at + 1) % items.len();
                if next != first {
                    (items[first], Some(items[next]))
                } else if !input.keep_armed {
                    (items[first], None)
                } else if items.len() > 1 {
                    (items[first], Some(items[first]))
                } else {
                    return false;
                }
            }
        };
        self.cycle = Some(SlotCycle {
            sector,
            first: Some(first.weapon_hash),
            target: next.map(|i| i.weapon_hash),
            before: live.in_hand(),
            advanced: held.is_some(),
            refused: false,
            at: now,
        });
        if crate::mousehook::log_hud() {
            tracing::info!(
                sector,
                items = ?items.iter().map(|i| format!("{:x}", i.weapon_hash)).collect::<Vec<_>>(),
                held = ?held,
                next = ?next.map(|i| format!("{:x}", i.weapon_hash)),
                "weapon wheel: slot key pressed"
            );
        }
        let Some(item) = next else {
            self.equip_request = None;
            self.prefer_request = Some(first.item);
            return self.put_away(input);
        };
        self.equip_request = Some(item.item);
        self.asked = Some((sector, item.weapon_hash, now));
        false
    }

    fn note_mouse_stick(&mut self, x: f32, y: f32) {
        if self.was_open && !self.list && !self.slot_active && x.hypot(y) >= WHEEL_MOUSE_POINT {
            self.slot = Self::sector_of(x, y);
            self.mouse_pointed = true;
        }
    }

    fn update(&mut self, cfg: &WheelBinds, input: WheelInput<'_>) -> (bool, Option<(f32, f32)>) {
        let WheelInput { keys, mb, open, now, .. } = input;
        let list = if self.was_open { self.list } else { !input.lb };
        let (prev_keys, next_keys) = cfg.steps(list, input.reverse);
        let prev_now = any_bound_vk_held(keys, mb, prev_keys);
        let next_now = any_bound_vk_held(keys, mb, next_keys);
        let prev_edge = prev_now && !self.prev_held;
        let next_edge = next_now && !self.next_held;
        self.prev_held = prev_now;
        self.next_held = next_now;

        let mut triggered_slot: Option<u8> = None;
        for (idx, vks) in cfg.slots.iter().enumerate() {
            let held = any_bound_vk_held(keys, mb, vks);
            if held && !self.slot_held[idx] {
                triggered_slot = Some(idx as u8);
            }
            self.slot_held[idx] = held;
        }

        if let Some(until) = self.holster_until {
            let cancel_for_slot = input.allow_hotkeys
                && input.on_foot
                && triggered_slot.is_some_and(|s| s != UNARMED_SECTOR);
            if now < until && !open && !cancel_for_slot {
                return (true, None);
            }
            self.holster_until = None;
        }

        if open && !self.was_open {
            self.was_open = true;
            self.cycle = None;
            self.slot_active = false;
            self.mouse_pointed = false;
            self.was_items_tab = input.items_tab;
            self.stop_list();
            self.list = !input.lb;
            let start = (!self.list).then(|| Self::start_slot(input.live, input.weapon)).flatten();
            self.opened_slot = start;
            if let Some(slot) = start {
                self.slot = slot;
            }
            if crate::mousehook::log_hud() {
                tracing::info!(
                    "weapon wheel: opened, LB {}, on foot {}, in hand {:x?}, selected {:x?}, start sector {start:?}",
                    input.lb,
                    input.on_foot,
                    input.weapon,
                    input.selected
                );
            }
        } else if !open && self.was_open {
            self.was_open = false;
            self.was_items_tab = None;
            if crate::mousehook::log_hud() {
                tracing::info!(
                    "weapon wheel: closed on sector {} (by key {}, by mouse {})",
                    self.slot,
                    self.slot_active,
                    self.mouse_pointed
                );
            }
            self.stop_list();
            self.opened_slot = None;
            self.slot_active = false;
            self.mouse_pointed = false;
        } else if open && !self.list {
            if let Some(now_items) = input.items_tab {
                if self.was_items_tab.is_some_and(|was| was != now_items) {
                    self.slot_active = false;
                    self.mouse_pointed = false;
                    if !now_items
                        && let Some(slot) = Self::start_slot(input.live, input.weapon)
                    {
                        self.slot = slot;
                        self.opened_slot.get_or_insert(slot);
                    }
                }
                self.was_items_tab = Some(now_items);
            }
        }

        if let Some((slot, expected_hash, at)) = self.asked {
            let here = expected_hash != 0 && input.selected == Some(expected_hash);
            if here || open || !input.allow_hotkeys || input.selected.is_none() {
                self.asked = None;
            } else if past(at, EQUIP_ANSWER_MS, now) {
                if crate::mousehook::log_hud() {
                    tracing::info!(
                        slot,
                        expected_hash = format_args!("{expected_hash:x}"),
                        selected = ?input.selected.map(|h| format!("{h:x}")),
                        "weapon wheel: the game did not draw the item"
                    );
                }
                self.asked = None;
                self.cycle = self.cycle.filter(|c| c.advanced).map(|c| SlotCycle { refused: true, ..c });
            }
        }

        if open && self.list {
            let y = self.scroll.push(i8::from(next_edge) - i8::from(prev_edge), now);
            return (false, (y != 0.0 || !input.mouse_enabled).then_some((0.0, y)));
        }
        if open {
            if let Some(s) = triggered_slot {
                self.slot = s;
                self.slot_active = true;
            } else if prev_edge {
                self.slot = (self.slot + 7) % 8;
                self.slot_active = true;
            } else if next_edge {
                self.slot = (self.slot + 1) % 8;
                self.slot_active = true;
            }
            if self.slot_active {
                return (false, Some(Self::sector_stick(self.slot)));
            }
            if !input.mouse_enabled {
                return (false, Some((0.0, 0.0)));
            }
            return (false, None);
        }

        if input.allow_hotkeys
            && input.on_foot
            && let Some(s) = triggered_slot
        {
            if s == UNARMED_SECTOR {
                self.cycle = Some(SlotCycle {
                    sector: UNARMED_SECTOR,
                    first: None,
                    target: None,
                    before: input.live.and_then(|t| t.in_hand()),
                    advanced: false,
                    refused: false,
                    at: now,
                });
                if self.put_away(&input) {
                    return (true, None);
                }
            } else if input.direct {
                if let Some((live, slot)) = input.live.filter(|_| input.cycle_slots).and_then(|t| Some((t, t.slot(s)?))) {
                    if self.cycle_slot(s, slot, &live, &input) {
                        return (true, None);
                    }
                } else if let Some(slot) = input.live.and_then(|t| t.slot(s)) {
                    self.equip_request = Some(slot.item);
                }
            }
        } else if input.allow_vehicle_holster
            && triggered_slot == Some(UNARMED_SECTOR)
            && input.weapon.is_some_and(|w| w != WEAPON_UNARMED)
        {
            self.unarmed_request = input.direct_unarmed;
        }
        (false, None)
    }
}

use crate::weapon_equip::{LiveWheelSlot, LiveWheelTable, WheelItem};

static WEAPON_WHEEL_STATE: Mutex<WeaponWheelState> = Mutex::new(WeaponWheelState::new());

/// Mouse buttons and wheel directions as bind keys, with their `mb` bits.
const MOUSE_VK_BITS: [(u8, u32); 7] = [
    (0x01, MB_LEFT),
    (0x02, MB_RIGHT),
    (0x04, MB_MIDDLE),
    (0x05, MB_X1),
    (0x06, MB_X2),
    (VK_WHEEL_UP, MB_WHEEL_UP),
    (VK_WHEEL_DOWN, MB_WHEEL_DOWN),
];

/// The generic modifier a left / right key also counts as (`key_held`).
fn generic_modifier(vk: u8) -> Option<u8> {
    match vk {
        0xA0 | 0xA1 => Some(0x10),
        0xA2 | 0xA3 => Some(0x11),
        0xA4 | 0xA5 => Some(0x12),
        _ => None,
    }
}

/// `vk` held: a key, or a mouse button's bit.
fn held_alone(vk: u8) -> (Option<KeyState>, u32) {
    if let Some(&(_, bit)) = MOUSE_VK_BITS.iter().find(|&&(button, _)| button == vk) {
        return (None, bit);
    }
    // A letter by its place on the board, which every layout reads alike.
    let scan_code = LETTER_POSITIONS.iter().find(|&&(_, letter)| letter == vk).map_or(0, |&(scan, _)| scan);
    (Some(KeyState { virtual_key: vk, scan_code, ..Default::default() }), 0)
}

/// `keys` and `mb` without the keys and mouse buttons `claimed` names, so
/// what reads them next never sees those held.
fn strip_keys(keys: &[KeyState], mb: u32, claimed: impl Fn(u8) -> bool) -> (Vec<KeyState>, u32) {
    let layout = KeyboardLayout::from_u8(KEYBOARD_LAYOUT.load(Ordering::Relaxed));
    let kept = keys
        .iter()
        .copied()
        .filter(|k| {
            let vk = effective_vk(k, layout);
            !claimed(vk) && !generic_modifier(vk).is_some_and(&claimed)
        })
        .collect();
    let mut kept_mb = mb;
    for (vk, bit) in MOUSE_VK_BITS {
        if claimed(vk) {
            kept_mb &= !bit;
        }
    }
    (kept, kept_mb)
}

impl Bindings {
    fn menu_keys(&self, context: MenuContext) -> Vec<u8> {
        match context {
            MenuContext::None => Vec::new(),
            MenuContext::Menu => self.menu.all().chain(self.menu_side.all()).collect(),
            MenuContext::Phone => self.phone.all().chain(self.phone_side.all()).collect(),
            MenuContext::Map => self.map.keyboard().collect(),
            MenuContext::Arcade => self.arcade.all().chain(self.arcade_dpad.all()).collect(),
        }
    }

    fn move_stick(&self, vk: u8) -> bool {
        [&self.move_up, &self.move_down, &self.move_left, &self.move_right]
            .into_iter()
            .any(|vks| has_key(vks, vk))
    }

    /// Whether `vk` moves the player, on foot, at the wheel or in the air.
    fn moves(&self, vk: u8) -> bool {
        let (drive, flight) = (&self.drive, &self.flight);
        [
            &self.move_up, &self.move_down, &self.move_left, &self.move_right, &drive.gas, &drive.brake,
            &drive.steer_left, &drive.steer_right, &drive.lean_forward, &drive.lean_back, &flight.throttle_up,
            &flight.throttle_down, &flight.yaw_left, &flight.yaw_right, &flight.pitch_down, &flight.pitch_up,
            &flight.roll_left, &flight.roll_right,
        ]
        .into_iter()
        .any(|vks| has_key(vks, vk))
    }
}

/// Keys whose meaning changes when a menu (the phone, the map) opens or
/// closes, or one follows another: one held across that change counts on
/// neither side until it is let go.
/// Tapping Esc to pause then reads as Menu only, a click that closes a menu
/// does not also fire, and a click held while firing does not select in a
/// shop that opens. A key neither side has a menu's use for is left alone, and
/// one that moves the player ([`Bindings::moves`]) does so again at once when
/// no menu has it any more.
#[derive(Debug)]
struct MenuLatch {
    context: MenuContext,
    held: Vec<u8>,
}

impl MenuLatch {
    const fn new() -> Self {
        Self { context: MenuContext::None, held: Vec::new() }
    }

    fn update(
        &mut self,
        context: MenuContext,
        cfg: &Bindings,
        keys: &[KeyState],
        mb: u32,
    ) -> (Vec<KeyState>, u32) {
        if context != self.context {
            let was = std::mem::replace(&mut self.context, context);
            let here = cfg.menu_keys(context);
            let left = cfg.menu_keys(was).into_iter().chain(std::mem::take(&mut self.held)).filter(|&vk| !cfg.moves(vk));
            self.held = left.chain(here).filter(|&vk| bound_vk_held(keys, mb, vk)).collect();
        }
        self.held.retain(|&vk| bound_vk_held(keys, mb, vk));
        let held = &self.held;
        strip_keys(keys, mb, |vk| held.contains(&vk))
    }
}

static MENU_LATCH: Mutex<MenuLatch> = Mutex::new(MenuLatch::new());

/// Which of the title's two wheels is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OpenWheel {
    None,
    Weapons,
    /// The radio and vehicle menu.
    Radio,
}

/// A wheel the title keeps open while a button is held, opened and closed by
/// presses of a key instead.
#[derive(Debug)]
struct WheelToggle {
    on: bool,
    /// The key is the button itself, for a prompt that asks for it, until it
    /// is let go or the wheel comes up.
    button: bool,
    was_down: bool,
    /// The wheel came up since `on`.
    opened: bool,
    since: Option<Instant>,
    /// A key that chooses an entry went down then.
    picked: Option<Instant>,
    /// What the key held down chose leaves the wheel open.
    stays: bool,
}

/// How long a toggled button is held for a wheel that does not come up.
const TOGGLE_OPEN_MS: u64 = 1_000;
/// The least time a choice gets to reach the title before the wheel closes.
const TOGGLE_PICK_MS: u64 = 120;

impl WheelToggle {
    const fn new() -> Self {
        Self { on: false, button: false, was_down: false, opened: false, since: None, picked: None, stays: false }
    }

    /// Whether the wheel's button is held now. `allowed`: the player can open
    /// it. `prompted`: something on screen asks for the button.
    fn update(&mut self, down: bool, allowed: bool, prompted: bool, open: bool, now: Instant) -> bool {
        let pressed = down && !self.was_down;
        self.was_down = down;
        self.button = down && allowed && (self.button || (pressed && prompted && !self.on && !open));
        if self.button && !open {
            return true;
        }
        if std::mem::take(&mut self.button) || (pressed && (self.on || allowed)) {
            *self = Self { on: !self.on, was_down: true, since: Some(now), ..Self::new() };
        }
        let late = !self.opened && self.since.is_some_and(|at| past(at, TOGGLE_OPEN_MS, now));
        if !allowed || late || (self.opened && !open) {
            self.on = false;
        }
        self.opened = self.on && (self.opened || open);
        self.on
    }

    fn will_close_on(&self, down: bool) -> bool {
        self.on && self.opened && down && !self.was_down
    }

    /// Starts a brief delayed close (`TOGGLE_PICK_MS`) so a toggle-key cancel
    /// can snap the wheel stick back to the original weapon before LB releases.
    fn cancel_delayed(&mut self, now: Instant) {
        self.was_down = true;
        self.stays = false;
        self.picked.get_or_insert(now);
    }

    fn dismiss(&mut self) {
        self.on = false;
        self.button = false;
        self.opened = false;
        self.since = None;
        self.picked = None;
        self.stays = false;
    }

    /// Closes the wheel once a key that chooses (`held`) has been let go,
    /// unless the choice `stays` open as it is made.
    fn pick(&mut self, held: bool, stays: bool, now: Instant) {
        if !self.opened {
            (self.picked, self.stays) = (None, false);
        } else if held {
            self.stays |= stays && self.picked.is_none();
            if !self.stays {
                self.picked.get_or_insert(now);
            }
        } else if self.picked.is_some_and(|at| past(at, TOGGLE_PICK_MS, now)) {
            self.on = false;
        } else {
            self.stays = false;
        }
    }
}

fn past(at: Instant, ms: u64, now: Instant) -> bool {
    now.saturating_duration_since(at).as_millis() as u64 >= ms
}

/// The toggles of the weapon wheel, of the radio and vehicle menu, of the
/// options of D-pad Down and of the partner menu, and which wheel is open.
#[derive(Debug)]
struct Wheels {
    weapons: WheelToggle,
    radio: WheelToggle,
    quick: WheelToggle,
    partner: WheelToggle,
    open: OpenWheel,
    items_tab_active: bool,
    category_held: bool,
    category_toggled_at: Option<Instant>,
    back_was_down: VkSet,
    back_held: VkSet,
    partner_ignore: VkSet,
}

impl Wheels {
    const fn new() -> Self {
        Self {
            weapons: WheelToggle::new(),
            radio: WheelToggle::new(),
            quick: WheelToggle::new(),
            partner: WheelToggle::new(),
            open: OpenWheel::None,
            items_tab_active: false,
            category_held: false,
            category_toggled_at: None,
            back_was_down: VkSet::empty(),
            back_held: VkSet::empty(),
            partner_ignore: VkSet::empty(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn pick_partner_option(
        &mut self,
        cfg: &Bindings,
        situation: &Situation,
        prompt: &PromptPress,
        wheel_held: &[u8],
        keys: &[KeyState],
        mb: u32,
        partner_was_on: bool,
        now: Instant,
    ) {
        let layout = KeyboardLayout::from_u8(KEYBOARD_LAYOUT.load(Ordering::Relaxed));
        self.pick_partner_option_with_layout(cfg, situation, prompt, wheel_held, keys, mb, partner_was_on, now, layout);
    }

    #[allow(clippy::too_many_arguments)]
    fn pick_partner_option_with_layout(
        &mut self,
        cfg: &Bindings,
        situation: &Situation,
        prompt: &PromptPress,
        wheel_held: &[u8],
        keys: &[KeyState],
        mb: u32,
        partner_was_on: bool,
        now: Instant,
        layout: KeyboardLayout,
    ) {
        if !self.partner.on {
            self.partner_ignore = VkSet::empty();
            return;
        }
        const PARTNER_OPTION_BITS: u32 = A | B | X | Y | LEFT_SHOULDER | RIGHT_SHOULDER;
        let mut down = VkSet::empty();
        let mut check_vk = |vk: u8| {
            if (situation.live_press_of(cfg, vk, prompt, wheel_held).buttons & PARTNER_OPTION_BITS) != 0 {
                down.insert(vk);
            }
        };
        for k in keys {
            let vk = effective_vk(k, layout);
            if vk != 0 {
                check_vk(vk);
            }
        }
        for (bit, vk) in [
            (MB_LEFT, 0x01),
            (MB_RIGHT, 0x02),
            (MB_MIDDLE, 0x04),
            (MB_X1, 0x05),
            (MB_X2, 0x06),
            (MB_WHEEL_UP, VK_WHEEL_UP),
            (MB_WHEEL_DOWN, VK_WHEEL_DOWN),
        ] {
            if (mb & bit) != 0 {
                check_vk(vk);
            }
        }
        if !partner_was_on {
            self.partner_ignore = down;
        } else {
            self.partner_ignore.retain_in(down);
        }
        let option_held = !down.difference(self.partner_ignore).is_empty();
        self.partner.pick(option_held, false, now);
    }

    fn dismiss_overlay_toggles(
        &mut self,
        back_vks: &[u8],
        keys: &[KeyState],
        mb: u32,
        quick_was_on: bool,
        partner_was_on: bool,
    ) -> VkSet {
        let mut back_down = VkSet::empty();
        for &vk in back_vks {
            if bound_vk_held(keys, mb, vk) {
                back_down.insert(vk);
            }
        }
        let fresh = back_down.difference(self.back_was_down);
        self.back_was_down = back_down;
        let can_dismiss_quick = quick_was_on && self.quick.on;
        let can_dismiss_partner = partner_was_on && self.partner.on;
        if (can_dismiss_quick || can_dismiss_partner) && !fresh.is_empty() {
            if can_dismiss_quick {
                self.quick.dismiss();
            }
            if can_dismiss_partner {
                self.partner.dismiss();
            }
            self.back_held.union_with(fresh);
        }
        self.back_held.retain_in(back_down);
        self.back_held
    }

    fn update_items_tab(
        &mut self,
        open_weapons: bool,
        category_down: bool,
        prompt_tab: Option<bool>,
        weapons_definite: bool,
        now: Instant,
    ) -> bool {
        if !open_weapons {
            self.items_tab_active = false;
            self.category_held = category_down;
            self.category_toggled_at = None;
            return false;
        }
        let category_edge = category_down && !self.category_held;
        self.category_held = category_down;
        if category_edge {
            self.items_tab_active = !self.items_tab_active;
            self.category_toggled_at = Some(now);
        } else if self.category_toggled_at.is_none_or(|at| past(at, 200, now)) {
            if prompt_tab == Some(true) {
                self.items_tab_active = true;
            } else if weapons_definite {
                self.items_tab_active = false;
            }
        }
        self.items_tab_active
    }
}

static WHEELS: Mutex<Wheels> = Mutex::new(Wheels::new());

/// Keys that stay held from one press to the next, where an option asks for it.
#[derive(Debug)]
struct Latch {
    on: bool,
    was_down: bool,
}

impl Latch {
    const fn new() -> Self {
        Self { on: false, was_down: false }
    }

    /// `keys` and `mb` with `vks` as the latch has them. They stay as they are
    /// where the latch has no say (not `here`) and while not `allowed`, which
    /// both let go. A key held from elsewhere is no press here, and one held
    /// until it is allowed is.
    fn apply(&mut self, vks: &[u8], (here, allowed): (bool, bool), keys: Vec<KeyState>, mb: u32) -> (Vec<KeyState>, u32) {
        let allowed = here && allowed;
        let held = any_bound_vk_held(&keys, mb, vks);
        let was_down = std::mem::replace(&mut self.was_down, held && (allowed || !here));
        let pressed = held && allowed && !was_down;
        self.on = allowed && self.on != pressed;
        if !allowed {
            return (keys, mb);
        }
        let (mut keys, mut mb) = strip_keys(&keys, mb, |vk| vks.contains(&vk));
        if let Some(&vk) = vks.first().filter(|_| self.on) {
            let (key, bit) = held_alone(vk);
            keys.extend(key);
            mb |= bit;
        }
        (keys, mb)
    }
}

/// `aim_toggle`'s and `sprint_toggle`'s.
#[derive(Debug)]
struct Latches {
    aim: Latch,
    sprint: Latch,
    /// The player last moved then.
    moved: Option<Instant>,
}

impl Latches {
    const fn new() -> Self {
        Self { aim: Latch::new(), sprint: Latch::new(), moved: None }
    }
}

static LATCHES: Mutex<Latches> = Mutex::new(Latches::new());

/// `aim_toggle` / `LARP_AIM_TOGGLE` and `sprint_toggle` / `LARP_SPRINT_TOGGLE`
/// (off by default): on foot, a press starts it and another ends it.
static AIM_TOGGLE: AtomicBool = AtomicBool::new(false);
static SPRINT_TOGGLE: AtomicBool = AtomicBool::new(false);
/// How long the player may stand still, as between two move keys, and still
/// sprint.
const SPRINT_PAUSE_MS: u64 = 250;

/// The item keys of a wheel held as it opens or closes. One held before it
/// opened (Aim) does nothing in the wheel and is gameplay's again after it;
/// one pressed in the wheel does not reach gameplay until it is let go, so a
/// click that selects does not also fire. One that moves the player does.
#[derive(Debug)]
struct WheelLatch {
    open: OpenWheel,
    held: Vec<u8>,
}

impl WheelLatch {
    const fn new() -> Self {
        Self { open: OpenWheel::None, held: Vec::new() }
    }

    fn update(&mut self, open: OpenWheel, cfg: &Bindings, keys: &[KeyState], mb: u32) -> &[u8] {
        let wheel = &cfg.wheel;
        if open != self.open {
            let was = std::mem::replace(&mut self.open, open);
            let closes = open == OpenWheel::None;
            let (binds, close, select) = if open == OpenWheel::Radio || (closes && was == OpenWheel::Radio) {
                (&wheel.radio_items, &wheel.radio_close, &[][..])
            } else {
                (&wheel.items, &wheel.close, wheel.select.as_slice())
            };
            let before = std::mem::take(&mut self.held);
            let counts = |vk: &u8| (!closes || !(before.contains(vk) || cfg.moves(*vk))) && bound_vk_held(keys, mb, *vk);
            self.held = binds
                .all()
                .chain(close.iter().copied())
                .chain(select.iter().copied())
                .filter(counts)
                .collect();
        }
        self.held.retain(|&vk| bound_vk_held(keys, mb, vk));
        &self.held
    }
}

static WHEEL_LATCH: Mutex<WheelLatch> = Mutex::new(WheelLatch::new());

/// `F5` temporarily overrides `keyboard_driving` back to on-foot bindings
/// (useful in scripted vehicle seats where the game expects normal prompts).
static FORCE_ON_FOOT_MODE: AtomicBool = AtomicBool::new(false);

fn normalize_unit_circle(x: f32, y: f32) -> (f32, f32) {
    let len = x.hypot(y);
    if len > 1.0 { (x / len, y / len) } else { (x, y) }
}

fn any_bound_vk_held(keys: &[KeyState], mb: u32, vks: &[u8]) -> bool {
    vks.iter().any(|&vk| bound_vk_held(keys, mb, vk))
}

#[cfg(test)]
fn eval_buttons(cfg: &Bindings, keys: &[KeyState], mb: u32, driving: bool, cinematic: bool) -> u32 {
    eval_buttons_in(cfg, keys, mb, driving, cinematic, false)
}

fn eval_buttons_in(
    cfg: &Bindings,
    keys: &[KeyState],
    mb: u32,
    driving: bool,
    cinematic: bool,
    quick_open: bool,
) -> u32 {
    eval_buttons_for_scheme(cfg, keys, mb, driving, cinematic, quick_open, active_on_foot_scheme())
}

fn eval_buttons_for_scheme(
    cfg: &Bindings,
    keys: &[KeyState],
    mb: u32,
    driving: bool,
    cinematic: bool,
    quick_open: bool,
    scheme: crate::vehicle::ControlScheme,
) -> u32 {
    let mut buttons = cfg
        .buttons
        .iter()
        .filter(|&&(vk, _)| !(driving && cfg.drive.claims(vk, cinematic, quick_open)) && bound_vk_held(keys, mb, vk))
        .fold(0u32, |all, &(_, bit)| all | bit);
    let isolated = if driving { cfg.drive.isolated_bits() } else { 0 };
    for &(vk, action) in &cfg.on_foot_buttons {
        let bit = on_foot_action_button(action, scheme, cfg.raw_default_layout);
        let allowed = !driving
            || (!cfg.drive.claims(vk, cinematic, quick_open)
                && ((bit & isolated) == 0
                    || (cinematic && cfg.drive.handbrake.iter().any(|&h| vk_matches(h, vk)))));
        if allowed && bound_vk_held(keys, mb, vk) {
            buttons |= bit;
        }
    }
    if cfg
        .focus_vks
        .iter()
        .any(|&vk| !(driving && cfg.drive.claims(vk, cinematic, quick_open)) && bound_vk_held(keys, mb, vk))
    {
        buttons |= LEFT_STICK | RIGHT_STICK;
    }
    if driving {
        let own = [
            (&cfg.drive.horn, LEFT_STICK),
            (&cfg.drive.radio, LEFT),
            (&cfg.drive.headlights, headlights_button()),
            (&cfg.drive.x, X),
            (&cfg.drive.right, RIGHT),
        ];
        for (vks, bit) in own {
            if any_bound_vk_held(keys, mb, vks) {
                buttons |= bit;
            }
        }
        if !quick_open && any_bound_vk_held(keys, mb, &cfg.drive.cinematic) {
            buttons |= B;
        }
        if !cinematic && any_bound_vk_held(keys, mb, &cfg.drive.handbrake) {
            buttons |= A;
        }
    } else if any_bound_vk_held(keys, mb, &cfg.melee_vks) {
        buttons |= melee_button();
    }
    buttons
}

#[allow(clippy::too_many_arguments)]
fn apply_driving_overrides(
    cfg: &Bindings,
    keys: &[KeyState],
    mb: u32,
    radial_wheel_active: bool,
    cinematic: bool,
    buttons: &mut u32,
    left_trigger: &mut f32,
    right_trigger: &mut f32,
    left_x: &mut f32,
    left_y: &mut f32,
) {
    let on = |vks: &[u8]| -> f32 { if any_bound_vk_held(keys, mb, vks) { 1.0 } else { 0.0 } };
    let drive = &cfg.drive;
    // In normal driving the triggers are the pedals and the drive-by key fires
    // RB, without Aim strobing the LB wheel; in Cinematic Camera, Aim / Shoot
    // stay LT / RT so `SPEED 1 / 2 / 3 [RMB] [LMB]` prompts work directly
    // alongside the pedals.
    // While the radial wheel is open, leave the on-foot LT / RT triggers
    // (Aim / Shoot) intact for cycling items inside a slot without letting the
    // pedals latch the triggers or the drive-by key fire RB.
    if !radial_wheel_active {
        if cinematic {
            *left_trigger = left_trigger.max(on(&drive.brake));
            *right_trigger = right_trigger.max(on(&drive.gas));
        } else {
            *left_trigger = on(&drive.brake);
            *right_trigger = on(&drive.gas);
            if any_bound_vk_held(keys, mb, &drive.fire) {
                *buttons |= RIGHT_SHOULDER;
            }
        }
    }
    *left_x = on(&drive.steer_right) - on(&drive.steer_left);
    *left_y = on(&drive.lean_forward) - on(&drive.lean_back);
}

/// The pad buttons the `menu_*` binds press.
fn menu_bits(menu: &MenuBinds, keys: &[KeyState], mb: u32) -> u32 {
    menu.buttons().into_iter().filter(|(vks, _)| any_bound_vk_held(keys, mb, vks)).fold(0, |all, (_, bit)| all | bit)
}

/// The pad buttons `aim_zoom_in` / `aim_zoom_out` press while aiming.
fn zoom_bits(cfg: &Bindings, keys: &[KeyState], mb: u32) -> u32 {
    let mut buttons = 0;
    if any_bound_vk_held(keys, mb, &cfg.zoom_in_vks) {
        buttons |= UP;
    }
    if any_bound_vk_held(keys, mb, &cfg.zoom_out_vks) {
        buttons |= DOWN;
    }
    buttons
}

/// Whether the wheel zooms: through a rifle scope (`scoped`), and with anything
/// else aimed (binoculars, other sights) while it is bound to the aim zoom.
fn wheel_zooms(cfg: &Bindings, enabled: bool, aim_zoom: bool, scoped: bool) -> bool {
    let bound = zoom_bits(cfg, &[], MB_WHEEL_UP | MB_WHEEL_DOWN) != 0;
    enabled && (scoped || (aim_zoom && bound))
}

/// The button a `super::scopezoom` press (1 wheel up, -1 wheel down) stands
/// for: the aim zoom bound to that wheel direction, else up in and down out.
fn wheel_zoom_bits(cfg: &Bindings, press: i32) -> u32 {
    let (wheel, default) = match press {
        1 => (MB_WHEEL_UP, UP),
        -1 => (MB_WHEEL_DOWN, DOWN),
        _ => return 0,
    };
    match zoom_bits(cfg, &[], MB_WHEEL_UP | MB_WHEEL_DOWN) {
        0 => default,
        _ => zoom_bits(cfg, &[], wheel),
    }
}

/// The `aim_zoom_*` keys' presses, and the keys and mouse buttons left for
/// gameplay. The wheel is not among the presses: `super::scopezoom` times them
/// while the wheel zooms (`wheel_zooming`), and else it stays gameplay's.
fn split_zoom(
    cfg: &Bindings,
    keys: &[KeyState],
    mb: u32,
    aim_zoom: bool,
    wheel_zooming: bool,
) -> (u32, (Vec<KeyState>, u32)) {
    let wheel = mb & (MB_WHEEL_UP | MB_WHEEL_DOWN);
    let mb = mb & !wheel;
    let left_over = if wheel_zooming { 0 } else { wheel };
    if !aim_zoom {
        return (0, (keys.to_vec(), mb | left_over));
    }
    let (kept, kept_mb) =
        strip_keys(keys, mb, |vk| cfg.zoom_in_vks.contains(&vk) || cfg.zoom_out_vks.contains(&vk));
    (zoom_bits(cfg, keys, mb), (kept, kept_mb | left_over))
}

/// Where the player is, for the binds that apply there only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MenuContext {
    /// No menu, or none that has binds of its own.
    None,
    /// A pause, shop or frontend menu: driving and flying stop.
    Menu,
    /// The phone, which leaves driving and walking as they are.
    Phone,
    /// The world map, which stops them too.
    Map,
    /// A game on a screen (`arcade_game`).
    Arcade,
}

fn menu_context(cfg: &Bindings, menu_controls: bool, ui: crate::mousehook::UiState, map_open: bool) -> MenuContext {
    if map_open {
        if menu_controls && cfg.map.any_keyboard() { MenuContext::Map } else { MenuContext::None }
    } else if !menu_controls {
        MenuContext::None
    } else if ui.menu {
        let any = cfg.menu.any() || (ui.menu_sideways && cfg.menu_side.any());
        if any { MenuContext::Menu } else { MenuContext::None }
    } else if ui.phone && (cfg.phone.any() || cfg.phone_side.any()) {
        MenuContext::Phone
    } else {
        MenuContext::None
    }
}

/// [`menu_context`], or the arcade game's where no menu is up.
fn key_context(cfg: &Bindings, menu_controls: bool, ui: crate::mousehook::UiState, map_open: bool) -> MenuContext {
    match menu_context(cfg, menu_controls, ui, map_open) {
        MenuContext::None if menu_controls && ui.arcade && !ui.menu && !map_open && (cfg.arcade.any() || cfg.arcade_dpad.any()) => MenuContext::Arcade,
        context => context,
    }
}

/// The game's stick dead zone, cleared radially for the puzzle drag (as the
/// mouse-look curve does) so a small drag already registers its direction.
const DRAG_DEAD_ZONE: f32 = 0.24;
/// Drags shorter than this (stick units) stay centered.
const DRAG_REST: f32 = 0.02;
const DEFAULT_DRAG_RANGE: f32 = 400.0;

/// `stick_drag_range` / `LARP_STICK_DRAG_RANGE`: mouse counts from the center
/// to a full stick (400 by default: about half an inch at 800 DPI).
static DRAG_RANGE_BITS: AtomicU32 = AtomicU32::new(0);
/// `flight_mouse` / `LARP_FLIGHT_MOUSE` (off by default): in the pilot's seat
/// (with flight keys bound) the mouse flies (pitch / roll on the left stick)
/// instead of turning the camera.
static FLIGHT_MOUSE: AtomicBool = AtomicBool::new(false);

/// Where the puzzle drag has put each stick (raw, before the dead-zone clear).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct DragSticks {
    left: Option<(f32, f32)>,
    right: Option<(f32, f32)>,
}

static DRAG: Mutex<DragSticks> = Mutex::new(DragSticks { left: None, right: None });

/// The stick's place after `dx`, `dy` mouse counts: `range` counts make a
/// full stick, mouse up is stick up (unless `invert_y`), and it stays inside
/// the unit circle, so circling the mouse turns the stick round its rim.
fn drag_step(pos: (f32, f32), dx: f32, dy: f32, range: f32, invert_y: bool) -> (f32, f32) {
    let y_sign = if invert_y { 1.0 } else { -1.0 };
    normalize_unit_circle(pos.0 + dx / range, pos.1 + dy * y_sign / range)
}

/// The stick a drag place gives the game: centered while short, else its
/// direction kept and its length lifted past the dead zone.
fn drag_output(pos: (f32, f32)) -> (f32, f32) {
    let len = pos.0.hypot(pos.1);
    if len < DRAG_REST {
        return (0.0, 0.0);
    }
    let out = DRAG_DEAD_ZONE + (1.0 - DRAG_DEAD_ZONE) * len.min(1.0);
    (pos.0 / len * out, pos.1 / len * out)
}

/// Advances one stick's drag: held, it starts at the center and follows the
/// mouse; released, it is gone (the stick recenters).
fn advance_drag(slot: &mut Option<(f32, f32)>, held: bool, dx: f32, dy: f32, range: f32, invert_y: bool) -> Option<(f32, f32)> {
    if !held {
        *slot = None;
        return None;
    }
    let pos = drag_step(slot.unwrap_or((0.0, 0.0)), dx, dy, range, invert_y);
    *slot = Some(pos);
    Some(drag_output(pos))
}

fn drag_range() -> f32 {
    match DRAG_RANGE_BITS.load(Ordering::Relaxed) {
        0 => DEFAULT_DRAG_RANGE,
        bits => f32::from_bits(bits),
    }
}

/// `eval_buttons` in the pilot's seat: keys bound to flying do that only, and
/// on-foot buttons whose pad bit is covered by a flight bind (e.g. `reload` -> B
/// while `flight_yaw_right` owns B) do not leak into aircraft controls.
fn eval_flight_buttons(cfg: &Bindings, keys: &[KeyState], mb: u32) -> u32 {
    let (keys, mb) = strip_keys(keys, mb, |vk| cfg.flight.claims(vk));
    let isolated = cfg.flight.isolated_bits();
    let mut buttons = cfg
        .buttons
        .iter()
        .filter(|&&(vk, _)| bound_vk_held(&keys, mb, vk))
        .fold(0u32, |all, &(_, bit)| all | bit);
    let scheme = active_on_foot_scheme();
    for &(vk, action) in &cfg.on_foot_buttons {
        let bit = on_foot_action_button(action, scheme, cfg.raw_default_layout);
        if (bit & isolated) == 0 && bound_vk_held(&keys, mb, vk) {
            buttons |= bit;
        }
    }
    if any_bound_vk_held(&keys, mb, &cfg.focus_vks) {
        buttons |= LEFT_STICK | RIGHT_STICK;
    }
    if (melee_button() & isolated) == 0 && any_bound_vk_held(&keys, mb, &cfg.melee_vks) {
        buttons |= melee_button();
    }
    buttons
}

/// The pilot's-seat keys on the pad the title's aircraft read (RT / LT
/// throttle or climb / descend, X / B yaw, the left stick pitch and roll, RB
/// fire, L3 the landing gear). Move keys that are not flight keys still move
/// the left stick; Shoot / Aim stay RT / LT unless a flight binding claims their key.
#[allow(clippy::too_many_arguments)]
fn apply_flight_overrides(
    cfg: &Bindings,
    keys: &[KeyState],
    mb: u32,
    buttons: &mut u32,
    left_trigger: &mut f32,
    right_trigger: &mut f32,
    left_x: &mut f32,
    left_y: &mut f32,
) {
    let f = &cfg.flight;
    let held = |vks: &[u8]| -> f32 { if any_bound_vk_held(keys, mb, vks) { 1.0 } else { 0.0 } };
    let free = |vks: &[u8]| -> f32 {
        if vks.iter().any(|&vk| !f.claims(vk) && bound_vk_held(keys, mb, vk)) { 1.0 } else { 0.0 }
    };
    *left_x = (held(&f.roll_right) - held(&f.roll_left) + free(&cfg.move_right) - free(&cfg.move_left)).clamp(-1.0, 1.0);
    *left_y = (held(&f.pitch_down) - held(&f.pitch_up) + free(&cfg.move_up) - free(&cfg.move_down)).clamp(-1.0, 1.0);
    *right_trigger = right_trigger.max(held(&f.throttle_up));
    *left_trigger = left_trigger.max(held(&f.throttle_down));
    // Aircraft scheme: yaw left / right are X / B, fire is RB, landing gear is L3.
    if held(&f.yaw_left) > 0.0 {
        *buttons |= X;
    }
    if held(&f.yaw_right) > 0.0 {
        *buttons |= B;
    }
    if held(&f.fire) > 0.0 {
        *buttons |= RIGHT_SHOULDER;
    }
    if held(&f.gear) > 0.0 {
        *buttons |= LEFT_STICK;
    }
}

/// Of a key axis and a mouse axis, the one pushed further.
fn stronger(key: f32, mouse: f32) -> f32 {
    if mouse.abs() > key.abs() { mouse } else { key }
}

/// Evaluates a trigger (`LT` or `RT`) from its keys. In the pilot's seat any
/// key claimed by `flight` (e.g. `flight_fire = Mouse1`) is suppressed here so
/// it does not bleed into throttle/brake.
fn trigger_for_seat(keys: &[KeyState], mb: u32, vks: &[u8], flying: bool, flight: &FlightBinds) -> f32 {
    let held = vks.iter().any(|&vk| !(flying && flight.claims(vk)) && bound_vk_held(keys, mb, vk));
    if held { 1.0 } else { 0.0 }
}

/// The right stick from the `look_*` keys, normalized to the unit circle so
/// diagonal minigame sweeps stay circular. While flying, any of them claimed
/// by a pilot-seat flight bind (e.g. `flight_pitch_down = I`) is excluded so
/// aircraft controls do not spin the camera.
fn look_keys_stick(look: &[Vec<u8>; 4], keys: &[KeyState], mb: u32, flying: bool, flight: &FlightBinds) -> (f32, f32) {
    let [up, down, left, right] = look.each_ref().map(|vks| trigger_for_seat(keys, mb, vks, flying, flight));
    normalize_unit_circle(right - left, up - down)
}

/// The prompts are those of a click of both sticks at once, the title's
/// Focus. The picture of a whole controller shows them with every other.
fn asks_for_focus(shown: &[&[larp_core::pad::PadControl]]) -> bool {
    use larp_core::pad::PadControl as C;
    let asks = |control: C| shown.contains(&[control].as_slice());
    asks(C::LeftStick) && asks(C::RightStick) && !asks(C::Menu)
}

fn quick_options_right_stick(
    direct_active: bool,
    captured: bool,
    can_open: bool,
    wheel_open: bool,
    on_foot: bool,
    quick_open: bool,
    toggled: u32,
    pressed_buttons: u32,
) -> bool {
    direct_active
        && captured
        && can_open
        && !wheel_open
        && (quick_open || (toggled & DOWN) != 0 || (on_foot && (pressed_buttons & DOWN) != 0))
}

pub(super) fn mnk_pad(keys: &[KeyState]) -> PadState {
    let cfg = load_config();
    let now = Instant::now();
    let direct_active = crate::mousehook::active();
    let captured = CAPTURED.load(Ordering::Relaxed);
    let map_open = crate::mapmouse::is_map_active();
    MAP_OPEN_HINT.store(map_open, Ordering::Relaxed);
    LAST_MAP_POLL_US.store(super::now(), Ordering::Release);
    #[cfg(windows)]
    if captured && (map_open || crate::settings::is_open()) {
        os_post_cursor_sync(capture_hwnd());
    }
    let menu_controls = MENU_CONTROLS.load(Ordering::Relaxed);
    let sprint_toggle = SPRINT_TOGGLE.load(Ordering::Relaxed);
    let shown = if captured || direct_active || !cfg.base.is_empty() || sprint_toggle || LMB_MELEE.load(Ordering::Relaxed) || !cfg.focus_vks.is_empty() || !cfg.wheel.quick_toggle.is_empty() || (menu_controls && (cfg.prompt.any() || cfg.menu.any() || cfg.phone.any() || cfg.phone_side.any() || cfg.arcade_dpad.any())) {
        larp_game::prompts::watch_shown_controls();
        larp_game::prompts::shown_controls()
    } else {
        Vec::new()
    };
    let mut ui = crate::mousehook::refresh_ui_state();
    correct_by_prompts(&mut ui, &shown);
    crate::vehicle::log_camera_changes();
    crate::vehicle::log_shown_prompts();
    let wheel_open = ui.radial_wheel;
    let context = key_context(&cfg, menu_controls, ui, map_open);
    let in_menu_ui = matches!(context, MenuContext::Menu | MenuContext::Phone | MenuContext::Map);
    let in_arcade = context == MenuContext::Arcade;
    let in_full_menu = matches!(context, MenuContext::Menu | MenuContext::Map);

    let wheel_raw = WHEEL_ACCUM.swap(0, Ordering::Relaxed);
    let moved_on = MENU_LATCH.lock().unwrap_or_else(|e| e.into_inner()).context != context;
    let (wheel_mb, _) = {
        let mut pulser = WHEEL_PULSER.lock().unwrap_or_else(|e| e.into_inner());
        // Notches still to come were meant for the screen before.
        if moved_on {
            pulser.reset();
        }
        pulser.push_delta(wheel_raw);
        pulser.step(now)
    };
    let raw_mb = if captured && !map_open {
        MOUSE_BUTTONS.load(Ordering::Relaxed) | wheel_mb
    } else {
        0
    };

    // Menu keys held across a menu opening or closing count on neither side.
    let (keys_l, mb_l) = MENU_LATCH.lock().unwrap_or_else(|e| e.into_inner()).update(
        context,
        &cfg,
        keys,
        raw_mb,
    );

    // LB held opens the weapon wheel; the radio and the vehicle menu show in
    // the same HUD component without it.
    let can_open = context == MenuContext::None && !ui.menu && !ui.phone && !map_open;
    let gameplay_camera_dominant = crate::vehicle::is_gameplay_camera_dominant();
    let look_camera_active =
        crate::mousehook::look_camera_polling() && gameplay_camera_dominant;
    let (stick_minigame_rs, stick_minigame_ls_in_car) = stick_minigame_mode(
        can_open,
        wheel_open,
        look_camera_active,
        crate::minigames::break_in_active(),
        crate::minigames::fishing_reel_active(),
        &shown,
    );

    let actual_seat = if in_full_menu {
        crate::vehicle::Seat::None
    } else {
        crate::vehicle::seat()
    };
    let on_foot = actual_seat == crate::vehicle::Seat::None;
    let force_on_foot = FORCE_ON_FOOT_MODE.load(Ordering::Relaxed);
    let seat = if !force_on_foot && (crate::vehicle::keyboard_driving() || cfg.flight.any()) {
        actual_seat
    } else {
        crate::vehicle::Seat::None
    };
    let driving = crate::vehicle::keyboard_driving()
        && seat == crate::vehicle::Seat::Driver
        && !stick_minigame_ls_in_car;
    let flying = cfg.flight.any() && seat == crate::vehicle::Seat::AircraftPilot;
    let flight_mouse = flying
        && captured
        && !map_open
        && FLIGHT_MOUSE.load(Ordering::Relaxed)
        && !any_bound_vk_held(&keys_l, mb_l, &cfg.flight.look);
    let diegetic_minigame = on_foot
        && context == MenuContext::None
        && !ui.menu
        && !ui.phone
        && !map_open
        && !wheel_open
        && crate::vehicle::minigame_input_active();
    let hotkeys_allowed = on_foot && !in_arcade && !ui.menu && !ui.phone && !map_open && !diegetic_minigame;
    let allow_vehicle_holster = can_open && !in_arcade && !on_foot;
    let direct_equip_ready = crate::weapon_equip::available();
    let unarmed_hotkey_ready = crate::vehicle::known_build_loaded();

    let in_vehicle = !on_foot;
    let interact_key = !cfg.prompt.presses[PromptKey::Interact as usize].is_empty();
    let quick_open = quick_buttons(&shown).is_some();
    let prompt_items_tab = items_tab(&shown);
    let weapons_definite = definite_weapons_tab(&shown);
    let loadout_prompt = crate::vehicle::loadout_prompt_active();
    let (
        weapons_held,
        radio_held,
        quick_toggled,
        partner_toggled,
        partner_was_on,
        partner_open,
        toggled,
        open_wheel,
        toggle_back_held,
    ) = {
        let mut wheels = WHEELS.lock().unwrap_or_else(|e| e.into_inner());
        let held = |vks: &[u8]| any_bound_vk_held(&keys_l, mb_l, vks);
        let was = wheels.open;
        let quick_was_on = wheels.quick.on;
        let partner_was_on = wheels.partner.on;
        let mut quick = wheels.quick.update(held(&cfg.wheel.quick_toggle), can_open, false, quick_open, now);
        // The partner menu shows different button subsets on foot vs on bikes/vehicles,
        // so it counts as open from the toggle press until an option, toggle, or UI Back closes it.
        let mut partner = wheels.partner.update(held(&cfg.wheel.partner_toggle), can_open, false, true, now);
        let toggle_back_held = wheels.dismiss_overlay_toggles(
            &cfg.ui_back_vks,
            &keys_l,
            mb_l,
            quick_was_on,
            partner_was_on,
        );
        quick &= wheels.quick.on;
        partner &= wheels.partner.on;
        let partner_open = can_open && !wheel_open && !quick_open && (partner || partner_menu_prompted(&shown));
        let toggle_down = !partner_open && held(&cfg.wheel.toggle);
        let was_on_items = wheels.items_tab_active || prompt_items_tab == Some(true);
        let weapons = if wheels.weapons.will_close_on(toggle_down)
            && !was_on_items
            && WEAPON_WHEEL_STATE.lock().unwrap_or_else(|e| e.into_inner()).cancel_to_opened()
        {
            wheels.weapons.cancel_delayed(now);
            true
        } else {
            wheels.weapons.update(
                toggle_down,
                can_open && !partner_open,
                prompts_lb(&shown)
                    && !loadout_prompt
                    && !(menu_controls && interact_key && interacts_by_lb(&shown)),
                wheel_open && was != OpenWheel::Radio,
                now,
            )
        };
        let radio = wheels.radio.update(
            held(&cfg.wheel.radio_toggle),
            can_open && in_vehicle && !partner_open,
            false,
            wheel_open && was != OpenWheel::Weapons,
            now,
        );
        let lb = weapons || cfg.buttons.iter().any(|&(vk, bit)| bit == LEFT_SHOULDER && bound_vk_held(&keys_l, mb_l, vk));
        wheels.open = match was {
            _ if !wheel_open => OpenWheel::None,
            OpenWheel::None if lb => OpenWheel::Weapons,
            OpenWheel::None => OpenWheel::Radio,
            _ => was,
        };
        // The weapon wheel fades out after LB is let go: it takes no more keys.
        let open = if wheels.open == OpenWheel::Weapons && !lb { OpenWheel::None } else { wheels.open };
        let toggled = [(weapons, LEFT_SHOULDER), (radio, LEFT), (quick, DOWN), (partner, RIGHT)]
            .into_iter()
            .fold(0, |bits, (held, bit)| if held { bits | bit } else { bits });
        (weapons, radio, quick, partner, partner_was_on, partner_open, toggled, open, toggle_back_held)
    };
    let (keys_l, mb_l) = strip_keys(&keys_l, mb_l, |vk| toggle_back_held.has_match(vk));
    let wheel_held =
        WHEEL_LATCH.lock().unwrap_or_else(|e| e.into_inner()).update(open_wheel, &cfg, &keys_l, mb_l).to_vec();
    let on_items = {
        let (keys, mb) = strip_keys(&keys_l, mb_l, |vk| wheel_held.contains(&vk));
        let category_down = cfg
            .wheel
            .items
            .0
            .iter()
            .any(|(vks, press)| *press == Press::Button(RIGHT_SHOULDER) && any_bound_vk_held(&keys, mb, vks));
        let mut wheels = WHEELS.lock().unwrap_or_else(|e| e.into_inner());
        wheels.update_items_tab(
            open_wheel == OpenWheel::Weapons,
            category_down,
            prompt_items_tab,
            weapons_definite,
            now,
        )
    };
    if weapons_held || radio_held {
        let (keys, mb) = strip_keys(&keys_l, mb_l, |vk| wheel_held.contains(&vk));
        let held = |vks: &[u8]| any_bound_vk_held(&keys, mb, vks);
        let mut wheels = WHEELS.lock().unwrap_or_else(|e| e.into_inner());
        if weapons_held {
            let close = held(&cfg.wheel.close);
            let chooses = held(&cfg.wheel.select) || cfg.wheel.slots.iter().any(|vks| held(vks));
            if close && !chooses && !on_items {
                WEAPON_WHEEL_STATE.lock().unwrap_or_else(|e| e.into_inner()).cancel_to_opened();
            }
            wheels.weapons.pick(close || chooses, !close && on_items, now);
        }
        if radio_held {
            wheels.radio.pick(held(&cfg.wheel.radio_close), false, now);
        }
    }

    show_slot_keys((open_wheel == OpenWheel::Weapons).then_some(&cfg.wheel.slots));

    let waink_active = {
        let down = any_bound_vk_held(&keys_l, mb_l, &cfg.waink_it_vks);
        WAINK_HOLD
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .update(down, can_open && !wheel_open && on_foot, now)
            .0
    };
    let cinematic = driving && crate::vehicle::is_cinematic_camera_active();
    let cinematic_alt = can_open
        && !wheel_open
        && !quick_open
        && crate::vehicle::is_cinematic_alt_camera_active();
    let (cinematic_exit_down, cinematic_exit_claim) = {
        let down = any_bound_vk_held(&keys_l, mb_l, &cfg.ui_back_vks);
        CINEMATIC_EXIT
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .update(down, cinematic_alt, now)
    };
    let can_prompt = on_foot || actual_seat == crate::vehicle::Seat::Passenger;
    if can_open && !wheel_open {
        let down = any_bound_vk_held(&keys_l, mb_l, &cfg.vitals_toggle_vks);
        if down && !VITALS_TOGGLE_HELD.swap(true, Ordering::Relaxed) {
            let on = toggle_always_show_vitals();
            tracing::info!(on, "hud: toggled vitals/objective display");
        } else if !down {
            VITALS_TOGGLE_HELD.store(false, Ordering::Relaxed);
        }
    } else {
        VITALS_TOGGLE_HELD.store(false, Ordering::Relaxed);
    }

    let weapon_extras = LMB_MELEE.load(Ordering::Relaxed) || ads_multiplier() != 1.0;
    let prompt_eval = menu_controls && cfg.prompt.any() && !map_open && !partner_open;
    let log_hud = crate::mousehook::log_hud();
    let aim_latch_on = on_foot && AIM_TOGGLE.load(Ordering::Relaxed) && LATCHES.lock().unwrap_or_else(|e| e.into_inner()).aim.on;
    let aiming = any_bound_vk_held(&keys_l, mb_l, &cfg.aim_vks) || aim_latch_on;
    let unarmed_state = if on_foot && (aiming || prompt_eval || weapon_extras || log_hud) {
        crate::vehicle::is_unarmed()
    } else {
        None
    };
    let mut prompted = if prompt_eval {
        let unarmed = unarmed_state == Some(true);
        let mut prompted = prompted_here(&shown, context, ui, can_prompt, aiming, unarmed);
        suppress_loadout_lb_interact(&mut prompted, loadout_prompt);
        // B stays on the menus' back key while the other prompts about the same thing come and go.
        let back = &mut prompted[PromptKey::UiBack as usize];
        if unarmed && context == MenuContext::None && PROMPTED_UI_BACK.load(Ordering::Relaxed) && still_back(&shown) {
            *back = Some(B);
        }
        PROMPTED_UI_BACK.store(back.is_some(), Ordering::Relaxed);
        apply_diegetic_minigame_prompts(&mut prompted, &shown, diegetic_minigame);
        prompted
    } else {
        [None; PROMPT_KEYS]
    };
    let triggers = PromptTriggers::new(&cfg, &keys_l, mb_l, &shown);
    let (prompt, prompt_active) = {
        let mut state = PROMPT_STATE.lock().unwrap_or_else(|e| e.into_inner());
        state.mask_occupied_prompts(&cfg, &keys_l, mb_l, &mut prompted, triggers);
        let press = state.update(&cfg.prompt, &keys_l, mb_l, prompted, triggers, now);
        (press, state.active_vks(prompted))
    };

    let (aim_keys_free, aim_mb_free) = strip_keys(&keys_l, mb_l, |vk| prompt.claims(&cfg.prompt, vk));
    let aiming_free = on_foot
        && !in_menu_ui
        && !in_arcade
        && !wheel_open
        && !map_open
        && !partner_open
        && (any_bound_vk_held(&aim_keys_free, aim_mb_free, &cfg.aim_vks) || aim_latch_on);
    let display_aim_zoom = aiming_free && unarmed_state == Some(false);
    let equipped_for_scope = if display_aim_zoom {
        crate::vehicle::equipped_weapon_hash()
    } else {
        None
    };
    let display_aim_scoped = equipped_for_scope.is_some_and(crate::vehicle::is_scoped_rifle);

    let arcade_dpad = {
        static STICK: Mutex<ArcadeStick> = Mutex::new(ArcadeStick { dpad: false });
        STICK.lock().unwrap_or_else(|e| e.into_inner()).dpad(in_arcade, &shown)
    };
    let menu_free_cam = {
        static FREE_CAM: Mutex<MenuFreeCam> = Mutex::new(MenuFreeCam { active: false });
        FREE_CAM.lock().unwrap_or_else(|e| e.into_inner()).update(ui.menu, &shown)
    };
    let display_situation = Situation {
        context,
        menu_sideways: ui.menu_sideways,
        menu_scrolls: ui.menu && asks_to_scroll(&shown),
        menu_free_cam,
        arcade_dpad,
        phone_sideways: phone_is_sideways(ui, &shown),
        phone_scrolls: ui.phone && asks_to_scroll(&shown),
        map_open,
        focus_tip: !map_open && asks_for_focus(&shown),
        wheel_open,
        open_wheel,
        wheel_items_tab: open_wheel == OpenWheel::Weapons && on_items,
        wheel_dpad_ud: open_wheel == OpenWheel::Weapons && wheel_dpad_ud_prompted(&shown),
        partner_open,
        can_open,
        in_vehicle,
        driving,
        cinematic,
        flying,
        aim_zoom: display_aim_zoom,
        aim_scoped: display_aim_scoped,
        slots_equip: hotkeys_allowed && direct_equip_ready,
        slot_holsters: (hotkeys_allowed && unarmed_hotkey_ready) || (allow_vehicle_holster && crate::weapon_equip::unarmed_available()),
        prompted,
        base: base_wanted(&cfg, &shown, driving),
    };
    let situation = {
        static LATCH: Mutex<BaseLatch> = Mutex::new(BaseLatch { down: 0, kept: 0 });
        let held = |&(_, &(vk, _)): &(usize, &(u8, u32))| bound_vk_held(&keys_l, mb_l, vk);
        let down = cfg.base.iter().enumerate().filter(held).fold(0, |all, (at, _)| all | 1 << at);
        let base = LATCH.lock().unwrap_or_else(|e| e.into_inner()).update(display_situation.base, down);
        Situation { base, ..display_situation }
    };
    if partner_toggled {
        WHEELS.lock().unwrap_or_else(|e| e.into_inner()).pick_partner_option(
            &cfg,
            &situation,
            &prompt,
            &wheel_held,
            &keys_l,
            mb_l,
            partner_was_on,
            now,
        );
    } else {
        WHEELS.lock().unwrap_or_else(|e| e.into_inner()).partner_ignore = VkSet::empty();
    }
    let mut occupied = occupied_for_display(
        &display_situation,
        &situation,
        &cfg,
        &prompt_active,
        &wheel_held,
        &keys_l,
        mb_l,
    );
    if quick_toggled || partner_toggled {
        for &vk in &cfg.ui_back_vks {
            if let Some(entry) = occupied.iter_mut().find(|(k, _)| *k == vk) {
                entry.1 = u32::MAX;
            } else {
                occupied.push((vk, u32::MAX));
            }
        }
    }
    if crate::mousehook::log_hud() {
        let extra = BaseAuditExtra {
            seat: actual_seat,
            aiming,
            unarmed: unarmed_state,
            diegetic_minigame,
            loadout_prompt,
            cinematic_alt,
            ui,
        };
        let mut audit = BASE_FALLBACK_AUDIT.lock().unwrap_or_else(|e| e.into_inner());
        audit.record_displayed(
            &display_situation,
            &cfg,
            &occupied,
            &keys_l,
            mb_l,
            &shown,
            extra,
            crate::vehicle::prompt_context_gen(),
        );
        audit.record_presses(&situation, &cfg, &prompt, &wheel_held, &keys_l, mb_l, &shown, extra);
    }
    let (shown_sit, shown_occupied) = DISPLAY_HOLD
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .resolve(display_situation, occupied, shown.is_empty(), now);
    show_prompt_keys(&cfg, shown_sit, shown_occupied);

    let claimed = |vk: u8| {
        situation.claims(&cfg, &prompt, &wheel_held, vk)
            || (cinematic_exit_claim && has_key(&cfg.ui_back_vks, vk))
    };
    let (keys_c, mb_c) = strip_keys(&keys_l, mb_l, claimed);
    let (keys_c, mb_c) = {
        let mut latches = LATCHES.lock().unwrap_or_else(|e| e.into_inner());
        let here = on_foot && can_open && !wheel_open && !diegetic_minigame;
        let moves = [&cfg.move_up, &cfg.move_down, &cfg.move_left, &cfg.move_right];
        if moves.iter().any(|vks| any_bound_vk_held(&keys_c, mb_c, vks)) {
            latches.moved = Some(now);
        }
        let scheme = active_on_foot_scheme();
        let sprint_keys = if cfg.raw_default_layout && scheme != crate::vehicle::ControlScheme::Classic {
            &cfg.crouch_vks
        } else {
            &cfg.sprint_vks
        };
        let sprint_uses_a = scheme == crate::vehicle::ControlScheme::Classic;
        let runs = latches.moved.is_some_and(|at| !past(at, SPRINT_PAUSE_MS, now));
        let sprints = sprint_toggle
            && here
            && (!sprint_uses_a || !shown.iter().any(|alternatives| alternatives.contains(&larp_core::pad::PadControl::A)));
        let aims = AIM_TOGGLE.load(Ordering::Relaxed) && here;
        let (keys, mb) = latches.aim.apply(&cfg.aim_vks, (aims, true), keys_c, mb_c);
        latches.sprint.apply(sprint_keys, (sprints, runs), keys, mb)
    };

    let aiming = on_foot && !in_menu_ui && !in_arcade && !wheel_open && !map_open && !partner_open && any_bound_vk_held(&keys_c, mb_c, &cfg.aim_vks);
    let unarmed = if on_foot && (weapon_extras || aiming) {
        unarmed_state.or_else(crate::vehicle::is_unarmed)
    } else {
        None
    };
    let aim_zoom = aiming && unarmed == Some(false);
    let scoped = aiming && equipped_for_scope.or_else(crate::vehicle::equipped_weapon_hash).is_some_and(crate::vehicle::is_scoped_rifle);
    // The wheel zooms by `super::scopezoom`, whose presses outlast a slow frame.
    let zooming = wheel_zooms(&cfg, SCOPE_WHEEL_ZOOM.load(Ordering::Relaxed), aim_zoom, scoped);
    if aiming {
        crate::vehicle::log_aimed_item(zooming);
    }
    if zooming {
        WHEEL_PULSER.lock().unwrap_or_else(|e| e.into_inner()).reset();
    }
    let (zoom, (keys_g, mb_g)) = split_zoom(&cfg, &keys_c, mb_c, aim_zoom, zooming);

    let pressed =
        situation.press(&cfg, &prompt, &wheel_held, toggled, (&keys_l, mb_l), (&keys_g, mb_g));
    let alt_rs_held = captured
        && !in_menu_ui
        && any_bound_vk_held(&keys_g, mb_g, &cfg.right_stick_mouse_vks)
        && !key_held(keys, 0x0D)
        && !key_held(keys, 0x09);
    let rs_mouse_held = (direct_active && alt_rs_held)
        || quick_options_right_stick(
            direct_active,
            captured,
            can_open,
            wheel_open,
            on_foot,
            quick_open,
            toggled,
            pressed.buttons,
        );
    let drag_ok = captured && !map_open && !in_menu_ui;
    let left_drag_held = drag_ok && any_bound_vk_held(&keys_g, mb_g, &cfg.left_drag_vks);
    let right_drag_held = (drag_ok && any_bound_vk_held(&keys_g, mb_g, &cfg.right_drag_vks))
        || (captured && context == MenuContext::Menu && any_bound_vk_held(&keys_l, mb_l, &cfg.menu.look))
        || (drag_ok
            && (stick_minigame_rs
                || alt_uses_right_drag(alt_rs_held, can_open, wheel_open, gameplay_camera_dominant, &shown)));
    let mouse_on_pad = rs_mouse_held || left_drag_held || right_drag_held || flight_mouse;
    let was_on_pad = RIGHT_STICK_MOUSE_ACTIVE.swap(mouse_on_pad, Ordering::Relaxed);
    if mouse_on_pad != was_on_pad {
        crate::mousehook::clear_motion();
        if mouse_on_pad {
            RAW_DX.store(0, Ordering::Relaxed);
            RAW_DY.store(0, Ordering::Relaxed);
        }
    }

    let PadState { mut buttons, mut left_trigger, mut right_trigger, mut left_x, mut left_y, .. } = pressed;
    if waink_active {
        buttons |= UP;
    }
    if cinematic_exit_down {
        buttons |= DOWN;
    }
    if zooming {
        let press = SCOPE_ZOOM.lock().unwrap_or_else(|e| e.into_inner()).poll(wheel_raw, super::now());
        buttons |= wheel_zoom_bits(&cfg, press);
    } else {
        SCOPE_ZOOM.lock().unwrap_or_else(|e| e.into_inner()).reset();
    }
    buttons |= zoom;

    let wheel_mouse_enabled = WEAPON_WHEEL_MOUSE.load(Ordering::Relaxed);
    let (holster_lb, wheel_stick) = {
        let mut wheel = WEAPON_WHEEL_STATE.lock().unwrap_or_else(|e| e.into_inner());
        let wants_weapon = wheel_open
            || wheel.was_open
            || wheel.asked.is_some()
            || (on_foot && cfg.wheel.slots.iter().any(|vks| any_bound_vk_held(&keys_l, mb_l, vks)))
            || (allow_vehicle_holster
                && any_bound_vk_held(&keys_l, mb_l, &cfg.wheel.slots[usize::from(UNARMED_SECTOR)]));
        let (weapon, selected, live) = if wants_weapon {
            (
                crate::vehicle::equipped_weapon_hash(),
                crate::vehicle::selected_weapon_hash(),
                crate::weapon_equip::live_table(),
            )
        } else {
            (None, None, None)
        };
        let out = wheel.update(
            &cfg.wheel,
            WheelInput {
                keys: &keys_l,
                mb: mb_l,
                open: wheel_open,
                lb: open_wheel == OpenWheel::Weapons,
                allow_hotkeys: hotkeys_allowed,
                allow_vehicle_holster,
                direct: direct_equip_ready,
                direct_unarmed: crate::weapon_equip::unarmed_available(),
                cycle_slots: WHEEL_SLOT_CYCLE.load(Ordering::Relaxed),
                keep_armed: aiming || left_trigger > 0.5 || right_trigger > 0.5,
                live,
                mouse_enabled: wheel_mouse_enabled,
                reverse: WHEEL_SCROLL_REVERSE.load(Ordering::Relaxed),
                on_foot,
                items_tab: if open_wheel == OpenWheel::Weapons {
                    Some(on_items)
                } else {
                    prompt_items_tab
                },
                weapon,
                selected,
                now,
            },
        );
        if let Some(item) = wheel.equip_request.take() {
            crate::weapon_equip::request(item);
        }
        if let Some(item) = wheel.prefer_request.take() {
            crate::weapon_equip::prefer(item);
        }
        if std::mem::take(&mut wheel.unarmed_request) {
            crate::weapon_equip::request_unarmed();
        }
        out
    };
    let adapter = SchemeAdapter::current(&cfg);
    let on_foot_play = on_foot && !in_menu_ui && !in_arcade && !map_open;
    if holster_lb {
        buttons |= adapter.swap_buttons(LEFT_SHOULDER, on_foot_play, false);
    }

    let map = crate::mapmouse::pad();
    buttons |= map.buttons;
    if map.left_trigger {
        left_trigger = 1.0;
    }
    if map.right_trigger {
        right_trigger = 1.0;
    }

    let extras_on_foot = weapon_extras && on_foot;
    let shoots = any_bound_vk_held(&[], mb_g, &cfg.shoot_vks);
    let may_punch = {
        static LATCH: Mutex<PunchLatch> = Mutex::new(PunchLatch { taken: false, choice: None });
        let taken = prompt.both || click_is_taken(&shown, melee_button()) || diegetic_minigame;
        LATCH.lock().unwrap_or_else(|e| e.into_inner()).may_punch(shoots, taken, offers_choice(&shown), now)
    };
    apply_lmb_melee(
        extras_on_foot && !in_menu_ui && !in_arcade && !diegetic_minigame && may_punch,
        wheel_open,
        shoots,
        LMB_MELEE.load(Ordering::Relaxed),
        unarmed,
        &mut buttons,
    );
    ARMED_AIMING.store(
        extras_on_foot && !in_menu_ui && !wheel_open && unarmed == Some(false) && left_trigger > 0.5,
        Ordering::Relaxed,
    );

    let dx = RAW_DX.swap(0, Ordering::Relaxed) as f32;
    let dy = RAW_DY.swap(0, Ordering::Relaxed) as f32;
    let sens = camera_look_sensitivity();
    let invert_y = INVERT_Y.load(Ordering::Relaxed);
    let invert_y_drag = effective_invert_y(&INVERT_Y_DRAG_BITS, invert_y);
    let invert_y_flight = effective_invert_y(&INVERT_Y_FLIGHT_BITS, invert_y);
    let (left_drag, right_drag) = {
        let mut d = DRAG.lock().unwrap_or_else(|e| e.into_inner());
        let range = drag_range();
        // When both sticks are dragging (e.g. manual left-stick drag during an
        // automatic right-stick minigame), hold the right stick steady in place
        // instead of knocking it off its sweet spot.
        let (rdx, rdy) = if left_drag_held { (0.0, 0.0) } else { (dx, dy) };
        (
            advance_drag(&mut d.left, left_drag_held, dx, dy, range, invert_y_drag),
            advance_drag(&mut d.right, right_drag_held, rdx, rdy, range, invert_y_drag),
        )
    };
    // With the direct camera (LARP_MOUSE_CAMERA=direct) live, the mouse turns the camera
    // itself (`mousehook`), not the stick; in menus, the map, the weapon wheel, and while
    // holding `right_stick_mouse` (Alt) for minigames it stays here. Keys steering the
    // weapon wheel take the stick from the mouse.
    let (mut rx, mut ry) = if let Some(ws) = wheel_stick {
        ws
    } else if let Some(r) = right_drag {
        r
    } else if left_drag.is_some() {
        (0.0, 0.0)
    } else if flight_mouse {
        let (mx, my) = smooth_mouse_stick(dx, dy, sens, invert_y_flight);
        left_x = stronger(left_x, mx);
        left_y = stronger(left_y, my);
        (0.0, 0.0)
    } else if !rs_mouse_held && crate::mousehook::camera_live() {
        (0.0, 0.0)
    } else {
        smooth_mouse_stick(dx, dy, sens, invert_y)
    };
    if wheel_open && wheel_stick.is_none() {
        WEAPON_WHEEL_STATE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .note_mouse_stick(rx, ry);
    }

    if rx == 0.0 && ry == 0.0 {
        (rx, ry) = look_keys_stick(&cfg.look, &keys_g, mb_g, flying, &cfg.flight);
    }
    if (pressed.right_x, pressed.right_y) != (0.0, 0.0) {
        (rx, ry) = (pressed.right_x, pressed.right_y);
    }

    if (stick_minigame_rs || stick_minigame_ls_in_car) && left_drag.is_none() {
        (left_x, left_y) = normalize_unit_circle(left_x, left_y);
    }
    if !driving && !flying && any_bound_vk_held(&keys_g, mb_g, &cfg.walk_vks) {
        let scale = walk_scale();
        (left_x, left_y) = walk_stick(left_x, left_y, scale);
    }
    if let Some(l) = left_drag {
        (left_x, left_y) = l;
    }
    if on_foot_play && !wheel_open && !left_drag_held && !right_drag_held && !rs_mouse_held {
        adapter.swap_sticks(&mut left_x, &mut left_y, &mut rx, &mut ry);
    }

    PadState {
        buttons,
        left_trigger,
        right_trigger,
        left_x,
        left_y,
        right_x: rx,
        right_y: ry,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static MOUSE_TEST_LOCK: Mutex<()> = Mutex::new(());

    fn ks(vk: u8) -> KeyState {
        KeyState {
            virtual_key: vk,
            ..Default::default()
        }
    }

    #[test]
    fn ini_parses_with_utf8_bom_comments_and_sections() {
        let raw = "\u{FEFF}sensitivity = 2.5 ; fast\r\n[Controls]\r\njump = E # remap jump\r\nsprint = LSHIFT\r\n";
        let map = parse_ini_text(raw);
        assert_eq!(map.get("sensitivity").map(String::as_str), Some("2.5"));
        assert_eq!(map.get("jump").map(String::as_str), Some("E"));
        assert_eq!(map.get("sprint").map(String::as_str), Some("LSHIFT"));
    }

    #[test]
    fn modifier_vks_match_left_and_right_host_keys() {
        // Host reports VK_LSHIFT (0xA0), VK_RCONTROL (0xA3), VK_LMENU (0xA4)
        let keys = [ks(0xA0), ks(0xA3), ks(0xA4)];
        assert!(key_held(&keys, 0x10), "generic SHIFT must match VK_LSHIFT");
        assert!(key_held(&keys, 0xA0), "explicit LSHIFT must match VK_LSHIFT");
        assert!(!key_held(&keys, 0xA1), "explicit RSHIFT must not match VK_LSHIFT");
        assert!(key_held(&keys, 0x11), "generic CTRL must match VK_RCONTROL");
        assert!(key_held(&keys, 0x12), "generic ALT must match VK_LMENU");
    }

    fn default_bindings() -> Bindings {
        build_bindings(&HashMap::new())
    }

    /// The Enhanced PC preset with the lines of `ini` over it.
    fn enhanced(ini: &str) -> Bindings {
        let mut entries = preset_entries(Profile::Enhanced);
        entries.extend(parse_ini_text(ini));
        build_bindings(&entries)
    }

    fn keys_of(
        bound: &[(larp_core::pad::PadControl, Vec<u8>)],
        control: larp_core::pad::PadControl,
    ) -> Vec<u8> {
        bound
            .iter()
            .find(|(c, _)| *c == control)
            .map(|(_, keys)| keys.clone())
            .unwrap_or_default()
    }

    #[test]
    fn prompts_get_the_keys_that_drive_each_control() {
        use larp_core::pad::PadControl as C;
        let bound = play_keys_of(&default_bindings());
        // Issue #62: the prompts named the stand-in pad's keys (Y, X, C, F, ...)
        // while mouse & keyboard reads these.
        assert_eq!(keys_of(&bound, C::Y), vec![b'F']);
        assert_eq!(keys_of(&bound, C::X), vec![0x20]);
        assert_eq!(keys_of(&bound, C::A), vec![0x10, 0x0D]);
        assert_eq!(keys_of(&bound, C::Right), vec![b'E', 0x27, b'4', VK_WHEEL_DOWN]);
        assert_eq!(keys_of(&bound, C::LeftStick), vec![0x11]);
        assert_eq!(keys_of(&bound, C::RightStick), vec![b'C', 0x04]);
        assert_eq!(keys_of(&bound, C::LeftShoulder), vec![0x09, 0x05]);
        assert_eq!(keys_of(&bound, C::RightTrigger), vec![0x01, b'X']);
        assert_eq!(keys_of(&bound, C::LeftTrigger), vec![0x02, b'Z']);
        assert_eq!(keys_of(&bound, C::LeftStickUp), vec![b'W']);
        // The mouse is the right stick: no keys, so its prompts stay a stick.
        assert!(keys_of(&bound, C::RightStickUp).is_empty());
    }

    #[test]
    fn a_key_bound_twice_to_one_control_is_listed_once() {
        use larp_core::pad::PadControl as C;
        let mut cfg = default_bindings();
        cfg.buttons.push((b'F', Y));
        cfg.shoot_vks = vec![0x01];
        let bound = play_keys_of(&cfg);
        assert_eq!(keys_of(&bound, C::Y), vec![b'F']);
        assert_eq!(keys_of(&bound, C::RightTrigger), vec![0x01]);
    }

    #[test]
    fn parse_vk_supports_extended_keys() {
        assert_eq!(parse_vk("SHIFT"), Some(0x10));
        assert_eq!(parse_vk("LSHIFT"), Some(0xA0));
        assert_eq!(parse_vk("RCTRL"), Some(0xA3));
        assert_eq!(parse_vk("F5"), Some(0x74));
        assert_eq!(parse_vk("NUM0"), Some(0x60));
        assert_eq!(parse_vk("0x45"), Some(0x45));
    }

    #[test]
    fn vk_name_round_trips_with_parse_vk() {
        for vk in [
            b'W', b'E', b'0', b'9', 0x20, 0x10, 0x11, 0x12, 0x09, 0x0D, 0x1B, 0x08, 0x25, 0x26,
            0x27, 0x28, 0x14, 0x2D, 0x2E, 0x24, 0x23, 0x21, 0x22, 0x70, 0x7B, 0x60, 0x69, 0xBD,
            0xBB, 0xBC, 0xBE, 0xBF, 0xBA, 0xDB, 0xDD, 0xDC, 0xC0, 0xDE,
        ] {
            let name = vk_name(vk);
            assert_eq!(parse_vk(&name), Some(vk), "round-trip failed for {vk:#x} ({name})");
        }
    }

    #[test]
    fn first_controls_save_creates_a_missing_file_and_preserves_an_unread_file() {
        let dir = std::env::temp_dir().join(format!("larp-controls-first-save-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("controls.ini");
        let stale = dir.join(format!("controls.ini.{}.0.new", std::process::id()));
        std::fs::write(&stale, "interrupted save").unwrap();
        save_atomic(&path, "jump = E", false).unwrap();
        assert_eq!(std::fs::read_to_string(&stale).unwrap(), "interrupted save");
        // Another writer won after our complete first save was staged.
        let other = dir.join("other.new");
        std::fs::write(&other, "invert_y = 1").unwrap();
        assert!(publish_new(&other, &path).is_err());
        assert!(save_atomic(&path, "invert_y = 1", false).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "jump = E");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn editing_controls_keeps_the_utf8_bom_and_updates_the_first_key_once() {
        let raw = "\u{FEFF}invert_y = off\r\njump = E\r\ninvert_y = on\r\n";
        let edited = upsert_ini_key(raw, "invert_y", &[], "0");
        assert_eq!(edited, "\u{FEFF}invert_y = 0\r\njump = E\r\n");
        assert_eq!(remove_ini_keys(&edited, &["jump"]), "\u{FEFF}invert_y = 0\r\n");
    }

    #[test]
    fn editing_a_later_key_keeps_one_utf8_bom_on_the_first_line() {
        let raw = "\u{FEFF}jump = E\r\ninvert_y = off\r\n";
        let edited = upsert_ini_key(raw, "invert_y", &[], "1");
        assert_eq!(edited, "\u{FEFF}jump = E\r\ninvert_y = 1\r\n");
        assert_eq!(remove_ini_keys(&edited, &["invert_y"]), "\u{FEFF}jump = E\r\n");
    }

    #[test]
    fn upsert_ini_key_preserves_comments_and_deduplicates_aliases() {
        let raw = "# User comment\n[Controls]\na = Shift\nsensitivity = 1.5\njump = Space\n";
        let updated = upsert_ini_key(raw, "sprint", &["a"], "Ctrl");
        assert!(updated.contains("# User comment"));
        assert!(updated.contains("[Controls]"));
        assert!(updated.contains("sprint = Ctrl"));
        assert!(!updated.contains("a = Shift"));
        assert!(updated.contains("sensitivity = 1.5"));
        let parsed = parse_ini_text(&updated);
        assert_eq!(parsed.get("sprint").map(String::as_str), Some("Ctrl"));
        assert!(!parsed.contains_key("a"));
    }

    #[test]
    fn unbound_value_clears_control_binding() {
        let map = parse_ini_text("jump = none\nsprint = unbound\nshoot_key = none\n");
        let b = bindings_of(&map);
        assert!(!b.buttons.iter().any(|&(_, bit)| bit == X));
        assert!(!b.buttons.iter().any(|&(vk, bit)| bit == A && vk == 0x10));
        assert_eq!(b.shoot_vks, [0x01], "the click still shoots");
    }

    #[test]
    fn focus_presses_ls_and_rs_and_mouse4_override_suppresses_default_lb() {
        // Default: CapsLock presses LS + RS, while Mouse4 keeps default LB.
        let def = build_bindings(&HashMap::new());
        assert_eq!(eval_buttons(&def, &[ks(0x14)], 0, false, false), LEFT_STICK | RIGHT_STICK);
        assert_eq!(eval_buttons(&def, &[], MB_X1, false, false), LEFT_SHOULDER);

        // Rebound to Mouse4: Mouse4 presses LS + RS only (does not also trigger LB).
        let map = parse_ini_text("focus = Mouse4\n");
        let b = bindings_of(&map);
        assert_eq!(eval_buttons(&b, &[], MB_X1, false, false), LEFT_STICK | RIGHT_STICK);
        assert_eq!(eval_buttons(&b, &[], MB_X2, false, false), RIGHT_SHOULDER);
        assert_eq!(parse_vk("Mouse4"), Some(0x05));
        assert_eq!(parse_vk("Mouse5"), Some(0x06));
        assert_eq!(vk_name(0x05), "Mouse4");
        assert_eq!(vk_name(0x06), "Mouse5");
    }

    #[test]
    fn melee_alias_and_mouse_button_trigger_binds() {
        assert_eq!(parse_vk("Mouse1"), Some(0x01));
        assert_eq!(parse_vk("LMB"), Some(0x01));
        assert_eq!(parse_vk("Mouse2"), Some(0x02));
        assert_eq!(vk_name(0x01), "Mouse1");
        assert_eq!(vk_name(0x02), "Mouse2");
        // `melee = Mouse4`: Mouse4 presses X (melee), not the LB fallback.
        let map = parse_ini_text("melee = Mouse4\n");
        let b = bindings_of(&map);
        assert_eq!(eval_buttons(&b, &[], MB_X1, false, false), X);
        // `rt = Mouse4`: Mouse4 is claimed by the trigger, no LB fallback.
        let map = parse_ini_text("rt = Mouse4\n");
        let b = bindings_of(&map);
        assert_eq!(b.shoot_vks, [0x05]);
        assert_eq!(eval_buttons(&b, &[], MB_X1, false, false), 0);
    }

    #[test]
    fn driving_space_maps_to_a_handbrake_without_on_foot_binding() {
        let cfg = default_bindings();
        let buttons = eval_buttons(&cfg, &[ks(0x20)], 0, true, false);
        assert_ne!(buttons & A, 0, "Space should press A handbrake while driving");
        assert_eq!(buttons & X, 0, "Space must not also trigger on-foot X binding");
    }

    #[test]
    fn driving_rmb_does_not_strobe_lb_while_lmb_fires_rb() {
        let cfg = default_bindings();
        let (mut buttons, mut lt, mut rt, mut ly) = (0u32, 1.0, 0.0, 0.0);
        apply_driving_overrides(&cfg, &[], MB_RIGHT, false, false, &mut buttons, &mut lt, &mut rt, &mut 0.0, &mut ly);
        assert_eq!(buttons & LEFT_SHOULDER, 0, "RMB must not press LB while driving");
        assert_eq!(lt, 0.0, "RMB must not apply brake trigger in keyboard driving");

        apply_driving_overrides(&cfg, &[], MB_LEFT, false, false, &mut buttons, &mut lt, &mut rt, &mut 0.0, &mut ly);
        assert_ne!(buttons & RIGHT_SHOULDER, 0, "LMB should press RB while driving");

        let mut wheel_buttons = 0u32;
        apply_driving_overrides(&cfg, &[], MB_LEFT, true, false, &mut wheel_buttons, &mut lt, &mut rt, &mut 0.0, &mut ly);
        assert_eq!(
            wheel_buttons & RIGHT_SHOULDER,
            0,
            "LMB must not press RB while the radial wheel is open"
        );

        // In Cinematic Camera, RMB / LMB stay LT / RT for Auto Drive speed controls.
        let (mut cin_buttons, mut cin_lt, mut cin_rt, mut cin_ly) = (0u32, 1.0, 1.0, 0.0);
        apply_driving_overrides(&cfg, &[], MB_LEFT | MB_RIGHT, false, true, &mut cin_buttons, &mut cin_lt, &mut cin_rt, &mut 0.0, &mut cin_ly);
        assert_eq!((cin_buttons, cin_lt, cin_rt), (0, 1.0, 1.0));
    }

    #[test]
    fn driving_radial_wheel_keeps_mouse_triggers_without_ws_latching() {
        let cfg = default_bindings();

        let (mut buttons, mut lt, mut rt, mut ly) = (0u32, 1.0, 0.0, 0.0);
        apply_driving_overrides(&cfg, &[], MB_RIGHT, true, false, &mut buttons, &mut lt, &mut rt, &mut 0.0, &mut ly);
        assert_eq!((buttons, lt, rt), (0, 1.0, 0.0));

        let (mut buttons, mut lt, mut rt, mut ly) = (0u32, 0.0, 1.0, 0.0);
        apply_driving_overrides(&cfg, &[], MB_LEFT, true, false, &mut buttons, &mut lt, &mut rt, &mut 0.0, &mut ly);
        assert_eq!((buttons, lt, rt), (0, 0.0, 1.0));

        let ws = [ks(b'W'), ks(b'S')];
        for cinematic in [false, true] {
            let (mut buttons, mut lt, mut rt, mut ly) = (0u32, 0.0, 0.0, 0.0);
            apply_driving_overrides(&cfg, &ws, 0, true, cinematic, &mut buttons, &mut lt, &mut rt, &mut 0.0, &mut ly);
            assert_eq!((buttons, lt, rt), (0, 0.0, 0.0));
        }
    }

    #[test]
    fn driving_preserves_gas_brake_and_motorcycle_lean() {
        let cfg = default_bindings();
        let keys = [ks(b'W'), ks(0xA0)];
        let mut buttons = eval_buttons(&cfg, &keys, 0, true, false);
        let (mut lt, mut rt, mut ly) = (0.0, 0.0, 0.0);
        apply_driving_overrides(&cfg, &keys, 0, false, false, &mut buttons, &mut lt, &mut rt, &mut 0.0, &mut ly);
        assert_eq!((lt, rt, ly), (0.0, 1.0, 1.0));
        assert_eq!(buttons & A, 0, "Shift lean should suppress on-foot A binding");
    }

    #[test]
    fn driving_handbrake_sends_a_normally_and_yields_to_x_in_cinematic_mode() {
        let mut cfg = default_bindings();
        cfg.buttons.push((b'G', X));
        let space = [ks(0x20)];
        // On foot: Space remains X.
        assert_eq!(eval_buttons(&cfg, &space, 0, false, false), X);
        // Normal driving: Space becomes A (Handbrake) and suppresses X.
        assert_eq!(eval_buttons(&cfg, &space, 0, true, false), A);
        // Normal driving with secondary X key held simultaneously: keeps both A and X.
        let space_and_g = [ks(0x20), ks(b'G')];
        assert_eq!(eval_buttons(&cfg, &space_and_g, 0, true, false), A | X);
        // Cinematic camera in vehicle: Space yields back to X (Enable Auto Drive).
        assert_eq!(eval_buttons(&cfg, &space, 0, true, true), X);
        // Mouse4 bound to handbrake: stays LB on foot, pulls pure handbrake (A) while driving.
        let mut mb_cfg = default_bindings();
        mb_cfg.drive.handbrake = vec![0x05];
        assert_eq!(eval_buttons(&mb_cfg, &[], MB_X1, false, false), LEFT_SHOULDER);
        assert_eq!(eval_buttons(&mb_cfg, &[], MB_X1, true, false), A);
    }

    #[test]
    fn auto_center_mode_and_mouse_camera_parse_aliases() {
        assert_eq!(AutoCenterMode::parse("auto"), Some(AutoCenterMode::Auto));
        assert_eq!(AutoCenterMode::parse("pc"), Some(AutoCenterMode::Auto));
        assert_eq!(AutoCenterMode::parse("0"), Some(AutoCenterMode::Off));
        assert_eq!(AutoCenterMode::parse("off"), Some(AutoCenterMode::Off));
        assert_eq!(AutoCenterMode::parse("1"), Some(AutoCenterMode::On));
        assert_eq!(AutoCenterMode::parse("true"), Some(AutoCenterMode::On));
        assert_eq!(AutoCenterMode::parse("invalid"), None);

        assert_eq!(parse_mouse_camera("direct"), Some(true));
        assert_eq!(parse_mouse_camera("native"), Some(true));
        assert_eq!(parse_mouse_camera("1"), Some(true));
        assert_eq!(parse_mouse_camera("stick"), Some(false));
        assert_eq!(parse_mouse_camera("emulated"), Some(false));
        assert_eq!(parse_mouse_camera("no"), Some(false));
        assert_eq!(parse_mouse_camera("0"), Some(false));
        assert_eq!(parse_mouse_camera("bogus"), None);

        assert_eq!(normalize_unit_circle(1.0, 0.0), (1.0, 0.0));
        let (dx, dy) = normalize_unit_circle(1.0, 1.0);
        assert!((dx.hypot(dy) - 1.0).abs() < 1e-5);
    }

    #[test]
    fn walk_key_is_unbound_by_default_and_read_from_controls_ini() {
        let none = bindings_of(&parse_ini_text("sprint = SHIFT\n"));
        if std::env::var("LARP_WALK_KEY").is_err() {
            assert!(none.walk_vks.is_empty());
        }
        let cfg = bindings_of(&parse_ini_text("walk = G, Mouse4\n"));
        assert_eq!(cfg.walk_vks, vec![b'G', 0x05]);
        let off = bindings_of(&parse_ini_text("walk = none\n"));
        assert!(off.walk_vks.is_empty());
    }

    fn preset_map(p: Profile) -> HashMap<String, String> {
        preset_entries(p)
    }

    #[test]
    fn profile_of_a_file_without_the_key_keeps_existing_files_working() {
        // No file / no binding keys: the built-in Modern PC default.
        assert_eq!(infer_profile(&parse_ini_text("sensitivity = 2.0\n")), Profile::Modern);
        // Bindings from before profiles: Custom, nothing is rewritten.
        assert_eq!(infer_profile(&parse_ini_text("sprint = Ctrl\n")), Profile::Custom);
        // A file that holds exactly the Classic PC layout is recognised as it.
        assert_eq!(infer_profile(&preset_map(Profile::Classic)), Profile::Classic);
    }

    #[test]
    fn profile_key_is_believed_only_while_bindings_match() {
        let mut classic = preset_map(Profile::Classic);
        classic.insert("profile".to_owned(), "classic".to_owned());
        assert_eq!(infer_profile(&classic), Profile::Classic);
        classic.insert("jump".to_owned(), "J".to_owned());
        assert_eq!(infer_profile(&classic), Profile::Custom, "one edited binding");
        let mut modern = HashMap::new();
        modern.insert("profile".to_owned(), "modern".to_owned());
        assert_eq!(infer_profile(&modern), Profile::Modern);
        modern.insert("sprint".to_owned(), "Ctrl".to_owned());
        assert_eq!(infer_profile(&modern), Profile::Custom);
        // Custom stays Custom even if the bindings equal a preset.
        let mut custom = preset_map(Profile::Classic);
        custom.insert("profile".to_owned(), "custom".to_owned());
        assert_eq!(infer_profile(&custom), Profile::Custom);
    }

    #[test]
    fn switching_profile_replaces_bindings_and_keeps_options() {
        let mut text = "# my file\nsensitivity = 2.5\nsprint = Ctrl\nA = Shift\nlb = Q\nprofile = custom\n".to_owned();
        let mut entries = parse_ini_text(&text);
        apply_profile_to(&mut text, &mut entries, Profile::Custom, Profile::Classic);
        let parsed = parse_ini_text(&text);
        assert_eq!(parsed, entries, "text and entries agree");
        assert_eq!(parsed.get("sensitivity").map(String::as_str), Some("2.5"));
        assert_eq!(parsed.get("sprint").map(String::as_str), Some("SPACE, ENTER"));
        assert_eq!(parsed.get("crouch").map(String::as_str), Some("SHIFT"));
        assert!(!parsed.contains_key("a") && !parsed.contains_key("lb"));
        assert_eq!(parsed.get("profile").map(String::as_str), Some("classic"));
        assert!(text.contains("# my file"));
        assert_eq!(infer_profile(&parsed), Profile::Classic);

        apply_profile_to(&mut text, &mut entries, Profile::Classic, Profile::Modern);
        let parsed = parse_ini_text(&text);
        assert_eq!(parsed.get("profile").map(String::as_str), Some("modern"));
        assert!(!parsed.contains_key("jump") && !parsed.contains_key("horn"));
        assert_eq!(parsed.get("sensitivity").map(String::as_str), Some("2.5"));
        assert_eq!(infer_profile(&parsed), Profile::Modern);
        // Modern is exactly the default bindings.
        assert_eq!(build_bindings(&parsed), build_bindings(&HashMap::new()));

        // Custom, with nothing kept, starts as a copy of the preset.
        let mut text = "jump = J\n".to_owned();
        let mut entries = parse_ini_text(&text);
        apply_profile_to(&mut text, &mut entries, Profile::Modern, Profile::Custom);
        assert_eq!(parse_ini_text(&text).get("jump").map(String::as_str), Some("J"));
        assert_eq!(infer_profile(&parse_ini_text(&text)), Profile::Custom);
    }

    /// What `Reset` wrote before files had a `format` line.
    const EARLIER_RESET: &str = "move_up = W\nmove_down = S\nmove_left = A\nmove_right = D\nsprint = Shift\njump = Space\n\
        reload = R\nenter_vehicle = F\ninteract = E\nweapon_wheel = Tab\ncover = Q\ncrouch = Ctrl\nlook_behind = C\n\
        focus = CapsLock\nmenu = Esc\nview = V\ndpad_up = Up\ndpad_down = Down\ndpad_left = Left\ndpad_right = Right\n\
        shoot_key = X\naim_key = Z\nhandbrake = Space\nright_stick_mouse = Alt\n";
    /// The Classic PC preset as files had it then.
    const EARLIER_CLASSIC: &str = "move_up = W\nmove_down = S\nmove_left = A\nmove_right = D\nwalk = G\nsprint = SPACE\n\
        jump = MOUSE3, B\ncrouch = SHIFT\nreload = CTRL\nenter_vehicle = F, E\ninteract = none\nweapon_wheel = TAB\n\
        cover = Q\nlook_behind = C\nfocus = CAPSLOCK\nconfirm = ENTER\ncancel = BACKSPACE\nview = V, M\nmenu = ESC\n\
        pause = P\nmap = none\ndpad_up = UP, T\ndpad_down = DOWN\ndpad_left = LEFT\ndpad_right = RIGHT\naim_key = Z\n\
        shoot_key = X\nhandbrake = SPACE\nright_stick_mouse = ALT\nhorn = G\nradio_wheel = Q\nheadlights = H\n\
        left_stick_drag = MOUSE4\nright_stick_drag = MOUSE5\nflight_throttle_up = W, NUMADD\n\
        flight_throttle_down = S, NUMSUBTRACT\nflight_yaw_left = A, NUM7\nflight_yaw_right = D, NUM9\n\
        flight_pitch_down = NUM8, I\nflight_pitch_up = NUM5, K\nflight_roll_left = NUM4, J\nflight_roll_right = NUM6, L\n\
        flight_fire = SPACE, NUM0\nflight_gear = G\n";

    #[test]
    fn files_from_before_the_format_line_keep_their_profile_and_keys() {
        for (ini, profile) in [(EARLIER_RESET, Profile::Modern), (EARLIER_CLASSIC, Profile::Classic)] {
            for line in ["", &format!("profile = {}\n", profile.as_str())] {
                let mut text = format!("{ini}{line}");
                let mut entries = parse_ini_text(&text);
                assert_eq!(infer_profile(&entries), profile);
                assert!(upgrade_format(&mut text, &mut entries));
                assert_eq!(parse_ini_text(&text), entries, "text and entries agree");
                assert_eq!(build_bindings(&entries), build_bindings(&preset_entries(profile)), "{profile:?}");
                assert_eq!(infer_profile(&entries), profile, "after the upgrade");
                assert!(!upgrade_format(&mut text, &mut entries), "once");
                assert!(EARLIER_NAMES.iter().all(|name| !entries.contains_key(*name)));
            }
        }
        // A key the player had cleared or moved keeps what stood in for it out.
        let b = bindings_of(&parse_ini_text("confirm = none\ncancel = G\npause = F5\nshoot_key = Mouse5\ndpad_up = 2\n"));
        let press = |vk: u8| eval_buttons(&b, &[ks(vk)], 0, false, false);
        assert_eq!([0x0D, b'G', 0x08, 0x74, b'2', b'1'].map(press), [0, B, 0, MENU, UP, UP]);
        assert_eq!(eval_buttons(&b, &[], MB_X2, false, false), 0, "Mouse5 shoots and no longer takes cover");
        assert_eq!(b.shoot_vks, [0x06]);
    }

    #[test]
    fn custom_keys_come_back_after_a_preset() {
        let mut text = "# mine\nprofile = custom\nformat = 2\njump = J\nscreenshot = F9\n".to_owned();
        let mut entries = parse_ini_text(&text);
        let mine = build_bindings(&entries);
        apply_profile_to(&mut text, &mut entries, Profile::Custom, Profile::Enhanced);
        assert_eq!(entries.get("custom.jump").map(String::as_str), Some("J"));
        assert_eq!(infer_profile(&parse_ini_text(&text)), Profile::Enhanced, "what is kept is not in use");
        // From preset to preset it stays kept.
        apply_profile_to(&mut text, &mut entries, Profile::Enhanced, Profile::Classic);
        assert_eq!(entries.get("custom.jump").map(String::as_str), Some("J"));
        assert_eq!(build_bindings(&entries).hotkeys.screenshot, [0x78], "a hotkey is no preset's");
        apply_profile_to(&mut text, &mut entries, Profile::Classic, Profile::Custom);
        assert_eq!(parse_ini_text(&text), entries, "text and entries agree");
        assert_eq!(build_bindings(&entries), mine);
        assert!(!entries.keys().any(|k| k.starts_with(KEPT_PREFIX)), "{entries:?}");
        assert!(text.starts_with("# mine\n"));
    }

    #[test]
    fn classic_preset_only_uses_known_binding_keys_and_valid_keys() {
        let names = binding_key_names();
        for &(k, v) in Profile::Classic.preset() {
            assert!(names.contains(&k), "{k} is not a binding key");
            if !v.eq_ignore_ascii_case("none") {
                for part in v.split(',') {
                    assert!(parse_vk(part.trim()).is_some(), "{k} = {v}: bad key {part}");
                }
            }
        }
        assert_ne!(build_bindings(&preset_map(Profile::Classic)), build_bindings(&HashMap::new()));
    }

    #[test]
    fn horn_and_radio_keys_act_only_in_a_vehicle() {
        let mut b = default_bindings();
        b.drive.horn = vec![b'G'];
        b.drive.radio = vec![b'Q'];
        // On foot: Q is cover (RB), G does nothing.
        assert_eq!(eval_buttons(&b, &[ks(b'Q')], 0, false, false), RIGHT_SHOULDER);
        assert_eq!(eval_buttons(&b, &[ks(b'G')], 0, false, false), 0);
        // Driving: G is the horn (LS), Q is D-pad Left (radio / vehicle menu), not cover (RB).
        assert_eq!(eval_buttons(&b, &[ks(b'G')], 0, true, false), LEFT_STICK);
        assert_eq!(eval_buttons(&b, &[ks(b'Q')], 0, true, false), LEFT);
        b.drive.headlights = vec![b'H'];
        // On foot H does nothing; driving, H is headlights (B).
        assert_eq!(eval_buttons(&b, &[ks(b'H')], 0, false, false), 0);
        assert_eq!(eval_buttons(&b, &[ks(b'H')], 0, true, false), B);
    }

    #[test]
    fn classic_preset_keys_emit_the_titles_default_pad_actions() {
        let b = build_bindings(&preset_map(Profile::Classic));
        let press = |vk: u8| eval_buttons(&b, &[ks(vk)], 0, false, false);
        // Shift runs (L3), it does not jump (A).
        assert_eq!(press(0x10), LEFT_STICK);
        // Space jumps (A), it does not melee (X).
        assert_eq!(press(0x20), A);
        // Ctrl crouches (B).
        assert_eq!(press(0x11), B);
        // F / E interact or enter (Y), not D-pad Right.
        assert_eq!(press(b'F'), Y);
        assert_eq!(press(b'E'), Y);
        // R is unbound (no reload button); Q is cover (RB); C looks behind (R3).
        assert_eq!(press(b'R'), 0);
        assert_eq!(press(b'Q'), RIGHT_SHOULDER);
        assert_eq!(press(b'C'), RIGHT_STICK);
        // Tab is the loadout / holster (LB); CapsLock is focus (LS+RS).
        assert_eq!(press(0x09), LEFT_SHOULDER);
        assert_eq!(press(0x14), LEFT_STICK | RIGHT_STICK);
        // Keyboard B and Mouse3 are melee (X).
        assert_eq!(press(b'B'), X);
        assert_eq!(eval_buttons(&b, &[], MB_MIDDLE, false, false), X);
        // In a vehicle: Space handbrake is A (same button), G horn, Q D-pad Left, H headlights.
        assert_eq!(eval_buttons(&b, &[ks(0x20)], 0, true, false), A);
        assert_eq!(eval_buttons(&b, &[ks(b'G')], 0, true, false), LEFT_STICK);
        assert_eq!(eval_buttons(&b, &[ks(b'Q')], 0, true, false), LEFT);
        assert_eq!(eval_buttons(&b, &[ks(b'H')], 0, true, false), B);
        // On foot G walks (no pad button) and H is only headlights in a vehicle.
        assert_eq!(press(b'G'), 0);
        assert_eq!(press(b'H'), 0);
    }

    #[test]
    fn walk_stick_keeps_direction_and_shortens() {
        let (x, y) = walk_stick(1.0, 1.0, 0.4);
        assert!((x.hypot(y) - 0.4).abs() < 1e-5);
        assert!((x - y).abs() < 1e-6);
        let (x, y) = walk_stick(0.0, -1.0, 0.4);
        assert!(x.abs() < 1e-6 && (y + 0.4).abs() < 1e-6);
        assert_eq!(walk_stick(0.0, 0.0, 0.4), (0.0, 0.0));
    }

    #[test]
    fn ads_sensitivity_scales_only_while_aiming_armed() {
        assert!((effective_look_sensitivity(0.8, 0.5, false) - 0.8).abs() < 1e-6);
        assert!((effective_look_sensitivity(0.8, 0.5, true) - 0.4).abs() < 1e-6);
    }

    #[test]
    fn discard_motion_clears_armed_aiming_so_look_sensitivity_stays_at_the_base() {
        let _guard = MOUSE_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        ARMED_AIMING.store(true, Ordering::Relaxed);
        discard_motion();
        assert!(!ARMED_AIMING.load(Ordering::Relaxed));
    }

    #[test]
    fn lmb_melee_only_on_foot_unarmed_and_when_on() {
        let run = |on_foot, wheel, mb, enabled, unarmed| {
            let mut b = 0;
            apply_lmb_melee(on_foot, wheel, any_bound_vk_held(&[], mb, &[0x01]), enabled, unarmed, &mut b);
            b & X != 0
        };
        assert!(run(true, false, MB_LEFT, true, Some(true)));
        assert!(!run(true, false, MB_LEFT, false, Some(true)));
        assert!(!run(true, false, MB_LEFT, true, Some(false)));
        assert!(!run(true, false, MB_LEFT, true, None));
        assert!(!run(false, false, MB_LEFT, true, Some(true)));
        assert!(!run(true, true, MB_LEFT, true, Some(true)));
        assert!(!run(true, false, MB_RIGHT, true, Some(true)));
    }

    #[test]
    fn reset_text_leaves_walk_to_the_environment() {
        assert!(!parse_ini_text(&default_controls_ini_text()).contains_key("walk"));
    }

    #[test]
    fn numpad_arithmetic_vk_names_round_trip() {
        for (vk, raw) in [
            (0x6A, "NUM*"),
            (0x6B, "NUMADD"),
            (0x6D, "NUMSUBTRACT"),
            (0x6E, "NUM."),
            (0x6F, "NUM/"),
        ] {
            assert_eq!(parse_vk(raw), Some(vk));
            assert_eq!(parse_vk(&vk_name(vk)), Some(vk));
        }
    }

    #[test]
    fn modern_default_binds_no_flight_or_drag_keys() {
        let b = build_bindings(&HashMap::new());
        assert!(!b.flight.any());
        assert!(b.left_drag_vks.is_empty() && b.right_drag_vks.is_empty());
        // The Modern PC profile is still a file that binds nothing.
        assert_eq!(infer_profile(&HashMap::new()), Profile::Modern);
        let mut modern = HashMap::new();
        modern.insert("profile".to_owned(), "modern".to_owned());
        assert_eq!(with_preset_additions(&modern, Profile::Modern), modern);
    }

    #[test]
    fn classic_preset_flies_with_expected_keys_and_the_numpad() {
        let b = build_bindings(&preset_map(Profile::Classic));
        let f = &b.flight;
        assert_eq!(f.throttle_up, vec![b'W', 0x6B]);
        assert_eq!(f.throttle_down, vec![b'S', 0x6D]);
        assert_eq!(f.yaw_left, vec![b'A', 0x67]);
        assert_eq!(f.yaw_right, vec![b'D', 0x69]);
        assert_eq!(f.pitch_down, vec![0x68, b'I']);
        assert_eq!(f.pitch_up, vec![0x65, b'K']);
        assert_eq!(f.roll_left, vec![0x64, b'J']);
        assert_eq!(f.roll_right, vec![0x66, b'L']);
        assert_eq!(f.fire, vec![0x20, 0x60]);
        assert_eq!(f.gear, vec![b'G']);
        // No key does two flight actions.
        let all: Vec<u8> = f.all().collect();
        let mut unique = all.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(all.len(), unique.len(), "a key is bound to two flight actions: {all:?}");
        assert_eq!(b.left_drag_vks, vec![0x05]);
        assert_eq!(b.right_drag_vks, vec![0x06]);
        for k in PRESET_ADDITIONS {
            assert!(Profile::Classic.preset().iter().any(|&(n, _)| n == *k), "{k} is not in the preset");
            assert!(CONTROLS.iter().any(|m| m.key == *k && m.default_text == "none"), "{k}: unbound by default");
        }
    }

    #[test]
    fn a_classic_file_from_before_the_flight_keys_stays_classic_and_takes_them() {
        // The user's file: profile = classic with the layout as it shipped.
        let mut old = preset_map(Profile::Classic);
        for k in PRESET_ADDITIONS {
            old.remove(*k);
        }
        old.insert("profile".to_owned(), "classic".to_owned());
        assert_eq!(infer_profile(&old), Profile::Classic);
        let filled = with_preset_additions(&old, Profile::Classic);
        assert_eq!(filled.get("flight_pitch_down").map(String::as_str), Some("NUM8, I"));
        assert_eq!(filled.get("left_stick_drag").map(String::as_str), Some("MOUSE4"));
        // Without the profile line, the old exact layout is Classic PC too.
        old.remove("profile");
        assert_eq!(infer_profile(&old), Profile::Classic);
        // An edited old binding is still Custom; additions are not forced on Custom.
        old.insert("jump".to_owned(), "J".to_owned());
        assert_eq!(infer_profile(&old), Profile::Custom);
        assert!(!build_bindings(&with_preset_additions(&old, Profile::Custom)).flight.any());
        // A flight key the user cleared is respected (not refilled): Custom.
        let mut cleared = preset_map(Profile::Classic);
        cleared.insert("profile".to_owned(), "classic".to_owned());
        cleared.insert("flight_pitch_down".to_owned(), "none".to_owned());
        assert_eq!(infer_profile(&cleared), Profile::Custom);
    }

    #[test]
    fn stock_classic_flight_bindings_upgrade_and_custom_bindings_stay() {
        let mut stock = preset_map(Profile::Classic);
        for &(key, value) in PREVIOUS_CLASSIC_FLIGHT {
            stock.insert(key.to_owned(), value.to_owned());
        }
        stock.insert("profile".to_owned(), "classic".to_owned());

        let run_upgrade = |entries: &mut HashMap<String, String>| {
            let mut text: String = entries.iter().map(|(k, v)| format!("{k} = {v}\n")).collect();
            let profile = infer_profile(entries);
            let upgraded = upgrade_classic_profile(profile, &mut text, entries);
            (profile, upgraded, text)
        };

        // 1. Custom edit on a flight key turns the profile Custom and is never overwritten.
        let mut custom = stock.clone();
        custom.insert("flight_pitch_up".to_owned(), "T".to_owned());
        let (p, n, _) = run_upgrade(&mut custom);
        assert_eq!((p, n), (Profile::Custom, 0));
        assert_eq!(bindings_of(&custom).flight.pitch_up, vec![b'T']);

        // 2. Compact alias edit is also recognized as Custom and preserved.
        let mut compact_custom = stock.clone();
        compact_custom.remove("flight_pitch_up");
        compact_custom.insert("flightpitchup".to_owned(), "T".to_owned());
        let (p, n, _) = run_upgrade(&mut compact_custom);
        assert_eq!((p, n), (Profile::Custom, 0));
        assert_eq!(bindings_of(&compact_custom).flight.pitch_up, vec![b'T']);

        // 3. Stock previous Classic flight layout upgrades ALL 8 keys cleanly, stays Classic,
        //    has zero duplicate keys, and deduplicates legacy compact aliases.
        stock.remove("flight_throttle_up");
        stock.insert("flightthrottleup".to_owned(), "NUMADD".to_owned());
        let (p, n, text) = run_upgrade(&mut stock);
        assert_eq!(p, Profile::Classic);
        assert_eq!(n, PREVIOUS_CLASSIC_FLIGHT.len());
        assert!(!stock.contains_key("flightthrottleup"), "stale alias should be deduplicated");
        assert!(!text.contains("flightthrottleup"), "stale alias should be replaced in INI");
        assert_eq!(infer_profile(&stock), Profile::Classic);
        assert_eq!(build_bindings(&stock), build_bindings(&preset_map(Profile::Classic)));
        let all: Vec<u8> = build_bindings(&stock).flight.all().collect();
        let mut uniq = all.clone();
        uniq.sort_unstable();
        uniq.dedup();
        assert_eq!(all.len(), uniq.len(), "no key double-bound after upgrade: {all:?}");
    }

    #[test]
    fn enhanced_preset_drives_with_the_keyboard_unless_told_otherwise() {
        use Profile::{Classic, Custom, Enhanced, Modern};
        for (file, env, base, on) in [
            (None, None, Enhanced, true),
            (None, None, Modern, false),
            (None, None, Classic, false),
            (Some("0"), None, Enhanced, false),
            (Some("1"), None, Modern, true),
            (Some("0"), Some("1"), Enhanced, false),
            (None, Some("0"), Enhanced, false),
            (None, Some(" 1 "), Modern, true),
            (None, Some(""), Enhanced, true),
        ] {
            assert_eq!(keyboard_driving_from(file, env, base), on, "{file:?} {env:?} {base:?}");
        }
        // Choosing the preset is enough, and a rebound key does not end it.
        let (mut text, mut entries) = (String::new(), HashMap::new());
        apply_profile_to(&mut text, &mut entries, Modern, Enhanced);
        assert!(!entries.contains_key("keyboard_driving"));
        assert_eq!((entries["drive_gas"].as_str(), entries["drive_brake"].as_str()), ("W", "S"));
        entries.insert("custom_base".to_owned(), "enhanced".to_owned());
        assert!(keyboard_driving_from(None, None, preset_behind(Custom, &entries)));
    }

    #[test]
    fn switching_to_modern_removes_flight_and_drag_keys() {
        let mut text = "sensitivity = 2.0\nflight_pitch_down = NUM8\nleft_stick_drag = MOUSE4\nprofile = classic\n".to_owned();
        let mut entries = parse_ini_text(&text);
        apply_profile_to(&mut text, &mut entries, Profile::Classic, Profile::Modern);
        let parsed = parse_ini_text(&text);
        assert!(!parsed.contains_key("flight_pitch_down"));
        assert!(!parsed.contains_key("left_stick_drag"));
        assert_eq!(parsed.get("sensitivity").map(String::as_str), Some("2.0"));
        apply_profile_to(&mut text, &mut entries, Profile::Modern, Profile::Classic);
        let parsed = parse_ini_text(&text);
        assert_eq!(parsed.get("flight_roll_right").map(String::as_str), Some("NUM6, L"));
        assert_eq!(infer_profile(&parsed), Profile::Classic);
    }

    fn fly(b: &Bindings, keys: &[KeyState], mb: u32) -> (u32, f32, f32, f32, f32) {
        let mut buttons = eval_flight_buttons(b, keys, mb);
        let (mut lt, mut rt) = (0.0, 0.0);
        let mut lx = 0.0;
        let mut ly = 0.0;
        apply_flight_overrides(b, keys, mb, &mut buttons, &mut lt, &mut rt, &mut lx, &mut ly);
        (buttons, lt, rt, lx, ly)
    }

    #[test]
    fn pilot_seat_keys_map_to_title_pad_flight_controls() {
        let b = build_bindings(&preset_map(Profile::Classic));
        // Pitch and roll stay independent of throttle.
        for vk in [0x68, b'I'] {
            assert_eq!(fly(&b, &[ks(vk)], 0), (0, 0.0, 0.0, 0.0, 1.0));
        }
        for vk in [0x65, b'K'] {
            assert_eq!(fly(&b, &[ks(vk)], 0), (0, 0.0, 0.0, 0.0, -1.0));
        }
        for vk in [0x64, b'J'] {
            assert_eq!(fly(&b, &[ks(vk)], 0), (0, 0.0, 0.0, -1.0, 0.0));
        }
        for vk in [0x66, b'L'] {
            assert_eq!(fly(&b, &[ks(vk)], 0), (0, 0.0, 0.0, 1.0, 0.0));
        }
        // Yaw sends the title's rudder buttons with the left stick centered.
        for vk in [b'A', 0x67] {
            assert_eq!(fly(&b, &[ks(vk)], 0), (X, 0.0, 0.0, 0.0, 0.0));
        }
        for vk in [b'D', 0x69] {
            assert_eq!(fly(&b, &[ks(vk)], 0), (B, 0.0, 0.0, 0.0, 0.0));
        }
        for vk in [b'W', 0x6B] {
            assert_eq!(fly(&b, &[ks(vk)], 0), (0, 0.0, 1.0, 0.0, 0.0));
        }
        for vk in [b'S', 0x6D] {
            assert_eq!(fly(&b, &[ks(vk)], 0), (0, 1.0, 0.0, 0.0, 0.0));
        }
        // Takeoff: keep W held and pull up with either pitch key, no mouse buttons.
        for vk in [0x65, b'K'] {
            assert_eq!(fly(&b, &[ks(b'W'), ks(vk)], 0), (0, 0.0, 1.0, 0.0, -1.0));
        }
        // Helicopter: climb and pitch forward together, without mouse input.
        assert_eq!(fly(&b, &[ks(b'W'), ks(b'I')], 0), (0, 0.0, 1.0, 0.0, 1.0));
        assert_eq!(fly(&b, &[ks(b'S'), ks(b'I')], 0), (0, 1.0, 0.0, 0.0, 1.0));
        // Space / Num0 fire (RB), it does not jump / handbrake (A).
        for vk in [0x20, 0x60] {
            assert_eq!(fly(&b, &[ks(vk)], 0).0, RIGHT_SHOULDER);
        }
        // G landing gear (L3), not walk.
        assert_eq!(fly(&b, &[ks(b'G')], 0).0, LEFT_STICK);
        // LMB / RMB keep RT / LT (the triggers mnk_pad sets are not cleared).
        let (mut buttons, mut lt, mut rt, mut lx, mut ly) = (0, 1.0, 1.0, 0.0, 0.0);
        apply_flight_overrides(&b, &[], MB_LEFT | MB_RIGHT, &mut buttons, &mut lt, &mut rt, &mut lx, &mut ly);
        assert_eq!((lt, rt), (1.0, 1.0));
        // Diagonals: nose up + roll right together.
        let (_, _, _, lx, ly) = fly(&b, &[ks(0x65), ks(0x66)], 0);
        assert_eq!((lx, ly), (1.0, -1.0));
        // The key and its numpad twin together do not double the stick.
        assert_eq!(fly(&b, &[ks(b'I'), ks(0x68)], 0).4, 1.0);
    }

    #[test]
    fn flight_keys_win_over_their_on_foot_button_and_free_move_keys_still_steer() {
        // Custom: Num8 also bound to D-pad Up, W left as a move key only.
        let b = bindings_of(&parse_ini_text(
            "dpad_up = NUM8\nflight_pitch_down = NUM8\nflight_yaw_left = Q\n",
        ));
        let (buttons, _, rt, _, ly) = fly(&b, &[ks(0x68)], 0);
        assert_eq!(buttons & UP, 0, "Num8 flies, it does not press D-pad Up");
        assert_eq!(ly, 1.0);
        assert_eq!(rt, 0.0);
        // Q is yaw (X), not cover (RB); W still pushes the left stick.
        assert_eq!(fly(&b, &[ks(b'Q')], 0).0, X);
        assert_eq!(fly(&b, &[ks(b'W')], 0).4, 1.0);
        // Off the pilot seat nothing changes: Num8 is D-pad Up, Q is cover.
        assert_eq!(eval_buttons(&b, &[ks(0x68)], 0, false, false), UP);
        assert_eq!(eval_buttons(&b, &[ks(b'Q')], 0, false, false), RIGHT_SHOULDER);
    }

    #[test]
    fn flight_keys_accept_compact_camelcase_spelling() {
        let b = bindings_of(&parse_ini_text("FlightPitchDown = Num8\nflightyawleft = Q\nFlightFire = Mouse4, Space\nflightgear = G\n"));
        assert_eq!(b.flight.pitch_down, vec![0x68]);
        assert_eq!(b.flight.yaw_left, vec![b'Q']);
        assert_eq!(parse_vk("NumAdd"), Some(0x6B));
        assert_eq!(vk_name(0x6D), "NumSubtract");
        assert_eq!(b.flight.fire, vec![0x05, 0x20]);
        assert_eq!(b.flight.gear, vec![b'G']);
        // Flying with a fire key: Space does not also jump, and Mouse4 is not LB.
        assert_eq!(fly(&b, &[ks(0x20)], 0).0, RIGHT_SHOULDER);
        assert_eq!(fly(&b, &[], MB_X1).0, RIGHT_SHOULDER);
    }

    #[test]
    fn puzzle_drag_holds_its_place_and_turns_round_the_rim() {
        let range = 400.0;
        // 200 counts right: half a stick, held while the mouse rests.
        let p = drag_step((0.0, 0.0), 200.0, 0.0, range, false);
        assert!((p.0 - 0.5).abs() < 1e-6 && p.1 == 0.0);
        assert_eq!(drag_step(p, 0.0, 0.0, range, false), p);
        // Mouse up (negative counts) is stick up; invert_y flips it.
        assert!(drag_step((0.0, 0.0), 0.0, -400.0, range, false).1 > 0.99);
        assert!(drag_step((0.0, 0.0), 0.0, -400.0, range, true).1 < -0.99);
        // Pushed past the rim it stays on the unit circle and turns with the mouse.
        let rim = drag_step((0.0, 0.0), 4000.0, 0.0, range, false);
        assert!((rim.0 - 1.0).abs() < 1e-6);
        let turned = drag_step(rim, 0.0, -400.0, range, false);
        assert!((turned.0.hypot(turned.1) - 1.0).abs() < 1e-5);
        assert!(turned.1 > 0.5, "moving up at the right rim turns it upward");
        // Output: tiny drags rest, others clear the dead zone keeping the angle.
        assert_eq!(drag_output((0.01, 0.0)), (0.0, 0.0));
        let o = drag_output((0.1, 0.1));
        assert!((o.0 - o.1).abs() < 1e-6 && o.0.hypot(o.1) > DRAG_DEAD_ZONE);
        let full = drag_output((1.0, 0.0));
        assert!((full.0 - 1.0).abs() < 1e-6);
    }

    #[test]
    fn puzzle_drag_recenters_on_release_and_starts_from_the_center() {
        let mut slot = None;
        assert!(advance_drag(&mut slot, true, 400.0, 0.0, 400.0, false).is_some());
        let held = advance_drag(&mut slot, true, 0.0, 0.0, 400.0, false).unwrap();
        assert!((held.0 - 1.0).abs() < 1e-5 && held.1 == 0.0, "held where the mouse left it");
        assert_eq!(advance_drag(&mut slot, false, 50.0, 0.0, 400.0, false), None);
        assert_eq!(slot, None);
        let again = advance_drag(&mut slot, true, 0.0, 0.0, 400.0, false);
        assert_eq!(again, Some((0.0, 0.0)), "a new hold starts centered");
    }

    #[test]
    fn side_buttons_bound_to_a_drag_do_not_press_lb_rb_or_show_in_prompts() {
        let b = build_bindings(&preset_map(Profile::Classic));
        assert_eq!(eval_buttons(&b, &[], MB_X1, false, false), 0);
        assert_eq!(eval_buttons(&b, &[], MB_X2, false, false), 0);
        use larp_core::pad::PadControl as C;
        let bound = play_keys_of(&b);
        assert!(!keys_of(&bound, C::LeftShoulder).contains(&0x05));
        assert!(!keys_of(&bound, C::RightShoulder).contains(&0x06));
        // Modern PC default: the side buttons are still LB / RB.
        let d = default_bindings();
        assert_eq!(eval_buttons(&d, &[], MB_X1, false, false), LEFT_SHOULDER);
        assert_eq!(eval_buttons(&d, &[], MB_X2, false, false), RIGHT_SHOULDER);
    }

    #[cfg(windows)]
    #[test]
    fn settings_menu_keys_release_capture_and_others_do_not() {
        use windows_sys::Win32::UI::WindowsAndMessaging as wm;
        let menu = default_bindings().hotkeys.settings_menu;
        assert!(is_settings_hotkey_message(wm::WM_KEYDOWN, 0x70, &menu));
        assert!(is_settings_hotkey_message(wm::WM_SYSKEYDOWN, 0x70, &menu));
        assert!(is_settings_hotkey_message(wm::WM_KEYDOWN, 0x79, &menu));
        assert!(is_settings_hotkey_message(wm::WM_SYSKEYDOWN, 0x79, &menu));
        assert!(!is_settings_hotkey_message(wm::WM_KEYDOWN, 0x72, &menu));
        assert!(!is_settings_hotkey_message(wm::WM_KEYDOWN, 0x78, &menu));
        assert!(!is_settings_hotkey_message(wm::WM_KEYUP, 0x70, &menu));
        // Rebound to F10 and Left Shift: F1 is free; window messages report Shift as 0x10.
        let rebound = [0x79, 0xA0];
        assert!(!is_settings_hotkey_message(wm::WM_KEYDOWN, 0x70, &rebound));
        assert!(is_settings_hotkey_message(wm::WM_KEYDOWN, 0x79, &rebound));
        assert!(is_settings_hotkey_message(wm::WM_KEYDOWN, 0x10, &rebound));
    }

    #[test]
    fn settings_menu_and_perf_overlay_keys_are_rebindable_keyboard_keys() {
        let defaults = build_bindings(&HashMap::new());
        assert_eq!(defaults.hotkeys.settings_menu, vec![0x70, 0x79]);
        assert_eq!(defaults.hotkeys.perf_overlay, vec![0x72]);
        let custom: HashMap<String, String> = [
            ("settings_menu", "F10"),
            ("perf_overlay", "F9"),
            ("wheel_slot_1", "F1"),
            ("wheel_slot_3", "F3"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
        let b = bindings_of(&custom);
        assert_eq!(b.hotkeys.settings_menu, vec![0x79]);
        assert_eq!(b.hotkeys.perf_overlay, vec![0x78]);
        assert_eq!(b.wheel.slots[0], vec![0x70]);
        assert_eq!(b.wheel.slots[2], vec![0x72]);
        // Mouse buttons are dropped; the menu keeps F10 when nothing else is left.
        let mouse_only: HashMap<String, String> = [("settings_menu", "Mouse4, WheelUp"), ("perf_overlay", "Mouse5")]
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        let b = bindings_of(&mouse_only);
        assert_eq!(b.hotkeys.settings_menu, vec![0x79]);
        assert!(b.hotkeys.perf_overlay.is_empty());
        let cleared: HashMap<String, String> = [("settings_menu", "none"), ("perf_overlay", "none")]
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        let b = bindings_of(&cleared);
        assert_eq!(b.hotkeys.settings_menu, vec![0x79]);
        assert!(b.hotkeys.perf_overlay.is_empty());
    }

    #[test]
    fn vehicle_auto_center_defaults_to_auto() {
        assert_eq!(AutoCenterMode::default(), AutoCenterMode::Auto);
        let parsed = parse_ini_text(&default_controls_ini_text());
        assert_eq!(
            parsed.get("vehicle_auto_center").and_then(|v| AutoCenterMode::parse(v)),
            Some(AutoCenterMode::Auto)
        );
    }

    #[test]
    fn bindings_with_a_byte_order_mark_are_read() {
        let plain = default_controls_ini_text();
        let with_bom = format!("\u{FEFF}{plain}");
        let a = bindings_of(&parse_ini_text(&with_bom));
        let b = bindings_of(&parse_ini_text(&plain));
        assert_eq!(a, b);
    }

    #[test]
    fn raw_input_retarget_and_capture_ownership_policies() {
        // Null HWND never triggers registration; initial non-null HWND does.
        assert!(!needs_raw_input_registration(0, 0, false));
        assert!(!needs_raw_input_registration(0, 0, true));
        assert!(!needs_raw_input_registration(0x1000, 0, true));
        assert!(needs_raw_input_registration(0, 0x1000, false));
        assert!(needs_raw_input_registration(0, 0x1000, true));

        // Same HWND never re-registers even with `force_retarget = true`.
        assert!(!needs_raw_input_registration(0x1000, 0x1000, false));
        assert!(!needs_raw_input_registration(0x1000, 0x1000, true));

        // Distinct HWND only retargets when `force_retarget = true`.
        assert!(!needs_raw_input_registration(0x1000, 0x2000, false));
        assert!(needs_raw_input_registration(0x1000, 0x2000, true));

        // Active capture ownership requires `captured == true`, non-null HWND, and exact match.
        assert!(!active_capture_matches(false, 0, 0));
        assert!(!active_capture_matches(false, 0x2000, 0x2000));
        assert!(!active_capture_matches(true, 0, 0));
        assert!(!active_capture_matches(true, 0, 0x1000));
        assert!(!active_capture_matches(true, 0x2000, 0));
        assert!(active_capture_matches(true, 0x2000, 0x2000));
        assert!(!active_capture_matches(true, 0x2000, 0x1000));

        // Window focus ownership rejects null HWNDs and falls back to RAW_INPUT_HWND when released for F10/map.
        assert!(!owns_window_focus(0, 0, 0));
        assert!(!owns_window_focus(0x2000, 0x2000, 0));
        assert!(owns_window_focus(0x2000, 0x1000, 0x2000));
        assert!(!owns_window_focus(0x2000, 0x1000, 0x1000));
        assert!(owns_window_focus(0, 0, 0x1000));
        assert!(owns_window_focus(0, 0x2000, 0x2000));
        assert!(!owns_window_focus(0, 0x2000, 0x1000));
    }

    #[cfg(windows)]
    struct MockOsGuard;

    #[cfg(windows)]
    impl MockOsGuard {
        fn install() -> Self {
            let mut guard = MOCK_OS.lock().unwrap_or_else(|e| e.into_inner());
            *guard = Some(MockOsState {
                register_result: true,
                register_hook: None,
                raw_mouse_delta: None,
                ops: Vec::new(),
                thread_cursor_counts: HashMap::new(),
            });
            Self
        }

        fn set_register_result(ok: bool) {
            let mut guard = MOCK_OS.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(mock) = guard.as_mut() {
                mock.register_result = ok;
            }
        }

        fn set_register_hook(hook: Option<RegisterHook>) {
            let mut guard = MOCK_OS.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(mock) = guard.as_mut() {
                mock.register_hook = hook;
            }
        }

        fn set_raw_mouse_delta(delta: Option<(i32, i32)>) {
            let mut guard = MOCK_OS.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(mock) = guard.as_mut() {
                mock.raw_mouse_delta = delta;
            }
        }

        fn take_ops() -> Vec<MockOsOp> {
            let mut guard = MOCK_OS.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .as_mut()
                .map(|mock| std::mem::take(&mut mock.ops))
                .unwrap_or_default()
        }

        fn thread_cursor_counts(tid: std::thread::ThreadId) -> (usize, usize) {
            let guard = MOCK_OS.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .as_ref()
                .and_then(|mock| mock.thread_cursor_counts.get(&tid).copied())
                .unwrap_or((0, 0))
        }
    }

    #[cfg(windows)]
    impl Drop for MockOsGuard {
        fn drop(&mut self) {
            let mut guard = MOCK_OS.lock().unwrap_or_else(|e| e.into_inner());
            *guard = None;
        }
    }

    #[cfg(windows)]
    struct CaptureStateReset {
        prev_presenter_handler: Option<larp_gpu::WindowMessageHandler>,
        install_presenter: bool,
        captured: bool,
        raw_input_hwnd: usize,
        capture_hwnd: usize,
        thread_hidden_by_hwnd: usize,
        mnk_live_enabled: bool,
        rebind_capturing: bool,
        map_released: bool,
        menu_open: bool,
        menu_capture: u8,
        mouse_buttons: u32,
        mouse_clicked: bool,
        mouse_dx: i32,
        mouse_dy: i32,
        last_cursor_pos: u64,
        last_cursor_hwnd: usize,
        right_stick_mouse_active: bool,
        raw_dx: i32,
        raw_dy: i32,
        wheel_accum: i32,
    }

    #[cfg(windows)]
    impl CaptureStateReset {
        fn save_and_reset(install_presenter: bool) -> Self {
            let _ = mnk_enabled();
            let prev_presenter_handler = if install_presenter {
                larp_gpu::on_presenter_message(Some(handle_window_message))
            } else {
                None
            };
            let saved = Self {
                prev_presenter_handler,
                install_presenter,
                captured: CAPTURED.load(Ordering::Relaxed),
                raw_input_hwnd: raw_input_hwnd(),
                capture_hwnd: CAPTURE_HWND.load(Ordering::Relaxed),
                thread_hidden_by_hwnd: thread_hidden_by_hwnd(),
                mnk_live_enabled: MNK_LIVE_ENABLED.load(Ordering::Relaxed),
                rebind_capturing: REBIND_CAPTURING.load(Ordering::Relaxed),
                map_released: MAP_RELEASED.load(Ordering::Relaxed),
                menu_open: crate::settings::is_open(),
                menu_capture: MENU_CAPTURE.load(Ordering::Relaxed),
                mouse_buttons: MOUSE_BUTTONS.load(Ordering::Relaxed),
                mouse_clicked: MOUSE_CLICKED.load(Ordering::Relaxed),
                mouse_dx: MOUSE_DX.load(Ordering::Relaxed),
                mouse_dy: MOUSE_DY.load(Ordering::Relaxed),
                last_cursor_pos: LAST_CURSOR_POS.load(Ordering::Relaxed),
                last_cursor_hwnd: LAST_CURSOR_HWND.load(Ordering::Relaxed),
                right_stick_mouse_active: RIGHT_STICK_MOUSE_ACTIVE.load(Ordering::Relaxed),
                raw_dx: RAW_DX.load(Ordering::Relaxed),
                raw_dy: RAW_DY.load(Ordering::Relaxed),
                wheel_accum: WHEEL_ACCUM.load(Ordering::Relaxed),
            };
            MNK_LIVE_ENABLED.store(true, Ordering::Relaxed);
            REBIND_CAPTURING.store(false, Ordering::Relaxed);
            MAP_RELEASED.store(false, Ordering::Relaxed);
            crate::settings::set_menu_open_for_test(false);
            MENU_CAPTURE.store(MENU_CAP_IDLE, Ordering::Relaxed);
            CAPTURED.store(false, Ordering::Relaxed);
            *RAW_INPUT_HWND.lock().unwrap_or_else(|e| e.into_inner()) = 0;
            CAPTURE_HWND.store(0, Ordering::Relaxed);
            set_thread_hidden_by_hwnd_for_test(0);
            MOUSE_BUTTONS.store(0, Ordering::Relaxed);
            reset_activity();
            RIGHT_STICK_MOUSE_ACTIVE.store(false, Ordering::Relaxed);
            RAW_DX.store(0, Ordering::Relaxed);
            RAW_DY.store(0, Ordering::Relaxed);
            WHEEL_ACCUM.store(0, Ordering::Relaxed);
            WHEEL_PULSER.lock().unwrap_or_else(|e| e.into_inner()).reset();
            WEAPON_WHEEL_STATE.lock().unwrap_or_else(|e| e.into_inner()).reset_active();
            *MENU_LATCH.lock().unwrap_or_else(|e| e.into_inner()) = MenuLatch::new();
            saved
        }
    }

    #[cfg(windows)]
    impl Drop for CaptureStateReset {
        fn drop(&mut self) {
            if self.install_presenter {
                let _ = larp_gpu::on_presenter_message(self.prev_presenter_handler);
            }
            CAPTURED.store(self.captured, Ordering::Relaxed);
            *RAW_INPUT_HWND.lock().unwrap_or_else(|e| e.into_inner()) = self.raw_input_hwnd;
            CAPTURE_HWND.store(self.capture_hwnd, Ordering::Relaxed);
            set_thread_hidden_by_hwnd_for_test(self.thread_hidden_by_hwnd);
            MNK_LIVE_ENABLED.store(self.mnk_live_enabled, Ordering::Relaxed);
            REBIND_CAPTURING.store(self.rebind_capturing, Ordering::Relaxed);
            MAP_RELEASED.store(self.map_released, Ordering::Relaxed);
            crate::settings::set_menu_open_for_test(self.menu_open);
            MENU_CAPTURE.store(self.menu_capture, Ordering::Relaxed);
            MOUSE_BUTTONS.store(self.mouse_buttons, Ordering::Relaxed);
            MOUSE_CLICKED.store(self.mouse_clicked, Ordering::Relaxed);
            MOUSE_DX.store(self.mouse_dx, Ordering::Relaxed);
            MOUSE_DY.store(self.mouse_dy, Ordering::Relaxed);
            LAST_CURSOR_POS.store(self.last_cursor_pos, Ordering::Relaxed);
            LAST_CURSOR_HWND.store(self.last_cursor_hwnd, Ordering::Relaxed);
            RIGHT_STICK_MOUSE_ACTIVE.store(self.right_stick_mouse_active, Ordering::Relaxed);
            RAW_DX.store(self.raw_dx, Ordering::Relaxed);
            RAW_DY.store(self.raw_dy, Ordering::Relaxed);
            WHEEL_ACCUM.store(self.wheel_accum, Ordering::Relaxed);
        }
    }

    #[cfg(windows)]
    #[test]
    fn syskeydown_f10_releases_mouse_capture_without_releasing_on_other_syskeys() {
        use windows_sys::Win32::UI::WindowsAndMessaging as wm;

        let _guard = MOUSE_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _mock = MockOsGuard::install();
        let _reset = CaptureStateReset::save_and_reset(false);

        const TEST_RAW: usize = 0x1001;
        let hwnd = TEST_RAW as windows_sys::Win32::Foundation::HWND;
        assert!(set_capture(hwnd, true));

        // Non-F10/F1 system key (VK_MENU / Alt) must leave capture intact.
        assert!(!handle_window_message(hwnd, wm::WM_SYSKEYDOWN, 0x12, 0));
        assert!(mouse_captured());
        assert_eq!(MENU_CAPTURE.load(Ordering::Relaxed), MENU_CAP_IDLE);

        // Windows delivers F10 via WM_SYSKEYDOWN: releases capture and arms handoff.
        assert!(!handle_window_message(hwnd, wm::WM_SYSKEYDOWN, 0x79, 0));
        assert!(!mouse_captured());
        assert_eq!(MENU_CAPTURE.load(Ordering::Relaxed), MENU_CAP_F10_PENDING);

        // Mouse motion before the 8 ms poll thread opens the menu must not re-capture early.
        assert!(!handle_window_message(hwnd, wm::WM_MOUSEMOVE, 0, 0));
        assert!(!mouse_captured());

        // Once the menu opens, the handoff promotes to MENU_CAP_OPEN while staying released.
        crate::settings::set_menu_open_for_test(true);
        assert!(!handle_window_message(hwnd, wm::WM_MOUSEMOVE, 0, 0));
        assert!(!mouse_captured());
        assert_eq!(MENU_CAPTURE.load(Ordering::Relaxed), MENU_CAP_OPEN);

        // Closing the menu by any route restores mouse capture on the next mouse event.
        crate::settings::set_menu_open_for_test(false);
        assert!(!handle_window_message(hwnd, wm::WM_MOUSEMOVE, 0, 0));
        assert!(mouse_captured());
        assert_eq!(MENU_CAPTURE.load(Ordering::Relaxed), MENU_CAP_IDLE);

        // F1 also releases capture and re-captures on close.
        assert!(!handle_window_message(hwnd, wm::WM_KEYDOWN, 0x70, 0));
        assert!(!mouse_captured());
        assert_eq!(MENU_CAPTURE.load(Ordering::Relaxed), MENU_CAP_F10_PENDING);
        crate::settings::set_menu_open_for_test(true);
        assert!(!handle_window_message(hwnd, wm::WM_MOUSEMOVE, 0, 0));
        crate::settings::set_menu_open_for_test(false);
        assert!(!handle_window_message(hwnd, wm::WM_MOUSEMOVE, 0, 0));
        assert!(mouse_captured());

        // If capture was already off before F10 (e.g. F6), opening/closing does not hijack it.
        assert!(!set_capture(hwnd, false));
        assert!(!handle_window_message(hwnd, wm::WM_KEYDOWN, 0x79, 0));
        crate::settings::set_menu_open_for_test(true);
        assert!(!handle_window_message(hwnd, wm::WM_MOUSEMOVE, 0, 0));
        crate::settings::set_menu_open_for_test(false);
        assert!(!handle_window_message(hwnd, wm::WM_MOUSEMOVE, 0, 0));
        assert!(!mouse_captured());

        // Losing focus while the menu is open cancels pending re-capture.
        assert!(set_capture(hwnd, true));
        assert!(!handle_window_message(hwnd, wm::WM_SYSKEYDOWN, 0x79, 0));
        crate::settings::set_menu_open_for_test(true);
        assert!(!handle_window_message(hwnd, wm::WM_MOUSEMOVE, 0, 0));
        assert!(!handle_window_message(hwnd, wm::WM_KILLFOCUS, 0, 0));
        crate::settings::set_menu_open_for_test(false);
        assert!(!handle_window_message(hwnd, wm::WM_MOUSEMOVE, 0, 0));
        assert!(!mouse_captured());
    }

    #[cfg(windows)]
    #[test]
    fn presenter_hwnd_captures_retargets_raw_input_and_handles_f10_focus_and_teardown() {
        use windows_sys::Win32::UI::WindowsAndMessaging as wm;

        let _guard = MOUSE_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _mock = MockOsGuard::install();
        let _reset = CaptureStateReset::save_and_reset(true);

        const TITLE_RAW: usize = 0x1001;
        const PRESENTER_RAW: usize = 0x2002;
        const NEXT_PRESENTER_RAW: usize = 0x3003;
        let title_hwnd = TITLE_RAW as windows_sys::Win32::Foundation::HWND;
        let presenter_hwnd = PRESENTER_RAW as windows_sys::Win32::Foundation::HWND;
        let next_presenter_hwnd = NEXT_PRESENTER_RAW as windows_sys::Win32::Foundation::HWND;

        // (a) Initial title HWND registration (plus failed registration does not latch).
        MockOsGuard::set_register_result(false);
        assert!(!handle_window_message(title_hwnd, wm::WM_MOUSEMOVE, 0, 0));
        assert_eq!(raw_input_hwnd(), 0);
        assert_eq!(MockOsGuard::take_ops(), vec![MockOsOp::RegisterRaw(TITLE_RAW)]);

        MockOsGuard::set_register_result(true);
        assert!(!handle_window_message(title_hwnd, wm::WM_MOUSEMOVE, 0, 0));
        assert_eq!(raw_input_hwnd(), TITLE_RAW);
        assert!(!mouse_captured());
        assert_eq!(CAPTURE_HWND.load(Ordering::Acquire), 0);
        assert_eq!(MockOsGuard::take_ops(), vec![MockOsOp::RegisterRaw(TITLE_RAW)]);

        // Passive mouse move on presenter does not steal Raw Input before focus/click.
        assert!(!larp_gpu::dispatch_presenter_message(
            presenter_hwnd,
            wm::WM_MOUSEMOVE,
            0,
            0,
        ));
        assert_eq!(raw_input_hwnd(), TITLE_RAW);
        assert!(MockOsGuard::take_ops().is_empty());

        // (b) Clicking PRESENTER_HWND captures on PRESENTER_HWND and retargets Raw Input.
        assert!(larp_gpu::dispatch_presenter_message(
            presenter_hwnd,
            wm::WM_LBUTTONDOWN,
            1,
            0,
        ));
        assert!(mouse_captured());
        assert_eq!(CAPTURE_HWND.load(Ordering::Acquire), PRESENTER_RAW);
        assert_eq!(raw_input_hwnd(), PRESENTER_RAW);
        assert_eq!(MOUSE_BUTTONS.load(Ordering::Relaxed) & MB_LEFT, 0);
        assert_eq!(
            MockOsGuard::take_ops(),
            vec![
                MockOsOp::RegisterRaw(PRESENTER_RAW),
                MockOsOp::ClipCenter(PRESENTER_RAW),
                MockOsOp::HideCursor,
            ]
        );

        // Subsequent click while captured on PRESENTER_HWND records MB_LEFT without re-capturing.
        assert!(!larp_gpu::dispatch_presenter_message(
            presenter_hwnd,
            wm::WM_LBUTTONDOWN,
            1,
            0,
        ));
        assert_ne!(MOUSE_BUTTONS.load(Ordering::Relaxed) & MB_LEFT, 0);
        assert!(!larp_gpu::dispatch_presenter_message(
            presenter_hwnd,
            wm::WM_LBUTTONUP,
            0,
            0,
        ));
        assert_eq!(MOUSE_BUTTONS.load(Ordering::Relaxed) & MB_LEFT, 0);
        assert!(MockOsGuard::take_ops().is_empty());

        // (c) Background TITLE_HWND focus loss, deactivation, resize, or teardown must NOT
        // release PRESENTER_HWND's capture or wipe PRESENTER_HWND's Raw Input target.
        assert!(!handle_window_message(title_hwnd, wm::WM_KILLFOCUS, 0, 0));
        assert!(!handle_window_message(title_hwnd, wm::WM_ACTIVATE, 0, 0));
        assert!(!handle_window_message(title_hwnd, wm::WM_SIZE, 0, 0));
        assert!(!handle_window_message(title_hwnd, wm::WM_DESTROY, 0, 0));
        assert!(!handle_window_message(title_hwnd, wm::WM_NCDESTROY, 0, 0));
        assert!(mouse_captured());
        assert_eq!(CAPTURE_HWND.load(Ordering::Acquire), PRESENTER_RAW);
        assert_eq!(raw_input_hwnd(), PRESENTER_RAW);
        assert!(MockOsGuard::take_ops().is_empty());

        // (d) VK_F10 (WM_SYSKEYDOWN) on PRESENTER_HWND releases and re-acquires after menu close.
        assert!(!larp_gpu::dispatch_presenter_message(
            presenter_hwnd,
            wm::WM_SYSKEYDOWN,
            0x79,
            0,
        ));
        assert!(!mouse_captured());
        assert_eq!(CAPTURE_HWND.load(Ordering::Acquire), 0);
        assert_eq!(raw_input_hwnd(), PRESENTER_RAW);
        assert_eq!(MENU_CAPTURE.load(Ordering::Relaxed), MENU_CAP_F10_PENDING);
        assert_eq!(
            MockOsGuard::take_ops(),
            vec![MockOsOp::Unclip, MockOsOp::ShowCursor]
        );

        crate::settings::set_menu_open_for_test(true);
        assert!(!larp_gpu::dispatch_presenter_message(
            presenter_hwnd,
            wm::WM_MOUSEMOVE,
            0,
            0,
        ));
        assert!(!mouse_captured());
        assert_eq!(MENU_CAPTURE.load(Ordering::Relaxed), MENU_CAP_OPEN);

        // Background TITLE_HWND focus loss while F10 menu is open on PRESENTER_HWND must
        // preserve MENU_CAPTURE, and a stray TITLE_HWND mouse move after close cannot
        // steal recapture from PRESENTER_HWND.
        assert!(!handle_window_message(title_hwnd, wm::WM_KILLFOCUS, 0, 0));
        assert!(!handle_window_message(title_hwnd, wm::WM_ACTIVATE, 0, 0));
        assert_eq!(MENU_CAPTURE.load(Ordering::Relaxed), MENU_CAP_OPEN);

        crate::settings::set_menu_open_for_test(false);
        assert!(!handle_window_message(title_hwnd, wm::WM_MOUSEMOVE, 0, 0));
        assert!(!mouse_captured());
        assert_eq!(MENU_CAPTURE.load(Ordering::Relaxed), MENU_CAP_OPEN);
        assert!(MockOsGuard::take_ops().is_empty());

        assert!(!larp_gpu::dispatch_presenter_message(
            presenter_hwnd,
            wm::WM_MOUSEMOVE,
            0,
            0,
        ));
        assert!(mouse_captured());
        assert_eq!(CAPTURE_HWND.load(Ordering::Acquire), PRESENTER_RAW);
        assert_eq!(MENU_CAPTURE.load(Ordering::Relaxed), MENU_CAP_IDLE);
        assert_eq!(
            MockOsGuard::take_ops(),
            vec![MockOsOp::ClipCenter(PRESENTER_RAW), MockOsOp::HideCursor]
        );

        // (e) WM_KILLFOCUS on PRESENTER_HWND releases capture.
        assert!(!larp_gpu::dispatch_presenter_message(
            presenter_hwnd,
            wm::WM_KILLFOCUS,
            0,
            0,
        ));
        assert!(!mouse_captured());
        assert_eq!(CAPTURE_HWND.load(Ordering::Acquire), 0);
        assert_eq!(
            MockOsGuard::take_ops(),
            vec![MockOsOp::Unclip, MockOsOp::ShowCursor]
        );

        // Back by Alt+Tab, the mouse is captured again. A click on the title bar
        // leaves it free.
        let presenter = |message: u32, wparam: usize| {
            assert!(!larp_gpu::dispatch_presenter_message(presenter_hwnd, message, wparam, 0));
        };
        for (how, captures) in [(wm::WA_ACTIVE, true), (wm::WA_CLICKACTIVE, false)] {
            if !mouse_captured() {
                assert!(larp_gpu::dispatch_presenter_message(presenter_hwnd, wm::WM_LBUTTONDOWN, 1, 0));
            }
            presenter(wm::WM_ACTIVATE, 0);
            presenter(wm::WM_KILLFOCUS, 0);
            presenter(wm::WM_MOUSEMOVE, 0);
            assert!(!mouse_captured(), "not while another window has the focus");
            presenter(wm::WM_ACTIVATE, how as usize);
            presenter(wm::WM_SETFOCUS, 0);
            presenter(wm::WM_MOUSEMOVE, 0);
            assert_eq!(mouse_captured(), captures);
            if captures {
                presenter(wm::WM_KILLFOCUS, 0);
            }
        }
        // Never captured, as in play with a controller, it stays free.
        presenter(wm::WM_ACTIVATE, 0);
        presenter(wm::WM_KILLFOCUS, 0);
        presenter(wm::WM_ACTIVATE, wm::WA_ACTIVE as usize);
        presenter(wm::WM_MOUSEMOVE, 0);
        assert!(!mouse_captured());
        let _ = MockOsGuard::take_ops();

        // (f) WM_DESTROY / WM_NCDESTROY on PRESENTER_HWND releases capture AND clears
        // RAW_INPUT_HWND to 0 so a new presenter HWND re-registers cleanly.
        assert!(larp_gpu::dispatch_presenter_message(
            presenter_hwnd,
            wm::WM_LBUTTONDOWN,
            1,
            0,
        ));
        assert!(mouse_captured());
        assert_eq!(CAPTURE_HWND.load(Ordering::Acquire), PRESENTER_RAW);
        let _ = MockOsGuard::take_ops();

        assert!(!larp_gpu::dispatch_presenter_message(
            presenter_hwnd,
            wm::WM_DESTROY,
            0,
            0,
        ));
        assert!(!larp_gpu::dispatch_presenter_message(
            presenter_hwnd,
            wm::WM_NCDESTROY,
            0,
            0,
        ));
        assert!(!mouse_captured());
        assert_eq!(CAPTURE_HWND.load(Ordering::Acquire), 0);
        assert_eq!(raw_input_hwnd(), 0);
        assert_eq!(
            MockOsGuard::take_ops(),
            vec![MockOsOp::Unclip, MockOsOp::ShowCursor]
        );

        assert!(!larp_gpu::dispatch_presenter_message(
            next_presenter_hwnd,
            wm::WM_MOUSEMOVE,
            0,
            0,
        ));
        assert_eq!(raw_input_hwnd(), NEXT_PRESENTER_RAW);
        assert_eq!(
            MockOsGuard::take_ops(),
            vec![MockOsOp::RegisterRaw(NEXT_PRESENTER_RAW)]
        );

        // WM_SETFOCUS retargets Raw Input, and clicking a new foreground window on the
        // same thread hands off cursor hide ownership without double-hiding.
        assert!(handle_window_message(title_hwnd, wm::WM_LBUTTONDOWN, 1, 0));
        assert_eq!(CAPTURE_HWND.load(Ordering::Acquire), TITLE_RAW);
        assert_eq!(raw_input_hwnd(), TITLE_RAW);
        let _ = MockOsGuard::take_ops();

        assert!(!larp_gpu::dispatch_presenter_message(
            next_presenter_hwnd,
            wm::WM_SETFOCUS,
            0,
            0,
        ));
        assert_eq!(raw_input_hwnd(), NEXT_PRESENTER_RAW);
        assert_eq!(
            MockOsGuard::take_ops(),
            vec![MockOsOp::RegisterRaw(NEXT_PRESENTER_RAW)]
        );

        assert!(larp_gpu::dispatch_presenter_message(
            next_presenter_hwnd,
            wm::WM_LBUTTONDOWN,
            1,
            0,
        ));
        assert!(mouse_captured());
        assert_eq!(CAPTURE_HWND.load(Ordering::Acquire), NEXT_PRESENTER_RAW);
        assert_eq!(
            MockOsGuard::take_ops(),
            vec![MockOsOp::ClipCenter(NEXT_PRESENTER_RAW)]
        );

        // WM_DESTROY clears RAW_INPUT_HWND even when MNK is temporarily disabled.
        MNK_LIVE_ENABLED.store(false, Ordering::Relaxed);
        assert!(!larp_gpu::dispatch_presenter_message(
            next_presenter_hwnd,
            wm::WM_DESTROY,
            0,
            0,
        ));
        assert_eq!(raw_input_hwnd(), 0);
    }

    #[cfg(windows)]
    #[test]
    fn per_thread_cursor_balances_across_thread_transfer_release_and_same_thread_retarget() {
        use std::sync::mpsc::sync_channel;
        use windows_sys::Win32::UI::WindowsAndMessaging as wm;

        let _guard = MOUSE_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _mock = MockOsGuard::install();
        let _reset = CaptureStateReset::save_and_reset(false);

        const HWND_A: usize = 0x1101;
        const HWND_B: usize = 0x2202;

        enum Step {
            Capture(usize),
            Message(usize, u32),
            Release(usize),
            Quit,
        }

        std::thread::scope(|scope| {
            let (cmd_a_tx, cmd_a_rx) = sync_channel::<Step>(0);
            let (ack_a_tx, ack_a_rx) = sync_channel::<usize>(0);
            let (cmd_b_tx, cmd_b_rx) = sync_channel::<Step>(0);
            let (ack_b_tx, ack_b_rx) = sync_channel::<usize>(0);

            let handle_a = scope.spawn(move || {
                while let Ok(step) = cmd_a_rx.recv() {
                    match step {
                        Step::Capture(raw) => {
                            let h = raw as windows_sys::Win32::Foundation::HWND;
                            assert!(handle_window_message(h, wm::WM_LBUTTONDOWN, 1, 0));
                        }
                        Step::Message(raw, msg) => {
                            let h = raw as windows_sys::Win32::Foundation::HWND;
                            let _ = handle_window_message(h, msg, 0, 0);
                        }
                        Step::Release(raw) => {
                            let h = raw as windows_sys::Win32::Foundation::HWND;
                            assert!(!set_capture(h, false));
                        }
                        Step::Quit => break,
                    }
                    ack_a_tx.send(thread_hidden_by_hwnd()).unwrap();
                }
            });

            let handle_b = scope.spawn(move || {
                while let Ok(step) = cmd_b_rx.recv() {
                    match step {
                        Step::Capture(raw) => {
                            let h = raw as windows_sys::Win32::Foundation::HWND;
                            assert!(handle_window_message(h, wm::WM_LBUTTONDOWN, 1, 0));
                        }
                        Step::Message(raw, msg) => {
                            let h = raw as windows_sys::Win32::Foundation::HWND;
                            let _ = handle_window_message(h, msg, 0, 0);
                        }
                        Step::Release(raw) => {
                            let h = raw as windows_sys::Win32::Foundation::HWND;
                            assert!(!set_capture(h, false));
                        }
                        Step::Quit => break,
                    }
                    ack_b_tx.send(thread_hidden_by_hwnd()).unwrap();
                }
            });

            let tid_a = handle_a.thread().id();
            let tid_b = handle_b.thread().id();

            // 1. Thread A acquires capture for hwnd_a (hides cursor once on A).
            cmd_a_tx.send(Step::Capture(HWND_A)).unwrap();
            assert_eq!(ack_a_rx.recv().unwrap(), HWND_A);
            assert!(owns_capture(HWND_A));
            assert_eq!(MockOsGuard::thread_cursor_counts(tid_a), (1, 0));
            assert_eq!(MockOsGuard::thread_cursor_counts(tid_b), (0, 0));
            let _ = MockOsGuard::take_ops();

            // 2. Thread B transfers capture to hwnd_b: hides cursor once on B and posts WM_NULL to hwnd_a.
            cmd_b_tx.send(Step::Capture(HWND_B)).unwrap();
            assert_eq!(ack_b_rx.recv().unwrap(), HWND_B);
            assert!(owns_capture(HWND_B));
            assert!(!owns_capture(HWND_A));
            assert_eq!(
                MockOsGuard::take_ops(),
                vec![
                    MockOsOp::RegisterRaw(HWND_B),
                    MockOsOp::ClipCenter(HWND_B),
                    MockOsOp::HideCursor,
                    MockOsOp::PostCursorSync(HWND_A),
                ]
            );
            assert_eq!(MockOsGuard::thread_cursor_counts(tid_a), (1, 0));
            assert_eq!(MockOsGuard::thread_cursor_counts(tid_b), (1, 0));

            // 3. Thread A processes WM_NULL and reconciles ShowCursor back to balanced (1 == 1).
            cmd_a_tx.send(Step::Message(HWND_A, wm::WM_NULL)).unwrap();
            assert_eq!(ack_a_rx.recv().unwrap(), 0);
            assert_eq!(MockOsGuard::take_ops(), vec![MockOsOp::ShowCursor]);
            assert_eq!(MockOsGuard::thread_cursor_counts(tid_a), (1, 1));
            assert!(owns_capture(HWND_B));
            assert_eq!(MockOsGuard::thread_cursor_counts(tid_b), (1, 0));

            // 4. Thread B releases capture on focus loss and balances ShowCursor back to (1 == 1).
            cmd_b_tx.send(Step::Message(HWND_B, wm::WM_KILLFOCUS)).unwrap();
            assert_eq!(ack_b_rx.recv().unwrap(), 0);
            assert!(!mouse_captured());
            assert_eq!(
                MockOsGuard::take_ops(),
                vec![MockOsOp::Unclip, MockOsOp::ShowCursor]
            );
            assert_eq!(MockOsGuard::thread_cursor_counts(tid_b), (1, 1));

            // 5. Cross-thread release: Thread A captures hwnd_a, Thread B releases hwnd_a,
            //    emitting PostCursorSync(HWND_A) without corrupting B's ShowCursor count.
            cmd_a_tx.send(Step::Capture(HWND_A)).unwrap();
            assert_eq!(ack_a_rx.recv().unwrap(), HWND_A);
            assert_eq!(MockOsGuard::thread_cursor_counts(tid_a), (2, 1));
            let _ = MockOsGuard::take_ops();

            cmd_b_tx.send(Step::Release(HWND_A)).unwrap();
            assert_eq!(ack_b_rx.recv().unwrap(), 0);
            assert!(!mouse_captured());
            assert_eq!(
                MockOsGuard::take_ops(),
                vec![MockOsOp::Unclip, MockOsOp::PostCursorSync(HWND_A)]
            );
            assert_eq!(MockOsGuard::thread_cursor_counts(tid_b), (1, 1));

            cmd_a_tx.send(Step::Message(HWND_A, wm::WM_NULL)).unwrap();
            assert_eq!(ack_a_rx.recv().unwrap(), 0);
            assert_eq!(MockOsGuard::thread_cursor_counts(tid_a), (2, 2));

            cmd_a_tx.send(Step::Quit).unwrap();
            cmd_b_tx.send(Step::Quit).unwrap();
        });

        // 6. Same-thread transfer hwnd_a -> hwnd_b does NOT double-hide and does NOT unhide
        //    on stray messages for hwnd_a while hwnd_b holds capture.
        let tid_main = std::thread::current().id();
        let hwnd_a = HWND_A as windows_sys::Win32::Foundation::HWND;
        let hwnd_b = HWND_B as windows_sys::Win32::Foundation::HWND;
        let _ = MockOsGuard::take_ops();

        assert!(handle_window_message(hwnd_a, wm::WM_LBUTTONDOWN, 1, 0));
        assert_eq!(thread_hidden_by_hwnd(), HWND_A);
        assert_eq!(MockOsGuard::thread_cursor_counts(tid_main), (1, 0));
        let _ = MockOsGuard::take_ops();

        assert!(handle_window_message(hwnd_b, wm::WM_LBUTTONDOWN, 1, 0));
        assert!(owns_capture(HWND_B));
        assert!(!owns_capture(HWND_A));
        assert_eq!(thread_hidden_by_hwnd(), HWND_B);
        assert_eq!(MockOsGuard::thread_cursor_counts(tid_main), (1, 0));
        assert_eq!(
            MockOsGuard::take_ops(),
            vec![MockOsOp::RegisterRaw(HWND_B), MockOsOp::ClipCenter(HWND_B)]
        );

        // Stray messages on hwnd_a on the same thread must not unhide hwnd_b's cursor.
        assert!(!handle_window_message(hwnd_a, wm::WM_NULL, 0, 0));
        assert!(!handle_window_message(hwnd_a, wm::WM_MOUSEMOVE, 0, 0));
        assert!(!handle_window_message(hwnd_a, wm::WM_KILLFOCUS, 0, 0));
        assert!(owns_capture(HWND_B));
        assert_eq!(thread_hidden_by_hwnd(), HWND_B);
        assert_eq!(MockOsGuard::thread_cursor_counts(tid_main), (1, 0));
        assert!(MockOsGuard::take_ops().is_empty());

        assert!(!handle_window_message(hwnd_b, wm::WM_KILLFOCUS, 0, 0));
        assert!(!mouse_captured());
        assert_eq!(thread_hidden_by_hwnd(), 0);
        assert_eq!(MockOsGuard::thread_cursor_counts(tid_main), (1, 1));
    }

    #[cfg(windows)]
    #[test]
    fn raw_input_hwnd_serializes_concurrent_registrations_and_teardowns() {
        use std::sync::Barrier;

        let _guard = MOUSE_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _mock = MockOsGuard::install();
        let _reset = CaptureStateReset::save_and_reset(false);

        let in_flight = Arc::new(AtomicUsize::new(0));
        let max_in_flight = Arc::new(AtomicUsize::new(0));
        let overlap_violations = Arc::new(AtomicUsize::new(0));
        let call_seq = Arc::new(AtomicUsize::new(0));
        let os_registered = Arc::new(AtomicUsize::new(0));

        {
            let in_flight = Arc::clone(&in_flight);
            let max_in_flight = Arc::clone(&max_in_flight);
            let overlap_violations = Arc::clone(&overlap_violations);
            let call_seq = Arc::clone(&call_seq);
            let os_registered = Arc::clone(&os_registered);
            MockOsGuard::set_register_hook(Some(Arc::new(move |hwnd| {
                let active = in_flight.fetch_add(1, Ordering::SeqCst) + 1;
                max_in_flight.fetch_max(active, Ordering::SeqCst);
                if active != 1 {
                    overlap_violations.fetch_add(1, Ordering::SeqCst);
                }
                std::thread::yield_now();
                let seq = call_seq.fetch_add(1, Ordering::SeqCst);
                let ok = (seq + hwnd) % 3 != 1;
                if ok {
                    os_registered.store(hwnd, Ordering::SeqCst);
                }
                in_flight.fetch_sub(1, Ordering::SeqCst);
                ok
            })));
        }

        // Null HWND never enters OS registration or mutates tracked state.
        assert!(!register_raw_mouse_for(0));
        assert!(!clear_raw_input_hwnd(0));
        assert_eq!(call_seq.load(Ordering::SeqCst), 0);

        const HWNDS: [usize; 4] = [0x4101, 0x4202, 0x4303, 0x4404];
        let barrier = Barrier::new(HWNDS.len());

        // Phase 1: concurrent register_raw_mouse_for + clear_raw_input_hwnd across 4 threads.
        std::thread::scope(|scope| {
            for (idx, &my_hwnd) in HWNDS.iter().enumerate() {
                let barrier = &barrier;
                scope.spawn(move || {
                    barrier.wait();
                    for step in 0..96usize {
                        let candidate = HWNDS[(idx + step) % HWNDS.len()];
                        if step % 3 == 2 {
                            let _ = clear_raw_input_hwnd(candidate);
                        } else {
                            let _ = register_raw_mouse_for(my_hwnd);
                        }
                    }
                });
            }
        });

        assert_eq!(overlap_violations.load(Ordering::SeqCst), 0);
        assert_eq!(max_in_flight.load(Ordering::SeqCst), 1);
        let tracked_after_mixed = raw_input_hwnd();
        assert!(
            tracked_after_mixed == 0
                || tracked_after_mixed == os_registered.load(Ordering::SeqCst)
        );

        // Phase 2: concurrent register_raw_mouse_for without clears must converge to the
        // exact last successful OS registration target.
        std::thread::scope(|scope| {
            for &my_hwnd in &HWNDS {
                let barrier = &barrier;
                scope.spawn(move || {
                    barrier.wait();
                    for _ in 0..64 {
                        let _ = register_raw_mouse_for(my_hwnd);
                    }
                });
            }
        });

        assert_eq!(overlap_violations.load(Ordering::SeqCst), 0);
        assert_eq!(max_in_flight.load(Ordering::SeqCst), 1);
        let final_os_target = os_registered.load(Ordering::SeqCst);
        assert_ne!(final_os_target, 0);
        assert_eq!(raw_input_hwnd(), final_os_target);

        // Phase 3: clearing a non-owning HWND preserves the tracked target; clearing the
        // active target resets it to 0.
        let non_owner = HWNDS
            .into_iter()
            .find(|&h| h != final_os_target)
            .unwrap();
        assert!(!clear_raw_input_hwnd(non_owner));
        assert_eq!(raw_input_hwnd(), final_os_target);
        assert!(clear_raw_input_hwnd(final_os_target));
        assert_eq!(raw_input_hwnd(), 0);
    }

    #[cfg(windows)]
    #[test]
    fn failed_raw_input_retarget_preserves_prior_capture_and_wm_input_ignores_non_owner() {
        use windows_sys::Win32::UI::WindowsAndMessaging as wm;

        let _guard = MOUSE_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _mock = MockOsGuard::install();
        let _reset = CaptureStateReset::save_and_reset(false);

        const HWND_A: usize = 0x5101;
        const HWND_B: usize = 0x5202;
        let hwnd_a = HWND_A as windows_sys::Win32::Foundation::HWND;
        let hwnd_b = HWND_B as windows_sys::Win32::Foundation::HWND;

        // hwnd_a acquires capture cleanly.
        assert!(handle_window_message(hwnd_a, wm::WM_LBUTTONDOWN, 1, 0));
        assert!(mouse_captured());
        assert!(owns_capture(HWND_A));
        assert!(!owns_capture(HWND_B));
        assert_eq!(raw_input_hwnd(), HWND_A);
        assert_eq!(thread_hidden_by_hwnd(), HWND_A);
        let _ = MockOsGuard::take_ops();

        // Simulate RegisterRawInputDevices failing when attempting to transfer to hwnd_b.
        MockOsGuard::set_register_result(false);
        assert!(!set_capture(std::ptr::null_mut(), true));
        assert!(!set_capture(hwnd_b, true));
        // WM_LBUTTONDOWN on hwnd_b must NOT swallow the click or latch MB_LEFT on failure.
        assert!(!handle_window_message(hwnd_b, wm::WM_LBUTTONDOWN, 1, 0));

        assert!(mouse_captured());
        assert!(owns_capture(HWND_A));
        assert!(!owns_capture(HWND_B));
        assert_eq!(capture_hwnd(), HWND_A);
        assert_eq!(raw_input_hwnd(), HWND_A);
        assert_eq!(thread_hidden_by_hwnd(), HWND_A);
        assert_eq!(MOUSE_BUTTONS.load(Ordering::Relaxed) & MB_LEFT, 0);
        assert_eq!(
            MockOsGuard::take_ops(),
            vec![MockOsOp::RegisterRaw(HWND_B), MockOsOp::RegisterRaw(HWND_B)]
        );

        // WM_INPUT arriving on non-owner hwnd_b (or null HWND) is ignored while hwnd_a owns capture.
        MockOsGuard::set_raw_mouse_delta(Some((18, -11)));
        RAW_DX.store(0, Ordering::Relaxed);
        RAW_DY.store(0, Ordering::Relaxed);

        assert!(!handle_window_message(hwnd_b, wm::WM_INPUT, 0, 0xCAFE));
        assert!(!handle_window_message(
            std::ptr::null_mut(),
            wm::WM_INPUT,
            0,
            0xCAFE,
        ));
        assert_eq!(RAW_DX.load(Ordering::Relaxed), 0);
        assert_eq!(RAW_DY.load(Ordering::Relaxed), 0);

        // WM_INPUT arriving on owning hwnd_a accumulates relative motion normally.
        assert!(!handle_window_message(hwnd_a, wm::WM_INPUT, 0, 0xCAFE));
        assert_eq!(RAW_DX.load(Ordering::Relaxed), 18);
        assert_eq!(RAW_DY.load(Ordering::Relaxed), -11);

        // Also verify uncaptured click when RegisterRawInputDevices fails falls through unhandled.
        assert!(!set_capture(hwnd_a, false));
        let _ = MockOsGuard::take_ops();
        assert!(!handle_window_message(hwnd_b, wm::WM_LBUTTONDOWN, 1, 0));
        assert!(!mouse_captured());
        assert_eq!(capture_hwnd(), 0);
        assert_eq!(thread_hidden_by_hwnd(), 0);
        assert_eq!(MockOsGuard::take_ops(), vec![MockOsOp::RegisterRaw(HWND_B)]);
    }

    #[cfg(windows)]
    #[test]
    fn disabled_mnk_releases_capture_only_for_owning_hwnd() {
        use windows_sys::Win32::UI::WindowsAndMessaging as wm;

        let _guard = MOUSE_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _mock = MockOsGuard::install();
        let _reset = CaptureStateReset::save_and_reset(false);

        const HWND_A: usize = 0x6101;
        const HWND_B: usize = 0x6202;
        let hwnd_a = HWND_A as windows_sys::Win32::Foundation::HWND;
        let hwnd_b = HWND_B as windows_sys::Win32::Foundation::HWND;

        assert!(handle_window_message(hwnd_a, wm::WM_LBUTTONDOWN, 1, 0));
        assert!(owns_capture(HWND_A));
        assert_eq!(thread_hidden_by_hwnd(), HWND_A);
        let _ = MockOsGuard::take_ops();

        // Disable KB+M live: messages on non-owning hwnd_b must NOT drop hwnd_a's capture.
        MNK_LIVE_ENABLED.store(false, Ordering::Relaxed);
        assert!(!mnk_enabled());

        assert!(!handle_window_message(hwnd_b, wm::WM_MOUSEMOVE, 0, 0));
        assert!(!handle_window_message(hwnd_b, wm::WM_KILLFOCUS, 0, 0));
        assert!(!handle_window_message(hwnd_b, wm::WM_ACTIVATE, 0, 0));
        assert!(mouse_captured());
        assert!(owns_capture(HWND_A));
        assert_eq!(capture_hwnd(), HWND_A);
        assert_eq!(thread_hidden_by_hwnd(), HWND_A);
        assert!(MockOsGuard::take_ops().is_empty());

        // A message on owning hwnd_a releases capture cleanly.
        assert!(!handle_window_message(hwnd_a, wm::WM_MOUSEMOVE, 0, 0));
        assert!(!mouse_captured());
        assert!(!owns_capture(HWND_A));
        assert_eq!(capture_hwnd(), 0);
        assert_eq!(thread_hidden_by_hwnd(), 0);
        assert_eq!(
            MockOsGuard::take_ops(),
            vec![MockOsOp::Unclip, MockOsOp::ShowCursor]
        );
    }

    #[test]
    fn flight_claimed_mouse_trigger_and_ijkl_do_not_bleed_into_throttle_or_camera() {
        let map = parse_ini_text(
            "flight_throttle_up = W\n\
             flight_pitch_down = I\n\
             flight_pitch_up = K\n\
             flight_roll_left = A, J\n\
             flight_roll_right = D, L\n\
             flight_yaw_left = X\n\
             flight_fire = SPACE, MOUSE1\n",
        );
        let cfg = bindings_of(&map);

        // On foot: LMB still drives RT via the hard fallback, and shoot_key (X) drives RT.
        assert_eq!(trigger_for_seat(&[], MB_LEFT, &cfg.shoot_vks, false, &cfg.flight), 1.0);
        assert_eq!(trigger_for_seat(&[ks(b'X')], 0, &cfg.shoot_vks, false, &cfg.flight), 1.0);

        // Flying: LMB claimed by flight_fire and X claimed by flight_yaw_left do not bleed into RT,
        // while unclaimed RMB still drives LT.
        assert_eq!(trigger_for_seat(&[], MB_LEFT, &cfg.shoot_vks, true, &cfg.flight), 0.0);
        assert_eq!(trigger_for_seat(&[ks(b'X')], 0, &cfg.shoot_vks, true, &cfg.flight), 0.0);
        assert_eq!(trigger_for_seat(&[], MB_RIGHT, &cfg.aim_vks, true, &cfg.flight), 1.0);

        // I/J/K/L drive the right-stick fallback on foot, but not while claimed by flight keys.
        assert_eq!(look_keys_stick(&cfg.look, &[ks(b'I')], 0, false, &cfg.flight), (0.0, 1.0));
        assert_eq!(look_keys_stick(&cfg.look, &[ks(b'I')], 0, true, &cfg.flight), (0.0, 0.0));
        assert_eq!(look_keys_stick(&cfg.look, &[ks(b'J')], 0, true, &cfg.flight), (0.0, 0.0));
        assert_eq!(look_keys_stick(&cfg.look, &[ks(b'K')], 0, true, &cfg.flight), (0.0, 0.0));
        assert_eq!(look_keys_stick(&cfg.look, &[ks(b'L')], 0, true, &cfg.flight), (0.0, 0.0));
    }

    #[test]
    fn raw_thread_is_on_by_default_and_counts_only_for_the_captured_foreground_window() {
        assert!(raw_thread_wanted(None));
        assert!(raw_thread_wanted(Some("1")));
        assert!(raw_thread_wanted(Some("")));
        for off in ["0", " off ", "FALSE", "no"] {
            assert!(!raw_thread_wanted(Some(off)), "{off}");
        }
        assert!(raw_thread_counts(true, 0x10, 0x10));
        assert!(!raw_thread_counts(false, 0x10, 0x10));
        assert!(!raw_thread_counts(true, 0, 0));
        assert!(!raw_thread_counts(true, 0x10, 0x20), "RIDEV_INPUTSINK reports in the background");
    }

    #[test]
    fn azerty_and_qwertz_keys_match_by_physical_place_without_bleeding() {
        let key = |scan_code, vk: u8| KeyState { scan_code, virtual_key: vk, ..Default::default() };
        // AZERTY hardware scancodes under Auto: printed Z at W (0x11) moves up;
        // printed Q at A (0x1E) moves left and does NOT trigger Q (cover).
        assert!(key_held_with_layout(&[key(0x11, b'Z')], b'W', KeyboardLayout::Auto));
        assert!(!key_held_with_layout(&[key(0x11, b'Z')], b'Z', KeyboardLayout::Auto));
        assert!(key_held_with_layout(&[key(0x1E, b'Q')], b'A', KeyboardLayout::Auto));
        assert!(!key_held_with_layout(&[key(0x1E, b'Q')], b'Q', KeyboardLayout::Auto));
        assert!(key_held_with_layout(&[key(0x10, b'A')], b'Q', KeyboardLayout::Auto));
        // Printed M at AZERTY ';' (0x27) still opens Map; Shift matches either side.
        assert!(key_held_with_layout(&[key(0x27, b'M')], b'M', KeyboardLayout::Auto));
        assert!(key_held_with_layout(&[key(0x2A, 0xA0)], 0x10, KeyboardLayout::Auto));
        // Explicit AZERTY fallback works even when scan_code == 0 (synthetic / Wine).
        assert!(key_held_with_layout(&[key(0, b'Z')], b'W', KeyboardLayout::Azerty));
        assert!(key_held_with_layout(&[key(0, b'Q')], b'A', KeyboardLayout::Azerty));
        assert!(!key_held_with_layout(&[key(0, b'Q')], b'Q', KeyboardLayout::Azerty));
        // QWERTZ swaps Y <-> Z.
        assert!(key_held_with_layout(&[key(0x15, b'Z')], b'Y', KeyboardLayout::Auto));
        assert!(key_held_with_layout(&[key(0, b'Y')], b'Z', KeyboardLayout::Qwertz));
        // QWERTY mode uses literal OS virtual keys.
        assert!(key_held_with_layout(&[key(0x1E, b'Q')], b'Q', KeyboardLayout::Qwerty));
        assert!(!key_held_with_layout(&[key(0x1E, b'Q')], b'A', KeyboardLayout::Qwerty));
        // Keycap display adapts cleanly for AZERTY & QWERTZ.
        assert_eq!(display_vk_for_layout(b'W', KeyboardLayout::Azerty), "Z");
        assert_eq!(display_vk_for_layout(b'A', KeyboardLayout::Azerty), "Q");
        assert_eq!(display_vk_for_layout(b'Q', KeyboardLayout::Azerty), "A");
        assert_eq!(display_vk_for_layout(b'Y', KeyboardLayout::Qwertz), "Z");
        // Extended 0xE0xx scancodes (Volume Mute/Down, Prev Track, Play/Pause) must NEVER
        // alias letter scancodes (0x20=D, 0x2E=C, 0x10=Q, 0x22=G).
        assert!(!key_held_with_layout(&[key(0xE020, 0xAD)], b'D', KeyboardLayout::Auto));
        assert!(!key_held_with_layout(&[key(0xE02E, 0xAE)], b'C', KeyboardLayout::Auto));
        assert!(!key_held_with_layout(&[key(0xE010, 0xB1)], b'Q', KeyboardLayout::Auto));
        assert!(!key_held_with_layout(&[key(0xE022, 0xB3)], b'G', KeyboardLayout::Auto));
        assert_eq!(effective_vk(&key(0xE020, 0xAD), KeyboardLayout::Auto), 0xAD);
    }

    #[test]
    fn wheel_vk_names_round_trip_and_pulse_discretely() {
        assert_eq!(parse_vk("WheelUp"), Some(VK_WHEEL_UP));
        assert_eq!(parse_vk("mwheelup"), Some(VK_WHEEL_UP));
        assert_eq!(parse_vk("WheelDown"), Some(VK_WHEEL_DOWN));
        assert_eq!(parse_vk("scrollDown"), Some(VK_WHEEL_DOWN));
        assert_eq!(vk_name(VK_WHEEL_UP), "WheelUp");
        assert_eq!(vk_name(VK_WHEEL_DOWN), "WheelDown");

        let t0 = Instant::now();
        let mut pulser = WheelPulser::new();
        pulser.push_delta(240);
        assert_eq!(pulser.step(t0), (MB_WHEEL_UP, 1));
        assert_eq!(
            pulser.step(t0 + std::time::Duration::from_millis(20)),
            (MB_WHEEL_UP, 0)
        );
        assert_eq!(
            pulser.step(t0 + std::time::Duration::from_millis(36)),
            (0, 0)
        );
        assert_eq!(
            pulser.step(t0 + std::time::Duration::from_millis(50)),
            (MB_WHEEL_UP, 1)
        );
        assert_eq!(
            pulser.step(t0 + std::time::Duration::from_millis(105)),
            (0, 0)
        );
    }

    #[cfg(windows)]
    #[test]
    fn rebind_capture_accepts_lmb_rmb_and_mouse_wheel() {
        use windows_sys::Win32::UI::WindowsAndMessaging as wm;

        let _guard = MOUSE_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _mock = MockOsGuard::install();
        let _reset = CaptureStateReset::save_and_reset(false);
        let hwnd = 0x2001usize as windows_sys::Win32::Foundation::HWND;

        set_capturing_rebind(true);
        assert!(handle_window_message(hwnd, wm::WM_LBUTTONDOWN, 0, 0));
        assert_eq!(take_rebind_mouse_vk(), Some(0x01));

        assert!(handle_window_message(hwnd, wm::WM_RBUTTONDOWN, 0, 0));
        assert_eq!(take_rebind_mouse_vk(), Some(0x02));

        let wheel_up = ((120i16 as u16) as usize) << 16;
        let wheel_down = (((-120i16) as u16) as usize) << 16;
        assert!(handle_window_message(hwnd, wm::WM_MOUSEWHEEL, wheel_up, 0));
        assert_eq!(take_rebind_mouse_vk(), Some(VK_WHEEL_UP));
        assert!(handle_window_message(hwnd, wm::WM_MOUSEWHEEL, wheel_down, 0));
        assert_eq!(take_rebind_mouse_vk(), Some(VK_WHEEL_DOWN));
    }

    #[test]
    fn menu_binds_map_mouse_esc_tabs_and_wheel() {
        let cfg = enhanced("");
        assert_eq!(menu_bits(&cfg.menu, &[], MB_LEFT), A);
        assert_eq!(menu_bits(&cfg.menu, &[ks(0x1B)], 0), B);
        assert_eq!(menu_bits(&cfg.menu, &[], MB_RIGHT), B);
        assert_eq!(menu_bits(&cfg.menu, &[ks(b'Q')], 0), LEFT_SHOULDER);
        assert_eq!(menu_bits(&cfg.menu, &[ks(b'E')], 0), RIGHT_SHOULDER);
        assert_eq!(menu_bits(&cfg.menu, &[], MB_WHEEL_UP), UP);
        assert_eq!(menu_bits(&cfg.menu, &[], MB_WHEEL_DOWN), DOWN);
    }

    #[test]
    fn menu_keys_leave_gameplay_triggers_and_buttons_alone() {
        let cfg = enhanced("menu_select = X\n");
        // Stripped of the menu's keys, X no longer fires (RT) and Esc no longer pauses.
        let (keys, mb) = strip_keys(&[ks(b'X'), ks(0x1B)], MB_RIGHT, |vk| cfg.menu.claims(vk));
        assert!(keys.is_empty());
        assert_eq!(mb, 0, "Mouse2 is menu_back");
        assert_eq!(eval_buttons(&cfg, &keys, mb, false, false) & MENU, 0);
        assert_eq!(trigger_for_seat(&keys, mb, &cfg.shoot_vks, false, &cfg.flight), 0.0);
        // A trigger key the menu does not claim still works there.
        let (keys, mb) = strip_keys(&[ks(b'Z')], 0, |vk| cfg.menu.claims(vk));
        assert_eq!(trigger_for_seat(&keys, mb, &cfg.aim_vks, false, &cfg.flight), 1.0);
    }

    #[test]
    fn a_left_or_right_modifier_is_claimed_as_the_key_it_is() {
        let cfg = enhanced("wheel_prev = Shift\nwheel_close = LCtrl\n");
        assert!(cfg.wheel.claims_in_wheel(0x11) && cfg.wheel.claims_in_wheel(0xA2) && !cfg.wheel.claims_in_wheel(0xA3));
        assert!([0x10, 0xA0, 0xA1].into_iter().all(|vk| cfg.wheel.claims_in_wheel(vk)));
    }

    #[test]
    fn strip_keys_takes_left_right_modifiers_and_mouse_bits() {
        let (keys, mb) = strip_keys(&[ks(0xA0), ks(b'W')], MB_LEFT | MB_X1, |vk| vk == 0x10 || vk == 0x05);
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].virtual_key, b'W');
        assert_eq!(mb, MB_LEFT);
    }

    #[test]
    fn menu_latch_drops_keys_held_across_a_menu_change_until_released() {
        let cfg = enhanced("");
        let mut latch = MenuLatch::new();
        // Esc pressed in play: it gets through (it opens the pause menu).
        let (keys, _) = latch.update(MenuContext::None, &cfg, &[ks(0x1B)], 0);
        assert_eq!(keys.len(), 1);
        // The menu opens with Esc still down: it must not also go back.
        let (keys, _) = latch.update(MenuContext::Menu, &cfg, &[ks(0x1B)], 0);
        assert!(keys.is_empty());
        assert_eq!(menu_bits(&cfg.menu, &keys, 0), 0);
        // Released, then pressed again in the menu: back.
        let _ = latch.update(MenuContext::Menu, &cfg, &[], 0);
        let (keys, _) = latch.update(MenuContext::Menu, &cfg, &[ks(0x1B)], 0);
        assert_eq!(menu_bits(&cfg.menu, &keys, 0), B);
        // The click that closes a menu does not fire on the way out.
        let _ = latch.update(MenuContext::Menu, &cfg, &[], MB_LEFT);
        let (_, mb) = latch.update(MenuContext::None, &cfg, &[], MB_LEFT);
        assert_eq!(mb & MB_LEFT, 0);
        let (_, mb) = latch.update(MenuContext::None, &cfg, &[], 0);
        assert_eq!(mb, 0);
        let (_, mb) = latch.update(MenuContext::None, &cfg, &[], MB_LEFT);
        assert_eq!(mb & MB_LEFT, MB_LEFT, "a new click fires again");
        // Keys the menu does not use are never held back.
        let (keys, _) = latch.update(MenuContext::Menu, &cfg, &[ks(b'G')], 0);
        assert_eq!(keys.len(), 1);
    }

    #[test]
    fn a_screen_that_opens_does_not_stop_the_player() {
        let cfg = enhanced("menu_up = W, Up\nphone_up = WheelUp, Up\n");
        let mut latch = MenuLatch::new();
        let mut walks = |context| !latch.update(context, &cfg, &[ks(b'W')], 0).0.is_empty();
        assert!(walks(MenuContext::None));
        assert!(walks(MenuContext::Phone), "the phone has no use for it");
        assert!(walks(MenuContext::None));
        assert!(!walks(MenuContext::Menu), "a menu has, once it is pressed there");
        assert!(walks(MenuContext::None), "and on it goes");
        assert!(!walks(MenuContext::Menu));
        assert!(walks(MenuContext::Phone));
    }

    #[test]
    fn wheel_pulser_releases_between_notches_after_a_hitch_and_on_reversal() {
        let ms = |n: u64| std::time::Duration::from_millis(n);
        let t0 = Instant::now();
        let mut pulser = WheelPulser::new();
        pulser.push_delta(240);
        assert_eq!(pulser.step(t0).0, MB_WHEEL_UP);
        // One poll arrives after both the hold and the gap ran out.
        assert_eq!(pulser.step(t0 + ms(80)).0, 0);
        assert_eq!(pulser.step(t0 + ms(88)).0, MB_WHEEL_UP);

        let mut pulser = WheelPulser::new();
        pulser.push_delta(60);
        pulser.push_delta(-120);
        assert_eq!(pulser.step(t0).0, MB_WHEEL_DOWN, "half a notch up does not eat a notch down");
    }

    #[test]
    fn wheel_direction_binds_take_only_their_own_direction() {
        let cfg = bindings_of(&parse_ini_text("jump = WheelUp\n"));
        assert_eq!(eval_buttons(&cfg, &[], MB_WHEEL_UP, false, false), X);
        assert_eq!(eval_buttons(&cfg, &[], MB_WHEEL_DOWN, false, false), RIGHT);
    }

    fn wheel_input(keys: &[KeyState], mb: u32, open: bool, weapon: Option<u32>, now: Instant) -> WheelInput<'_> {
        WheelInput {
            keys,
            mb,
            open,
            lb: open,
            allow_hotkeys: true,
            allow_vehicle_holster: false,
            direct: true,
            direct_unarmed: false,
            cycle_slots: true,
            keep_armed: false,
            live: None,
            mouse_enabled: true,
            reverse: false,
            on_foot: true,
            items_tab: None,
            weapon,
            selected: weapon,
            now,
        }
    }

    fn live_with(entries: &[(u8, WheelItem, u32)], in_hand_sector: Option<u8>) -> LiveWheelTable {
        let mut table = LiveWheelTable { in_hand_sector, ..Default::default() };
        for &(sec, item, weapon_hash) in entries {
            table.slots[usize::from(sec)] = Some(crate::weapon_equip::LiveWheelSlot { item, weapon_hash });
        }
        table
    }

    #[test]
    fn weapon_wheel_steps_clockwise_down_and_reverses_when_asked() {
        let cfg = enhanced("");
        let t0 = Instant::now();
        let mut st = WeaponWheelState::new();
        // Mouse aim on and nothing pressed: the mouse keeps the stick.
        assert_eq!(st.update(&cfg.wheel, wheel_input(&[], 0, true, None, t0)), (false, None));
        // Scroll down: clockwise from 12 o'clock to 1:30.
        let (_, stick) = st.update(&cfg.wheel, wheel_input(&[], MB_WHEEL_DOWN, true, None, t0));
        let (x, y) = stick.unwrap();
        assert!((x - std::f32::consts::FRAC_1_SQRT_2).abs() < 0.01 && (y - std::f32::consts::FRAC_1_SQRT_2).abs() < 0.01);
        let _ = st.update(&cfg.wheel, wheel_input(&[], 0, true, None, t0));
        // Reversed: scroll down goes back counter-clockwise.
        let (_, stick) = st.update(
            &cfg.wheel,
            WheelInput { reverse: true, ..wheel_input(&[], MB_WHEEL_DOWN, true, None, t0) },
        );
        let (x, y) = stick.unwrap();
        assert!(x.abs() < 0.01 && (y - 1.0).abs() < 0.01);
    }

    #[test]
    fn weapon_wheel_with_mouse_off_rests_the_stick_until_a_key_steers() {
        let cfg = enhanced("");
        let t0 = Instant::now();
        let mut st = WeaponWheelState::new();
        st.slot = 5;
        let off = |keys, mb| WheelInput { mouse_enabled: false, ..wheel_input(keys, mb, true, None, t0) };
        assert_eq!(st.update(&cfg.wheel, off(&[], 0)), (false, Some((0.0, 0.0))));
        let (_, stick) = st.update(&cfg.wheel, off(&[], MB_WHEEL_DOWN));
        let (x, y) = stick.unwrap();
        // From sector 5 (7:30... index 5 = 225 degrees) one step clockwise to 270 degrees.
        assert!((x + 1.0).abs() < 0.01 && y.abs() < 0.01);
    }

    #[test]
    fn weapon_wheel_starts_from_live_table_sector_and_resets_on_tab_switch() {
        let cfg = enhanced("");
        let t0 = Instant::now();
        let (pistol, rifle) = (0x1111_u32, 0x2222_u32);
        let live = Some(live_with(&[(0, KNIFE, pistol), (6, ROD, rifle)], Some(6)));
        let mut st = WeaponWheelState::new();
        let open_input = |mb: u32, items_tab: Option<bool>| WheelInput {
            live,
            items_tab,
            ..wheel_input(&[], mb, true, Some(rifle), t0)
        };
        let _ = st.update(&cfg.wheel, open_input(0, Some(false)));
        let (_, stick) = st.update(&cfg.wheel, open_input(MB_WHEEL_DOWN, Some(false)));
        let expected = WeaponWheelState::sector_stick(7);
        let (x, y) = stick.unwrap();
        assert!((x - expected.0).abs() < 0.01 && (y - expected.1).abs() < 0.01);
        assert!(st.slot_active);
        // Switching to Items clears the held stick vector; switching back re-seeds the live weapon sector.
        let (_, stick) = st.update(&cfg.wheel, open_input(0, Some(true)));
        assert_eq!(stick, None);
        assert!(!st.slot_active);
        let _ = st.update(&cfg.wheel, open_input(0, Some(false)));
        let (_, stick) = st.update(&cfg.wheel, open_input(MB_WHEEL_DOWN, Some(false)));
        let (x, y) = stick.unwrap();
        assert!((x - expected.0).abs() < 0.01 && (y - expected.1).abs() < 0.01);
    }

    #[test]
    fn weapon_wheel_always_opens_on_fists_at_three_oclock() {
        let cfg = enhanced("");
        let t0 = Instant::now();
        let mut st = WeaponWheelState::new();
        let _ = st.update(&cfg.wheel, wheel_input(&[], 0, true, Some(WEAPON_UNARMED), t0));
        let (_, stick) = st.update(&cfg.wheel, wheel_input(&[], MB_WHEEL_UP, true, Some(WEAPON_UNARMED), t0));
        let (x, y) = stick.unwrap();
        let expected = WeaponWheelState::sector_stick(UNARMED_SECTOR - 1);
        assert!((x - expected.0).abs() < 0.01 && (y - expected.1).abs() < 0.01, "scroll up from fists goes to 1:30");
        assert_eq!(WeaponWheelState::start_slot(None, Some(WEAPON_UNARMED)), Some(UNARMED_SECTOR));
        assert_eq!(WeaponWheelState::start_slot(None, Some(0x1234)), None);
    }

    const IN_MENU: Situation = Situation { context: MenuContext::Menu, can_open: false, ..Situation::PLAY };

    #[test]
    fn menu_prompts_name_the_menu_binds_and_keep_the_rest() {
        use larp_core::pad::PadControl as C;
        let cfg = enhanced("");
        let menu = IN_MENU.prompt_keys(&cfg);
        let game = play_keys_of(&cfg);
        let of = |list: &[(C, Vec<u8>)], c: C| list.iter().find(|(k, _)| *k == c).map(|(_, v)| v.clone()).unwrap();
        assert_eq!(of(&menu, C::LeftShoulder)[0], b'Q');
        assert_eq!(of(&menu, C::RightShoulder)[0], b'E');
        assert!(of(&menu, C::B).starts_with(&cfg.menu.back));
        assert!(of(&menu, C::A).starts_with(&cfg.menu.select));
        assert_eq!(of(&menu, C::X)[0], of(&game, C::X)[0], "controls without menu binds keep gameplay keys");
        // E is the next tab in a menu.
        assert_eq!(of(&game, C::Right)[..2], [b'E', 0x27]);
        assert_eq!(of(&menu, C::Right)[0], b'D');
        for (control, keys) in &menu {
            let menus_own = matches!(control, C::A | C::B | C::LeftShoulder | C::RightShoulder | C::Up | C::Down | C::Left | C::Right | C::X | C::Y);
            assert!(menus_own || !keys.iter().any(|&vk| cfg.menu.claims(vk)), "{control:?} shows a key a menu bind takes");
        }
        assert_ne!(of(&game, C::LeftShoulder)[0], b'Q', "gameplay LB is not the menu's Q");
        // An unbound menu key keeps the gameplay keys.
        let cleared = enhanced("menu_tab_prev = none\nweapon_wheel = Tab\n");
        assert_eq!(of(&IN_MENU.prompt_keys(&cleared), C::LeftShoulder)[0], of(&play_keys_of(&cleared), C::LeftShoulder)[0]);
    }

    const KNIFE: WheelItem = WheelItem { id: [0x8000_0000, 0, 0x4164_9b64, 0x95ee_e45b], mode: 1 };
    const ROD: WheelItem = WheelItem { id: [0x8000_0000, 0, 0x4164_9b64, 0x960b_00e7], mode: 4 };

    #[test]
    fn slot_hotkeys_equip_directly_from_live_table_without_opening_wheel() {
        let cfg = bindings_of(&parse_ini_text("wheel_slot_6 = 6\nwheel_slot_4 = 4\nwheel_slot_8 = 8\n"));
        let ms = |n: u64| std::time::Duration::from_millis(n);
        let t0 = Instant::now();
        let live = Some(live_with(&[(5, KNIFE, 0xdb21_ac8c), (3, ROD, 0x39e0_c0cd)], None));
        let mut st = WeaponWheelState::new();
        fn with_live<'a>(keys: &'a [KeyState], live: Option<LiveWheelTable>, now: Instant) -> WheelInput<'a> {
            WheelInput { live, ..wheel_input(keys, 0, false, None, now) }
        }
        assert_eq!(st.update(&cfg.wheel, with_live(&[ks(b'6')], live, t0)), (false, None));
        assert_eq!(st.equip_request.take(), Some(KNIFE));
        let _ = st.update(&cfg.wheel, with_live(&[ks(b'6')], live, t0 + ms(20)));
        assert_eq!(st.equip_request, None);
        // Empty sector with no unclassified weapons does nothing and does not flash the wheel.
        assert_eq!(st.update(&cfg.wheel, with_live(&[ks(b'8')], live, t0 + ms(40))), (false, None));
        assert_eq!(st.equip_request, None);
        // Without direct equip or in a menu, slot hotkeys do nothing.
        let four = [ks(b'4')];
        assert_eq!(st.update(&cfg.wheel, WheelInput { direct: false, ..with_live(&four, live, t0 + ms(100)) }), (false, None));
        let _ = st.update(&cfg.wheel, with_live(&[], live, t0 + ms(120)));
        assert_eq!(st.update(&cfg.wheel, WheelInput { allow_hotkeys: false, ..with_live(&four, live, t0 + ms(140)) }), (false, None));
        assert_eq!(st.equip_request, None);
    }

    struct SlotKeyPlayer {
        cfg: Arc<Bindings>,
        state: WeaponWheelState,
        live: LiveWheelTable,
        weapon: u32,
        now: Instant,
        cycle_slots: bool,
        keep_armed: bool,
    }

    const RIFLE: WheelItem = WheelItem { id: [0x8000_0000, 0, 7, 1], mode: 1 };
    const GRENADE: WheelItem = WheelItem { id: [0x8000_0000, 0, 7, 2], mode: 1 };
    const MOLOTOV: WheelItem = WheelItem { id: [0x8000_0000, 0, 7, 3], mode: 1 };
    const MINE: WheelItem = WheelItem { id: [0x8000_0000, 0, 7, 4], mode: 1 };
    const EXPLOSIVES: [(WheelItem, u32); 3] = [(GRENADE, 12), (MOLOTOV, 13), (MINE, 14)];

    impl SlotKeyPlayer {
        fn new() -> Self {
            let mut live = live_with(&[(4, RIFLE, 11), (6, RIFLE, 11), (7, GRENADE, 12)], Some(UNARMED_SECTOR));
            for (choice, (item, weapon_hash)) in live.choices[7].iter_mut().zip(EXPLOSIVES) {
                *choice = Some(LiveWheelSlot { item, weapon_hash });
            }
            Self {
                cfg: Arc::new(bindings_of(&parse_ini_text("wheel_slot_3 = 3\nwheel_slot_5 = 5\nwheel_slot_7 = 7\nwheel_slot_8 = 8\n"))),
                state: WeaponWheelState::new(),
                live,
                weapon: WEAPON_UNARMED,
                now: Instant::now(),
                cycle_slots: true,
                keep_armed: false,
            }
        }

        fn step(&mut self, keys: &[KeyState], ms: u64) -> bool {
            self.now += std::time::Duration::from_millis(ms);
            let input = WheelInput {
                live: Some(self.live),
                cycle_slots: self.cycle_slots,
                keep_armed: self.keep_armed,
                direct_unarmed: true,
                ..wheel_input(keys, 0, false, Some(self.weapon), self.now)
            };
            self.state.update(&self.cfg.wheel, input).0
        }

        fn tap(&mut self, key: u8) -> Option<WheelItem> {
            let lb = self.step(&[ks(key)], 20);
            let drawn = self.state.equip_request.take();
            let fists = lb || std::mem::take(&mut self.state.unarmed_request);
            assert!(!(fists && drawn.is_some()));
            let _ = self.step(&[], 20);
            drawn
        }

        fn settle(&mut self, sector: u8, item: Option<(WheelItem, u32)>) {
            self.weapon = item.map_or(WEAPON_UNARMED, |(_, w)| w);
            self.live.in_hand_sector = Some(if item.is_some() { sector } else { UNARMED_SECTOR });
            if let Some((item, weapon_hash)) = item {
                self.live.slots[usize::from(sector)] = Some(LiveWheelSlot { item, weapon_hash });
            }
            let _ = self.step(&[], 2_000);
        }
    }

    #[test]
    fn slot_key_of_the_gun_in_hand_puts_it_away_and_draws_it_first_again() {
        let mut p = SlotKeyPlayer::new();
        for _ in 0..3 {
            assert_eq!(p.tap(b'5'), Some(RIFLE));
            p.settle(4, Some((RIFLE, 11)));
            assert!(p.step(&[ks(b'5')], 20), "the fists key's tap of LB");
            assert_eq!(p.state.equip_request, None);
            p.settle(4, None);
        }
        assert_eq!(p.tap(b'5'), Some(RIFLE));
        p.settle(4, Some((RIFLE, 11)));
        assert_eq!(p.tap(b'7'), Some(RIFLE), "a twin gun in the other slot is another weapon");
    }

    #[test]
    fn slot_key_goes_round_the_items_of_its_slot_then_fists() {
        let mut p = SlotKeyPlayer::new();
        p.live.slots[7] = Some(LiveWheelSlot { item: MOLOTOV, weapon_hash: 13 });
        for _ in 0..2 {
            for (item, weapon) in [(MOLOTOV, 13), (MINE, 14), (GRENADE, 12)] {
                assert_eq!(p.tap(b'8'), Some(item));
                p.settle(7, Some((item, weapon)));
            }
            assert_eq!(p.tap(b'8'), None);
            assert_eq!(p.state.prefer_request.take(), Some(MOLOTOV));
            p.settle(7, None);
            p.live.slots[7] = Some(LiveWheelSlot { item: MOLOTOV, weapon_hash: 13 });
        }
    }

    #[test]
    fn slot_key_follows_what_was_asked_for_while_the_hands_lag() {
        let mut p = SlotKeyPlayer::new();
        assert_eq!(p.tap(b'8'), Some(GRENADE));
        assert_eq!(p.tap(b'8'), Some(MOLOTOV));
        assert_eq!(p.tap(b'8'), Some(MINE));
        assert_eq!(p.tap(b'8'), None);
        assert_eq!(p.tap(b'8'), Some(GRENADE));
        p.settle(7, Some((GRENADE, 12)));
        assert_eq!(p.tap(b'3'), None);
        assert_eq!(p.tap(b'8'), Some(GRENADE), "still in the hands, but on its way out");
    }

    #[test]
    fn slot_key_passes_over_an_item_the_game_refuses() {
        let mut p = SlotKeyPlayer::new();
        assert_eq!(p.tap(b'8'), Some(GRENADE));
        p.settle(7, Some((GRENADE, 12)));
        assert_eq!(p.tap(b'8'), Some(MOLOTOV));
        assert!(!p.step(&[], EQUIP_ANSWER_MS));
        let _ = p.step(&[], 5_000);
        assert_eq!(p.tap(b'8'), Some(MINE));
    }

    #[test]
    fn slot_key_never_leaves_an_aiming_player_with_fists() {
        let mut p = SlotKeyPlayer::new();
        p.keep_armed = true;
        assert_eq!(p.tap(b'5'), Some(RIFLE));
        p.settle(4, Some((RIFLE, 11)));
        assert!(!p.step(&[ks(b'5')], 20));
        assert_eq!((p.state.equip_request, p.state.unarmed_request), (None, false));
        let _ = p.step(&[], 20);
        for item in [GRENADE, MOLOTOV, MINE, GRENADE] {
            assert_eq!(p.tap(b'8'), Some(item));
        }
    }

    #[test]
    fn slot_key_equips_the_same_item_again_when_cycling_is_off() {
        let mut p = SlotKeyPlayer::new();
        p.cycle_slots = false;
        for _ in 0..3 {
            assert_eq!(p.tap(b'8'), Some(GRENADE));
            p.settle(7, Some((GRENADE, 12)));
        }
    }

    #[test]
    fn slot_key_never_opens_the_wheel_when_the_game_refuses_to_draw() {
        for cycle_slots in [true, false] {
            let mut p = SlotKeyPlayer::new();
            p.cycle_slots = cycle_slots;
            for _ in 0..2 {
                assert_eq!(p.tap(b'5'), Some(RIFLE));
                for _ in 0..30 {
                    assert!(!p.step(&[], 50));
                }
            }
        }
        let cfg = enhanced("");
        let mut st = WeaponWheelState::new();
        assert_eq!(st.update(&cfg.wheel, wheel_input(&[ks(0x71)], 0, false, Some(1), Instant::now())), (false, None));
        assert_eq!(st.equip_request, None);
    }

    #[test]
    fn an_item_chosen_in_the_wheel_leaves_it_open_while_attachments_and_car_do_not() {
        use larp_core::pad::PadControl as C;
        assert_eq!(items_tab(&[&[C::A], &[C::B], &[C::X], &[C::RightShoulder]]), Some(true));
        assert_eq!(items_tab(&[&[C::RightStick], &[C::A], &[C::B], &[C::X], &[C::RightShoulder]]), Some(true));
        assert_eq!(items_tab(&[&[C::A], &[C::X], &[C::Y], &[C::RightShoulder]]), Some(true));
        assert_eq!(items_tab(&[&[C::Up, C::Down], &[C::A], &[C::X], &[C::Y], &[C::RightShoulder]]), Some(true));
        assert_eq!(items_tab(&[&[C::RightStick], &[C::B], &[C::X], &[C::Y], &[C::RightShoulder]]), Some(false));
        assert_eq!(
            items_tab(&[&[C::RightStick], &[C::A], &[C::B], &[C::X], &[C::Y], &[C::RightShoulder]]),
            Some(false),
            "weapon with attachments stays on weapons tab"
        );
        assert_eq!(
            items_tab(&[&[C::A], &[C::B], &[C::X], &[C::Y], &[C::RightShoulder]]),
            Some(false),
            "car weapon wheel with take ammo pack stays off items tab"
        );
        assert_eq!(
            items_tab(&[&[C::RightStick], &[C::A], &[C::B], &[C::RightShoulder]]),
            None,
            "transient fade-in before X/Y is unknown"
        );
        assert_eq!(items_tab(&[]), None);

        let t_tab = Instant::now();
        let tab_ms = |n: u64| t_tab + std::time::Duration::from_millis(n);
        let mut tracker = Wheels::new();
        assert!(!tracker.update_items_tab(true, false, Some(false), false, tab_ms(0)));
        assert!(tracker.update_items_tab(true, true, Some(false), false, tab_ms(20)));
        assert!(tracker.update_items_tab(true, false, Some(false), false, tab_ms(300)));
        assert!(!tracker.update_items_tab(true, true, Some(true), false, tab_ms(320)));
        assert!(!tracker.update_items_tab(true, false, Some(true), false, tab_ms(350)));
        assert!(!tracker.update_items_tab(true, false, Some(false), false, tab_ms(600)));
        assert!(tracker.update_items_tab(true, false, Some(true), false, tab_ms(650)));
        assert!(!tracker.update_items_tab(false, false, None, false, tab_ms(700)));

        let mut wheel_st = WeaponWheelState::new();
        let mut tab_track = Wheels::new();
        let wcfg = enhanced("");
        let _ = wheel_st.update(
            &wcfg.wheel,
            WheelInput {
                on_foot: false,
                items_tab: Some(tab_track.update_items_tab(true, false, Some(false), false, tab_ms(1000))),
                ..wheel_input(&[], 0, true, Some(WEAPON_UNARMED), tab_ms(1000))
            },
        );
        assert_eq!(wheel_st.slot, UNARMED_SECTOR);
        let on_items = tab_track.update_items_tab(true, true, Some(false), false, tab_ms(1050));
        assert!(on_items);
        let _ = wheel_st.update(
            &wcfg.wheel,
            WheelInput { on_foot: false, items_tab: Some(on_items), ..wheel_input(&[], 0, true, Some(WEAPON_UNARMED), tab_ms(1050)) },
        );
        for (step, expected) in [1u8, 0, 7, 6, 5].into_iter().enumerate() {
            let t = tab_ms(1100 + step as u64 * 100);
            let raw_prompt = Some(expected == 0);
            let still_items = tab_track.update_items_tab(true, false, raw_prompt, false, t);
            assert!(still_items);
            let _ = wheel_st.update(
                &wcfg.wheel,
                WheelInput { on_foot: false, items_tab: Some(still_items), ..wheel_input(&[], MB_WHEEL_UP, true, Some(WEAPON_UNARMED), t) },
            );
            let _ = wheel_st.update(
                &wcfg.wheel,
                WheelInput { on_foot: false, items_tab: Some(still_items), ..wheel_input(&[], 0, true, Some(WEAPON_UNARMED), t + std::time::Duration::from_millis(20)) },
            );
            assert_eq!(wheel_st.slot, expected);
        }

        let cfg = enhanced("");
        let weapons_sit = Situation { wheel_open: true, open_wheel: OpenWheel::Weapons, ..Situation::PLAY };
        let items_sit = Situation { wheel_items_tab: true, ..weapons_sit };
        let car_items_sit = Situation { in_vehicle: true, driving: true, ..items_sit };
        assert_eq!(weapons_sit.press_of(&cfg, 0x01).buttons & A, 0, "LMB selects without pressing A on Weapons tab");
        assert_eq!(weapons_sit.press_of(&cfg, 0x0D).buttons & A, A, "wheel_a (Enter) sends A on Weapons tab");
        assert_eq!(items_sit.press_of(&cfg, 0x01).buttons & A, A, "LMB sends A on Items tab");
        assert_eq!(car_items_sit.press_of(&cfg, 0x01).buttons & A, A, "LMB sends A on Items tab in a car");
        assert_eq!(car_items_sit.press_of(&cfg, 0x01).right_trigger, 0.0, "LMB does not fire in a car on Items tab");
        let keys_w = weapons_sit.prompt_keys(&cfg);
        let keys_i = items_sit.prompt_keys(&cfg);
        assert_eq!(keys_of(&keys_w, C::A)[0], 0x0D, "Weapons tab A prompt shows wheel_a, not LMB");
        assert_eq!(keys_of(&keys_i, C::A)[0], 0x01, "Items tab A prompt shows LMB");

        let t0 = Instant::now();
        let at = |ms: u64| t0 + std::time::Duration::from_millis(ms);
        let mut wheel = WheelToggle::new();
        let _ = wheel.update(true, true, false, false, at(0));
        assert!(wheel.update(false, true, false, true, at(300)));
        for n in [1_000, 2_000] {
            wheel.pick(true, true, at(n));
            wheel.pick(true, false, at(n + 50));
            wheel.pick(false, false, at(n + 100));
            assert!(wheel.update(false, true, false, true, at(n + 500)));
        }
        wheel.pick(true, false, at(3_000));
        wheel.pick(false, false, at(3_200));
        assert!(!wheel.update(false, true, false, true, at(3_210)), "a weapon, or the key that closes");
    }

    #[test]
    fn the_radio_list_scrolls_one_entry_a_notch_and_stops() {
        let cfg = enhanced("");
        let ms = |n: u64| std::time::Duration::from_millis(n);
        let t0 = Instant::now();
        let mut st = WeaponWheelState::new();
        // Opened without LB, with the mouse off the stick.
        let mut at = |mb: u32, n: u64| {
            let input = WheelInput { lb: false, mouse_enabled: false, ..wheel_input(&[], mb, true, None, t0 + ms(n)) };
            st.update(&cfg.wheel, WheelInput { on_foot: false, ..input }).1.unwrap()
        };
        assert_eq!(at(0, 0), (0.0, 0.0));
        assert_eq!(at(MB_WHEEL_DOWN, 10), (0.0, -1.0));
        assert_eq!(at(0, 60), (0.0, -1.0));
        for n in [100, 200, 1_000, 5_000] {
            assert_eq!(at(0, n), (0.0, 0.0), "{n} ms: no more than the one push");
        }
        // Two notches up: two pushes with a rest between.
        assert_eq!(at(MB_WHEEL_UP, 5_010), (0.0, 1.0));
        assert_eq!(at(0, 5_040), (0.0, 1.0));
        assert_eq!(at(MB_WHEEL_UP, 5_060), (0.0, 1.0));
        assert_eq!(at(0, 5_100), (0.0, 0.0));
        assert_eq!(at(0, 5_170), (0.0, 1.0));
        assert_eq!(at(0, 5_260), (0.0, 0.0));
        assert_eq!(at(0, 9_000), (0.0, 0.0));
    }

    /// The prompts of [`prompted_buttons`], one icon for each control.
    fn icons(controls: &[larp_core::pad::PadControl]) -> Vec<&'static [larp_core::pad::PadControl]> {
        controls.iter().map(|&c| &*Box::leak(vec![c].into_boxed_slice())).collect()
    }

    /// What `key` presses on foot and unarmed, for the prompts `shown`.
    fn prompted_for(key: PromptKey, shown: &[larp_core::pad::PadControl], aiming: bool) -> Option<u32> {
        prompted_buttons(&icons(shown), false, aiming, true)[key as usize]
    }

    #[test]
    fn a_click_presses_the_prompted_button_unless_a_trigger_is_prompted() {
        use larp_core::pad::PadControl as C;
        let click = |shown: &[C]| prompted_for(PromptKey::Click, shown, false);
        assert_eq!(click(&[]), None);
        assert_eq!(click(&[C::A]), Some(A));
        assert_eq!(click(&[C::RightShoulder]), None, "lone RB is surfaced Dive (SwimDown)");
        assert_eq!(click(&[C::B, C::RightShoulder, C::LeftTrigger]), Some(RIGHT_SHOULDER));
        assert_eq!(click(&[C::RightShoulder, C::A]), Some(A));
        assert_eq!(click(&[C::LeftShoulder]), None, "LB opens the weapon wheel");
        // Lifting weights: the triggers are held while A is pressed.
        assert_eq!(click(&[C::A, C::LeftTrigger, C::RightTrigger]), None);
        assert_eq!(click(&[C::A, C::RightTrigger]), None);
        assert_eq!(click(&[C::B, C::LeftStickUp]), None);
        // Aiming keeps the click, but where A and B are offered the aim key is the back key.
        assert_eq!(prompted_for(PromptKey::Click, &[C::A], true), None);
        assert_eq!(prompted_for(PromptKey::Click, &[C::A, C::B], true), Some(A));
        assert_eq!(prompted_for(PromptKey::Back, &[C::A, C::B], true), Some(B));
        assert_eq!(prompted_for(PromptKey::Back, &[C::B], false), None);
        // A drawn weapon keeps the mouse.
        let armed = prompted_buttons(&icons(&[C::A, C::B]), false, false, false);
        assert_eq!(armed, [None; PROMPT_KEYS]);
    }

    #[test]
    fn on_the_phone_a_click_presses_only_a_lone_shoulder_prompt() {
        use larp_core::pad::PadControl as C;
        let click = |shown: &[C]| prompted_buttons(&icons(shown), true, false, true)[PromptKey::PhoneSelect as usize];
        assert_eq!(click(&[C::LeftShoulder]), Some(LEFT_SHOULDER));
        assert_eq!(click(&[C::RightShoulder]), Some(RIGHT_SHOULDER));
        // Tabs, or A on screen: the select key is A.
        assert_eq!(click(&[C::LeftShoulder, C::RightShoulder]), None);
        assert_eq!(click(&[C::A, C::RightShoulder]), None);
        assert_eq!(click(&[C::RightShoulder, C::RightTrigger]), None);
    }

    #[test]
    fn focusing_on_someone_puts_the_options_on_the_focus_keys() {
        use larp_core::pad::PadControl as C;
        let keys = |shown: &[C], aiming: bool| {
            [PromptKey::FocusMain, PromptKey::FocusA, PromptKey::FocusB, PromptKey::FocusY]
                .map(|key| prompted_for(key, shown, aiming))
        };
        let lt = C::LeftTrigger;
        assert_eq!(keys(&[C::X, lt], true), [Some(X), None, None, None]);
        assert_eq!(keys(&[C::B, C::X, C::Y, lt], true), [Some(X), None, Some(B), Some(Y)]);
        // The main option is whichever there is.
        assert_eq!(keys(&[C::Y, lt], true), [Some(Y), None, None, Some(Y)]);
        assert_eq!(keys(&[C::A, C::Y, lt], true), [Some(A), Some(A), None, Some(Y)]);
        // Not before Aim is held, nor in a fight, where the click is a punch.
        assert_eq!(keys(&[C::X, lt], false), [None; 4]);
        assert_eq!(keys(&[C::A, C::B, lt, C::RightTrigger], true), [None; 4]);
        assert_eq!(keys(&[lt], true), [None; 4]);
        // E picks the target on the right where there is one.
        let sideways: &[C] = &[C::Left, C::Right];
        let shown = [sideways, &[C::A], &[C::LeftTrigger]];
        let pressed = prompted_buttons(&shown, false, true, true);
        assert_eq!(pressed[PromptKey::FocusA as usize], None);
        assert_eq!((pressed[PromptKey::Left as usize], pressed[PromptKey::Right as usize]), (Some(LEFT), Some(RIGHT)));
    }

    #[test]
    fn swimming_dives_and_comes_up_on_its_own_keys() {
        use larp_core::pad::PadControl as C;
        let pressed = |shown: &[C]| {
            [PromptKey::SwimUp, PromptKey::SwimDown, PromptKey::Click].map(|key| prompted_for(key, shown, false))
        };
        assert_eq!(pressed(&[C::X, C::RightShoulder]), [Some(X), Some(RIGHT_SHOULDER), None]);
        // Surfaced in water shows only [RB] Dive: uses SwimDown (Dive key), not LMB.
        assert_eq!(pressed(&[C::RightShoulder]), [None, Some(RIGHT_SHOULDER), None]);
        // Holding a drink with LT + B + RB still uses LMB (Click).
        assert_eq!(pressed(&[C::B, C::RightShoulder, C::LeftTrigger]), [None, None, Some(RIGHT_SHOULDER)]);
        assert_eq!(pressed(&[C::X, C::LeftShoulder, C::RightShoulder, C::Menu])[..2], [None, None]);
    }

    #[test]
    fn holding_dpad_down_puts_its_options_on_their_own_keys() {
        use larp_core::pad::PadControl as C;
        let overlay = [C::Down, C::X, C::LeftShoulder, C::RightShoulder, C::Menu];
        let pressed = quick_buttons(&icons(&overlay)).unwrap();
        assert_eq!(pressed[PromptKey::QuickPrev as usize], Some(LEFT_SHOULDER));
        assert_eq!(pressed[PromptKey::QuickNext as usize], Some(RIGHT_SHOULDER));
        assert_eq!(pressed[PromptKey::Click as usize], None, "a click stays gameplay's");
        // A shop's tabs, the weapon wheel.
        assert!(quick_buttons(&icons(&[C::A, C::B, C::X, C::LeftShoulder, C::RightShoulder])).is_none());
        assert!(quick_buttons(&icons(&[C::X, C::Y, C::RightShoulder])).is_none());
    }

    #[test]
    fn the_stash_is_a_menu_by_its_prompts() {
        use larp_core::pad::PadControl as C;
        let sideways: &[C] = &[C::Left, C::Right];
        let mut stash = icons(&[C::A, C::B, C::LeftShoulder, C::RightShoulder]);
        stash.push(sideways);
        assert!(menu_prompted(&stash));
        stash.extend(icons(&[C::LeftTrigger]));
        assert!(!menu_prompted(&stash));
        // At the wheel of a car.
        assert!(!menu_prompted(&icons(&[C::A, C::LeftShoulder, C::RightShoulder])));
    }

    #[test]
    fn prompts_name_the_keys_of_the_situation() {
        use larp_core::pad::PadControl as C;
        let cfg = enhanced("");
        let first = |at: Situation, control: C| {
            at.prompt_keys(&cfg).iter().find(|(c, _)| *c == control).and_then(|(_, vks)| vks.first().copied())
        };
        let play = Situation::PLAY;
        let prompted = |shown: &[C], aiming: bool| Situation { prompted: prompted_buttons(&icons(shown), false, aiming, true), ..play };
        let (click, dive_rb) = (prompted(&[C::A, C::B], false), prompted(&[C::RightShoulder], false));
        assert_eq!((first(play, C::A), first(play, C::RightShoulder)), (Some(0x10), Some(b'Q')));
        assert_eq!((first(click, C::A), first(click, C::B)), (Some(0x01), Some(0x02)));
        assert_eq!((first(dive_rb, C::A), first(dive_rb, C::RightShoulder)), (Some(0x10), Some(0x11)));
        let focus = prompted(&[C::X, C::A, C::B, C::Y, C::LeftTrigger], true);
        assert_eq!([C::X, C::A, C::B, C::Y, C::LeftTrigger].map(|c| first(focus, c).unwrap()), [0x01, b'E', b'R', b'F', 0x02]);
        // A click is the main option, whichever button that is.
        assert_eq!(first(prompted(&[C::Y, C::LeftTrigger], true), C::Y), Some(0x01));
        let wheel = Situation { wheel_open: true, open_wheel: OpenWheel::Weapons, ..play };
        let items = [C::A, C::B, C::X, C::Y, C::LeftTrigger, C::RightTrigger, C::RightShoulder];
        assert_eq!(items.map(|c| first(wheel, c).unwrap()), [0x0D, b'G', 0x20, b'F', b'Q', b'E', b'R']);
        let wheel_items = Situation { wheel_items_tab: true, ..wheel };
        assert_eq!(first(wheel_items, C::A), Some(0x01));
        let overlay = [C::LeftShoulder, C::RightShoulder, C::X, C::Menu];
        let quick = Situation { prompted: quick_buttons(&icons(&overlay)).unwrap(), ..play };
        assert_eq!(overlay.map(|c| first(quick, c).unwrap()), [b'Q', b'E', 0x20, b'F']);
        let arcade = Situation { context: MenuContext::Arcade, can_open: false, ..play };
        assert_eq!([C::A, C::B, C::Y].map(|c| first(arcade, c).unwrap()), [0x01, 0x02, b'F']);
        // A game that asks for the D-pad has the move keys on it, one for the stick does not.
        const WASD: [u8; 4] = *b"WSAD";
        let dpad = [C::Up, C::Down, C::Left, C::Right];
        let puzzle = Situation { arcade_dpad: true, ..arcade };
        assert_eq!(dpad.map(|c| first(puzzle, c).unwrap()), WASD);
        let stick = [C::LeftStickUp, C::LeftStickDown, C::LeftStickLeft, C::LeftStickRight];
        assert_eq!(stick.map(|c| first(arcade, c).unwrap()), WASD);
        let mut asked = ArcadeStick::default();
        assert!(!asked.dpad(true, &icons(&[C::A])) && asked.dpad(true, &[&dpad]) && asked.dpad(true, &icons(&[C::A])));
        assert!(!asked.dpad(true, &[&stick]) && asked.dpad(true, &[&dpad]) && !asked.dpad(false, &[&dpad]));
        let games = Situation { context: MenuContext::Menu, menu_sideways: true, can_open: false, ..play };
        assert_eq!([C::Left, C::Right, C::A, C::B].map(|c| first(games, c).unwrap()), [b'A', b'D', 0x01, 0x02]);
        let cfg = enhanced("");
        assert_eq!([VK_WHEEL_UP, VK_WHEEL_DOWN].map(|vk| games.press_of(&cfg, vk).buttons), [LEFT, RIGHT]);
        let map = Situation { context: MenuContext::Map, map_open: true, can_open: false, ..play };
        assert_eq!((first(map, C::RightTrigger), first(map, C::A)), (Some(VK_WHEEL_UP), Some(0x01)));
        assert_eq!((first(prompted(&[C::Left], false), C::Left), first(play, C::Left)), (Some(b'Q'), Some(0x25)));
        let car = Situation { in_vehicle: true, driving: true, slots_equip: false, slot_holsters: false, ..play };
        assert_eq!((first(car, C::RightTrigger), first(car, C::A)), (Some(b'W'), Some(0x20)));
        let radio = Situation { wheel_open: true, open_wheel: OpenWheel::Radio, ..car };
        let menu = [C::A, C::LeftShoulder, C::RightShoulder, C::RightStickUp, C::RightStickDown];
        assert_eq!(menu.map(|c| first(radio, c).unwrap()), [0x01, b'A', b'D', b'W', b'S']);
        assert_eq!([C::X, C::LeftTrigger, C::RightTrigger].map(|c| first(radio, c).unwrap()), [0x20, b'Z', b'X']);
        assert_eq!(first(play, C::RightStickUp), None, "the mouse looks");
        let phone = Situation { context: MenuContext::Phone, can_open: false, ..play };
        assert_eq!([C::A, C::Up, C::Down, C::Left].map(|c| first(phone, c).unwrap()), [0x01, VK_WHEEL_UP, VK_WHEEL_DOWN, 0x25]);
        assert!(asks_sideways(&[&[C::Left, C::Right], &[C::A]]));
        let home = Situation { phone_sideways: true, ..phone };
        assert_eq!([C::Left, C::Right, C::Up].map(|c| first(home, c).unwrap()), [VK_WHEEL_UP, VK_WHEEL_DOWN, 0x26]);
        let thread = Situation { phone_scrolls: true, ..phone };
        assert_eq!([C::RightStickUp, C::RightStickDown].map(|c| first(thread, c).unwrap()), [VK_WHEEL_UP, VK_WHEEL_DOWN]);
        let shutter = Situation { prompted: prompted_buttons(&icons(&[C::RightShoulder]), true, false, true), ..phone };
        assert_eq!((first(phone, C::RightShoulder), first(shutter, C::RightShoulder)), (Some(b'E'), Some(0x01)));
        let flying = Situation { flying: true, driving: false, ..car };
        assert_eq!((first(flying, C::RightTrigger), first(flying, C::X)), (Some(0x10), Some(b'Q')));
        // "Down" in the text of a setting is the key of play, not the menu's.
        let cfg = enhanced("dpad_down = WheelDown, Down\nmenu_down = S\n");
        let larp_game::prompts::ControlKeys { keys, alone, .. } = IN_MENU.control_keys(&cfg);
        assert!(alone.contains(&(C::Down, vec![VK_WHEEL_DOWN, 0x28])), "{alone:?}");
        assert_eq!(keys_of(&keys, C::LeftStickDown), [b'S']);
    }

    /// The prompts of hours of play, one screen a line: what is up, the seat,
    /// and each icon with its controls.
    const RECORDED: &str = include_str!("mouse/recorded_prompts.txt");

    /// A line of [`RECORDED`] as [`mnk_pad`] sees it, unarmed.
    fn recorded(cfg: &Bindings, line: &str) -> (Situation, Vec<&'static [larp_core::pad::PadControl]>) {
        let mut words = line.split(' ');
        let (up, seat) = (words.next().unwrap(), words.next().unwrap());
        let shown: Vec<&'static [larp_core::pad::PadControl]> = words
            .map(|icon| {
                let all = larp_game::prompts::icon_controls();
                all.into_iter().find(|c| c.iter().map(|c| format!("{c:?}")).collect::<Vec<_>>().join("+") == icon).unwrap()
            })
            .collect();
        let mut ui = crate::mousehook::UiState {
            phone_screens: Some(if up == "phone" { 2 } else { 0 }),
            phone_top_screen: None,
            phone_focus_horizontal: None,
            menu: up == "menu" || up == "games",
            menu_sideways: up == "games",
            phone: up == "phone" || up == "bed",
            arcade: up == "arcade",
            radial_wheel: up == "wheel",
        };
        correct_by_prompts(&mut ui, &shown);
        let map_open = up == "map";
        let context = key_context(cfg, true, ui, map_open);
        let in_vehicle = seat == "car" && !matches!(context, MenuContext::Menu | MenuContext::Map);
        let can_open = context == MenuContext::None && !ui.menu && !ui.phone && !map_open;
        let aiming = shown.contains(&[larp_core::pad::PadControl::LeftTrigger].as_slice());
        let open_wheel = match (ui.radial_wheel, in_vehicle) {
            (false, _) => OpenWheel::None,
            (true, false) => OpenWheel::Weapons,
            (true, true) => OpenWheel::Radio,
        };
        let partner_open =
            can_open && !ui.radial_wheel && quick_buttons(&shown).is_none() && partner_menu_prompted(&shown);
        let situation = Situation {
            context,
            menu_sideways: ui.menu_sideways,
            menu_scrolls: ui.menu && asks_to_scroll(&shown),
            menu_free_cam: ui.menu && asks_menu_free_cam(&shown),
            arcade_dpad: ArcadeStick::default().dpad(context == MenuContext::Arcade, &shown),
            phone_sideways: ui.phone && asks_sideways(&shown),
            phone_scrolls: ui.phone && asks_to_scroll(&shown),
            map_open,
            focus_tip: !map_open && asks_for_focus(&shown),
            wheel_open: ui.radial_wheel,
            wheel_items_tab: false,
            wheel_dpad_ud: open_wheel == OpenWheel::Weapons && wheel_dpad_ud_prompted(&shown),
            partner_open,
            open_wheel,
            can_open,
            in_vehicle,
            driving: in_vehicle,
            cinematic: false,
            flying: false,
            aim_zoom: false,
            aim_scoped: false,
            slots_equip: can_open && !in_vehicle,
            slot_holsters: can_open && !in_vehicle,
            prompted: if map_open || partner_open { [None; PROMPT_KEYS] } else { prompted_here(&shown, context, ui, !in_vehicle, aiming, true) },
            base: base_wanted(cfg, &shown, in_vehicle),
        };
        (situation, shown)
    }

    /// Every prompt recorded has a key, and that key presses it. With `SHOW_INI`
    /// naming a `controls.ini`, prints what each screen shows with it.
    #[test]
    fn every_recorded_prompt_has_a_key_that_presses_it() {
        use larp_core::pad::PadControl as C;
        const LOOK: [C; 4] = [C::RightStickUp, C::RightStickDown, C::RightStickLeft, C::RightStickRight];
        let show = std::env::var("SHOW_INI").ok().map(|path| std::fs::read_to_string(path).unwrap());
        let cfg = match &show {
            Some(ini) => build_bindings(&parse_ini_text(ini)),
            None => enhanced(""),
        };
        let usual = usual_keys(&cfg);
        for line in RECORDED.lines() {
            let (at, shown) = recorded(&cfg, line);
            let keys = at.control_keys(&cfg);
            let first = |keys: &larp_game::prompts::ControlKeys, icon: &[C]| -> Vec<Option<u8>> {
                let list = if icon.len() == 1 && keys.alone.iter().any(|(c, _)| *c == icon[0]) { &keys.alone } else { &keys.keys };
                icon.iter().map(|c| list.iter().find(|(k, _)| k == c).and_then(|(_, vks)| vks.first().copied())).collect()
            };
            let mut text = format!("{}:", line.split(' ').take(2).collect::<Vec<_>>().join(" "));
            for icon in &shown {
                let labels = first(&keys, icon);
                let names: Vec<_> = labels.iter().map(|vk| vk.map_or("-".to_owned(), vk_name)).collect();
                text += &format!("  {:?}={}", icon[0], names.join("/"));
                // The mouse turns the right stick elsewhere.
                let looks = LOOK.contains(&icon[0]) && !at.phone_scrolls && !at.menu_scrolls && at.open_wheel != OpenWheel::Radio;
                if show.is_none() && !looks {
                    assert!(!labels.contains(&None), "{line}: {icon:?} has no key");
                }
                // A cap of several keys is drawn with the movie, so each must be of a usual situation.
                let drawn = labels.len() == 1 || labels.contains(&None) || usual.iter().any(|set| first(set, icon) == labels);
                assert!(drawn, "{line}: {icon:?} shows {names:?}, which no usual situation does");
            }
            if show.is_some() {
                println!("{text}");
            }
        }
    }

    /// The situation with `shown` on screen, as [`mnk_pad`] has it.
    fn asked(cfg: &Bindings, at: Situation, shown: &[larp_core::pad::PadControl], unarmed: bool) -> Situation {
        let shown = icons(shown);
        Situation { prompted: prompted_buttons(&shown, false, false, unarmed), base: base_wanted(cfg, &shown, at.driving), ..at }
    }

    #[test]
    fn a_fallback_key_answers_a_prompt_nothing_else_does() {
        use larp_core::pad::PadControl as C;
        let cfg = enhanced("");
        let first = |cfg: &Bindings, shown: &[C], unarmed: bool, control: C| {
            keys_of(&asked(cfg, Situation::PLAY, shown, unarmed).prompt_keys(cfg), control)[0]
        };
        assert_eq!(first(&cfg, &[C::A, C::LeftTrigger, C::RightTrigger], true, C::A), b'E', "lifting a weight");
        assert_eq!(first(&cfg, &[C::A], false, C::A), b'E', "with a weapon drawn");
        assert_eq!(first(&cfg, &[C::A], true, C::A), 0x01, "the prompts' own key comes first");
        // E picks the one on the right, so the next key of the row is A.
        assert_eq!(first(&cfg, &[C::Left, C::Right, C::A], false, C::A), 0x0D);
        // F leaves a car where that is on offer.
        let f = enhanced("base_a = F, E\nbase_y = none\n");
        assert_eq!((first(&f, &[C::A], false, C::A), first(&f, &[C::A, C::Y], false, C::A)), (b'F', b'E'));
        let buttons = |at: Situation, vk: u8| at.press_of(&cfg, vk).buttons;
        assert_eq!(buttons(asked(&cfg, Situation::PLAY, &[C::A], false), b'E'), A);
        assert_eq!(buttons(Situation::PLAY, b'E'), RIGHT, "with nothing asked it is interact");
        assert_eq!(buttons(asked(&cfg, Situation::PLAY, &[C::A], false), 0x10), A, "sprint is still A");
        // At the wheel its own section has E (drive_right) and Shift (horn / nitrous).
        let car = Situation { in_vehicle: true, driving: true, slots_equip: false, slot_holsters: false, ..Situation::PLAY };
        assert_eq!(asked(&cfg, car, &[C::A], false).press_of(&cfg, b'E').left_y, 1.0, "lean_forward");
        assert_eq!(buttons(asked(&cfg, car, &[C::A], false), 0x10), LEFT_STICK, "the horn / nitrous");
        // In a menu E is the next tab.
        let menu = Situation { context: MenuContext::Menu, can_open: false, ..Situation::PLAY };
        assert_eq!(buttons(asked(&cfg, menu, &[C::A, C::RightShoulder], true), b'E'), RIGHT_SHOULDER);
        let triggers = enhanced("aim_key = none\nshoot_key = none\nbase_lt = K\nbase_rt = L\n");
        let at = asked(&triggers, Situation::PLAY, &[C::LeftTrigger, C::RightTrigger], true);
        assert_eq!((at.press_of(&triggers, b'K').left_trigger, at.press_of(&triggers, b'L').right_trigger), (1.0, 1.0));
        // Modern has none, and is as it was.
        assert_eq!((default_bindings().base.len(), base_wanted(&default_bindings(), &icons(&[C::A]), false)), (0, 0));
    }

    #[test]
    fn a_fallback_key_may_be_on_two_buttons_and_keeps_its_job_while_held() {
        use larp_core::pad::PadControl as C;
        let cfg = enhanced("base_a = K\nbase_b = K, R\nprompt_click = none\nprompt_back = none\n");
        let pressed = |shown: &[C]| {
            let at = Situation { base: base_wanted(&cfg, &icons(shown), false), ..Situation::PLAY };
            at.press_of(&cfg, b'K').buttons
        };
        assert_eq!((pressed(&[C::A]), pressed(&[C::B]), pressed(&[C::A, C::B])), (A, B, A), "the first, with both on screen");
        assert!(refuses("base_b", b'E').is_none());
        let mut latch = BaseLatch::default();
        assert_eq!(latch.update(0b01, 0b01), 0b01);
        assert_eq!(latch.update(0b00, 0b01), 0b01, "its prompt is gone, and it is still held");
        assert_eq!(latch.update(0b01, 0b00), 0);
        assert_eq!(latch.update(0b00, 0b01), 0, "pressed with nothing asked");
        assert_eq!(latch.update(0b01, 0b01), 0, "it stays what it was");
    }

    #[test]
    fn a_click_drinks_whether_or_not_the_drink_is_raised() {
        use larp_core::pad::PadControl as C;
        for aiming in [false, true] {
            let drink = |shown: &[C]| prompted_for(PromptKey::Click, shown, aiming);
            assert_eq!(drink(&[C::B, C::LeftTrigger, C::RightShoulder]), Some(RIGHT_SHOULDER));
            assert_eq!(drink(&[C::X, C::LeftTrigger, C::RightShoulder]), None, "someone to focus on");
            assert_eq!(drink(&[C::LeftTrigger, C::RightShoulder]), None, "cover");
            assert_eq!(prompted_for(PromptKey::FocusMain, &[C::B, C::LeftTrigger, C::RightShoulder], aiming), None);
        }
    }

    #[test]
    fn a_click_does_not_punch_where_the_trigger_is_prompted() {
        use larp_core::pad::PadControl as C;
        let bar = icons(&[C::B, C::LeftTrigger, C::RightTrigger]);
        let drink = icons(&[C::B, C::RightShoulder]);
        for melee in [X, B] {
            assert!(!click_is_taken(&[], melee) && !click_is_taken(&icons(&[C::X, C::LeftTrigger]), melee));
            assert!(click_is_taken(&bar, melee));
            assert_eq!(click_is_taken(&drink, melee), melee == B, "the Classic scheme's punch puts it down");
        }
        let t0 = Instant::now();
        let at = |ms: u64| t0 + std::time::Duration::from_millis(ms);
        let mut latch = PunchLatch::default();
        assert!(latch.may_punch(true, false, false, at(0)));
        assert!(!latch.may_punch(true, true, false, at(10)));
        assert!(!latch.may_punch(true, false, false, at(20)), "held past the prompt");
        assert!(latch.may_punch(false, false, false, at(30)) && latch.may_punch(true, false, false, at(40)), "pressed again");
        // A drink is chosen, and the click held long before it is in the hand.
        assert!(!latch.may_punch(false, false, true, at(1_000)));
        assert!(!latch.may_punch(true, false, false, at(2_500)));
        assert!(!latch.may_punch(true, false, false, at(7_000)));
        assert!(latch.may_punch(false, false, false, at(7_100)) && latch.may_punch(true, false, false, at(7_200)));
    }

    #[test]
    fn the_held_options_in_a_vehicle_have_keys_of_their_own() {
        use larp_core::pad::PadControl as C;
        let shown = [C::B, C::X, C::LeftShoulder, C::RightShoulder, C::Menu];
        let cfg = enhanced("");
        let shown_icons = icons(&shown);
        let car = Situation { in_vehicle: true, driving: true, slots_equip: false, slot_holsters: false, ..Situation::PLAY };
        let at = Situation {
            prompted: quick_buttons(&shown_icons).unwrap(),
            base: base_wanted(&cfg, &shown_icons, true),
            ..car
        };
        let keys = at.prompt_keys(&cfg);
        assert_eq!(shown.map(|c| keys_of(&keys, c)[0]), [b'R', 0x20, b'Q', b'E', b'F']);
        let pad = at.press_of(&cfg, b'F');
        assert_eq!(pad.buttons, MENU, "and F does not leave the vehicle");
    }

    #[test]
    fn a_catch_is_photographed_with_its_own_key() {
        use larp_core::pad::PadControl as C;
        let shown = [C::A, C::View];
        assert_eq!(prompted_for(PromptKey::CatchPhoto, &shown, false), Some(A));
        assert_eq!(prompted_buttons(&icons(&shown), false, false, false)[PromptKey::CatchPhoto as usize], Some(A), "rod in hand");
        assert_eq!(prompted_for(PromptKey::CatchPhoto, &[C::A], false), None);
        assert_eq!(prompted_for(PromptKey::CatchPhoto, &[C::A, C::B, C::View], false), None);
    }

    #[test]
    fn the_focus_tip_names_the_focus_key_once() {
        use larp_core::pad::PadControl as C;
        assert!(asks_for_focus(&icons(&[C::LeftStick, C::RightStick, C::B, C::LeftShoulder, C::RightShoulder])));
        assert!(!asks_for_focus(&icons(&[C::LeftStick, C::RightStick, C::A, C::Menu])), "a picture of the controller");
        assert!(!asks_for_focus(&icons(&[C::RightStick])));
        let keys = |ini: &str, focus_tip: bool| {
            Situation { context: MenuContext::Menu, focus_tip, can_open: false, ..Situation::PLAY }.control_keys(&enhanced(ini))
        };
        let tip = keys("focus = NumMultiply\n", true);
        assert_eq!((keys_of(&tip.keys, C::LeftStick), tip.blank), (vec![0x6A], vec![C::RightStick]));
        assert_eq!(keys("focus = NumMultiply\n", false).blank, []);
        assert_eq!(keys("focus = none\n", true).blank, [], "each stick has its own key then");
    }

    #[test]
    fn the_key_that_opened_the_radio_menu_keeps_it_open() {
        let cfg = enhanced("dpad_left = Left\nradio_station_prev = Q, Left\n");
        let car = Situation { in_vehicle: true, driving: true, slots_equip: false, slot_holsters: false, ..Situation::PLAY };
        let menu = Situation { wheel_open: true, open_wheel: OpenWheel::Radio, ..car };
        let left = [KeyState { virtual_key: 0x25, ..Default::default() }];
        let press = |held: &[u8]| {
            let prompt = PromptPress::default();
            let (keys, mb) = strip_keys(&left, 0, |vk| menu.claims(&cfg, &prompt, held, vk));
            menu.press(&cfg, &prompt, held, 0, (&left, 0), (&keys, mb)).buttons
        };
        assert_eq!(press(&[0x25]), LEFT, "held since before it opened");
        assert_eq!(press(&[]), LEFT_SHOULDER, "pressed in it");
    }

    #[test]
    fn a_book_goes_by_the_menus_keys() {
        use larp_core::pad::PadControl as C;
        let cfg = enhanced("menu_select = Enter\nmenu_back = Esc\nmenu_tab_prev = Z\nmenu_tab_next = X\n");
        let first = |shown: &[C], control: C| {
            let at = Situation { prompted: prompted_buttons(&icons(shown), false, false, true), ..Situation::PLAY };
            at.prompt_keys(&cfg).iter().find(|(c, _)| *c == control).and_then(|(_, vks)| vks.first().copied())
        };
        let cover = [C::B, C::X, C::Y, C::RightShoulder];
        assert_eq!(first(&cover, C::B), Some(0x1B));
        assert_eq!(first(&cover, C::RightShoulder), Some(0x0D));
        let page = [C::B, C::Y, C::LeftShoulder, C::RightShoulder];
        assert_eq!([C::LeftShoulder, C::RightShoulder].map(|c| first(&page, c).unwrap()), [b'Z', b'X']);
        assert!(!holds_thing(&icons(&[C::B, C::RightShoulder, C::LeftTrigger])));
        assert!(!holds_thing(&icons(&[C::A, C::B, C::RightShoulder])));
        assert!(!holds_thing(&icons(&[C::Left, C::B, C::RightShoulder])));
    }

    #[test]
    fn in_bed_the_phone_is_one_of_the_choices() {
        use larp_core::pad::PadControl as C;
        let out = |screens: u32, shown: &[C]| {
            let mut ui = crate::mousehook::UiState { phone: true, phone_screens: Some(screens), ..Default::default() };
            correct_by_prompts(&mut ui, &icons(shown));
            ui.phone
        };
        assert!(out(0, &[C::Up]), "the hint to take it out fades once it is out");
        assert!(out(2, &[C::Up, C::A, C::B]), "or stays");
        assert!(!out(0, &[C::Up, C::B, C::X]));
        assert_eq!(prompted_for(PromptKey::UiBack, &[C::Up, C::B, C::X], false), Some(B));
    }

    #[test]
    fn a_click_keeps_its_meaning_until_released() {
        let binds = enhanced("").prompt;
        let t0 = Instant::now();
        let mut keys = PromptKeys::new();
        let with = |click: Option<u32>| {
            let mut prompted = [None; PROMPT_KEYS];
            prompted[PromptKey::Click as usize] = click;
            prompted
        };
        let mut press = |mb: u32, click: Option<u32>| {
            let p = keys.update(&binds, &[], mb, with(click), PromptTriggers::default(), t0);
            (p.buttons, p.claims(&binds, 0x01))
        };
        // Pressed as the trigger, it stays the trigger when only A is prompted.
        assert_eq!(press(MB_LEFT, None), (0, false));
        assert_eq!(press(MB_LEFT, Some(A)), (0, false));
        assert_eq!(press(0, Some(A)), (0, false));
        // Pressed for the prompt, it stays A until released.
        assert_eq!(press(MB_LEFT, Some(A)), (A, true));
        assert_eq!(press(MB_LEFT, None), (A, true));
        assert_eq!(press(0, None), (0, false));
    }

    #[test]
    fn both_mouse_buttons_are_the_triggers_where_a_and_b_are_offered() {
        use larp_core::pad::PadControl as C;
        const BOTH: u32 = MB_LEFT | MB_RIGHT;
        const CHOICE: &[C] = &[C::A, C::B];
        const BAR: &[C] = &[C::B, C::LeftTrigger, C::RightTrigger];
        let cfg = enhanced("");
        // The buttons pressed, and which of the two mouse buttons are gameplay's.
        let run = |polls: &[(u32, &[C], u64)]| {
            let (mut keys, t0) = (PromptKeys::new(), Instant::now());
            let poll = |&(mb, shown, ms): &(u32, &[C], u64)| {
                let shown = icons(shown);
                let prompted = prompted_buttons(&shown, false, mb & MB_RIGHT != 0, true);
                let triggers = PromptTriggers::new(&cfg, &[], mb, &shown);
                let p = keys.update(&cfg.prompt, &[], mb, prompted, triggers, t0 + std::time::Duration::from_millis(ms));
                let free = |vk: u8, bit: u32| if mb & bit != 0 && !p.claims(&cfg.prompt, vk) { bit } else { 0 };
                (p.buttons, free(0x01, MB_LEFT) | free(0x02, MB_RIGHT))
            };
            polls.iter().map(poll).collect::<Vec<_>>()
        };
        // Alone, the back key is B for a moment once it is let go.
        let alone = [(MB_RIGHT, CHOICE, 0), (MB_RIGHT, CHOICE, 400), (0, CHOICE, 410), (0, CHOICE, 480), (0, CHOICE, 500)];
        assert_eq!(run(&alone), [(0, 0), (0, 0), (B, 0), (B, 0), (0, 0)]);
        // With the click, in either order and however late, neither is anything but a trigger.
        let back_first = [(MB_RIGHT, CHOICE, 0), (BOTH, CHOICE, 700), (BOTH, &[], 800), (BOTH, BAR, 850), (0, BAR, 900)];
        assert_eq!(run(&back_first), [(0, 0), (0, BOTH), (0, BOTH), (0, BOTH), (0, 0)]);
        let click_first = [(MB_LEFT, CHOICE, 0), (BOTH, CHOICE, 50), (BOTH, BAR, 100), (MB_LEFT, BAR, 150), (0, BAR, 200)];
        assert_eq!(run(&click_first), [(A, 0), (0, BOTH), (0, BOTH), (0, MB_LEFT), (0, 0)]);
        // Held until the triggers are asked for, the back key is one of them.
        assert_eq!(run(&[(MB_RIGHT, CHOICE, 0), (MB_RIGHT, BAR, 300), (0, BAR, 400)]), [(0, 0), (0, MB_RIGHT), (0, 0)]);
        // A drink is raised with one and drunk with the other.
        let drink: &[C] = &[C::B, C::LeftTrigger, C::RightShoulder];
        assert_eq!(run(&[(MB_RIGHT, drink, 0), (BOTH, drink, 100)]), [(0, MB_RIGHT), (RIGHT_SHOULDER, MB_RIGHT)]);
    }

    #[test]
    fn a_click_held_before_the_drink_is_in_the_hand_drinks() {
        use larp_core::pad::PadControl as C;
        const CHOICE: &[C] = &[C::A, C::B];
        const LOW: &[C] = &[C::B, C::RightShoulder];
        const RAISED: &[C] = &[C::B, C::LeftTrigger, C::RightShoulder];
        let cfg = enhanced("");
        let run = |polls: &[(u32, &[C])]| {
            let mut keys = PromptKeys::new();
            let poll = |&(mb, shown): &(u32, &[C])| {
                let shown = icons(shown);
                let prompted = prompted_buttons(&shown, false, mb & MB_RIGHT != 0, true);
                keys.update(&cfg.prompt, &[], mb, prompted, PromptTriggers::new(&cfg, &[], mb, &shown), Instant::now()).buttons
            };
            polls.iter().map(poll).collect::<Vec<_>>()
        };
        const RB: u32 = RIGHT_SHOULDER;
        assert_eq!(run(&[(0, CHOICE), (MB_LEFT, &[]), (MB_LEFT, LOW), (MB_LEFT, RAISED), (0, LOW)]), [0, 0, RB, RB, 0]);
        // The click that took it, held on.
        assert_eq!(run(&[(MB_LEFT, CHOICE), (MB_LEFT, &[]), (MB_LEFT, LOW)]), [A, A, RB]);
        // Held to throw, it does nothing else once that is no longer offered.
        assert_eq!(run(&[(MB_LEFT, &[C::B, C::RightShoulder, C::RightTrigger]), (MB_LEFT, LOW)]), [0, 0]);
    }

    #[test]
    fn the_wheel_moves_the_left_stick_only_where_a_is_prompted() {
        let binds = enhanced("").prompt;
        let ms = |n: u64| std::time::Duration::from_millis(n);
        let t0 = Instant::now();
        let mut keys = PromptKeys::new();
        let mut at = |mb: u32, click: Option<u32>, after: u64| {
            let mut prompted = [None; PROMPT_KEYS];
            prompted[PromptKey::Click as usize] = click;
            keys.update(&binds, &[], mb, prompted, PromptTriggers::default(), t0 + ms(after))
        };
        let up = at(MB_WHEEL_UP, Some(A), 0);
        assert_eq!((up.left_y, up.wheel, up.buttons), (1.0, true, 0));
        let _ = at(0, Some(A), 40);
        assert_eq!(at(0, Some(A), 90).left_y, 0.0);
        assert_eq!(at(MB_WHEEL_DOWN, Some(A), 200).left_y, -1.0);
        let _ = at(0, Some(A), 300);
        for click in [None, Some(RIGHT_SHOULDER)] {
            let p = at(MB_WHEEL_UP, click, 400);
            assert_eq!((p.left_y, p.wheel), (0.0, false));
            let _ = at(0, click, 500);
        }
    }

    #[test]
    fn the_weapon_wheels_clicks_stay_in_it() {
        let cfg = enhanced("");
        let mut latch = WheelLatch::new();
        let held = |latch: &mut WheelLatch, open: bool, mb: u32| {
            let open = if open { OpenWheel::Weapons } else { OpenWheel::None };
            latch.update(open, &cfg, &[], mb).to_vec()
        };
        // Aim held as the wheel opens does nothing in it, and aims again after it.
        assert_eq!(held(&mut latch, false, MB_RIGHT), []);
        assert_eq!(held(&mut latch, true, MB_RIGHT), [0x02]);
        assert_eq!(held(&mut latch, true, MB_RIGHT | MB_LEFT), [0x02], "the click selects");
        assert_eq!(held(&mut latch, false, MB_RIGHT | MB_LEFT), [0x01], "and does not fire");
        assert_eq!(held(&mut latch, false, MB_RIGHT), []);
        assert_eq!(held(&mut latch, false, MB_RIGHT | MB_LEFT), []);
        let cfg = enhanced("radio_station_next = D\n");
        let mut latch = WheelLatch::new();
        assert!(latch.update(OpenWheel::Radio, &cfg, &[], 0).is_empty());
        assert!(latch.update(OpenWheel::None, &cfg, &[ks(b'D')], 0).is_empty(), "steers on");
    }

    #[test]
    fn a_toggled_wheel_stays_until_pressed_again_or_chosen_from() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + std::time::Duration::from_millis(ms);
        let mut wheel = WheelToggle::new();
        assert!(wheel.update(true, true, false, false, at(0)), "pressed: held until the wheel is up");
        assert!(wheel.update(false, true, false, false, at(50)));
        assert!(wheel.update(false, true, false, true, at(300)));
        assert!(wheel.update(false, true, false, true, at(5_000)), "and for as long as it is");
        assert!(!wheel.update(true, true, false, true, at(5_100)), "pressed again");
        assert!(!wheel.update(false, true, false, true, at(5_150)));
        // A choice closes it, once its key is up and the title had time to see it.
        assert!(wheel.update(true, true, false, false, at(6_000)));
        assert!(wheel.update(false, true, false, true, at(6_300)));
        wheel.pick(true, false, at(6_400));
        assert!(wheel.update(false, true, false, true, at(6_408)));
        wheel.pick(false, false, at(6_440));
        assert!(wheel.update(false, true, false, true, at(6_448)));
        wheel.pick(false, false, at(6_400 + TOGGLE_PICK_MS));
        assert!(!wheel.update(false, true, false, true, at(6_600)));
        // It never came up, the title closed it, or a menu opened.
        assert!(wheel.update(true, true, false, false, at(7_000)));
        assert!(!wheel.update(false, true, false, false, at(7_000 + TOGGLE_OPEN_MS)));
        assert!(wheel.update(true, true, false, false, at(9_000)));
        assert!(wheel.update(false, true, false, true, at(9_200)));
        assert!(!wheel.update(false, true, false, false, at(9_300)));
        assert!(wheel.update(true, true, false, false, at(10_000)));
        assert!(!wheel.update(false, false, false, true, at(10_100)));
        assert!(!wheel.update(true, false, false, false, at(10_200)), "not in a menu");
    }

    #[test]
    fn the_interact_key_answers_a_prompt_for_lb() {
        use larp_core::pad::PadControl as C;
        let cfg = enhanced("");
        let at = |shown: &[C]| {
            let icons = icons(shown);
            let prompted = prompted_buttons(&icons, false, false, false);
            Situation { prompted, base: base_wanted(&cfg, &icons, false), ..Situation::PLAY }
        };
        let first = |shown: &[C], control: C| keys_of(&at(shown).prompt_keys(&cfg), control)[0];
        const TAB: u8 = 0x09;
        // A basketball; a rod; a weapon beside a first aid kit.
        for shown in [&[C::LeftShoulder][..], &[C::Left, C::LeftShoulder], &[C::Y, C::LeftShoulder]] {
            assert_eq!(first(shown, C::LeftShoulder), b'E');
            assert_eq!(at(shown).press_of(&cfg, b'E').buttons, LEFT_SHOULDER);
        }
        assert_eq!(first(&[C::Y, C::LeftShoulder], C::Y), b'F');
        // The weapon wheel's own tip, and where E is for something else there.
        assert_eq!(first(&[], C::LeftShoulder), TAB);
        assert_eq!(first(&[C::X, C::Y, C::LeftShoulder], C::LeftShoulder), TAB);
        let targets = [C::Left, C::Right, C::LeftShoulder, C::LeftTrigger];
        assert_eq!((first(&targets, C::LeftShoulder), first(&targets, C::Right)), (TAB, b'E'));
        assert_eq!((first(&[C::A, C::LeftShoulder], C::LeftShoulder), first(&[C::A, C::LeftShoulder], C::A)), (TAB, b'E'));
    }

    #[test]
    fn a_wheels_toggle_key_is_its_button_where_a_prompt_asks_for_it() {
        use larp_core::pad::PadControl as C;
        let t0 = Instant::now();
        let at = |ms: u64| t0 + std::time::Duration::from_millis(ms);
        let rod: &[&[C]] = &[&[C::Left], &[C::LeftShoulder]];
        assert!(prompts_lb(rod));
        assert!(!prompts_lb(&[&[C::B], &[C::LeftShoulder], &[C::RightShoulder]]));
        let mut wheel = WheelToggle::new();
        assert!(wheel.update(true, true, true, false, at(0)), "pressed");
        assert!(wheel.update(true, true, false, false, at(60)), "the prompt goes as it is taken");
        assert!(!wheel.update(false, true, false, false, at(90)), "a tap");
        // Held long enough for the wheel, it stays open like any other time.
        assert!(wheel.update(true, true, true, false, at(1_000)));
        assert!(wheel.update(true, true, false, true, at(1_300)));
        assert!(wheel.update(false, true, false, true, at(1_400)));
        assert!(!wheel.update(true, true, true, true, at(2_000)), "pressed again");
        assert!(!wheel.update(false, true, true, true, at(2_050)));
        assert!(!wheel.update(true, false, true, false, at(3_000)), "not in a menu");
    }

    #[test]
    fn the_options_of_a_held_button_end_with_it() {
        let binds = enhanced("").prompt;
        let t0 = Instant::now();
        let mut keys = PromptKeys::new();
        let mut press = |quick: bool| {
            let mut prompted = [None; PROMPT_KEYS];
            prompted[PromptKey::QuickPrev as usize] = quick.then_some(LEFT_SHOULDER);
            let p = keys.update(&binds, &[ks(b'Q')], 0, prompted, PromptTriggers::default(), t0);
            (p.buttons, p.claims(&binds, b'Q'))
        };
        assert_eq!(press(true), (LEFT_SHOULDER, true));
        // D-pad Down let go first: no cover, and no LB held on.
        assert_eq!(press(false), (0, true));
    }

    #[test]
    fn the_fists_hotkey_taps_lb_to_put_the_weapon_away() {
        let cfg = bindings_of(&parse_ini_text("wheel_slot_3 = 3\n"));
        assert_eq!(eval_buttons(&cfg, &[ks(b'3')], 0, false, false) & LEFT, 0, "3 no longer presses D-pad Left");
        let ms = |n: u64| std::time::Duration::from_millis(n);
        let t0 = Instant::now();
        let mut st = WeaponWheelState::new();
        let pistol = Some(0xd5dc_4865);
        assert_eq!(st.update(&cfg.wheel, wheel_input(&[ks(b'3')], 0, false, pistol, t0)), (true, None));
        assert_eq!(st.update(&cfg.wheel, wheel_input(&[ks(b'3')], 0, false, pistol, t0 + ms(40))), (true, None));
        let done = t0 + ms(HOLSTER_TAP_MS);
        assert_eq!(st.update(&cfg.wheel, wheel_input(&[ks(b'3')], 0, false, pistol, done)), (false, None));
        // Already on fists: nothing.
        let _ = st.update(&cfg.wheel, wheel_input(&[], 0, false, None, done + ms(20)));
        let fists = Some(WEAPON_UNARMED);
        assert_eq!(st.update(&cfg.wheel, wheel_input(&[ks(b'3')], 0, false, fists, done + ms(40))), (false, None));
        assert_eq!(st.equip_request, None);
    }

    #[test]
    fn drive_by_keys_yield_in_cinematic_camera() {
        let cfg = bindings_of(&parse_ini_text("drive_fire = Mouse4\n"));
        assert_eq!(eval_buttons(&cfg, &[], MB_X1, true, false) & LEFT_SHOULDER, 0);
        assert_ne!(eval_buttons(&cfg, &[], MB_X1, true, true) & LEFT_SHOULDER, 0);
    }

    #[test]
    fn menus_the_phone_and_the_map_take_their_own_keys_when_they_have_any() {
        use crate::mousehook::UiState;
        let play = UiState::default();
        let menu = UiState { menu: true, ..play };
        let phone = UiState { phone: true, ..play };
        // The pause menu opens before the map in it does.
        let cfg = enhanced("");
        assert_eq!(menu_context(&cfg, true, menu, false), MenuContext::Menu);
        assert_eq!(menu_context(&cfg, true, menu, true), MenuContext::Map);
        assert_eq!(menu_context(&cfg, true, play, true), MenuContext::Map);
        assert_eq!(menu_context(&cfg, true, phone, false), MenuContext::Phone);
        assert_eq!(menu_context(&cfg, true, play, false), MenuContext::None);
        let arcade = UiState { arcade: true, ..play };
        assert_eq!(key_context(&cfg, true, arcade, false), MenuContext::Arcade);
        assert_eq!(key_context(&cfg, true, UiState { menu: true, ..arcade }, false), MenuContext::Menu);
        assert_eq!(key_context(&default_bindings(), true, arcade, false), MenuContext::None);
        let games = UiState { menu: true, menu_sideways: true, ..play };
        let sideways = bindings_of(&parse_ini_text("menu_side_prev = WheelUp\n"));
        assert_eq!(key_context(&sideways, true, games, false), MenuContext::Menu);
        assert_eq!(key_context(&sideways, true, menu, false), MenuContext::None);
        assert_eq!(menu_context(&cfg, false, menu, true), MenuContext::None);
        // Without keys of their own menus keep the gameplay keys.
        let modern = default_bindings();
        for map in [false, true] {
            assert_eq!(menu_context(&modern, true, menu, map), MenuContext::None);
        }
    }

    #[test]
    fn the_wheel_zooms_anything_aimed_it_is_bound_for() {
        let cfg = enhanced("");
        // Binoculars and other sights, then a rifle scope; not bare hands.
        assert!(wheel_zooms(&cfg, true, true, false));
        assert!(wheel_zooms(&cfg, true, true, true));
        assert!(!wheel_zooms(&cfg, true, false, false));
        // `scroll_scope_zoom` off.
        assert!(!wheel_zooms(&cfg, false, true, false));
        assert!(!wheel_zooms(&cfg, false, true, true));
        // Rebound to keys, the wheel zooms only rifle scopes.
        let keys = enhanced("aim_zoom_in = Y\naim_zoom_out = H\n");
        assert!(!wheel_zooms(&keys, true, true, false));
        assert!(wheel_zooms(&keys, true, true, true));
        assert_eq!([1, -1, 0].map(|p| wheel_zoom_bits(&keys, p)), [UP, DOWN, 0]);
        // Bound the other way round.
        let back = enhanced("aim_zoom_in = WheelDown\naim_zoom_out = WheelUp\n");
        assert_eq!([1, -1, 0].map(|p| wheel_zoom_bits(&back, p)), [DOWN, UP, 0]);
        // One direction only: the other does nothing.
        let one = enhanced("aim_zoom_out = none\n");
        assert_eq!([1, -1].map(|p| wheel_zoom_bits(&one, p)), [UP, 0]);
    }

    #[test]
    fn the_wheel_is_gameplays_unless_it_zooms() {
        let cfg = enhanced("aim_zoom_in = WheelUp, Y\n");
        let (zoom, (_, mb)) = split_zoom(&cfg, &[], MB_WHEEL_UP, true, true);
        assert_eq!((zoom, mb), (0, 0));
        let (zoom, (_, mb)) = split_zoom(&cfg, &[], MB_WHEEL_UP, true, false);
        assert_eq!((zoom, mb), (0, MB_WHEEL_UP));
        // A key bound to the zoom presses it either way.
        let y = [ks(b'Y')];
        for wheel in [true, false] {
            let (zoom, (keys, _)) = split_zoom(&cfg, &y, 0, true, wheel);
            assert_eq!((zoom, keys.len()), (UP, 0));
        }
    }

    #[test]
    fn aiming_zoom_prompt_uses_aim_zoom_bindings_without_base_fallback() {
        use larp_core::pad::PadControl as C;
        let shown: &[&[C]] = &[&[C::Up, C::Down]];
        let cfg = enhanced("");
        let sit = Situation {
            aim_zoom: true,
            base: base_wanted(&cfg, shown, false),
            ..Situation::PLAY
        };
        let keys = sit.prompt_keys(&cfg);
        let first = |c: C| keys.iter().find(|(k, _)| *k == c).and_then(|(_, v)| v.first().copied());
        assert_eq!(first(C::Up), Some(VK_WHEEL_UP));
        assert_eq!(first(C::Down), Some(VK_WHEEL_DOWN));
        assert!(displayed_base_fallbacks(&sit, &cfg, &[], shown).is_empty());

        let rebound = enhanced("aim_zoom_in = PageUp\naim_zoom_out = PageDown\n");
        let sit_rebound = Situation {
            aim_zoom: true,
            base: base_wanted(&rebound, shown, false),
            ..Situation::PLAY
        };
        let keys = sit_rebound.prompt_keys(&rebound);
        let first = |c: C| keys.iter().find(|(k, _)| *k == c).and_then(|(_, v)| v.first().copied());
        assert_eq!(first(C::Up), Some(0x21));
        assert_eq!(first(C::Down), Some(0x22));
        assert!(displayed_base_fallbacks(&sit_rebound, &rebound, &[], shown).is_empty());

        let reversed = enhanced("aim_zoom_in = WheelDown\naim_zoom_out = WheelUp\n");
        let sit_rev = Situation {
            aim_zoom: true,
            base: base_wanted(&reversed, shown, false),
            ..Situation::PLAY
        };
        let keys = sit_rev.prompt_keys(&reversed);
        let first = |c: C| keys.iter().find(|(k, _)| *k == c).and_then(|(_, v)| v.first().copied());
        assert_eq!(first(C::Up), Some(VK_WHEEL_DOWN));
        assert_eq!(first(C::Down), Some(VK_WHEEL_UP));
        assert_eq!(sit_rev.press_of(&reversed, VK_WHEEL_DOWN).buttons & (UP | DOWN), UP);
        assert_eq!(sit_rev.press_of(&reversed, VK_WHEEL_UP).buttons & (UP | DOWN), DOWN);
        assert!(displayed_base_fallbacks(&sit_rev, &reversed, &[], shown).is_empty());

        let modern = build_bindings(&HashMap::new());
        let sit_scoped = Situation {
            aim_zoom: true,
            aim_scoped: true,
            base: base_wanted(&modern, shown, false),
            ..Situation::PLAY
        };
        let keys = sit_scoped.prompt_keys(&modern);
        let first = |c: C| keys.iter().find(|(k, _)| *k == c).and_then(|(_, v)| v.first().copied());
        assert_eq!(first(C::Up), Some(VK_WHEEL_UP));
        assert_eq!(first(C::Down), Some(VK_WHEEL_DOWN));
    }

    #[test]
    fn claimed_keys_follow_the_physical_layout() {
        // AZERTY: the key printed A sits at Q (0x10). A claim on Q takes it, and leaves printed Q (at A).
        let key = |scan_code, vk: u8| KeyState { scan_code, virtual_key: vk, ..Default::default() };
        let (keys, _) = strip_keys(&[key(0x10, b'A'), key(0x1E, b'Q')], 0, |vk| vk == b'Q');
        assert_eq!(keys.iter().map(|k| k.virtual_key).collect::<Vec<_>>(), vec![b'Q']);
    }

    #[test]
    fn aim_zoom_keys_press_the_d_pad() {
        let cfg = enhanced("");
        assert_eq!(zoom_bits(&cfg, &[], MB_WHEEL_UP), UP);
        assert_eq!(zoom_bits(&cfg, &[], MB_WHEEL_DOWN), DOWN);
        assert_eq!(zoom_bits(&cfg, &[], 0), 0);
    }

    #[test]
    fn driving_fire_and_melee_are_independently_rebindable() {
        let map = parse_ini_text(
            "reload = R\nmelee = F\nenter_vehicle = G\ndrive_fire = Mouse4\n",
        );
        let cfg = bindings_of(&map);

        assert_eq!(eval_buttons(&cfg, &[ks(b'R')], 0, false, false), B);
        assert_eq!(eval_buttons(&cfg, &[ks(b'F')], 0, false, false), X);
        // Another name for `jump` in these files: it took the place of Space.
        assert_eq!(eval_buttons(&cfg, &[ks(0x20)], 0, false, false), 0);
        assert_eq!(eval_buttons(&cfg, &[ks(b'G')], 0, false, false), Y);

        let (mut buttons, mut lt, mut rt, mut ly) = (0u32, 0.0, 0.0, 0.0);
        apply_driving_overrides(&cfg, &[], MB_LEFT, false, false, &mut buttons, &mut lt, &mut rt, &mut 0.0, &mut ly);
        assert_eq!(buttons & RIGHT_SHOULDER, 0);

        apply_driving_overrides(&cfg, &[], MB_X1 | MB_RIGHT, false, false, &mut buttons, &mut lt, &mut rt, &mut 0.0, &mut ly);
        assert_ne!(buttons & RIGHT_SHOULDER, 0);
        assert_eq!(buttons & LEFT_SHOULDER, 0, "RMB never opens the loadout at the wheel");
        assert_eq!(lt, 0.0, "RMB does not brake");

        // If shoot_key overlaps drive_fire on a mouse button, pressing it fires without also accelerating.
        let overlap = bindings_of(&parse_ini_text("shoot_key = Mouse1\ndrive_fire = Mouse1\n"));
        let (mut buttons, mut lt, mut rt, mut ly) = (0u32, 0.0, 0.0, 0.0);
        apply_driving_overrides(&overlap, &[], MB_LEFT, false, false, &mut buttons, &mut lt, &mut rt, &mut 0.0, &mut ly);
        assert_ne!(buttons & RIGHT_SHOULDER, 0);
        assert_eq!(rt, 0.0);
    }

    #[test]
    fn profile_switch_and_inference_preserve_app_hotkeys() {
        let mut raw = String::from("settings_menu = F10\nperf_overlay = F9\n");
        let mut entries = parse_ini_text(&raw);
        assert_eq!(infer_profile(&entries), Profile::Modern);
        apply_profile_to(&mut raw, &mut entries, Profile::Modern, Profile::Classic);
        assert_eq!(entries.get("settings_menu").map(String::as_str), Some("F10"));
        assert_eq!(entries.get("perf_overlay").map(String::as_str), Some("F9"));
        assert_eq!(infer_profile(&entries), Profile::Classic);
        apply_profile_to(&mut raw, &mut entries, Profile::Classic, Profile::Modern);
        assert_eq!(entries.get("settings_menu").map(String::as_str), Some("F10"));
        assert_eq!(entries.get("perf_overlay").map(String::as_str), Some("F9"));
        assert_eq!(infer_profile(&entries), Profile::Modern);
    }

    #[test]
    fn a_preset_moves_the_hotkeys_the_player_did_not_set() {
        let mut raw = String::new();
        let mut entries = HashMap::new();
        let hotkeys = |entries: &HashMap<String, String>| ["settings_menu", "perf_overlay"].map(|key| controls::keys_text(&controls::keys_of(entries, key)));
        apply_profile_to(&mut raw, &mut entries, Profile::Modern, Profile::Enhanced);
        assert_eq!(hotkeys(&entries), ["F10", "F3, F11"]);
        apply_profile_to(&mut raw, &mut entries, Profile::Enhanced, Profile::Custom);
        assert_eq!(hotkeys(&entries), ["F10", "F3, F11"]);
        entries.insert("perf_overlay".to_owned(), "F9".to_owned());
        apply_profile_to(&mut raw, &mut entries, Profile::Custom, Profile::Modern);
        assert_eq!(hotkeys(&entries), ["F1, F10", "F9"]);
        apply_profile_to(&mut raw, &mut entries, Profile::Modern, Profile::Custom);
        assert_eq!(hotkeys(&entries), ["F10", "F9"]);
        assert_eq!(hotkeys(&parse_ini_text(&raw))[0], "F10");
    }

    #[test]
    fn a_latched_key_stays_held_until_pressed_again_or_not_allowed() {
        let mut latch = Latch::new();
        let mut held = |down: bool, allowed| {
            let (keys, mb) = latch.apply(&[0x02, b'Z'], allowed, if down { vec![ks(b'Z')] } else { Vec::new() }, 0);
            any_bound_vk_held(&keys, mb, &[0x02, b'Z'])
        };
        let (on_foot, still, elsewhere) = ((true, true), (true, false), (false, true));
        assert!(held(true, on_foot) && held(true, on_foot) && held(false, on_foot));
        assert!(!held(true, on_foot) && !held(false, on_foot));
        assert!(held(true, on_foot) && held(false, on_foot));
        assert!(!held(false, still) && held(true, still), "where it is not allowed the key is as it is");
        assert!(held(true, on_foot) && held(false, on_foot), "held until it is allowed, it is a press");
        assert!(held(true, elsewhere) && !held(true, on_foot), "held from elsewhere, it is none");
        assert!(!held(false, on_foot) && held(true, on_foot));
    }

    #[test]
    fn toggle_keys_hold_their_button_where_they_are_read() {
        let cfg = enhanced("quick_toggle = B\npartner_toggle = N\n");
        let car = Situation { in_vehicle: true, driving: true, ..Situation::PLAY };
        assert_eq!((Situation::PLAY.press_of(&cfg, b'B').buttons, car.press_of(&cfg, b'B').buttons), (DOWN, DOWN));
        assert_eq!((Situation::PLAY.press_of(&cfg, b'N').buttons, car.press_of(&cfg, b'N').buttons), (RIGHT, RIGHT));
        assert_eq!(IN_MENU.press_of(&cfg, b'B').buttons, 0);
    }

    /// Y, T and B as the Enhanced PC preset itself has them; the default
    /// preset leaves all three actions without a key.
    #[test]
    fn enhanced_preset_opens_quick_options_partner_menu_and_cinematic_camera() {
        let cfg = enhanced("");
        let car = Situation { in_vehicle: true, driving: true, slots_equip: false, slot_holsters: false, ..Situation::PLAY };
        for at in [Situation::PLAY, car] {
            assert_eq!(at.toggles(&cfg, b'Y'), DOWN);
            assert_eq!(at.toggles(&cfg, b'T'), RIGHT);
        }
        assert_eq!(car.press_of(&cfg, b'B').buttons, B);
        let modern = default_bindings();
        assert!(modern.wheel.quick_toggle.is_empty() && modern.wheel.partner_toggle.is_empty() && modern.drive.cinematic.is_empty());
    }

    #[test]
    fn slot_hotkeys_claim_only_when_available_and_cancel_holster_tap() {
        let cfg = bindings_of(&parse_ini_text("wheel_slot_3 = 3\nwheel_slot_6 = 6\n"));
        assert!(!cfg.wheel.claims_active_slot(b'3', false, false));
        assert!(!cfg.wheel.claims_active_slot(b'6', false, false));
        assert!(cfg.wheel.claims_active_slot(b'3', false, true));
        assert!(!cfg.wheel.claims_active_slot(b'6', false, true));
        assert!(cfg.wheel.claims_active_slot(b'6', true, true));

        let ms = |n: u64| std::time::Duration::from_millis(n);
        let t = Instant::now();
        let live = Some(live_with(&[(5, KNIFE, 0xdb21_ac8c)], None));
        let mut st = WeaponWheelState::new();
        let pistol = Some(0xd5dc_4865);
        assert_eq!(st.update(&cfg.wheel, WheelInput { live, ..wheel_input(&[ks(b'3')], 0, false, pistol, t) }), (true, None));
        assert_eq!(
            st.update(&cfg.wheel, WheelInput { live, ..wheel_input(&[ks(b'6')], 0, false, pistol, t + ms(20)) }),
            (false, None)
        );
        assert_eq!(st.equip_request.take(), Some(KNIFE));
    }

    #[test]
    fn quick_options_routes_mouse_to_right_stick() {
        assert!(quick_options_right_stick(true, true, true, false, true, false, DOWN, DOWN));
        assert!(quick_options_right_stick(true, true, true, false, false, false, DOWN, DOWN));
        assert!(quick_options_right_stick(true, true, true, false, true, false, 0, DOWN));
        assert!(quick_options_right_stick(true, true, true, false, false, true, 0, 0));
        assert!(!quick_options_right_stick(true, true, true, false, false, false, 0, DOWN));
        assert!(!quick_options_right_stick(true, true, true, false, true, false, 0, 0));
        assert!(!quick_options_right_stick(true, true, false, false, true, true, DOWN, DOWN));
        assert!(!quick_options_right_stick(true, true, true, true, true, true, DOWN, DOWN));
        assert!(!quick_options_right_stick(false, true, true, false, true, true, DOWN, DOWN));
        assert!(!quick_options_right_stick(true, false, true, false, true, true, DOWN, DOWN));
    }

    #[test]
    fn ui_inheritance_and_yield_rules() {
        let mut raw = String::new();
        let mut entries = HashMap::new();
        apply_profile_to(&mut raw, &mut entries, Profile::Modern, Profile::Enhanced);

        // `phone_up` inherits `ui_up` (W, WheelUp, Up) and yields W to `move_up`.
        let phone_up = controls::resolve(&entries, "phone_up");
        assert_eq!(phone_up.source, Source::Ui("ui_up"));
        assert_eq!(phone_up.keys, vec![VK_WHEEL_UP, 0x26]);
        assert!(phone_up.yielded.iter().any(|&(vk, by)| vk == b'W' && by == "move_up"));

        // `wheel_select` inherits `ui_select` (Mouse1, Enter) and yields Enter to `wheel_a`.
        let wheel_select = controls::resolve(&entries, "wheel_select");
        assert_eq!(wheel_select.source, Source::Ui("ui_select"));
        assert_eq!(wheel_select.keys, vec![0x01]);
        assert!(wheel_select.yielded.iter().any(|&(vk, by)| vk == 0x0D && by == "wheel_a"));

        let drive_right = controls::resolve(&entries, "drive_right");
        assert_eq!(drive_right.source, Source::Base("base_right"));
        assert!(drive_right.keys.is_empty());
        assert!(drive_right.yielded.iter().any(|&(vk, by)| vk == b'E' && by == "lean_forward"));
        let cfg = bindings_of(&entries);
        let car = Situation { in_vehicle: true, driving: true, ..Situation::PLAY };
        assert_eq!(car.press_of(&cfg, b'E').left_y, 1.0);
        assert_eq!(car.press_of(&cfg, 0x10).buttons, LEFT_STICK);

        let mut custom_ui_next = entries.clone();
        custom_ui_next.insert("ui_next".to_owned(), "E, Mouse5".to_owned());
        custom_ui_next.insert("lean_forward".to_owned(), "Num8".to_owned());
        let drive_right_ui = controls::resolve(&custom_ui_next, "drive_right");
        assert_eq!(drive_right_ui.source, Source::Ui("ui_next"));
        assert_eq!(drive_right_ui.keys, vec![b'E', 0x06]);
        assert!(drive_right_ui.yielded.is_empty());

        let mut custom_horn = custom_ui_next;
        custom_horn.insert("horn".to_owned(), "E".to_owned());
        let drive_right_yielded = controls::resolve(&custom_horn, "drive_right");
        assert_eq!(drive_right_yielded.keys, vec![0x06]);
        assert!(drive_right_yielded.yielded.iter().any(|&(vk, by)| vk == b'E' && by == "horn"));

        // `map_select` inherits `ui_select` (Mouse1, Enter) and does NOT yield Mouse1 to `map_drag` (SHARED).
        let map_select = controls::resolve(&entries, "map_select");
        assert_eq!(map_select.source, Source::Ui("ui_select"));
        assert_eq!(map_select.keys, vec![0x01, 0x0D]);
        assert!(map_select.yielded.is_empty());
    }

    #[test]
    fn explicit_none_blocks_ui_and_base_fallback() {
        let mut raw = String::new();
        let mut entries = HashMap::new();
        apply_profile_to(&mut raw, &mut entries, Profile::Modern, Profile::Enhanced);
        entries.insert("menu_x".to_owned(), "none".to_owned());

        let res = controls::resolve(&entries, "menu_x");
        assert_eq!(res.source, Source::Disabled);
        assert!(res.keys.is_empty());

        let cfg = bindings_of(&entries);
        assert_ne!(cfg.disabled_base.menu & X, 0);
        let menu_x_prompt = Situation { base: base_wanted(&cfg, &[&[larp_core::pad::PadControl::X]], false), ..IN_MENU };
        assert_eq!(menu_x_prompt.base_button(&cfg, &PromptPress::default(), &[], 0x20), 0);
    }

    #[test]
    fn format_2_to_3_upgrade_is_idempotent_and_preserves_enhanced() {
        let mut raw = String::from("format = 2\nprofile = enhanced\npause_mouse = 1\n");
        for &(k, v) in PREVIOUS_ENHANCED_FORMAT2 {
            raw.push_str(&format!("{k} = {v}\n"));
        }
        let mut entries = parse_ini_text(&raw);
        assert!(upgrade_format(&mut raw, &mut entries));
        assert_eq!(entries.get("format").map(String::as_str), Some(FORMAT));
        assert!(!entries.contains_key("pause_mouse"));
        assert!(matches_previous_enhanced(&entries));
        assert!(!upgrade_format(&mut raw, &mut entries), "second upgrade is a no-op");
    }

    #[test]
    fn contextual_single_screen_phone_uses_up_down_not_left_right() {
        use larp_core::pad::PadControl as C;
        let single_phone = crate::mousehook::UiState {
            phone_screens: Some(1),
            phone_top_screen: None,
            phone_focus_horizontal: None,
            menu: false,
            menu_sideways: false,
            phone: true,
            arcade: false,
            radial_wheel: false,
        };
        assert!(!phone_is_sideways(single_phone, &[&[C::A], &[C::B]]));
        assert!(phone_is_sideways(single_phone, &[&[C::A], &[C::B], &[C::X]]));
        let home_before_x_prompt = crate::mousehook::UiState {
            phone_top_screen: Some(crate::mousehook::PHONE_HOME_SCREEN),
            ..single_phone
        };
        assert!(phone_is_sideways(home_before_x_prompt, &[&[C::B]]));
        let home_reminders_before_x = crate::mousehook::UiState {
            phone_focus_horizontal: Some(false),
            ..home_before_x_prompt
        };
        assert!(!phone_is_sideways(home_reminders_before_x, &[&[C::B]]));
        let dock_before_x = crate::mousehook::UiState {
            phone_focus_horizontal: Some(true),
            ..single_phone
        };
        assert!(phone_is_sideways(dock_before_x, &[&[C::B]]));
        let reminders_focused = crate::mousehook::UiState {
            phone_focus_horizontal: Some(false),
            ..single_phone
        };
        assert!(!phone_is_sideways(reminders_focused, &[&[C::A], &[C::B], &[C::X]]));
        let dock_focused = crate::mousehook::UiState {
            phone_focus_horizontal: Some(true),
            ..single_phone
        };
        assert!(phone_is_sideways(dock_focused, &[&[C::A], &[C::B], &[C::X]]));
        let deep_phone = crate::mousehook::UiState { phone_screens: Some(2), ..single_phone };
        assert!(!phone_is_sideways(deep_phone, &[&[C::A], &[C::B], &[C::X]]));
        assert!(phone_is_sideways(deep_phone, &[&[C::Left, C::Right]]));
        assert!(phone_is_sideways(deep_phone, &[&[C::Left, C::Right], &[C::B]]));
        assert!(!phone_is_sideways(deep_phone, &[&[C::Left, C::Right], &[C::A], &[C::B]]));

        let cfg = enhanced("");
        let shown_re: &[&[C]] = &[&[C::Left, C::Right], &[C::A], &[C::B]];
        let prompted_re = prompted_buttons(shown_re, true, false, true);
        let re_sit = Situation {
            context: MenuContext::Phone,
            can_open: false,
            phone_sideways: phone_is_sideways(deep_phone, shown_re),
            prompted: prompted_re,
            ..Situation::PLAY
        };
        assert_eq!(re_sit.press_of(&cfg, VK_WHEEL_UP).buttons, UP);
        assert_eq!(re_sit.press_of(&cfg, VK_WHEEL_DOWN).buttons, DOWN);
        assert_eq!(re_sit.press_of(&cfg, b'Q').buttons, LEFT);
        assert_eq!(re_sit.press_of(&cfg, b'E').buttons, RIGHT);
        let shown_tabs: &[&[C]] = &[&[C::Left, C::Right], &[C::LeftShoulder], &[C::RightShoulder], &[C::A]];
        let prompted_tabs = prompted_buttons(shown_tabs, true, false, true);
        let tab_sit = Situation { prompted: prompted_tabs, ..re_sit };
        assert_eq!(tab_sit.press_of(&cfg, b'Q').buttons, LEFT_SHOULDER);
        assert_eq!(tab_sit.press_of(&cfg, b'E').buttons, RIGHT_SHOULDER);
    }

    #[test]
    fn rebind_keeps_left_and_right_modifiers_separate() {
        for (vk, name) in [
            (0xA0u8, "LShift"),
            (0xA1, "RShift"),
            (0xA2, "LCtrl"),
            (0xA3, "RCtrl"),
            (0xA4, "LAlt"),
            (0xA5, "RAlt"),
        ] {
            let captured = canonical_rebind_vk(&ks(vk));
            assert_eq!(captured, vk);
            assert_eq!(vk_name(captured), name);
        }
        assert!(vk_matches(0xA0, 0xA0));
        assert!(!vk_matches(0xA0, 0xA1));
        assert!(vk_matches(0x10, 0xA0));
        assert!(vk_matches(0x10, 0xA1));
    }

    #[test]
    fn menu_scrolls_and_passenger_prompts_work() {
        use larp_core::pad::PadControl as C;
        let cfg = enhanced("");
        // Pause/Shop menu with RightStickUp/Down scroll prompt drives right_y from wheel/up/down.
        let scroll_menu = Situation { menu_scrolls: true, ..IN_MENU };
        assert!(scroll_menu.press_of(&cfg, VK_WHEEL_UP).right_y > 0.5);
        assert!(scroll_menu.press_of(&cfg, VK_WHEEL_DOWN).right_y < -0.5);

        let ls4: &[C] = &[C::LeftStickUp, C::LeftStickLeft, C::LeftStickDown, C::LeftStickRight];
        let rs4: &[C] = &[C::RightStickUp, C::RightStickLeft, C::RightStickDown, C::RightStickRight];
        let photo_shown: &[&[C]] = &[
            &[C::LeftStick],
            ls4,
            rs4,
            &[C::A],
            &[C::B],
            &[C::X],
            &[C::Y],
            &[C::LeftShoulder],
            &[C::LeftTrigger],
            &[C::RightShoulder],
            &[C::RightTrigger],
        ];
        let mut fc = MenuFreeCam::default();
        assert!(!fc.update(true, &[rs4, &[C::A], &[C::B], &[C::X]]));
        assert!(fc.update(true, photo_shown));
        assert!(fc.update(true, &[]));
        assert!(!fc.update(true, &[rs4, &[C::A], &[C::B], &[C::LeftShoulder], &[C::RightShoulder]]));
        assert!(fc.update(true, photo_shown));
        assert!(!fc.update(false, photo_shown));

        let photo = Situation {
            menu_free_cam: true,
            base: base_wanted(&cfg, photo_shown, false),
            ..IN_MENU
        };
        let w = photo.press_of(&cfg, b'W');
        assert_eq!((w.left_y, w.buttons), (1.0, 0));
        let a = photo.press_of(&cfg, b'A');
        assert_eq!((a.left_x, a.buttons), (-1.0, 0));
        assert_eq!(photo.press_of(&cfg, VK_WHEEL_UP).buttons, UP);
        assert_eq!(photo.press_of(&cfg, VK_WHEEL_DOWN).buttons, DOWN);
        assert_eq!(photo.press_of(&cfg, 0x26).buttons, UP);
        assert_eq!(photo.press_of(&cfg, 0x25).buttons, LEFT);
        assert_eq!(photo.press_of(&cfg, 0x27).buttons, RIGHT);
        assert_eq!(photo.press_of(&cfg, b'Q').buttons, LEFT_SHOULDER);
        assert_eq!(photo.press_of(&cfg, b'E').buttons, RIGHT_SHOULDER);
        assert_eq!(photo.press_of(&cfg, b'Z').left_trigger, 1.0);
        assert_eq!(photo.press_of(&cfg, b'X').right_trigger, 1.0);
        assert_eq!(photo.press_of(&cfg, 0x11).buttons, LEFT_STICK);
        assert_eq!(photo.press_of(&cfg, 0x20).buttons, X);
        assert_eq!(photo.press_of(&cfg, b'F').buttons, Y);
        assert_eq!(photo.press_of(&cfg, 0x01).buttons, A);
        assert_eq!(photo.press_of(&cfg, 0x02).buttons, B);
        // Passenger seat allows contextual prompts (same as on foot) when unarmed.
        let shown: &[&[C]] = &[&[C::A], &[C::B]];
        let prompted = prompted_here(shown, MenuContext::None, crate::mousehook::UiState::default(), true, false, true);
        assert_eq!(prompted[PromptKey::Click as usize], Some(A));
    }

    #[test]
    fn stick_minigames_engage_auto_right_drag_and_suspend_driving() {
        use larp_core::pad::PadControl as C;
        let ls4: &[C] = &[C::LeftStickUp, C::LeftStickLeft, C::LeftStickDown, C::LeftStickRight];
        let rs4: &[C] = &[C::RightStickUp, C::RightStickLeft, C::RightStickDown, C::RightStickRight];
        assert_eq!(
            stick_minigame_mode(true, false, false, false, false, &[&[C::LeftStickRight], ls4, &[C::RightStickLeft], rs4]),
            (true, true)
        );
        assert_eq!(
            stick_minigame_mode(true, false, false, false, false, &[&[C::RightStickDown], rs4]),
            (true, false)
        );
        assert_eq!(stick_minigame_mode(true, false, true, true, false, &[]), (true, true));
        assert_eq!(stick_minigame_mode(true, false, true, false, true, &[]), (true, false));
        assert_eq!(
            stick_minigame_mode(true, false, false, false, false, &[&[C::RightStick], &[C::LeftStick], &[C::A]]),
            (false, false)
        );
        assert_eq!(
            stick_minigame_mode(true, false, true, false, false, &[&[C::LeftStickRight], ls4, &[C::RightStickLeft], rs4]),
            (true, true)
        );
        assert_eq!(
            stick_minigame_mode(true, false, true, false, false, &[&[C::RightStickDown], rs4]),
            (true, false)
        );
        assert_eq!(
            stick_minigame_mode(true, false, true, false, false, &[ls4, rs4]),
            (false, false)
        );
        assert_eq!(
            stick_minigame_mode(true, false, false, false, false, &[ls4, rs4, &[C::Menu], &[C::View]]),
            (false, false)
        );
        assert_eq!(stick_minigame_mode(false, false, false, true, true, &[ls4, rs4]), (false, false));
        assert_eq!(stick_minigame_mode(true, true, false, true, true, &[ls4, rs4]), (false, false));

        assert_eq!(
            stick_minigame_mode(true, false, false, false, false, &[ls4, rs4, &[C::B]]),
            (true, true)
        );
        assert!(alt_uses_right_drag(true, true, false, false, &[]));
        assert!(alt_uses_right_drag(true, true, false, true, &[ls4, rs4, &[C::B]]));
        assert!(!alt_uses_right_drag(true, true, false, true, &[&[C::A], &[C::B]]));
        assert!(!alt_uses_right_drag(true, true, true, false, &[ls4, rs4]));
        assert!(!alt_uses_right_drag(true, false, false, false, &[ls4, rs4]));
        assert!(!alt_uses_right_drag(false, true, false, false, &[ls4, rs4]));

        // When driving is suspended during an in-car stick minigame, WASD drives the left stick
        // (not gas/brake) and prompts show W/A/S/D instead of Shift/A/Ctrl/D.
        let cfg = enhanced("");
        let in_car_minigame = Situation { in_vehicle: true, driving: false, slots_equip: false, slot_holsters: false, ..Situation::PLAY };
        let w = in_car_minigame.press_of(&cfg, b'W');
        let s = in_car_minigame.press_of(&cfg, b'S');
        assert_eq!((w.left_y, w.right_trigger), (1.0, 0.0));
        assert_eq!((s.left_y, s.left_trigger), (-1.0, 0.0));
        let keys = in_car_minigame.prompt_keys(&cfg);
        let first = |c: C| keys.iter().find(|(k, _)| *k == c).and_then(|(_, vks)| vks.first().copied());
        assert_eq!(ls4.iter().map(|&c| first(c).unwrap()).collect::<Vec<_>>(), [b'W', b'A', b'S', b'D']);
    }

    #[test]
    fn waink_it_auto_holds_dpad_up_on_tap_and_does_not_clash_with_flight_gear() {
        let now = Instant::now();
        let mut hold = TimedHold::new(WAINK_HOLD_MS);
        // Single tap triggers an auto-hold of D-pad Up even after release.
        assert!(hold.update(true, true, now).0);
        assert!(hold.update(false, true, now + std::time::Duration::from_millis(200)).0);
        assert!(hold.update(false, true, now + std::time::Duration::from_millis(WAINK_HOLD_MS - 1)).0);
        // Automatically releases after WAINK_HOLD_MS.
        assert!(!hold.update(false, true, now + std::time::Duration::from_millis(WAINK_HOLD_MS)).0);
        // Cancels early as soon as WAiNK IT / UI opens (`allowed == false`).
        assert!(hold.update(true, true, now + std::time::Duration::from_secs(2)).0);
        assert!(!hold.update(false, false, now + std::time::Duration::from_millis(2100)).0);
        // Binding waink_it to G does not conflict with driving or pilot-seat flight_gear.
        let entries = parse_ini_text("waink_it = G\nhorn = G\nflight_gear = G\n");
        let keys = controls::all_keys(&entries);
        let idx = CONTROLS.iter().position(|m| m.key == "waink_it").unwrap();
        assert!(!controls::clashes(&keys, idx), "on-foot waink_it must not clash with driving or aircraft");
    }

    #[test]
    fn console_games_pause_defaults_to_esc_and_yields_cleanly_from_back() {
        use larp_core::pad::PadControl as C;
        let cfg = enhanced("");
        let arcade = Situation { context: MenuContext::Arcade, can_open: false, ..Situation::PLAY };
        // Esc presses View (Pause) and does not press B or Menu.
        let esc = arcade.press_of(&cfg, 0x1B);
        assert_eq!(esc.buttons, VIEW);
        // Back still works on Mouse2 / Backspace, and Esc yields without a conflict.
        assert_eq!(arcade.press_of(&cfg, 0x02).buttons, B);
        assert_eq!(arcade.press_of(&cfg, 0x08).buttons, B);
        let keys = arcade.prompt_keys(&cfg);
        let view_vk = keys.iter().find(|(c, _)| *c == C::View).and_then(|(_, vks)| vks.first().copied());
        assert_eq!(view_vk, Some(0x1B));
        let entries = preset_map(Profile::Enhanced);
        let all = controls::all_keys(&entries);
        let pause_idx = CONTROLS.iter().position(|m| m.key == "arcade_pause").unwrap();
        let back_idx = CONTROLS.iter().position(|m| m.key == "arcade_b").unwrap();
        assert!(!controls::clashes(&all, pause_idx));
        assert!(!controls::clashes(&all, back_idx));
    }

    #[test]
    fn driving_isolates_on_foot_actions_and_supports_dedicated_cinematic_camera() {
        // Bind on-foot actions to keys not reused by Driving and verify none leak in the driver's seat.
        let cfg = enhanced("reload = R\nmelee = K\nfocus = J\ndrive_cinematic = B\n");
        let car = Situation { in_vehicle: true, driving: true, slots_equip: false, slot_holsters: false, ..Situation::PLAY };
        // On foot: reload (R -> B), melee (K -> melee_button), focus (J -> L3|R3) all work.
        assert_eq!(Situation::PLAY.press_of(&cfg, b'R').buttons, B);
        assert_eq!(Situation::PLAY.press_of(&cfg, b'K').buttons, melee_button());
        assert_eq!(Situation::PLAY.press_of(&cfg, b'J').buttons, LEFT_STICK | RIGHT_STICK);
        // Driving: on-foot-only reload and melee do NOT leak raw buttons in Enhanced;
        // dedicated drive_cinematic (B -> B) and cross-context focus (J -> L3|R3) work.
        assert_eq!(car.press_of(&cfg, b'R').buttons, 0);
        assert_eq!(car.press_of(&cfg, b'K').buttons, 0);
        assert_eq!(car.press_of(&cfg, b'J').buttons, LEFT_STICK | RIGHT_STICK);
        assert_eq!(car.press_of(&cfg, b'B').buttons, B);
        // Cross-context actions still work in the driver's seat (enter_vehicle F -> Y, look_behind Mouse3 -> R3).
        assert_eq!(car.press_of(&cfg, b'F').buttons, Y);
        assert_eq!(car.press_of(&cfg, 0x04).buttons, RIGHT_STICK);
        // Modern PC has no dedicated horn/drive_cinematic/drive_right binds, so unclaimed on-foot keys stay active at the wheel.
        let modern = default_bindings();
        assert_eq!(car.press_of(&modern, b'R').buttons, B);
        assert_eq!(car.press_of(&modern, b'E').buttons, RIGHT);
        let modern_horn = bindings_of(&parse_ini_text("crouch = H\n"));
        assert_eq!(car.press_of(&modern_horn, b'H').buttons, LEFT_STICK);
        // Aircraft pilot seat: flight_yaw_right owns B, so on-foot reload (R) does not yaw right.
        let plane = Situation { in_vehicle: true, flying: true, slots_equip: false, slot_holsters: false, ..Situation::PLAY };
        assert_eq!(plane.press_of(&cfg, b'R').buttons, 0);
        assert_eq!(plane.press_of(&cfg, b'E').buttons, B);
        let entries = preset_map(Profile::Enhanced);
        let all = controls::all_keys(&entries);
        let cin_idx = CONTROLS.iter().position(|m| m.key == "drive_cinematic").unwrap();
        let rel_idx = CONTROLS.iter().position(|m| m.key == "reload").unwrap();
        assert!(!controls::clashes(&all, cin_idx));
        assert!(!controls::clashes(&all, rel_idx));
    }

    #[test]
    fn drive_cinematic_yields_to_quick_options_bar_while_driving() {
        use larp_core::pad::PadControl as C;
        let cfg = enhanced("drive_cinematic = B\n");
        let shown: &[&[C]] = &[&[C::B], &[C::X], &[C::LeftShoulder], &[C::RightShoulder], &[C::Menu]];
        let prompted = quick_buttons(shown).expect("quick options bar");
        let quick_car = Situation {
            in_vehicle: true,
            driving: true,
            slots_equip: false,
            slot_holsters: false,
            prompted,
            base: base_wanted(&cfg, shown, true),
            ..Situation::PLAY
        };
        // With the Quick Options bar open, drive_cinematic (B) does not fire or hijack quick_b (R via base_b).
        assert_eq!(quick_car.press_of(&cfg, b'B').buttons, 0);
        assert_eq!(quick_car.press_of(&cfg, b'R').buttons, B);
        // Even if drive_cinematic is explicitly disabled (`none`), Quick Options B ("Remove Markers") still works.
        let cfg_none = enhanced("drive_cinematic = none\n");
        let quick_car_none = Situation { base: base_wanted(&cfg_none, shown, true), ..quick_car };
        assert_eq!(quick_car_none.press_of(&cfg_none, b'R').buttons, B);
        // Even if drive_cinematic were bound to R, base_b (R) still runs quick_b while quick_open is true.
        let cfg_r = enhanced("drive_cinematic = R\n");
        let quick_car_r = Situation { base: base_wanted(&cfg_r, shown, true), ..quick_car };
        assert_eq!(quick_car_r.press_of(&cfg_r, b'R').buttons, B);
        let b_keys = quick_car_r.prompt_keys(&cfg_r).into_iter().find(|(c, _)| *c == C::B).unwrap().1;
        assert_eq!(b_keys.first().copied(), Some(b'R'));
    }

    #[test]
    fn vitals_toggle_and_waink_it_claim_keys_over_base_fallbacks() {
        use larp_core::pad::PadControl as C;
        let cfg = enhanced("base_view = V\nview = M\nvitals_toggle = V\nwaink_it = G\nbase_x = G\n");
        let shown: &[&[C]] = &[&[C::View], &[C::X]];
        let play = Situation { base: base_wanted(&cfg, shown, false), ..Situation::PLAY };
        assert_eq!(play.press_of(&cfg, b'V').buttons, 0);
        assert_eq!(play.press_of(&cfg, b'M').buttons, VIEW);
        assert_eq!(play.press_of(&cfg, b'G').buttons, 0);
        let view_keys = play.prompt_keys(&cfg).into_iter().find(|(c, _)| *c == C::View).unwrap().1;
        assert_eq!(view_keys.first().copied(), Some(b'M'));
        let in_car = Situation { in_vehicle: true, driving: true, base: base_wanted(&cfg, shown, true), ..Situation::PLAY };
        assert_eq!(in_car.press_of(&cfg, b'V').buttons, 0);
    }

    #[test]
    fn holding_prompt_lb_keeps_lb_after_wheel_clears_prompt() {
        let cfg = enhanced("prompt_lb = E\n");
        let t0 = Instant::now();
        let mut keys = PromptKeys::new();
        let e_down = [KeyState { virtual_key: b'E', ..Default::default() }];
        let mut prompted = [None; PROMPT_KEYS];
        prompted[PromptKey::Interact as usize] = Some(LEFT_SHOULDER);
        let p1 = keys.update(&cfg.prompt, &e_down, 0, prompted, PromptTriggers::default(), t0);
        assert_eq!(p1.buttons, LEFT_SHOULDER);
        let p2 = keys.update(&cfg.prompt, &e_down, 0, [None; PROMPT_KEYS], PromptTriggers::default(), t0 + std::time::Duration::from_millis(50));
        assert_eq!(p2.buttons, LEFT_SHOULDER);
        let p3 = keys.update(&cfg.prompt, &[], 0, [None; PROMPT_KEYS], PromptTriggers::default(), t0 + std::time::Duration::from_millis(100));
        assert_eq!(p3.buttons, 0);
    }

    #[test]
    fn tri_option_off_zero_does_not_fall_back_to_auto() {
        let slot = AtomicU32::new(TRI_AUTO_BITS);
        assert!(effective_invert_y(&slot, true));
        assert!(!effective_invert_y(&slot, false));
        // Explicitly Off (`0.0f32`) must override `base = true` to `false`.
        slot.store(0.0f32.to_bits(), Ordering::Relaxed);
        assert!(!effective_invert_y(&slot, true));
        // Explicitly On (`1.0f32`) must override `base = false` to `true`.
        slot.store(1.0f32.to_bits(), Ordering::Relaxed);
        assert!(effective_invert_y(&slot, false));
    }

    #[test]
    fn vehicle_fists_hotkey_puts_the_weapon_away_without_the_wheel() {
        let cfg = enhanced("");
        let t0 = Instant::now();
        let grave = [ks(0xC0)];
        let press = |weapon, direct_unarmed| {
            let mut st = WeaponWheelState::new();
            let input = WheelInput {
                on_foot: false,
                allow_hotkeys: false,
                allow_vehicle_holster: true,
                direct_unarmed,
                ..wheel_input(&grave, 0, false, Some(weapon), t0)
            };
            assert_eq!(st.update(&cfg.wheel, input), (false, None));
            st.unarmed_request
        };
        assert!(press(0x1b06_d571, true));
        assert!(!press(0x1b06_d571, false));
        assert!(!press(WEAPON_UNARMED, true));
    }

    #[test]
    fn closing_weapon_wheel_reverts_to_opened_sector_without_equipping() {
        let cfg = enhanced("");
        let t0 = Instant::now();
        let ms = |n: u64| t0 + std::time::Duration::from_millis(n);
        let pistol_hash = 0x1b06_d571;
        let item = WheelItem { id: [1, 2, 3, 4], mode: 1 };
        let live = Some(live_with(&[(0, item, pistol_hash)], Some(0)));
        let mut st = WeaponWheelState::new();
        // Open weapon wheel while holding Sidearm 1 (sector 0).
        let _ = st.update(&cfg.wheel, WheelInput { live, ..wheel_input(&[], 0, true, Some(pistol_hash), t0) });
        assert_eq!(st.opened_slot, Some(0));
        // Scroll clockwise to sector 1.
        let (_, stick1) = st.update(&cfg.wheel, WheelInput { live, ..wheel_input(&[], MB_WHEEL_DOWN, true, Some(pistol_hash), ms(30)) });
        assert_eq!(st.slot, 1);
        assert_eq!(stick1, Some(WeaponWheelState::sector_stick(1)));
        // Cancel/close reverts back to sector 0 and signals delayed close so LB holds long enough for the wheel to snap back.
        assert!(st.cancel_to_opened());
        assert_eq!(st.slot, 0);
        let (_, stick0) = st.update(&cfg.wheel, WheelInput { live, ..wheel_input(&[], 0, true, Some(pistol_hash), ms(60)) });
        assert_eq!(stick0, Some(WeaponWheelState::sector_stick(0)));
        // Cancel when already on the original sector returns false (no delay needed).
        assert!(!st.cancel_to_opened());
    }

    #[test]
    fn surfaced_dive_requires_unarmed_and_lone_rb_prompt() {
        use larp_core::pad::PadControl as C;
        // Unarmed lone [RB] -> SwimDown (Dive key), not LMB.
        let solo = prompted_buttons(&icons(&[C::RightShoulder]), false, false, true);
        assert_eq!(solo[PromptKey::SwimDown as usize], Some(RIGHT_SHOULDER));
        assert_eq!(solo[PromptKey::Click as usize], None);
        // Armed lone [RB] on land -> does NOT hijack Ctrl (SwimDown).
        let armed = prompted_buttons(&icons(&[C::RightShoulder]), false, false, false);
        assert_eq!(armed[PromptKey::SwimDown as usize], None);
        // Unarmed [RB] paired with another icon (e.g. D-pad) -> not surfaced Dive.
        let paired = prompted_buttons(&icons(&[C::RightShoulder, C::Up]), false, false, true);
        assert_eq!(paired[PromptKey::SwimDown as usize], None);
    }

    #[test]
    fn holding_hands_on_lmb_occupies_focus_main_and_click_prompts() {
        use larp_core::pad::PadControl as C;
        let cfg = enhanced("");
        let mut keys = PromptKeys::new();
        let now = Instant::now();

        let step = |keys: &mut PromptKeys, mb: u32, shown: &[C]| {
            let ic = icons(shown);
            let mut prompted = prompted_buttons(&ic, false, mb & MB_RIGHT != 0, true);
            let triggers = PromptTriggers::new(&cfg, &[], mb, &ic);
            keys.mask_occupied_prompts(&cfg, &[], mb, &mut prompted, triggers);
            let press = keys.update(&cfg.prompt, &[], mb, prompted, triggers, now);
            (prompted, press)
        };

        // Frame 0: Hold Hands prompt ([RT]) appears and player holds LMB.
        let (p0, _) = step(&mut keys, MB_LEFT, &[C::RightTrigger]);
        assert_eq!(p0[PromptKey::FocusMain as usize], None);

        // Frame 1: While still holding LMB, player aims at someone ([X], [LT]).
        // FocusMain must yield so HUD shows Space (not LMB) and LMB stays on RT.
        let (p1, _) = step(&mut keys, MB_LEFT | MB_RIGHT, &[C::X, C::LeftTrigger]);
        assert_eq!(p1[PromptKey::FocusMain as usize], None);
        let sit = Situation { prompted: p1, base: base_wanted(&cfg, &icons(&[C::X, C::LeftTrigger]), false), ..Situation::PLAY };
        let x_keys = sit.prompt_keys(&cfg).into_iter().find(|(c, _)| *c == C::X).unwrap().1;
        assert_eq!(x_keys.first().copied(), Some(0x20)); // Space

        // Frame 2: While still holding LMB (RT occupied), walking past an [A] prompt yields Click to base_a (E).
        let (p2, _) = step(&mut keys, MB_LEFT, &[C::A]);
        assert_eq!(p2[PromptKey::Click as usize], None);

        // Frame 3: Player releases LMB while still aiming -> FocusMain (LMB) becomes available again.
        let (p3, _) = step(&mut keys, MB_RIGHT, &[C::X, C::LeftTrigger]);
        assert_eq!(p3[PromptKey::FocusMain as usize], Some(X));
        // Frame 4: Fresh click of LMB triggers FocusMain (X) cleanly.
        let (p4, press4) = step(&mut keys, MB_LEFT | MB_RIGHT, &[C::X, C::LeftTrigger]);
        assert_eq!(p4[PromptKey::FocusMain as usize], Some(X));
        assert_eq!(press4.buttons, X);
    }

    #[test]
    fn held_keys_yield_prompt_display_and_multi_key_prompts_stay_usable() {
        use larp_core::pad::PadControl as C;
        let cfg = enhanced("ui_next = E, Mouse5\n");
        let now = Instant::now();

        let partner_shown = icons(&[C::A, C::B, C::Y, C::LeftShoulder, C::RightShoulder]);
        let wanted = base_wanted(&cfg, &partner_shown, false);
        let mut base_latch = BaseLatch::default();
        let down_e = cfg
            .base
            .iter()
            .enumerate()
            .filter(|&(_, &(vk, _))| vk_matches(vk, b'E'))
            .fold(0u64, |all, (at, _)| all | 1 << at);
        let _ = base_latch.update(0, down_e);
        let kept = base_latch.update(wanted, down_e);
        let display_sit = Situation { base: wanted, ..Situation::PLAY };
        let live_sit = Situation { base: kept, ..display_sit };
        let occupied = occupied_for_display(
            &display_sit,
            &live_sit,
            &cfg,
            &PromptActiveVks::default(),
            &[],
            &[ks(b'E')],
            0,
        );
        let a_keys = display_sit
            .prompt_keys_with_occupied(&cfg, &occupied)
            .into_iter()
            .find(|(c, _)| *c == C::A)
            .unwrap()
            .1;
        assert_eq!(a_keys.first().copied(), Some(0x0D));

        let with_right = icons(&[C::A, C::Right]);
        let wanted_r = base_wanted(&cfg, &with_right, false);
        let right_sit = Situation { base: wanted_r, ..Situation::PLAY };
        let r_keys = right_sit
            .prompt_keys_with_occupied(&cfg, &occupied)
            .into_iter()
            .find(|(c, _)| *c == C::Right)
            .unwrap()
            .1;
        assert_eq!(r_keys.first().copied(), Some(b'E'));

        let mut fresh_latch = BaseLatch::default();
        let kept_fresh = fresh_latch.update(wanted, down_e);
        let live_fresh = Situation { base: kept_fresh, ..display_sit };
        let occupied_fresh = occupied_for_display(
            &display_sit,
            &live_fresh,
            &cfg,
            &PromptActiveVks::default(),
            &[],
            &[ks(b'E')],
            0,
        );
        assert!(occupied_fresh.is_empty());

        let mut pk = PromptKeys::new();
        let lb_shown = icons(&[C::LeftShoulder]);
        let _ = pk.update(&cfg.prompt, &[ks(b'E')], 0, [None; PROMPT_KEYS], PromptTriggers::default(), now);
        let mut prompted_lb = prompted_buttons(&lb_shown, false, false, true);
        let trig_lb = PromptTriggers::new(&cfg, &[ks(b'E')], 0, &lb_shown);
        pk.mask_occupied_prompts(&cfg, &[ks(b'E')], 0, &mut prompted_lb, trig_lb);
        assert_eq!(prompted_lb[PromptKey::Interact as usize], None);

        let book_shown = icons(&[C::B, C::LeftShoulder, C::RightShoulder]);
        let mut prompted_book = prompted_buttons(&book_shown, false, false, true);
        let trig_book = PromptTriggers::new(&cfg, &[ks(b'E')], 0, &book_shown);
        pk.mask_occupied_prompts(&cfg, &[ks(b'E')], 0, &mut prompted_book, trig_book);
        assert_eq!(prompted_book[PromptKey::UiNext as usize], None);
        let book_sit = Situation { prompted: prompted_book, ..Situation::PLAY };
        let rb_keys = book_sit
            .prompt_keys(&cfg)
            .into_iter()
            .find(|(c, _)| *c == C::RightShoulder)
            .unwrap()
            .1;
        assert_eq!(rb_keys.first().copied(), Some(0x06));

        let mut pk2 = PromptKeys::new();
        let raw_book = prompted_buttons(&book_shown, false, false, true);
        let _ = pk2.update(&cfg.prompt, &[ks(b'E')], 0, [None; PROMPT_KEYS], PromptTriggers::default(), now);
        let press_m5 = pk2.update(&cfg.prompt, &[ks(b'E')], MB_X2, raw_book, trig_book, now);
        assert_eq!(press_m5.buttons & RIGHT_SHOULDER, RIGHT_SHOULDER);
    }

    #[test]
    fn cinematic_exit_hold_exits_cinematic_alt_and_suppresses_until_release() {
        let t0 = Instant::now();
        let ms = |n: u64| t0 + std::time::Duration::from_millis(n);
        let mut hold = TimedHold::new(CINEMATIC_EXIT_HOLD_MS);

        assert_eq!(hold.update(true, false, ms(0)), (false, false));
        assert_eq!(hold.update(true, true, ms(50)), (false, true));
        assert_eq!(hold.update(false, true, ms(100)), (false, true));
        assert_eq!(hold.update(true, true, ms(150)), (true, true));
        assert_eq!(hold.update(true, true, ms(500)), (true, true));
        assert_eq!(hold.update(true, false, ms(800)), (false, true));
        assert_eq!(hold.update(false, false, ms(900)), (false, false));

        assert_eq!(hold.update(true, true, ms(1000)), (true, true));
        assert_eq!(hold.update(false, true, ms(1050)), (true, true));
        assert_eq!(hold.update(false, true, ms(1000 + CINEMATIC_EXIT_HOLD_MS)), (false, true));
    }

    #[test]
    fn enhanced_on_foot_actions_adapt_across_vanilla_control_schemes() {
        use crate::vehicle::ControlScheme as S;
        let cfg = enhanced("");
        assert!(!cfg.raw_default_layout);
        let press = |scheme, vk| eval_buttons_for_scheme(&cfg, &[ks(vk)], 0, false, false, false, scheme);

        assert_eq!(press(S::Classic, 0x10), A);
        assert_eq!(press(S::Classic, 0x20), X);
        assert_eq!(press(S::Classic, b'C'), LEFT_STICK);
        assert_eq!(press(S::Classic, b'R'), B);
        assert_eq!(press(S::Classic, b'Q'), RIGHT_SHOULDER);

        assert_eq!(press(S::Default, 0x10), LEFT_STICK);
        assert_eq!(press(S::Default, 0x20), A);
        assert_eq!(press(S::Default, b'C'), B);
        assert_eq!(press(S::Default, b'R'), X);
        assert_eq!(press(S::Default, b'Q'), RIGHT_SHOULDER);

        assert_eq!(swap_left_handed_buttons(press(S::LeftHanded, 0x10), true, true), RIGHT_STICK);
        assert_eq!(swap_left_handed_buttons(press(S::LeftHanded, 0x20), true, true), A);
        assert_eq!(swap_left_handed_buttons(press(S::LeftHanded, b'C'), true, true), B);
        assert_eq!(swap_left_handed_buttons(press(S::LeftHanded, b'R'), true, true), X);
        assert_eq!(swap_left_handed_buttons(press(S::LeftHanded, b'Q'), true, true), LEFT_SHOULDER);
        assert_eq!(
            swap_left_handed_buttons(
                eval_buttons_for_scheme(&cfg, &[], MB_MIDDLE, false, false, false, S::LeftHanded),
                true,
                true
            ),
            LEFT_STICK
        );
        assert_eq!(
            swap_left_handed_buttons(press(S::LeftHanded, 0x14), true, true),
            LEFT_STICK | RIGHT_STICK
        );

        let classic_pc = build_bindings(&preset_map(Profile::Classic));
        assert!(classic_pc.raw_default_layout);
        assert_eq!(eval_buttons_for_scheme(&classic_pc, &[ks(0x10)], 0, false, false, false, S::Default), LEFT_STICK);
        assert_eq!(eval_buttons_for_scheme(&classic_pc, &[ks(0x20)], 0, false, false, false, S::Default), A);
        assert_eq!(eval_buttons_for_scheme(&classic_pc, &[ks(0x11)], 0, false, false, false, S::Default), B);

        let car = Situation { in_vehicle: true, driving: true, slots_equip: false, slot_holsters: false, ..Situation::PLAY };
        let b_keys = car.prompt_keys(&cfg).into_iter().find(|(c, _)| *c == larp_core::pad::PadControl::B).unwrap().1;
        assert_eq!(b_keys.first().copied(), Some(b'B'));

        use larp_core::pad::PadControl as C;
        let focus = |scheme, shown: &[C]| {
            let ic = icons(shown);
            let p = prompted_buttons_for_scheme(&ic, false, true, true, scheme);
            [p[PromptKey::FocusMain as usize], p[PromptKey::FocusA as usize], p[PromptKey::FocusB as usize], p[PromptKey::FocusY as usize]]
        };
        assert_eq!(focus(S::Classic, &[C::X, C::B, C::LeftTrigger]), [Some(X), None, Some(B), None]);
        assert_eq!(focus(S::Default, &[C::A, C::X, C::LeftTrigger]), [Some(A), None, Some(X), None]);
        assert_eq!(focus(S::LeftHanded, &[C::A, C::X, C::RightTrigger]), [Some(A), None, Some(X), None]);
    }

    #[test]
    fn diegetic_minigame_maps_click_enter_to_a_and_rmb_esc_to_b_without_melee() {
        use larp_core::pad::PadControl as C;
        let cfg = enhanced("");
        let mut prompted = [None; PROMPT_KEYS];
        apply_diegetic_minigame_prompts(&mut prompted, &[], true);
        assert_eq!(prompted[PromptKey::Click as usize], Some(A));
        assert_eq!(prompted[PromptKey::Back as usize], Some(B));
        assert_eq!(prompted[PromptKey::UiSelect as usize], Some(A));
        assert_eq!(prompted[PromptKey::UiBack as usize], Some(B));

        let mut trigger_prompted = [None; PROMPT_KEYS];
        let rt = icons(&[C::RightTrigger]);
        apply_diegetic_minigame_prompts(&mut trigger_prompted, &rt, true);
        assert_eq!(trigger_prompted, [None; PROMPT_KEYS]);

        let now = Instant::now();
        let mut pk = PromptKeys::new();
        let triggers = PromptTriggers::new(&cfg, &[], 1, &[]);
        let press = pk.update(&cfg.prompt, &[], 1, prompted, triggers, now);
        let situation = Situation { prompted, ..Situation::PLAY };
        let (keys_g, mb_g) = strip_keys(&[], 1, |vk| situation.claims(&cfg, &press, &[], vk));
        let pad = situation.press(&cfg, &press, &[], 0, (&[], 1), (&keys_g, mb_g));
        assert_eq!(pad.buttons, A);
        assert_eq!(pad.right_trigger, 0.0);
        assert!(!any_bound_vk_held(&[], mb_g, &cfg.shoot_vks));

        let triggers_esc = PromptTriggers::new(&cfg, &[ks(0x1B)], 0, &[]);
        let press_esc = pk.update(&cfg.prompt, &[ks(0x1B)], 0, prompted, triggers_esc, now);
        let (keys_g, mb_g) = strip_keys(&[ks(0x1B)], 0, |vk| situation.claims(&cfg, &press_esc, &[], vk));
        let pad_esc = situation.press(&cfg, &press_esc, &[], 0, (&[ks(0x1B)], 0), (&keys_g, mb_g));
        assert_eq!(pad_esc.buttons, B);

        let triggers_enter = PromptTriggers::new(&cfg, &[ks(0x0D)], 0, &[]);
        let press_enter = pk.update(&cfg.prompt, &[ks(0x0D)], 0, prompted, triggers_enter, now);
        let (keys_g, mb_g) = strip_keys(&[ks(0x0D)], 0, |vk| situation.claims(&cfg, &press_enter, &[], vk));
        let pad_enter = situation.press(&cfg, &press_enter, &[], 0, (&[ks(0x0D)], 0), (&keys_g, mb_g));
        assert_eq!(pad_enter.buttons, A);
    }

    #[test]
    fn item_wheel_wear_style_uses_movement_up_down_keys_and_prompts() {
        use larp_core::pad::PadControl as C;
        let cfg = enhanced("");
        let ud: &[C] = &[C::Up, C::Down];
        let mut wear_shown = icons(&[C::A, C::X, C::Y, C::RightShoulder]);
        wear_shown.push(ud);
        assert!(wheel_dpad_ud_prompted(&wear_shown));
        assert!(!wheel_dpad_ud_prompted(&icons(&[C::A, C::X, C::Y, C::RightShoulder])));

        let wheel_wear = Situation {
            wheel_open: true,
            open_wheel: OpenWheel::Weapons,
            wheel_items_tab: true,
            wheel_dpad_ud: true,
            ..Situation::PLAY
        };
        let up_pad = wheel_wear.press_of(&cfg, b'W');
        assert_eq!(up_pad.buttons, UP);
        assert_eq!(up_pad.left_y, 0.0);
        let down_pad = wheel_wear.press_of(&cfg, b'S');
        assert_eq!(down_pad.buttons, DOWN);
        assert_eq!(down_pad.left_y, 0.0);

        let car_wheel_wear = Situation { in_vehicle: true, driving: true, ..wheel_wear };
        let car_up = car_wheel_wear.press_of(&cfg, b'W');
        assert_eq!(car_up.buttons, UP);
        assert_eq!(car_up.right_trigger, 0.0);
        let car_down = car_wheel_wear.press_of(&cfg, b'S');
        assert_eq!(car_down.buttons, DOWN);
        assert_eq!(car_down.left_trigger, 0.0);

        let keys = wheel_wear.prompt_keys(&cfg);
        let first = |c: C| keys.iter().find(|(k, _)| *k == c).and_then(|(_, vks)| vks.first().copied());
        assert_eq!(first(C::Up), Some(b'W'));
        assert_eq!(first(C::Down), Some(b'S'));

        let wheel_normal = Situation { wheel_dpad_ud: false, ..wheel_wear };
        let walk_pad = wheel_normal.press_of(&cfg, b'W');
        assert_eq!(walk_pad.buttons, 0);
        assert_eq!(walk_pad.left_y, 1.0);
    }

    #[test]
    fn partner_menu_prompts_do_not_trigger_menu_context_or_latch_weapon_wheel() {
        use larp_core::pad::PadControl as C;
        let partner = icons(&[C::A, C::B, C::Y, C::LeftShoulder, C::RightShoulder]);
        assert!(!menu_prompted(&partner));
        assert!(partner_menu_prompted(&partner));

        let mut ui = crate::mousehook::UiState::default();
        correct_by_prompts(&mut ui, &partner);
        assert!(!ui.menu);

        let mut stash = icons(&[C::A, C::B, C::LeftShoulder, C::RightShoulder]);
        let sideways: &[C] = &[C::Left, C::Right];
        stash.push(sideways);
        assert!(menu_prompted(&stash));
        assert!(!partner_menu_prompted(&stash));

        let t0 = Instant::now();
        let ms = |n: u64| t0 + std::time::Duration::from_millis(n);
        let mut wt = WheelToggle::new();
        assert!(wt.update(true, true, partner_menu_prompted(&partner), false, ms(0)));
        assert!(!wt.update(false, true, partner_menu_prompted(&partner), false, ms(50)));
    }

    #[test]
    fn ui_back_dismisses_partner_and_quick_toggles_and_suppresses_until_release() {
        let cfg = enhanced("partner_toggle = N\nquick_toggle = T\n");
        assert!(cfg.ui_back_vks.contains(&0x1B));
        assert!(cfg.ui_back_vks.contains(&0x02));
        let menu_back_only = build_bindings(&parse_ini_text("menu_back = Esc, Mouse2\n"));
        assert!(menu_back_only.ui_back_vks.contains(&0x1B));
        assert!(menu_back_only.ui_back_vks.contains(&0x02));

        let t0 = Instant::now();
        let ms = |n: u64| t0 + std::time::Duration::from_millis(n);
        let mut wheels = Wheels::new();

        let partner_was = wheels.partner.on;
        assert!(wheels.partner.update(true, true, false, true, ms(0)));
        let held = wheels.dismiss_overlay_toggles(&cfg.ui_back_vks, &[ks(0x1B)], 0, false, partner_was);
        assert!(held.is_empty());
        assert!(wheels.partner.on);

        let partner_was = wheels.partner.on;
        assert!(wheels.partner.update(false, true, false, true, ms(50)));
        let held = wheels.dismiss_overlay_toggles(&cfg.ui_back_vks, &[ks(0x1B)], 0, false, partner_was);
        assert!(held.is_empty());
        assert!(wheels.partner.on);

        let partner_was = wheels.partner.on;
        let _ = wheels.dismiss_overlay_toggles(&cfg.ui_back_vks, &[], 0, false, partner_was);
        assert!(wheels.partner.on);

        let partner_was = wheels.partner.on;
        let held = wheels.dismiss_overlay_toggles(&cfg.ui_back_vks, &[ks(0x1B)], 0, false, partner_was);
        assert!(!wheels.partner.on);
        assert!(held.has_match(0x1B));

        let held = wheels.dismiss_overlay_toggles(&cfg.ui_back_vks, &[ks(0x1B)], 0, false, wheels.partner.on);
        assert!(held.has_match(0x1B));

        let held = wheels.dismiss_overlay_toggles(&cfg.ui_back_vks, &[], 0, false, wheels.partner.on);
        assert!(held.is_empty());

        assert!(wheels.quick.update(true, true, false, true, ms(100)));
        let _ = wheels.dismiss_overlay_toggles(&cfg.ui_back_vks, &[], 0, false, false);
        let quick_was = wheels.quick.on;
        assert!(wheels.quick.update(false, true, false, true, ms(150)));
        let held = wheels.dismiss_overlay_toggles(&cfg.ui_back_vks, &[], MB_RIGHT, quick_was, false);
        assert!(!wheels.quick.on);
        assert!(held.has_match(0x02));

        let held = wheels.dismiss_overlay_toggles(&cfg.ui_back_vks, &[], 0, false, false);
        assert!(held.is_empty());
    }

    #[test]
    fn base_fallback_audit_distinguishes_only_vs_over_play_and_deduplicates_presses() {
        use larp_core::pad::PadControl as C;
        let cfg = enhanced("dpad_down = none\nquick_toggle = none\n");
        let shown_icons = icons(&[C::Down, C::A, C::Y]);
        let display = Situation {
            base: base_wanted(&cfg, &shown_icons, false),
            ..Situation::PLAY
        };
        let hits = displayed_base_fallbacks(&display, &cfg, &[], &shown_icons);
        assert!(hits.contains(&BaseDisplayHit {
            control: "base_down",
            pad: C::Down,
            vk: VK_WHEEL_DOWN,
            alt_vk: None,
        }));
        assert!(hits.contains(&BaseDisplayHit {
            control: "base_a",
            pad: C::A,
            vk: b'E',
            alt_vk: Some(0x10),
        }));
        assert!(!hits.iter().any(|h| h.control == "base_y"));

        // Dedicated prompt binding matching the base key (focus_a = E vs base_a = E) must not false-positive.
        let focus_shown = icons(&[C::X, C::A, C::LeftTrigger]);
        let focus_sit = Situation {
            prompted: prompted_buttons(&focus_shown, false, true, true),
            base: base_wanted(&cfg, &focus_shown, false),
            ..Situation::PLAY
        };
        let focus_hits = displayed_base_fallbacks(&focus_sit, &cfg, &[], &focus_shown);
        assert!(!focus_hits.iter().any(|h| h.control == "base_a"));

        let mut audit = BaseFallbackAudit::new();
        let extra = BaseAuditExtra::default();
        assert!(audit.record_displayed(&display, &cfg, &[], &[], 0, &shown_icons, extra, 1));
        assert!(!audit.record_displayed(&display, &cfg, &[], &[], 0, &shown_icons, extra, 1));
        assert!(audit.record_displayed(&display, &cfg, &[], &[], 0, &shown_icons, extra, 2));

        let prompt = PromptPress::default();
        let fresh1 = audit.record_presses(&display, &cfg, &prompt, &[], &[], MB_WHEEL_DOWN, &shown_icons, extra);
        assert_eq!(fresh1, vec![("base_down", VK_WHEEL_DOWN, DOWN)]);
        let fresh2 = audit.record_presses(&display, &cfg, &prompt, &[], &[], MB_WHEEL_DOWN, &shown_icons, extra);
        assert!(fresh2.is_empty());
        let fresh3 = audit.record_presses(&display, &cfg, &prompt, &[], &[], 0, &shown_icons, extra);
        assert!(fresh3.is_empty());
        let fresh4 = audit.record_presses(&display, &cfg, &prompt, &[], &[], MB_WHEEL_DOWN, &shown_icons, extra);
        assert_eq!(fresh4, vec![("base_down", VK_WHEEL_DOWN, DOWN)]);
    }

    #[test]
    fn partner_menu_inherits_ui_binds_and_overrides_partner_swap_to_tab() {
        use larp_core::pad::PadControl as C;
        let cfg = enhanced("");
        let partner_four = icons(&[C::A, C::Y, C::LeftShoulder, C::RightShoulder]);
        assert!(partner_menu_prompted(&partner_four));
        let partner_five = icons(&[C::A, C::B, C::Y, C::LeftShoulder, C::RightShoulder]);
        assert!(partner_menu_prompted(&partner_five));

        let sit = Situation {
            partner_open: true,
            base: base_wanted(&cfg, &partner_five, false),
            ..Situation::PLAY
        };
        assert_eq!(sit.press_of(&cfg, 0x09).buttons, RIGHT_SHOULDER);
        assert_eq!(sit.press_of(&cfg, b'Q').buttons, LEFT_SHOULDER);
        assert_eq!(sit.press_of(&cfg, 0x01).buttons, A);
        assert_eq!(sit.press_of(&cfg, b'F').buttons, Y);
        assert_eq!(sit.press_of(&cfg, 0x20).buttons, X);
        assert_eq!(sit.press_of(&cfg, b'R').buttons, B);

        let keys = sit.prompt_keys(&cfg);
        let first = |c: C| keys_of(&keys, c).first().copied();
        assert_eq!(first(C::RightShoulder), Some(0x09));
        assert_eq!(first(C::LeftShoulder), Some(b'Q'));
        assert_eq!(first(C::A), Some(0x01));
        assert_eq!(first(C::Y), Some(b'F'));
        assert_eq!(first(C::B), Some(b'R'));
    }

    #[test]
    fn display_transition_hold_prevents_glyph_flash_while_overlay_fades_out() {
        let t0 = Instant::now();
        let ms = |n: u64| t0 + std::time::Duration::from_millis(n);
        let menu = Situation { context: MenuContext::Menu, ..Situation::PLAY };
        let play = Situation::PLAY;
        let mut hold = DisplayTransitionHold::new();

        assert_eq!(hold.resolve(menu, vec![], false, ms(0)).0, menu);
        assert_eq!(hold.resolve(play, vec![], false, ms(40)).0, menu);
        assert_eq!(hold.resolve(play, vec![], false, ms(40 + CLOSE_GLYPH_HOLD_MS - 1)).0, menu);
        assert_eq!(hold.resolve(play, vec![], false, ms(40 + CLOSE_GLYPH_HOLD_MS)).0, play);

        assert_eq!(hold.resolve(menu, vec![], false, ms(300)).0, menu);
        assert_eq!(hold.resolve(play, vec![], true, ms(320)).0, play);
    }

    #[test]
    fn partner_menu_toggle_closes_after_picking_any_option_including_base_b() {
        use larp_core::pad::PadControl as C;
        let cfg = enhanced("partner_toggle = N\n");
        let partner_icons = icons(&[C::A, C::B, C::Y, C::LeftShoulder, C::RightShoulder]);
        let sit = Situation {
            partner_open: true,
            base: base_wanted(&cfg, &partner_icons, false),
            ..Situation::PLAY
        };
        let prompt = PromptPress::default();
        let t0 = Instant::now();
        let ms = |n: u64| t0 + std::time::Duration::from_millis(n);
        let mut wheels = Wheels::new();

        let was = wheels.partner.on;
        assert!(wheels.partner.update(true, true, false, true, ms(0)));
        wheels.pick_partner_option(&cfg, &sit, &prompt, &[], &[], MB_LEFT, was, ms(0));
        assert!(wheels.partner.on);
        let was = wheels.partner.on;
        assert!(wheels.partner.update(false, true, false, true, ms(200)));
        wheels.pick_partner_option(&cfg, &sit, &prompt, &[], &[], 0, was, ms(200));
        assert!(wheels.partner.on);

        let was = wheels.partner.on;
        assert!(wheels.partner.update(false, true, false, true, ms(300)));
        wheels.pick_partner_option(&cfg, &sit, &prompt, &[], &[ks(0x09)], 0, was, ms(300));
        assert!(wheels.partner.on);
        let was = wheels.partner.on;
        assert!(wheels.partner.update(false, true, false, true, ms(350)));
        wheels.pick_partner_option(&cfg, &sit, &prompt, &[], &[], 0, was, ms(350));
        assert!(wheels.partner.on);
        let was = wheels.partner.on;
        assert!(wheels.partner.update(false, true, false, true, ms(300 + TOGGLE_PICK_MS)));
        wheels.pick_partner_option(&cfg, &sit, &prompt, &[], &[], 0, was, ms(300 + TOGGLE_PICK_MS));
        assert!(!wheels.partner.on);

        let was = wheels.partner.on;
        assert!(wheels.partner.update(true, true, false, true, ms(600)));
        wheels.pick_partner_option(&cfg, &sit, &prompt, &[], &[], 0, was, ms(600));
        assert!(wheels.partner.on);
        let was = wheels.partner.on;
        assert!(wheels.partner.update(false, true, false, true, ms(650)));
        wheels.pick_partner_option(&cfg, &sit, &prompt, &[], &[ks(b'R')], 0, was, ms(650));
        assert!(wheels.partner.on);
        let was = wheels.partner.on;
        assert!(wheels.partner.update(false, true, false, true, ms(950)));
        wheels.pick_partner_option(&cfg, &sit, &prompt, &[], &[ks(b'R')], 0, was, ms(950));
        assert!(wheels.partner.on);
        let was = wheels.partner.on;
        assert!(wheels.partner.update(false, true, false, true, ms(960)));
        wheels.pick_partner_option(&cfg, &sit, &prompt, &[], &[], 0, was, ms(960));
        assert!(!wheels.partner.on);
    }

    #[test]
    fn loadout_lb_prompt_yields_to_tab_while_ground_pickup_keeps_e() {
        use larp_core::pad::PadControl as C;
        let cfg = enhanced("weapon_wheel = none\nweapon_wheel_toggle = Tab\nprompt_lb = E\n");
        let trunk_shown = icons(&[C::Y, C::LeftShoulder]);
        let mut pickup_prompted = prompted_buttons(&trunk_shown, false, false, true);
        suppress_loadout_lb_interact(&mut pickup_prompted, false);
        assert_eq!(pickup_prompted[PromptKey::Interact as usize], Some(LEFT_SHOULDER));
        let pickup_sit = Situation {
            prompted: pickup_prompted,
            base: base_wanted(&cfg, &trunk_shown, false),
            ..Situation::PLAY
        };
        assert_eq!(
            keys_of(&pickup_sit.prompt_keys(&cfg), C::LeftShoulder).first().copied(),
            Some(b'E')
        );

        let mut loadout_prompted = prompted_buttons(&trunk_shown, false, false, true);
        suppress_loadout_lb_interact(&mut loadout_prompted, true);
        assert_eq!(loadout_prompted[PromptKey::Interact as usize], None);
        let loadout_sit = Situation {
            prompted: loadout_prompted,
            base: base_wanted(&cfg, &trunk_shown, false),
            ..Situation::PLAY
        };
        assert_eq!(
            keys_of(&loadout_sit.prompt_keys(&cfg), C::LeftShoulder).first().copied(),
            Some(0x09)
        );
    }

    #[test]
    fn azerty_held_keys_and_partner_option_close_use_physical_keys() {
        use larp_core::pad::PadControl as C;
        let azerty_q = KeyState { scan_code: 0x10, virtual_key: b'A', ..Default::default() };
        let set = VkSet::from_held_with_layout(&[azerty_q], 0, KeyboardLayout::Azerty);
        assert!(set.has_match(b'Q'));
        assert!(!set.has_match(b'A'));

        let cfg = enhanced("partner_toggle = N\n");
        let partner_icons = icons(&[C::A, C::B, C::Y, C::LeftShoulder, C::RightShoulder]);
        let sit = Situation {
            partner_open: true,
            base: base_wanted(&cfg, &partner_icons, false),
            ..Situation::PLAY
        };
        let prompt = PromptPress::default();
        let t0 = Instant::now();
        let ms = |n: u64| t0 + std::time::Duration::from_millis(n);
        let mut wheels = Wheels::new();
        let was = wheels.partner.on;
        assert!(wheels.partner.update(true, true, false, true, ms(0)));
        wheels.pick_partner_option_with_layout(&cfg, &sit, &prompt, &[], &[], 0, was, ms(0), KeyboardLayout::Azerty);
        let was = wheels.partner.on;
        assert!(wheels.partner.update(false, true, false, true, ms(100)));
        wheels.pick_partner_option_with_layout(&cfg, &sit, &prompt, &[], &[azerty_q], 0, was, ms(100), KeyboardLayout::Azerty);
        let was = wheels.partner.on;
        assert!(wheels.partner.update(false, true, false, true, ms(100 + TOGGLE_PICK_MS)));
        wheels.pick_partner_option_with_layout(&cfg, &sit, &prompt, &[], &[], 0, was, ms(100 + TOGGLE_PICK_MS), KeyboardLayout::Azerty);
        assert!(!wheels.partner.on);
    }

    #[test]
    fn partner_toggle_stays_open_past_one_second_when_vehicle_shows_partial_prompts() {
        let t0 = Instant::now();
        let ms = |n: u64| t0 + std::time::Duration::from_millis(n);
        let mut toggle = WheelToggle::new();
        assert!(toggle.update(true, true, false, true, ms(0)));
        assert!(toggle.update(false, true, false, true, ms(500)));
        assert!(toggle.update(false, true, false, true, ms(TOGGLE_OPEN_MS + 500)));
        assert!(!toggle.update(true, true, false, true, ms(TOGGLE_OPEN_MS + 600)));
    }

    #[test]
    fn fallback_display_shows_base_instead_of_none_when_base_is_active() {
        let format_in = |entries: &HashMap<String, String>, key: &str| {
            let res = controls::resolve(entries, key);
            let base_vks = match res.source {
                Source::Base(b) => super::keys_of(entries, b),
                _ => Vec::new(),
            };
            format_resolved(key, &res, &base_vks)
        };

        let mut entries = preset_entries(Profile::Enhanced);
        entries.insert("ui_next".to_owned(), "E".to_owned());
        entries.insert("lean_forward".to_owned(), "E".to_owned());
        entries.insert("melee".to_owned(), "none".to_owned());

        assert_eq!(format_in(&entries, "dpad_down"), "WheelDown, Down <- Base Down");
        assert_eq!(format_in(&entries, "weapon_wheel"), "Tab <- Base LB");
        assert_eq!(format_in(&entries, "radio_wheel"), "Left <- Base Left");
        assert_eq!(format_in(&entries, "melee"), "R, Backspace <- Base B");
        assert_eq!(format_in(&entries, "focus_b"), "R, Backspace <- Base B");

        let drive_right = controls::resolve(&entries, "drive_right");
        assert_eq!(drive_right.source, Source::Base("base_right"));
        assert!(drive_right.keys.is_empty());
        assert!(drive_right.yielded.iter().any(|&(vk, by)| vk == b'E' && by == "lean_forward"));
        assert_eq!(format_in(&entries, "drive_right"), "Right <- Base Right");

        assert!(super::keys_of(&entries, "dpad_down").is_empty());
        assert!(super::keys_of(&entries, "weapon_wheel").is_empty());

        entries.insert("menu_x".to_owned(), "none".to_owned());
        assert_eq!(format_in(&entries, "menu_x"), "Off here");
        entries.insert("drive_right".to_owned(), "none".to_owned());
        assert_eq!(format_in(&entries, "drive_right"), "Off here");

        assert_eq!(format_in(&entries, "walk"), "None");
        assert_eq!(format_in(&entries, "left_stick_drag"), "None");
        assert_eq!(format_in(&entries, "right_stick_drag"), "None");

        let mut modern = HashMap::new();
        modern.insert("dpad_down".to_owned(), "none".to_owned());
        assert_eq!(format_in(&modern, "dpad_down"), "None");
    }

    #[test]
    fn blocks_base_on_none_matches_disabled_base() {
        for m in CONTROLS {
            let mut entries = HashMap::new();
            entries.insert(m.key.to_owned(), "none".to_owned());
            let db = build_bindings(&entries).disabled_base;
            let any_bit = db.menu
                | db.phone
                | db.map
                | db.arcade
                | db.wheel
                | db.radio
                | db.quick
                | db.partner
                | db.driving;
            assert_eq!(
                controls::blocks_base_on_none(m.key),
                any_bit != 0,
                "blocks_base_on_none mismatch for {}",
                m.key
            );
        }
    }

    #[test]
    fn hold_hands_rt_and_aim_lt_show_mouse_buttons_regardless_of_base_triggers() {
        use larp_core::pad::PadControl as C;
        for ini in ["base_lt = Z\nbase_rt = X\n", "base_lt = K\nbase_rt = L\n"] {
            let cfg = enhanced(ini);
            let rt_shown = icons(&[C::RightTrigger]);
            let rt_sit = Situation {
                prompted: prompted_buttons(&rt_shown, false, false, true),
                base: base_wanted(&cfg, &rt_shown, false),
                ..Situation::PLAY
            };
            assert_eq!(keys_of(&rt_sit.prompt_keys(&cfg), C::RightTrigger).first().copied(), Some(0x01));

            let lt_shown = icons(&[C::X, C::LeftTrigger]);
            let lt_sit = Situation {
                prompted: prompted_buttons(&lt_shown, false, true, true),
                base: base_wanted(&cfg, &lt_shown, false),
                ..Situation::PLAY
            };
            assert_eq!(keys_of(&lt_sit.prompt_keys(&cfg), C::LeftTrigger).first().copied(), Some(0x02));
        }
    }
}
