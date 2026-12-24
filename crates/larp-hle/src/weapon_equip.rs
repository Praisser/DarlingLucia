//! Equipping a wheel item directly and reading the player ped's live weapon
//! wheel slots (supported build only).
//!
//! The title keeps holstered/slung sidearms and longarms on ECS component
//! `0x4b` (attach points `ap2`, `ap3`, `ap9`, `ap10`, moving into `ap0` while
//! drawn) and the rest of the active loadout in ECS component `0x26`
//! (`CInventoryItem` children of the `tool` and `other` roots). Slot hotkeys
//! read those live structures and invoke the title's `equip_item` function on
//! the update thread under its recursive lock.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use larp_loader::callhook::{self, Regs};

const EQUIP_ITEM: usize = 0x04aa_3160;
const EQUIP_ITEM_PROLOGUE: [u8; 6] = [0x41, 0x57, 0x41, 0x56, 0x41, 0x54];
const EQUIP_WEAPON_BY_HASH: usize = 0x04aa_2e50;
const EQUIP_WEAPON_BY_HASH_PROLOGUE: [u8; 6] = [0x41, 0x57, 0x41, 0x56, 0x56, 0x57];
const EQUIP_LOCK: usize = 0x0aad_44e0;
const LOCK_TAKE: usize = 0x0000_4b40;
const LOCK_TAKE_PROLOGUE: [u8; 4] = [0x41, 0x57, 0x41, 0x56];
const LOCK_RELEASE: usize = 0x04d9_dab0;
const LOCK_RELEASE_PROLOGUE: [u8; 4] = [0x48, 0x8b, 0x01, 0xff];

const PED_COMP_INVENTORY: usize = 0x26;
const PED_COMP_WEAPON: usize = 0x4b;
const ROOT_IDX_TOOL: usize = 0x098f_78b4;
const ROOT_IDX_OTHER: usize = 0x08ef_ed94;
const WEAPON_ITEM_VTABLE: usize = 0x0639_6a60;

const WEAPON_UNARMED_HASH: u32 = 0xa271_9263;
const UNARMED_SECTOR: u8 = 2;

const SLOT_EXPLOSIVE: u32 = 0x1d27_57a5;
const GROUP_EQUIPMENT: u32 = 0xc715_f939;
const GROUP_MELEE: u32 = 0xd493_21d4;
const GROUP_SIDEARM: u32 = 0x18d5_fa97;
const GROUP_LONGARM: u32 = 0x39d5_c192;
const GROUP_EXPLOSIVE: u32 = 0x5c4c_5883;

const AP_HAND: usize = 0;
const AP_SIDEARM_1: usize = 2;
const AP_SIDEARM_2: usize = 3;
const AP_LONGARM_2: usize = 9;
const AP_LONGARM_1: usize = 10;

const SECTOR_SIDEARM_1: u8 = 0;
const SECTOR_SIDEARM_2: u8 = 1;
const SECTOR_EQUIPMENT: u8 = 3;
const SECTOR_LONGARM_1: u8 = 4;
const SECTOR_MELEE: u8 = 5;
const SECTOR_LONGARM_2: u8 = 6;
const SECTOR_EXPLOSIVE: u8 = 7;

const MEMORY_LIMIT: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WheelItem {
    pub id: [u32; 4],
    pub mode: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LiveWheelSlot {
    pub item: WheelItem,
    pub weapon_hash: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LiveWheelTable {
    pub slots: [Option<LiveWheelSlot>; 8],
    pub in_hand_sector: Option<u8>,
    pub has_unclassified: bool,
}

impl LiveWheelTable {
    pub fn slot(&self, sector: u8) -> Option<LiveWheelSlot> {
        self.slots.get(usize::from(sector)).copied().flatten()
    }

    pub fn sector_for_weapon(&self, weapon: u32) -> Option<u8> {
        if weapon == WEAPON_UNARMED_HASH {
            return Some(UNARMED_SECTOR);
        }
        if let Some(sec) = self.in_hand_sector
            && self.slot(sec).is_some_and(|s| s.weapon_hash == weapon)
        {
            return Some(sec);
        }
        self.slots
            .iter()
            .enumerate()
            .find(|(_, slot)| slot.is_some_and(|s| s.weapon_hash == weapon))
            .map(|(idx, _)| idx as u8)
    }

    pub fn start_sector(&self, in_hand: Option<u32>) -> Option<u8> {
        if in_hand == Some(WEAPON_UNARMED_HASH) {
            return Some(UNARMED_SECTOR);
        }
        self.in_hand_sector.or_else(|| in_hand.and_then(|w| self.sector_for_weapon(w)))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct InvWeapon {
    guid: [u32; 4],
    weapon_hash: u32,
    slot_id: u32,
    flags58: u32,
    class: u32,
    group_hash: u32,
    carry: u32,
}

impl InvWeapon {
    fn is_active(&self) -> bool {
        (self.flags58 & 1) != 0 && self.weapon_hash != WEAPON_UNARMED_HASH
    }

    fn is_sidearm(&self) -> bool {
        self.carry == 2 || self.group_hash == GROUP_SIDEARM
    }

    fn is_longarm(&self) -> bool {
        self.carry == 3 || self.group_hash == GROUP_LONGARM
    }

    fn non_holster_sector(&self) -> Option<u8> {
        if self.weapon_hash == WEAPON_UNARMED_HASH || self.is_sidearm() || self.is_longarm() {
            return None;
        }
        if self.class == 3 || self.slot_id == SLOT_EXPLOSIVE || self.group_hash == GROUP_EXPLOSIVE {
            Some(SECTOR_EXPLOSIVE)
        } else if self.class == 0 || self.group_hash == GROUP_EQUIPMENT {
            Some(SECTOR_EQUIPMENT)
        } else if self.class == 1 || self.carry == 1 || self.group_hash == GROUP_MELEE {
            Some(SECTOR_MELEE)
        } else {
            None
        }
    }
}

#[derive(Debug, Default)]
struct LiveSnapshot {
    ap_guids: [Option<[u32; 4]>; 18],
    items: Vec<InvWeapon>,
}

#[derive(Debug, Default)]
struct LiveSlotMemory {
    home_sectors: Vec<([u32; 4], u8)>,
    recent_equips: Vec<[u32; 4]>,
    modes: Vec<([u32; 4], u32)>,
}

impl LiveSlotMemory {
    const fn new() -> Self {
        Self { home_sectors: Vec::new(), recent_equips: Vec::new(), modes: Vec::new() }
    }

    fn set_home(&mut self, guid: [u32; 4], sector: u8) {
        if let Some(entry) = self.home_sectors.iter_mut().find(|(g, _)| *g == guid) {
            entry.1 = sector;
            return;
        }
        if self.home_sectors.len() >= MEMORY_LIMIT {
            self.home_sectors.remove(0);
        }
        self.home_sectors.push((guid, sector));
    }

    fn home_of(&self, guid: [u32; 4]) -> Option<u8> {
        self.home_sectors.iter().find(|&&(g, _)| g == guid).map(|&(_, s)| s)
    }

    fn record_equip(&mut self, internal_guid: [u32; 4], mode: u32) {
        self.recent_equips.retain(|&g| g != internal_guid);
        self.recent_equips.push(internal_guid);
        if self.recent_equips.len() > MEMORY_LIMIT {
            self.recent_equips.remove(0);
        }
        if let Some(entry) = self.modes.iter_mut().find(|(g, _)| *g == internal_guid) {
            entry.1 = mode;
        } else {
            if self.modes.len() >= MEMORY_LIMIT {
                self.modes.remove(0);
            }
            self.modes.push((internal_guid, mode));
        }
    }

    fn recent_rank(&self, guid: [u32; 4]) -> Option<usize> {
        self.recent_equips.iter().rposition(|&g| g == guid)
    }

    fn mode_for(&self, guid: [u32; 4]) -> u32 {
        self.modes.iter().find(|&&(g, _)| g == guid).map_or(1, |&(_, m)| m)
    }
}

static BASE: AtomicUsize = AtomicUsize::new(0);
static HOOKED: AtomicBool = AtomicBool::new(false);
static EQUIP_BY_HASH_OK: AtomicBool = AtomicBool::new(false);
static TICK_HOOKED: AtomicBool = AtomicBool::new(false);
static IN_HOTKEY_EQUIP: AtomicBool = AtomicBool::new(false);
static PENDING: Mutex<Option<WheelItem>> = Mutex::new(None);
static PENDING_UNARMED: AtomicBool = AtomicBool::new(false);
static MEMORY: Mutex<LiveSlotMemory> = Mutex::new(LiveSlotMemory::new());
static CACHED_TABLE: Mutex<Option<LiveWheelTable>> = Mutex::new(None);

fn ptr_ok(at: u64) -> bool {
    at >= 0x1_0000 && (at >> 47) == 0
}

fn swap_guid_words(g: [u32; 4]) -> [u32; 4] {
    [g[1], g[0], g[3], g[2]]
}

struct HotkeyEquipGuard;

impl Drop for HotkeyEquipGuard {
    fn drop(&mut self) {
        IN_HOTKEY_EQUIP.store(false, Ordering::Release);
    }
}

pub fn tick_hooked() {
    TICK_HOOKED.store(true, Ordering::Release);
}

/// Places the entry hook.
///
/// # Safety
/// `base` is the supported build's mapped image and no title thread runs yet.
pub unsafe fn install(base: usize) {
    let bytes = |rva: usize, n: usize| {
        // SAFETY: the caller's promise: the image is mapped.
        unsafe { std::slice::from_raw_parts((base + rva) as *const u8, n) }.to_vec()
    };
    if bytes(LOCK_TAKE, 4) != LOCK_TAKE_PROLOGUE || bytes(LOCK_RELEASE, 4) != LOCK_RELEASE_PROLOGUE {
        tracing::warn!("weapon wheel: the equip lock differs; slot hotkeys do nothing");
        return;
    }
    // SAFETY: the caller's promise; the prologue is checked.
    match unsafe { callhook::hook_entry(base + EQUIP_ITEM, &EQUIP_ITEM_PROLOGUE, on_equip) } {
        Ok(()) => {
            BASE.store(base, Ordering::Release);
            HOOKED.store(true, Ordering::Release);
            if bytes(EQUIP_WEAPON_BY_HASH, 6) == EQUIP_WEAPON_BY_HASH_PROLOGUE {
                EQUIP_BY_HASH_OK.store(true, Ordering::Release);
            }
        }
        Err(e) => tracing::warn!(error = %e, "weapon wheel: equip hook not placed; slot hotkeys do nothing"),
    }
}

pub fn available() -> bool {
    HOOKED.load(Ordering::Acquire) && TICK_HOOKED.load(Ordering::Acquire)
}

pub fn unarmed_available() -> bool {
    available() && EQUIP_BY_HASH_OK.load(Ordering::Acquire)
}

pub fn request(item: WheelItem) {
    PENDING_UNARMED.store(false, Ordering::Release);
    *PENDING.lock().unwrap_or_else(|e| e.into_inner()) = Some(item);
}

pub fn request_unarmed() {
    *PENDING.lock().unwrap_or_else(|e| e.into_inner()) = None;
    PENDING_UNARMED.store(true, Ordering::Release);
}

pub fn clear_pending() {
    PENDING_UNARMED.store(false, Ordering::Release);
    *PENDING.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

unsafe extern "C" fn on_equip(regs: *mut Regs) {
    if IN_HOTKEY_EQUIP.load(Ordering::Acquire) {
        return;
    }
    // SAFETY: the thunk passes its saved registers.
    let r = unsafe { *regs };
    if !ptr_ok(r.rdx) {
        return;
    }
    let Some(player) = crate::vehicle::local_player_ped() else {
        return;
    };
    if r.rcx != player {
        return;
    }
    // SAFETY: as above; only the field's address is taken.
    let stack = unsafe { std::ptr::addr_of!((*regs).ret) } as *const u64;
    // SAFETY: `rdx` points to the 16-byte script item ID and the seventh
    // argument sits on the caller's stack past the return address and shadow space.
    let (id, mode) = unsafe { ((r.rdx as *const [u32; 4]).read_unaligned(), stack.add(7).read() as u32) };
    if crate::vehicle::seat() == crate::vehicle::Seat::None {
        let internal = swap_guid_words(id);
        MEMORY.lock().unwrap_or_else(|e| e.into_inner()).record_equip(internal, mode);
    }
    if crate::mousehook::log_hud() {
        tracing::info!("weapon wheel: the title equips {id:x?} mode {mode}");
    }
}

unsafe fn read_inv_weapon(base: usize, item: u64) -> Option<InvWeapon> {
    if !ptr_ok(item) {
        return None;
    }
    unsafe {
        let vtbl = (item as *const u64).read_unaligned();
        if vtbl != (base + WEAPON_ITEM_VTABLE) as u64 {
            return None;
        }
        let guid = ((item + 0x20) as *const [u32; 4]).read_unaligned();
        if guid == [0; 4] {
            return None;
        }
        let slot_id = ((item + 0x40) as *const u32).read_unaligned();
        let flags58 = ((item + 0x58) as *const u32).read_unaligned();
        let wd = ((item + 0x78) as *const u64).read_unaligned();
        let wdesc = if ptr_ok(wd) { ((wd + 0x28) as *const u64).read_unaligned() } else { 0 };
        if !ptr_ok(wdesc) {
            return None;
        }
        let weapon_hash = ((wdesc + 0x20) as *const u32).read_unaligned();
        let wi = ((wdesc + 0x10) as *const u64).read_unaligned();
        let (class, group_hash, carry) = if ptr_ok(wi) {
            (
                ((wi + 0x28) as *const u32).read_unaligned(),
                ((wi + 0x2c) as *const u32).read_unaligned(),
                ((wi + 0x30) as *const u32).read_unaligned(),
            )
        } else {
            (u32::MAX, 0, 0)
        };
        Some(InvWeapon { guid, weapon_hash, slot_id, flags58, class, group_hash, carry })
    }
}

fn capture_live_snapshot() -> Option<LiveSnapshot> {
    let mut snap = LiveSnapshot::default();
    let (_, comp4b, size4b) = crate::vehicle::ped_comp_ptr(PED_COMP_WEAPON)?;
    let (base, comp26, size26) = crate::vehicle::ped_comp_ptr(PED_COMP_INVENTORY)?;
    if size4b < 0x1920 || size26 < 0x20 {
        return None;
    }
    unsafe {
        let slots_ptr = ((comp4b + 0x1488) as *const u64).read_unaligned();
        let slots_cnt = ((comp4b + 0x1490) as *const u16).read_unaligned() as usize;
        if ptr_ok(slots_ptr) && slots_cnt <= 64 {
            for ap in 0..snap.ap_guids.len() {
                let idx = ((comp4b + 0x1498 + ap as u64) as *const u8).read() as usize;
                if idx < slots_cnt {
                    let slot = ((slots_ptr + (idx * 8) as u64) as *const u64).read_unaligned();
                    if ptr_ok(slot) {
                        let guid = ((slot + 0x08) as *const [u32; 4]).read_unaligned();
                        if guid != [0; 4] {
                            snap.ap_guids[ap] = Some(guid);
                        }
                    }
                }
            }
        }
        let inv = ((comp26 + 0x18) as *const u64).read_unaligned();
        if !ptr_ok(inv) {
            return None;
        }
        let tool_idx = ((base + ROOT_IDX_TOOL) as *const u8).read() as usize;
        let other_idx = ((base + ROOT_IDX_OTHER) as *const u8).read() as usize;
        for root_idx in [tool_idx, other_idx] {
            if root_idx >= 36 {
                continue;
            }
            let root = ((inv + 0x70 + (root_idx * 8) as u64) as *const u64).read_unaligned();
            if !ptr_ok(root) {
                continue;
            }
            if let Some(w) = read_inv_weapon(base, root) {
                snap.items.push(w);
            }
            let ch_cnt = ((root + 0x10) as *const u16).read_unaligned() as usize;
            let ch_ptr = ((root + 0x08) as *const u64).read_unaligned();
            if ptr_ok(ch_ptr) && ch_cnt <= 256 {
                for i in 0..ch_cnt {
                    let child = ((ch_ptr + (i * 8) as u64) as *const u64).read_unaligned();
                    if let Some(w) = read_inv_weapon(base, child) {
                        snap.items.push(w);
                    }
                }
            }
        }
    }
    Some(snap)
}

fn resolve_live_table(snap: &LiveSnapshot, mem: &mut LiveSlotMemory) -> LiveWheelTable {
    let mut table = LiveWheelTable::default();
    let find_item = |guid: [u32; 4]| snap.items.iter().find(|w| w.guid == guid).copied();
    let make_slot = |guid: [u32; 4], weapon_hash: u32, mem: &LiveSlotMemory| LiveWheelSlot {
        item: WheelItem { id: swap_guid_words(guid), mode: mem.mode_for(guid) },
        weapon_hash,
    };

    for (ap, sector) in [
        (AP_SIDEARM_1, SECTOR_SIDEARM_1),
        (AP_SIDEARM_2, SECTOR_SIDEARM_2),
        (AP_LONGARM_1, SECTOR_LONGARM_1),
        (AP_LONGARM_2, SECTOR_LONGARM_2),
    ] {
        if let Some(guid) = snap.ap_guids[ap] {
            let weapon_hash = find_item(guid).map_or(0, |w| w.weapon_hash);
            if weapon_hash != WEAPON_UNARMED_HASH {
                mem.set_home(guid, sector);
                table.slots[usize::from(sector)] = Some(make_slot(guid, weapon_hash, mem));
            }
        }
    }

    let hand_guid = snap.ap_guids[AP_HAND];
    if let Some(guid) = hand_guid
        && let Some(item) = find_item(guid)
    {
        if item.weapon_hash == WEAPON_UNARMED_HASH {
            table.in_hand_sector = Some(UNARMED_SECTOR);
        } else if item.is_sidearm() {
            let sec = if table.slots[usize::from(SECTOR_SIDEARM_1)].is_none()
                && table.slots[usize::from(SECTOR_SIDEARM_2)].is_some()
            {
                SECTOR_SIDEARM_1
            } else if table.slots[usize::from(SECTOR_SIDEARM_2)].is_none()
                && table.slots[usize::from(SECTOR_SIDEARM_1)].is_some()
            {
                SECTOR_SIDEARM_2
            } else if let Some(h) = mem.home_of(guid).filter(|&s| s == SECTOR_SIDEARM_1 || s == SECTOR_SIDEARM_2) {
                h
            } else {
                SECTOR_SIDEARM_1
            };
            mem.set_home(guid, sec);
            table.slots[usize::from(sec)] = Some(make_slot(guid, item.weapon_hash, mem));
            table.in_hand_sector = Some(sec);
        } else if item.is_longarm() {
            let sec = if table.slots[usize::from(SECTOR_LONGARM_1)].is_none()
                && table.slots[usize::from(SECTOR_LONGARM_2)].is_some()
            {
                SECTOR_LONGARM_1
            } else if table.slots[usize::from(SECTOR_LONGARM_2)].is_none()
                && table.slots[usize::from(SECTOR_LONGARM_1)].is_some()
            {
                SECTOR_LONGARM_2
            } else if let Some(h) = mem.home_of(guid).filter(|&s| s == SECTOR_LONGARM_1 || s == SECTOR_LONGARM_2) {
                h
            } else {
                SECTOR_LONGARM_2
            };
            mem.set_home(guid, sec);
            table.slots[usize::from(sec)] = Some(make_slot(guid, item.weapon_hash, mem));
            table.in_hand_sector = Some(sec);
        }
    }

    let mut buckets: [Vec<InvWeapon>; 8] = Default::default();
    for &item in &snap.items {
        if !item.is_active() || item.is_sidearm() || item.is_longarm() {
            continue;
        }
        if let Some(sec) = item.non_holster_sector() {
            buckets[usize::from(sec)].push(item);
        } else {
            table.has_unclassified = true;
        }
    }

    for sec in [SECTOR_EQUIPMENT, SECTOR_MELEE, SECTOR_EXPLOSIVE] {
        let candidates = &buckets[usize::from(sec)];
        if candidates.is_empty() {
            continue;
        }
        let chosen = hand_guid
            .and_then(|g| candidates.iter().find(|c| c.guid == g))
            .or_else(|| {
                candidates
                    .iter()
                    .filter_map(|c| mem.recent_rank(c.guid).map(|rank| (rank, c)))
                    .max_by_key(|&(rank, _)| rank)
                    .map(|(_, c)| c)
            })
            .unwrap_or(&candidates[0]);
        table.slots[usize::from(sec)] = Some(make_slot(chosen.guid, chosen.weapon_hash, mem));
        if hand_guid == Some(chosen.guid) {
            table.in_hand_sector = Some(sec);
        }
    }

    if table.in_hand_sector.is_none()
        && let Some(guid) = hand_guid
        && let Some(item) = find_item(guid)
        && let Some(sec) = item.non_holster_sector()
    {
        table.slots[usize::from(sec)] = Some(make_slot(guid, item.weapon_hash, mem));
        table.in_hand_sector = Some(sec);
    }

    table
}

pub fn live_table() -> Option<LiveWheelTable> {
    if !available() {
        return None;
    }
    *CACHED_TABLE.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn on_tick() {
    if available() {
        let next = if crate::vehicle::playing() {
            capture_live_snapshot().map(|snap| {
                let mut mem = MEMORY.lock().unwrap_or_else(|e| e.into_inner());
                resolve_live_table(&snap, &mut mem)
            })
        } else {
            None
        };
        *CACHED_TABLE.lock().unwrap_or_else(|e| e.into_inner()) = next;
    }
    if PENDING_UNARMED.swap(false, Ordering::AcqRel) {
        let base = BASE.load(Ordering::Acquire);
        if base != 0 && EQUIP_BY_HASH_OK.load(Ordering::Acquire) && crate::vehicle::playing() {
            if let Some(ped) = crate::vehicle::local_player_ped() {
                type Lock = unsafe extern "system" fn(usize);
                type EquipHash = unsafe extern "system" fn(u64, u32, u8, u32, u8, u8, u32);
                IN_HOTKEY_EQUIP.store(true, Ordering::Release);
                let _guard = HotkeyEquipGuard;
                // SAFETY: `EQUIP_WEAPON_BY_HASH` and lock prologues were validated at install,
                // and `on_tick` runs on the title update thread.
                unsafe {
                    let take: Lock = std::mem::transmute(base + LOCK_TAKE);
                    let release: Lock = std::mem::transmute(base + LOCK_RELEASE);
                    let equip_hash: EquipHash = std::mem::transmute(base + EQUIP_WEAPON_BY_HASH);
                    take(base + EQUIP_LOCK);
                    equip_hash(ped, WEAPON_UNARMED_HASH, 0, 0, 0, 0, 1);
                    release(base + EQUIP_LOCK);
                }
            }
        }
        return;
    }
    let Some(item) = PENDING.lock().unwrap_or_else(|e| e.into_inner()).take() else {
        return;
    };
    let base = BASE.load(Ordering::Acquire);
    if base == 0 || crate::vehicle::seat() != crate::vehicle::Seat::None {
        return;
    }
    let Some(ped) = crate::vehicle::local_player_ped() else {
        return;
    };
    type Lock = unsafe extern "system" fn(usize);
    type Equip = unsafe extern "system" fn(u64, *const [u32; 4], u8, u32, u8, u8, u32);
    IN_HOTKEY_EQUIP.store(true, Ordering::Release);
    let _guard = HotkeyEquipGuard;
    // SAFETY: the supported build's functions (prologues checked at
    // install), called as the native calls them, on a title thread.
    unsafe {
        let take: Lock = std::mem::transmute(base + LOCK_TAKE);
        let release: Lock = std::mem::transmute(base + LOCK_RELEASE);
        let equip: Equip = std::mem::transmute(base + EQUIP_ITEM);
        take(base + EQUIP_LOCK);
        equip(ped, &item.id, 0, 0, 0, 0, item.mode);
        release(base + EQUIP_LOCK);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inv(
        guid: [u32; 4],
        weapon_hash: u32,
        slot_id: u32,
        flags58: u32,
        class: u32,
        group_hash: u32,
        carry: u32,
    ) -> InvWeapon {
        InvWeapon { guid, weapon_hash, slot_id, flags58, class, group_hash, carry }
    }

    fn full_loadout_snapshot() -> LiveSnapshot {
        let mut snap = LiveSnapshot::default();
        let g_unarmed = [0, 0x8000_0000, 0x95d5_426e, 0x4164_9b64];
        let g_side1 = [0, 0x8000_0000, 0x95ee_e451, 0x4164_9b64];
        let g_side2 = [0, 0x8000_0000, 0xd04e_2cca, 0x5095_5070];
        let g_equip1 = [0, 0x8000_0000, 0x95d5_45b0, 0x4164_9b64];
        let g_equip2 = [0, 0x8000_0000, 0x95d5_45b1, 0x4164_9b64];
        let g_long1 = [0, 0x8000_0000, 0xd0a6_e9ba, 0x7e2c_9ae4];
        let g_melee_off = [0, 0x8000_0000, 0x95ee_e45b, 0x4164_9b64];
        let g_melee_on = [0, 0x8000_0000, 0x4372_959e, 0x65fa_6042];
        let g_long2 = [0, 0x8000_0000, 0x2c26_d1f2, 0x1ca9_3eeb];
        let g_expl = [0, 0x8000_0000, 0xd0a5_3212, 0x7e2c_9ae4];

        snap.ap_guids[AP_HAND] = Some(g_unarmed);
        snap.ap_guids[AP_SIDEARM_1] = Some(g_side1);
        snap.ap_guids[AP_SIDEARM_2] = Some(g_side2);
        snap.ap_guids[AP_LONGARM_2] = Some(g_long2);
        snap.ap_guids[AP_LONGARM_1] = Some(g_long1);

        snap.items = vec![
            inv(g_equip1, 0x39e0_c0cd, 0xc4de_1c03, 0xc000_0003, 0, GROUP_EQUIPMENT, 0),
            inv(g_equip2, 0xe708_5172, 0xc4de_1c03, 0xc000_0003, 0, GROUP_EQUIPMENT, 0),
            inv(g_unarmed, WEAPON_UNARMED_HASH, 0x7a78_c04d, 0, 1, 0xa00f_c1e4, 0),
            inv(g_side1, 0xd5dc_4865, 0x7a78_c04d, 0xc000_0003, 2, GROUP_SIDEARM, 2),
            inv(g_melee_off, 0xdb21_ac8c, 0x7a78_c04d, 0, 1, GROUP_MELEE, 1),
            inv(g_long2, 0xabaa_b924, 0x7a78_c04d, 0xc000_0003, 2, GROUP_LONGARM, 3),
            inv(g_side2, 0x8092_94a5, 0x7a78_c04d, 0xc000_0003, 2, GROUP_SIDEARM, 2),
            inv(g_melee_on, 0xdb21_ac8c, 0x7a78_c04d, 0xc000_0003, 1, GROUP_MELEE, 1),
            inv(g_expl, 0x7067_e7a7, SLOT_EXPLOSIVE, 0xc000_0003, 3, GROUP_EXPLOSIVE, 0),
            inv(g_long1, 0x1ef1_556b, 0x7a78_c04d, 0xc000_0003, 2, GROUP_LONGARM, 3),
        ];
        snap
    }

    #[test]
    fn resolves_all_eight_sectors_and_swaps_script_guids() {
        let snap = full_loadout_snapshot();
        let mut mem = LiveSlotMemory::new();
        let table = resolve_live_table(&snap, &mut mem);

        assert_eq!(table.in_hand_sector, Some(UNARMED_SECTOR));
        assert!(!table.has_unclassified);
        assert_eq!(table.slot(0).unwrap().weapon_hash, 0xd5dc_4865);
        assert_eq!(table.slot(0).unwrap().item.id, [0x8000_0000, 0, 0x4164_9b64, 0x95ee_e451]);
        assert_eq!(table.slot(1).unwrap().weapon_hash, 0x8092_94a5);
        assert_eq!(table.slot(2), None);
        assert_eq!(table.slot(3).unwrap().weapon_hash, 0x39e0_c0cd);
        assert_eq!(table.slot(4).unwrap().weapon_hash, 0x1ef1_556b);
        assert_eq!(table.slot(5).unwrap().weapon_hash, 0xdb21_ac8c);
        assert_eq!(table.slot(5).unwrap().item.id, [0x8000_0000, 0, 0x65fa_6042, 0x4372_959e]);
        assert_eq!(table.slot(6).unwrap().weapon_hash, 0xabaa_b924);
        assert_eq!(table.slot(7).unwrap().weapon_hash, 0x7067_e7a7);
    }

    #[test]
    fn resolves_drawn_sidearm_and_longarm_back_to_their_home_sectors() {
        let mut mem = LiveSlotMemory::new();
        let mut snap = full_loadout_snapshot();
        let g_side2 = snap.ap_guids[AP_SIDEARM_2].take().unwrap();
        snap.ap_guids[AP_HAND] = Some(g_side2);
        let table = resolve_live_table(&snap, &mut mem);
        assert_eq!(table.in_hand_sector, Some(SECTOR_SIDEARM_2));
        assert_eq!(table.slot(SECTOR_SIDEARM_2).unwrap().weapon_hash, 0x8092_94a5);
        assert_eq!(table.slot(SECTOR_SIDEARM_1).unwrap().weapon_hash, 0xd5dc_4865);

        let mut snap = full_loadout_snapshot();
        let g_long1 = snap.ap_guids[AP_LONGARM_1].take().unwrap();
        snap.ap_guids[AP_HAND] = Some(g_long1);
        let table = resolve_live_table(&snap, &mut mem);
        assert_eq!(table.in_hand_sector, Some(SECTOR_LONGARM_1));
        assert_eq!(table.slot(SECTOR_LONGARM_1).unwrap().weapon_hash, 0x1ef1_556b);
        assert_eq!(table.slot(SECTOR_LONGARM_2).unwrap().weapon_hash, 0xabaa_b924);
    }

    #[test]
    fn remembers_last_equipped_equipment_and_custom_mode() {
        let snap = full_loadout_snapshot();
        let mut mem = LiveSlotMemory::new();
        let g_equip2 = [0, 0x8000_0000, 0x95d5_45b1, 0x4164_9b64];
        mem.record_equip(g_equip2, 4);
        let table = resolve_live_table(&snap, &mut mem);
        let s3 = table.slot(SECTOR_EQUIPMENT).unwrap();
        assert_eq!(s3.weapon_hash, 0xe708_5172);
        assert_eq!(s3.item.mode, 4);
    }

    #[test]
    fn lone_drawn_longarm_uses_remembered_home_or_defaults_to_sector_6() {
        let g_long = [0, 0x8000_0000, 0xd0a6_e9ba, 0x7e2c_9ae4];
        let mut snap = LiveSnapshot::default();
        snap.ap_guids[AP_HAND] = Some(g_long);
        snap.items.push(inv(g_long, 0x1ef1_556b, 0x7a78_c04d, 0xc000_0003, 2, GROUP_LONGARM, 3));

        let mut mem = LiveSlotMemory::new();
        assert_eq!(resolve_live_table(&snap, &mut mem).in_hand_sector, Some(SECTOR_LONGARM_2));

        mem.set_home(g_long, SECTOR_LONGARM_1);
        assert_eq!(resolve_live_table(&snap, &mut mem).in_hand_sector, Some(SECTOR_LONGARM_1));
    }
}
