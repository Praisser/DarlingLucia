//! What a pool of kept things has not needed for a while.
//!
//! A pool whose things are taken and given back every frame holds many of
//! them at any one moment, and few or none at the moment of the frame that
//! needs the most. Only the fewest it held over a time ([`LOOKS`] looks, one
//! a second) were needed by nobody in that time. Letting go of more does not
//! save memory: the next frame makes the rest again, on the thread that
//! waits for it.

/// Looks a thing must stay unneeded for before it goes.
const LOOKS: usize = 5;

/// The fewest things (or bytes) a pool held between the last looks.
pub(crate) struct Unneeded {
    least: [u64; LOOKS],
    at: usize,
}

impl Unneeded {
    pub(crate) const fn new() -> Self {
        Unneeded { least: [0; LOOKS], at: 0 }
    }

    /// One look: `least` is the fewest the pool held since the look before.
    /// Returns how many it can let go of now, which the pool must do.
    pub(crate) fn look(&mut self, least: u64) -> u64 {
        self.least[self.at] = least;
        self.at = (self.at + 1) % LOOKS;
        let spare = self.least.iter().copied().min().unwrap_or(0);
        for l in &mut self.least {
            *l -= spare;
        }
        spare
    }
}

#[cfg(test)]
mod tests {
    use super::{LOOKS, Unneeded};

    #[test]
    fn only_what_stayed_unneeded_at_every_look_goes() {
        let mut u = Unneeded::new();
        for _ in 1..LOOKS {
            assert_eq!(u.look(7), 0);
        }
        assert_eq!(u.look(5), 5);
        // What went is not counted again; the rest was needed once.
        assert_eq!(u.look(2), 0);
        for _ in 0..LOOKS * 2 {
            u.look(0);
        }
        assert_eq!(u.look(9), 0);
    }

    #[test]
    fn a_pool_used_up_every_second_keeps_everything() {
        let mut u = Unneeded::new();
        assert!((0..50).all(|_| u.look(0) == 0));
    }
}
