//! The in-game "Vibration & Haptics Strength" slider: the title scales its own
//! levels for positions 1 to 10, but at 0 it still sends rumble, trigger effects
//! and `PadHaptics` audio. At 0 all three are muted and what is queued is dropped.
//! Adapted from GPL-3.0-or-later code; see NOTICE.
use std::sync::atomic::{AtomicU32, Ordering};

/// Even: audible, odd: muted. It moves on at every edge, so a request made
/// before a mute is not played after it.
static GENERATION: AtomicU32 = AtomicU32::new(0);

/// The state a request was made in.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct Feedback(u32);

impl Feedback {
    pub(super) fn current() -> Self {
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
    let previous = Feedback::current();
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
