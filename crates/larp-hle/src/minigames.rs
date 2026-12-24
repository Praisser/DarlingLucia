//! Active stick-minigame detection for mouse and keyboard (supported build
//! only).
//!
//! Hooks the per-frame option checks made by active vehicle break-in loops
//! (slim jim, lock pick, hotwiring) and by default rotate-right-stick fishing,
//! passing straight through to the title's own functions untouched while
//! recording when each minigame last ticked.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Instant;

use larp_loader::callhook;

/// `fn() -> u32`, the title's Fishing option.
const FISHING_OPTION: usize = 0x02c6_87d0;
/// Per-frame fishing checks when the line is in the water / actively reeling
/// or fighting a hooked fish and Rotate Right Stick (`0`) is active:
/// - `0x02c6_cf74`: reeling input state (`state == 9`) reading right-stick rotation
/// - `0x02c6_f2c8`: bobber-in-water ready-to-reel state
/// - `0x02c7_5c93`: hooked-fish tension / reeling loop (`0x200000`)
const FISHING_REEL_CALLS: [usize; 3] = [0x02c6_cf74, 0x02c6_f2c8, 0x02c7_5c93];

/// `fn() -> bool`, the title's Simplified Mini Games option.
const SIMPLIFIED: usize = 0x036e_89e0;
/// Per-frame update calls of breaking in (slim jim, lock pick).
const BREAK_IN_TICK_CALLS: [usize; 3] = [0x036e_870b, 0x036e_9780, 0x046d_8262];

const BREAK_IN_HELPER_TICK: usize = 0x036f_1ad0;
const BREAK_IN_HELPER_CALLS: [usize; 4] = [0x036f_45a4, 0x036f_4df9, 0x036f_5772, 0x036f_5ffc];
const BREAK_IN_HELPER_MODE_OFF: usize = 0x7c;
const BREAK_IN_HELPER_RUNNING: u32 = 0x266;
const BREAK_IN_HELPER_DONE: u32 = 2;

/// How long after the last per-frame tick a minigame still counts as active
/// (bridges a slow frame without lingering after the minigame ends).
const ACTIVE_GRACE_MS: u64 = 250;

static BASE: AtomicUsize = AtomicUsize::new(0);
/// Monotonic epoch (`ms + 1`; `0` means never stamped).
static EPOCH: OnceLock<Instant> = OnceLock::new();
static LAST_BREAK_IN_MS: AtomicU64 = AtomicU64::new(0);
static LAST_FISHING_REEL_MS: AtomicU64 = AtomicU64::new(0);

fn stamp_ms() -> u64 {
    let origin = *EPOCH.get_or_init(Instant::now);
    origin.elapsed().as_millis() as u64 + 1
}

fn is_recent_at(last: u64, now: u64) -> bool {
    last != 0 && now.saturating_sub(last) <= ACTIVE_GRACE_MS
}

fn is_recent(slot: &AtomicU64) -> bool {
    is_recent_at(slot.load(Ordering::Relaxed), stamp_ms())
}

/// Whether a vehicle break-in minigame (slim jim, lock pick, or hotwiring)
/// ticked within the last frame window.
pub(crate) fn break_in_active() -> bool {
    is_recent(&LAST_BREAK_IN_MS)
}

/// Whether default rotate-right-stick fishing (`FISHING_OPTION == 0`) ticked
/// its reeling loop within the last frame window.
pub(crate) fn fishing_reel_active() -> bool {
    is_recent(&LAST_FISHING_REEL_MS)
}

extern "C" fn fishing_reel_tick() -> u32 {
    // SAFETY: the function the call was to ([`install`]).
    let mode = unsafe {
        std::mem::transmute::<usize, extern "C" fn() -> u32>(BASE.load(Ordering::Relaxed) + FISHING_OPTION)()
    };
    if mode == 0 {
        LAST_FISHING_REEL_MS.store(stamp_ms(), Ordering::Relaxed);
    }
    mode
}

extern "C" fn break_in_tick() -> u8 {
    // SAFETY: the function the call was to ([`install`]).
    let simplified =
        unsafe { std::mem::transmute::<usize, extern "C" fn() -> u8>(BASE.load(Ordering::Relaxed) + SIMPLIFIED)() };
    if simplified == 0 {
        LAST_BREAK_IN_MS.store(stamp_ms(), Ordering::Relaxed);
    }
    simplified
}

extern "C" fn break_in_helper_tick(helper: *mut u8, ctx: *mut u8, state: u32, flag: u8) -> u32 {
    // SAFETY: the function the call was to ([`install`]).
    let ret = unsafe {
        std::mem::transmute::<usize, extern "C" fn(*mut u8, *mut u8, u32, u8) -> u32>(
            BASE.load(Ordering::Relaxed) + BREAK_IN_HELPER_TICK,
        )(helper, ctx, state, flag)
    };
    if ret == BREAK_IN_HELPER_RUNNING || ret == state {
        let mode = if helper.is_null() {
            2
        } else {
            // SAFETY: `helper` is the active break-in minigame helper (`+0x7c` holds its stick mode).
            unsafe { *(helper.add(BREAK_IN_HELPER_MODE_OFF) as *const u32) }
        };
        if mode != 0 {
            LAST_BREAK_IN_MS.store(stamp_ms(), Ordering::Relaxed);
        }
    } else if ret == BREAK_IN_HELPER_DONE {
        LAST_BREAK_IN_MS.store(0, Ordering::Relaxed);
    }
    ret
}

/// Places the observation calls.
///
/// # Safety
/// `base` is the supported build's mapped image and no title thread runs yet.
pub(crate) unsafe fn install(base: usize) {
    BASE.store(base, Ordering::Relaxed);
    let calls: [(&[usize], usize, usize); 3] = [
        (&FISHING_REEL_CALLS, FISHING_OPTION, fishing_reel_tick as *const () as usize),
        (&BREAK_IN_TICK_CALLS, SIMPLIFIED, break_in_tick as *const () as usize),
        (&BREAK_IN_HELPER_CALLS, BREAK_IN_HELPER_TICK, break_in_helper_tick as *const () as usize),
    ];
    for (sites, target, ours) in calls {
        let sites: Vec<usize> = sites.iter().map(|rva| base + rva).collect();
        // SAFETY: the caller's promise; every site is checked before any is
        // changed, and ours has the signature of the target.
        if let Err(e) = unsafe { callhook::replace_calls(&sites, base + target, ours) } {
            tracing::warn!(error = %e, "minigame detection: a tick hook was skipped");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_stamp_marks_minigame_active() {
        assert!(!is_recent_at(0, 1_000));
        assert!(is_recent_at(1_000, 1_000));
        assert!(is_recent_at(1_000, 1_000 + ACTIVE_GRACE_MS));
        assert!(!is_recent_at(1_000, 1_000 + ACTIVE_GRACE_MS + 1));

        let slot = AtomicU64::new(0);
        assert!(!is_recent(&slot));
        slot.store(stamp_ms(), Ordering::Relaxed);
        assert!(is_recent(&slot));
    }
}
