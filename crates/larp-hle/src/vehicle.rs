//! Two opt-in vehicle controls for mouse and keyboard, supported build only
//! (RVAs from the preferred base `0x140000000`; the image's BLAKE3 hash is
//! checked, and the bytes of the one call hooked). Both are off by default:
//! the title then behaves as before.
//!
//! - Keyboard driving (`controls.ini` `keyboard_driving = 1`, or
//!   `LARP_KEYBOARD_DRIVING=1`): in the driver's seat of a car, boat or bike
//!   (not an aircraft), the move up / down keys (W / S) are the right / left
//!   triggers (gas / brake), Shift / Ctrl lean (left stick up / down), and
//!   the mouse's left / right buttons are the right / left shoulders.
//!   `gameinput::mouse` applies it; [`seat`] tells it where the player sits.
//! - Pilot-seat flight keys (`flight_*` / `flight_gear` in `controls.ini`,
//!   bound by the Classic PC controls profile, unbound by default): in the
//!   pilot's seat of a plane or helicopter the keys send the title's aircraft
//!   pad inputs (WASD / numpad pitch and roll, Q / E / numpad yaw, ...);
//!   [`seat`]'s `AircraftPilot` turns them on.
//! - No vehicle camera auto-center (`controls.ini` `vehicle_auto_center = 0`,
//!   or `LARP_VEHICLE_AUTO_CENTER=0`): the call to the follow camera's
//!   auto-center update is hooked; while the player is in a vehicle the
//!   camera is held where the player left it, its springs at rest.
//!
//! Seat detection for vehicle/aircraft controls: the seat read from the
//! title's entity / component state, and the auto-center bypass.

use std::cell::RefCell;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::time::Instant;

use larp_loader::callhook::{self, Regs};

use crate::modules::gameinput::mouse::{self, AutoCenterMode};

/// The first 16 hex digits of the supported build's BLAKE3 hash.
pub(crate) const KNOWN_BUILD: &str = "b99f876b74d4a77f";

const UI_FRONTEND_ACTIVE: usize = 0x0984_8c01;
const USER_PAUSE: usize = 0x0abb_e2e0;
const MENU_PAUSE: usize = 0x0abb_e2e1;
const SYS_PAUSE: usize = 0x0744_6278;
const LOCAL_PLAYER: usize = 0x0ab5_6e38;

/// The follow camera's call to its auto-center update
/// (`0x1407c5ee1: call 0x140b69900`).
const AUTO_CENTER_CALL_SITE: usize = 0x007c_5ee1;
const AUTO_CENTER_UPDATE: usize = 0x00b6_9900;
/// `camInterface` camera director globals (`0x145715680`, `0x144e747b0`, `0x1450ea1c0`):
/// - `CAM_GAMEPLAY_DIRECTOR` (`0x099f_ece8`): `camGameplayDirector` (`0x3e9ed27f`)
/// - `CAM_CINEMATIC_DIRECTOR` (`0x098c_1470`): `camCinematicDirector` (`0xd9b9a56e`)
/// - `CAM_CINEMATIC_ALT_DIRECTOR` (`0x098c_1478`): secondary cinematic director (`0xfe7349f3`)
/// - `CAM_DOMINANT_DIRECTOR` (`0x098c_14e8`): `camInterface::ms_DominantRenderedDirector`
const CAM_GAMEPLAY_DIRECTOR: usize = 0x099f_ece8;
const CAM_CINEMATIC_DIRECTOR: usize = 0x098c_1470;
const CAM_CINEMATIC_ALT_DIRECTOR: usize = 0x098c_1478;
const CAM_DOMINANT_DIRECTOR: usize = 0x098c_14e8;
/// `camBaseDirector::m_RenderState` (`0=rendering, 1=in, 2=out, 3=not rendering`; `0x1401a1f1c`, `0x1420096c3`).
const CAM_DIR_RENDER_STATE_OFF: u64 = 0x258;
const CAM_DIR_PAUSED_OFF: u64 = 0x25e;
/// In `auto` mode, hold the vehicle camera free for 1.5 s after mouse motion,
/// then let the title smoothly auto-center behind the vehicle.
#[cfg(test)]
const AUTO_CENTER_IDLE_DELAY_US: u64 = 1_500_000;

const ENTITY_TYPE_VEHICLE: u8 = 2;
const ENTITY_TYPE_PED: u8 = 3;
const INVALID_HANDLE_IDX: u32 = 0x0001_ffff;
/// The vehicle's model info (`[veh + 0x20]`): `(u8 [+0x99] & 7) == 5` is a
/// vehicle's; `u32 [+0x1dc]` its type (1 plane, 5 helicopter, 6 blimp).
const MODEL_TYPE_MASK: u8 = 0x07;
const MODEL_TYPE_VEHICLE: u8 = 5;
const VEH_MODEL_NAME_HASH_OFF: u64 = 0x118;
const VEH_MODEL_TYPE_OFF: u64 = 0x1dc;
const VEH_TYPE_AIRCRAFT_MASK: u32 = 0x62;
const VEH_HASH_WHEELCHAIR: u32 = 0xb9c8_d333;
/// The peds' component table: stride (u32), map (*u16), pools.
const PED_COMP_STRIDE: usize = 0x0abb_eecc;
const PED_COMP_MAP: usize = 0x0abb_eed8;
const PED_COMP_POOLS: usize = 0x0abb_eee8;
const PED_COMP_VEH_ALT: usize = 0x46;
const PED_COMP_VEHICLE: usize = 0x47;
const PED_COMP_WEAPON: usize = 0x4b;
const PED_WEAPON_HASH_OFF: u64 = 0x1714;
const PED_SELECTED_WEAPON_OFF: u64 = 0x191c;
const WEAPON_UNARMED_HASH: u32 = 0xa271_9263;
const PED_IN_VEHICLE_BIT: u32 = 0x20;
/// The ped pool, and the entity pools' ped entry.
const PED_POOL: usize = 0x0abb_6918;
const ENTITY_POOL_PED: usize = 0x0abb_e7d8;
/// The per-entity-type component registry; `+0x77` the seat component's slot.
const GLOBAL_COMP_REGISTRY: usize = 0x0abb_f3b0;
const GLOBAL_COMP_REG_STRIDE: usize = 0x238;
const VEH_SEAT_COMP_SLOT_OFF: usize = 0x77;

/// The object that owns the title's settings, by a pointer to its holder; the
/// control settings in them, and the scheme there: 0 Default, 1 Classic,
/// 2 Left-Handed.
const SETTINGS_HOLDER: usize = 0x0aad_3ce0;
const SETTINGS_HOLDER_VTABLE: usize = 0x0619_5790;
const SETTINGS_CONTROLS_OFF: u64 = 0x4d0;
const CONTROL_SETTINGS_VTABLE: usize = 0x0655_b990;
const CONTROL_SCHEME_OFF: u64 = 0x20;

const PLAYER_CONTROL: usize = 0x0ab7_78d0;
const FRONTEND_CONTROL: usize = 0x0ab7_b190;
const CONTROL_LOCK_OFF: usize = 0x268;
const CONTROL_SCHEME_FIELD_OFF: usize = 0x28c;
const CONTROL_INIT_SELF_OFF: usize = 0x3890;
const CONTROL_LOCK_TAKE: usize = 0x0000_4b40;
const CONTROL_LOCK_TAKE_PROLOGUE: [u8; 4] = [0x41, 0x57, 0x41, 0x56];
const CONTROL_LOCK_RELEASE: usize = 0x04d9_dab0;
const CONTROL_LOCK_RELEASE_PROLOGUE: [u8; 4] = [0x48, 0x8b, 0x01, 0xff];
const CONTROL_REBUILD_LOCKED: usize = 0x0223_1cb0;
const CONTROL_REBUILD_LOCKED_PROLOGUE: [u8; 6] = [0x56, 0x57, 0x55, 0x53, 0x48, 0x81];
const HUD_PROMPT_DISPLAY: usize = 0x078a_eee0;
const UI_PROMPT_MGR: usize = 0x09e2_5800;
const INTERACTION_MGR: usize = 0x0a9b_3e18;
const HUD_PROMPT_DISPLAY_GET: usize = 0x006f_aeb0;
const HUD_PROMPT_DISPLAY_GET_PROLOGUE: [u8; 8] = [0x48, 0x8b, 0x05, 0x29, 0x40, 0x1b, 0x07, 0xc3];
const UI_PROMPT_MGR_UPDATE: usize = 0x006f_ab50;
const UI_PROMPT_MGR_UPDATE_PROLOGUE: [u8; 8] = [0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x38];
const INTERACTION_IS_DISPLAYED: usize = 0x0062_9100;
const INTERACTION_IS_DISPLAYED_PROLOGUE: [u8; 8] = [0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54];
const HUD_PROMPT_SLOT_STRIDE: u64 = 0x2f8;
const INPUT_PICKUP_HEX: &str = "0xe6360a8e";
const INPUT_SWAP_WEAPON_HEX: &str = "0x412417a4";
const INPUT_OPEN_WHEEL_HEX: &str = "0xac4bd4f1";
const GXT_LOADOUT: u32 = 0x4aa4_1c5d;
const INTERACTION_LOADOUT: u32 = 0xe729_8c29;
const CONTROL_INPUT_COUNT_OFF: usize = 0x304;
const CONTROL_INPUT_ARR_OFF: usize = 0x308;
const CONTROL_INPUT_STRIDE: usize = 0x160;
const CONTROL_INPUT_HASH_OFF: u64 = 0x128;
const CONTROL_INPUT_FLAGS_OFF: u64 = 0x158;
const CONTROL_INPUT_ENABLED_BIT: u8 = 0x02;
const CONTROL_INPUT_MAX: usize = 2048;
const INPUT_MINIGAME_ACTION: u32 = 0xaabd_b7de;
const INPUT_MINIGAME_QUIT: u32 = 0xe909_4ba0;
const INPUT_MINIGAME_MOVE_LR: u32 = 0xb291_5fe0;
const INPUT_MINIGAME_MOVE_UD: u32 = 0x597c_337f;
const INPUT_MOVE_LR: u32 = 0x4d8f_b4c1;
const INPUT_MOVE_UD: u32 = 0xfda8_3190;

/// The image, once it is known to be the supported build and a feature is on (0: off).
static BASE: AtomicUsize = AtomicUsize::new(0);
static AC_AFTER: AtomicUsize = AtomicUsize::new(0);
static AC_HOOKED: AtomicBool = AtomicBool::new(false);
static KEYBOARD_DRIVING: AtomicBool = AtomicBool::new(false);
static AUTO_CENTER_MODE: AtomicU8 = AtomicU8::new(AutoCenterMode::Auto as u8);
static LAST_MOUSE_MOVE_US: AtomicU64 = AtomicU64::new(0);
static START: LazyLock<Instant> = LazyLock::new(Instant::now);
static CONTROL_REBUILD_READY: AtomicBool = AtomicBool::new(false);
static PROMPT_CONTEXT_READY: AtomicBool = AtomicBool::new(false);
static LOADOUT_PROMPT_ACTIVE: AtomicBool = AtomicBool::new(false);
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct PromptContextSnapshot {
    pub(crate) loadout: bool,
    pub(crate) hud_slots: Vec<(String, String, String)>,
    pub(crate) ui_prompts: Vec<(String, u32)>,
    pub(crate) interactions: Vec<u32>,
}

static LAST_PROMPT_SNAP: std::sync::Mutex<(u64, PromptContextSnapshot)> =
    std::sync::Mutex::new((
        0,
        PromptContextSnapshot {
            loadout: false,
            hud_slots: Vec::new(),
            ui_prompts: Vec::new(),
            interactions: Vec::new(),
        },
    ));
static LAST_CAMERA_DIAG: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

pub(crate) fn prompt_context_gen() -> u64 {
    LAST_PROMPT_SNAP.lock().unwrap_or_else(|e| e.into_inner()).0
}

pub(crate) fn latest_prompt_context_with_gen() -> (u64, PromptContextSnapshot) {
    LAST_PROMPT_SNAP.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub(crate) fn latest_camera_diag() -> String {
    LAST_CAMERA_DIAG.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

static MNK_INPUT_ACTIVE: AtomicBool = AtomicBool::new(false);
static MNK_WANTS_CLASSIC: AtomicBool = AtomicBool::new(true);
const ENGINE_SCHEME_UNFORCED: u32 = u32::MAX;
static ENGINE_FORCED_SCHEME: AtomicU32 = AtomicU32::new(ENGINE_SCHEME_UNFORCED);

fn now_us() -> u64 {
    START.elapsed().as_micros() as u64 + 1
}

/// Records live mouse motion for `vehicle_auto_center = auto` (1.5 s hold).
pub fn note_mouse_motion() {
    if AC_HOOKED.load(Ordering::Relaxed)
        && AUTO_CENTER_MODE.load(Ordering::Relaxed) == AutoCenterMode::Auto as u8
    {
        LAST_MOUSE_MOVE_US.store(now_us(), Ordering::Relaxed);
    }
}

/// Whether the vehicle camera auto-center call hook is installed (`F8` cycling available).
pub fn auto_center_hook_active() -> bool {
    AC_HOOKED.load(Ordering::Relaxed)
}

fn should_bypass_auto_center_at(mode: AutoCenterMode, last_move_us: u64, now: u64, delay_us: u64) -> bool {
    match mode {
        AutoCenterMode::Off => true,
        AutoCenterMode::On => false,
        AutoCenterMode::Auto => {
            last_move_us != 0 && now.saturating_sub(last_move_us) < delay_us
        }
    }
}

fn should_bypass_auto_center() -> bool {
    let mode = AutoCenterMode::from_u8(AUTO_CENTER_MODE.load(Ordering::Relaxed));
    should_bypass_auto_center_at(
        mode,
        LAST_MOUSE_MOVE_US.load(Ordering::Relaxed),
        now_us(),
        mouse::vehicle_auto_center_delay_us(),
    )
}

/// Updates the live vehicle camera auto-center mode (used by `F1/F10 -> Controls`).
pub fn set_auto_center_mode(mode: AutoCenterMode) {
    AUTO_CENTER_MODE.store(mode as u8, Ordering::Release);
}

/// Cycles vehicle camera auto-center mode live (`F8`: `auto -> off -> on -> auto`).
pub fn cycle_auto_center() -> AutoCenterMode {
    let mut cur = AUTO_CENTER_MODE.load(Ordering::Acquire);
    let next = loop {
        let next_mode = match AutoCenterMode::from_u8(cur) {
            AutoCenterMode::Auto => AutoCenterMode::Off,
            AutoCenterMode::Off => AutoCenterMode::On,
            AutoCenterMode::On => AutoCenterMode::Auto,
        };
        match AUTO_CENTER_MODE.compare_exchange_weak(
            cur,
            next_mode as u8,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => break next_mode,
            Err(observed) => cur = observed,
        }
    };
    tracing::info!(
        mode = next.as_str(),
        "vehicle controls: camera auto-center cycled (F8)"
    );
    next
}

thread_local! {
    /// Auto-center updates under way on this thread, bypassed:
    /// `(real_ret, auto_center, heading, pitch)`.
    static AC_CALLS: RefCell<Vec<(u64, u64, f32, f32)>> = const { RefCell::new(Vec::new()) };
}

/// Where the local player sits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Seat {
    #[default]
    None,
    Driver,
    AircraftPilot,
    Passenger,
}

pub(crate) fn ptr_ok(at: u64) -> bool {
    at >= 0x1_0000 && (at >> 47) == 0 && (at & 3) == 0
}

fn ptr_ok_unaligned(at: u64) -> bool {
    at >= 0x1_0000 && (at >> 47) == 0
}

fn ptr_ok_u16(at: u64) -> bool {
    at >= 0x1_0000 && (at >> 47) == 0 && (at & 1) == 0
}

pub fn keyboard_driving() -> bool {
    KEYBOARD_DRIVING.load(Ordering::Relaxed)
}

pub fn set_keyboard_driving(on: bool) {
    if BASE.load(Ordering::Acquire) != 0 {
        KEYBOARD_DRIVING.store(on, Ordering::Relaxed);
    }
}

pub fn known_build_loaded() -> bool {
    known_base() != 0
}

pub(crate) fn known_base() -> usize {
    BASE.load(Ordering::Acquire)
}

fn should_hook_auto_center(mode: AutoCenterMode, mousehook_active: bool) -> bool {
    mode != AutoCenterMode::On || mousehook_active
}

/// Turns on what `controls.ini` / the environment ask for, if the image is
/// the supported build (`blake3_hex`).
///
/// # Safety
/// `base` is the mapped title image and no title thread runs yet.
pub unsafe fn install(blake3_hex: &str, base: usize) {
    let known = blake3_hex.to_ascii_lowercase().starts_with(KNOWN_BUILD);
    if known {
        BASE.store(base, Ordering::Release);
    }
    let driving = mouse::keyboard_driving_wanted();
    let ac_mode = mouse::vehicle_auto_center_mode();
    let hook_auto_center = should_hook_auto_center(ac_mode, crate::mousehook::active());
    if !blake3_hex.to_ascii_lowercase().starts_with(KNOWN_BUILD) {
        if driving || hook_auto_center || mouse::weapon_read_wanted() || mouse::seat_wanted() {
            tracing::warn!(
                "vehicle controls: not for this build, keyboard driving and the auto-center switch stay off"
            );
        }
        return;
    }
    BASE.store(base, Ordering::Release);
    if mouse::controls_mode() != mouse::ControlsMode::Pad {
        unsafe { crate::weapon_equip::install(base) };
        unsafe { crate::minigames::install(base) };
        let control_ready = unsafe {
            let take = std::slice::from_raw_parts(
                (base + CONTROL_LOCK_TAKE) as *const u8,
                CONTROL_LOCK_TAKE_PROLOGUE.len(),
            );
            let release = std::slice::from_raw_parts(
                (base + CONTROL_LOCK_RELEASE) as *const u8,
                CONTROL_LOCK_RELEASE_PROLOGUE.len(),
            );
            let rebuild = std::slice::from_raw_parts(
                (base + CONTROL_REBUILD_LOCKED) as *const u8,
                CONTROL_REBUILD_LOCKED_PROLOGUE.len(),
            );
            take == CONTROL_LOCK_TAKE_PROLOGUE
                && release == CONTROL_LOCK_RELEASE_PROLOGUE
                && rebuild == CONTROL_REBUILD_LOCKED_PROLOGUE
        };
        CONTROL_REBUILD_READY.store(control_ready, Ordering::Release);
        if control_ready {
            tracing::info!("controls: engine Classic scheme override ready for MnK");
        } else {
            tracing::warn!("controls: CControl rebuild prologue mismatch; falling back to MnK-side scheme translation");
        }
        let prompt_ready = unsafe {
            let take = std::slice::from_raw_parts(
                (base + CONTROL_LOCK_TAKE) as *const u8,
                CONTROL_LOCK_TAKE_PROLOGUE.len(),
            );
            let release = std::slice::from_raw_parts(
                (base + CONTROL_LOCK_RELEASE) as *const u8,
                CONTROL_LOCK_RELEASE_PROLOGUE.len(),
            );
            let hud_get = std::slice::from_raw_parts(
                (base + HUD_PROMPT_DISPLAY_GET) as *const u8,
                HUD_PROMPT_DISPLAY_GET_PROLOGUE.len(),
            );
            let pmgr_upd = std::slice::from_raw_parts(
                (base + UI_PROMPT_MGR_UPDATE) as *const u8,
                UI_PROMPT_MGR_UPDATE_PROLOGUE.len(),
            );
            let inter_disp = std::slice::from_raw_parts(
                (base + INTERACTION_IS_DISPLAYED) as *const u8,
                INTERACTION_IS_DISPLAYED_PROLOGUE.len(),
            );
            take == CONTROL_LOCK_TAKE_PROLOGUE
                && release == CONTROL_LOCK_RELEASE_PROLOGUE
                && hud_get == HUD_PROMPT_DISPLAY_GET_PROLOGUE
                && pmgr_upd == UI_PROMPT_MGR_UPDATE_PROLOGUE
                && inter_disp == INTERACTION_IS_DISPLAYED_PROLOGUE
        };
        PROMPT_CONTEXT_READY.store(prompt_ready, Ordering::Release);
        if prompt_ready {
            tracing::info!("prompts: live HUD/interaction prompt context reader ready");
        } else {
            tracing::warn!("prompts: HUD/interaction prologue mismatch; loadout prompt detection disabled");
        }
    }
    AUTO_CENTER_MODE.store(ac_mode as u8, Ordering::Release);
    if driving {
        KEYBOARD_DRIVING.store(true, Ordering::Relaxed);
        tracing::info!(
            "vehicle controls: keyboard driving on (W / S are gas / brake at the wheel)"
        );
    }
    if hook_auto_center {
        // SAFETY: the caller's promise.
        unsafe { install_auto_center(base, ac_mode) };
    }
}

/// # Safety
/// As [`install`].
unsafe fn install_auto_center(base: usize, mode: AutoCenterMode) {
    let stub = match callhook::after_stub(ac_returned) {
        Ok(stub) => stub,
        Err(e) => {
            tracing::warn!(error = %e, "vehicle controls: auto-center not hooked (after_stub failed)");
            return;
        }
    };
    AC_AFTER.store(stub, Ordering::Relaxed);
    // SAFETY: the caller's promise; `redirect_call` checks the 5 bytes are
    // that call before it writes anything.
    match unsafe {
        callhook::redirect_call(
            base + AUTO_CENTER_CALL_SITE,
            base + AUTO_CENTER_UPDATE,
            ac_entered,
        )
    } {
        Ok(()) => {
            AC_HOOKED.store(true, Ordering::Release);
            tracing::info!(
                mode = mode.as_str(),
                "vehicle controls: camera auto-center hook installed (F8 cycles auto/off/on)"
            );
        }
        Err(e) => {
            tracing::warn!(error = %e, "vehicle controls: auto-center call not hooked, the title's auto-center stays")
        }
    }
}

/// Before the auto-center update `(rcx = auto_center, dl = flag)`: when it is
/// to be bypassed, the heading / pitch it follows now are kept and its
/// return taken, so [`ac_returned`] can put them back.
unsafe extern "C" fn ac_entered(regs: *mut Regs) {
    // SAFETY: `callhook`'s saved volatile registers and stack return slot.
    let regs = unsafe { &mut *regs };
    let Ok(Some((h, p))) = std::panic::catch_unwind(|| auto_center_state(regs.rcx, regs.rdx))
    else {
        return;
    };
    AC_CALLS.with(|c| c.borrow_mut().push((regs.ret, regs.rcx, h, p)));
    regs.ret = AC_AFTER.load(Ordering::Relaxed) as u64;
}

unsafe extern "C" fn ac_returned(_rax: u64, slot: *mut u64) {
    let Some((ret, ac, h, p)) = AC_CALLS.with(|c| c.borrow_mut().pop()) else {
        crate::hook_return_lost("the vehicle camera auto-center hook (vehicle)");
    };
    // SAFETY: the after stub's return-address slot on the stack.
    unsafe { *slot = ret };
    let _ = std::panic::catch_unwind(|| {
        // SAFETY: `ac` was checked in `auto_center_state` for this call.
        unsafe { hold(ac, h, p) };
    });
}

/// The heading / pitch the auto-center at `ac` follows, when its update is
/// to be bypassed (flag 0, the player in a vehicle).
fn auto_center_state(ac: u64, flag: u64) -> Option<(f32, f32)> {
    if !should_bypass_auto_center() || (flag & 0xff) != 0 || !ptr_ok(ac) || seat() == Seat::None {
        return None;
    }
    // SAFETY: `ac + 0xd8` / `ac + 0xe0` hold pointers to the current heading
    // and pitch (the auto-center's layout in the supported build), each checked.
    let (h, p) = unsafe {
        let h_ptr = ((ac + 0xd8) as *const u64).read_unaligned();
        let p_ptr = ((ac + 0xe0) as *const u64).read_unaligned();
        if !ptr_ok(h_ptr) || !ptr_ok(p_ptr) {
            return None;
        }
        (
            (h_ptr as *const f32).read_unaligned(),
            (p_ptr as *const f32).read_unaligned(),
        )
    };
    (h.is_finite() && p.is_finite()).then_some((h, p))
}

/// A damped spring (0x1c bytes) at rest at `val`.
///
/// # Safety
/// `spring` is one.
unsafe fn reset_spring(spring: *mut u8, val: f32) {
    // SAFETY: the caller's.
    unsafe {
        spring.cast::<f32>().write_unaligned(val);
        spring.add(0x04).cast::<f32>().write_unaligned(0.0);
        spring.add(0x10).cast::<f32>().write_unaligned(val);
        spring.add(0x18).cast::<f32>().write_unaligned(1.0);
    }
}

/// The auto-center's outputs held at `(h, p)`, its springs at rest.
///
/// # Safety
/// `ac` is the live auto-center whose update just returned.
unsafe fn hold(ac: u64, h: f32, p: f32) {
    let out = [h, p, 0.0f32, 0.0f32];
    // SAFETY: the caller's; the output pointer is checked before use.
    unsafe {
        let out_ptr = ((ac + 0xe8) as *const u64).read_unaligned();
        if ptr_ok(out_ptr) {
            (out_ptr as *mut [f32; 4]).write_unaligned(out);
        }
        let a = ac as *mut u8;
        a.add(0xf0).cast::<[f32; 4]>().write_unaligned(out);
        reset_spring(a.add(0x48), 0.0);
        reset_spring(a.add(0x64), 0.0);
        reset_spring(a.add(0x80), h);
        reset_spring(a.add(0x9c), p);
        a.add(0x178).cast::<f32>().write_unaligned(0.0);
    }
}

/// The title is in play: no front end, pause or map, and a local player.
fn in_play(base: usize) -> bool {
    if crate::mapmouse::is_map_active() {
        return false;
    }
    // SAFETY: `.data` globals of the supported build image.
    unsafe {
        *((base + UI_FRONTEND_ACTIVE) as *const u8) == 0
            && *((base + USER_PAUSE) as *const u8) == 0
            && *((base + MENU_PAUSE) as *const u8) == 0
            && *((base + SYS_PAUSE) as *const u8) == 0
            && ((base + LOCAL_PLAYER) as *const u64).read_unaligned() != 0
    }
}

/// Lets [`seat`], [`playing`] and [`is_cinematic_camera_active`] read the
/// image at `base` for a reader that is not one of this module's options
/// (`crate::fov`).
///
/// # Safety
/// `base` is the mapped supported build image.
pub unsafe fn know_image(base: usize) {
    BASE.store(base, Ordering::Release);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ControlScheme {
    Default,
    Classic,
    LeftHanded,
}

impl ControlScheme {
    const fn as_u32(self) -> u32 {
        match self {
            Self::Default => 0,
            Self::Classic => 1,
            Self::LeftHanded => 2,
        }
    }
}

pub fn set_mnk_input_active(active: bool) {
    MNK_INPUT_ACTIVE.store(active, Ordering::Release);
}

pub fn set_mnk_wants_classic(wants_classic: bool) {
    MNK_WANTS_CLASSIC.store(wants_classic, Ordering::Release);
}

fn desired_engine_scheme(saved: ControlScheme, mnk_active: bool, wants_classic: bool) -> u32 {
    if mnk_active {
        if wants_classic {
            ControlScheme::Classic.as_u32()
        } else {
            ControlScheme::Default.as_u32()
        }
    } else {
        saved.as_u32()
    }
}

pub fn saved_control_scheme() -> Option<ControlScheme> {
    let base = BASE.load(Ordering::Acquire);
    if base == 0 {
        return None;
    }
    // SAFETY: the supported build's pointer to its settings, checked before it
    // is read through, and the vtable of its control settings before they are.
    unsafe {
        let settings = settings(base)?;
        let controls = settings + SETTINGS_CONTROLS_OFF;
        if (controls as *const u64).read_unaligned() != (base + CONTROL_SETTINGS_VTABLE) as u64 {
            return None;
        }
        match ((controls + CONTROL_SCHEME_OFF) as *const u32).read_unaligned() {
            0 => Some(ControlScheme::Default),
            1 => Some(ControlScheme::Classic),
            2 => Some(ControlScheme::LeftHanded),
            _ => None,
        }
    }
}

fn control_scheme_from_forced(forced: u32, saved: Option<ControlScheme>) -> Option<ControlScheme> {
    match forced {
        0 => Some(ControlScheme::Default),
        1 => Some(ControlScheme::Classic),
        2 => Some(ControlScheme::LeftHanded),
        _ => saved,
    }
}

pub fn control_scheme() -> Option<ControlScheme> {
    control_scheme_from_forced(ENGINE_FORCED_SCHEME.load(Ordering::Acquire), saved_control_scheme())
}

pub fn loadout_prompt_active() -> bool {
    LOADOUT_PROMPT_ACTIVE.load(Ordering::Acquire)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PromptSlotKind {
    Loadout,
    Pickup,
    Other,
}

fn is_loadout_text(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("loadout")
        || lower.contains("weapon wheel")
        || lower.contains("weapon locker")
        || lower.contains("weapon stash")
}

fn classify_hud_slot(primary: &str, secondary: &str, input_token: &str) -> PromptSlotKind {
    let token_lower = input_token.to_ascii_lowercase();
    if token_lower.contains(INPUT_PICKUP_HEX) || token_lower.contains(INPUT_SWAP_WEAPON_HEX) {
        PromptSlotKind::Pickup
    } else if token_lower.contains(INPUT_OPEN_WHEEL_HEX)
        || is_loadout_text(primary)
        || is_loadout_text(secondary)
    {
        PromptSlotKind::Loadout
    } else {
        PromptSlotKind::Other
    }
}

fn classify_prompt_context(
    hud_slots: &[(String, String, String)],
    ui_prompts: &[(String, u32)],
    interactions: &[u32],
) -> bool {
    let mut saw_pickup = false;
    for (primary, secondary, token) in hud_slots {
        match classify_hud_slot(primary, secondary, token) {
            PromptSlotKind::Loadout => return true,
            PromptSlotKind::Pickup => saw_pickup = true,
            PromptSlotKind::Other => {}
        }
    }
    if saw_pickup {
        return false;
    }
    if ui_prompts.iter().any(|(text, hash)| *hash == GXT_LOADOUT || is_loadout_text(text)) {
        return true;
    }
    interactions.contains(&INTERACTION_LOADOUT)
}

struct EngineLockGuard {
    release: unsafe extern "system" fn(usize),
    lock_addr: usize,
}

impl Drop for EngineLockGuard {
    fn drop(&mut self) {
        unsafe { (self.release)(self.lock_addr) };
    }
}

unsafe fn read_c_str(addr: u64, max_len: usize) -> String {
    if !ptr_ok_unaligned(addr) || max_len == 0 {
        return String::new();
    }
    let bytes = unsafe { std::slice::from_raw_parts(addr as *const u8, max_len) };
    let nul = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..nul]).into_owned()
}

unsafe fn read_sso_at_string(addr: u64) -> String {
    if !ptr_ok(addr) {
        return String::new();
    }
    let tag = unsafe { ((addr + 0x0f) as *const i8).read_unaligned() };
    if tag < 0 {
        let len = usize::from((tag as u8) & 0x7f).min(15);
        let bytes = unsafe { std::slice::from_raw_parts(addr as *const u8, len) };
        let nul = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
        String::from_utf8_lossy(&bytes[..nul]).into_owned()
    } else {
        let ptr = unsafe { (addr as *const u64).read_unaligned() };
        let len = usize::from(unsafe { ((addr + 0x08) as *const u16).read_unaligned() }).min(512);
        if len == 0 || !ptr_ok_unaligned(ptr) {
            return String::new();
        }
        let bytes = unsafe { std::slice::from_raw_parts(ptr as *const u8, len) };
        let nul = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
        String::from_utf8_lossy(&bytes[..nul]).into_owned()
    }
}

unsafe fn refresh_prompt_context_on_tick(base: usize) {
    if !PROMPT_CONTEXT_READY.load(Ordering::Acquire) || !MNK_INPUT_ACTIVE.load(Ordering::Acquire) || !in_play(base) {
        LOADOUT_PROMPT_ACTIVE.store(false, Ordering::Release);
        if crate::mousehook::log_hud() {
            let empty = PromptContextSnapshot::default();
            let mut last = LAST_PROMPT_SNAP.lock().unwrap_or_else(|e| e.into_inner());
            if last.1 != empty {
                last.0 = last.0.wrapping_add(1);
                last.1 = empty;
            }
        }
        return;
    }
    type LockFn = unsafe extern "system" fn(usize);
    let take: LockFn = unsafe { std::mem::transmute(base + CONTROL_LOCK_TAKE) };
    let release: LockFn = unsafe { std::mem::transmute(base + CONTROL_LOCK_RELEASE) };

    let mut hud_slots: Vec<(String, String, String)> = Vec::new();
    let disp = unsafe { ((base + HUD_PROMPT_DISPLAY) as *const u64).read_unaligned() };
    if ptr_ok(disp) {
        let count = unsafe { ((disp + 0x64) as *const u32).read_unaligned() }.min(64) as u64;
        let slots = unsafe { ((disp + 0x68) as *const u64).read_unaligned() };
        if count > 0 && ptr_ok(slots) {
            for i in 0..count {
                let slot = slots + i * HUD_PROMPT_SLOT_STRIDE;
                if unsafe { ((slot + 0x2f2) as *const u8).read() } == 0 {
                    continue;
                }
                let primary = unsafe { read_c_str(slot, 0x200) };
                let token = unsafe { read_c_str(slot + 0x200, 0x40) };
                let secondary = unsafe { read_c_str(slot + 0x240, 0x80) };
                hud_slots.push((primary, secondary, token));
            }
        }
    }

    let mut ui_prompts: Vec<(String, u32)> = Vec::new();
    let log_hud = crate::mousehook::log_hud();
    let pmgr = unsafe { ((base + UI_PROMPT_MGR) as *const u64).read_unaligned() };
    if ptr_ok(pmgr) {
        let lock_addr = (pmgr + 0x1e0) as usize;
        unsafe { take(lock_addr) };
        let _guard = EngineLockGuard { release, lock_addr };
        let bucket_count = unsafe { ((pmgr + 0x148) as *const i32).read_unaligned() };
        let buckets = unsafe { ((pmgr + 0x140) as *const u64).read_unaligned() };
        if (1..=4096).contains(&bucket_count) && ptr_ok(buckets) {
            let parity = u64::from(unsafe { ((pmgr + 0xf80) as *const u16).read_unaligned() } & 1);
            for b in 0..bucket_count as u64 {
                let mut group = unsafe { ((buckets + b * 8) as *const u64).read_unaligned() };
                let mut steps = 0usize;
                while ptr_ok(group) && steps < 64 {
                    steps += 1;
                    let slot_base = group + parity * 0x28;
                    let n = unsafe { ((slot_base + 0x28) as *const i32).read_unaligned() };
                    if (1..=4).contains(&n) {
                        for j in 0..n as u64 {
                            let p = unsafe { ((slot_base + 0x08 + j * 8) as *const u64).read_unaligned() };
                            if !ptr_ok(p) || unsafe { ((p + 0xbd8) as *const u32).read_unaligned() } != 0 {
                                continue;
                            }
                            let primary = unsafe { read_sso_at_string(p + 0xb50) };
                            let alt = unsafe { read_sso_at_string(p + 0xb80) };
                            let primary_hash = unsafe { ((p + 0xb60) as *const u32).read_unaligned() };
                            let alt_hash = unsafe { ((p + 0xb90) as *const u32).read_unaligned() };
                            if !primary.is_empty() || primary_hash != 0 {
                                ui_prompts.push((primary, primary_hash));
                            }
                            if !alt.is_empty() || alt_hash != 0 {
                                ui_prompts.push((alt, alt_hash));
                            }
                        }
                    }
                    group = unsafe { ((group + 0xa0) as *const u64).read_unaligned() };
                }
            }
        }
    }

    let mut interactions: Vec<u32> = Vec::new();
    let imgr = unsafe { ((base + INTERACTION_MGR) as *const u64).read_unaligned() };
    if ptr_ok(imgr) {
        let lock_addr = (imgr + 0x40188) as usize;
        unsafe { take(lock_addr) };
        let _guard = EngineLockGuard { release, lock_addr };
        let count = unsafe { ((imgr + 0xbf4) as *const u32).read_unaligned() }.min(64) as u64;
        let arr = unsafe { ((imgr + 0xbf8) as *const u64).read_unaligned() };
        if count > 0 && ptr_ok(arr) {
            for i in 0..count {
                let inter = unsafe { ((arr + i * 8) as *const u64).read_unaligned() };
                if !ptr_ok(inter) {
                    continue;
                }
                let prompt = unsafe { ((inter + 0x1f0) as *const u64).read_unaligned() };
                if !ptr_ok(prompt) || unsafe { ((prompt + 0xbd8) as *const u32).read_unaligned() } != 0 {
                    continue;
                }
                interactions.push(unsafe { ((inter + 0x24) as *const u32).read_unaligned() });
            }
        }
    }

    let loadout = classify_prompt_context(&hud_slots, &ui_prompts, &interactions);
    LOADOUT_PROMPT_ACTIVE.store(loadout, Ordering::Release);

    if log_hud {
        let snap = PromptContextSnapshot { loadout, hud_slots, ui_prompts, interactions };
        let mut last = LAST_PROMPT_SNAP.lock().unwrap_or_else(|e| e.into_inner());
        if last.1 != snap {
            let inter_hex: Vec<String> = snap.interactions.iter().map(|h| format!("{h:#010x}")).collect();
            let ui_fmt: Vec<String> = snap.ui_prompts.iter().map(|(t, h)| format!("{t} ({h:#010x})")).collect();
            tracing::info!(
                loadout = snap.loadout,
                hud = ?snap.hud_slots,
                ui = ?ui_fmt,
                interactions = ?inter_hex,
                "prompts: live HUD prompt context"
            );
            last.0 = last.0.wrapping_add(1);
            last.1 = snap;
        }
    }
}

pub fn sync_control_scheme_on_tick() {
    let base = BASE.load(Ordering::Acquire);
    if base == 0 {
        return;
    }
    unsafe { refresh_prompt_context_on_tick(base) };
    if !CONTROL_REBUILD_READY.load(Ordering::Acquire) {
        return;
    }
    let Some(saved) = saved_control_scheme() else {
        return;
    };
    let mnk_active = MNK_INPUT_ACTIVE.load(Ordering::Acquire);
    let wants_classic = MNK_WANTS_CLASSIC.load(Ordering::Acquire);
    let desired = desired_engine_scheme(saved, mnk_active, wants_classic);
    let forced = if mnk_active { desired } else { ENGINE_SCHEME_UNFORCED };
    let player_ctrl = base + PLAYER_CONTROL;
    let frontend_ctrl = base + FRONTEND_CONTROL;
    // SAFETY: `BASE` and prologues were verified at install for the supported build;
    // called on the title's main update thread (`ingame_ticking`). Each `CControl`
    // singleton is checked for initialization (`+0x3890 == self`) before accessing
    // its mutex or scheme field.
    unsafe {
        let player_ready = ((player_ctrl + CONTROL_INIT_SELF_OFF) as *const u64).read_unaligned()
            == player_ctrl as u64;
        let frontend_ready = ((frontend_ctrl + CONTROL_INIT_SELF_OFF) as *const u64)
            .read_unaligned()
            == frontend_ctrl as u64;
        if !player_ready || !frontend_ready {
            return;
        }
        let cur_player = ((player_ctrl + CONTROL_SCHEME_FIELD_OFF) as *const u32).read_unaligned();
        let cur_frontend =
            ((frontend_ctrl + CONTROL_SCHEME_FIELD_OFF) as *const u32).read_unaligned();
        if cur_player == desired && cur_frontend == desired {
            ENGINE_FORCED_SCHEME.store(forced, Ordering::Release);
            return;
        }
        type Lock = unsafe extern "system" fn(usize);
        type Rebuild = unsafe extern "system" fn(usize);
        let take: Lock = std::mem::transmute(base + CONTROL_LOCK_TAKE);
        let release: Lock = std::mem::transmute(base + CONTROL_LOCK_RELEASE);
        let rebuild: Rebuild = std::mem::transmute(base + CONTROL_REBUILD_LOCKED);
        for ctrl in [player_ctrl, frontend_ctrl] {
            take(ctrl + CONTROL_LOCK_OFF);
            ((ctrl + CONTROL_SCHEME_FIELD_OFF) as *mut u32).write_unaligned(desired);
            rebuild(ctrl);
            release(ctrl + CONTROL_LOCK_OFF);
        }
    }
    ENGINE_FORCED_SCHEME.store(forced, Ordering::Release);
    tracing::info!(
        desired,
        saved = ?saved,
        mnk = mnk_active,
        "controls: synced engine control scheme"
    );
}

pub fn classic_scheme() -> Option<bool> {
    control_scheme().map(|s| s == ControlScheme::Classic)
}

/// The title's settings, once they are there.
///
/// # Safety
/// `base` is the supported build's image.
unsafe fn settings(base: usize) -> Option<u64> {
    // SAFETY: each pointer is checked before it is read through.
    unsafe {
        let holder = ((base + SETTINGS_HOLDER) as *const u64).read_unaligned();
        if !ptr_ok(holder) || (holder as *const u64).read_unaligned() != (base + SETTINGS_HOLDER_VTABLE) as u64 {
            return None;
        }
        let owner = ((holder + 8) as *const u64).read_unaligned();
        ptr_ok(owner).then_some(owner + 8)
    }
}

/// The title is in play: no front end, pause or map.
pub fn playing() -> bool {
    let base = BASE.load(Ordering::Acquire);
    base != 0 && in_play(base)
}

/// Where the local player sits: none on foot, out of play, or when neither
/// feature nor another reader ([`know_image`]) is on.
pub fn seat() -> Seat {
    static LAST: AtomicU8 = AtomicU8::new(0);
    let base = BASE.load(Ordering::Acquire);
    let seat = if base == 0 || !in_play(base) {
        Seat::None
    } else {
        // SAFETY: the supported build image's local player, then its entity state,
        // each pointer checked before it is read through.
        unsafe {
            let player = ((base + LOCAL_PLAYER) as *const u64).read_unaligned();
            if !ptr_ok(player) {
                Seat::None
            } else {
                let handle = ((player + 0x9c) as *const u32).read_unaligned();
                match vehicle_ped_is_in(base, player, handle) {
                    None => Seat::None,
                    Some(veh) if !is_non_drivable_vehicle(veh) && is_driver_of(base, veh, player) => {
                        if is_aircraft(veh) {
                            Seat::AircraftPilot
                        } else {
                            Seat::Driver
                        }
                    }
                    Some(_) => Seat::Passenger,
                }
            }
        }
    };
    let code = seat as u8;
    if LAST.swap(code, Ordering::Relaxed) != code {
        tracing::debug!(?seat, "vehicle controls: seat changed");
    }
    seat
}

unsafe fn director_rendering(dir: u64, dominant: u64) -> bool {
    if !ptr_ok(dir) {
        return false;
    }
    if dir == dominant {
        return true;
    }
    // SAFETY: `dir` is a pointer-checked `camBaseDirector*` from `.data`; `+0x258` is
    // `m_RenderState` (`< 3` = rendering / blending) and `+0x25e` is `m_Paused` (`0x1420096c3`).
    unsafe {
        let render_state = ((dir + CAM_DIR_RENDER_STATE_OFF) as *const u32).read_unaligned();
        let paused = ((dir + CAM_DIR_PAUSED_OFF) as *const u8).read();
        paused == 0 && render_state < 3
    }
}

unsafe fn cinematic_camera_active_in(base: usize) -> (bool, &'static str) {
    // SAFETY: caller guarantees `base` points to the validated supported build image
    // (or a test arena covering all director pointer slots).
    unsafe {
        let dominant = ((base + CAM_DOMINANT_DIRECTOR) as *const u64).read_unaligned();
        let gameplay = ((base + CAM_GAMEPLAY_DIRECTOR) as *const u64).read_unaligned();
        let cin_a = ((base + CAM_CINEMATIC_DIRECTOR) as *const u64).read_unaligned();
        let cin_b = ((base + CAM_CINEMATIC_ALT_DIRECTOR) as *const u64).read_unaligned();
        if director_rendering(cin_a, dominant) {
            (true, "cinematic_1470")
        } else if director_rendering(cin_b, dominant) {
            (true, "cinematic_1478")
        } else if ptr_ok(dominant) && ptr_ok(gameplay) && dominant != gameplay {
            (true, "non_gameplay")
        } else {
            (false, "gameplay")
        }
    }
}

unsafe fn cinematic_alt_camera_active_in(base: usize) -> bool {
    unsafe {
        let dominant = ((base + CAM_DOMINANT_DIRECTOR) as *const u64).read_unaligned();
        let cin_b = ((base + CAM_CINEMATIC_ALT_DIRECTOR) as *const u64).read_unaligned();
        director_rendering(cin_b, dominant)
    }
}

pub fn is_cinematic_alt_camera_active() -> bool {
    let base = BASE.load(Ordering::Acquire);
    if base == 0 || !in_play(base) {
        return false;
    }
    unsafe { cinematic_alt_camera_active_in(base) }
}

unsafe fn gameplay_camera_dominant_in(base: usize) -> bool {
    unsafe {
        let dominant = ((base + CAM_DOMINANT_DIRECTOR) as *const u64).read_unaligned();
        let gameplay = ((base + CAM_GAMEPLAY_DIRECTOR) as *const u64).read_unaligned();
        !ptr_ok(dominant) || !ptr_ok(gameplay) || dominant == gameplay
    }
}

pub fn is_gameplay_camera_dominant() -> bool {
    let base = BASE.load(Ordering::Acquire);
    if base == 0 || !in_play(base) {
        return true;
    }
    unsafe { gameplay_camera_dominant_in(base) }
}

/// Returns `true` when the title's Cinematic Camera (or another non-gameplay camera
/// director) is rendering (`0x144e747b0`, `0x1420096c3`, `0x14123ede3`).
pub fn is_cinematic_camera_active() -> bool {
    static LAST: AtomicBool = AtomicBool::new(false);
    let base = BASE.load(Ordering::Acquire);
    let (active, director) = if base == 0 || !in_play(base) {
        (false, "inactive")
    } else {
        // SAFETY: `BASE` is set only for the supported build; all director globals lie in `.data`.
        unsafe { cinematic_camera_active_in(base) }
    };
    if LAST.swap(active, Ordering::Relaxed) != active {
        tracing::debug!(cinematic = active, director, "vehicle controls: cinematic camera changed");
    }
    active
}

/// The title's camera director globals, by the name they are logged under.
const CAM_DIRECTORS: [(&str, usize); 8] = [
    ("gameplay", CAM_GAMEPLAY_DIRECTOR),
    ("cinematic", CAM_CINEMATIC_DIRECTOR),
    ("cinematic_alt", CAM_CINEMATIC_ALT_DIRECTOR),
    ("script", 0x099f_ecf0),
    ("anim_scene_0", 0x098c_14b0),
    ("anim_scene_1", 0x098c_14b8),
    ("anim_scene_2", 0x098c_14c0),
    ("switch", 0x098c_1498),
];

/// Logs the camera directors as they change (`LARP_LOG_HUD=1`): the dominant
/// one, those rendering, the player's seat, and whether the mouse turns the camera.
pub(crate) fn log_camera_changes() {
    let base = BASE.load(Ordering::Acquire);
    if !crate::mousehook::log_hud() || base == 0 || !in_play(base) {
        return;
    }
    // SAFETY: `BASE` is set only for the supported build; the globals lie in
    // its `.data`, and each director is pointer-checked before it is read.
    let (dominant, rendering) = unsafe {
        let read = |rva: usize| ((base + rva) as *const u64).read_unaligned();
        let at = read(CAM_DOMINANT_DIRECTOR);
        let dominant = match CAM_DIRECTORS.iter().find(|&&(_, rva)| ptr_ok(at) && read(rva) == at) {
            Some(&(name, _)) => name.to_owned(),
            None if ptr_ok(at) => {
                let vtable = (at as *const u64).read_unaligned();
                format!("unknown (vtable title+{:#x})", vtable.wrapping_sub(base as u64))
            }
            None => "none".to_owned(),
        };
        let rendering: Vec<&str> = CAM_DIRECTORS
            .iter()
            .filter(|&&(_, rva)| director_rendering(read(rva), at))
            .map(|&(name, _)| name)
            .collect();
        (dominant, rendering.join(" "))
    };
    let seat_now = seat();
    let veh_diag = if seat_now != Seat::None {
        // SAFETY: `BASE` is set only for the supported build and pointers are checked.
        unsafe { current_vehicle_diag(base) }
    } else {
        String::new()
    };
    let minigame_diag = if minigame_input_active() { "; minigame" } else { "" };
    let now = format!(
        "dominant {dominant}; rendering [{rendering}]; seat {:?}{veh_diag}{minigame_diag}; mouse turns camera {}",
        seat_now,
        crate::mousehook::camera_live()
    );
    let mut last = LAST_CAMERA_DIAG.lock().unwrap_or_else(|e| e.into_inner());
    if *last != now {
        tracing::info!("camera directors: {now}");
        *last = now;
    }
}

const MINIGAME_INPUT_HASHES: [u32; 6] = [
    INPUT_MINIGAME_ACTION,
    INPUT_MINIGAME_QUIT,
    INPUT_MINIGAME_MOVE_LR,
    INPUT_MINIGAME_MOVE_UD,
    INPUT_MOVE_LR,
    INPUT_MOVE_UD,
];

struct ControlInputCache<const N: usize> {
    arr: u64,
    count: usize,
    hashes: [u32; N],
    ids: [Option<usize>; N],
}

impl<const N: usize> ControlInputCache<N> {
    const fn new(hashes: [u32; N]) -> Self {
        Self {
            arr: 0,
            count: 0,
            hashes,
            ids: [None; N],
        }
    }

    unsafe fn refresh(&mut self, arr: u64, count: usize) {
        if self.arr == arr && self.count == count {
            return;
        }
        self.arr = arr;
        self.count = count;
        self.ids = [None; N];
        for id in 0..count {
            let entry = arr + (id * CONTROL_INPUT_STRIDE) as u64;
            let hash = unsafe { ((entry + CONTROL_INPUT_HASH_OFF) as *const u32).read_unaligned() };
            for (slot, &target) in self.ids.iter_mut().zip(&self.hashes) {
                if hash == target {
                    *slot = Some(id);
                }
            }
        }
    }

    unsafe fn enabled_all(&self) -> [bool; N] {
        self.ids.map(|id| {
            let Some(id) = id else { return false };
            let entry = self.arr + (id * CONTROL_INPUT_STRIDE) as u64;
            unsafe { (((entry + CONTROL_INPUT_FLAGS_OFF) as *const u8).read_unaligned() & CONTROL_INPUT_ENABLED_BIT) != 0 }
        })
    }
}

fn is_diegetic_minigame_inputs([action, quit, move_lr, move_ud, walk_lr, walk_ud]: [bool; 6]) -> bool {
    action && quit && (move_lr || move_ud) && !walk_lr && !walk_ud
}

unsafe fn minigame_input_active_in(base: usize, cache: &mut ControlInputCache<6>) -> bool {
    let pctrl = base + PLAYER_CONTROL;
    unsafe {
        if ((pctrl + CONTROL_INIT_SELF_OFF) as *const u64).read_unaligned() != pctrl as u64 {
            return false;
        }
        let count = (((pctrl + CONTROL_INPUT_COUNT_OFF) as *const u32).read_unaligned() as usize).min(CONTROL_INPUT_MAX);
        let arr = ((pctrl + CONTROL_INPUT_ARR_OFF) as *const u64).read_unaligned();
        if count == 0 || !ptr_ok(arr) {
            return false;
        }
        cache.refresh(arr, count);
        is_diegetic_minigame_inputs(cache.enabled_all())
    }
}

pub(crate) fn minigame_input_active() -> bool {
    static CACHE: std::sync::Mutex<ControlInputCache<6>> =
        std::sync::Mutex::new(ControlInputCache::new(MINIGAME_INPUT_HASHES));
    let base = BASE.load(Ordering::Acquire);
    if base == 0 || !in_play(base) {
        return false;
    }
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    unsafe { minigame_input_active_in(base, &mut cache) }
}

/// Logs the button prompts on screen as they change (`LARP_LOG_HUD=1`).
pub(crate) fn log_shown_prompts() {
    static LAST: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
    if !crate::mousehook::log_hud() {
        return;
    }
    larp_game::prompts::watch_shown_controls();
    let now = format!("{:?}", larp_game::prompts::shown_controls());
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if *last != now {
        tracing::info!("prompts on screen: {now}");
        *last = now;
    }
}

/// Logs the item in hand by hash each time another one is aimed
/// (`LARP_LOG_HUD=1`), and whether the wheel zooms with it.
pub(crate) fn log_aimed_item(wheel_zooms: bool) {
    static LAST: std::sync::Mutex<Option<u32>> = std::sync::Mutex::new(None);
    if !crate::mousehook::log_hud() {
        return;
    }
    let Some(item) = equipped_weapon_hash() else { return };
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if *last != Some(item) {
        tracing::info!("aimed item {item:#010x}; rifle scope {}; wheel zooms {wheel_zooms}", is_scoped_rifle(item));
        *last = Some(item);
    }
}

/// # Safety
/// `map` and `pools` may be any values.
unsafe fn ecs_slot_ptr_with_size(
    ent_idx: usize,
    stride: usize,
    map: u64,
    pools: u64,
    comp_id: usize,
) -> Option<(u64, u64)> {
    if ent_idx == INVALID_HANDLE_IDX as usize
        || !(1..=512).contains(&stride)
        || comp_id >= stride
        || !ptr_ok_u16(map)
        || !ptr_ok(pools)
    {
        return None;
    }
    // SAFETY: pointer-shaped tables, the component below the stride.
    unsafe {
        let slot = (map as *const u16)
            .add(ent_idx * stride + comp_id)
            .read_unaligned();
        if slot == 0xffff {
            return None;
        }
        let pool_base = ((pools + (comp_id * 16) as u64) as *const u64).read_unaligned();
        let elem_size = ((pools + (comp_id * 16 + 8) as u64) as *const u64).read_unaligned();
        if !ptr_ok(pool_base) || !(1..=0x4_0000).contains(&elem_size) {
            return None;
        }
        let comp = pool_base.checked_add(u64::from(slot).checked_mul(elem_size)?)?;
        ptr_ok(comp).then_some((comp, elem_size))
    }
}

/// # Safety
/// `map` and `pools` may be any values.
unsafe fn ecs_slot_ptr(
    ent_idx: usize,
    stride: usize,
    map: u64,
    pools: u64,
    comp_id: usize,
) -> Option<u64> {
    // SAFETY: forwarded to `ecs_slot_ptr_with_size`.
    unsafe { ecs_slot_ptr_with_size(ent_idx, stride, map, pools, comp_id).map(|(ptr, _)| ptr) }
}

/// # Safety
/// `base` is the supported build image.
unsafe fn ped_comp_with_size(base: usize, ped_handle: u32, comp_id: usize) -> Option<(u64, u64)> {
    if (ped_handle & 0x003e_0000) != 0x0006_0000 {
        return None;
    }
    // SAFETY: `.data` globals of the image.
    unsafe {
        let stride = ((base + PED_COMP_STRIDE) as *const u32).read_unaligned() as usize;
        let map = ((base + PED_COMP_MAP) as *const u64).read_unaligned();
        let pools = ((base + PED_COMP_POOLS) as *const u64).read_unaligned();
        ecs_slot_ptr_with_size(
            (ped_handle & INVALID_HANDLE_IDX) as usize,
            stride,
            map,
            pools,
            comp_id,
        )
    }
}

/// # Safety
/// `base` is the supported build image.
unsafe fn ped_comp(base: usize, ped_handle: u32, comp_id: usize) -> Option<u64> {
    // SAFETY: forwarded to `ped_comp_with_size`.
    unsafe { ped_comp_with_size(base, ped_handle, comp_id).map(|(ptr, _)| ptr) }
}

/// # Safety
/// `base` is the supported build image.
unsafe fn ped_from_pool_ref(base: usize, ped_ref: u32) -> Option<u64> {
    let idx = ped_ref & INVALID_HANDLE_IDX;
    if idx == INVALID_HANDLE_IDX {
        return None;
    }
    // SAFETY: the ped pool (a `.data` global), its fields pointer-checked.
    unsafe {
        let mut pool = ((base + PED_POOL) as *const u64).read_unaligned();
        if !ptr_ok(pool) {
            pool = ((base + ENTITY_POOL_PED) as *const u64).read_unaligned();
        }
        if !ptr_ok(pool) {
            return None;
        }
        let storage = (pool as *const u64).read_unaligned();
        let elem_size = u64::from(((pool + 0x08) as *const u32).read_unaligned());
        let flags_ptr = ((pool + 0x28) as *const u64).read_unaligned();
        let occ_mask = ((pool + 0x30) as *const u32).read_unaligned();
        if !ptr_ok(storage)
            || !ptr_ok(flags_ptr)
            || occ_mask == 0
            || !(1..=0x4_0000).contains(&elem_size)
        {
            return None;
        }
        let flag = ((flags_ptr + u64::from(idx) * 4) as *const u32).read_unaligned();
        if (flag & occ_mask) != occ_mask || (flag & 0x07fe_0000) != (ped_ref & 0xfffe_0000) {
            return None;
        }
        let ped = storage.checked_add(u64::from(idx).checked_mul(elem_size)?)?;
        (ptr_ok(ped) && ((ped + 0x30) as *const u8).read() == ENTITY_TYPE_PED).then_some(ped)
    }
}

/// # Safety
/// `base` is the supported build image; `player` a checked pointer.
unsafe fn vehicle_ped_is_in(base: usize, player: u64, ped_handle: u32) -> Option<u64> {
    // SAFETY: the player checked a ped, then its vehicle components.
    unsafe {
        if ((player + 0x30) as *const u8).read() != ENTITY_TYPE_PED {
            return None;
        }
        if let Some(comp) = ped_comp(base, ped_handle, PED_COMP_VEHICLE) {
            let flags = ((comp + 0x10) as *const u32).read_unaligned();
            let veh = ((comp + 0x898) as *const u64).read_unaligned();
            if flags & PED_IN_VEHICLE_BIT != 0
                && ptr_ok(veh)
                && ((veh + 0x30) as *const u8).read() == ENTITY_TYPE_VEHICLE
            {
                return Some(veh);
            }
        }
        if let Some(comp) = ped_comp(base, ped_handle, PED_COMP_VEH_ALT)
            && ((comp + 0xdb2) as *const u8).read() & 1 != 0
        {
            let veh = ((comp + 0xda0) as *const u64).read_unaligned();
            if ptr_ok(veh) && ((veh + 0x30) as *const u8).read() == ENTITY_TYPE_VEHICLE {
                return Some(veh);
            }
        }
        None
    }
}

/// # Safety
/// `base` is the supported build image.
unsafe fn veh_seat_comp(base: usize, veh_handle: u32) -> Option<u64> {
    if (veh_handle & 0x003e_0000) != 0x0004_0000 {
        return None;
    }
    let ent_idx = (veh_handle & INVALID_HANDLE_IDX) as usize;
    let type_idx = ((veh_handle >> 17) & 0x1f) as usize;
    // SAFETY: the registry, in the image's `.data` (32 entries).
    unsafe {
        let reg = base + GLOBAL_COMP_REGISTRY + type_idx * GLOBAL_COMP_REG_STRIDE;
        let stride = ((reg + 0x14) as *const u32).read_unaligned() as usize;
        let comp_slot = ((reg + VEH_SEAT_COMP_SLOT_OFF) as *const u8).read() as usize;
        if comp_slot == 0xff {
            return None;
        }
        let map = ((reg + 0x20) as *const u64).read_unaligned();
        let pools = ((reg + 0x30) as *const u64).read_unaligned();
        ecs_slot_ptr(ent_idx, stride, map, pools, comp_slot)
    }
}

/// # Safety
/// `base` is the supported build image; `veh` a checked vehicle.
unsafe fn is_driver_of(base: usize, veh: u64, player: u64) -> bool {
    // SAFETY: the vehicle's seat manager (`seat_comp + 0x40`) and its driver's ped.
    unsafe {
        let veh_handle = ((veh + 0x9c) as *const u32).read_unaligned();
        let Some(seat_comp) = veh_seat_comp(base, veh_handle) else {
            return false;
        };
        let seat_mgr = seat_comp + 0x40;
        let driver_seat = (seat_mgr as *const u8).read() as usize;
        if driver_seat > 0x0f {
            return false;
        }
        let ped_ref = ((seat_mgr + 0x44 + (driver_seat * 4) as u64) as *const u32).read_unaligned();
        ped_from_pool_ref(base, ped_ref) == Some(player)
    }
}

/// # Safety
/// `veh` may be any value.
unsafe fn is_aircraft(veh: u64) -> bool {
    let veh = veh & !0x0f;
    if !ptr_ok(veh) {
        return false;
    }
    // SAFETY: the vehicle's model info, pointer-checked.
    unsafe {
        let model_info = ((veh + 0x20) as *const u64).read_unaligned();
        if !ptr_ok(model_info)
            || ((model_info + 0x99) as *const u8).read() & MODEL_TYPE_MASK != MODEL_TYPE_VEHICLE
        {
            return false;
        }
        let veh_type = ((model_info + VEH_MODEL_TYPE_OFF) as *const u32).read_unaligned();
        veh_type <= 6 && (VEH_TYPE_AIRCRAFT_MASK >> veh_type) & 1 != 0
    }
}

/// # Safety
/// `veh` may be any value.
unsafe fn is_non_drivable_vehicle(veh: u64) -> bool {
    let veh = veh & !0x0f;
    if !ptr_ok(veh) {
        return false;
    }
    // SAFETY: the vehicle's model info, pointer-checked.
    unsafe {
        let model_info = ((veh + 0x20) as *const u64).read_unaligned();
        if !ptr_ok(model_info)
            || ((model_info + 0x99) as *const u8).read() & MODEL_TYPE_MASK != MODEL_TYPE_VEHICLE
        {
            return false;
        }
        ((model_info + VEH_MODEL_NAME_HASH_OFF) as *const u32).read_unaligned()
            == VEH_HASH_WHEELCHAIR
    }
}

/// # Safety
/// `base` is the supported build image.
unsafe fn current_vehicle_diag(base: usize) -> String {
    // SAFETY: each dereferenced pointer passes `ptr_ok` and entity-type checks.
    unsafe {
        let player = ((base + LOCAL_PLAYER) as *const u64).read_unaligned();
        if !ptr_ok(player) {
            return String::new();
        }
        let ped_handle = ((player + 0x9c) as *const u32).read_unaligned();
        let Some(veh) = vehicle_ped_is_in(base, player, ped_handle) else {
            return String::new();
        };
        let veh = veh & !0x0f;
        let model_info = ((veh + 0x20) as *const u64).read_unaligned();
        if !ptr_ok(model_info) {
            return String::new();
        }
        let model_hash = ((model_info + VEH_MODEL_NAME_HASH_OFF) as *const u32).read_unaligned();
        let veh_type = ((model_info + VEH_MODEL_TYPE_OFF) as *const u32).read_unaligned();
        format!(" [veh_type={veh_type} model={model_hash:#010x}]")
    }
}

/// # Safety
/// `base` must point to a validated supported-build image (or synthetic test arena
/// covering `.data` slots `LOCAL_PLAYER` and `PED_COMP_*`).
unsafe fn equipped_weapon_hash_in(base: usize) -> Option<u32> {
    // SAFETY: caller guarantees `base` has valid `.data` slots; all dereferenced
    // pointers pass `ptr_ok`, entity type, and `elem_size` bounds checks.
    unsafe {
        let player = ((base + LOCAL_PLAYER) as *const u64).read_unaligned();
        if !ptr_ok(player) || ((player + 0x30) as *const u8).read() != ENTITY_TYPE_PED {
            return None;
        }
        let ped_handle = ((player + 0x9c) as *const u32).read_unaligned();
        let (comp, elem_size) = ped_comp_with_size(base, ped_handle, PED_COMP_WEAPON)?;
        if elem_size < PED_WEAPON_HASH_OFF + 4 {
            return None;
        }
        Some(((comp + PED_WEAPON_HASH_OFF) as *const u32).read_unaligned())
    }
}

pub(crate) fn image_base() -> usize {
    BASE.load(Ordering::Acquire)
}

pub(crate) fn in_gameplay() -> bool {
    let base = BASE.load(Ordering::Acquire);
    base != 0 && in_play(base)
}

pub(crate) fn local_player_ptr() -> Option<u64> {
    let base = BASE.load(Ordering::Acquire);
    if base == 0 || !in_play(base) {
        return None;
    }
    unsafe {
        let player = ((base + LOCAL_PLAYER) as *const u64).read_unaligned();
        (ptr_ok(player) && ((player + 0x30) as *const u8).read() == ENTITY_TYPE_PED).then_some(player)
    }
}

pub(crate) fn current_vehicle_ptr() -> Option<u64> {
    let base = BASE.load(Ordering::Acquire);
    let player = local_player_ptr()?;
    unsafe {
        let handle = ((player + 0x9c) as *const u32).read_unaligned();
        vehicle_ped_is_in(base, player, handle)
    }
}

pub(crate) fn local_player_comp(comp_id: usize) -> Option<(u64, u64)> {
    let base = BASE.load(Ordering::Acquire);
    let player = local_player_ptr()?;
    unsafe {
        let handle = ((player + 0x9c) as *const u32).read_unaligned();
        ped_comp_with_size(base, handle, comp_id)
    }
}

pub(crate) fn ped_comp_ptr(comp_id: usize) -> Option<(usize, u64, u64)> {
    let base = BASE.load(Ordering::Acquire);
    let (comp, size) = local_player_comp(comp_id)?;
    Some((base, comp, size))
}

pub fn selected_weapon_hash() -> Option<u32> {
    let (_, comp, elem_size) = ped_comp_ptr(PED_COMP_WEAPON)?;
    if elem_size < PED_SELECTED_WEAPON_OFF + 4 {
        return None;
    }
    unsafe { Some(((comp + PED_SELECTED_WEAPON_OFF) as *const u32).read_unaligned()) }
}

/// Returns the local player's currently equipped weapon hash from ECS component
/// `0x4b` (`+0x1714`), or `None` when out of play or on unsupported builds.
pub fn equipped_weapon_hash() -> Option<u32> {
    let base = BASE.load(Ordering::Acquire);
    if base == 0 || !in_play(base) {
        return None;
    }
    // SAFETY: `BASE` is set only for the supported build and `in_play` verified active gameplay.
    unsafe { equipped_weapon_hash_in(base) }
}

/// The rifles whose scope has a zoom of its own, by name hash: the sniper
/// rifle, the heavy sniper and its Mk II, the marksman rifle and its Mk II,
/// and `0x26ce0483`, a scoped rifle of the supported build whose scope zooms
/// from 18 to under 9 degrees.
const SCOPED_RIFLES: [u32; 7] =
    [0x05fc_3c11, 0x0c47_2fe2, 0x0a91_4799, 0xc734_385a, 0x6a6c_02e0, 0x26ce_0483, 0xfe6c_6c73];

/// Whether `weapon` ([`equipped_weapon_hash`]) is one of [`SCOPED_RIFLES`].
pub fn is_scoped_rifle(weapon: u32) -> bool {
    SCOPED_RIFLES.contains(&weapon)
}

/// The local player's ped entity, when in play on the supported build.
pub fn local_player_ped() -> Option<u64> {
    let base = BASE.load(Ordering::Acquire);
    if base == 0 || !in_play(base) {
        return None;
    }
    // SAFETY: a `.data` global of the supported build; the entity type is checked.
    unsafe {
        let player = ((base + LOCAL_PLAYER) as *const u64).read_unaligned();
        (ptr_ok(player) && ((player + 0x30) as *const u8).read() == ENTITY_TYPE_PED).then_some(player)
    }
}

/// Returns `Some(true)` when the local player is unarmed (`WEAPON_UNARMED`),
/// `Some(false)` when holding a weapon, or `None` when unknown / out of play.
pub fn is_unarmed() -> Option<bool> {
    static LAST: AtomicU8 = AtomicU8::new(u8::MAX);
    let unarmed = equipped_weapon_hash().map(|h| h == WEAPON_UNARMED_HASH);
    let code = match unarmed {
        None => 0,
        Some(false) => 1,
        Some(true) => 2,
    };
    if LAST.swap(code, Ordering::Relaxed) != code {
        tracing::debug!(?unarmed, "vehicle controls: local player unarmed state changed");
    }
    unarmed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_u64(buf: &mut [u8], off: usize, val: u64) {
        buf[off..off + 8].copy_from_slice(&val.to_ne_bytes());
    }

    fn write_u32(buf: &mut [u8], off: usize, val: u32) {
        buf[off..off + 4].copy_from_slice(&val.to_ne_bytes());
    }

    #[test]
    fn helicopter_model_uses_aircraft_controls() {
        // is_aircraft clears the vehicle pointer's low four flag bits.
        #[repr(align(16))]
        struct Vehicle([u8; 0x30]);

        let mut vehicle = Vehicle([0; 0x30]);
        let mut model = [0u32; 0x80];
        model[0x99 / 4] = u32::from_ne_bytes([0, MODEL_TYPE_VEHICLE, 0, 0]);
        write_u64(&mut vehicle.0, 0x20, model.as_ptr() as u64);
        for (vehicle_type, aircraft) in [(0, false), (1, true), (5, true), (6, true), (9, false)] {
            model[VEH_MODEL_TYPE_OFF as usize / 4] = vehicle_type;
            // SAFETY: vehicle and model cover the offsets read by is_aircraft.
            assert_eq!(unsafe { is_aircraft(vehicle.0.as_ptr() as u64) }, aircraft);
        }
    }

    #[test]
    fn auto_center_mode_delays_for_1_5s_and_cycles() {
        assert!(!should_bypass_auto_center_at(AutoCenterMode::On, 100, 200, AUTO_CENTER_IDLE_DELAY_US));
        assert!(should_bypass_auto_center_at(AutoCenterMode::Off, 0, 10_000_000, AUTO_CENTER_IDLE_DELAY_US));
        // Auto mode: no mouse motion yet -> allow centering.
        assert!(!should_bypass_auto_center_at(AutoCenterMode::Auto, 0, 500_000, AUTO_CENTER_IDLE_DELAY_US));
        // Within 1.5 s of mouse motion -> hold camera free.
        assert!(should_bypass_auto_center_at(
            AutoCenterMode::Auto,
            1_000_000,
            2_499_999,
            AUTO_CENTER_IDLE_DELAY_US
        ));
        // At/after 1.5 s idle -> smoothly auto-center.
        assert!(!should_bypass_auto_center_at(
            AutoCenterMode::Auto,
            1_000_000,
            2_500_000,
            AUTO_CENTER_IDLE_DELAY_US
        ));
        AUTO_CENTER_MODE.store(AutoCenterMode::On as u8, Ordering::SeqCst);
        assert_eq!(cycle_auto_center(), AutoCenterMode::Auto);
        assert_eq!(cycle_auto_center(), AutoCenterMode::Off);
        assert_eq!(cycle_auto_center(), AutoCenterMode::On);
        AUTO_CENTER_MODE.store(AutoCenterMode::Auto as u8, Ordering::SeqCst);
    }

    #[test]
    fn auto_center_default_is_auto_and_installs_hook() {
        assert_eq!(AutoCenterMode::default(), AutoCenterMode::Auto);
        assert!(should_hook_auto_center(AutoCenterMode::default(), false));
        assert!(should_hook_auto_center(AutoCenterMode::Off, false));
        assert!(!should_hook_auto_center(AutoCenterMode::On, false));
        assert!(should_hook_auto_center(AutoCenterMode::On, true));
    }

    #[test]
    fn cinematic_camera_active_matches_dominant_director_pointer() {
        let mut arena = vec![0u8; CAM_GAMEPLAY_DIRECTOR + 16];
        let base = arena.as_ptr() as usize;
        let mut cin_a = vec![0u64; 0x60];
        let mut cin_b = vec![0u64; 0x60];
        let gameplay = vec![0u64; 0x60];
        let other = vec![0u64; 0x60];
        let set_rs = |dir: &mut Vec<u64>, val: u32| {
            // SAFETY: `dir` holds 0x60 u64s (0x300 bytes), covering `+0x258`.
            let bytes = unsafe {
                std::slice::from_raw_parts_mut(dir.as_mut_ptr().cast::<u8>(), dir.len() * 8)
            };
            write_u32(bytes, CAM_DIR_RENDER_STATE_OFF as usize, val);
        };
        set_rs(&mut cin_a, 3);
        set_rs(&mut cin_b, 3);
        let cin_a_ptr = cin_a.as_ptr() as u64;
        let cin_b_ptr = cin_b.as_ptr() as u64;
        let game_ptr = gameplay.as_ptr() as u64;
        let other_ptr = other.as_ptr() as u64;
        unsafe {
            assert!(!cinematic_camera_active_in(base).0);
            write_u64(&mut arena, CAM_GAMEPLAY_DIRECTOR, game_ptr);
            write_u64(&mut arena, CAM_CINEMATIC_DIRECTOR, cin_a_ptr);
            write_u64(&mut arena, CAM_CINEMATIC_ALT_DIRECTOR, cin_b_ptr);
            write_u64(&mut arena, CAM_DOMINANT_DIRECTOR, game_ptr);
            assert!(!cinematic_camera_active_in(base).0);
            assert!(gameplay_camera_dominant_in(base));
            write_u64(&mut arena, CAM_DOMINANT_DIRECTOR, cin_a_ptr);
            assert_eq!(cinematic_camera_active_in(base), (true, "cinematic_1470"));
            assert!(!cinematic_alt_camera_active_in(base));
            assert!(!gameplay_camera_dominant_in(base));
            write_u64(&mut arena, CAM_DOMINANT_DIRECTOR, cin_b_ptr);
            assert_eq!(cinematic_camera_active_in(base), (true, "cinematic_1478"));
            assert!(cinematic_alt_camera_active_in(base));
            assert!(!gameplay_camera_dominant_in(base));
            write_u64(&mut arena, CAM_DOMINANT_DIRECTOR, game_ptr);
            set_rs(&mut cin_b, 1);
            assert_eq!(cinematic_camera_active_in(base), (true, "cinematic_1478"));
            assert!(cinematic_alt_camera_active_in(base));
            assert!(gameplay_camera_dominant_in(base));
            set_rs(&mut cin_b, 3);
            write_u64(&mut arena, CAM_DOMINANT_DIRECTOR, other_ptr);
            assert_eq!(cinematic_camera_active_in(base), (true, "non_gameplay"));
            assert!(!cinematic_alt_camera_active_in(base));
            assert!(!gameplay_camera_dominant_in(base));
            write_u64(&mut arena, CAM_GAMEPLAY_DIRECTOR, 0);
            write_u64(&mut arena, CAM_CINEMATIC_DIRECTOR, 0x100);
            write_u64(&mut arena, CAM_CINEMATIC_ALT_DIRECTOR, 0x100);
            write_u64(&mut arena, CAM_DOMINANT_DIRECTOR, 0x100);
            assert!(!cinematic_camera_active_in(base).0);
            assert!(gameplay_camera_dominant_in(base));
        }
    }

    #[test]
    fn scoped_rifles_are_the_named_weapons() {
        let joaat = |name: &str| {
            let mut h = 0u32;
            for c in name.bytes() {
                h = h.wrapping_add(u32::from(c.to_ascii_lowercase()));
                h = h.wrapping_add(h << 10);
                h ^= h >> 6;
            }
            h = h.wrapping_add(h << 3);
            h ^= h >> 11;
            h.wrapping_add(h << 15)
        };
        for name in [
            "WEAPON_SNIPERRIFLE",
            "WEAPON_HEAVYSNIPER",
            "WEAPON_HEAVYSNIPER_MK2",
            "WEAPON_MARKSMANRIFLE",
            "WEAPON_MARKSMANRIFLE_MK2",
        ] {
            assert!(is_scoped_rifle(joaat(name)), "{name}");
        }
        assert!(is_scoped_rifle(0x26ce_0483), "the rifle seen zooming in play");
        assert!(is_scoped_rifle(0xfe6c_6c73), "SM-69 Sniper");
        for name in ["WEAPON_UNARMED", "WEAPON_PISTOL", "WEAPON_CARBINERIFLE", "WEAPON_PRECISIONRIFLE"] {
            assert!(!is_scoped_rifle(joaat(name)), "{name}");
        }
    }

    #[test]
    fn equipped_weapon_hash_detects_unarmed_and_pistol() {
        let mut arena = vec![0u8; PED_COMP_POOLS + 16];
        let mut player = vec![0u8; 0x100];
        player[0x30] = ENTITY_TYPE_PED;
        let ped_idx = 1usize;
        let ped_handle = 0x0046_0000 | ped_idx as u32;
        write_u32(&mut player, 0x9c, ped_handle);

        let stride = PED_COMP_WEAPON + 2;
        let mut comp_map = vec![0xffffu16; (ped_idx + 1) * stride];
        comp_map[ped_idx * stride + PED_COMP_WEAPON] = 0;

        let elem_size = 0x1930usize;
        let mut comp_pool = vec![0u8; elem_size];
        write_u32(&mut comp_pool, PED_WEAPON_HASH_OFF as usize, WEAPON_UNARMED_HASH);

        let mut pools = vec![0u64; stride * 2];
        pools[PED_COMP_WEAPON * 2] = comp_pool.as_ptr() as u64;
        pools[PED_COMP_WEAPON * 2 + 1] = elem_size as u64;

        write_u64(&mut arena, LOCAL_PLAYER, player.as_ptr() as u64);
        write_u32(&mut arena, PED_COMP_STRIDE, stride as u32);
        write_u64(&mut arena, PED_COMP_MAP, comp_map.as_ptr() as u64);
        write_u64(&mut arena, PED_COMP_POOLS, pools.as_ptr() as u64);

        let base = arena.as_ptr() as usize;
        // SAFETY: `arena` covers all `.data` globals read by `equipped_weapon_hash_in`.
        unsafe {
            assert_eq!(equipped_weapon_hash_in(base), Some(WEAPON_UNARMED_HASH));
            write_u32(&mut comp_pool, PED_WEAPON_HASH_OFF as usize, 0xd5dc_4865);
            assert_eq!(equipped_weapon_hash_in(base), Some(0xd5dc_4865));
        }
    }

    #[test]
    fn desired_engine_scheme_respects_preset_on_mnk_and_restores_saved_on_pad() {
        assert_eq!(desired_engine_scheme(ControlScheme::Default, true, true), 1);
        assert_eq!(desired_engine_scheme(ControlScheme::Classic, true, true), 1);
        assert_eq!(desired_engine_scheme(ControlScheme::LeftHanded, true, true), 1);
        assert_eq!(desired_engine_scheme(ControlScheme::Default, true, false), 0);
        assert_eq!(desired_engine_scheme(ControlScheme::Classic, true, false), 0);
        assert_eq!(desired_engine_scheme(ControlScheme::LeftHanded, true, false), 0);
        assert_eq!(desired_engine_scheme(ControlScheme::Default, false, true), 0);
        assert_eq!(desired_engine_scheme(ControlScheme::Classic, false, true), 1);
        assert_eq!(desired_engine_scheme(ControlScheme::LeftHanded, false, true), 2);
    }

    #[test]
    fn wheelchair_model_is_treated_as_non_drivable() {
        let mut model_info = vec![0u8; 0x200];
        model_info[0x99] = MODEL_TYPE_VEHICLE;
        write_u32(&mut model_info, VEH_MODEL_NAME_HASH_OFF as usize, VEH_HASH_WHEELCHAIR);
        let mut veh = vec![0u8; 0x100];
        write_u64(&mut veh, 0x20, model_info.as_ptr() as u64);
        // SAFETY: `veh` and `model_info` cover all read offsets.
        unsafe {
            assert!(is_non_drivable_vehicle(veh.as_ptr() as u64));
            write_u32(&mut model_info, VEH_MODEL_NAME_HASH_OFF as usize, 0x1234_5678);
            assert!(!is_non_drivable_vehicle(veh.as_ptr() as u64));
        }
    }

    #[test]
    fn minigame_input_active_matches_keypad_inputs_and_ignores_walking_or_cutscene() {
        assert!(is_diegetic_minigame_inputs([true, true, true, true, false, false]));
        assert!(is_diegetic_minigame_inputs([true, true, true, false, false, false]));
        assert!(!is_diegetic_minigame_inputs([false, false, false, false, false, false]));
        assert!(!is_diegetic_minigame_inputs([true, true, true, true, true, false]));
        assert!(!is_diegetic_minigame_inputs([true, false, true, true, false, false]));

        let mut arena = vec![0u8; PLAYER_CONTROL + CONTROL_INIT_SELF_OFF + 8];
        let mut inputs = vec![0u8; 6 * CONTROL_INPUT_STRIDE];
        let hashes = [
            INPUT_MINIGAME_ACTION,
            INPUT_MINIGAME_QUIT,
            INPUT_MINIGAME_MOVE_LR,
            INPUT_MINIGAME_MOVE_UD,
            INPUT_MOVE_LR,
            INPUT_MOVE_UD,
        ];
        for (i, &h) in hashes.iter().enumerate() {
            write_u32(&mut inputs, i * CONTROL_INPUT_STRIDE + CONTROL_INPUT_HASH_OFF as usize, h);
        }
        let base = arena.as_ptr() as usize;
        let pctrl = base + PLAYER_CONTROL;
        write_u64(&mut arena, PLAYER_CONTROL + CONTROL_INIT_SELF_OFF, pctrl as u64);
        write_u32(&mut arena, PLAYER_CONTROL + CONTROL_INPUT_COUNT_OFF, hashes.len() as u32);
        write_u64(&mut arena, PLAYER_CONTROL + CONTROL_INPUT_ARR_OFF, inputs.as_ptr() as u64);

        let set_enabled = |buf: &mut [u8], idx: usize, on: bool| {
            buf[idx * CONTROL_INPUT_STRIDE + CONTROL_INPUT_FLAGS_OFF as usize] =
                if on { CONTROL_INPUT_ENABLED_BIT } else { 0 };
        };
        let mut cache = ControlInputCache::new(MINIGAME_INPUT_HASHES);
        // SAFETY: `arena` and `inputs` cover all offsets read by `minigame_input_active_in`.
        unsafe {
            set_enabled(&mut inputs, 4, true);
            set_enabled(&mut inputs, 5, true);
            assert!(!minigame_input_active_in(base, &mut cache));

            for i in 0..4 {
                set_enabled(&mut inputs, i, true);
            }
            assert!(!minigame_input_active_in(base, &mut cache));

            set_enabled(&mut inputs, 4, false);
            set_enabled(&mut inputs, 5, false);
            assert!(minigame_input_active_in(base, &mut cache));

            set_enabled(&mut inputs, 0, false);
            assert!(!minigame_input_active_in(base, &mut cache));
        }
    }

    #[test]
    fn loadout_prompt_classification_separates_loadout_from_ground_pickups() {
        let hud = |p: &str, s: &str, tok: &str| vec![(p.to_string(), s.to_string(), tok.to_string())];
        assert!(classify_prompt_context(&hud("Open Loadout", "", "INPUTHC_0xac4bd4f1"), &[], &[]));
        assert!(classify_prompt_context(&hud("Open Loadout", "", "INPUTHC_0x12345678"), &[], &[]));
        assert!(classify_prompt_context(&hud("Manage Loadout", "Trunk", "INPUTHC_0x00000001"), &[], &[]));
        assert!(classify_prompt_context(&hud("Open", "", "INPUTHC_0xac4bd4f1"), &[], &[]));
        assert!(!classify_prompt_context(
            &hud("Pick Up Basketball", "", "INPUTHC_0xe6360a8e"),
            &[],
            &[INTERACTION_LOADOUT]
        ));
        assert!(!classify_prompt_context(
            &hud("Swap Carbine", "", "INPUTHC_0x412417a4"),
            &[],
            &[INTERACTION_LOADOUT]
        ));
        assert!(classify_prompt_context(&[], &[("Loadout".to_string(), GXT_LOADOUT)], &[]));
        assert!(classify_prompt_context(&[], &[("Ausrüstung".to_string(), GXT_LOADOUT)], &[]));
        assert!(classify_prompt_context(&[], &[], &[INTERACTION_LOADOUT]));
        assert!(classify_prompt_context(&[], &[("".to_string(), GXT_LOADOUT)], &[]));
        assert!(!classify_prompt_context(
            &[],
            &[("Pistol".to_string(), 0)],
            &[0x35bf_351f, 0xf64c_9087]
        ));
        assert!(!classify_prompt_context(&hud("Pick Up", "", "INPUTHC_0x12345678"), &[("Pick Up".to_string(), 0)], &[]));
    }

    #[test]
    fn forced_default_scheme_overrides_saved_classic_scheme() {
        assert_eq!(
            control_scheme_from_forced(ControlScheme::Default.as_u32(), Some(ControlScheme::Classic)),
            Some(ControlScheme::Default)
        );
        assert_eq!(
            control_scheme_from_forced(ControlScheme::Classic.as_u32(), Some(ControlScheme::Default)),
            Some(ControlScheme::Classic)
        );
        assert_eq!(
            control_scheme_from_forced(ENGINE_SCHEME_UNFORCED, Some(ControlScheme::LeftHanded)),
            Some(ControlScheme::LeftHanded)
        );
    }
}
