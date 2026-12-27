//! The in-game "Vibration & Haptics Strength" slider: the title scales its own
//! levels for positions 1 to 10, but at 0 it still sends rumble, trigger effects
//! and `PadHaptics` audio. At 0 all three are muted and what is queued is dropped.
//!
//! `LARP_PAD_VIBRATION=0`, or F10's row, holds the slider at 0 whatever the
//! title's settings say: some pads stop obeying during long vibration and
//! then vibrate on, whatever they are sent, until they are switched off.
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// Even: audible, odd: muted. It moves on at every edge, so a request made
/// before a mute is not played after it.
static GENERATION: AtomicU32 = AtomicU32::new(0);

/// Whether `LARP_PAD_VIBRATION`'s value leaves vibration on: anything but an
/// off word does.
fn allowed(value: Option<&str>) -> bool {
    !value.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
}

/// Vibration turned off, by `LARP_PAD_VIBRATION` at the start or since in F10.
static OFF: AtomicBool = AtomicBool::new(false);

fn switched_off() -> bool {
    static READ: OnceLock<()> = OnceLock::new();
    READ.get_or_init(|| {
        let off = !allowed(std::env::var("LARP_PAD_VIBRATION").ok().as_deref());
        if off {
            tracing::info!("controller feedback: off (LARP_PAD_VIBRATION)");
        }
        OFF.store(off, Ordering::Release);
    });
    OFF.load(Ordering::Acquire)
}

/// F10's row: vibration on or off, at once.
pub(crate) fn set_vibration(on: bool) {
    if switched_off() != on {
        return;
    }
    OFF.store(!on, Ordering::Release);
    if !on {
        super::playstation::clear_triggers();
        super::haptics::clear_pending();
    }
    tracing::info!(on, "controller feedback: switched in F10");
}

/// The player uses the keyboard and mouse: a pad lies on the desk.
static TYPING: AtomicBool = AtomicBool::new(false);

/// Says whether the player uses the keyboard and mouse now; true when they
/// have just gone over to them.
pub(super) fn set_typing(typing: bool) -> bool {
    TYPING.swap(typing, Ordering::Relaxed) != typing && typing
}

pub(super) fn typing() -> bool {
    TYPING.load(Ordering::Relaxed)
}

/// The motor levels to set for those the title asks: none on a pad that
/// lies on the desk.
pub(super) fn felt(levels: [f32; 4], typing: bool) -> [f32; 4] {
    if typing { [0.0; 4] } else { levels }
}

/// The state a request was made in.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct Feedback(u32);

impl Feedback {
    pub(super) fn current() -> Self {
        if switched_off() {
            return Self(1);
        }
        Self(GENERATION.load(Ordering::Acquire))
    }

    pub(super) fn enabled(self) -> bool {
        self.0 & 1 == 0
    }

    /// Whether a request made in this state may still play.
    pub(super) fn allows(self) -> bool {
        self.enabled() && self == Self::current()
    }

    fn with_strength(self, strength: u32) -> Self {
        if strength <= 10 && (strength != 0) != self.enabled() {
            Self(self.0.wrapping_add(1))
        } else {
            self
        }
    }
}

/// The slider's position (`0..=10`) as the title applies its settings.
pub(crate) fn set_feedback_strength(strength: u32) {
    static LAST: AtomicU32 = AtomicU32::new(u32::MAX);
    if LAST.swap(strength, Ordering::Relaxed) != strength {
        tracing::info!(strength, "controller feedback: the game's own strength");
    }
    // (Kept also while F10 has vibration off: it holds again after.)
    let previous = Feedback(GENERATION.load(Ordering::Acquire));
    let next = previous.with_strength(strength);
    if previous != next {
        GENERATION.store(next.0, Ordering::Release);
        if !next.enabled() {
            super::playstation::clear_triggers();
            super::haptics::clear_pending();
        }
        tracing::info!(strength, muted = !next.enabled(), "controller feedback: strength slider applied");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pad_is_still_while_the_player_types() {
        let levels = [1.0, 0.5, 0.25, 0.75];
        assert_eq!(felt(levels, true), [0.0; 4]);
        assert_eq!(felt(levels, false), levels);
    }

    #[test]
    fn only_an_off_word_turns_vibration_off() {
        for on in [None, Some(""), Some("1"), Some("on"), Some("2")] {
            assert!(allowed(on), "{on:?}");
        }
        for off in ["0", " 0 ", "off", "FALSE", "no"] {
            assert!(!allowed(Some(off)), "{off:?}");
        }
    }

    #[test]
    fn only_the_edges_of_zero_move_the_state() {
        let start = Feedback::default();
        for strength in (1..=11).chain([u32::MAX]) {
            assert_eq!(start.with_strength(strength), start);
        }
        let muted = start.with_strength(0);
        assert!(!muted.enabled());
        assert_eq!(muted.with_strength(0), muted);
        assert_eq!(muted.with_strength(11), muted);
        let resumed = muted.with_strength(1);
        assert!(resumed.enabled());
        assert_ne!(resumed, start);
    }
}
