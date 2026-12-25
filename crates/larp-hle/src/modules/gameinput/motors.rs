//! The motors of a pad that SDL reads through XInput, driven through
//! `Windows.Gaming.Input` instead of `XInputSetState`. There are wireless
//! pads that, sent the same speeds, vibrate on and take no stop after the
//! one and stop as told after the other.
//!
//! `Windows.Gaming.Input` does not say which XInput pad one of its own is, so
//! this is for a single pad: with more, or where Windows does not list the
//! pad, [`takes`] is false and the speeds go through SDL (`super::sdl`).
//!
//! One thread owns the pad. It sleeps until there is something to send.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, AtomicU32, Ordering};
use std::thread::Thread;
use std::time::{Duration, Instant};

use windows::Gaming::Input::{Gamepad, GamepadVibration};
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize};

/// The least time between two speeds sent; the newest asked for in between
/// goes next. Sent every 16 ms, a pad was seen not to vibrate at all.
const GAP: Duration = Duration::from_millis(50);
/// How long Windows gets to list a pad that connected, and how often it is
/// asked meanwhile.
const LOOK: Duration = Duration::from_secs(5);
const LOOK_AGAIN: Duration = Duration::from_millis(100);
/// How often the log says what was sent, if anything was.
const REPORT: Duration = Duration::from_secs(10);
/// How long the exit waits for the stop to go out.
const EXIT_WAIT: Duration = Duration::from_millis(250);

/// What the thread is to do, or did.
static PHASE: AtomicU8 = AtomicU8::new(NONE);
/// No pad for this thread.
const NONE: u8 = 0;
/// A pad connected; Windows is asked for it.
const LOOKING: u8 = 1;
/// The pad is driven here.
const FOUND: u8 = 2;
/// Windows does not have the pad, or refused a speed: it is SDL's.
const REFUSED: u8 = 3;
/// The process ends: the pad is to be stopped, then it was.
const ENDING: u8 = 4;
const ENDED: u8 = 5;

/// The speeds the title asked for last, low in the high half.
static ASKED: AtomicU32 = AtomicU32::new(0);
static THREAD: OnceLock<Option<Thread>> = OnceLock::new();

/// One XInput pad is connected, and no other: look for it.
pub(super) fn connected() {
    let thread = THREAD.get_or_init(|| {
        std::thread::Builder::new()
            .name("gameinput: motors".into())
            .spawn(|| {
                larp_tracy::thread_name("gameinput: motors");
                run();
            })
            .inspect_err(|e| tracing::warn!(error = %e, "host pads: motors thread not started"))
            .ok()
            .map(|handle| handle.thread().clone())
    });
    if thread.is_some() {
        ASKED.store(0, Ordering::Release);
        turn(LOOKING);
    }
}

/// There is no such pad any more, or more than one.
pub(super) fn gone() {
    turn(NONE);
}

/// Whether the speeds for the XInput pad belong here.
pub(super) fn takes() -> bool {
    !matches!(PHASE.load(Ordering::Acquire), NONE | REFUSED)
}

/// The speeds the title asked for; they hold until the next.
pub(super) fn set(low: u16, high: u16) {
    let speeds = u32::from(low) << 16 | u32::from(high);
    if ASKED.swap(speeds, Ordering::AcqRel) != speeds {
        wake();
    }
}

/// Stops the pad for good, from any exit path; waits [`EXIT_WAIT`] at most.
pub(super) fn stop() {
    if !takes() {
        return;
    }
    turn(ENDING);
    let start = Instant::now();
    while PHASE.load(Ordering::Acquire) != ENDED && start.elapsed() < EXIT_WAIT {
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Sets the phase, unless the process is ending, and wakes the thread.
fn turn(phase: u8) {
    let _ = PHASE.fetch_update(Ordering::AcqRel, Ordering::Acquire, |now| {
        (!matches!(now, ENDING | ENDED)).then_some(phase)
    });
    wake();
}

fn wake() {
    if let Some(Some(thread)) = THREAD.get() {
        thread.unpark();
    }
}

/// What to do about the speeds asked for.
#[derive(Debug, Eq, PartialEq)]
enum Next {
    /// They are the ones sent last.
    Rest,
    /// It is too soon after those.
    Wait(Duration),
    Send,
}

fn next(asked: u32, sent: u32, since: Duration) -> Next {
    if asked == sent {
        Next::Rest
    } else if since < GAP {
        Next::Wait(GAP - since)
    } else {
        Next::Send
    }
}

/// The one pad Windows lists; why not, when it is not one.
fn only() -> Result<Gamepad, String> {
    let pads = Gamepad::Gamepads().map_err(|e| e.to_string())?;
    match pads.Size().map_err(|e| e.to_string())? {
        1 => pads.GetAt(0).map_err(|e| e.to_string()),
        n => Err(format!("Windows.Gaming.Input lists {n} pads")),
    }
}

/// The pad that connected, as soon as Windows lists it.
fn look() -> Result<Gamepad, String> {
    let start = Instant::now();
    loop {
        match only() {
            Err(_) if start.elapsed() < LOOK && PHASE.load(Ordering::Acquire) == LOOKING => {
                std::thread::sleep(LOOK_AGAIN);
            }
            found => return found,
        }
    }
}

/// The pad, and what it was sent.
struct Motors {
    pad: Option<Gamepad>,
    sent: u32,
    at: Instant,
    /// Since the last line in the log.
    speeds: u32,
    stops: u32,
    told: Instant,
}

impl Motors {
    fn send(&mut self, speeds: u32) -> windows::core::Result<()> {
        // A pad that went and came back is another one to Windows, and the
        // list can lag behind: each vibration starts with the newest.
        if self.sent == 0
            && let Ok(pad) = only()
        {
            self.pad = Some(pad);
        }
        let Some(pad) = &self.pad else {
            return Ok(());
        };
        let level = |speed: u32| f64::from(speed) / f64::from(u16::MAX);
        let result = pad.SetVibration(GamepadVibration {
            LeftMotor: level(speeds >> 16),
            RightMotor: level(speeds & 0xffff),
            ..Default::default()
        });
        self.sent = speeds;
        self.at = Instant::now();
        if speeds == 0 {
            self.stops += 1;
        } else {
            self.speeds += 1;
        }
        if self.told.elapsed() >= REPORT {
            tracing::info!(
                speeds = self.speeds,
                stops = self.stops,
                low = speeds >> 24,
                high = speeds >> 8 & 0xff,
                "host pads: vibration sent through Windows.Gaming.Input"
            );
            (self.speeds, self.stops, self.told) = (0, 0, self.at);
        }
        result
    }

    /// Stops the pad, if it vibrates, and lets go of it.
    fn release(&mut self) {
        if self.sent != 0 {
            std::thread::sleep(GAP.saturating_sub(self.at.elapsed()));
            let _ = self.send(0);
        }
        self.pad = None;
        self.sent = 0;
    }
}

fn run() {
    // SAFETY: once, on a thread of its own that uses Windows' objects.
    if let Err(e) = unsafe { RoInitialize(RO_INIT_MULTITHREADED) } {
        tracing::warn!(error = %e, "host pads: Windows.Gaming.Input not started");
    }
    let start = Instant::now();
    let mut motors = Motors { pad: None, sent: 0, at: start, speeds: 0, stops: 0, told: start };
    loop {
        match PHASE.load(Ordering::Acquire) {
            LOOKING => {
                motors.release();
                let found = look();
                let phase = if found.is_ok() { FOUND } else { REFUSED };
                // Not when the pad went, or another came, meanwhile.
                if PHASE
                    .compare_exchange(LOOKING, phase, Ordering::AcqRel, Ordering::Acquire)
                    .is_err()
                {
                    continue;
                }
                match found {
                    Ok(pad) => {
                        motors.pad = Some(pad);
                        tracing::info!("host pads: vibration goes through Windows.Gaming.Input");
                    }
                    Err(why) => {
                        tracing::warn!("host pads: vibration goes through SDL: {why}");
                    }
                }
            }
            FOUND => {
                let asked = ASKED.load(Ordering::Acquire);
                match next(asked, motors.sent, motors.at.elapsed()) {
                    Next::Rest => std::thread::park(),
                    Next::Wait(time) => std::thread::park_timeout(time),
                    Next::Send => {
                        if let Err(e) = motors.send(asked) {
                            tracing::warn!(
                                error = %e,
                                "host pads: Windows.Gaming.Input refused a vibration, SDL's turn"
                            );
                            let _ = PHASE.compare_exchange(
                                FOUND,
                                REFUSED,
                                Ordering::AcqRel,
                                Ordering::Acquire,
                            );
                        }
                    }
                }
            }
            ENDING => {
                motors.release();
                PHASE.store(ENDED, Ordering::Release);
                return;
            }
            _ => {
                motors.release();
                std::thread::park();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speeds_go_out_at_most_once_per_gap_and_a_stop_is_never_left_out() {
        let (speed, stop) = (0x8000_4000, 0);
        assert_eq!(next(speed, speed, Duration::ZERO), Next::Rest);
        assert_eq!(next(speed, stop, GAP), Next::Send);
        // A stop asked for right after a speed waits, and then goes.
        assert_eq!(next(stop, speed, Duration::from_millis(20)), Next::Wait(Duration::from_millis(30)));
        assert_eq!(next(stop, speed, GAP), Next::Send);
    }
}
