//! The card's memory asked of the system as this process's own.
//!
//! What a process holds of the card past its budget the system moves to the
//! PC's memory, and does not always bring back once there is room again:
//! frames then stay slow until the next start. A process may say how much of
//! the card it cannot do without; the system keeps its budget at no less and
//! takes from the other programs first. Nothing is allocated by it.
//!
//! `LARP_CARD_RESERVE`: on by itself for a card of its own memory under
//! 10 GiB, `1` for any card, `0` for none.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const EVERY: Duration = Duration::from_secs(1);
/// The change it is set again for, and the change that is said.
const STEP: u64 = 32 << 20;
const SAID: u64 = 256 << 20;
/// Refusals in a row after which it is not asked again.
const TRIES: u32 = 5;
/// Cards it is on for by itself. A processor's graphics have less than the
/// least here, or the PC's memory.
const SMALL: std::ops::Range<u64> = 2 << 30..10 << 30;

fn wanted(asked: Option<&str>, physical: u64) -> bool {
    match asked.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Some("0" | "off" | "false" | "no") => false,
        Some("1" | "on" | "true" | "yes") => physical != 0,
        _ => SMALL.contains(&physical),
    }
}

/// How much to reserve: the whole budget, at most what the system says it
/// can. What is held already can be held on.
fn target(budget: u64, available: u64, held: u64) -> u64 {
    available.max(held).min(budget)
}

/// Whether to set it for `target`: never set, moved by [`STEP`], or the
/// system holds that much less than it.
fn due(target: u64, set: Option<u64>, held: u64) -> bool {
    target != 0 && set.is_none_or(|s| s.abs_diff(target) >= STEP || held.saturating_add(STEP) < target)
}

struct State {
    at: Option<Instant>,
    set: Option<u64>,
    said: u64,
    refused: u32,
}

static STATE: Mutex<State> = Mutex::new(State { at: None, set: None, said: 0, refused: 0 });
/// Off for this run, or refused too often.
static OVER: AtomicBool = AtomicBool::new(false);

/// Once a frame; looks once a second.
pub(crate) fn tick() {
    if OVER.load(Relaxed) {
        return;
    }
    let Ok(mut state) = STATE.try_lock() else { return };
    if state.at.is_some_and(|at| at.elapsed() < EVERY) {
        return;
    }
    let Some(host) = crate::host::host() else { return };
    state.at = Some(Instant::now());
    static ON: OnceLock<bool> = OnceLock::new();
    if !*ON.get_or_init(|| wanted(std::env::var("LARP_CARD_RESERVE").ok().as_deref(), host.adapter_memory())) {
        OVER.store(true, Relaxed);
        return;
    }
    let Some([[budget, used, available, held], _]) = host.video_memory_groups() else { return };
    let target = target(budget, available, held);
    if !due(target, state.set, held) {
        return;
    }
    match host.reserve_video_memory(target) {
        Ok(()) => {
            if state.set.is_none() || state.said.abs_diff(target) >= SAID {
                tracing::info!(
                    reserved_mb = target >> 20,
                    used_mb = used >> 20,
                    budget_mb = budget >> 20,
                    "card memory: reserved for this process"
                );
                state.said = target;
            }
            (state.set, state.refused) = (Some(target), 0);
        }
        Err(error) => {
            state.refused += 1;
            if state.refused == TRIES {
                OVER.store(true, Relaxed);
                tracing::info!(%error, asked_mb = target >> 20, "card memory: the system does not reserve it for this process");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = 1 << 20;

    #[test]
    fn small_cards_reserve_by_themselves() {
        assert!(wanted(None, 7971 * MB) && wanted(Some("auto"), 6000 * MB));
        assert!(!wanted(None, 0) && !wanted(None, 128 * MB) && !wanted(None, 12_000 * MB));
        assert!(wanted(Some(" 1 "), 24_000 * MB) && !wanted(Some("on"), 0));
        assert!(!wanted(Some("off"), 7971 * MB));
    }

    #[test]
    fn the_budget_is_asked_for_up_to_what_can_be_reserved() {
        assert_eq!(target(7000 * MB, 3753 * MB, 0), 3753 * MB);
        assert_eq!(target(3000 * MB, 3753 * MB, 0), 3000 * MB);
        assert_eq!(target(7000 * MB, 0, 3753 * MB), 3753 * MB, "what is held stays");
        assert!(due(100 * MB, None, 0) && !due(0, None, 0));
        assert!(!due(3753 * MB, Some(3750 * MB), 3750 * MB));
        assert!(due(3753 * MB, Some(3700 * MB), 3700 * MB));
        assert!(due(3753 * MB, Some(3753 * MB), 0), "the system let go of it");
    }
}
