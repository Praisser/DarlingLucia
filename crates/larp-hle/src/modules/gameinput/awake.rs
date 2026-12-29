//! Keeps the screen on while a controller is in use. Windows counts the
//! keyboard and mouse as a sign that someone is there, not a controller, so
//! a long drive let the screen go dark or the PC go to sleep.
//! `LARP_STAY_AWAKE=0` leaves that to Windows.

use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// The shortest time Windows can be set to is a minute.
const EVERY: Duration = Duration::from_secs(20);

fn due(last: Option<Instant>, now: Instant) -> bool {
    last.is_none_or(|last| now.saturating_duration_since(last) >= EVERY)
}

/// A pad was used, `now`: Windows' idle clocks start again, if the game is
/// in front. A pad that is let go of lets the screen go dark as before.
pub(super) fn pad_used(now: Instant) {
    static ON: LazyLock<bool> = LazyLock::new(|| {
        !std::env::var("LARP_STAY_AWAKE")
            .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false" | "off" | "no"))
    });
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    if !*ON {
        return;
    }
    let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
    if !due(*last, now) {
        return;
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Power::{ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState};
        if !super::host::focused() {
            return;
        }
        // SAFETY: a plain call. Without ES_CONTINUOUS it starts the clocks
        // again once and leaves nothing set.
        unsafe { SetThreadExecutionState(ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED) };
    }
    *last = Some(now);
}

#[cfg(test)]
#[test]
fn the_clocks_are_not_started_again_at_every_read() {
    let start = Instant::now();
    assert!(due(None, start));
    assert!(!due(Some(start), start + EVERY / 2));
    assert!(due(Some(start), start + EVERY));
}
