//! Idle-priority zero-page working-set trimmer for private title heaps.
//!
//! Console-sized title heaps often keep gigabytes of all-zero pages resident in
//! physical RAM. When free physical RAM drops below [`WANT`] (`6 GiB`), an
//! idle-priority thread scans large committed private read-write heap regions
//! in `64 KiB` blocks and calls `VirtualUnlock` on blocks whose resident pages
//! are strictly all zero until free RAM reaches [`ENOUGH`] (`8 GiB`).
//!
//! Nothing is discarded: pages retain their bytes (moving into Windows memory
//! compression with negligible footprint) and fault back transparently if
//! touched. Any block that faults back [`BACK_MOST`] times is marked hot and
//! skipped thereafter.
//!
//! Controlled by `LARP_TRIM_EMPTY_PAGES=auto|1|0` (default `auto`: active on
//! native Windows under `< 6 GiB` free RAM; `1` forces on; `0` disables).

use std::collections::HashMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::thread::Thread;
use std::time::Duration;

const KERNEL_PAGE: usize = 4096;
const BLOCK: usize = 64 << 10;
const BLOCK_PAGES: usize = BLOCK / KERNEL_PAGE;
const STEP: usize = 1 << 20;
/// Minimum contiguous committed private RW region size scanned (`4 MiB`).
const MIN_REGION: usize = 4 << 20;
/// Free RAM threshold under which trimming activates, and hysteresis exit.
const WANT: u64 = 6 << 30;
const ENOUGH: u64 = 8 << 30;
const REST: Duration = Duration::from_secs(60);
const REST_MOST: Duration = Duration::from_secs(600);
const LITTLE: u64 = 32 << 20;
const BACK_MOST: u8 = 2;

static WANTED: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Auto,
    On,
    Off,
}

fn parse_mode(raw: Option<&str>) -> Mode {
    match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("0" | "off" | "false" | "no") => Mode::Off,
        Some("1" | "on" | "true" | "yes") => Mode::On,
        _ => Mode::Auto,
    }
}

fn wanted(previous: bool, headroom: Option<(u64, u64)>) -> bool {
    headroom.map_or(previous, |(_, physical)| {
        physical < if previous { ENOUGH } else { WANT }
    })
}

/// Called once per second from `cardmem::ram` with `(commit_free, phys_free)`.
pub(crate) fn second(headroom: Option<(u64, u64)>) {
    static THREAD: OnceLock<Option<Thread>> = OnceLock::new();
    let mode = parse_mode(std::env::var("LARP_TRIM_EMPTY_PAGES").ok().as_deref());
    if mode == Mode::Off {
        WANTED.store(false, Relaxed);
        return;
    }
    let before = WANTED.load(Relaxed);
    let now = match mode {
        Mode::On => true,
        Mode::Auto => wanted(before, headroom),
        Mode::Off => false,
    };
    WANTED.store(now, Relaxed);
    if !now || before {
        return;
    }
    let thread = THREAD.get_or_init(|| {
        if mode == Mode::Auto && crate::host::on_wine() {
            return None;
        }
        tracing::info!(
            mode = ?mode,
            "empty pages: zero-only title heap working-set trimmer active (LARP_TRIM_EMPTY_PAGES)"
        );
        std::thread::Builder::new()
            .name("larp-empty-pages".into())
            .spawn(run)
            .ok()
            .map(|handle| handle.thread().clone())
    });
    if let Some(thread) = thread {
        thread.unpark();
    }
}

fn run() {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_IDLE,
    };
    // SAFETY: adjusts only this background worker thread's priority.
    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_IDLE) };
    let mut walk = Walk::default();
    let mut rest = REST;
    loop {
        if !WANTED.load(Relaxed) {
            std::thread::park();
            continue;
        }
        if crate::pipeline::making_now() > 0 {
            std::thread::sleep(Duration::from_secs(1));
            continue;
        }
        let mut bytes = 0u64;
        for (base, len) in private_rw_regions() {
            bytes = bytes.saturating_add(walk.heap(base, len, || {
                std::thread::sleep(Duration::from_millis(1));
                WANTED.load(Relaxed) && crate::pipeline::making_now() == 0
            }));
        }
        super::ram::gave(super::ram::Source::EmptyPages, bytes);
        rest = if bytes < LITTLE {
            (rest * 2).min(REST_MOST)
        } else {
            REST
        };
        std::thread::park_timeout(rest);
    }
}

/// Enumerates large committed `MEM_PRIVATE` `PAGE_READWRITE` regions in the
/// current process address space.
fn private_rw_regions() -> Vec<(usize, usize)> {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_PRIVATE, MEMORY_BASIC_INFORMATION, PAGE_READWRITE, VirtualQuery,
    };
    let mut out = Vec::new();
    let mut at = 0usize;
    loop {
        // SAFETY: zeroed output structure populated by `VirtualQuery`.
        let mut m: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: queries virtual memory state at `at`.
        if unsafe { VirtualQuery(at as *const _, &mut m, size_of_val(&m)) } == 0 {
            break;
        }
        let base = m.BaseAddress as usize;
        if m.State == MEM_COMMIT
            && m.Type == MEM_PRIVATE
            && m.Protect == PAGE_READWRITE
            && m.RegionSize >= MIN_REGION
        {
            out.push((base, m.RegionSize));
        }
        match base.checked_add(m.RegionSize) {
            Some(next) if next > at => at = next,
            _ => break,
        }
    }
    out
}

struct Walk {
    /// Blocks trimmed previously, keyed by address -> times found resident again.
    out: HashMap<usize, u8>,
    asked: Vec<[usize; 2]>,
    bytes: Vec<u128>,
}

impl Default for Walk {
    fn default() -> Self {
        Self {
            out: HashMap::new(),
            asked: Vec::with_capacity(STEP / KERNEL_PAGE),
            bytes: vec![0; BLOCK / size_of::<u128>()],
        }
    }
}

impl Walk {
    /// Trims all-zero `64 KiB` blocks inside `[base, base + len)` and returns
    /// bytes removed from the working set.
    fn heap(&mut self, base: usize, len: usize, go_on: impl Fn() -> bool) -> u64 {
        let end = (base.saturating_add(len)) & !(BLOCK - 1);
        let mut at = base.next_multiple_of(BLOCK);
        let mut given = 0u64;
        while at < end && go_on() {
            let to = at.saturating_add(STEP).min(end);
            given = given.saturating_add(self.step(at, to));
            at = to;
        }
        given
    }

    fn step(&mut self, from: usize, to: usize) -> u64 {
        if !in_ram(from, to, &mut self.asked) {
            return 0;
        }
        let (mut given, mut start) = (0u64, None);
        for at in (from..to).step_by(BLOCK) {
            let first = (at - from) / KERNEL_PAGE;
            let present = self.empty(at, first);
            if present == 0 {
                if let Some(s) = start.take() {
                    take_out(s, at);
                }
                continue;
            }
            given = given.saturating_add((present * KERNEL_PAGE) as u64);
            start.get_or_insert(at);
        }
        if let Some(s) = start {
            take_out(s, to);
        }
        given
    }

    fn empty(&mut self, at: usize, first: usize) -> usize {
        const VALID: usize = 1;
        const LOCKED_OR_LARGE: usize = 3 << 22;
        let pages: [usize; BLOCK_PAGES] = std::array::from_fn(|i| self.asked[first + i][1]);
        let present = pages.iter().filter(|&&p| p & VALID != 0).count();
        if present == 0 || pages.iter().any(|&p| p & VALID != 0 && p & LOCKED_OR_LARGE != 0) {
            return 0;
        }
        if self.out.get(&at).is_some_and(|&back| back >= BACK_MOST) {
            return 0;
        }
        let mut i = 0;
        while i < BLOCK_PAGES {
            let run = pages[i..].iter().take_while(|&&p| p & VALID != 0).count();
            let n = if i == 0 { run.min(1) } else { run };
            if n != 0 && !zeros(at + i * KERNEL_PAGE, n * KERNEL_PAGE, &mut self.bytes) {
                return 0;
            }
            i += n.max(1);
        }
        self.out.entry(at).and_modify(|back| *back += 1).or_insert(0);
        present
    }
}

fn in_ram(from: usize, to: usize, asked: &mut Vec<[usize; 2]>) -> bool {
    use windows_sys::Win32::System::ProcessStatus::K32QueryWorkingSetEx;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    asked.clear();
    asked.extend((from..to).step_by(KERNEL_PAGE).map(|at| [at, 0]));
    // SAFETY: queries working-set attributes for our own process without faulting pages in.
    unsafe {
        K32QueryWorkingSetEx(
            GetCurrentProcess(),
            asked.as_mut_ptr().cast(),
            size_of_val(&asked[..]) as u32,
        ) != 0
    }
}

fn zeros(at: usize, len: usize, bytes: &mut [u128]) -> bool {
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let slice = &mut bytes[..len / size_of::<u128>()];
    let mut got = 0usize;
    // SAFETY: kernel-checked read of our own process into `slice`.
    let read = unsafe {
        ReadProcessMemory(
            GetCurrentProcess(),
            at as *const _,
            slice.as_mut_ptr().cast(),
            len,
            &mut got,
        )
    };
    read != 0 && got == len && slice.iter().all(|&b| b == 0)
}

fn take_out(from: usize, to: usize) {
    use windows_sys::Win32::System::Memory::VirtualUnlock;
    // SAFETY: `VirtualUnlock` on unlocked private memory removes pages from the
    // working set without altering bytes or protection.
    unsafe { VirtualUnlock(from as *const _, to - from) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_DECOMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc,
        VirtualFree,
    };

    const MEM_WRITE_WATCH: u32 = 0x20_0000;

    struct TestHeap(usize, usize);

    impl TestHeap {
        fn new(blocks: usize) -> Self {
            let len = blocks * BLOCK;
            // SAFETY: fresh private allocation owned by this test.
            let at = unsafe {
                VirtualAlloc(
                    std::ptr::null(),
                    len,
                    MEM_RESERVE | MEM_COMMIT | MEM_WRITE_WATCH,
                    PAGE_READWRITE,
                )
            };
            assert!(!at.is_null());
            // SAFETY: committed above; touches all pages into RAM.
            unsafe { std::ptr::write_bytes(at.cast::<u8>(), 0, len) };
            Self(at as usize, len)
        }

        fn write(&self, at: usize, byte: u8) {
            // SAFETY: inside committed allocation.
            unsafe { ((self.0 + at) as *mut u8).write_volatile(byte) };
        }

        fn read(&self, at: usize) -> u8 {
            // SAFETY: inside committed allocation.
            unsafe { ((self.0 + at) as *const u8).read_volatile() }
        }

        fn present(&self, block: usize) -> usize {
            let mut asked = Vec::new();
            let at = self.0 + block * BLOCK;
            assert!(in_ram(at, at + BLOCK, &mut asked));
            asked.iter().filter(|a| a[1] & 1 != 0).count()
        }
    }

    impl Drop for TestHeap {
        fn drop(&mut self) {
            // SAFETY: releases allocation created in `new`.
            unsafe { VirtualFree(self.0 as *mut _, 0, MEM_RELEASE) };
        }
    }

    #[test]
    fn only_zero_blocks_leave_working_set_and_data_is_preserved() {
        let heap = TestHeap::new(20);
        for at in [2 * BLOCK, 10 * BLOCK + 5 * KERNEL_PAGE, 20 * BLOCK - 1] {
            heap.write(at, 0x5a);
        }
        // SAFETY: decommits one block to test mixed committed/decommitted walk.
        unsafe { VirtualFree((heap.0 + 6 * BLOCK) as *mut _, BLOCK, MEM_DECOMMIT) };
        let given = Walk::default().heap(heap.0, heap.1, || true);
        assert_eq!(given, 16 * BLOCK as u64);
        for block in 0..20 {
            let kept = [2, 10, 19].contains(&block);
            assert_eq!(
                heap.present(block),
                if kept { BLOCK_PAGES } else { 0 },
                "block {block}"
            );
        }
        for at in [2 * BLOCK, 10 * BLOCK + 5 * KERNEL_PAGE, 20 * BLOCK - 1] {
            assert_eq!(heap.read(at), 0x5a);
        }
        assert_eq!(heap.read(0), 0);
    }

    #[test]
    fn hot_block_bails_out_after_two_faults() {
        let heap = TestHeap::new(2);
        let mut walk = Walk::default();
        for _ in 0..=BACK_MOST {
            heap.write(BLOCK, 0);
            assert!(walk.heap(heap.0, heap.1, || true) > 0);
        }
        heap.write(BLOCK, 0);
        assert_eq!(walk.heap(heap.0, heap.1, || true), 0);
        assert_eq!(heap.present(1), 1);
    }

    #[test]
    fn hysteresis_starts_under_6gib_and_stops_at_8gib() {
        let ram = |n: u64| Some((0, n));
        assert!(!wanted(false, ram(WANT)));
        assert!(wanted(false, ram(WANT - 1)));
        assert!(wanted(true, ram(ENOUGH - 1)));
        assert!(!wanted(true, ram(ENOUGH)));
        assert_eq!(parse_mode(None), Mode::Auto);
        assert_eq!(parse_mode(Some("auto")), Mode::Auto);
        assert_eq!(parse_mode(Some("1")), Mode::On);
        assert_eq!(parse_mode(Some("0")), Mode::Off);
    }
}
