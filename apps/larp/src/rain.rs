//! Rain that falls in free roam, installed before the title runs.
//!
//! Most of the seasons' wet weather types point at data whose rain is 0, and
//! some name a clear sky: clouds or the sound of rain come and nothing falls.
//! Right after the title's weather update, on its thread, the types being
//! blended just then are looked at. Outside missions and cutscenes
//!
//! - a wet type whose data does not rain gets the data of the title's own
//!   type that rains for its kind, and that one's sky;
//! - the rain at the camera, which the title samples itself while it is below
//!   0, is what the blend of the types says, and at least what a type's
//!   precipitation modifier names.
//!
//! What was there is remembered and goes back when the type leaves the blend
//! or a mission or a cutscene starts. Only a value written here is taken
//! back; one the title or a mod wrote since stays. Nothing of it is in a save:
//! the records are the title's loaded data.
//!
//! Opt-in (`LARP_RAIN_FIX=1`, `F10 → Display`), and only where every place it
//! goes by is found in the title's code ([`USES`]).

use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::Relaxed, Ordering::Release, Ordering::Acquire};
use std::sync::{Mutex, OnceLock, PoisonError};

/// The weather types: their count and their array.
const TYPE_COUNT: usize = 0xAB4_5E80;
const TYPES: usize = 0xAB4_5EB8;
/// The type there was, the next one, and how far on that is (0 to 1).
const PREV: usize = 0xAB4_6190;
const NEXT: usize = 0xAB4_6194;
const PART: usize = 0xAB4_6198;
/// The type of a timed change, -1 for none, and how far on it is.
const OVER: usize = 0xAB4_61B0;
const OVER_PART: usize = 0xAB4_61BC;
/// The rain at the camera, and where the title keeps it while it holds the
/// rain back.
const RAIN: usize = 0x9E6_FFD0;
const RAIN_KEPT: usize = 0x9E6_FFE0;

/// A type's record: its name's hash, eight modifiers (the sky's first), its
/// data and its kind (none for the first ones, which are kinds themselves).
const RECORD: usize = 0x38;
const SKY: usize = 0x04;
const MODIFIERS: usize = 8;
const DATA: usize = 0x28;
const KIND: usize = 0x30;
/// In a type's data: how much it rains.
const DATA_RAIN: usize = 0x18;
const KINDS: usize = 17;
const MOST_TYPES: usize = 512;

/// An instruction that names a place: where it is, its length, where its
/// displacement is, how it begins, and the place.
type Use = (usize, usize, usize, &'static [u8], usize);

const USES: [Use; 14] = [
    (0x236_F405, 7, 3, &[0x48, 0x8B, 0x3D], TYPES),
    (0x236_F41A, 6, 2, &[0x8B, 0x05], TYPE_COUNT),
    (0x1F6_CFA4, 6, 2, &[0x8B, 0x0D], PREV),
    (0x1F6_CFC4, 6, 2, &[0x8B, 0x0D], NEXT),
    (0x1F6_CFD8, 6, 2, &[0x8B, 0x0D], OVER),
    // The title's own blend of a value of the types.
    (0x538_4EE4, 9, 5, &[0xC4, 0xE2, 0x71, 0x99, 0x05], PART),
    (0x538_4EED, 7, 2, &[0x83, 0x3D], OVER),
    (0x538_4EFE, 9, 5, &[0xC4, 0xE2, 0x71, 0xB9, 0x05], OVER_PART),
    // The drops' read of the rain; then where it is held back and put back.
    (0xE5_F923, 8, 4, &[0xC5, 0x78, 0x28, 0x0D], RAIN),
    (0x336_E6E0, 8, 4, &[0xC5, 0xFB, 0x10, 0x05], RAIN),
    (0x336_E6FA, 8, 4, &[0xC5, 0xFB, 0x11, 0x05], RAIN_KEPT),
    (0x336_E760, 8, 4, &[0xC5, 0xFB, 0x10, 0x05], RAIN_KEPT),
    (0x336_E771, 8, 4, &[0xC5, 0xFB, 0x11, 0x05], RAIN),
    (0x237_1089, 6, 2, &[0x89, 0x05], PREV),
];

/// Instructions that hold a record's size and fields.
const FIELDS: [(usize, &[u8]); 6] = [
    (0x236_F426, &[0x48, 0x6B, 0xD8, 0x38]),
    (0x236_F446, &[0x89, 0x54, 0x01, 0x04]),
    (0x236_F50E, &[0x4B, 0x89, 0x44, 0x3E, 0x28]),
    (0x236_F51B, &[0x4B, 0x89, 0x44, 0x3E, 0x30]),
    (0x245_EF4F, &[0x48, 0x8B, 0x44, 0x08, 0x28]),
    (0x245_EF66, &[0xC5, 0xFA, 0x10, 0x40, 0x18]),
];

/// The first types, by number, that rain.
const DRIZZLE: usize = 7;
const PLAIN: usize = 8;
const STORM: usize = 10;
const HURRICANE: usize = 11;
const SHOWER: usize = 12;

/// The type that rains for a wet kind (its name's hash).
fn rainy(kind: u32) -> Option<usize> {
    Some(match kind {
        0x995C_7F44 => DRIZZLE,
        0x54A6_9840 | 0xB677_829F => PLAIN,
        0x7D71_0BF6 | 0xE7CB_5783 | 0x7C1C_4A13 | 0x606D_FA69 => STORM,
        0x6515_D1FA | 0x320D_0951 => HURRICANE,
        0xE726_79D5 | 0x031E_5073 => SHOWER,
        _ => return None,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Falls {
    Nothing,
    Drizzle,
    Rain,
    Heavy,
}

/// The precipitation modifiers by hash: what falls, and how much of it.
const PRECIPITATION: [(u32, Falls, f32); 16] = [
    (0x03AB_85B6, Falls::Nothing, 0.0),
    (0xCCF4_59BC, Falls::Drizzle, 0.2),
    (0x342D_C4B6, Falls::Drizzle, 0.4),
    (0x2C20_7B4E, Falls::Drizzle, 0.6),
    (0xCE5F_F86F, Falls::Drizzle, 0.8),
    (0x2ADD_2736, Falls::Drizzle, 1.0),
    (0x2F81_3006, Falls::Rain, 0.2),
    (0xDAB7_C79C, Falls::Rain, 0.4),
    (0x7534_96AE, Falls::Rain, 0.6),
    (0x341E_67D4, Falls::Rain, 0.8),
    (0x2045_4440, Falls::Rain, 1.0),
    (0xF959_E7D1, Falls::Heavy, 0.2),
    (0xE45B_8E26, Falls::Heavy, 0.4),
    (0xF10E_1333, Falls::Heavy, 0.6),
    (0x2574_1297, Falls::Heavy, 0.8),
    (0x60CE_51BB, Falls::Heavy, 1.0),
];

/// As [`rainy`]; a shower goes by its modifier too, which the sound follows.
fn rainy_for(kind: u32, falls: Option<(Falls, f32)>) -> Option<usize> {
    let base = rainy(kind)?;
    Some(match falls {
        Some((Falls::Heavy, much)) if base == SHOWER => if much >= 0.6 { STORM } else { PLAIN },
        Some((Falls::Rain, much)) if base == SHOWER && much >= 0.6 => PLAIN,
        Some((Falls::Rain, much)) if base == SHOWER && much >= 0.4 => DRIZZLE,
        _ => base,
    })
}

/// Memory of this process, read and written through the kernel: a table that
/// was moved gives nothing in place of a crash.
fn read<const N: usize>(at: usize) -> Option<[u8; N]> {
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let (mut out, mut done) = ([0u8; N], 0);
    // SAFETY: the kernel checks the source; the target is `out`.
    let ok = unsafe { ReadProcessMemory(GetCurrentProcess(), at as *const _, out.as_mut_ptr().cast(), N, &mut done) };
    (at != 0 && ok != 0 && done == N).then_some(out)
}

/// Writes only where memory may be written already: `WriteProcessMemory`
/// would lift the protection of read-only pages, so that is looked at first.
fn write(at: usize, bytes: &[u8]) -> bool {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READWRITE, PAGE_READWRITE, PAGE_WRITECOPY, VirtualQuery,
    };
    // SAFETY: plain numbers and pointers.
    let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: asks about an address, whatever is there.
    let known = unsafe { VirtualQuery(at as *const _, &mut info, size_of::<MEMORY_BASIC_INFORMATION>()) } != 0;
    let fits = at + bytes.len() <= info.BaseAddress as usize + info.RegionSize;
    if !known
        || !fits
        || info.State != MEM_COMMIT
        || !matches!(info.Protect, PAGE_READWRITE | PAGE_WRITECOPY | PAGE_EXECUTE_READWRITE)
    {
        return false;
    }
    // SAFETY: mapped and writable just now, and the title changes its weather
    // tables on this thread; its readers take a field whole.
    unsafe {
        match bytes.len() {
            4 => AtomicU32::from_ptr(at as *mut u32).store(u32::from_le_bytes(bytes.try_into().unwrap()), Release),
            8 => AtomicUsize::from_ptr(at as *mut usize).store(usize::from_le_bytes(bytes.try_into().unwrap()), Release),
            _ => return false,
        }
    }
    true
}

fn word(at: usize) -> Option<u32> {
    read(at).map(u32::from_le_bytes)
}

fn pointer(at: usize) -> Option<usize> {
    read(at).map(usize::from_le_bytes)
}

/// How much it rains in a type's data; none without data.
fn rain_in(data: usize) -> Option<f32> {
    if data == 0 {
        return Some(0.0);
    }
    let rain = f32::from_bits(word(data + DATA_RAIN)?);
    rain.is_finite().then(|| rain.max(0.0))
}

/// What a type looks like: its data and its sky.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Look {
    data: usize,
    sky: u32,
}

/// A type that was given another look.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Lent {
    index: usize,
    kind: u32,
    own: Look,
    ours: Look,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Types {
    at: usize,
    count: usize,
}

impl Types {
    fn checked(at: usize, count: usize) -> Option<Self> {
        (at != 0 && at.is_multiple_of(8) && (KINDS + 1..=MOST_TYPES).contains(&count)).then_some(Self { at, count })
    }

    fn record(&self, index: usize) -> Option<usize> {
        (index < self.count).then(|| self.at + index * RECORD)
    }

    fn look(&self, index: usize) -> Option<Look> {
        let at = self.record(index)?;
        Some(Look { data: pointer(at + DATA)?, sky: word(at + SKY)? })
    }

    /// The hash of the type's kind, 0 for none.
    fn kind(&self, index: usize) -> Option<u32> {
        let at = self.record(index)?;
        match pointer(at + KIND)? {
            0 if index < KINDS => word(at),
            0 => Some(0),
            kind => word(kind),
        }
    }

    /// What the type's precipitation modifier names; the sky's place is not
    /// one of those.
    fn falls(&self, index: usize) -> Option<(Falls, f32)> {
        let at = self.record(index)?;
        (1..MODIFIERS).find_map(|i| {
            let modifier = word(at + SKY + 4 * i)?;
            PRECIPITATION.iter().find(|p| p.0 == modifier).map(|p| (p.1, p.2))
        })
    }

    /// How much type `index` is to rain, whether it is a wet one, and what it
    /// is to be lent. `None` where something does not read or fit.
    fn rain_of(&self, index: usize, lent: &[Lent]) -> Option<(f32, bool, Option<Lent>)> {
        let (kind, now) = (self.kind(index)?, self.look(index)?);
        let falls = self.falls(index);
        let Some(base) = rainy_for(kind, falls) else { return Some((rain_in(now.data)?, false, None)) };
        // Its own look, also while ours is there. The title can put the data
        // back alone in the middle of a change.
        let own = lent
            .iter()
            .find(|l| {
                (l.index, l.kind) == (index, kind)
                    && (now.data == l.ours.data || (now.data == l.own.data && now.sky == l.ours.sky))
            })
            .map_or(now, |l| l.own);
        let model = self.look(base)?;
        let itself = rain_in(own.data)?;
        let (data, rain) = if itself > 0.0 { (own.data, itself) } else { (model.data, rain_in(model.data)?) };
        let rain = falls.map_or(rain, |(_, much)| rain.max(much));
        if rain <= 0.0 {
            return None;
        }
        let ours = Look { data, sky: model.sky };
        // The first types are left as they are; their own rain only has to be
        // let fall.
        Some((rain, true, (index >= KINDS && ours != own).then_some(Lent { index, kind, own, ours })))
    }

    /// Writes one look where the other is. False, and nothing written, where
    /// the record holds neither.
    fn change(&self, index: usize, from: Look, to: Look) -> bool {
        let (Some(at), Some(now)) = (self.record(index), self.look(index)) else { return false };
        if ![from.data, to.data].contains(&now.data) || ![from.sky, to.sky].contains(&now.sky) {
            return false;
        }
        if now.data != to.data && !write(at + DATA, &to.data.to_le_bytes()) {
            return false;
        }
        now.sky == to.sky || write(at + SKY, &to.sky.to_le_bytes())
    }

    /// Gives a type its own look back, unless its record holds another type
    /// or something the title wrote since.
    fn give_back(&self, l: &Lent) {
        if self.kind(l.index) == Some(l.kind) && rain_in(l.own.data).is_some() {
            self.change(l.index, l.ours, l.own);
        }
    }
}

/// The types the title blends.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Blend {
    prev: i32,
    next: i32,
    part: f32,
    over: i32,
    over_part: f32,
}

impl Blend {
    /// As the title blends any value of its types.
    fn of(&self, [prev, next, over]: [f32; 3]) -> f32 {
        let part = |v: f32| if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
        let rain = if self.next < 0 { prev } else { prev + (next - prev) * part(self.part) };
        if self.over < 0 { rain } else { rain + (over - rain) * part(self.over_part) }
    }
}

/// How much it is to rain, and what is to be lent for it.
fn plan(types: &Types, blend: Blend, lent: &[Lent]) -> Option<(f32, Vec<Lent>)> {
    let mut rains = [0.0; 3];
    let (mut wanted, mut wet) = (Vec::new(), false);
    for (i, index) in [blend.prev, blend.next, blend.over].into_iter().enumerate() {
        if i > 0 && index < 0 {
            continue;
        }
        let (rain, is_wet, change) = types.rain_of(usize::try_from(index).ok()?, lent)?;
        rains[i] = rain;
        wet |= is_wet;
        if let Some(change) = change.filter(|c| !wanted.contains(c)) {
            wanted.push(change);
        }
    }
    wet.then(|| (blend.of(rains).min(1.0), wanted))
}

struct Rain {
    types: Option<Types>,
    lent: Vec<Lent>,
    /// The rain at the camera as it was and as it was written here, as bits.
    asked: Option<(u32, u32)>,
    said: bool,
    lines: u32,
}

impl Rain {
    const fn new() -> Self {
        Self { types: None, lent: Vec::new(), asked: None, said: false, lines: 0 }
    }

    fn stop(&mut self, rain: &AtomicU32) {
        if let Some((before, ours)) = self.asked.take() {
            let _ = rain.compare_exchange(ours, before, Relaxed, Relaxed);
        }
    }

    /// One update; `blend` is `None` where the weather is a mission's.
    fn update(&mut self, types: Option<Types>, blend: Option<Blend>, rain: &AtomicU32, kept: &AtomicU32) {
        // The title wrote another, or holds the rain back for now: what it
        // puts back after is what was there before ours, or ours would rain
        // for good.
        if let Some((before, ours)) = self.asked.filter(|a| a.1 != rain.load(Relaxed)) {
            let _ = kept.compare_exchange(ours, before, Relaxed, Relaxed);
            self.asked = None;
        }
        let Some(types) = types else {
            // Not there for a moment; what was lent goes back when it is.
            self.stop(rain);
            return;
        };
        if self.types.is_some_and(|was| was.at != types.at) {
            // Loaded anew: the records changed are gone.
            self.lent.clear();
        }
        self.types = Some(types);
        if self.lent.iter().any(|l| l.index >= types.count) {
            // Being filled.
            self.stop(rain);
            return;
        }
        let planned = blend.and_then(|b| plan(&types, b, &self.lent));
        let (amount, wanted) = planned.unwrap_or_default();
        for old in std::mem::take(&mut self.lent) {
            if !wanted.contains(&old) {
                types.give_back(&old);
            }
        }
        if !wanted.iter().all(|l| types.change(l.index, l.own, l.ours)) {
            // The title writes there itself: nothing of ours stays.
            wanted.iter().for_each(|l| types.give_back(l));
            self.stop(rain);
            return;
        }
        self.lent = wanted;
        if amount <= 0.0 {
            self.stop(rain);
            return;
        }
        let now = rain.load(Relaxed);
        let before = match self.asked {
            Some((before, _)) => before,
            // Only in place of the title's own "sample it".
            None if f32::from_bits(now) < 0.0 => now,
            None => return,
        };
        if rain.compare_exchange(now, amount.to_bits(), Relaxed, Relaxed).is_ok() {
            self.asked = Some((before, amount.to_bits()));
        }
    }

    /// A line where the rain begins and where it ends, 40 a run at most.
    fn say(&mut self, blend: Blend, taken: bool) {
        let rains = self.asked.is_some();
        if rains == self.said {
            return;
        }
        self.said = rains;
        self.lines += 1;
        if self.lines > 40 {
            return;
        }
        if let Some((_, amount)) = self.asked {
            tracing::info!(
                amount = f32::from_bits(amount),
                lent = self.lent.len(),
                "rain: falls, weather types {} and {}",
                blend.prev,
                blend.next
            );
        } else if taken {
            tracing::info!("rain: left to a mission or a cutscene");
        } else {
            tracing::info!("rain: ends, weather types {} and {}", blend.prev, blend.next);
        }
    }
}

struct Title {
    base: usize,
    on_mission: usize,
    atmospheres: usize,
}

static TITLE: OnceLock<Title> = OnceLock::new();
static STATE: Mutex<Rain> = Mutex::new(Rain::new());
static UPDATE: AtomicUsize = AtomicUsize::new(0);

/// After the title's weather update, on its thread.
pub(crate) fn after_update() {
    let Some(title) = TITLE.get() else { return };
    let global = |at: usize| {
        // SAFETY: an aligned word of the image's data, found in its code by
        // `install`.
        unsafe { AtomicU32::from_ptr((title.base + at) as *mut u32) }
    };
    let number = |at: usize| global(at).load(Relaxed) as i32;
    let part = |at: usize| f32::from_bits(global(at).load(Relaxed));
    // SAFETY: aligned pointers and a byte of the image's data.
    let (types, atmospheres, on_mission) = unsafe {
        (
            ((title.base + TYPES) as *const usize).read_volatile(),
            ((title.base + title.atmospheres) as *const usize).read_volatile(),
            ((title.base + title.on_mission) as *const u8).read_volatile() != 0,
        )
    };
    // How many atmospheres missions and cutscenes ask for; what does not read
    // counts as theirs.
    let taken = on_mission || (atmospheres != 0 && word(atmospheres + 4) != Some(0));
    let types = Types::checked(types, number(TYPE_COUNT).max(0) as usize);
    let blend =
        Blend { prev: number(PREV), next: number(NEXT), part: part(PART), over: number(OVER), over_part: part(OVER_PART) };
    let mut state = STATE.lock().unwrap_or_else(PoisonError::into_inner);
    state.update(types, (!taken).then_some(blend), global(RAIN), global(RAIN_KEPT));
    state.say(blend, taken);
}

extern "system" fn hook_update() {
    // SAFETY: the title's function (no argument, no result), set by the detour
    // before the title runs.
    let title: extern "system" fn() = unsafe { std::mem::transmute(UPDATE.load(Acquire)) };
    title();
    after_update();
}

/// Whether the image at `base` has every place this goes by.
///
/// # Safety
/// The image is the one the places are of, mapped at `base`.
unsafe fn found(base: usize) -> Result<(), usize> {
    // SAFETY: the caller's word.
    let bytes = |at: usize, len: usize| unsafe { std::slice::from_raw_parts((base + at) as *const u8, len) };
    for (at, len, disp, begins, place) in USES {
        let code = bytes(at, len);
        let to = i32::from_le_bytes(code[disp..disp + 4].try_into().unwrap());
        if !code.starts_with(begins) || (at + len) as i64 + i64::from(to) != place as i64 {
            return Err(at);
        }
    }
    FIELDS.iter().find(|(at, code)| bytes(*at, code.len()) != *code).map_or(Ok(()), |f| Err(f.0))
}

/// Has the rain fall in the mapped image at `base` if `LARP_RAIN_FIX=1` asks
/// for it. After [`crate::weather::install`], before the title runs;
/// `followed` says that the weather fix calls [`after_update`] itself.
pub fn install(blake3_hex: &str, base: usize, followed: bool) {
    if std::env::var("LARP_RAIN_FIX").map_or(true, |v| v.trim() != "1") {
        return;
    }
    let Some(w) = larp_game::hooks::hooks(blake3_hex).and_then(|h| h.weather) else {
        tracing::warn!("rain: not for this build of the title");
        return;
    };
    // SAFETY: the table is for this exact image, mapped at `base`.
    if let Err(at) = unsafe { found(base) } {
        tracing::warn!("rain: title+{at:#x} is not as expected; the rain is left as it is");
        return;
    }
    if !followed {
        let f = w.update_dynamic;
        // SAFETY: this exact image, before any title thread starts; `detour`
        // looks at `f.entry` first.
        if let Err(e) = unsafe {
            larp_loader::detour(base + f.rva, f.entry, f.rip_relative, hook_update as *const () as usize, &UPDATE)
        } {
            tracing::warn!("rain: the weather update at title+{:#x} is not followed: {e}", f.rva);
            return;
        }
    }
    let _ = TITLE.set(Title {
        base,
        on_mission: w.globals.on_mission_flag,
        atmospheres: w.globals.atmos_preset_mgr_ptr,
    });
    tracing::info!("rain: falls in free roam under wet weather (LARP_RAIN_FIX)");
}

#[cfg(test)]
mod tests {
    use super::*;

    const COUNT: usize = KINDS + 3;
    /// A shower with dry data, a second one, and a fair one.
    const FIRST: i32 = KINDS as i32;
    const SECOND: i32 = FIRST + 1;
    const FAIR: i32 = FIRST + 2;
    const NONE: u32 = (-1.0f32).to_bits();

    struct World {
        records: Vec<u64>,
        data: Vec<u64>,
        kinds: Vec<u64>,
        rain: AtomicU32,
        kept: AtomicU32,
        state: Rain,
    }

    impl World {
        fn new() -> Self {
            let mut w = Self {
                records: vec![0; COUNT * RECORD / 8],
                data: vec![0; 8],
                kinds: vec![0xE726_79D5, 0x1234],
                rain: AtomicU32::new(NONE),
                kept: AtomicU32::new(NONE),
                state: Rain::new(),
            };
            // Data that is dry, then data that rains 0.5.
            w.data[4 + DATA_RAIN / 8] = u64::from(0.5f32.to_bits());
            for i in 0..COUNT {
                let wet = [DRIZZLE, PLAIN, STORM, HURRICANE, SHOWER].contains(&i);
                w.put(i, DATA, w.data_at(wet) as u64);
                w.put32(i, SKY, i as u32 + 100);
            }
            for (i, kind) in [(FIRST, 0), (SECOND, 0), (FAIR, 1)] {
                w.put(i as usize, KIND, w.kinds.as_ptr() as u64 + 8 * kind);
            }
            w
        }

        fn data_at(&self, wet: bool) -> usize {
            self.data.as_ptr() as usize + if wet { 32 } else { 0 }
        }

        fn put(&mut self, index: usize, at: usize, value: u64) {
            assert!(write(self.types().record(index).unwrap() + at, &value.to_le_bytes()));
        }

        fn put32(&mut self, index: usize, at: usize, value: u32) {
            assert!(write(self.types().record(index).unwrap() + at, &value.to_le_bytes()));
        }

        fn types(&self) -> Types {
            Types::checked(self.records.as_ptr() as usize, COUNT).unwrap()
        }

        fn look(&self, index: i32) -> Look {
            self.types().look(index as usize).unwrap()
        }

        fn step(&mut self, blend: Option<Blend>) -> f32 {
            let types = self.types();
            self.state.update(Some(types), blend, &self.rain, &self.kept);
            f32::from_bits(self.rain.load(Relaxed))
        }
    }

    fn only(index: i32) -> Option<Blend> {
        Some(Blend { prev: index, next: -1, part: 0.0, over: -1, over_part: 0.0 })
    }

    #[test]
    fn a_dry_shower_rains_and_gets_its_own_look_back() {
        for end in [None, only(FAIR)] {
            let mut w = World::new();
            let own = w.look(FIRST);
            assert_eq!(w.step(only(FIRST)), 0.5);
            assert_eq!(w.look(FIRST), Look { data: w.data_at(true), sky: 100 + SHOWER as u32 });
            assert_eq!(w.step(only(FIRST)), 0.5);
            assert_eq!(w.step(end), -1.0);
            assert_eq!(w.look(FIRST), own);
        }
    }

    #[test]
    fn the_modifier_names_the_least_and_the_model() {
        let mut w = World::new();
        w.put32(FIRST as usize, SKY + 8, 0x2045_4440);
        assert_eq!(w.step(only(FIRST)), 1.0);
        assert_eq!(w.look(FIRST).sky, 100 + PLAIN as u32);
        assert_eq!(rainy_for(0xE726_79D5, Some((Falls::Heavy, 0.6))), Some(STORM));
        assert_eq!(rainy_for(0x1234, Some((Falls::Heavy, 0.6))), None);
    }

    #[test]
    fn the_rain_follows_the_blend() {
        let mut w = World::new();
        let blend = |part, over, over_part| Some(Blend { prev: FIRST, next: FAIR, part, over, over_part });
        assert_eq!(w.step(blend(0.5, -1, 0.0)), 0.25);
        assert_eq!(w.step(blend(1.0, SECOND, 0.5)), 0.25);
        assert_eq!(w.step(blend(1.0, -1, 0.0)), -1.0);
        assert_eq!(w.look(SECOND).data, w.data_at(false));
    }

    #[test]
    fn what_the_title_wrote_stays() {
        let mut w = World::new();
        // Rain a script asked for.
        w.rain.store(0.9f32.to_bits(), Relaxed);
        assert_eq!(w.step(only(FIRST)), 0.9);
        w.rain.store(NONE, Relaxed);
        assert_eq!(w.step(only(FIRST)), 0.5);
        // The title holds the rain back: it is not to put ours back after.
        w.kept.store(0.5f32.to_bits(), Relaxed);
        w.rain.store(0, Relaxed);
        w.step(only(FIRST));
        assert_eq!((w.rain.load(Relaxed), w.kept.load(Relaxed)), (0, NONE));
        // A sky of the title's own.
        w.put32(FIRST as usize, SKY, 7);
        w.put(FIRST as usize, DATA, w.data_at(false) as u64);
        w.step(only(FAIR));
        assert_eq!(w.look(FIRST), Look { data: w.data_at(false), sky: 7 });
    }

    #[test]
    fn memory_that_is_not_there_changes_nothing() {
        assert_eq!(read::<4>(0), None);
        assert!(!write(0x10, &[0; 4]));
        let mut w = World::new();
        w.put(FIRST as usize, KIND, 0x10);
        assert_eq!(w.step(only(FIRST)), -1.0);
        assert!(w.state.lent.is_empty());
    }
}
