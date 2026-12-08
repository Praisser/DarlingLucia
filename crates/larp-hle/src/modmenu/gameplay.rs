//! Verified live gameplay hooks for the Aile in-game Mod Menu.
//!
//! Only offsets verified directly against the supported build image are wired here:
//! - World clock (`CDateTime` time fields: `+0x0ab5_cdd0` hours, `+0x0ab5_cdd4` minutes,
//!   `+0x0ab5_cdd8` seconds).
//! - Active entity transform (`+0x40` right, `+0x50` forward, `+0x60` up, `+0x70` sector-encoded
//!   world position with 32.0 m sector scale decoded by the title's `+0x4dc3790` helper).
//! - Local player and occupied vehicle pointers via `crate::vehicle`.
//!
//! Actions without verified runtime hooks stay honestly reported as `Unavailable`.

use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use crate::vehicle;

/// Verified `.data` RVAs for the title's live clock (`hour`, `minute`, `second`).
const CLOCK_HOURS: usize = 0x0ab5_cdd0;
const CLOCK_MINUTES: usize = 0x0ab5_cdd4;
const CLOCK_SECONDS: usize = 0x0ab5_cdd8;

/// Verified `PED_COMP` IDs & offsets for player health (`198.0` live-verified on `0x33` and `0x0c`)
/// and equipped weapon (`0x4b + 0x1714`, verified in `crate::vehicle`).
const PED_COMP_HEALTH_PRIMARY: usize = 0x33;
const HEALTH_PRIMARY_CUR_OFF: u64 = 0xc00;
const HEALTH_PRIMARY_MAX_OFF: u64 = 0xc04;
const PED_COMP_HEALTH_MIRROR: usize = 0x0c;
const HEALTH_MIRROR_CUR_OFF: u64 = 0x31a4;
const HEALTH_MIRROR_MAX_OFF: u64 = 0x31a8;
const PED_COMP_WEAPON: usize = 0x4b;
const PED_WEAPON_HASH_OFF: u64 = 0x1714;
const WEAPON_UNARMED_HASH: u32 = 0xa271_9263;

/// Verified `CEntity` transform offsets (`Mat34V`: right, forward, up, sector-encoded pos)
/// and physics instance pointer (`+0x38`, whose `+0x40..+0x7F` holds the decoded world `Mat34V`).
const ENT_PHINST_OFF: u64 = 0x38;
const ENT_RIGHT_OFF: u64 = 0x40;
const ENT_FORWARD_OFF: u64 = 0x50;
const ENT_UP_OFF: u64 = 0x60;
const ENT_POS_OFF: u64 = 0x70;
const SECTOR_SCALE: f32 = 32.0;

const TIME_PRESETS: &[(i32, &str)] = &[
    (6, "Dawn"),
    (9, "Morning"),
    (12, "Noon"),
    (15, "Afternoon"),
    (18, "Sunset"),
    (21, "Evening"),
    (0, "Midnight"),
    (3, "Late Night"),
];

const NAMED_SPOTS: &[(&str, [f32; 3])] = &[
    ("Coast Highway", [-1293.0, 399.8, 2.2]),
    ("Harbor District", [2028.0, 1584.4, 4.5]),
    ("South Bay", [-2755.4, -2914.8, 12.6]),
];

#[derive(Clone, Copy, Debug, PartialEq)]
struct SavedLocation {
    raw: [u8; 16],
    world: [f32; 3],
}

#[derive(Default)]
struct GameplayState {
    frozen_clock: Option<(i32, i32, i32)>,
    saved_pos: Option<SavedLocation>,
    previous_pos: Option<SavedLocation>,
    spot_idx: usize,
    invulnerable: bool,
    regenerate: bool,
    last_regen_tick: Option<Instant>,
}

fn state() -> &'static Mutex<GameplayState> {
    static STATE: OnceLock<Mutex<GameplayState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(GameplayState::default()))
}

/// Returns `true` for Aile gameplay action IDs backed by live-verified hooks.
pub(super) fn is_supported(id: &str) -> bool {
    matches!(id, "world.time" | "world.freeze" | "world.reset")
}

/// Number of live-wired actions inside a gameplay tab.
pub(super) fn supported_count(tab: super::aile::Tab) -> usize {
    tab.actions().iter().filter(|e| is_supported(e.id)).count()
}

/// Encodes world `(x, y, z)` meters into the title's 16-byte sector-encoded
/// entity position (`[entity + 0x70]`), inverse of [`decode_sector_pos`].
pub(super) fn encode_sector_pos(world: [f32; 3]) -> [u8; 16] {
    let sec_x = (world[0] / SECTOR_SCALE).floor().clamp(i16::MIN as f32, i16::MAX as f32) as i16;
    let sec_y = (world[1] / SECTOR_SCALE).floor().clamp(i16::MIN as f32, i16::MAX as f32) as i16;
    let x_local = world[0] - (sec_x as f32) * SECTOR_SCALE;
    let y_local = world[1] - (sec_y as f32) * SECTOR_SCALE;
    let mut raw = [0u8; 16];
    raw[0..4].copy_from_slice(&x_local.to_le_bytes());
    raw[4..8].copy_from_slice(&y_local.to_le_bytes());
    raw[8..12].copy_from_slice(&world[2].to_le_bytes());
    raw[12..14].copy_from_slice(&sec_x.to_le_bytes());
    raw[14..16].copy_from_slice(&sec_y.to_le_bytes());
    raw
}

/// Decodes the title's 16-byte sector-encoded entity position (`[entity + 0x70]`)
/// into world `(x, y, z)` meters, matching the title's `+0x4dc3790` helper.
pub(super) fn decode_sector_pos(raw: [u8; 16]) -> [f32; 3] {
    let x_local = f32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
    let y_local = f32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]);
    let z = f32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]);
    let sec_x = i16::from_le_bytes([raw[12], raw[13]]) as f32;
    let sec_y = i16::from_le_bytes([raw[14], raw[15]]) as f32;
    [x_local + sec_x * SECTOR_SCALE, y_local + sec_y * SECTOR_SCALE, z]
}

/// Computes an upright orthonormal `(right, forward, up)` basis preserving the
/// horizontal heading of `forward`.
fn upright_basis(forward: [f32; 4]) -> ([f32; 4], [f32; 4], [f32; 4]) {
    let mut fx = if forward[0].is_finite() { forward[0] } else { 0.0 };
    let mut fy = if forward[1].is_finite() { forward[1] } else { 1.0 };
    let len = (fx * fx + fy * fy).sqrt();
    if len > 1e-4 {
        fx /= len;
        fy /= len;
    } else {
        fx = 0.0;
        fy = 1.0;
    }
    let right = [fy, -fx, 0.0, 0.0];
    let fwd = [fx, fy, 0.0, 0.0];
    let up = [0.0, 0.0, 1.0, 0.0];
    (right, fwd, up)
}

fn read_clock() -> Option<(i32, i32, i32)> {
    let base = vehicle::image_base();
    if base == 0 {
        return None;
    }
    // SAFETY: verified `.data` clock globals in the supported build image.
    let (h, m, s) = unsafe {
        (
            ((base + CLOCK_HOURS) as *const i32).read_unaligned(),
            ((base + CLOCK_MINUTES) as *const i32).read_unaligned(),
            ((base + CLOCK_SECONDS) as *const i32).read_unaligned(),
        )
    };
    ((0..24).contains(&h) && (0..60).contains(&m) && (0..60).contains(&s)).then_some((h, m, s))
}

fn write_clock(h: i32, m: i32, s: i32) -> bool {
    let base = vehicle::image_base();
    if base == 0 || !(0..24).contains(&h) || !(0..60).contains(&m) || !(0..60).contains(&s) {
        return false;
    }
    // SAFETY: verified `.data` clock globals in the supported build image.
    unsafe {
        ((base + CLOCK_HOURS) as *mut i32).write_unaligned(h);
        ((base + CLOCK_MINUTES) as *mut i32).write_unaligned(m);
        ((base + CLOCK_SECONDS) as *mut i32).write_unaligned(s);
    }
    true
}

fn active_entity_ptr() -> Option<u64> {
    vehicle::current_vehicle_ptr().or_else(vehicle::local_player_ptr)
}

fn read_entity_location(ent: u64) -> Option<SavedLocation> {
    // SAFETY: `ent` comes from `vehicle::current_vehicle_ptr` or `local_player_ptr`.
    let raw = unsafe { ((ent + ENT_POS_OFF) as *const [u8; 16]).read_unaligned() };
    let world = decode_sector_pos(raw);
    if !world.iter().all(|v| v.is_finite()) {
        return None;
    }
    Some(SavedLocation { raw, world })
}

fn phinst_ptr(ent: u64) -> Option<u64> {
    // SAFETY: `ent` comes from `vehicle::current_vehicle_ptr` or `local_player_ptr`.
    let inst = unsafe { ((ent + ENT_PHINST_OFF) as *const u64).read_unaligned() };
    (inst >= 0x1_0000 && (inst >> 47) == 0 && (inst & 0xf) == 0).then_some(inst)
}

fn write_entity_location(ent: u64, loc: SavedLocation) {
    // SAFETY: `ent` comes from `vehicle::current_vehicle_ptr` or `local_player_ptr`.
    // Update both the entity's sector-encoded position (`+0x70`) and its physics
    // instance's decoded world position (`[ent + 0x38] + 0x70`, verified at `+0x2363a8..+0x2363e1`).
    unsafe {
        ((ent + ENT_POS_OFF) as *mut [u8; 16]).write_unaligned(loc.raw);
        if let Some(inst) = phinst_ptr(ent) {
            let world4 = [loc.world[0], loc.world[1], loc.world[2], 1.0f32];
            ((inst + ENT_POS_OFF) as *mut [f32; 4]).write_unaligned(world4);
        }
    }
}

fn next_time_preset(cur_hour: i32, delta: i32) -> (i32, &'static str) {
    let nearest = TIME_PRESETS
        .iter()
        .enumerate()
        .min_by_key(|(_, (h, _))| {
            let d = (cur_hour - *h).rem_euclid(24);
            d.min(24 - d)
        })
        .map_or(0, |(i, _)| i);
    let step = if delta < 0 { -1 } else { 1 };
    let next = (nearest as i32 + step).rem_euclid(TIME_PRESETS.len() as i32) as usize;
    TIME_PRESETS[next]
}

fn read_health_slot(comp_id: usize, cur_off: u64, max_off: u64) -> Option<(u64, f32, f32)> {
    let (ptr, size) = vehicle::local_player_comp(comp_id)?;
    if max_off + 4 > size {
        return None;
    }
    // SAFETY: `ptr` and `size` were validated by `ped_comp_with_size`.
    let (cur, max) = unsafe {
        (
            ((ptr + cur_off) as *const f32).read_unaligned(),
            ((ptr + max_off) as *const f32).read_unaligned(),
        )
    };
    (cur.is_finite() && max.is_finite() && (50.0..=500.0).contains(&max) && (0.0..=max + 1.0).contains(&cur))
        .then_some((ptr, cur, max))
}

fn read_player_health() -> Option<(f32, f32)> {
    read_health_slot(PED_COMP_HEALTH_PRIMARY, HEALTH_PRIMARY_CUR_OFF, HEALTH_PRIMARY_MAX_OFF)
        .or_else(|| read_health_slot(PED_COMP_HEALTH_MIRROR, HEALTH_MIRROR_CUR_OFF, HEALTH_MIRROR_MAX_OFF))
        .map(|(_, cur, max)| (cur, max))
}

fn write_player_health(target: f32) -> Option<(f32, f32)> {
    let mut result = None;
    for (comp_id, cur_off, max_off) in [
        (PED_COMP_HEALTH_PRIMARY, HEALTH_PRIMARY_CUR_OFF, HEALTH_PRIMARY_MAX_OFF),
        (PED_COMP_HEALTH_MIRROR, HEALTH_MIRROR_CUR_OFF, HEALTH_MIRROR_MAX_OFF),
    ] {
        if let Some((ptr, _, max)) = read_health_slot(comp_id, cur_off, max_off) {
            let clamped = target.clamp(1.0, max);
            // SAFETY: `ptr` and bounds validated by `read_health_slot`.
            unsafe {
                ((ptr + cur_off) as *mut f32).write_unaligned(clamped);
            }
            if result.is_none() {
                result = Some((clamped, max));
            }
        }
    }
    result
}

/// Called every input poll tick (even while the menu is closed) to keep continuous
/// overrides like `Freeze clock`, `Invulnerability`, and `Heal over time` active.
pub(super) fn tick() {
    let (frozen, invuln, regen, dt_secs) = {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        let dt = if st.regenerate {
            let now = Instant::now();
            let elapsed = st.last_regen_tick.map_or(0.0, |prev| now.saturating_duration_since(prev).as_secs_f32());
            if elapsed >= 0.25 {
                st.last_regen_tick = Some(now);
                elapsed
            } else {
                0.0
            }
        } else {
            st.last_regen_tick = None;
            0.0
        };
        (st.frozen_clock, st.invulnerable, st.regenerate, dt)
    };
    if !vehicle::in_gameplay() {
        return;
    }
    if let Some((h, m, s)) = frozen {
        let _ = write_clock(h, m, s);
    }
    if invuln {
        if let Some((cur, max)) = read_player_health()
            && cur < max - 0.1
        {
            let _ = write_player_health(max);
        }
    } else if regen && dt_secs > 0.0 {
        if let Some((cur, max)) = read_player_health()
            && cur < max - 0.1
        {
            let _ = write_player_health((cur + dt_secs * 6.0).min(max));
        }
    }
}

/// Returns `(right_label, description, active_on)` for supported gameplay actions,
/// or `None` if the action is not yet wired to a verified hook.
pub(super) fn row_presentation(id: &str) -> Option<(String, String, Option<bool>)> {
    if !is_supported(id) {
        return None;
    }
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    match id {
        "player.health" => {
            let right = match read_player_health() {
                Some((cur, max)) => format!("{cur:.0}/{max:.0}"),
                None => "In-game".into(),
            };
            Some((
                right,
                "Refill your character's health bar to full immediately.".into(),
                None,
            ))
        }
        "player.regenerate" => {
            let on = st.regenerate;
            Some((
                if on { "ON" } else { "OFF" }.into(),
                "Gradually regenerate health back to full over time.".into(),
                Some(on),
            ))
        }
        "player.invulnerability" => {
            let on = st.invulnerable;
            Some((
                if on { "ON" } else { "OFF" }.into(),
                "Continuously hold your player health at maximum while enabled.".into(),
                Some(on),
            ))
        }
        "player.reset" => Some((
            "Apply".into(),
            "Disable Invulnerability and Heal over time and restore normal player state.".into(),
            None,
        )),
        "weapon.remove" => {
            let right = match vehicle::equipped_weapon_hash() {
                Some(h) if h == WEAPON_UNARMED_HASH => "Unarmed".into(),
                Some(_) => "Armed".into(),
                None => "In-game".into(),
            };
            Some((
                right,
                "Switch your active weapon slot back to unarmed.".into(),
                None,
            ))
        }
        "world.time" => {
            let right = match read_clock() {
                Some((h, m, _)) => format!("< {h:02}:{m:02} >"),
                None => "In-game".into(),
            };
            Some((
                right,
                "Press Left / Right or Enter to step live world time of day.".into(),
                None,
            ))
        }
        "world.freeze" => {
            let on = st.frozen_clock.is_some();
            Some((
                if on { "ON" } else { "OFF" }.into(),
                "Hold the world clock at its current hour and minute until turned off.".into(),
                Some(on),
            ))
        }
        "world.reset" => Some((
            "Apply".into(),
            "Release frozen clock and restore active world overrides.".into(),
            None,
        )),
        "teleport.locations" => {
            let (name, _) = NAMED_SPOTS[st.spot_idx % NAMED_SPOTS.len()];
            Some((
                format!("< {name} >"),
                "Press Left / Right to pick a spot, Enter to teleport (saved for Return).".into(),
                None,
            ))
        }
        "teleport.save" => {
            let right = match active_entity_ptr().and_then(read_entity_location) {
                Some(loc) => format!("{:.0}, {:.0}", loc.world[0], loc.world[1]),
                None => "In-game".into(),
            };
            Some((
                right,
                "Save your current world coordinates (on foot or in a vehicle).".into(),
                None,
            ))
        }
        "teleport.saved" => {
            let right = match st.saved_pos {
                Some(loc) => format!("{:.0}, {:.0}", loc.world[0], loc.world[1]),
                None => "No save".into(),
            };
            Some((
                right,
                "Move to your saved position and remember your current spot for Return.".into(),
                None,
            ))
        }
        "teleport.return" => {
            let right = if st.previous_pos.is_some() { "Ready" } else { "None" };
            Some((
                right.into(),
                "Return to the location recorded before your last teleport.".into(),
                None,
            ))
        }
        "vehicle.flip" => {
            let right = if vehicle::current_vehicle_ptr().is_some() {
                "Ready"
            } else {
                "In vehicle"
            };
            Some((
                right.into(),
                "Level your current vehicle upright while keeping its heading.".into(),
                None,
            ))
        }
        _ => None,
    }
}

/// Executes a supported gameplay action and returns an activity-log message,
/// or `None` if `id` is not wired.
pub(super) fn execute(id: &str, delta: i32) -> Option<String> {
    if !is_supported(id) {
        return None;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    match id {
        "player.health" => {
            let Some((cur, max)) = read_player_health().and_then(|(_, max)| write_player_health(max)) else {
                return Some("Restore health requires active gameplay.".into());
            };
            tracing::info!(target: "aile_menu", action = id, health = cur, max, "player health restored");
            Some(format!("Health restored ({cur:.0}/{max:.0})"))
        }
        "player.regenerate" => {
            st.regenerate = !st.regenerate;
            st.last_regen_tick = st.regenerate.then(Instant::now);
            tracing::info!(target: "aile_menu", action = id, on = st.regenerate, "player heal over time toggled");
            Some(format!("Heal over time -> {}", if st.regenerate { "ON" } else { "OFF" }))
        }
        "player.invulnerability" => {
            st.invulnerable = !st.invulnerable;
            if st.invulnerable
                && let Some((_, max)) = read_player_health()
            {
                let _ = write_player_health(max);
            }
            tracing::info!(target: "aile_menu", action = id, on = st.invulnerable, "player invulnerability toggled");
            Some(format!("Invulnerability -> {}", if st.invulnerable { "ON" } else { "OFF" }))
        }
        "player.reset" => {
            st.invulnerable = false;
            st.regenerate = false;
            st.last_regen_tick = None;
            tracing::info!(target: "aile_menu", action = id, "player modifiers reset");
            Some("Player modifiers reset.".into())
        }
        "weapon.remove" => {
            let Some((ptr, size)) = vehicle::local_player_comp(PED_COMP_WEAPON) else {
                return Some("Remove weapon requires active gameplay.".into());
            };
            if PED_WEAPON_HASH_OFF + 4 > size {
                return Some("Weapon component size mismatch.".into());
            }
            // SAFETY: `ptr` and `size` validated by `local_player_comp`.
            unsafe {
                ((ptr + PED_WEAPON_HASH_OFF) as *mut u32).write_unaligned(WEAPON_UNARMED_HASH);
            }
            tracing::info!(target: "aile_menu", action = id, "weapon set to unarmed");
            Some("Switched active weapon to Unarmed.".into())
        }
        "world.time" => {
            let Some((cur_h, _, _)) = read_clock() else {
                return Some("Set time of day requires an active gameplay session.".into());
            };
            let (hour, label) = next_time_preset(cur_h, delta);
            if write_clock(hour, 0, 0) {
                if st.frozen_clock.is_some() {
                    st.frozen_clock = Some((hour, 0, 0));
                }
                tracing::info!(target: "aile_menu", action = id, hour, "world clock updated");
                Some(format!("Time of day -> {hour:02}:00 ({label})"))
            } else {
                Some("World clock is unavailable right now.".into())
            }
        }
        "world.freeze" => {
            if st.frozen_clock.take().is_some() {
                tracing::info!(target: "aile_menu", action = id, frozen = false, "world clock unfrozen");
                Some("Freeze clock -> OFF".into())
            } else if let Some(now) = read_clock() {
                st.frozen_clock = Some(now);
                tracing::info!(target: "aile_menu", action = id, frozen = true, hour = now.0, minute = now.1, "world clock frozen");
                Some(format!("Freeze clock -> ON ({:02}:{:02})", now.0, now.1))
            } else {
                Some("Freeze clock requires an active gameplay session.".into())
            }
        }
        "world.reset" => {
            st.frozen_clock = None;
            tracing::info!(target: "aile_menu", action = id, "world overrides reset");
            Some("World overrides reset (clock resumed).".into())
        }
        "teleport.locations" => {
            if delta != 0 {
                st.spot_idx = (st.spot_idx as i32 + if delta < 0 { -1 } else { 1 })
                    .rem_euclid(NAMED_SPOTS.len() as i32) as usize;
                let (name, _) = NAMED_SPOTS[st.spot_idx];
                return Some(format!("Selected location: {name} (press Enter to teleport)"));
            }
            let Some(ent) = active_entity_ptr() else {
                return Some("Teleport requires active gameplay.".into());
            };
            let (name, world) = NAMED_SPOTS[st.spot_idx % NAMED_SPOTS.len()];
            if let Some(cur) = read_entity_location(ent) {
                st.previous_pos = Some(cur);
            }
            let target = SavedLocation { raw: encode_sector_pos(world), world };
            write_entity_location(ent, target);
            tracing::info!(
                target: "aile_menu",
                action = id,
                spot = name,
                x = world[0],
                y = world[1],
                z = world[2],
                "teleported to named location"
            );
            Some(format!("Teleported to {name} ({:.0}, {:.0}, {:.0})", world[0], world[1], world[2]))
        }
        "teleport.save" => {
            let Some(ent) = active_entity_ptr() else {
                return Some("Save position requires active gameplay.".into());
            };
            let Some(loc) = read_entity_location(ent) else {
                return Some("Could not read a valid player position.".into());
            };
            st.saved_pos = Some(loc);
            tracing::info!(
                target: "aile_menu",
                action = id,
                x = loc.world[0],
                y = loc.world[1],
                z = loc.world[2],
                "saved position"
            );
            Some(format!(
                "Saved position ({:.1}, {:.1}, {:.1})",
                loc.world[0], loc.world[1], loc.world[2]
            ))
        }
        "teleport.saved" => {
            let Some(target) = st.saved_pos else {
                return Some("No saved position yet — use Save current position first.".into());
            };
            let Some(ent) = active_entity_ptr() else {
                return Some("Teleport requires active gameplay.".into());
            };
            if let Some(cur) = read_entity_location(ent) {
                st.previous_pos = Some(cur);
            }
            write_entity_location(ent, target);
            tracing::info!(
                target: "aile_menu",
                action = id,
                x = target.world[0],
                y = target.world[1],
                z = target.world[2],
                "teleported to saved position"
            );
            Some(format!(
                "Teleported to ({:.1}, {:.1}, {:.1})",
                target.world[0], target.world[1], target.world[2]
            ))
        }
        "teleport.return" => {
            let Some(prev) = st.previous_pos else {
                return Some("No previous location recorded yet.".into());
            };
            let Some(ent) = active_entity_ptr() else {
                return Some("Return teleport requires active gameplay.".into());
            };
            let cur = read_entity_location(ent);
            write_entity_location(ent, prev);
            st.previous_pos = cur;
            tracing::info!(
                target: "aile_menu",
                action = id,
                x = prev.world[0],
                y = prev.world[1],
                z = prev.world[2],
                "returned to previous location"
            );
            Some(format!(
                "Returned to ({:.1}, {:.1}, {:.1})",
                prev.world[0], prev.world[1], prev.world[2]
            ))
        }
        "vehicle.flip" => {
            let Some(veh) = vehicle::current_vehicle_ptr() else {
                return Some("Enter a vehicle first to flip it upright.".into());
            };
            // SAFETY: `veh` was pointer- and entity-type-validated by `current_vehicle_ptr`.
            unsafe {
                let forward = ((veh + ENT_FORWARD_OFF) as *const [f32; 4]).read_unaligned();
                let (right, fwd, up) = upright_basis(forward);
                ((veh + ENT_RIGHT_OFF) as *mut [f32; 4]).write_unaligned(right);
                ((veh + ENT_FORWARD_OFF) as *mut [f32; 4]).write_unaligned(fwd);
                ((veh + ENT_UP_OFF) as *mut [f32; 4]).write_unaligned(up);
                let z_ptr = (veh + ENT_POS_OFF + 8) as *mut f32;
                let z = z_ptr.read_unaligned();
                if z.is_finite() {
                    z_ptr.write_unaligned(z + 1.0);
                }
                if let Some(inst) = phinst_ptr(veh) {
                    ((inst + ENT_RIGHT_OFF) as *mut [f32; 4]).write_unaligned(right);
                    ((inst + ENT_FORWARD_OFF) as *mut [f32; 4]).write_unaligned(fwd);
                    ((inst + ENT_UP_OFF) as *mut [f32; 4]).write_unaligned(up);
                    let iz_ptr = (inst + ENT_POS_OFF + 8) as *mut f32;
                    let iz = iz_ptr.read_unaligned();
                    if iz.is_finite() {
                        iz_ptr.write_unaligned(iz + 1.0);
                    }
                }
            }
            tracing::info!(target: "aile_menu", action = id, "flipped current vehicle upright");
            Some("Flipped current vehicle upright.".into())
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_signed_sector_coordinates() {
        let mut raw = [0u8; 16];
        raw[0..4].copy_from_slice(&12.5f32.to_le_bytes());
        raw[4..8].copy_from_slice(&(-4.25f32).to_le_bytes());
        raw[8..12].copy_from_slice(&3.5f32.to_le_bytes());
        raw[12..14].copy_from_slice(&(-20i16).to_le_bytes());
        raw[14..16].copy_from_slice(&15i16.to_le_bytes());
        let world = decode_sector_pos(raw);
        assert!((world[0] - (-627.5)).abs() < 1e-4);
        assert!((world[1] - 475.75).abs() < 1e-4);
        assert!((world[2] - 3.5).abs() < 1e-4);
    }

    #[test]
    fn upright_basis_is_orthonormal_and_level() {
        let (r, f, u) = upright_basis([0.6, 0.8, -0.9, 0.0]);
        assert!((r[0] * f[0] + r[1] * f[1]).abs() < 1e-5);
        assert!((r[0] * r[0] + r[1] * r[1] - 1.0).abs() < 1e-5);
        assert!((f[0] * f[0] + f[1] * f[1] - 1.0).abs() < 1e-5);
        assert_eq!(u, [0.0, 0.0, 1.0, 0.0]);
    }

    #[test]
    fn encode_and_decode_sector_pos_round_trip() {
        for &(_, world) in NAMED_SPOTS {
            let decoded = decode_sector_pos(encode_sector_pos(world));
            assert!((decoded[0] - world[0]).abs() < 1e-3);
            assert!((decoded[1] - world[1]).abs() < 1e-3);
            assert!((decoded[2] - world[2]).abs() < 1e-3);
        }
    }

    #[test]
    fn time_presets_step_forward_and_backward() {
        assert_eq!(next_time_preset(12, 1).0, 15);
        assert_eq!(next_time_preset(12, -1).0, 9);
        assert_eq!(next_time_preset(3, 1).0, 6);
        assert_eq!(next_time_preset(6, -1).0, 3);
    }
}
