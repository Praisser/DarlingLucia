//! Streamed textures as detailed behind an upscaler as without one
//! (`LARP_STREAM_OUTPUT_DETAIL`).
//!
//! The title picks a streamed texture's band by its squared distance against
//! thresholds that grow with the pixels of the view it renders. It has a term
//! that takes an upscaler back out of them, which its streaming quality holds
//! at 1. So behind an upscaler every level is let go nearer by the render
//! scale, while the samplers' mip bias asks for the finer one that is gone.
//! The squared distance times the render scale squared ([`stream_distance`])
//! puts the bands where the same output has them without an upscaler, never
//! farther.
//!
//! The title's own term is read each frame ([`title_term_at`]): while it is
//! anything but 1 the title corrects by itself and nothing is changed.
//!
//! More levels are more memory. So the correction is the first to give way
//! ([`GiveWay`]): to half, then to none, while the card is past its target,
//! the title's pool refuses loads or the PC's memory is short. It comes back
//! a step at a time once there has been room for a while. The texture detail
//! and the streaming pressure take their levels off after it.

use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

use super::Figures;

/// The factor on the title's squared distances, an `f32`'s bits.
static STREAM_DISTANCE: AtomicU32 = AtomicU32::new(1.0f32.to_bits());
/// The address of the title's own term for an upscaler; 0: not known.
static TITLE_TERM: AtomicUsize = AtomicUsize::new(0);

/// What the squared distance a streamed texture's band is chosen by is
/// multiplied by; 1 where nothing changes.
pub fn stream_distance() -> f32 {
    f32::from_bits(STREAM_DISTANCE.load(Relaxed))
}

/// Tells where the title keeps its own term for an upscaler. Without it
/// nothing is corrected.
///
/// # Safety
/// `at` is the address of an `f32` of the title's that stays mapped for as
/// long as the process runs.
pub unsafe fn title_term_at(at: usize) {
    TITLE_TERM.store(at, Relaxed);
}

/// Whether the title leaves the upscaler out of its bands, so that there is
/// something to correct. (Before its first streaming tick the term is 0.)
fn title_leaves_it_out() -> bool {
    let at = TITLE_TERM.load(Relaxed);
    // SAFETY: a mapped f32 of the title's, as `title_term_at`'s caller said.
    at != 0 && unsafe { (at as *const f32).read_volatile() } == 1.0
}

/// The least memory of a card that is corrected for unasked: a 12 GB card
/// reports somewhat less than 12 GiB.
const CARD_LEAST: u64 = 11 << 30;

fn parse(value: Option<&str>) -> Option<bool> {
    match value?.trim().to_ascii_lowercase().as_str() {
        "0" | "off" | "false" | "no" => Some(false),
        "1" | "on" | "true" | "yes" => Some(true),
        _ => None,
    }
}

/// `LARP_STREAM_OUTPUT_DETAIL`, or by the card's memory where it is not set.
fn wanted() -> bool {
    static ASKED: OnceLock<Option<bool>> = OnceLock::new();
    static BY_CARD: OnceLock<bool> = OnceLock::new();
    let asked = *ASKED.get_or_init(|| parse(std::env::var("LARP_STREAM_OUTPUT_DETAIL").ok().as_deref()));
    asked.unwrap_or_else(|| {
        BY_CARD.get().copied().unwrap_or_else(|| {
            crate::host::host().is_some_and(|h| *BY_CARD.get_or_init(|| h.adapter_memory() >= CARD_LEAST))
        })
    })
}

/// The steps the correction gives way in: whole, half, none.
const MOST_GIVEN: u32 = 2;

/// The factor for a render scale with `given` steps given away.
fn factor(render_scale: f32, given: u32) -> f32 {
    if !(render_scale > 0.0 && render_scale < 1.0) {
        return 1.0;
    }
    // A third is the smallest scale the upscalers take.
    let scale = render_scale.max(1.0 / 3.0);
    match given {
        0 => scale * scale,
        1 => scale,
        _ => 1.0,
    }
}

/// How the memory stands for finer textures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Memory {
    /// The next frames' textures fit.
    Room,
    /// They may not: what there is stays, and nothing comes back.
    Near,
    /// A step is to be given.
    Short,
    /// Past the card's budget: all of it is to be given.
    Over,
}

/// The PC's free memory under which it is short, and what is to be free
/// before a step comes back.
const RAM_SHORT: u64 = 2 << 30;
const RAM_ROOM: u64 = 3 << 30;

/// `squeezed`: the streaming pressure or the dynamic governor is thinning.
fn memory(card: Option<Figures>, squeezed: bool, ram: Option<u64>) -> Memory {
    let over = |line: fn(&Figures) -> u64| card.is_some_and(|f| f.used > line(&f));
    if over(|f| f.budget) {
        Memory::Over
    } else if over(Figures::target) || squeezed || ram.is_some_and(|free| free < RAM_SHORT) {
        Memory::Short
    } else if over(|f| f.target().saturating_sub(f.reserve())) || ram.is_some_and(|free| free < RAM_ROOM) {
        Memory::Near
    } else {
        Memory::Room
    }
}

/// Frames in a row of short memory before a step is given, and the frames a
/// given step has to show before the next.
const HOT_FRAMES: u32 = 8;
const SETTLE_FRAMES: u32 = 120;
/// Frames in a row with room before a step comes back, doubled each time one
/// that came back is given again within [`UNDONE_FRAMES`].
const CALM_FRAMES: u32 = 600;
const UNDONE_FRAMES: u32 = 3600;
const MOST_BOUNCES: u32 = 5;

/// How much of the correction is given away, stepped once a frame.
#[derive(Debug, Clone, Copy)]
struct GiveWay {
    given: u32,
    hot: u32,
    calm: u32,
    /// Frames since the last change, and whether that was a step back.
    since: u32,
    came_back: bool,
    bounces: u32,
}

impl GiveWay {
    const NEW: Self = Self { given: 0, hot: 0, calm: 0, since: SETTLE_FRAMES, came_back: false, bounces: 0 };

    fn step(&mut self, memory: Memory) -> u32 {
        self.since = self.since.saturating_add(1);
        self.hot = if matches!(memory, Memory::Short | Memory::Over) { self.hot.saturating_add(1) } else { 0 };
        self.calm = if memory == Memory::Room { self.calm.saturating_add(1) } else { 0 };
        let over = memory == Memory::Over;
        if self.given < MOST_GIVEN && self.hot >= HOT_FRAMES && (over || self.since >= SETTLE_FRAMES) {
            if self.came_back {
                self.bounces = if self.since <= UNDONE_FRAMES { (self.bounces + 1).min(MOST_BOUNCES) } else { 0 };
            }
            self.change(if over { MOST_GIVEN } else { self.given + 1 }, false);
        } else if self.given > 0 && self.calm >= CALM_FRAMES << self.bounces {
            self.change(self.given - 1, true);
        }
        self.given
    }

    fn change(&mut self, given: u32, came_back: bool) {
        *self = Self { given, hot: 0, calm: 0, since: 0, came_back, bounces: self.bounces };
    }
}

struct State {
    frame: u64,
    way: GiveWay,
    /// The PC's free memory at the last look, and the frames to the next.
    ram: Option<u64>,
    ram_in: u32,
}

/// Frames between two looks at the PC's free memory.
const RAM_LOOK_FRAMES: u32 = 60;

/// Sets [`stream_distance`] as the title's frame `frame` begins
/// (`crate::frame`), after the pressure's step.
pub(crate) fn tick(frame: u64) {
    static STATE: Mutex<State> = Mutex::new(State { frame: u64::MAX, way: GiveWay::NEW, ram: None, ram_in: 0 });
    let Ok(mut s) = STATE.try_lock() else { return };
    if s.frame == frame {
        return;
    }
    s.frame = frame;
    let scale = crate::dlss::answered_scale();
    let set = if factor(scale, 0) == 1.0 || !wanted() || !title_leaves_it_out() {
        1.0
    } else {
        if s.ram_in == 0 {
            s.ram_in = RAM_LOOK_FRAMES;
            s.ram = crate::host::available_physical_ram();
        }
        s.ram_in -= 1;
        let squeezed = super::pressure_level() > 0 || super::dynamic_stage() > 0;
        let now = memory(super::figures(), squeezed, s.ram);
        factor(scale, s.way.step(now))
    };
    let given = s.way.given;
    drop(s);
    if STREAM_DISTANCE.swap(set.to_bits(), Relaxed) != set.to_bits() {
        tracing::info!(
            render_scale = scale,
            factor = set,
            given,
            "card memory: streamed textures follow the output's size where the factor is below 1; {given} of \
             {MOST_GIVEN} steps given up for memory (LARP_STREAM_OUTPUT_DETAIL)"
        );
    }
}

/// The factor's part of the memory account's line; empty while it is 1.
pub(super) fn note() -> String {
    match stream_distance() {
        1.0 => String::new(),
        f => format!("; streamed textures follow the output's size (squared distances x{f:.3})"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1 << 30;

    fn run(way: &mut GiveWay, memory: Memory, frames: u32) -> u32 {
        (0..frames).fold(way.given, |_, _| way.step(memory))
    }

    #[test]
    fn the_switch_reads_plain_words_only() {
        for (word, want) in [("1", Some(true)), (" On ", Some(true)), ("0", Some(false)), ("off", Some(false)), ("x", None)] {
            assert_eq!(parse(Some(word)), want, "{word}");
        }
        assert_eq!(parse(None), None);
    }

    #[test]
    fn the_whole_factor_gives_the_bands_of_the_output_and_half_none_finer() {
        // The title's rule: thresholds four times apart that shrink with the rendered pixels.
        let index = |d2: f32, pixels: f32| [1.0, 4.0, 16.0].iter().position(|t| t * pixels > d2).unwrap_or(3);
        for none in [1.0, 1.5, 0.0, -1.0, f32::NAN] {
            assert_eq!(factor(none, 0), 1.0, "{none}");
        }
        for scale in [0.5f32, 0.58, 2.0 / 3.0, 0.77] {
            assert_eq!(factor(scale, MOST_GIVEN), 1.0);
            for step in 0..200 {
                let d2 = (step as f32 * 0.025 + 0.013).powi(2);
                let (native, before) = (index(d2, 1.0), index(d2, scale * scale));
                assert_eq!(index(d2 * factor(scale, 0), scale * scale), native, "{scale} {d2}");
                assert!((native..=before).contains(&index(d2 * factor(scale, 1), scale * scale)), "{scale} {d2}");
            }
        }
    }

    #[test]
    fn memory_is_short_by_the_card_the_pool_or_the_pc() {
        let card = |used: u64| Some(Figures { budget: 10 * GB, system: 10 * GB, used });
        assert_eq!(memory(card(5 * GB), false, Some(8 * GB)), Memory::Room);
        assert_eq!(memory(None, false, None), Memory::Room);
        assert_eq!(memory(card(9 * GB + (GB >> 1)), false, Some(8 * GB)), Memory::Near);
        assert_eq!(memory(card(5 * GB), false, Some(3 * GB - 1)), Memory::Near);
        assert_eq!(memory(card(5 * GB), true, Some(8 * GB)), Memory::Short);
        assert_eq!(memory(card(5 * GB), false, Some(2 * GB - 1)), Memory::Short);
        assert_eq!(memory(card(10 * GB - 1), false, Some(8 * GB)), Memory::Short);
        assert_eq!(memory(card(10 * GB + 1), false, Some(8 * GB)), Memory::Over);
    }

    #[test]
    fn it_gives_way_step_by_step_and_comes_back_after_lasting_room() {
        let mut way = GiveWay::NEW;
        assert_eq!(run(&mut way, Memory::Near, 10_000), 0);
        assert_eq!(run(&mut way, Memory::Short, HOT_FRAMES), 1);
        assert_eq!(run(&mut way, Memory::Short, SETTLE_FRAMES - 1), 1);
        assert_eq!(run(&mut way, Memory::Short, 1), 2);
        assert_eq!(run(&mut way, Memory::Near, 10_000), 2);
        assert_eq!(run(&mut way, Memory::Room, CALM_FRAMES), 1);
        // Given again at once: the next way back takes twice as long.
        assert_eq!(run(&mut way, Memory::Over, HOT_FRAMES), MOST_GIVEN);
        assert_eq!(run(&mut way, Memory::Room, 2 * CALM_FRAMES - 1), MOST_GIVEN);
        assert_eq!(run(&mut way, Memory::Room, 1), 1);
    }
}
