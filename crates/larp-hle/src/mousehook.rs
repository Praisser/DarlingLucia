//! Direct 1:1 mouse camera (`LARP_MOUSE_CAMERA=direct`, default on when MnK is
//! active), for the supported build (RVAs from the preferred base `0x140000000`).
//! Set `LARP_MOUSE_CAMERA=stick` (or `0`/`off`/`emulated`) to restore emulated
//! right-stick camera control (`gameinput::mouse`).
//!
//! Direct 1:1 mouse camera look hook and radial menu support:
//! wheel check.
//!
//! Hooks `look_pull` (`0x140e4e3d0`), the one consumer that fills the
//! `LookInputBlock` `(dHeading, dPitch)` radian deltas for both of the
//! title's look cameras. When it returns, the raw mouse motion since the last
//! call, times the sensitivity and the title's own zoom scale (`[block +
//! 0x30]`, `[block + 0x34]`), is added to the deltas `[block + 0x00]`
//! (heading) and `[block + 0x04]` (pitch): no stick, no dead zone, no
//! smoothing, no acceleration. While the weapon / radio wheel is open, or
//! the title has not asked for the camera lately (menus, the map), the mouse
//! goes to the right stick as before. Nothing is hooked unless the hook's
//! prologue matches that build's bytes.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::Instant;

use larp_loader::callhook::{self, Regs};

use crate::modules::gameinput::mouse;

const PREFERRED: usize = 0x1_4000_0000;
const LOOK_PULL: usize = 0x00e4_e3d0;
const LOOK_PULL_PROLOGUE: [u8; 8] = [0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x55, 0x53];
/// `HudReveal::Update` (`0x140387d20`): manages the D-pad Down vitals/objective
/// reveal timer (`[this+0x08]` start ms, `[this+0x0c]` duration ms, `[this+0x10]`
/// state `0=hidden, 1=vitals, 2=expanded, 3=hiding, 4=quick menu, 5=closing`,
/// `[this+0x14]` camera mode) against `HUD_TIME_MS` (`0x0a94_3768`).
const HUD_REVEAL_UPDATE: usize = 0x0038_7d20;
const HUD_REVEAL_UPDATE_PROLOGUE: [u8; 8] = [0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57];
const HUD_REVEAL_SET_STATE: usize = 0x0225_9160;
const HUD_REVEAL_SET_STATE_PROLOGUE: [u8; 8] = [0x56, 0x57, 0x48, 0x83, 0xec, 0x38, 0x89, 0xd7];
const HUD_TIME_MS: usize = 0x0a94_3768;
const TREE_UPDATE: usize = 0x0530_d380;
const TREE_UPDATE_PROLOGUE: [u8; 8] = [0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x38];
const AS_PARENT: usize = 0x0059_1360;
const AS_PARENT_PROLOGUE: [u8; 9] = [0x56, 0x57, 0x48, 0x83, 0xec, 0x28, 0x48, 0x85, 0xc9];
const CAN_FOCUS: usize = 0x00c8_0b90;
const CAN_FOCUS_PROLOGUE: [u8; 10] = [0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x30, 0x48, 0x89, 0xce];
const GET_ACTIVE_FOCUSED: usize = 0x0232_f110;
const GET_ACTIVE_FOCUSED_PROLOGUE: [u8; 10] = [0x56, 0x48, 0x83, 0xec, 0x20, 0x48, 0x89, 0xc8, 0x66, 0x83];
const IS_SCOPE_ACTIVE: usize = 0x01a3_f120;
const IS_SCOPE_ACTIVE_PROLOGUE: [u8; 10] = [0x56, 0x57, 0x48, 0x83, 0xec, 0x28, 0x48, 0x8b, 0x41, 0x70];
const GET_WIDGET_RECT: usize = 0x0108_abf0;
const GET_WIDGET_RECT_PROLOGUE: [u8; 10] = [0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x40, 0x48, 0x89, 0xcf];
const TREE_ROOT_OFF: usize = 0x18;
const ROOT_VTABLE: usize = 0x0631_0bd0;
const SCOPE_VTABLE: usize = 0x061b_9f10;
const SCOPE_PARENT_OFF: usize = 0x70;
const HUD_CELLPHONE_VIEW: u32 = 0x99de_b9c4;
const HUD_MAP_TREE: u32 = 0x8646_b488;
const HOME_SCREEN_HASH: u32 = 0xedd9_eccd;
pub(crate) const PHONE_HOME_SCREEN: u32 = HOME_SCREEN_HASH;
const PHONE_FOCUS_STALE_US: u64 = 250_000;
const PHONE_TREE_MAX_WIDGETS: usize = 1024;

const ENGINE_TIME_MS: usize = 0x0abb_ef40;
const UI_FRONTEND_ACTIVE: usize = 0x0984_8c01;
const USER_PAUSE: usize = 0x0abb_e2e0;
const MENU_PAUSE: usize = 0x0abb_e2e1;
const SYS_PAUSE: usize = 0x0744_6278;
const LOCAL_PLAYER: usize = 0x0ab5_6e38;
const UI_HUD_MGR: usize = 0x0999_abd8;
const HUD_STD_STATE_VFN: usize = 0x04df_8430;

const HUD_QUICK_SELECT: u32 = 0x2c79_0e9c; // joaat("hud_quick_select"): weapon / equipment / radio wheel
const HUD_PAUSE_MENU: u32 = 0x01c4_6ad2; // joaat("pause_menu")
const HUD_SHOP_MENU: u32 = 0x4ce0_2008; // joaat("shop_menu")
const HUD_SETTINGS_MENU: u32 = 0x7241_7e17;
const HUD_LANDING_MENU: u32 = 0x0a4f_8d48;
const HUD_ATM: u32 = 0x81b0_0dfb; // joaat("atm")
const HUD_PHONE: u32 = 0x515f_8e76;
const HUD_CELLPHONE: u32 = 0xc44a_10d7; // joaat("cellphone")
const HUD_CELLPHONE_CAMERA: u32 = 0x85f4_84de; // joaat("cellphone_camera"): the phone's camera, without the phone
const HUD_ARCADE_GAME: u32 = 0x2326_32eb; // joaat("arcade_game"): a game on a screen in the world
/// A games console's list of games: one row, gone through left and right.
const HUD_CONSOLE_GAMES: u32 = 0x4be4_6800;

/// In the phone's component, its screens one above the other, and how many
/// there are: none while it is away, the home screen first, then an app's.
const CELLPHONE_SCREENS_OFF: u64 = 0x20;
const CELLPHONE_COUNT_OFF: u64 = 0x4;
const CELLPHONE_ARRAY_OFF: u64 = 0x8;
const CELLPHONE_SCREEN_HASH_OFF: u64 = 0x8;

const MENU_HUD_HASHES: &[u32] = &[
    HUD_PAUSE_MENU,
    HUD_SHOP_MENU,
    HUD_SETTINGS_MENU,
    HUD_LANDING_MENU,
    HUD_ATM,
    HUD_CONSOLE_GAMES,
];

const PHONE_HUD_HASHES: &[u32] = &[HUD_PHONE, HUD_CELLPHONE, HUD_CELLPHONE_CAMERA];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UiState {
    pub radial_wheel: bool,
    pub menu: bool,
    /// The menu is one row ([`HUD_CONSOLE_GAMES`]).
    pub menu_sideways: bool,
    pub phone: bool,
    /// How many screens the phone has open, its home screen the first.
    pub phone_screens: Option<u32>,
    /// Hash of the active top phone screen (`*(array[count - 1] + 0x8)`), when open.
    pub phone_top_screen: Option<u32>,
    pub phone_focus_horizontal: Option<bool>,
    pub arcade: bool,
}

impl UiState {
    pub fn in_menu_or_phone(self) -> bool {
        self.menu || self.phone
    }
}

/// Radians per mouse count at `sensitivity = 1.0`.
const DEFAULT_CAMERA_SENS: f32 = 0.0015;
/// The camera counts as live while the title asked for it this recently
/// (wide enough that slow 10–15 fps frames do not drop raw mouse deltas
/// as if a menu opened).
const LIVE_US: u64 = 500_000;
/// A second look camera that asks within this time gets the same motion.
const BLEND_US: u64 = 1_500;
/// Maximum age of the cached radial-wheel hint before falling back to a live HUD check.
const RADIAL_HINT_MAX_AGE_US: u64 = 50_000;

static TITLE_BASE: AtomicUsize = AtomicUsize::new(0);
static BASE: AtomicUsize = AtomicUsize::new(0);
static AFTER: AtomicUsize = AtomicUsize::new(0);
static HUD_REVEAL_SET_STATE_OK: AtomicBool = AtomicBool::new(false);
static HUD_REVEAL_LAST_GEN: AtomicU64 = AtomicU64::new(u64::MAX);
static HUD_REVEAL_WAS_GAMEPLAY: AtomicBool = AtomicBool::new(false);
static HUD_REVEAL_WAS_ON: AtomicBool = AtomicBool::new(false);
static PHONE_OPEN: AtomicBool = AtomicBool::new(false);
static PHONE_FOCUS_LAYOUT: AtomicU8 = AtomicU8::new(0);
static PHONE_FOCUS_ROOT: AtomicU32 = AtomicU32::new(0);
static PHONE_FOCUS_AT_US: AtomicU64 = AtomicU64::new(0);
static PHONE_SCOPE_HELPERS_OK: AtomicBool = AtomicBool::new(false);
static LOG_HUD: LazyLock<bool> = LazyLock::new(|| {
    std::env::var("LARP_LOG_HUD").is_ok_and(|v| v.trim() == "1")
});

/// `LARP_LOG_HUD=1`: the HUD components and camera directors are logged as they change.
pub(crate) fn log_hud() -> bool {
    *LOG_HUD
}

pub(crate) fn latest_hud_hashes() -> Vec<u32> {
    LAST_LOGGED_HUD.lock().unwrap_or_else(|e| e.into_inner()).clone()
}
static EXTRA_MENU_HASHES: LazyLock<Vec<u32>> = LazyLock::new(|| parse_env_hashes("LARP_MENU_HUD_HASHES"));
static EXTRA_PHONE_HASHES: LazyLock<Vec<u32>> = LazyLock::new(|| parse_env_hashes("LARP_PHONE_HUD_HASHES"));
static LAST_LOGGED_HUD: Mutex<Vec<u32>> = Mutex::new(Vec::new());
/// Cached radial-wheel flag refreshed on the 8 ms poll so `look_returned` avoids
/// walking the HUD table on the camera thread.
static RADIAL_WHEEL_CACHED: AtomicBool = AtomicBool::new(false);
static RADIAL_WHEEL_CACHED_US: AtomicU64 = AtomicU64::new(0);

/// Two `i32` mouse counters in one `AtomicU64`, so `(dx, dy)` are added and
/// drained as one pair, without diagonal tearing (skuza-oss/vodka v0.5.3).
struct AtomicPair(AtomicU64);

impl AtomicPair {
    const fn new() -> Self {
        Self(AtomicU64::new(0))
    }

    fn pack(dx: i32, dy: i32) -> u64 {
        u64::from(dx as u32) | (u64::from(dy as u32) << 32)
    }

    fn unpack(bits: u64) -> (i32, i32) {
        (bits as u32 as i32, (bits >> 32) as u32 as i32)
    }

    fn add(&self, dx: i32, dy: i32) {
        if dx == 0 && dy == 0 {
            return;
        }
        let _ = self.0.fetch_update(Ordering::Release, Ordering::Relaxed, |cur| {
            let (cx, cy) = Self::unpack(cur);
            Some(Self::pack(cx.wrapping_add(dx), cy.wrapping_add(dy)))
        });
    }

    fn take(&self) -> (i32, i32) {
        Self::unpack(self.0.swap(0, Ordering::AcqRel))
    }

    fn clear(&self) {
        self.0.store(0, Ordering::Relaxed);
    }
}

/// Whether a second look camera's call shares the motion handed to the last
/// one: a different block within [`BLEND_US`], or in the same engine tick
/// (`engine_ms`, 0 when unknown) within 50 ms, so a blend at low frame rates
/// does not split one frame's motion between the two cameras.
fn share_latched(last_block: usize, block: usize, last_us: u64, now: u64, last_ms: u32, engine_ms: u32) -> bool {
    if last_block == 0 || block == last_block {
        return false;
    }
    let dt = now.saturating_sub(last_us);
    dt < BLEND_US || (engine_ms != 0 && engine_ms == last_ms && dt < 50_000)
}

/// Mouse counts not yet given to the camera.
static CAM_DELTA: AtomicPair = AtomicPair::new();
/// When the title last asked for the camera (µs since [`START`]; 0: never).
static LAST_LOOK_US: AtomicU64 = AtomicU64::new(0);
static LAST_LOOK_POLL_US: AtomicU64 = AtomicU64::new(0);
/// `(block, when_us, engine_ms, dx, dy)` of the last hand-out, for the second camera
/// blending during the same engine tick or within [`BLEND_US`].
static BLEND_LATCH: Mutex<(usize, u64, u32, i32, i32)> = Mutex::new((0, 0, 0, 0, 0));
static START: LazyLock<Instant> = LazyLock::new(Instant::now);

/// `LARP_MOUSE_CAMERA=direct` (or `mouse_camera = direct` in `controls.ini`),
/// gated to start-time opt-in with mouse and keyboard on so gamepad-only setups
/// never patch the look hook at boot.
static WANTED: LazyLock<bool> = LazyLock::new(|| {
    mouse::mnk_enabled() && mouse::mouse_camera_direct_at_boot()
});
/// Radians per count at `sensitivity = 1.0` (`LARP_MOUSE_CAMERA_SENS`).
static CAMERA_SENS: LazyLock<f32> = LazyLock::new(|| {
    std::env::var("LARP_MOUSE_CAMERA_SENS")
        .ok()
        .and_then(|v| v.trim().parse::<f32>().ok())
        .filter(|v| v.is_finite() && (0.00005..=0.05).contains(v))
        .unwrap_or(DEFAULT_CAMERA_SENS)
});

thread_local! {
    /// Calls of `look_pull` under way on this thread: `(real_ret, block)`.
    static LOOK_CALLS: RefCell<Vec<(u64, u64)>> = const { RefCell::new(Vec::new()) };
}

fn parse_env_hashes(name: &str) -> Vec<u32> {
    std::env::var(name)
        .ok()
        .map(|raw| {
            raw.split([',', ';', ' '])
                .filter_map(|part| {
                    let t = part.trim();
                    let hex = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")).unwrap_or(t);
                    if hex.is_empty() { None } else { u32::from_str_radix(hex, 16).ok() }
                })
                .collect()
        })
        .unwrap_or_default()
}

fn now_us() -> u64 {
    START.elapsed().as_micros() as u64 + 1
}

fn ptr_ok(at: u64) -> bool {
    at >= 0x1_0000 && (at >> 47) == 0 && (at & 3) == 0
}

/// The mapped image's size, from its headers.
fn image_size(base: usize) -> usize {
    // SAFETY: a mapped image keeps its headers: `e_lfanew` at 0x3c, and the
    // 64-bit optional header's `SizeOfImage` at NT headers + 0x50.
    unsafe {
        let nt = base + ((base + 0x3c) as *const u32).read_unaligned() as usize;
        ((nt + 0x50) as *const u32).read_unaligned() as usize
    }
}

fn bytes(base: usize, rva: usize, n: usize) -> Vec<u8> {
    if rva.saturating_add(n) > image_size(base) {
        return Vec::new();
    }
    // SAFETY: inside the mapped image, whose headers gave its size.
    unsafe { std::slice::from_raw_parts((base + rva) as *const u8, n) }.to_vec()
}

/// Whether the direct 1:1 mouse camera hook is installed (`LARP_MOUSE_CAMERA=direct`).
pub fn active() -> bool {
    BASE.load(Ordering::Acquire) != 0
}

pub fn refresh_ui_state() -> UiState {
    let state = query_ui_state();
    RADIAL_WHEEL_CACHED.store(state.radial_wheel, Ordering::Relaxed);
    RADIAL_WHEEL_CACHED_US.store(now_us(), Ordering::Release);
    state
}

pub fn refresh_radial_wheel_cache() -> bool {
    refresh_ui_state().radial_wheel
}

fn cached_radial_wheel_active() -> bool {
    let last = RADIAL_WHEEL_CACHED_US.load(Ordering::Acquire);
    if last != 0 && now_us().saturating_sub(last) <= RADIAL_HINT_MAX_AGE_US {
        RADIAL_WHEEL_CACHED.load(Ordering::Relaxed)
    } else {
        is_radial_wheel_active()
    }
}

/// Raw mouse motion (counts), from `WM_INPUT` while the mouse is captured.
pub fn add_motion(dx: i32, dy: i32) {
    if BASE.load(Ordering::Relaxed) != 0 {
        CAM_DELTA.add(dx, dy);
        larp_gpu::framewarp::record_mouse_counts(dx, dy);
    }
}

/// Drops motion not yet given to the camera (the mouse was let go).
pub fn clear_motion() {
    CAM_DELTA.clear();
    larp_gpu::framewarp::discard_mouse();
}

/// Whether the mouse turns the camera directly now: the hook is in, the
/// title asked for the camera lately, and no weapon / radio wheel is open.
/// Otherwise the mouse goes to the right stick.
pub fn camera_live() -> bool {
    if BASE.load(Ordering::Relaxed) == 0 || mouse::right_stick_mouse_active() {
        return false;
    }
    let last = LAST_LOOK_US.load(Ordering::Relaxed);
    last != 0 && now_us().saturating_sub(last) < LIVE_US && !cached_radial_wheel_active()
}

pub fn look_camera_polling() -> bool {
    if BASE.load(Ordering::Relaxed) == 0 {
        return false;
    }
    let last = LAST_LOOK_POLL_US.load(Ordering::Relaxed);
    last != 0 && now_us().saturating_sub(last) < LIVE_US && !cached_radial_wheel_active()
}

/// The motion since the last hand-out; repeated for the second camera that
/// asks within [`BLEND_US`]. Motion gathered while the camera was not asked
/// for (menus, the map) is dropped, so the view does not jump afterwards.
fn take_motion(block: usize, engine_ms: u32) -> (i32, i32) {
    let now = now_us();
    let last = LAST_LOOK_US.swap(now, Ordering::Relaxed);
    let mut latch = BLEND_LATCH.lock().unwrap_or_else(|e| e.into_inner());
    let (last_block, last_us, last_ms, last_dx, last_dy) = *latch;
    if share_latched(last_block, block, last_us, now, last_ms, engine_ms) {
        return (last_dx, last_dy);
    }
    let (dx, dy) = CAM_DELTA.take();
    let (dx, dy) = if last == 0 || now.saturating_sub(last) >= LIVE_US { (0, 0) } else { (dx, dy) };
    *latch = (block, now, engine_ms, dx, dy);
    (dx, dy)
}

unsafe extern "C" fn look_entered(regs: *mut Regs) {
    // SAFETY: `callhook`'s saved volatile registers and stack return slot.
    let regs = unsafe { &mut *regs };
    let block = regs.rcx;
    if !ptr_ok(block) {
        return;
    }
    LOOK_CALLS.with(|c| c.borrow_mut().push((regs.ret, block)));
    regs.ret = AFTER.load(Ordering::Relaxed) as u64;
}

unsafe extern "C" fn look_returned(_rax: u64, slot: *mut u64) {
    let Some((ret, block)) = LOOK_CALLS.with(|c| c.borrow_mut().pop()) else {
        crate::hook_return_lost("the mouse look hook (mousehook)");
    };
    // SAFETY: `after_code`'s return-address slot on the stack.
    unsafe { *slot = ret };

    LAST_LOOK_POLL_US.store(now_us(), Ordering::Relaxed);

    if !mouse::mouse_captured() {
        clear_motion();
        larp_gpu::framewarp::set_look_locked(true);
        LAST_LOOK_US.store(now_us(), Ordering::Relaxed);
        return;
    }
    if cached_radial_wheel_active() || mouse::right_stick_mouse_active() {
        clear_motion();
        larp_gpu::framewarp::set_look_locked(true);
        return;
    }
    larp_gpu::framewarp::set_look_locked(false);
    let base = BASE.load(Ordering::Relaxed);
    // SAFETY: `ENGINE_TIME_MS` lies in the mapped image's `.data` once hooked.
    let engine_ms = if base != 0 { unsafe { ((base + ENGINE_TIME_MS) as *const u32).read_unaligned() } } else { 0 };
    let (dx, dy) = take_motion(block as usize, engine_ms);
    if dx == 0 && dy == 0 {
        return;
    }
    let _ = std::panic::catch_unwind(|| {
        let sens = *CAMERA_SENS * mouse::camera_look_sensitivity();
        let invert_y = mouse::look_invert_y();
        // SAFETY: `block` is the live `LookInputBlock` whose callee just
        // filled `+0x00..+0x38`; `base + ENGINE_TIME_MS` lies inside mapped `.data`.
        unsafe {
            let zoom_x = (block as *const u8).add(0x30).cast::<f32>().read_unaligned();
            let zoom_y = (block as *const u8).add(0x34).cast::<f32>().read_unaligned();
            let sx = if zoom_x.is_finite() && (0.02..=2.0).contains(&zoom_x) { zoom_x } else { 1.0 };
            let sy = if zoom_y.is_finite() && (0.02..=2.0).contains(&zoom_y) { zoom_y } else { 1.0 };
            // Z up, right handed: the mouse right (+dx) turns clockwise
            // (-heading), the mouse up (-dy) raises the pitch.
            let scale_x = -(sens * sx);
            let scale_y = if invert_y { sens * sy } else { -(sens * sy) };
            let dh = (dx as f32) * scale_x;
            let dp = (dy as f32) * scale_y;
            larp_gpu::framewarp::mark_input_consumed([scale_x, scale_y]);
            let heading_ptr = (block as *mut u8).cast::<f32>();
            let pitch_ptr = (block as *mut u8).add(0x04).cast::<f32>();
            let cur_h = heading_ptr.read_unaligned();
            let cur_p = pitch_ptr.read_unaligned();
            heading_ptr.write_unaligned(if cur_h.is_finite() { cur_h + dh } else { dh });
            pitch_ptr.write_unaligned(if cur_p.is_finite() { cur_p + dp } else { dp });
            // The block's "looked lately" fields, as a stick that moved.
            let now_ms = engine_ms;
            (block as *mut u8).add(0x8c).cast::<f32>().write_unaligned(1.0);
            (block as *mut u8).add(0x90).cast::<u32>().write_unaligned(now_ms);
            (block as *mut u8).add(0x94).write(1);
        }
    });
}

/// Whether a single HUD table entry at `entry` is currently visible.
unsafe fn hud_entry_visible(base: usize, entry: u64) -> bool {
    // SAFETY: each pointer is checked before it is read through.
    unsafe {
        let comp = ((entry + 8) as *const u64).read_unaligned();
        if !ptr_ok(comp) {
            return false;
        }
        let vtbl = (comp as *const u64).read_unaligned();
        if !ptr_ok(vtbl)
            || ((vtbl + 0x28) as *const u64).read_unaligned()
                != (base + HUD_STD_STATE_VFN) as u64
        {
            return false;
        }
        if ((comp + 0x3a) as *const u8).read() != 2
            || ((comp + 0x38) as *const u16).read_unaligned() != 0
        {
            return false;
        }
        let vis = ((comp + 0x34) as *const u32).read_unaligned();
        (vis & 2) != 0 || (vis & 1) == 0
    }
}

/// The entry of the HUD component `hash` in the HUD manager's sorted table
/// (`count` entries at `entries`).
unsafe fn hud_entry(entries: u64, count: usize, hash: u32) -> Option<u64> {
    let (mut lo, mut hi) = (0usize, count);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let entry = entries + (mid * 16) as u64;
        // SAFETY: the caller checked `entries` points at a table of `count` entries.
        let entry_hash = unsafe { (entry as *const u32).read_unaligned() };
        match entry_hash.cmp(&hash) {
            std::cmp::Ordering::Less => lo = mid + 1,
            std::cmp::Ordering::Greater => hi = mid,
            std::cmp::Ordering::Equal => return Some(entry),
        }
    }
    None
}

/// Whether the HUD component `hash` is shown.
unsafe fn hud_comp_visible(base: usize, entries: u64, count: usize, hash: u32) -> bool {
    // SAFETY: the caller's, as for `hud_entry`.
    unsafe { hud_entry(entries, count, hash).is_some_and(|entry| hud_entry_visible(base, entry)) }
}

/// How many screens the phone has open, the top screen's hash, and a small
/// header snapshot of the top screen object for `LARP_LOG_HUD=1` inspection.
unsafe fn phone_screen_state(entries: u64, count: usize) -> (Option<u32>, Option<u32>, Option<[u32; 16]>) {
    // SAFETY: each pointer is checked before it is read through.
    unsafe {
        let Some(entry) = hud_entry(entries, count, HUD_CELLPHONE) else {
            return (None, None, None);
        };
        let comp = ((entry + 8) as *const u64).read_unaligned();
        if !ptr_ok(comp) {
            return (None, None, None);
        }
        let screens = ((comp + CELLPHONE_SCREENS_OFF) as *const u64).read_unaligned();
        if !ptr_ok(screens) {
            return (None, None, None);
        }
        let n = ((screens + CELLPHONE_COUNT_OFF) as *const u32).read_unaligned();
        if n == 0 || n > 32 {
            return (Some(n), None, None);
        }
        let array = ((screens + CELLPHONE_ARRAY_OFF) as *const u64).read_unaligned();
        if !ptr_ok(array) {
            return (Some(n), None, None);
        }
        let top = ((array + u64::from(n - 1) * 8) as *const u64).read_unaligned();
        if !ptr_ok(top) {
            return (Some(n), None, None);
        }
        let hash = ((top + CELLPHONE_SCREEN_HASH_OFF) as *const u32).read_unaligned();
        let words = log_hud().then(|| {
            let mut buf = [0u32; 16];
            for (i, slot) in buf.iter_mut().enumerate() {
                *slot = ((top + (i as u64) * 4) as *const u32).read_unaligned();
            }
            buf
        });
        (Some(n), Some(hash), words)
    }
}

/// The HUD table, when it is there: `(entries, count)`.
unsafe fn hud_table(base: usize) -> Option<(u64, usize)> {
    // SAFETY: `base + UI_HUD_MGR` lies in the known build's `.data`; the
    // manager is checked before it is read through.
    unsafe {
        let mgr = ((base + UI_HUD_MGR) as *const u64).read_unaligned();
        if !ptr_ok(mgr) {
            return None;
        }
        let entries = ((mgr + 0x20) as *const u64).read_unaligned();
        let count = ((mgr + 0x28) as *const u16).read_unaligned() as usize;
        ((1..=4096).contains(&count) && ptr_ok(entries)).then_some((entries, count))
    }
}

unsafe fn log_visible_hud_changes(base: usize, entries: u64, count: usize) {
    if !log_hud() {
        return;
    }
    let mut visible = Vec::new();
    for i in 0..count {
        let entry = entries + (i * 16) as u64;
        if unsafe { hud_entry_visible(base, entry) } {
            let hash = unsafe { (entry as *const u32).read_unaligned() };
            visible.push(hash);
        }
    }
    let mut prev = LAST_LOGGED_HUD.lock().unwrap_or_else(|e| e.into_inner());
    if *prev != visible {
        let added: Vec<String> = visible
            .iter()
            .filter(|h| !prev.contains(h))
            .map(|h| format!("0x{h:08x}"))
            .collect();
        let removed: Vec<String> = prev
            .iter()
            .filter(|h| !visible.contains(h))
            .map(|h| format!("0x{h:08x}"))
            .collect();
        tracing::info!(?added, ?removed, total = visible.len(), "hud visible components changed");
        *prev = visible;
    }
}

pub fn query_ui_state() -> UiState {
    let base = TITLE_BASE.load(Ordering::Acquire);
    if base == 0 {
        return UiState::default();
    }
    // SAFETY: `TITLE_BASE` is set only once the supported build's prologue
    // matched; these RVAs lie in its `.data`.
    unsafe {
        let frontend_or_pause = *((base + UI_FRONTEND_ACTIVE) as *const u8) != 0
            || *((base + USER_PAUSE) as *const u8) != 0
            || *((base + MENU_PAUSE) as *const u8) != 0
            || *((base + SYS_PAUSE) as *const u8) != 0
            || ((base + LOCAL_PLAYER) as *const u64).read_unaligned() == 0;
        // The HUD manager is walked only in play, as before menu detection
        // existed: on the frontend, while paused or loading (no local player)
        // it can be stale or half built, and those states are a menu anyway.
        if frontend_or_pause {
            PHONE_OPEN.store(false, Ordering::Relaxed);
            return UiState {
                menu: true,
                ..UiState::default()
            };
        }

        let mut menu = false;
        let mut menu_sideways = false;
        let mut phone = false;
        let mut screens = None;
        let mut top_screen = None;
        let mut radial_wheel = false;
        let mut arcade = false;

        if let Some((entries, count)) = hud_table(base) {
            log_visible_hud_changes(base, entries, count);
            arcade = hud_comp_visible(base, entries, count, HUD_ARCADE_GAME);
            menu = MENU_HUD_HASHES
                .iter()
                .chain(EXTRA_MENU_HASHES.iter())
                .any(|&h| hud_comp_visible(base, entries, count, h));
            menu_sideways = hud_comp_visible(base, entries, count, HUD_CONSOLE_GAMES);
            if !menu {
                phone = PHONE_HUD_HASHES
                    .iter()
                    .chain(EXTRA_PHONE_HASHES.iter())
                    .any(|&h| hud_comp_visible(base, entries, count, h));
                if phone {
                    let (n, top, words) = phone_screen_state(entries, count);
                    screens = n;
                    top_screen = top;
                    log_phone_screens(screens, top_screen, words);
                } else {
                    radial_wheel = hud_comp_visible(base, entries, count, HUD_QUICK_SELECT);
                }
            }
        }

        PHONE_OPEN.store(phone, Ordering::Relaxed);
        if !phone {
            PHONE_FOCUS_LAYOUT.store(0, Ordering::Release);
            PHONE_FOCUS_ROOT.store(0, Ordering::Release);
            PHONE_FOCUS_AT_US.store(0, Ordering::Release);
        }
        UiState {
            radial_wheel,
            menu,
            menu_sideways,
            phone,
            phone_screens: screens,
            phone_top_screen: top_screen,
            phone_focus_horizontal: phone.then(phone_focus_horizontal).flatten(),
            arcade,
        }
    }
}

/// `LARP_LOG_HUD=1`: phone screen count, top screen hash, and header words as they change.
fn log_phone_screens(screens: Option<u32>, top: Option<u32>, words: Option<[u32; 16]>) {
    type Snapshot = (Option<u32>, Option<u32>, Option<[u32; 16]>);
    static LAST: Mutex<Snapshot> = Mutex::new((None, None, None));
    if !log_hud() {
        return;
    }
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let now = (screens, top, words);
    if *last != now {
        match (top, words) {
            (Some(h), Some(w)) => {
                tracing::info!(
                    "phone: {screens:?} screens open, top=0x{h:08x} words={:08x?}",
                    &w[2..]
                );
            }
            (Some(h), None) => tracing::info!("phone: {screens:?} screens open, top=0x{h:08x}"),
            _ => tracing::info!("phone: {screens:?} screens open"),
        }
        *last = now;
    }
}

fn phone_focus_horizontal() -> Option<bool> {
    let at = PHONE_FOCUS_AT_US.load(Ordering::Acquire);
    if at == 0 || now_us().saturating_sub(at) > PHONE_FOCUS_STALE_US {
        return None;
    }
    match PHONE_FOCUS_LAYOUT.load(Ordering::Acquire) {
        1 => Some(false),
        2 => Some(true),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct WidgetRect([f32; 4]);

impl WidgetRect {
    fn valid(self) -> bool {
        let [x, y, w, h] = self.0;
        x.is_finite() && y.is_finite() && w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0
    }

    fn center(self) -> (f32, f32) {
        (self.0[0] + self.0[2] * 0.5, self.0[1] + self.0[3] * 0.5)
    }

    fn contains_center(self, other: Self) -> bool {
        let (cx, cy) = other.center();
        cx >= self.0[0]
            && cx <= self.0[0] + self.0[2]
            && cy >= self.0[1]
            && cy <= self.0[1] + self.0[3]
    }
}

fn classify_focus_horizontal(focus: WidgetRect, others: &[WidgetRect]) -> Option<bool> {
    if !focus.valid() {
        return None;
    }
    let (fx, fy) = focus.center();
    let [_, _, fw, fh] = focus.0;
    let mut has_horizontal = false;
    let mut has_vertical = false;
    for &other in others {
        if !other.valid() || focus.contains_center(other) || other.contains_center(focus) {
            continue;
        }
        let (ox, oy) = other.center();
        let [_, _, ow, oh] = other.0;
        let dx = (ox - fx).abs();
        let dy = (oy - fy).abs();
        let y_tol = fh.max(oh) * 0.6;
        let x_sep = fw.min(ow) * 0.4;
        if dy <= y_tol && dx > x_sep {
            has_horizontal = true;
        } else if dy > y_tol {
            has_vertical = true;
        }
    }
    if has_horizontal {
        Some(true)
    } else if has_vertical {
        Some(false)
    } else {
        None
    }
}

fn classify_phone_focus_layout(
    focus: WidgetRect,
    focus_scope: usize,
    peers: &[(usize, WidgetRect)],
) -> Option<bool> {
    let same_scope: Vec<WidgetRect> = peers
        .iter()
        .filter(|&&(scope, _)| scope == focus_scope)
        .map(|&(_, rect)| rect)
        .collect();
    if let Some(horizontal) = classify_focus_horizontal(focus, &same_scope) {
        return Some(horizontal);
    }
    let all_peers: Vec<WidgetRect> = peers.iter().map(|&(_, rect)| rect).collect();
    classify_focus_horizontal(focus, &all_peers)
}

unsafe fn root_scope_of(base: usize, mut scope: usize) -> usize {
    for _ in 0..16 {
        let parent: usize = unsafe { read_raw(scope, SCOPE_PARENT_OFF) };
        if !ptr_ok_usize(parent) || unsafe { read_raw::<usize>(parent, 0) } != base + SCOPE_VTABLE {
            break;
        }
        scope = parent;
    }
    scope
}

unsafe fn widget_screen_rect(base: usize, widget: &TreeWidget) -> WidgetRect {
    if PHONE_SCOPE_HELPERS_OK.load(Ordering::Acquire) {
        let get_rect: unsafe extern "C" fn(usize, *mut [f32; 8]) =
            unsafe { std::mem::transmute(base + GET_WIDGET_RECT) };
        let mut buf = [0.0f32; 8];
        unsafe { get_rect(widget.at, &mut buf) };
        let rect = WidgetRect([buf[0], buf[1], buf[2], buf[3]]);
        if rect.valid() {
            return rect;
        }
    }
    widget.rect()
}

fn ptr_ok_usize(at: usize) -> bool {
    at >= 0x1_0000 && (at >> 47) == 0 && (at & 7) == 0
}

unsafe fn read_raw<T: Copy>(at: usize, offset: usize) -> T {
    unsafe { ((at + offset) as *const T).read_unaligned() }
}

struct TreeWidget {
    at: usize,
    parent: usize,
    depth: usize,
}

impl TreeWidget {
    fn name(&self) -> u32 {
        unsafe { read_raw(self.at, 0x84) }
    }

    fn focus_id(&self) -> u32 {
        unsafe { read_raw(self.at, 0x134) }
    }

    fn rect(&self) -> WidgetRect {
        let ([w, h], [x, y]): ([f32; 2], [f32; 2]) =
            unsafe { (read_raw(self.at, 0x118), read_raw(self.at, 0x120)) };
        WidgetRect([x, y, w, h])
    }

    fn scope(&self, base: usize) -> Option<usize> {
        unsafe {
            let holder: usize = read_raw(self.at, 0x78);
            if !ptr_ok_usize(holder) {
                return None;
            }
            let (list, count): (usize, u16) = (read_raw(holder, 0), read_raw(holder, 8));
            if !ptr_ok_usize(list) || count > 64 {
                return None;
            }
            (0..usize::from(count))
                .map(|i| read_raw::<usize>(list, 8 * i))
                .find(|&b| ptr_ok_usize(b) && read_raw::<usize>(b, 0) == base + SCOPE_VTABLE)
        }
    }
}

unsafe fn scope_trail<'a>(scope: usize) -> &'a [u32] {
    unsafe {
        let (at, len): (usize, usize) = (read_raw(scope, 0x78), read_raw(scope, 0x80));
        if at == 0 || at & 3 != 0 || !ptr_ok_usize(at & !7) || len > 64 {
            &[]
        } else {
            std::slice::from_raw_parts(at as *const u32, len)
        }
    }
}

unsafe fn walk_shown_widgets(root: usize, is_parent: impl Fn(usize) -> bool) -> Vec<TreeWidget> {
    let mut found = Vec::with_capacity(128);
    let mut stack = vec![(root, 0usize, 0usize)];
    while let Some((at, parent, depth)) = stack.pop() {
        unsafe {
            if read_raw::<u8>(at, 0x155) != 1 || found.len() >= PHONE_TREE_MAX_WIDGETS {
                continue;
            }
            let place = found.len();
            found.push(TreeWidget { at, parent, depth });
            if !is_parent(at) {
                continue;
            }
            let (count, children): (u32, usize) = (read_raw(at, 0x16c), read_raw(at, 0x170));
            if count == 0 || count > 1024 || !ptr_ok_usize(children) {
                continue;
            }
            for i in (0..count as usize).rev() {
                let child: usize = read_raw(children, 8 * i);
                if ptr_ok_usize(child) && read_raw::<usize>(child, 0x70) == at {
                    stack.push((child, place, depth + 1));
                }
            }
        }
    }
    found
}

fn is_ancestor(shown: &[TreeWidget], mut node: usize, maybe_ancestor: usize) -> bool {
    while node != 0 {
        let p = shown[node].parent;
        if p == maybe_ancestor {
            return true;
        }
        node = p;
    }
    false
}

fn enclosing_scope(base: usize, shown: &[TreeWidget], at: usize) -> Option<usize> {
    let mut cur = at;
    while cur != 0 {
        cur = shown[cur].parent;
        if let Some(scope) = shown[cur].scope(base) {
            return Some(scope);
        }
    }
    None
}

fn log_phone_tree_root(root_hash: u32) {
    static SEEN_ROOTS: Mutex<Vec<u32>> = Mutex::new(Vec::new());
    if !log_hud() || root_hash == HUD_MAP_TREE {
        return;
    }
    let mut seen = SEEN_ROOTS.lock().unwrap_or_else(|e| e.into_inner());
    if !seen.contains(&root_hash) {
        seen.push(root_hash);
        tracing::info!(
            root = format_args!("0x{root_hash:08x}"),
            "phone: widget tree root seen while phone open"
        );
    }
}

fn log_phone_focus_state(
    root_hash: u32,
    focused_name: Option<u32>,
    parent_name: Option<u32>,
    rect: Option<[i32; 4]>,
    horizontal: Option<bool>,
    focusables: usize,
) {
    type Snapshot = (u32, Option<u32>, Option<u32>, Option<[i32; 4]>, Option<bool>, usize);
    static LAST: Mutex<Option<Snapshot>> = Mutex::new(None);
    if !log_hud() {
        return;
    }
    let now = (root_hash, focused_name, parent_name, rect, horizontal, focusables);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if *last != Some(now) {
        tracing::info!(
            root = format_args!("0x{root_hash:08x}"),
            focused = ?focused_name.map(|h| format!("0x{h:08x}")),
            parent = ?parent_name.map(|h| format!("0x{h:08x}")),
            ?rect,
            ?horizontal,
            focusables,
            "phone: focus layout updated"
        );
        *last = Some(now);
    }
}

unsafe extern "C" fn phone_tree_updated(regs: *mut Regs) {
    if !PHONE_OPEN.load(Ordering::Relaxed) {
        return;
    }
    let (tree, flags) = unsafe { ((*regs).rcx as usize, (*regs).r8) };
    let base = TITLE_BASE.load(Ordering::Acquire);
    if base == 0 || flags & 1 == 0 || !ptr_ok_usize(tree) {
        return;
    }
    let root = tree + TREE_ROOT_OFF;
    let root_hash = unsafe {
        if read_raw::<usize>(root, 0) != base + ROOT_VTABLE {
            return;
        }
        read_raw::<u32>(root, 0x134)
    };
    log_phone_tree_root(root_hash);
    if !matches!(
        root_hash,
        HUD_CELLPHONE | HUD_CELLPHONE_VIEW | HUD_PHONE | HOME_SCREEN_HASH
    ) {
        return;
    }
    let _ = std::panic::catch_unwind(|| {
        let shown = unsafe {
            let as_parent: unsafe extern "C" fn(usize) -> usize =
                std::mem::transmute(base + AS_PARENT);
            walk_shown_widgets(root, |w| as_parent(w) != 0)
        };
        let can_focus: unsafe extern "C" fn(usize) -> u8 =
            unsafe { std::mem::transmute(base + CAN_FOCUS) };
        let mut focusables: Vec<(usize, u32, WidgetRect, usize)> = Vec::new();
        for (i, w) in shown.iter().enumerate() {
            let id = w.focus_id();
            if id == 0 {
                continue;
            }
            if unsafe { can_focus(w.at) } == 0 {
                continue;
            }
            let rect = unsafe { widget_screen_rect(base, w) };
            if !rect.valid() {
                continue;
            }
            if let Some(scope) = enclosing_scope(base, &shown, i) {
                focusables.push((i, id, rect, scope));
            }
        }
        let mut best: Option<(usize, WidgetRect, usize, bool, usize)> = None;
        let helpers_ok = PHONE_SCOPE_HELPERS_OK.load(Ordering::Acquire);
        if helpers_ok {
            let get_active: unsafe extern "C" fn(usize) -> usize =
                unsafe { std::mem::transmute(base + GET_ACTIVE_FOCUSED) };
            let mut roots: Vec<usize> = Vec::new();
            for &(_, _, _, scope) in &focusables {
                let root_scope = unsafe { root_scope_of(base, scope) };
                if !roots.contains(&root_scope) {
                    roots.push(root_scope);
                }
            }
            for root_scope in roots {
                let focused = unsafe { get_active(root_scope) };
                if !ptr_ok_usize(focused) {
                    continue;
                }
                if let Some(&(idx, _, rect, scope)) =
                    focusables.iter().find(|&&(idx, _, _, _)| shown[idx].at == focused)
                {
                    best = Some((idx, rect, scope, true, shown[idx].depth));
                    break;
                }
            }
        }
        if best.is_none() {
            let is_scope_active: Option<unsafe extern "C" fn(usize, usize) -> u8> = helpers_ok
                .then(|| unsafe { std::mem::transmute(base + IS_SCOPE_ACTIVE) });
            for &(idx, id, rect, scope) in &focusables {
                if let Some(check) = is_scope_active {
                    if unsafe { check(scope, scope) } == 0 {
                        continue;
                    }
                }
                let trail = unsafe { scope_trail(scope) };
                if !trail.contains(&id) {
                    continue;
                }
                let is_leaf = trail.last() == Some(&id);
                let depth = shown[idx].depth;
                let replace = match best {
                    None => true,
                    Some((_, _, _, prev_leaf, prev_depth)) => {
                        (is_leaf && !prev_leaf) || (is_leaf == prev_leaf && depth > prev_depth)
                    }
                };
                if replace {
                    best = Some((idx, rect, scope, is_leaf, depth));
                }
            }
        }
        let (horizontal, focused_name, parent_name, rect_i) =
            if let Some((f_idx, f_rect, f_scope, _, _)) = best {
                let peers: Vec<(usize, WidgetRect)> = focusables
                    .iter()
                    .filter(|&&(idx, _, _, _)| {
                        idx != f_idx
                            && !is_ancestor(&shown, f_idx, idx)
                            && !is_ancestor(&shown, idx, f_idx)
                    })
                    .map(|&(_, _, rect, scope)| (scope, rect))
                    .collect();
                let horiz = classify_phone_focus_layout(f_rect, f_scope, &peers);
                let f_name = shown[f_idx].name();
                let p_name = (f_idx != 0).then(|| shown[shown[f_idx].parent].name());
                let r = f_rect.0.map(|v| v.round() as i32);
                (horiz, Some(f_name), p_name, Some(r))
            } else {
                (None, None, None, None)
            };
        let encoded = match horizontal {
            Some(false) => 1,
            Some(true) => 2,
            None => 0,
        };
        if best.is_some() {
            PHONE_FOCUS_LAYOUT.store(encoded, Ordering::Release);
            PHONE_FOCUS_ROOT.store(root_hash, Ordering::Release);
            PHONE_FOCUS_AT_US.store(now_us(), Ordering::Release);
            log_phone_focus_state(
                root_hash,
                focused_name,
                parent_name,
                rect_i,
                horizontal,
                focusables.len(),
            );
        } else {
            if PHONE_FOCUS_ROOT.load(Ordering::Acquire) == root_hash {
                PHONE_FOCUS_LAYOUT.store(0, Ordering::Release);
                PHONE_FOCUS_AT_US.store(now_us(), Ordering::Release);
            }
            if root_hash != HUD_CELLPHONE_VIEW {
                log_phone_focus_state(
                    root_hash,
                    focused_name,
                    parent_name,
                    rect_i,
                    horizontal,
                    focusables.len(),
                );
            }
        }
    });
}

unsafe fn install_phone_tree_hook(base: usize) {
    if bytes(base, TREE_UPDATE, TREE_UPDATE_PROLOGUE.len()) != TREE_UPDATE_PROLOGUE
        || bytes(base, AS_PARENT, AS_PARENT_PROLOGUE.len()) != AS_PARENT_PROLOGUE
        || bytes(base, CAN_FOCUS, CAN_FOCUS_PROLOGUE.len()) != CAN_FOCUS_PROLOGUE
    {
        return;
    }
    let scope_helpers_ok =
        bytes(base, GET_ACTIVE_FOCUSED, GET_ACTIVE_FOCUSED_PROLOGUE.len()) == GET_ACTIVE_FOCUSED_PROLOGUE
            && bytes(base, IS_SCOPE_ACTIVE, IS_SCOPE_ACTIVE_PROLOGUE.len()) == IS_SCOPE_ACTIVE_PROLOGUE
            && bytes(base, GET_WIDGET_RECT, GET_WIDGET_RECT_PROLOGUE.len()) == GET_WIDGET_RECT_PROLOGUE;
    PHONE_SCOPE_HELPERS_OK.store(scope_helpers_ok, Ordering::Release);
    match unsafe { callhook::hook_entry(base + TREE_UPDATE, &TREE_UPDATE_PROLOGUE, phone_tree_updated) } {
        Ok(()) => tracing::info!(
            at = format_args!("{:#x}", PREFERRED + TREE_UPDATE),
            scope_helpers = scope_helpers_ok,
            "phone: widget tree focus hook installed"
        ),
        Err(e) => tracing::warn!(error = %e, "phone: widget tree focus hook not installed"),
    }
}

pub fn is_radial_wheel_active() -> bool {
    query_ui_state().radial_wheel
}

/// Keeps the D-pad Down vitals/objective HUD revealed when `always_show_vitals` is enabled.
/// Runs on the title's HUD update thread at entry to `HudReveal::Update(this = rcx)`.
unsafe extern "C" fn hud_reveal_entered(regs: *mut Regs) {
    let on = mouse::always_show_vitals();
    let was_on = HUD_REVEAL_WAS_ON.swap(on, Ordering::Relaxed);
    if !on && !was_on {
        HUD_REVEAL_WAS_GAMEPLAY.store(false, Ordering::Relaxed);
        return;
    }
    let base = TITLE_BASE.load(Ordering::Acquire);
    let this = unsafe { (*regs).rcx };
    if base == 0 || !ptr_ok(this) {
        return;
    }
    let _ = std::panic::catch_unwind(|| {
        // SAFETY: `base` is the verified build image and `this` is the live `HudReveal*`
        // passed to `0x140387d20`. Offsets `+0x08` (start ms), `+0x10` (state), `+0x14` (cam mode)
        // and `HUD_TIME_MS` match `0x140387d20` / `0x140388023`.
        unsafe {
            let state = ((this + 0x10) as *const u32).read_unaligned();
            if !on {
                // User just toggled vitals OFF: fade out immediately instead of waiting for timeout.
                HUD_REVEAL_WAS_GAMEPLAY.store(false, Ordering::Relaxed);
                if (state == 1 || state == 2) && HUD_REVEAL_SET_STATE_OK.load(Ordering::Acquire) {
                    type SetStateFn = unsafe extern "C" fn(u64, u32);
                    let set_state: SetStateFn = std::mem::transmute(base + HUD_REVEAL_SET_STATE);
                    set_state(this, 3);
                }
                return;
            }
            let now_ms = ((base + HUD_TIME_MS) as *const u32).read_unaligned();
            if now_ms == 0 {
                return;
            }
            let timer = ((this + 0x08) as *const u32).read_unaligned();
            let cam_mode = ((this + 0x14) as *const u32).read_unaligned();
            let in_gameplay = cam_mode >= 1
                && ((base + USER_PAUSE) as *const u8).read_unaligned() == 0
                && ((base + MENU_PAUSE) as *const u8).read_unaligned() == 0
                && ((base + SYS_PAUSE) as *const u8).read_unaligned() == 0
                && ((base + UI_FRONTEND_ACTIVE) as *const u8).read_unaligned() == 0;
            if (state == 1 || state == 2) && timer != 0 {
                // Keep the reveal timer fresh so the fade-out check at `0x140388023` never expires.
                ((this + 0x08) as *mut u32).write_unaligned(now_ms);
                HUD_REVEAL_WAS_GAMEPLAY.store(in_gameplay, Ordering::Relaxed);
                HUD_REVEAL_LAST_GEN.store(mouse::always_show_vitals_gen(), Ordering::Relaxed);
                return;
            }
            let was_gameplay = HUD_REVEAL_WAS_GAMEPLAY.swap(in_gameplay, Ordering::Relaxed);
            let cur_gen = mouse::always_show_vitals_gen();
            let prev_gen = HUD_REVEAL_LAST_GEN.load(Ordering::Relaxed);
            if state == 0
                && timer == 0
                && in_gameplay
                && HUD_REVEAL_SET_STATE_OK.load(Ordering::Acquire)
                && (!was_gameplay || cur_gen != prev_gen)
            {
                HUD_REVEAL_LAST_GEN.store(cur_gen, Ordering::Relaxed);
                type SetStateFn = unsafe extern "C" fn(u64, u32);
                let set_state: SetStateFn = std::mem::transmute(base + HUD_REVEAL_SET_STATE);
                set_state(this, 1);
            }
        }
    });
}

unsafe fn install_hud_reveal_hook(base: usize) {
    if bytes(base, HUD_REVEAL_UPDATE, HUD_REVEAL_UPDATE_PROLOGUE.len()) != HUD_REVEAL_UPDATE_PROLOGUE {
        return;
    }
    let set_state_ok = bytes(base, HUD_REVEAL_SET_STATE, HUD_REVEAL_SET_STATE_PROLOGUE.len())
        == HUD_REVEAL_SET_STATE_PROLOGUE;
    HUD_REVEAL_SET_STATE_OK.store(set_state_ok, Ordering::Release);
    // SAFETY: caller ensures no title threads are running yet; prologue verified above.
    match unsafe { callhook::hook_entry(base + HUD_REVEAL_UPDATE, &HUD_REVEAL_UPDATE_PROLOGUE, hud_reveal_entered) } {
        Ok(()) => tracing::info!(
            at = format_args!("{:#x}", PREFERRED + HUD_REVEAL_UPDATE),
            auto_reveal = set_state_ok,
            "hud: always-show-vitals hook installed"
        ),
        Err(e) => tracing::warn!(error = %e, "hud: always-show-vitals hook not installed"),
    }
}

/// Places the look hook when `LARP_MOUSE_CAMERA=direct` and the image is
/// the supported build (its hook's prologue matches).
///
/// # Safety
/// `base` is the mapped title image and no title thread runs yet.
pub unsafe fn install(blake3_hex: &str, base: usize) {
    if !blake3_hex.to_ascii_lowercase().starts_with(crate::vehicle::KNOWN_BUILD) {
        if *WANTED {
            tracing::warn!(
                "mouse camera: not for this build: the mouse stays on the right stick"
            );
        }
        return;
    }
    let found = bytes(base, LOOK_PULL, LOOK_PULL_PROLOGUE.len());
    if found == LOOK_PULL_PROLOGUE {
        TITLE_BASE.store(base, Ordering::Release);
        // SAFETY: no title threads running yet; prologue checked inside.
        unsafe {
            install_hud_reveal_hook(base);
            install_phone_tree_hook(base);
        }
    }
    if !*WANTED {
        return;
    }
    if found != LOOK_PULL_PROLOGUE {
        tracing::warn!(
            ?found,
            "mouse camera: the title's look function differs (another build?): the mouse stays on the right stick"
        );
        return;
    }
    let stub = match callhook::after_stub(look_returned) {
        Ok(stub) => stub,
        Err(e) => {
            tracing::warn!(error = %e, "mouse camera: no direct camera (after_stub failed)");
            return;
        }
    };
    AFTER.store(stub, Ordering::Relaxed);
    BASE.store(base, Ordering::Release);
    // SAFETY: the caller's promise; `hook_entry` checks the 8-byte prologue again.
    match unsafe { callhook::hook_entry(base + LOOK_PULL, &LOOK_PULL_PROLOGUE, look_entered) } {
        Ok(()) => tracing::info!(
            at = format_args!("{:#x}", PREFERRED + LOOK_PULL),
            radians_per_count = *CAMERA_SENS,
            "mouse camera: direct 1:1 camera hook installed (LARP_MOUSE_CAMERA=direct)"
        ),
        Err(e) => {
            BASE.store(0, Ordering::Release);
            tracing::warn!(error = %e, "mouse camera: hook not placed; the mouse stays on the right stick");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        AtomicPair, BLEND_US, WidgetRect, classify_focus_horizontal, classify_phone_focus_layout,
        share_latched,
    };

    #[test]
    fn atomic_pair_accumulates_and_drains_signed_deltas_without_carry_leak() {
        let pair = AtomicPair::new();
        assert_eq!(pair.take(), (0, 0));
        pair.add(-12, 7);
        pair.add(5, -20);
        assert_eq!(pair.take(), (-7, -13));
        assert_eq!(pair.take(), (0, 0));
        pair.add(i32::MAX, -1);
        pair.add(1, 0);
        assert_eq!(pair.take(), (i32::MIN, -1), "wraps per axis, never into the other");
        pair.add(3, 3);
        pair.clear();
        assert_eq!(pair.take(), (0, 0));
    }

    #[test]
    fn a_second_camera_shares_within_the_blend_window_or_the_same_engine_tick() {
        assert!(!share_latched(0, 2, 0, 10, 0, 0), "nothing latched yet");
        assert!(!share_latched(1, 1, 0, 10, 5, 5), "the same camera takes new motion");
        assert!(share_latched(1, 2, 1_000, 1_000 + BLEND_US - 1, 0, 0));
        assert!(!share_latched(1, 2, 1_000, 1_000 + BLEND_US, 0, 0));
        assert!(share_latched(1, 2, 0, 30_000, 77, 77), "same engine tick at a low frame rate");
        assert!(!share_latched(1, 2, 0, 60_000, 77, 77), "too far apart even in one tick");
        assert!(!share_latched(1, 2, 0, 30_000, 77, 78));
    }

    #[test]
    fn phone_focus_layout_distinguishes_reminders_above_horizontal_app_dock() {
        let reminder = WidgetRect([3000.0, 1100.0, 520.0, 160.0]);
        let app_0 = WidgetRect([3000.0, 1600.0, 110.0, 110.0]);
        let app_1 = WidgetRect([3140.0, 1600.0, 110.0, 110.0]);
        let app_2 = WidgetRect([3280.0, 1600.0, 110.0, 110.0]);

        assert_eq!(
            classify_focus_horizontal(reminder, &[app_0, app_1, app_2]),
            Some(false)
        );
        assert_eq!(
            classify_focus_horizontal(app_0, &[reminder, app_1, app_2]),
            Some(true)
        );
        assert_eq!(
            classify_focus_horizontal(app_1, &[reminder, app_0, app_2]),
            Some(true)
        );

        let reminder_2 = WidgetRect([3000.0, 1300.0, 520.0, 140.0]);
        assert_eq!(
            classify_focus_horizontal(reminder, &[reminder_2, app_0, app_1]),
            Some(false)
        );

        let outer_wrapper = WidgetRect([2980.0, 1080.0, 560.0, 200.0]);
        assert_eq!(
            classify_focus_horizontal(reminder, &[outer_wrapper, app_0, app_1]),
            Some(false)
        );
        assert_eq!(classify_focus_horizontal(reminder, &[]), None);
    }

    #[test]
    fn phone_focus_layout_prefers_same_scope_and_falls_back_for_single_item_scope() {
        let reminders_scope = 0x1000usize;
        let dock_scope = 0x2000usize;
        let reminder_0 = WidgetRect([3000.0, 1100.0, 520.0, 160.0]);
        let reminder_1 = WidgetRect([3000.0, 1280.0, 520.0, 160.0]);
        let app_0 = WidgetRect([3000.0, 1600.0, 110.0, 110.0]);
        let app_1 = WidgetRect([3140.0, 1600.0, 110.0, 110.0]);
        let app_2 = WidgetRect([3280.0, 1600.0, 110.0, 110.0]);

        assert_eq!(
            classify_phone_focus_layout(
                app_0,
                dock_scope,
                &[(reminders_scope, reminder_0), (dock_scope, app_1), (dock_scope, app_2)]
            ),
            Some(true)
        );
        assert_eq!(
            classify_phone_focus_layout(
                reminder_0,
                reminders_scope,
                &[(reminders_scope, reminder_1), (dock_scope, app_0), (dock_scope, app_1)]
            ),
            Some(false)
        );
        assert_eq!(
            classify_phone_focus_layout(
                reminder_0,
                reminders_scope,
                &[(dock_scope, app_0), (dock_scope, app_1)]
            ),
            Some(false)
        );
    }
}
