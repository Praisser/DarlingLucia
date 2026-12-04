//! Diagnostics: the windows outside buffers, page by page, written out for
//! looking at them outside the run (`mi-pc/ventanas.py`).
//! `VICTORY_WINDOW_LOG=<folder>` turns it on.
//!
//! A window (`crate::shadow`, `loose`) is a host buffer in the PC's memory
//! shared with the card, all of it locked there, and the census of
//! `crate::inplace` says only how much of all windows the title has
//! committed (luisd's run 84: 995 MB of 2,756). What a window would have
//! to hold is another question: which of its pages the title has, which of
//! those anything ever asked for, and what the pages hold. Every
//! `VICTORY_WINDOW_LOG_S` seconds (30; 10 at least) the folder gets
//! `ventanas-<seconds>.txt`, a line of `#` and then for every window:
//!
//! ```text
//! W start=<hex> len=<hex> id=<n> kind=<plain|card|mapped|placed|paged|whole> idle=<tenths of a second>
//!   slot=<references on its buffer beside the copy's> held=<references on the copy beside the table's>
//!   written=<0|1> watched=<0 unknown, 1 yes, 2 no, 3 guarded> sized=<asks with a length>
//!   unsized=<asks without one> low=<hex> high=<hex>
//! C one character a 64 KiB page: how many of its sixteen 4 KiB pages the title has committed (0-9, a-g)
//! T one a page: what memory it is (. none, p private read-write, g private otherwise (guarded),
//!   v a view read-write, w a view otherwise, i an image, x of more than one kind)
//! K one a page: 1 if the page was ever copied from title memory
//! M one a page: 1 if the page has memory of the PC's (all of them do, but in a window that has
//!   memory page by page, `crate::sparse`: kind `paged`), - if not looked at
//! Z one a page: 1 if the copy's page is all zeros (or has no memory), 0 if not, - if not looked at
//! E one a page (with `VICTORY_WINDOW_LOG_EQUAL=1`): 1 if the copy's page is, byte for byte, what the
//!   title has there now, 0 if not, - if not compared
//! A one a page: 1 if it lies in an ask with a length
//! U one a page: 1 if an ask without a length began in it
//! S the distinct page spans of the asks with a length, first-last (windows of 256 pages at most)
//! ```
//!
//! `E` reads the title's memory, which brings in what Windows had written
//! to the page file: not for a run that measures memory.
//!
//! `VICTORY_WINDOW_LOG_GPU=<pages>`: with every census, that many pages of
//! the windows, picked at random, are read by the card itself through the
//! window's buffer (a copy to a buffer of the log's own, on a queue of its
//! own) and compared byte for byte with what the CPU's side holds for the
//! page, or with zeros for a page without memory. The file's last line and
//! the log say how many were the same; a page that differs is named. It is
//! what tells that a window with memory page by page (`crate::sparse`)
//! shows the card the tile its page was given, and zeros elsewhere.

use std::io::Write;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use crate::watch::PAGE;

/// What was asked of a window, by 64 KiB page of it.
pub(crate) struct Asks {
    pages: usize,
    /// Words of a row of `spans`.
    words: usize,
    /// The pages asks with a length ended in, a row of bits for each page
    /// such an ask began in; empty for a window of more than [`SPANNED`]
    /// pages.
    spans: Box<[AtomicU64]>,
    /// The pages that lie in an ask with a length.
    covered: Box<[AtomicU64]>,
    /// The pages an ask without a length began in.
    starts: Box<[AtomicU64]>,
    /// Asks with a length.
    sized: AtomicU64,
}

/// The most pages of a window whose asks' spans are kept apart (16 MiB).
const SPANNED: usize = 256;

fn bits(n: usize) -> Box<[AtomicU64]> {
    (0..n).map(|_| AtomicU64::new(0)).collect()
}

/// (Read first: the words are shared by all recording threads.)
fn set(words: &[AtomicU64], bit: usize) {
    if let Some(word) = words.get(bit / 64)
        && word.load(Relaxed) >> (bit % 64) & 1 == 0
    {
        word.fetch_or(1 << (bit % 64), Relaxed);
    }
}

fn get(words: &[AtomicU64], bit: usize) -> bool {
    words.get(bit / 64).is_some_and(|word| word.load(Relaxed) >> (bit % 64) & 1 != 0)
}

impl Asks {
    pub(crate) fn new(start: u64, len: u64) -> Asks {
        let pages = ((start + len).div_ceil(PAGE as u64) - start / PAGE as u64) as usize;
        let words = pages.div_ceil(64);
        Asks {
            pages,
            words,
            spans: bits(if pages <= SPANNED { pages * words } else { 0 }),
            covered: bits(words),
            starts: bits(words),
            sized: AtomicU64::new(0),
        }
    }

    /// An ask of `[address, end)` of the window that begins at `start`;
    /// `unsized_ask`: it gave no length.
    pub(crate) fn asked(&self, start: u64, address: u64, end: u64, unsized_ask: bool) {
        let base = start / PAGE as u64;
        let page = |at: u64| ((at / PAGE as u64).saturating_sub(base) as usize).min(self.pages.saturating_sub(1));
        let first = page(address);
        if unsized_ask {
            set(&self.starts, first);
            return;
        }
        self.sized.fetch_add(1, Relaxed);
        let last = page(end.max(address + 1) - 1);
        if !self.spans.is_empty() {
            set(&self.spans[first * self.words..(first + 1) * self.words], last);
        }
        for at in first..=last {
            set(&self.covered, at);
        }
    }
}

/// A window as the log writes it.
pub(crate) struct Window {
    pub(crate) start: u64,
    pub(crate) len: u64,
    pub(crate) id: u64,
    pub(crate) kind: &'static str,
    /// Tenths of a second since it was last asked for.
    pub(crate) idle: u64,
    pub(crate) slot: u32,
    pub(crate) held: usize,
    pub(crate) written: bool,
    pub(crate) watched: u8,
    pub(crate) unsized_asks: u64,
    pub(crate) low: u64,
    pub(crate) high: u64,
    /// A window with memory only page by page (`crate::sparse`): a page
    /// whose bytes cannot be had has none, and reads zeros on the card.
    pub(crate) paged: bool,
    /// By page: whether it was ever copied.
    pub(crate) copied: Vec<bool>,
}

fn folder() -> Option<&'static std::path::PathBuf> {
    static FOLDER: OnceLock<Option<std::path::PathBuf>> = OnceLock::new();
    FOLDER
        .get_or_init(|| {
            let folder = std::path::PathBuf::from(std::env::var_os("VICTORY_WINDOW_LOG").filter(|v| !v.is_empty())?);
            match std::fs::create_dir_all(&folder) {
                Ok(()) => {
                    tracing::info!(folder = %folder.display(), "window log: on");
                    Some(folder)
                }
                Err(error) => {
                    tracing::warn!(folder = %folder.display(), %error, "window log: no folder");
                    None
                }
            }
        })
        .as_ref()
}

/// Whether the log is on: asks are noted only then.
pub(crate) fn on() -> bool {
    folder().is_some()
}

/// What Windows last said of a stretch of memory: its end, state, kind and
/// protection. A question in one of the title's big blocks takes a
/// millisecond (the system walks its pages to the end of those that are
/// alike), and what it says holds for every page up to that end: asked for
/// each 64 KiB page, a census took three to four seconds, in which the
/// title's own calls about its memory waited (run 104: no frame at all
/// while a census was written).
#[derive(Default, Clone, Copy)]
struct Region {
    from: usize,
    to: usize,
    state: u32,
    kind: u32,
    protect: u32,
}

/// What the title has of the 64 KiB page at `at`: how many of its 4 KiB
/// pages are committed, and the kind of memory. `last`: what Windows said
/// the last time, for the pages after it in the same stretch.
fn page_state(at: usize, last: &mut Region) -> (u8, char) {
    use windows_sys::Win32::System::Memory as mem;
    let (mut addr, end, mut committed, mut kind) = (at, at + PAGE, 0usize, '.');
    while addr < end {
        if !(last.from <= addr && addr < last.to) {
            // SAFETY: plain data filled in by the query.
            let mut info: mem::MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
            // SAFETY: a valid out pointer of the right size.
            if unsafe { mem::VirtualQuery(addr as *const std::ffi::c_void, &mut info, size_of_val(&info)) } == 0 {
                break;
            }
            *last = Region {
                from: addr,
                to: (info.BaseAddress as usize).saturating_add(info.RegionSize).max(addr + 1),
                state: info.State,
                kind: info.Type,
                protect: info.Protect,
            };
        }
        let info = *last;
        let next = info.to.min(end);
        if info.state == mem::MEM_COMMIT {
            committed += next - addr;
            let rw = info.protect == mem::PAGE_READWRITE;
            let this = match info.kind {
                mem::MEM_PRIVATE if rw => 'p',
                mem::MEM_PRIVATE => 'g',
                mem::MEM_MAPPED if rw => 'v',
                mem::MEM_MAPPED => 'w',
                mem::MEM_IMAGE => 'i',
                _ => 'x',
            };
            kind = if kind == '.' || kind == this { this } else { 'x' };
        }
        addr = next;
    }
    (committed.div_ceil(4096) as u8, kind)
}

fn digit(n: u8) -> char {
    char::from_digit(u32::from(n), 17).unwrap_or('?')
}

/// Writes one census.
fn write(folder: &std::path::Path, equal: bool) -> std::io::Result<(usize, std::path::PathBuf)> {
    let windows = crate::shadow::windows_alive();
    let ms = crate::host::now_ms();
    let path = folder.join(format!("ventanas-{:04}.txt", ms / 1000));
    let mut out = std::io::BufWriter::with_capacity(1 << 20, std::fs::File::create(&path)?);
    let utc = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_micros());
    writeln!(
        out,
        "# VWINDOWS1 ms={ms} utc_us={utc} frame={} windows={} page={PAGE} equal={}",
        crate::frame::current(),
        windows.len(),
        u8::from(equal)
    )?;
    let mut title = vec![0u8; PAGE];
    for (n, shadow) in windows.iter().enumerate() {
        // (The title's threads ask Windows about their memory all the
        // time, and wait while this does: a breath for them.)
        if n % 8 == 7 {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        // What Windows said last holds within a window, not beyond: the
        // title may have changed its memory since.
        let mut region = Region::default();
        let w = shadow.for_log();
        let asks = shadow.asks();
        let pages = w.copied.len();
        writeln!(
            out,
            "W start={:#x} len={:#x} id={} kind={} idle={} slot={} held={} written={} watched={} sized={} unsized={} low={:#x} high={:#x}",
            w.start,
            w.len,
            w.id,
            w.kind,
            w.idle,
            w.slot,
            w.held,
            u8::from(w.written),
            w.watched,
            asks.map_or(0, |a| a.sized.load(Relaxed)),
            w.unsized_asks,
            w.low,
            w.high
        )?;
        let first = (w.start as usize / PAGE) * PAGE;
        let (mut c, mut t, mut k, mut m, mut z, mut e, mut a, mut u) =
            (String::new(), String::new(), String::new(), String::new(), String::new(), String::new(), String::new(), String::new());
        for page in 0..pages {
            let at = first + page * PAGE;
            let (committed, kind) = page_state(at, &mut region);
            c.push(digit(committed));
            t.push(kind);
            k.push(if w.copied[page] { '1' } else { '0' });
            // The page's bytes that lie in the window.
            let (from, to) = (at.max(w.start as usize), (at + PAGE).min((w.start + w.len) as usize));
            let compare = equal && committed > 0 && from < to;
            let title = &mut title[..to.saturating_sub(from)];
            let looked = shadow.with_page(page, |held| {
                let same = compare.then(|| {
                    crate::host::read_there(from as *const u8, title);
                    held.len() == title.len() && held == &*title
                });
                (held.iter().all(|&b| b == 0), same)
            });
            let (memory, zero, same) = match looked {
                Some((zero, same)) => ('1', if zero { '1' } else { '0' }, same),
                // A page without memory reads zeros.
                None if w.paged => {
                    let same = compare.then(|| {
                        crate::host::read_there(from as *const u8, title);
                        title.iter().all(|&b| b == 0)
                    });
                    ('0', '1', same)
                }
                None => ('-', '-', None),
            };
            m.push(memory);
            z.push(zero);
            e.push(match same {
                Some(true) => '1',
                Some(false) => '0',
                None => '-',
            });
            a.push(if asks.is_some_and(|x| get(&x.covered, page)) { '1' } else { '0' });
            u.push(if asks.is_some_and(|x| get(&x.starts, page)) { '1' } else { '0' });
        }
        writeln!(out, "C {c}\nT {t}\nK {k}\nM {m}\nZ {z}\nE {e}\nA {a}\nU {u}")?;
        if let Some(asks) = asks.filter(|x| !x.spans.is_empty()) {
            let mut line = String::from("S");
            for first in 0..asks.pages {
                let row = &asks.spans[first * asks.words..(first + 1) * asks.words];
                for last in (first..asks.pages).filter(|&last| get(row, last)) {
                    line.push_str(&format!(" {first}-{last}"));
                }
            }
            writeln!(out, "{line}")?;
        }
    }
    if let Some(pages) = gpu_pages().filter(|&pages| pages > 0) {
        let line = through_the_card(&windows, pages);
        writeln!(out, "# GPU {line}")?;
        tracing::info!("window log: read by the card through the windows: {line}");
    }
    out.flush()?;
    Ok((windows.len(), path))
}

/// `VICTORY_WINDOW_LOG_GPU`: how many pages the card reads with every census.
fn gpu_pages() -> Option<usize> {
    static PAGES: OnceLock<Option<usize>> = OnceLock::new();
    *PAGES.get_or_init(|| std::env::var("VICTORY_WINDOW_LOG_GPU").ok().and_then(|v| v.trim().parse().ok()))
}

/// Reads `pages` pages of `windows`, picked at random, with the card
/// through each window's buffer and compares them with the CPU's side;
/// what it found, in a line.
fn through_the_card(windows: &[std::sync::Arc<crate::shadow::Shadow>], pages: usize) -> String {
    use std::fmt::Write as _;
    let Some(host) = crate::host::host() else {
        return "no host".to_owned();
    };
    let mut rig = match crate::inplace::Rig::new(&host.device) {
        Ok(rig) => rig,
        Err(e) => return format!("no queue of its own: {e}"),
    };
    // Windows whose bytes can be looked at and that shaders do not write
    // (those change under the read).
    let looked: Vec<(&std::sync::Arc<crate::shadow::Shadow>, Window)> = windows
        .iter()
        .map(|shadow| (shadow, shadow.for_log()))
        .filter(|(_, w)| matches!(w.kind, "plain" | "paged") && !w.written && w.start as usize % PAGE == 0)
        .collect();
    let all: usize = looked.iter().map(|(_, w)| w.copied.len()).sum();
    if all == 0 {
        return "no windows to read".to_owned();
    }
    let mut seed = crate::host::now_ms() | 1;
    let mut random = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let (mut same, mut zeros, mut changing, mut failed, mut wrong) = (0usize, 0usize, 0usize, 0usize, 0usize);
    let mut different: Vec<String> = Vec::new();
    let held = |shadow: &crate::shadow::Shadow, page: usize| shadow.with_page(page, <[u8]>::to_vec);
    for _ in 0..pages {
        // A page of all the windows' pages, each as likely as another.
        let mut pick = random() as usize % all;
        let Some((shadow, w)) = looked.iter().find(|(_, w)| {
            let here = pick < w.copied.len();
            if !here {
                pick -= w.copied.len();
            }
            here
        }) else {
            continue;
        };
        let page = pick;
        let mut verdict = None;
        // (Twice if the CPU's side changed under the read: a refresh.)
        for _ in 0..2 {
            let before = held(shadow, page);
            let Ok(card) = rig.fetch(&shadow.buffer, (page * PAGE) as u64, PAGE.min(w.len as usize - page * PAGE)) else {
                failed += 1;
                verdict = Some(());
                break;
            };
            let after = held(shadow, page);
            let is = |cpu: &Option<Vec<u8>>| match cpu {
                Some(cpu) => cpu.len() >= card.len() && cpu[..card.len()] == card[..],
                // A page without memory reads zeros.
                None => w.paged && card.iter().all(|&b| b == 0),
            };
            if is(&before) || is(&after) {
                if before.is_none() && after.is_none() {
                    zeros += 1;
                } else {
                    same += 1;
                }
                verdict = Some(());
                break;
            }
            if before == after {
                // Not a refresh: the card reads something else.
                let cpu = before.unwrap_or_else(|| vec![0; card.len()]);
                let first = card.iter().zip(&cpu).position(|(a, b)| a != b).unwrap_or(0);
                let bytes = card.iter().zip(&cpu).filter(|(a, b)| a != b).count();
                if different.len() < 8 {
                    let mut text = String::new();
                    let _ = write!(
                        text,
                        "window {:#x}+{:#x} ({}) page {page}: {bytes} bytes differ, the first at {first:#x}: the card reads {:02x?}, the CPU's side holds {:02x?}",
                        w.start,
                        w.len,
                        w.kind,
                        &card[first..(first + 8).min(card.len())],
                        &cpu[first..(first + 8).min(cpu.len())]
                    );
                    different.push(text);
                }
                wrong += 1;
                verdict = Some(());
                break;
            }
        }
        if verdict.is_none() {
            changing += 1;
        }
    }
    let mut line = format!(
        "pages={pages} same={same} zeros_without_memory={zeros} changing={changing} failed={failed} DIFFERENT={wrong}"
    );
    for text in different {
        let _ = write!(line, "; {text}");
    }
    line
}

/// Called once a second by the thread that submits (`host::sweep`): a
/// census when one is due, on a thread of its own (it asks Windows about
/// every page and reads every copy).
pub(crate) fn tick() {
    let Some(folder) = folder() else {
        return;
    };
    static EVERY: OnceLock<u64> = OnceLock::new();
    static NEXT: AtomicU64 = AtomicU64::new(0);
    static BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let every = *EVERY.get_or_init(|| {
        std::env::var("VICTORY_WINDOW_LOG_S").ok().and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(30).max(10) * 1000
    });
    let now = crate::host::now_ms();
    let next = NEXT.load(Relaxed);
    if next == 0 {
        NEXT.store(now + every, Relaxed);
        return;
    }
    if now < next || BUSY.swap(true, Relaxed) {
        return;
    }
    NEXT.store(next + every * ((now - next) / every + 1), Relaxed);
    static EQUAL: OnceLock<bool> = OnceLock::new();
    let equal = *EQUAL.get_or_init(|| std::env::var_os("VICTORY_WINDOW_LOG_EQUAL").is_some_and(|v| v == "1"));
    let spawned = std::thread::Builder::new().name("victory-window-log".into()).spawn(move || {
        let started = std::time::Instant::now();
        match write(folder, equal) {
            Ok((windows, path)) => tracing::info!(
                "window log: {windows} windows written to {} in {} ms",
                path.display(),
                started.elapsed().as_millis()
            ),
            Err(error) => tracing::warn!(%error, "window log: not written"),
        }
        BUSY.store(false, Relaxed);
    });
    if spawned.is_err() {
        BUSY.store(false, Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Asks are noted by the pages they hold of their window, whatever
    /// 64 KiB line the window begins on.
    #[test]
    fn asks_are_noted_by_page() {
        let start = 0xd_1200_0000u64;
        let asks = Asks::new(start, 4 << 20);
        assert_eq!((asks.pages, asks.words), (64, 1));
        let k = PAGE as u64;
        // Inside one page; across three; the window's last byte.
        asks.asked(start, start + 100, start + 200, false);
        asks.asked(start, start + 2 * k + 5, start + 4 * k + 1, false);
        asks.asked(start, start + 64 * k - 1, start + 64 * k, false);
        // Without a length: only where it begins.
        asks.asked(start, start + 9 * k + 7, start + 9 * k + 8, true);
        let covered: Vec<usize> = (0..64).filter(|&p| get(&asks.covered, p)).collect();
        assert_eq!(covered, [0, 2, 3, 4, 63]);
        let starts: Vec<usize> = (0..64).filter(|&p| get(&asks.starts, p)).collect();
        assert_eq!(starts, [9]);
        assert!(get(&asks.spans[0..1], 0) && get(&asks.spans[2..3], 4) && get(&asks.spans[63..64], 63));
        assert!(!get(&asks.spans[2..3], 3));
        assert_eq!(asks.sized.load(Relaxed), 3);
        // A window that begins off a 64 KiB line has the page it begins in.
        let odd = Asks::new(start + 0x1234, 3 * k);
        assert_eq!(odd.pages, 4);
        odd.asked(start + 0x1234, start + k, start + k + 1, false);
        assert!(get(&odd.covered, 1) && !get(&odd.covered, 0));
        // A long one keeps no spans, only the pages.
        let long = Asks::new(start, 32 << 20);
        assert!(long.spans.is_empty());
        long.asked(start, start + 300 * k, start + 302 * k, false);
        assert!(get(&long.covered, 300) && get(&long.covered, 301) && !get(&long.covered, 302));
    }

    /// What the title has of a page is counted in its 4 KiB pages.
    #[test]
    fn a_pages_state_counts_its_committed_parts() {
        use windows_sys::Win32::System::Memory as mem;
        // SAFETY: an allocation of the test's own.
        unsafe {
            let base = mem::VirtualAlloc(std::ptr::null(), 4 * PAGE, mem::MEM_RESERVE, mem::PAGE_NOACCESS) as usize;
            assert!(base != 0);
            let page_state = |at: usize| super::page_state(at, &mut Region::default());
            assert_eq!(page_state(base), (0, '.'));
            mem::VirtualAlloc((base + PAGE) as _, PAGE, mem::MEM_COMMIT, mem::PAGE_READWRITE);
            mem::VirtualAlloc((base + 2 * PAGE + 4096) as _, 3 * 4096, mem::MEM_COMMIT, mem::PAGE_READWRITE);
            assert_eq!(page_state(base + PAGE), (16, 'p'));
            assert_eq!(page_state(base + 2 * PAGE), (3, 'p'));
            // One page after the other, with what Windows said last: the same.
            let mut region = Region::default();
            let all: Vec<(u8, char)> = (0..4).map(|page| super::page_state(base + page * PAGE, &mut region)).collect();
            assert_eq!(all, [(0, '.'), (16, 'p'), (3, 'p'), (0, '.')]);
            let mut old = 0;
            mem::VirtualProtect((base + PAGE) as _, 4096, mem::PAGE_READONLY, &mut old);
            assert_eq!(page_state(base + PAGE), (16, 'x'));
            mem::VirtualProtect((base + PAGE) as _, PAGE, mem::PAGE_READONLY, &mut old);
            assert_eq!(page_state(base + PAGE), (16, 'g'));
            mem::VirtualFree(base as _, 0, mem::MEM_RELEASE);
        }
        assert_eq!(digit(0), '0');
        assert_eq!(digit(16), 'g');
    }
}
