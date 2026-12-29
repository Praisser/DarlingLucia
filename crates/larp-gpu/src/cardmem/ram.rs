//! Unified 1 Hz system RAM and commit reclaim coordinator.
//!
//! Coordinates physical RAM and Windows commit pressure in one ordered ladder
//! so subsystems never refill memory another just released:
//! - `< 6 GiB` free physical RAM: activates idle zero-page trimming
//!   ([`super::emptypages`]) and wakes the driver shader-cache trimmer.
//! - `< 3 GiB` free physical RAM or `< 3 GiB` commit headroom: enters low-RAM
//!   mode, trims clean driver-cache pages first (`2 s` head-start when commit
//!   is healthy), then reclaims idle pager blocks, empty buffer heaps, and
//!   idle copy slabs.
//! - `< 1 GiB` free physical RAM or `< 1 GiB` commit headroom (`Critical`):
//!   immediately drops last spare heaps across `heaps` and `ownedslab`.
//!
//! Started once automatically from `crate::cardmem` initialization.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, Once};
use std::time::Duration;

const GIB: u64 = 1 << 30;
const HEAD_START: u32 = 2;
const LOW_ENTER_PHYS: u64 = 2 * GIB;
const LOW_LEAVE_PHYS: u64 = 3 * GIB;
const COMMIT_SHORT: u64 = 3 * GIB;
const CRITICAL: u64 = GIB;
const CRITICAL_OVER: u64 = 3 * GIB / 2;
const LINE_MS: u64 = 10_000;
const GIVEN_MS: u64 = 60_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Memory {
    pub(crate) total: u64,
    pub(crate) free: u64,
    pub(crate) commit_limit: u64,
    pub(crate) commit_free: u64,
}

/// Samples system physical memory and commit headroom in bytes.
pub(crate) fn memory() -> Option<Memory> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut m = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: `dwLength` matches `MEMORYSTATUSEX`.
    (unsafe { GlobalMemoryStatusEx(&mut m) } != 0).then_some(Memory {
        total: m.ullTotalPhys,
        free: m.ullAvailPhys,
        commit_limit: m.ullTotalPageFile,
        commit_free: m.ullAvailPageFile,
    })
}

fn process_memory() -> (u64, u64) {
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut p = PROCESS_MEMORY_COUNTERS {
        cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        ..Default::default()
    };
    // SAFETY: queries our own process into a sized output struct.
    unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut p, p.cb) };
    (p.WorkingSetSize as u64, p.PagefileUsage as u64)
}

#[derive(Clone, Copy, Debug)]
#[repr(usize)]
pub(crate) enum Source {
    Heaps = 0,
    EmptyPages = 1,
}

static GIVEN: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

pub(crate) fn gave(source: Source, bytes: u64) {
    GIVEN[source as usize].fetch_add(bytes, Relaxed);
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Level {
    #[default]
    Normal,
    Low,
    Critical,
}

fn low_state(previous: bool, headroom: Option<(u64, u64)>) -> bool {
    let Some((commit, phys)) = headroom else {
        return previous;
    };
    if previous {
        phys < LOW_LEAVE_PHYS || commit < COMMIT_SHORT
    } else {
        phys < LOW_ENTER_PHYS || commit < COMMIT_SHORT
    }
}

fn level(previous: Level, low: bool, headroom: Option<(u64, u64)>) -> Level {
    if !low {
        return Level::Normal;
    }
    let Some((commit, physical)) = headroom else {
        return if previous == Level::Normal {
            Level::Low
        } else {
            previous
        };
    };
    let over = if previous == Level::Critical {
        CRITICAL_OVER
    } else {
        CRITICAL
    };
    if commit.min(physical) < over {
        Level::Critical
    } else {
        Level::Low
    }
}

#[derive(Default)]
struct Relief {
    low: bool,
    level: Level,
    seconds: u32,
    cache_first: bool,
}

impl Relief {
    fn step(
        &mut self,
        headroom: Option<(u64, u64)>,
        ask_cache: impl FnOnce() -> bool,
    ) -> (bool, Level) {
        self.low = low_state(self.low, headroom);
        self.level = level(self.level, self.low, headroom);
        if !self.low {
            self.seconds = 0;
            self.cache_first = false;
            return (false, self.level);
        }
        let asked = ask_cache();
        if self.seconds == 0 {
            self.cache_first = asked;
        }
        self.seconds = self.seconds.saturating_add(1);
        let commit_short = headroom.is_none_or(|(commit, _)| commit < COMMIT_SHORT);
        let own = commit_short
            || self.level == Level::Critical
            || !self.cache_first
            || self.seconds > HEAD_START;
        (own, self.level)
    }
}

#[derive(Default)]
struct Said {
    level: Level,
    at: Option<u64>,
}

impl Said {
    fn due(&mut self, level: Level, given: bool, now: u64) -> bool {
        let wait = if level != self.level {
            LINE_MS
        } else if given {
            GIVEN_MS
        } else {
            return false;
        };
        if self.at.is_some_and(|at| now.saturating_sub(at) < wait) {
            return false;
        }
        self.level = level;
        self.at = Some(now);
        true
    }
}

static GIVING: AtomicBool = AtomicBool::new(false);
static CRITICAL_NOW: AtomicBool = AtomicBool::new(false);

/// Whether the coordinator is actively shedding layer reserves for RAM/commit.
pub(crate) fn giving() -> bool {
    GIVING.load(Relaxed)
}

/// Whether physical RAM or commit headroom is currently critical (`< 1 GiB`).
pub(crate) fn is_critical() -> bool {
    CRITICAL_NOW.load(Relaxed)
}

/// Starts the 1 Hz unified RAM/commit coordinator thread once.
pub(crate) fn start() {
    static STARTED: Once = Once::new();
    STARTED.call_once(|| {
        if cfg!(test) {
            return;
        }
        let _ = std::thread::Builder::new()
            .name("larp-ram-ladder".into())
            .spawn(run);
    });
}

fn run() {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
    };
    // SAFETY: lowers only this 1 Hz coordinator thread's priority.
    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) };

    let mut tick: u64 = 0;
    let poll_stride = super::commit_pressure::POLL_EVERY.as_secs().max(1);
    loop {
        if tick.is_multiple_of(poll_stride) {
            super::commit_pressure::poll();
        }
        step_once();
        tick = tick.wrapping_add(1);
        std::thread::sleep(Duration::from_secs(1));
    }
}

fn step_once() {
    static STATE: Mutex<(Relief, Said)> = Mutex::new((
        Relief {
            low: false,
            level: Level::Normal,
            seconds: 0,
            cache_first: false,
        },
        Said {
            level: Level::Normal,
            at: None,
        },
    ));

    let mem = memory();
    let headroom = mem.map(|m| (m.commit_free, m.free));
    super::emptypages::second(headroom);
    crate::drivercache::second();

    let now_ms = crate::host::now_ms();
    static LAST_TRIM_MS: AtomicU64 = AtomicU64::new(0);
    static LAST_SHED_MS: AtomicU64 = AtomicU64::new(0);
    const TRIM_COOLDOWN_MS: u64 = 30_000;
    const SHED_COOLDOWN_MS: u64 = 10_000;

    let (own, cur_level, before, due) = {
        let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
        let (relief, said) = &mut *guard;
        let (own, cur_level) = relief.step(headroom, || {
            let last = LAST_TRIM_MS.load(Relaxed);
            if last == 0 || now_ms.saturating_sub(last) >= TRIM_COOLDOWN_MS {
                LAST_TRIM_MS.store(now_ms, Relaxed);
                crate::drivercache::trim_now();
                true
            } else {
                false
            }
        });
        let before = said.level;
        let due = said
            .due(cur_level, given(), now_ms)
            .then_some(cur_level);
        (own, cur_level, before, due)
    };

    GIVING.store(own, Relaxed);
    CRITICAL_NOW.store(cur_level == Level::Critical, Relaxed);

    if own {
        let last_shed = LAST_SHED_MS.load(Relaxed);
        let can_shed = cur_level == Level::Critical
            || last_shed == 0
            || now_ms.saturating_sub(last_shed) >= SHED_COOLDOWN_MS;
        if can_shed {
            LAST_SHED_MS.store(now_ms, Relaxed);
            crate::pager::settle_idle();
            let freed = if cur_level == Level::Critical {
                crate::heaps::let_go_of_empty()
                    .saturating_add(crate::ownedslab::let_go_of_empty())
            } else {
                crate::ownedslab::sweep();
                crate::heaps::trim_empty_spares()
            };
            if freed > 0 {
                gave(Source::Heaps, freed);
            }
        }
    } else {
        crate::ownedslab::sweep();
    }

    if let Some(now_level) = due {
        log_line(
            &if before == now_level {
                format!("still {now_level:?}")
            } else {
                format!("{before:?} -> {now_level:?}")
            },
            mem.unwrap_or_default(),
        );
    }
}

fn given() -> bool {
    GIVEN.iter().any(|n| n.load(Relaxed) != 0)
}

fn take_given_mb() -> [u64; 2] {
    GIVEN.each_ref().map(|n| n.swap(0, Relaxed) >> 20)
}

fn log_line(when: &str, m: Memory) {
    let mb = |b: u64| b >> 20;
    let (working_set, private) = process_memory();
    let [heaps, empty] = take_given_mb();
    tracing::info!(
        pressure = when,
        ram_mb = mb(m.total),
        ram_free_mb = mb(m.free),
        commit_limit_mb = mb(m.commit_limit),
        commit_free_mb = mb(m.commit_free),
        game_ram_mb = mb(working_set),
        game_commit_mb = mb(private),
        commit_tier = ?super::commit_pressure::tier(),
        driver_cache_mapped_mb = crate::drivercache::last_mapped_mb(),
        let_go_heaps_mb = heaps,
        let_go_empty_mb = empty,
        "PC memory ladder"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn both(n: u64) -> Option<(u64, u64)> {
        Some((n, n))
    }

    const fn ram_only(physical: u64) -> Option<(u64, u64)> {
        Some((40 * GIB, physical))
    }

    #[test]
    fn driver_cache_gets_head_start_when_commit_is_healthy() {
        let mut relief = Relief::default();
        assert_eq!(relief.step(both(8 * GIB), || panic!("not low")), (false, Level::Normal));
        for _ in 0..HEAD_START {
            assert_eq!(relief.step(ram_only(3 * GIB / 2), || true), (false, Level::Low));
        }
        assert_eq!(relief.step(ram_only(3 * GIB / 2), || false), (true, Level::Low));
        assert_eq!(relief.step(both(4 * GIB), || panic!("recovered")), (false, Level::Normal));
    }

    #[test]
    fn short_commit_or_critical_reclaims_immediately() {
        let mut relief = Relief::default();
        assert_eq!(
            relief.step(Some((COMMIT_SHORT - 1, 8 * GIB)), || true),
            (true, Level::Low)
        );
        let mut relief = Relief::default();
        assert_eq!(
            relief.step(ram_only(CRITICAL - 1), || true),
            (true, Level::Critical)
        );
    }

    #[test]
    fn critical_level_has_hysteresis() {
        assert_eq!(level(Level::Normal, true, both(CRITICAL)), Level::Low);
        assert_eq!(level(Level::Low, true, both(CRITICAL - 1)), Level::Critical);
        assert_eq!(level(Level::Critical, true, both(CRITICAL_OVER - 1)), Level::Critical);
        assert_eq!(level(Level::Critical, true, both(CRITICAL_OVER)), Level::Low);
        assert_eq!(level(Level::Critical, false, both(0)), Level::Normal);
    }

    #[test]
    fn said_throttles_hovering_logs() {
        let mut said = Said::default();
        assert!(!said.due(Level::Normal, false, 0));
        assert!(said.due(Level::Low, false, 1_000));
        assert!(!said.due(Level::Low, false, 600_000));
        assert!(said.due(Level::Critical, true, 601_000));
        assert!(!said.due(Level::Normal, true, 605_000));
        assert!(said.due(Level::Normal, false, 611_000));
        assert!(!said.due(Level::Normal, true, 670_999));
        assert!(said.due(Level::Normal, true, 671_000));
    }
}
