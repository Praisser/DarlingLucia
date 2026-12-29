//! What the other programs hold of the card's memory.
//!
//! The system gives a game nearly the whole card as its budget while little
//! of the card is in use, and takes off what the other programs hold only
//! once the card fills: the budget at the start says nothing of them. The
//! system's own counters do ("GPU Process Memory", "GPU Adapter Memory").
//! They are read for two things: the stream budget at the start
//! ([`others`]), and a line in the log that names the large ones ([`say`]).
//! A figure larger than the card is no figure (one process was said to hold
//! 1.3 TB) and is left out. `LARP_CARD_NEIGHBOURS=0` turns both off.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::time::Duration;

use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Performance::{
    PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_LARGE, PDH_MORE_DATA, PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData,
    PdhGetFormattedCounterArrayW, PdhOpenQueryW,
};

/// The most times a run looks for the log: the budget may swing.
const LOOKS: u32 = 6;
/// Programs that hold less are counted and not named: players post their
/// logs, and the small ones explain nothing.
const NAMED: u64 = 256 << 20;
/// How long the start waits for the counters: they take some tenths of a
/// second, and on a PC whose counters are broken they may never answer.
const PATIENCE: Duration = Duration::from_millis(1500);

fn on() -> bool {
    crate::switch_on("LARP_CARD_NEIGHBOURS")
}

/// The host's card as the counters' instances name it, and its memory in
/// bytes.
fn card() -> Option<(String, u64)> {
    let host = crate::host::host()?;
    // SAFETY: a plain query of a live device.
    let luid = unsafe { host.device.GetAdapterLuid() };
    Some((card_name(luid.HighPart, luid.LowPart), host.adapter_memory())).filter(|c| c.1 != 0)
}

fn card_name(high: i32, low: u32) -> String {
    format!("luid_0x{high:08x}_0x{low:08x}_")
}

/// What the other programs hold of the card's own memory, in bytes, besides
/// `ours`; `None` where the system does not say in time.
pub(crate) fn others(ours: u64) -> Option<u64> {
    if !on() {
        return None;
    }
    let (card, size) = card()?;
    let (say, said) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("larp card memory".to_owned())
        .spawn(move || {
            let _ = say.send(whole(read(windows_sys::core::w!("\\GPU Adapter Memory(*)\\Dedicated Usage")), &card));
        })
        .ok()?;
    let all = said.recv_timeout(PATIENCE).ok()??;
    (all <= size).then(|| all.saturating_sub(ours))
}

/// The use of all of `card`'s parts together.
fn whole(all: Vec<(String, u64)>, card: &str) -> Option<u64> {
    all.into_iter().filter(|(name, _)| name.to_ascii_lowercase().starts_with(card)).map(|(_, bytes)| bytes).reduce(|a, b| a + b)
}

/// Says which programs hold the card's memory, `when`; on a thread of its
/// own, and [`LOOKS`] times a run at most.
pub(crate) fn say(when: String) {
    static SAID: AtomicU32 = AtomicU32::new(0);
    if !on() || SAID.load(Relaxed) >= LOOKS || SAID.fetch_add(1, Relaxed) >= LOOKS {
        return;
    }
    let Some((card, size)) = card() else { return };
    let _ = std::thread::Builder::new().name("larp card memory".to_owned()).spawn(move || {
        let held = by_program(read(windows_sys::core::w!("\\GPU Process Memory(*)\\Dedicated Usage")), &card, size);
        if held.is_empty() {
            tracing::info!("card memory by program, {when}: the system's counters say nothing");
        } else {
            tracing::info!("card memory by program, {when}: {}", line(held, std::process::id(), &names()));
        }
    });
}

/// What each process holds of `card`, which has `size` bytes, from the counter's instances
/// (`pid_1234_luid_0x..._0x..._phys_0`). A laptop has a second card, whose
/// memory is another.
fn by_program(all: Vec<(String, u64)>, card: &str, size: u64) -> HashMap<u32, u64> {
    let mut held = HashMap::new();
    for (name, bytes) in all {
        let name = name.to_ascii_lowercase();
        if let Some((pid, rest)) = name.strip_prefix("pid_").and_then(|n| n.split_once('_'))
            && rest.starts_with(card)
            && bytes <= size
            && let Ok(pid) = pid.parse::<u32>()
        {
            *held.entry(pid).or_insert(0) += bytes;
        }
    }
    held
}

/// The log's words for `held`, the most first; `own` is this process.
fn line(held: HashMap<u32, u64>, own: u32, names: &HashMap<u32, String>) -> String {
    let mut all: Vec<_> = held.into_iter().collect();
    all.sort_unstable_by_key(|&(pid, bytes)| (std::cmp::Reverse(bytes), pid));
    let mut said = Vec::new();
    let mut rest = (0, 0);
    for (pid, bytes) in all {
        if pid == own {
            said.push(format!("this game {} MB", bytes >> 20));
        } else if bytes >= NAMED {
            said.push(format!("{} {} MB", names.get(&pid).map_or("?", String::as_str), bytes >> 20));
        } else {
            rest = (rest.0 + 1, rest.1 + bytes);
        }
    }
    said.push(format!("{} smaller ones {} MB", rest.0, rest.1 >> 20));
    said.join(", ")
}

/// The instances of the system's counter `path` with their figures; none
/// where it cannot be read.
fn read(path: windows_sys::core::PCWSTR) -> Vec<(String, u64)> {
    let mut found = Vec::new();
    // SAFETY: a query of ours, closed once; the items and the names they
    // point to lie in `room`, whose size the call was told and which is
    // aligned for them.
    unsafe {
        let mut query = std::ptr::null_mut();
        if PdhOpenQueryW(std::ptr::null(), 0, &mut query) != 0 {
            return found;
        }
        let mut counter = std::ptr::null_mut();
        if PdhAddEnglishCounterW(query, path, 0, &mut counter) == 0 && PdhCollectQueryData(query) == 0 {
            let (mut size, mut count) = (0, 0);
            if PdhGetFormattedCounterArrayW(counter, PDH_FMT_LARGE, &mut size, &mut count, std::ptr::null_mut()) == PDH_MORE_DATA {
                let mut room = vec![0u64; (size as usize).div_ceil(8)];
                let items = room.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
                if PdhGetFormattedCounterArrayW(counter, PDH_FMT_LARGE, &mut size, &mut count, items) == 0 {
                    for item in std::slice::from_raw_parts(items, count as usize) {
                        // 0 and 1: a valid figure, and a new one.
                        if item.FmtValue.CStatus <= 1 {
                            let len = (0..).take_while(|&i| *item.szName.add(i) != 0).count();
                            let name = String::from_utf16_lossy(std::slice::from_raw_parts(item.szName, len));
                            found.push((name, item.FmtValue.Anonymous.largeValue.max(0) as u64));
                        }
                    }
                }
            }
        }
        PdhCloseQuery(query);
    }
    found
}

/// The programs' names by process.
fn names() -> HashMap<u32, String> {
    let mut names = HashMap::new();
    // SAFETY: a snapshot of ours, closed once; the entry says its size.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return names;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(snapshot, &mut entry) != 0;
        while more {
            let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
            names.insert(entry.th32ProcessID, String::from_utf16_lossy(&entry.szExeFile[..len]));
            more = Process32NextW(snapshot, &mut entry) != 0;
        }
        CloseHandle(snapshot);
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = 1 << 20;

    #[test]
    fn only_the_games_card_is_counted() {
        let card = card_name(0, 0xDB95);
        let all = |names: &[(&str, u64)]| names.iter().map(|&(n, b)| (n.to_owned(), b)).collect::<Vec<_>>();
        let held = by_program(
            all(&[
                ("pid_12_luid_0x00000000_0x0000DB95_phys_0", 300),
                ("pid_12_luid_0x00000000_0x0000db95_phys_1", 5),
                ("pid_12_luid_0x00000000_0x0000aaaa_phys_0", 7000),
                ("luid_0x00000000_0x0000db95_phys_0", 9),
                ("pid_13_luid_0x00000000_0x0000db95_phys_0", 1_354_726 * MB),
            ]),
            &card,
            8000,
        );
        assert_eq!(held, HashMap::from([(12, 305)]));
        let adapters = [("luid_0x00000000_0x0000DB95_phys_0", 40), ("luid_0x00000000_0x0000aaaa_phys_0", 90)];
        assert_eq!(whole(all(&adapters), &card), Some(40));
        assert_eq!(whole(all(&adapters[1..]), &card), None);
    }

    #[test]
    fn the_most_is_said_first_and_the_small_are_counted() {
        let held = HashMap::from([(1, 100 * MB), (2, 1500 * MB), (3, 10 * MB), (4, 5 * MB)]);
        let names = HashMap::from([(2, "a.exe".to_owned())]);
        assert_eq!(line(held, 1, &names), "a.exe 1500 MB, this game 100 MB, 2 smaller ones 15 MB");
    }
}
