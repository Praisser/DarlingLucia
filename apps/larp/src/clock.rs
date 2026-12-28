//! Title clock carry-milliseconds, step-floor following, and script-rate hooks.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, PoisonError};

fn check_title_code(base: usize, size: usize, rva: usize, len: usize, blake3_hex: &str) -> Result<(), String> {
    if rva.checked_add(len).is_none_or(|end| end > size) {
        return Err(format!("the image has no code at {rva:#x}"));
    }
    let Some(va) = base.checked_add(rva) else {
        return Err(format!("address overflow at {rva:#x}"));
    };
    let code = unsafe { std::slice::from_raw_parts(va as *const u8, len) };
    if blake3::hash(code).to_hex().as_str() != blake3_hex {
        return Err(format!("the title's code at {rva:#x} differs"));
    }
    Ok(())
}

const MOVE: usize = 0x0222_6040;
const MOVE_LEN: usize = 0xe6;
const MOVE_BLAKE3: &str = "300868d8f615d4bdde3cd6e8ba182e08dc90dc9422a2878c1e4d1225a4dae3fb";

const STEP_MS: usize = MOVE + 0xb7;
const STEP_MS_CUT: [u8; 3] = [0x89, 0x51, 0x10];
const STEP_MS_CARRIED: [u8; 3] = [0x89, 0x41, 0x10];

const LAST_MOVE: usize = 0x0222_68f2;
const LAST_MOVE_CALL: [u8; 5] = [0xe8, 0x49, 0xf7, 0xff, 0xff];
const CLOCK_STEP: usize = 0xc;

const ASKED_RATE: usize = 0x03ea_f5d0;
const SCRIPTS_ASK: usize = 0x03e8_7e6e;
const SCRIPTS_ASK_CALL: [u8; 5] = [0xe8, 0x5d, 0x77, 0x02, 0x00];
const FASTEST_MODE: i32 = 60;

fn carry_milliseconds(base: usize, size: usize) {
    let done = check_title_code(base, size, MOVE, MOVE_LEN, MOVE_BLAKE3).and_then(|()| {
        unsafe { larp_loader::patch(base + STEP_MS, &STEP_MS_CUT, &STEP_MS_CARRIED) }
            .map_err(|e| e.to_string())
    });
    match done {
        Ok(()) => tracing::info!(
            "larp-recomp [clock]: millisecond remainder carried across frames (LARP_RECOMP_CLOCK)"
        ),
        Err(e) => tracing::warn!("larp-recomp [clock]: millisecond carry skipped: {e}"),
    }
}

struct Floor {
    seconds: f32,
    times: f32,
}

impl Floor {
    const fn new(seconds: f32, times: f32) -> Floor {
        Floor { seconds, times }
    }

    fn after(&self, step: f32) -> f32 {
        let shortest = if step > 0.0 {
            self.seconds.min(step)
        } else {
            self.seconds
        };
        shortest * self.times
    }
}

const FLOORS: [Floor; 5] = [
    Floor::new(1.0 / 30.0, 1.0),
    Floor::new(1.0 / 60.0, 1.0),
    Floor::new(1.0 / 100.0, 1.0),
    Floor::new(1.0 / 120.0, 1.0),
    Floor::new(1.0 / 120.0, 10.0),
];

struct Read {
    rva: usize,
    code: &'static [u8],
    floor: usize,
}

impl Read {
    const fn new(rva: usize, code: &'static [u8], floor: usize) -> Read {
        Read { rva, code, floor }
    }

    fn field(&self) -> std::ops::Range<usize> {
        let at = if self.code[0] == 0xc4 { 5 } else { 4 };
        at..at + 4
    }

    fn aimed_at(&self, base: usize, data: usize) -> Result<Vec<u8>, String> {
        let next = base + self.rva + self.code.len();
        let away = i32::try_from(data as i64 - next as i64)
            .map_err(|_| format!("{data:#x} is too far from title+{:#x}", self.rva))?;
        let mut code = self.code.to_vec();
        code[self.field()].copy_from_slice(&away.to_le_bytes());
        Ok(code)
    }
}

const READS: [Read; 18] = [
    Read::new(0x0088_ea1b, &[0xc5, 0x3a, 0xc2, 0x05, 0x90, 0xcc, 0x8c, 0x05, 0x01], 0),
    Read::new(0x0088_ea24, &[0xc4, 0x62, 0x79, 0x18, 0x25, 0x87, 0xcc, 0x8c, 0x05], 0),
    Read::new(0x00b7_4df6, &[0xc4, 0xe2, 0x79, 0x18, 0x15, 0x11, 0x50, 0x5e, 0x05], 1),
    Read::new(0x00b7_4e03, &[0xc5, 0xfa, 0xc2, 0x05, 0x04, 0x50, 0x5e, 0x05, 0x01], 1),
    Read::new(0x0124_21e0, &[0xc5, 0xb2, 0xc2, 0x0d, 0x27, 0x7c, 0xf1, 0x04, 0x01], 1),
    Read::new(0x0124_21e9, &[0xc4, 0xe2, 0x79, 0x18, 0x15, 0x1e, 0x7c, 0xf1, 0x04], 1),
    Read::new(0x031e_5c7f, &[0xc5, 0xca, 0xc2, 0x0d, 0x88, 0x41, 0xf7, 0x02, 0x01], 1),
    Read::new(0x031e_5c88, &[0xc4, 0xe2, 0x79, 0x18, 0x15, 0x7f, 0x41, 0xf7, 0x02], 1),
    Read::new(0x031e_69c7, &[0xc5, 0x82, 0xc2, 0x0d, 0x40, 0x34, 0xf7, 0x02, 0x01], 1),
    Read::new(0x031e_69d0, &[0xc4, 0xe2, 0x79, 0x18, 0x15, 0x37, 0x34, 0xf7, 0x02], 1),
    Read::new(0x0199_03f9, &[0xc5, 0x72, 0x5f, 0x05, 0xf3, 0x9a, 0x7c, 0x04], 2),
    Read::new(0x0199_16ec, &[0xc5, 0xe2, 0x5f, 0x1d, 0x00, 0x88, 0x7c, 0x04], 2),
    Read::new(0x0083_3ba4, &[0xc4, 0xe2, 0x79, 0x18, 0x15, 0x3f, 0x60, 0x92, 0x05], 3),
    Read::new(0x0083_3bb9, &[0xc5, 0xfa, 0xc2, 0x05, 0x2a, 0x60, 0x92, 0x05, 0x01], 3),
    Read::new(0x00f0_a7ad, &[0xc5, 0x42, 0xc2, 0x05, 0x36, 0xf4, 0x24, 0x05, 0x01], 3),
    Read::new(0x00f0_a7b6, &[0xc4, 0x62, 0x79, 0x18, 0x25, 0x2d, 0xf4, 0x24, 0x05], 3),
    Read::new(0x009e_5daa, &[0xc5, 0xba, 0xc2, 0x05, 0x39, 0x3e, 0x77, 0x05, 0x01], 3),
    Read::new(0x009e_5db3, &[0xc4, 0xe2, 0x79, 0x18, 0x0d, 0x78, 0x44, 0x77, 0x05], 4),
];

static OWN_MOVE: AtomicUsize = AtomicUsize::new(0);
static FLOORS_AT: AtomicUsize = AtomicUsize::new(0);

const TOLD_EVERY: f64 = 60.0;

struct Minute {
    frames: u32,
    short: u32,
    real: f64,
    title: f64,
    least: f32,
    most: f32,
}

impl Minute {
    const fn new() -> Minute {
        Minute {
            frames: 0,
            short: 0,
            real: 0.0,
            title: 0.0,
            least: f32::INFINITY,
            most: 0.0,
        }
    }

    fn frame(&mut self, seconds: f32, step: f32) -> Option<Minute> {
        self.frames += 1;
        self.short += u32::from(seconds < 1.0 / 60.0);
        self.real += f64::from(seconds);
        self.title += f64::from(step);
        self.least = self.least.min(seconds);
        self.most = self.most.max(seconds);
        (self.real >= TOLD_EVERY).then(|| std::mem::replace(self, Minute::new()))
    }

    fn tell(&self) {
        tracing::info!(
            "title clock: {:.2} s of the title's time in {:.2} s, {} frames of {:.1} to {:.1} ms, {} of them shorter than a 60th of a second",
            self.title,
            self.real,
            self.frames,
            self.least * 1000.0,
            self.most * 1000.0,
            self.short
        );
    }
}

static TOLD: AtomicBool = AtomicBool::new(false);
static MINUTE: Mutex<Minute> = Mutex::new(Minute::new());

fn hold_floors(at: usize, step: f32) {
    for (n, floor) in FLOORS.iter().enumerate() {
        unsafe { AtomicU32::from_ptr((at as *mut u32).add(n)) }
            .store(floor.after(step).to_bits(), Relaxed);
    }
}

extern "win64" fn real_clock_moves(clock: *mut u8, seconds: f32, scale: f32, bounded: u32) {
    let own: extern "win64" fn(*mut u8, f32, f32, u32) =
        unsafe { std::mem::transmute(OWN_MOVE.load(Relaxed)) };
    own(clock, seconds, scale, bounded);
    let step =
        f32::from_bits(unsafe { AtomicU32::from_ptr(clock.add(CLOCK_STEP).cast()) }.load(Relaxed));
    let floors = FLOORS_AT.load(Relaxed);
    if floors != 0 {
        hold_floors(floors, step);
    }
    if TOLD.load(Relaxed)
        && let Some(minute) = MINUTE
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .frame(seconds, step)
    {
        minute.tell();
    }
}

fn hold_last_move(base: usize) -> Result<(), String> {
    OWN_MOVE.store(base + MOVE, Relaxed);
    unsafe {
        larp_loader::call_site(
            base + LAST_MOVE,
            &LAST_MOVE_CALL,
            real_clock_moves as *const () as usize,
        )
    }
    .map_err(|e| e.to_string())
}

fn place_floors(base: usize) -> Result<(), String> {
    let at = larp_loader::near_data(base + MOVE, FLOORS.len() * size_of::<f32>())
        .map_err(|e| e.to_string())?;
    hold_floors(at, f32::MAX);
    let aimed = READS
        .iter()
        .map(|read| read.aimed_at(base, at + read.floor * size_of::<f32>()))
        .collect::<Result<Vec<_>, _>>()?;
    for (read, new) in READS.iter().zip(&aimed) {
        unsafe { larp_loader::patch(base + read.rva, read.code, new.as_slice()) }
            .map_err(|e| e.to_string())?;
    }
    FLOORS_AT.store(at, Relaxed);
    Ok(())
}

static OWN_RATE: AtomicUsize = AtomicUsize::new(0);

extern "win64" fn rate_for_scripts() -> i32 {
    static SAID: AtomicBool = AtomicBool::new(false);
    let own: extern "win64" fn() -> i32 =
        unsafe { std::mem::transmute(OWN_RATE.load(Relaxed)) };
    let asked = own();
    let told = asked.min(FASTEST_MODE);
    if !SAID.load(Relaxed) && !SAID.swap(true, Relaxed) {
        tracing::info!(
            "title clock: a script asked for the frame rate: told {told}, the title runs for {asked}"
        );
    }
    told
}

fn place_script_rate(base: usize) -> Result<(), String> {
    OWN_RATE.store(base + ASKED_RATE, Relaxed);
    unsafe {
        larp_loader::call_site(
            base + SCRIPTS_ASK,
            &SCRIPTS_ASK_CALL,
            rate_for_scripts as *const () as usize,
        )
    }
    .map_err(|e| e.to_string())
}

#[cfg(windows)]
pub(crate) unsafe fn apply(base: usize, size: usize) -> usize {
    carry_milliseconds(base, size);
    let mut installed = 1usize;
    if hold_last_move(base).is_ok() {
        TOLD.store(false, Relaxed);
        if place_floors(base).is_ok() {
            installed += 1;
        }
    }
    if place_script_rate(base).is_ok() {
        installed += 1;
    }
    installed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_floor_is_the_titles_own_until_a_frame_is_shorter() {
        for floor in &FLOORS {
            let own = floor.seconds * floor.times;
            for step in [f32::MAX, 1.0, 1.0 / 15.0, floor.seconds, 0.0, -1.0, f32::NAN] {
                assert_eq!(floor.after(step).to_bits(), own.to_bits(), "{step}");
            }
            for step in [floor.seconds * 0.99, 1.0 / 144.0, 1.0 / 1000.0] {
                assert_eq!(floor.after(step), step.min(floor.seconds) * floor.times);
            }
        }
    }

    #[test]
    fn a_minute_tells_how_far_the_titles_clock_went() {
        let mut minute = Minute::new();
        let mut told = (0..6_000).filter_map(|n| match n % 100 {
            0 => minute.frame(0.1, 1.0 / 15.0),
            _ => minute.frame(0.01, 0.01),
        });
        let first = told.next().unwrap();
        assert!(
            (60.0..60.1).contains(&first.real)
                && first.frames > 5_400
                && first.short == first.frames - first.frames.div_ceil(100)
        );
        assert!(
            (first.real - first.title
                - f64::from(first.frames.div_ceil(100)) * (0.1 - 1.0 / 15.0))
                .abs()
                < 1e-3
        );
        assert_eq!((first.least, first.most), (0.01, 0.1));
        assert!(told.next().is_none());
        assert!(minute.frames > 0 && minute.real < 60.0);
    }

    #[test]
    fn read_aimed_at_rejects_out_of_range_target() {
        assert!(READS[0].aimed_at(0, 1 << 40).is_err());
        assert!(READS[0].aimed_at(0, 0x0900_0000).is_ok());
    }
}
