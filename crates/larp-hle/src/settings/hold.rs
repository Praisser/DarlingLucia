//! Holds 30 frames a second in heavy scenes (`LARP_HOLD_FPS=1`, off by
//! default): while the work of a frame takes longer than that, detailed
//! objects are drawn less far away, which is what the number of draws
//! follows, and the player's own distance comes back as frames have time
//! to spare again. It moves the title's world LOD scale only
//! ([`super::lod_scale_once`]).

use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

/// A frame's time at 30 a second. Times here are in ms.
const FRAME: f32 = 1000.0 / 30.0;
/// More work than this is late.
const LATE: f32 = FRAME + 1.0;
/// Less work than this leaves room for more distance. The gap between the
/// two is wider than what the widest step up costs, so no step up is
/// followed by one down.
const ROOM: f32 = FRAME - 1.5;
/// Frames of one look at the work: the middle one counts, so a stutter is
/// not taken for a heavy scene.
const LOOK: usize = 15;
/// A longer gap is a load or a pause, not a frame.
const GAP: f32 = 150.0;
/// The least scale: the lowest choice of the option itself.
const LEAST: f32 = 0.25;
/// How long nothing may be late before the distance grows.
const CALM: f32 = 1_500.0;
/// Frames on time with no room seen (another pacer may hold them): a small
/// step is tried after this long, later each time one made frames late.
const TRY: f32 = 10_000.0;
const TRY_MOST: f32 = 80_000.0;

#[derive(Clone, Copy)]
struct Hold {
    /// The share of the player's distance in force.
    share: f32,
    work: [f32; LOOK],
    seen: usize,
    /// The time of this look's frames, and since a look was late.
    span: f32,
    calm: f32,
    patience: f32,
    tried: bool,
}

impl Hold {
    const NEW: Hold =
        Hold { share: 1.0, work: [0.0; LOOK], seen: 0, span: 0.0, calm: 0.0, patience: TRY, tried: false };

    /// One frame of `ms`, `spare` of it waited: the new share, not under
    /// `least`, when it changes.
    fn frame(&mut self, ms: f32, spare: f32, least: f32) -> Option<f32> {
        if !(0.0..=GAP).contains(&ms) {
            (self.seen, self.span) = (0, 0.0);
            return None;
        }
        self.work[self.seen] = (ms - spare).max(0.0);
        self.seen += 1;
        self.span += ms;
        if self.seen < LOOK {
            return None;
        }
        self.work.sort_unstable_by(f32::total_cmp);
        let (work, span) = (self.work[LOOK / 2], self.span);
        (self.seen, self.span) = (0, 0.0);
        let before = self.share;
        if work > LATE {
            self.calm = 0.0;
            if std::mem::take(&mut self.tried) {
                self.patience = (self.patience * 2.0).min(TRY_MOST);
            }
            self.share = (before - ((work - FRAME) * 0.015).clamp(0.02, 0.10)).max(least.min(before));
        } else if before < 1.0 {
            self.calm += span;
            if work < ROOM && self.calm >= CALM {
                (self.patience, self.tried) = (TRY, false);
                self.share += ((ROOM - work) * 0.02).clamp(0.01, 0.05);
            } else if self.calm >= self.patience {
                (self.calm, self.tried) = (0.0, true);
                self.share += 0.03;
            }
            self.share = self.share.min(1.0);
        }
        (self.share != before).then_some(self.share)
    }
}

struct Now {
    hold: Hold,
    /// The last frame seen: when, and its number.
    last: Option<(Instant, u64)>,
    /// The share last said in the log.
    said: f32,
}

static NOW: Mutex<Now> = Mutex::new(Now { hold: Hold::NEW, last: None, said: 1.0 });
/// The share in force, as bits, for the reader below.
static SHARE: AtomicU32 = AtomicU32::new(1.0f32.to_bits());
/// The title's own scale, as bits, while none is asked for and less than
/// all of it is in force.
static OWN: AtomicU32 = AtomicU32::new(0);

pub(super) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_HOLD_FPS").is_ok_and(|v| v.trim() == "1"))
}

/// Asked every frame of the world, with the scale `asked` for (bits, `0`
/// for the title's own).
pub(super) fn frame(asked: u32) {
    if !on() {
        return;
    }
    let Ok(mut now) = NOW.try_lock() else { return };
    let (at, number) = (Instant::now(), larp_gpu::frame::current());
    let Some((then, before)) = now.last else {
        tracing::info!("settings: objects are drawn less far away while frames run under 30 a second");
        now.last = Some((at, number));
        larp_gpu::frame::take_spare_us();
        return;
    };
    let frames = number.saturating_sub(before);
    if frames == 0 {
        return;
    }
    now.last = Some((at, number));
    let each = |ms: f32| ms / frames as f32;
    let ms = each(at.duration_since(then).as_secs_f32() * 1000.0);
    let spare = each(larp_gpu::frame::take_spare_us() as f32 / 1000.0);
    let base = if asked == 0 { 1.0 } else { f32::from_bits(asked) };
    let Some(share) = now.hold.frame(ms, spare, LEAST / base) else { return };
    SHARE.store(share.to_bits(), Relaxed);
    if (share - now.said).abs() >= 0.1 || (share >= 1.0 && now.said < 1.0) {
        now.said = share;
        tracing::info!("settings: object detail distance at {:.0}% to hold 30 frames a second", share * 100.0);
    }
}

fn scaled(base: f32, share: f32) -> f32 {
    (base * share).max(LEAST.min(base))
}

/// The scale to put in the title's global for the one `asked` for (bits,
/// `0` for the title's own, which `now` reads): `0` leaves it alone.
pub(super) fn scale(asked: u32, now: impl FnOnce() -> Option<f32>) -> u32 {
    scale_at(f32::from_bits(SHARE.load(Relaxed)), &OWN, asked, now)
}

fn scale_at(share: f32, own: &AtomicU32, asked: u32, now: impl FnOnce() -> Option<f32>) -> u32 {
    if asked != 0 {
        own.store(0, Relaxed);
        return if share < 1.0 { scaled(f32::from_bits(asked), share).to_bits() } else { asked };
    }
    if share >= 1.0 {
        // The title's own goes back once, then it is left alone.
        return own.swap(0, Relaxed);
    }
    let mut base = own.load(Relaxed);
    if base == 0 {
        let Some(v) = now().filter(|v| (LEAST..=4.0).contains(v)) else { return 0 };
        base = v.to_bits();
        own.store(base, Relaxed);
    }
    scaled(f32::from_bits(base), share).to_bits()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `seconds` of frames of `work`, paced to 30 a second where they can be.
    fn run(hold: &mut Hold, work: f32, seconds: f32) {
        let ms = work.max(FRAME);
        for _ in 0..(seconds * 1000.0 / ms) as u32 {
            hold.frame(ms, ms - work, LEAST);
        }
    }

    #[test]
    fn heavy_scenes_shorten_the_distance_and_spare_time_gives_it_back() {
        let mut hold = Hold::NEW;
        run(&mut hold, 25.0, 60.0);
        assert_eq!(hold.share, 1.0, "frames on time change nothing");
        run(&mut hold, 40.0, 2.0);
        assert!(hold.share < 0.9 && hold.share > 0.5, "{}", hold.share);
        run(&mut hold, 48.0, 30.0);
        assert_eq!(hold.share, LEAST);
        run(&mut hold, 33.0, 5.0);
        assert_eq!(hold.share, LEAST, "on time, but nothing to spare");
        run(&mut hold, 25.0, 15.0);
        assert_eq!(hold.share, 1.0);
    }

    #[test]
    fn a_stutter_or_a_load_is_no_heavy_scene() {
        let mut hold = Hold::NEW;
        for i in 0..900 {
            hold.frame(if i % 5 == 0 { 120.0 } else { FRAME }, 0.0, LEAST);
            hold.frame(if i % 7 == 0 { 900.0 } else { FRAME }, 0.0, LEAST);
        }
        assert_eq!(hold.share, 1.0);
    }

    #[test]
    fn a_try_that_makes_frames_late_is_repeated_later_each_time() {
        // Another pacer holds the frames: no spare time is ever seen.
        let mut hold = Hold::NEW;
        run(&mut hold, 48.0, 30.0);
        let mut waits = Vec::new();
        for _ in 0..3 {
            let mut ms = 0.0;
            while hold.frame(FRAME, 0.0, LEAST).is_none() {
                ms += FRAME;
            }
            waits.push(ms);
            run(&mut hold, 40.0, 1.0);
        }
        assert!(waits[1] > waits[0] * 1.5 && waits[2] > waits[1] * 1.5, "{waits:?}");
    }

    #[test]
    fn the_scale_stays_within_the_options_choices_and_the_titles_own_comes_back() {
        assert_eq!(scaled(1.0, 0.5), 0.5);
        assert_eq!(scaled(0.5, 0.3), 0.25);
        assert_eq!(scaled(0.2, 0.5), 0.2, "a lower one of the player's stays");
        let own = AtomicU32::new(0);
        let bits = |v: f32| v.to_bits();
        assert_eq!(scale_at(1.0, &own, bits(0.5), || None), bits(0.5));
        assert_eq!(scale_at(0.6, &own, bits(0.5), || None), bits(0.3));
        assert_eq!(scale_at(1.0, &own, 0, || Some(1.0)), 0, "left alone");
        assert_eq!(scale_at(0.6, &own, 0, || Some(1.0)), bits(0.6));
        assert_eq!(scale_at(0.5, &own, 0, || Some(0.6)), bits(0.5), "of the title's, not of ours");
        assert_eq!(scale_at(1.0, &own, 0, || Some(0.5)), bits(1.0), "put back");
        assert_eq!(scale_at(1.0, &own, 0, || Some(1.0)), 0);
    }
}
