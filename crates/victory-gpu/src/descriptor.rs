//! Descriptor heaps: zeroed memory, with handles that are plain addresses
//! (CPU and GPU alike, as on the console).
//!
//! Descriptor sizes: views 32 bytes and samplers 16, the size of RDNA 2's
//! image and sampler descriptors, so a title that copies descriptors itself
//! moves whole ones. Render target and depth views are ours alone; 128 bytes
//! leaves room for whatever stride a title assumes.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use crate::object::{self, DESCRIPTOR_HEAP, E_INVALIDARG, HRESULT, Iid, Object, Table, This, guid};
use crate::resource::{Memory, PAGEABLE_IIDS};

#[cfg(windows)]
pub(crate) mod host;
#[cfg(all(windows, feature = "diagnostics"))]
mod shapelog;
mod shapes;

const HEAP_IIDS: [Iid; 4] = [
    guid(
        0x8efb471d,
        0x616c,
        0x4f49,
        [0x90, 0xf7, 0x12, 0x7b, 0xb7, 0x63, 0xfa, 0x51],
    ),
    PAGEABLE_IIDS[0],
    PAGEABLE_IIDS[1],
    PAGEABLE_IIDS[2],
];

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(crate) struct HeapDesc {
    kind: u32,
    count: u32,
    flags: u32,
    nodes: u32,
}

/// Newer titles (the title) pass the description followed by
/// memory of their own for the descriptors: an address and its size in
/// bytes, or a null address to have the heap allocate (inferred from the
/// title's call sites; older titles pass the plain description).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct Placement {
    address: u64,
    size: u64,
}

#[repr(C)]
pub(crate) struct Heap {
    object: Object,
    desc: HeapDesc,
    /// The first descriptor: in `memory`, or in the title's own memory.
    pub(crate) start: u64,
    memory: Option<Memory>,
    /// Shader-visible view and sampler heaps get a host heap with the same
    /// descriptor order when a draw first uses them (decision 0007, step
    /// 3); slots written before wait in `pending`.
    #[cfg(windows)]
    host: std::sync::OnceLock<Option<host::HostHeap>>,
    #[cfg(windows)]
    pending: std::sync::Mutex<Vec<u32>>,
    /// Changed pages of a placed shader-visible heap. Some titles copy
    /// descriptor records into it as bytes, without a descriptor API call.
    #[cfg(windows)]
    written: Option<crate::watch::Tracked>,
}

pub(crate) fn heap<'a>(this: This) -> &'a Heap {
    // SAFETY: called from descriptor heap methods only.
    unsafe { &*this.cast::<Heap>() }
}

impl Heap {
    /// Whether this is a sampler heap.
    pub(crate) fn samplers(&self) -> bool {
        self.desc.kind == SAMPLERS
    }

    /// The host heap, made on first use from what the title wrote so far.
    /// Made late because a host view heap the size of the title's
    /// costs over 100 MB of commit, which its boot needs for its page pool.
    #[cfg(windows)]
    pub(crate) fn host(&self) -> Option<&host::HostHeap> {
        if let Some(h) = self.host.get() {
            return h.as_ref();
        }
        if self.desc.flags & SHADER_VISIBLE == 0 || !matches!(self.desc.kind, VIEWS_KIND | SAMPLERS)
        {
            return None;
        }
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        // A recorder can take the fast path as soon as the OnceLock is
        // initialized. Publish only after replaying the queued writes.
        self.host
            .get_or_init(|| {
                let step = u64::from(increment(self.desc.kind)?);
                let h = host::HostHeap::new(self.samplers(), self.desc.count)?;
                for i in pending.drain(..) {
                    h.mirror(i, self.start + u64::from(i) * step, false);
                }
                Some(h)
            })
            .as_ref()
    }

    /// The handle of descriptor `index` of this heap.
    #[cfg(windows)]
    pub(crate) fn handle(&self, index: u32) -> Option<u64> {
        let step = u64::from(increment(self.desc.kind)?);
        (index < self.desc.count).then(|| self.start + u64::from(index) * step)
    }

    /// The descriptor index of `handle` in this heap, if it lies in it.
    pub(crate) fn index(&self, handle: u64) -> Option<u32> {
        let step = u64::from(increment(self.desc.kind)?);
        let at = handle.checked_sub(self.start)?;
        let index = at / step;
        (index < u64::from(self.desc.count)).then_some(index as u32)
    }
}

const VIEWS_KIND: u32 = 0;
const SAMPLERS: u32 = 1;
const SHADER_VISIBLE: u32 = 1;

/// Shader-visible heaps by address range, for mirroring descriptor writes:
/// start, end, heap.
#[cfg(windows)]
///
/// Held shared while a heap found here is used (by every thread that writes
/// descriptors, and by [`sync_heaps`]), alone only where heaps come and go.
static SHADER_HEAPS: std::sync::RwLock<Vec<(u64, u64, usize)>> = std::sync::RwLock::new(Vec::new());

/// The lowest start and the highest end of the shader-visible heaps
/// ([`SHADER_HEAPS`]), kept as the heaps come and go. A slot outside them is
/// in no such heap, and that is known without the heaps' lock. Most slots
/// the title writes views into are: it makes a draw's views in slots of its
/// own and copies them into the heap the card sees. The lock was taken for
/// every view made, 13,000 to 17,000 a frame from six threads (run 91).
#[cfg(windows)]
static VISIBLE: [std::sync::atomic::AtomicU64; 2] =
    [std::sync::atomic::AtomicU64::new(u64::MAX), std::sync::atomic::AtomicU64::new(0)];

/// [`VISIBLE`] of `heaps` (the shader-visible heaps, held alone).
#[cfg(windows)]
fn visible_is(heaps: &[(u64, u64, usize)]) {
    use std::sync::atomic::Ordering::SeqCst;
    VISIBLE[0].store(heaps.iter().map(|h| h.0).min().unwrap_or(u64::MAX), SeqCst);
    VISIBLE[1].store(heaps.iter().map(|h| h.1).max().unwrap_or(0), SeqCst);
}

/// Makes the host descriptor for what the title wrote at `handle`, if it
/// is in a shader-visible heap.
#[cfg(windows)]
fn mirror(handle: u64) {
    mirror_run(handle, 1, 0);
}

/// [`mirror`] for the `count` slots from `handle` on, `step` bytes apart.
/// Keeps `SHADER_HEAPS` locked for the duration so `Heap::drop` cannot free
/// a heap concurrently: once for the run, and not at all for a run outside
/// every heap ([`VISIBLE`]). `VICTORY_VIEW_FAST=0`: slot by slot, as before.
#[cfg(windows)]
fn mirror_run(handle: u64, count: u64, step: u64) {
    use std::sync::atomic::Ordering::SeqCst;
    if count == 0 {
        return;
    }
    if !view_fast() {
        for n in 0..count {
            mirror_as_before(handle + n * step);
        }
        return;
    }
    let last = handle + (count - 1) * step;
    if last < VISIBLE[0].load(SeqCst) || handle >= VISIBLE[1].load(SeqCst) {
        return;
    }
    let heaps = SHADER_HEAPS.read().unwrap_or_else(|e| e.into_inner());
    let mut found: Option<(u64, u64, &Heap)> = None;
    for n in 0..count {
        let handle = handle + n * step;
        if !found.is_some_and(|(start, end, _)| (start..end).contains(&handle)) {
            // SAFETY: registered heaps stay alive until `Heap::drop`, which
            // takes the `SHADER_HEAPS` lock we hold here.
            found = heaps
                .iter()
                .find(|&&(start, end, _)| (start..end).contains(&handle))
                .map(|&(start, end, at)| (start, end, unsafe { &*(at as *const Heap) }));
        }
        let Some((_, _, heap)) = found else {
            continue;
        };
        let Some(index) = heap.index(handle) else {
            continue;
        };
        // The host heap, once it is there, has taken the slots that waited
        // for it (`Heap::host` makes it under the lock of `pending`): only
        // a slot written before that waits, under that lock.
        let host = match heap.host.get() {
            Some(host) => host,
            None => {
                let mut pending = heap.pending.lock().unwrap_or_else(|e| e.into_inner());
                match heap.host.get() {
                    Some(host) => host,
                    None => {
                        pending.push(index);
                        continue;
                    }
                }
            }
        };
        if let Some(host) = host {
            host.mirror(index, handle, false);
        }
    }
}

/// [`mirror`] as it was: the heaps' lock and the lock of the slots that wait
/// for the host heap, for every slot.
#[cfg(windows)]
fn mirror_as_before(handle: u64) {
    let heaps = SHADER_HEAPS.read().unwrap_or_else(|e| e.into_inner());
    let Some(&(_, _, at)) = heaps
        .iter()
        .find(|&&(start, end, _)| (start..end).contains(&handle))
    else {
        return;
    };
    // SAFETY: registered heaps stay alive until `Heap::drop`, which takes
    // the `SHADER_HEAPS` lock we hold here.
    let heap = unsafe { &*(at as *const Heap) };
    let Some(index) = heap.index(handle) else {
        return;
    };
    let mut pending = heap.pending.lock().unwrap_or_else(|e| e.into_inner());
    match heap.host.get() {
        None => pending.push(index),
        Some(host) => {
            drop(pending);
            if let Some(host) = host {
                host.mirror(index, handle, false);
            }
        }
    }
}

/// Whether [`sync_heaps`] is done (`VICTORY_HEAP_SYNC=0`: not).
#[cfg(windows)]
fn sync_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_HEAP_SYNC").is_none_or(|v| v != "0"))
}

/// Whether a submission's [`sync_heaps`] is done by a thread of its own
/// beside the rest of the preparing (`VICTORY_HEAP_SYNC_ASIDE=0`: in front of
/// it, as before).
///
/// It took 13 ms a frame of the submitting thread (session play-1125-0203:
/// 230 changed heap pages and 470,000 slots in 30 submissions). What it makes
/// are the host heap's descriptors, which the card reads: it has to be done
/// before the lists go to the queue, and nothing of the preparing looks at
/// them (what a draw reads through a table it made itself, when recorded).
#[cfg(windows)]
fn sync_aside() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| sync_on() && std::env::var_os("VICTORY_HEAP_SYNC_ASIDE").is_none_or(|v| v != "0"))
}

/// How long that thread waits for a submission before it makes a round of its
/// own (`VICTORY_HEAP_SYNC_EARLY=<ms>`, 4 if not given; `0`: none). The title
/// copies its records while it records, and the first submission of a frame
/// found all of them: 8 ms waited for (run cpu-2). A round made meanwhile
/// leaves it those written since.
#[cfg(windows)]
fn sync_early() -> Option<std::time::Duration> {
    static EVERY: std::sync::OnceLock<Option<std::time::Duration>> = std::sync::OnceLock::new();
    *EVERY.get_or_init(|| {
        let ms = std::env::var("VICTORY_HEAP_SYNC_EARLY").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(4u64);
        (ms > 0).then(|| std::time::Duration::from_millis(ms))
    })
}

/// The thread's work: rounds asked for, rounds done.
#[cfg(windows)]
static SYNC_ROUNDS: (std::sync::Mutex<(u64, u64)>, std::sync::Condvar) = (std::sync::Mutex::new((0, 0)), std::sync::Condvar::new());

/// Every round of that thread, early ones too: how many have begun, and the
/// number of the last that is done (they are made one after another).
#[cfg(windows)]
static ROUNDS_BEGUN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
#[cfg(windows)]
static ROUNDS_DONE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// When a submission last found its round made already ([`crate::host::now_ms`]):
/// the early rounds go on while such submissions come.
#[cfg(windows)]
static AHEAD_AT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Since the last line of the log: submissions that found a round made after
/// their lists were translated and submitted, and those that asked for one.
#[cfg(windows)]
static AHEAD: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// How many rounds of the heaps' records have begun: what a list notes when
/// it is submitted and when it is translated ([`begin_sync_heaps_after`]).
#[cfg(windows)]
pub(crate) fn rounds_begun() -> u64 {
    ROUNDS_BEGUN.load(std::sync::atomic::Ordering::SeqCst)
}

/// [`begin_sync_heaps`] for a submission whose lists were all submitted by the
/// title and translated when `begun` rounds had begun (0: not known).
///
/// The title has written the records its lists index when it submits them,
/// and the draws' own tables are marked when the lists are translated; the
/// submitting thread comes to the submission a dozen submissions later
/// (15 to 30 ms). A round that began after both has seen all of it, so if
/// one is done the submission neither asks for a round of its own nor waits
/// for it: 2.6 to 3.6 ms a frame of the submitting thread standing on the
/// boat, about 6 driving. `VICTORY_HEAP_SYNC_AHEAD=0`: a round for every
/// submission, as before.
#[cfg(windows)]
pub(crate) fn begin_sync_heaps_after(begun: u64) -> SyncedHeaps {
    use std::sync::atomic::Ordering::{Relaxed, SeqCst};
    if begun != 0 && sync_aside() && crate::toggled!("VICTORY_HEAP_SYNC_AHEAD") {
        AHEAD_AT.store(crate::host::now_ms(), Relaxed);
        if ROUNDS_DONE.load(SeqCst) > begun {
            AHEAD[0].fetch_add(1, Relaxed);
            return SyncedHeaps(None);
        }
        AHEAD[1].fetch_add(1, Relaxed);
    }
    begin_sync_heaps()
}

/// [`sync_heaps`], begun; done when it is dropped (with [`sync_aside`]), or
/// when this returns.
#[cfg(windows)]
pub(crate) struct SyncedHeaps(Option<u64>);

#[cfg(windows)]
pub(crate) fn begin_sync_heaps() -> SyncedHeaps {
    if !sync_aside() {
        sync_heaps();
        return SyncedHeaps(None);
    }
    static STARTED: std::sync::Once = std::sync::Once::new();
    static THREAD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    STARTED.call_once(|| {
        let made = std::thread::Builder::new().name("victory-heap-sync".into()).spawn(|| {
            crate::cores::keep_on_fast_cores("victory-heap-sync");
            let mut priority = crate::cores::Priority::new();
            let rounds = || SYNC_ROUNDS.0.lock().unwrap_or_else(|e| e.into_inner());
            /// A round is over, however it ends.
            struct Over;
            impl Drop for Over {
                fn drop(&mut self) {
                    SYNC_ROUNDS.0.lock().unwrap_or_else(|e| e.into_inner()).1 += 1;
                    SYNC_ROUNDS.1.notify_all();
                }
            }
            // Between the rounds asked for, while submissions come.
            let mut last = std::time::Instant::now();
            loop {
                let mut r = rounds();
                let mut asked = r.0 != r.1;
                while !asked {
                    let coming = || {
                        last.elapsed().as_millis() < 500
                            || crate::host::now_ms().saturating_sub(AHEAD_AT.load(std::sync::atomic::Ordering::Relaxed)) < 500
                    };
                    let Some(every) = sync_early().filter(|_| coming()) else {
                        r = SYNC_ROUNDS.1.wait(r).unwrap_or_else(|e| e.into_inner());
                        asked = r.0 != r.1;
                        continue;
                    };
                    let (back, over) = SYNC_ROUNDS.1.wait_timeout(r, every).unwrap_or_else(|e| e.into_inner());
                    r = back;
                    asked = r.0 != r.1;
                    if over.timed_out() {
                        break;
                    }
                }
                drop(r);
                priority.keep();
                let _over = asked.then(|| {
                    last = std::time::Instant::now();
                    Over
                });
                let _round =
                    crate::timeline::span(if asked { "the heaps' records, for a submission" } else { "the heaps' records, early" });
                let number = ROUNDS_BEGUN.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                let _ = std::panic::catch_unwind(sync_heaps);
                ROUNDS_DONE.store(number, std::sync::atomic::Ordering::SeqCst);
            }
        });
        THREAD.store(made.is_ok(), std::sync::atomic::Ordering::Release);
    });
    if !THREAD.load(std::sync::atomic::Ordering::Acquire) {
        sync_heaps();
        return SyncedHeaps(None);
    }
    let mut rounds = SYNC_ROUNDS.0.lock().unwrap_or_else(|e| e.into_inner());
    rounds.0 += 1;
    let mine = rounds.0;
    drop(rounds);
    SYNC_ROUNDS.1.notify_all();
    SyncedHeaps(Some(mine))
}

#[cfg(windows)]
impl Drop for SyncedHeaps {
    fn drop(&mut self) {
        let Some(mine) = self.0 else {
            return;
        };
        let began = std::time::Instant::now();
        let mut rounds = SYNC_ROUNDS.0.lock().unwrap_or_else(|e| e.into_inner());
        while rounds.1 < mine {
            rounds = SYNC_ROUNDS.1.wait(rounds).unwrap_or_else(|e| e.into_inner());
        }
        drop(rounds);
        SYNCED[6].fetch_add(began.elapsed().as_micros() as u64, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Mirrors records copied directly into placed shader-visible heaps. Calls
/// to `Create*View` are already mirrored by [`mirror`]; raw CPU copies leave
/// only write-watch pages to reveal which slots changed.
///
/// Upstream VIctory 86a5ed6 does the same and counts 1,300 to 14,400 such
/// slots a frame in the world of the title this fork works on, against a
/// few hundred views made by calls; without it those host slots stayed
/// null, or went on showing what they showed before.
/// `VICTORY_HEAP_SYNC=0`: not done, as before. [`SYNCED`] counts.
#[cfg(windows)]
fn sync_cap() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_SYNC_CAP").is_none_or(|v| v != "0"))
}

#[cfg(windows)]
fn sync_words() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_SYNC_WORDS").is_none_or(|v| v != "0"))
}

#[cfg(windows)]
fn sync_join() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_SYNC_JOIN").is_none_or(|v| v != "0"))
}

#[cfg(windows)]
fn sync_null_runs() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_SYNC_NULL_RUNS").is_none_or(|v| v != "0"))
}

#[cfg(windows)]
fn sync_make_cache() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_SYNC_MAKE_CACHE").is_none_or(|v| v != "0"))
}

#[cfg(windows)]
pub(crate) use host::purge_stale_make_cache;

#[cfg(windows)]
#[derive(Clone, Copy)]
struct MakeOne {
    index: u32,
    words: Option<[u32; 3]>,
}

#[cfg(windows)]
fn ask_end(start: u64, end: u64, step: u64, mirrored_count: u32) -> u64 {
    let page = crate::watch::PAGE as u64;
    let last = start.saturating_add(u64::from(mirrored_count).saturating_mul(step));
    last.div_ceil(page).saturating_mul(page).min(end)
}

#[cfg(windows)]
fn null_runs(make: &mut Vec<MakeOne>, runs: &mut Vec<(u32, u32)>) {
    const LEAST: usize = 4;
    let is_null = |one: &MakeOne| one.words.is_some_and(|w| w[0] != VIEW_TAG);
    let mut keep = 0;
    let mut i = 0;
    while i < make.len() {
        if is_null(&make[i]) {
            let mut j = i + 1;
            while j < make.len() && make[j].index == make[j - 1].index + 1 && is_null(&make[j]) {
                j += 1;
            }
            if j - i >= LEAST {
                runs.push((make[i].index, (j - i) as u32));
                i = j;
                continue;
            }
        }
        make[keep] = make[i];
        keep += 1;
        i += 1;
    }
    make.truncate(keep);
}

#[cfg(windows)]
pub(crate) fn sync_heaps() {
    use std::sync::atomic::Ordering::Relaxed;
    if !sync_on() {
        return;
    }
    let started = std::time::Instant::now();
    let (mut pages, mut looked, mut mirrored, mut tabled, mut later) = (0u64, 0u64, 0u64, 0u64, 0u64);
    let (mut views, mut bytes) = (0u64, 0u64);
    let mut spent = [0u64; 3];
    let since = |at: std::time::Instant| at.elapsed().as_nanos() as u64;
    let mut kinds = [0u64; 5];
    let mut short = 0u64;
    let mut wait: Vec<u32> = Vec::new();
    let frame = crate::frame::current();
    let (pages_a_job, records_a_job) = sync_jobs();
    let null_runs_on = sync_null_runs();
    let cap = sync_cap();
    let words_known = sync_words();
    let join_before = sync_join();
    if sync_make_cache() {
        host::make_round_next();
    }
    let heaps = SHADER_HEAPS.read().unwrap_or_else(|e| e.into_inner());
    for &(start, end, at) in heaps.iter() {
        // SAFETY: registered heaps are live (removed when dropped).
        let heap = unsafe { &*(at as *const Heap) };
        let (Some(Some(host)), Some(written), Some(step)) =
            (heap.host.get(), &heap.written, increment(heap.desc.kind))
        else {
            continue;
        };
        let step = u64::from(step);
        // Capped host heaps have no counterparts for the title slots reserved
        // for per-draw tables; raw writes there must not be mirrored.
        let mirrored_count = heap.desc.count.min(host.count());
        // The records of some frames ago that no draw read through a table
        // since: a shader may pick them by index.
        let before = host.copied_before(frame);
        let mut make: Vec<MakeOne> = Vec::new();
        if join_before {
            for &index in &before {
                if host.copied_tabled(index, frame) {
                    tabled += 1;
                    continue;
                }
                mirrored += 1;
                kinds[4] += 1;
                make.push(MakeOne { index, words: None });
            }
        } else {
            let of_tables = std::sync::atomic::AtomicU64::new(0);
            crate::land::each_view(true, before.len().div_ceil(records_a_job), &|n| {
                for &index in before.chunks(records_a_job).nth(n).unwrap_or_default() {
                    if host.copied_tabled(index, frame) {
                        of_tables.fetch_add(1, Relaxed);
                    } else {
                        host.mirror(index, start + u64::from(index) * step, false);
                    }
                }
            });
            let of_tables = of_tables.into_inner();
            tabled += of_tables;
            mirrored += before.len() as u64 - of_tables;
            kinds[4] += before.len() as u64 - of_tables;
        }
        // Nothing past the last slot the host has a counterpart for can be
        // mirrored: skip asking/scanning pages past `mirrored_count` (`VICTORY_SYNC_CAP=1`).
        let mirror_end = start + u64::from(mirrored_count) * step;
        let asked_to = if cap { ask_end(start, end, step, mirrored_count) } else { end };
        let began = std::time::Instant::now();
        let taken = written.take(start as usize, asked_to as usize);
        spent[0] += since(began);
        let mut parts: Vec<(usize, usize)> = Vec::new();
        let max_part = pages_a_job.max(1) * crate::watch::PAGE;
        for (range_from, range_end) in taken {
            let mut page = range_from & !(crate::watch::PAGE - 1);
            while page < range_end {
                let p_from = page.max(range_from);
                let p_to = (page + crate::watch::PAGE).min(range_end);
                if let Some(last) = parts.last_mut()
                    && last.1 == p_from
                    && (p_to - last.0) <= max_part
                {
                    last.1 = p_to;
                } else {
                    parts.push((p_from, p_to));
                }
                page += crate::watch::PAGE;
            }
        }
        // A few pages a thread at a time: read, compared with what was last
        // seen there and sorted out, beside one another (14 ms a frame of one
        // thread at 160 pages, run faults-6).
        let began = std::time::Instant::now();
        let copied = host.copied_begin(step as usize);
        let samplers = heap.samplers();
        let in_place = sync_in_place() && step == 32 && crate::safecopy::on();
        let found: Vec<std::sync::Mutex<SyncPart>> = parts.chunks(pages_a_job).map(|_| Default::default()).collect();
        crate::land::each_view(true, found.len(), &|n| {
            let mut out = SyncPart::default();
            let mut page_bytes: Vec<u8> = Vec::new();
            let mut changed: Vec<u32> = Vec::new();
            let mut bits: Vec<u64> = Vec::new();
            for &(from, to) in parts.chunks(pages_a_job).nth(n).unwrap_or_default() {
                let to = if cap { to.min(mirror_end as usize) } else { to };
                if from >= to {
                    continue;
                }
                let slots = changed_slots(from, to, start as usize, step, mirrored_count);
                // Diagnostics: written records of the title's past the slots a
                // capped host heap mirrors, which bindless shaders read as null
                // ([`PAST_CAP`]).
                #[cfg(feature = "diagnostics")]
                if !samplers {
                    let all = ((from - start as usize) as u64 / step)..((to - start as usize) as u64).div_ceil(step);
                    let past = all.end.saturating_sub(all.start.max(u64::from(mirrored_count)));
                    if past > 0 {
                        PAST_CAP[0].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        PAST_CAP[1].fetch_add(past, std::sync::atomic::Ordering::Relaxed);
                    }
                }
                // A record that straddles the range's ends is left
                // to the range that holds its first byte.
                let first = ((from - start as usize) as u64).div_ceil(step).max(slots.start);
                let lead = (start + first * step) as usize;
                let records: &[u8] = if in_place {
                    // Read where they are, each record once, and compared
                    // as it is read (`host::Copied::changes_in_place`).
                    let count = (to.saturating_sub(lead) as u64 / step).min(slots.end.saturating_sub(first));
                    changed.clear();
                    // SAFETY: as below; title memory is read by a copy that
                    // fails where a page is not there.
                    let whole = unsafe {
                        copied.changes_in_place(first as u32, lead as *const u8, count as usize, &mut bits, &mut changed)
                    };
                    out.pages += (to - from).div_ceil(crate::watch::PAGE) as u64;
                    out.views += u64::from(crate::watch::guarded(from, to));
                    out.bytes += (to - from) as u64;
                    out.looked += count;
                    out.short += u64::from(!whole);
                    // SAFETY: this part's records alone, which nothing else
                    // writes meanwhile.
                    unsafe { copied.seen(first as u32, count as usize) }
                } else {
                    // The page's records are read through the kernel, into a
                    // copy: a page the title unmaps meanwhile fails the read
                    // where 2,048 reads in place would fault.
                    page_bytes.resize(to - from, 0);
                    if !crate::host::read_into(from as *const u8, &mut page_bytes) {
                        continue;
                    }
                    out.pages += (to - from).div_ceil(crate::watch::PAGE) as u64;
                    out.views += u64::from(crate::watch::guarded(from, to));
                    out.bytes += (to - from) as u64;
                    let Some(records) = page_bytes.get(lead.wrapping_sub(from)..) else {
                        continue;
                    };
                    let count = (records.len() as u64 / step).min(slots.end.saturating_sub(first));
                    out.looked += count;
                    // Only the records that are not the ones last seen
                    // there (`host::Copied::changes`).
                    changed.clear();
                    // SAFETY: the parts are ranges of the heap apart from one
                    // another, and only records that lie whole in one are its.
                    unsafe { copied.changes(first as u32, &records[..(count * step) as usize], &mut changed) };
                    records
                };
                for &index in &changed {
                    let at = (u64::from(index) - first) as usize * step as usize;
                    let word = |n: usize| {
                        records
                            .get(at + 4 * n..at + 4 * n + 4)
                            .and_then(|b| b.try_into().ok())
                            .map_or(0, u32::from_le_bytes)
                    };
                    if !samplers && word(0) == VIEW_TAG {
                        // A draw's own table: the draw makes what it
                        // reads of it (`draw.rs` `tables`).
                        if host.copied_tabled(index, frame) {
                            out.tabled += 1;
                            continue;
                        }
                        // Buffer views and placed textures get no host
                        // slot from this anyway, they wait for a draw
                        // or a pass: noted some frames on, unless a
                        // draw's table turns out to hold them.
                        if matches!(word(2) >> KIND_SHIFT, CONSTANT | PLACED) && host.copied_waits() {
                            out.wait.push(index);
                            continue;
                        }
                    }
                    // No view, in a slot that shows none: nothing to make or
                    // unmake (32,000 of 41,000 a frame on the water, run
                    // b2-water).
                    if word(0) != VIEW_TAG && host.shows_none(index) {
                        out.nothing += 1;
                        continue;
                    }
                    let words = words_known.then(|| [word(0), word(1), word(2)]);
                    out.make.push(MakeOne { index, words });
                    out.kinds[if samplers {
                        3
                    } else if word(0) != VIEW_TAG {
                        0
                    } else if word(2) >> KIND_SHIFT == 0 {
                        1
                    } else {
                        2
                    }] += 1;
                }
            }
            *found[n].lock().unwrap_or_else(|e| e.into_inner()) = out;
        });
        drop(copied);
        for part in found {
            let mut part = part.into_inner().unwrap_or_else(|e| e.into_inner());
            pages += part.pages;
            views += part.views;
            bytes += part.bytes;
            looked += part.looked;
            short += part.short;
            tabled += part.tabled;
            kinds[0] += part.nothing;
            later += part.wait.len() as u64;
            mirrored += part.make.len() as u64;
            wait.append(&mut part.wait);
            make.append(&mut part.make);
            for (kind, n) in kinds.iter_mut().zip(part.kinds) {
                *kind += n;
            }
        }
        spent[1] += since(began);
        let began = std::time::Instant::now();
        let mut nulls: Vec<(u32, u32)> = Vec::new();
        if null_runs_on {
            null_runs(&mut make, &mut nulls);
        }
        let mut null_jobs: Vec<(u32, u32)> = Vec::new();
        for &(first, count) in &nulls {
            for at in (0..count).step_by(records_a_job) {
                null_jobs.push((first + at, (count - at).min(records_a_job as u32)));
            }
        }
        let jobs = null_jobs.len() + make.len().div_ceil(records_a_job);
        if jobs > 0 {
            crate::land::each_view(true, jobs, &|n| {
                if let Some(&(first, count)) = null_jobs.get(n) {
                    host.make_null_run(first, count, start, step);
                } else {
                    for one in make.chunks(records_a_job).nth(n - null_jobs.len()).unwrap_or_default() {
                        let handle = start + u64::from(one.index) * step;
                        match one.words {
                            Some(words) => {
                                host.mirror_words(one.index, handle, words, false);
                            }
                            None => {
                                host.mirror(one.index, handle, false);
                            }
                        }
                    }
                }
            });
        }
        spent[2] += since(began);
        if !wait.is_empty() {
            host.copied_wait(frame, std::mem::take(&mut wait));
        }
    }
    drop(heaps);
    let micros = started.elapsed().as_micros() as u64;
    for (count, n) in SYNCED.iter().zip([pages, looked, mirrored, micros, tabled, later]) {
        count.fetch_add(n, Relaxed);
    }
    let [taking, reading, making] = spent;
    for (count, n) in SYNC_SPLIT.iter().zip([views, bytes, taking, reading, making]) {
        count.fetch_add(n, Relaxed);
    }
    for (count, n) in SYNCED_KINDS.iter().zip(kinds) {
        count.fetch_add(n, Relaxed);
    }
    SYNC_SHORT.fetch_add(short, Relaxed);
}

/// Pages [`sync_heaps`] read in place of which a part could not be read
/// ([`sync_in_place`]), since the last frame line.
#[cfg(windows)]
static SYNC_SHORT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Whether [`sync_heaps`] reads a changed page's records where they are, each
/// once, and compares each with the one last seen as it reads it, 32 bytes at
/// a time (`VICTORY_SYNC_IN_PLACE=1`; off by default; ported from
/// Belobug/VIctory-Belobug-AMD 15ab94e via VIctory-NVIDIA, GPL-3.0-or-later,
/// strictly local).
#[cfg(windows)]
fn sync_in_place() -> bool {
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_SYNC_IN_PLACE") {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_SYNC_IN_PLACE").is_some_and(|v| v != "0"))
}

/// Of those mirrored, since the last frame line: no view, a view of an object,
/// another, a sampler; waited and no draw came.
#[cfg(windows)]
static SYNCED_KINDS: [std::sync::atomic::AtomicU64; 5] = [const { std::sync::atomic::AtomicU64::new(0) }; 5];

/// What a thread found on its pages of a heap, for [`sync_heaps`].
#[cfg(windows)]
#[derive(Default)]
struct SyncPart {
    pages: u64,
    views: u64,
    bytes: u64,
    looked: u64,
    tabled: u64,
    nothing: u64,
    make: Vec<MakeOne>,
    wait: Vec<u32>,
    kinds: [u64; 5],
    /// Pages read in place not all there ([`SYNC_SHORT`]).
    short: u64,
}

/// Pages [`sync_heaps`] gives a thread at a time.
#[cfg(windows)]
const SYNC_PAGES: usize = 8;

/// Records [`sync_heaps`] gives a thread at a time.
#[cfg(windows)]
const SYNC_AT_A_TIME: usize = 256;

/// With `VICTORY_SYNC_FINE=1`: pages and records [`sync_heaps`] gives a thread
/// at a time.
#[cfg(windows)]
const SYNC_PAGES_FINE: usize = 2;
#[cfg(windows)]
const SYNC_AT_A_TIME_FINE: usize = 64;

/// Pages and records [`sync_heaps`] gives a thread at a time
/// (`VICTORY_SYNC_FINE=1`: 2 pages / 64 records; off by default: 8 / 256;
/// ported from Belobug/VIctory-Belobug-AMD a284ca7 via VIctory-NVIDIA,
/// GPL-3.0-or-later, strictly local).
#[cfg(windows)]
fn sync_jobs() -> (usize, usize) {
    #[cfg(feature = "diagnostics")]
    if let Some(fine) = crate::ab::pick("VICTORY_SYNC_FINE") {
        return if fine { (SYNC_PAGES_FINE, SYNC_AT_A_TIME_FINE) } else { (SYNC_PAGES, SYNC_AT_A_TIME) };
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *ON.get_or_init(|| std::env::var_os("VICTORY_SYNC_FINE").is_some_and(|v| v != "0")) {
        (SYNC_PAGES_FINE, SYNC_AT_A_TIME_FINE)
    } else {
        (SYNC_PAGES, SYNC_AT_A_TIME)
    }
}

/// Since the last frame line, of [`sync_heaps`]: changed pages of placed
/// shader-visible heaps looked at, slots on them, slots whose record was
/// not the one last seen and was mirrored, the microseconds it took; then
/// new records left to the draws that read them through a table, and new
/// records that waited for one ([`host::HostHeap::copied_wait`]); and the
/// microseconds submissions waited for it ([`sync_aside`]).
#[cfg(windows)]
pub(crate) static SYNCED: [std::sync::atomic::AtomicU64; 7] = [const { std::sync::atomic::AtomicU64::new(0) }; 7];

/// The same, of [`SYNCED`]'s pages: those in view memory that was guarded;
/// bytes read; nanoseconds asking what was written, reading it and comparing
/// it with what was last seen, making views.
#[cfg(windows)]
static SYNC_SPLIT: [std::sync::atomic::AtomicU64; 5] = [const { std::sync::atomic::AtomicU64::new(0) }; 5];

/// With the frame line: what [`sync_heaps`] did per frame over `frames`.
/// Nothing while no heap page changed.
#[cfg(windows)]
pub(crate) fn sync_line(frames: f64) {
    let [twins, moved, lost] = [0, 1, 2].map(|i| host::TWINS[i].swap(0, std::sync::atomic::Ordering::Relaxed));
    if twins > 0 {
        tracing::info!(
            "raw twins of buffer views made per frame (VICTORY_RAW_VIEWS=0: none): {:.0}, of them {:.1} that do not begin on 16 bytes ({:.1} null)",
            twins as f64 / frames,
            moved as f64 / frames,
            lost as f64 / frames
        );
    }
    let [pages, looked, mirrored, micros, tabled, later, waited] = [0, 1, 2, 3, 4, 5, 6].map(|i| SYNCED[i].swap(0, std::sync::atomic::Ordering::Relaxed));
    let split = [0, 1, 2, 3, 4].map(|i| SYNC_SPLIT[i].swap(0, std::sync::atomic::Ordering::Relaxed) as f64);
    let kinds = [0, 1, 2, 3, 4].map(|i| SYNCED_KINDS[i].swap(0, std::sync::atomic::Ordering::Relaxed) as f64 / frames);
    let short = SYNC_SHORT.swap(0, std::sync::atomic::Ordering::Relaxed);
    let [cache_made, cache_hits] = [0, 1].map(|i| host::MADE_CACHE[i].swap(0, std::sync::atomic::Ordering::Relaxed) as f64 / frames);
    if cache_made + cache_hits > 0.0 {
        tracing::info!(
            "descriptor staging cache per frame (VICTORY_SYNC_MAKE_CACHE=1): {:.0} copied from cache, {:.0} made into cache",
            cache_hits,
            cache_made
        );
    }
    let quick = [0, 1].map(|i| host::SPANS_QUICK[i].swap(0, std::sync::atomic::Ordering::Relaxed) as f64 / frames);
    if quick[0] > 0.0 || sync_jobs().0 == SYNC_PAGES_FINE {
        tracing::info!(
            "writes of view slots per frame (VICTORY_SPANS_QUICK=1): {:.0} leaving the placed views' spans alone, {:.0} under \
             their lock; the heaps' records in jobs of {} pages (VICTORY_SYNC_FINE)",
            quick[0],
            quick[1],
            sync_jobs().0
        );
    }
    if pages == 0 {
        return;
    }
    if sync_in_place() {
        tracing::info!(
            "the heaps' records read where they are (VICTORY_SYNC_IN_PLACE=1): {:.1} pages per frame, {short} of them not all \
             there since the last line",
            pages as f64 / frames
        );
    }
    tracing::info!(
        "descriptor records the title copied into its heap as bytes (VICTORY_HEAP_SYNC=0: not looked for): per frame \
         {:.1} changed heap pages, {:.0} slots looked at, {:.1} whose record was new and was mirrored, {:.1} new ones of \
         draws' tables left to the draws, {:.1} that waited for a draw first, {:.2} ms ({:.2} ms waited for); of the mirrored \
         {:.0} no views (with those of slots that show none), {:.0} of objects, {:.0} others, {:.0} samplers, {:.0} that waited and no draw came; \
         {:.1} of the pages guarded views, {:.1} MB read; {:.2} ms asking, {:.2} reading and comparing, {:.2} making",
        pages as f64 / frames,
        looked as f64 / frames,
        mirrored as f64 / frames,
        tabled as f64 / frames,
        later as f64 / frames,
        micros as f64 / 1000.0 / frames,
        waited as f64 / 1000.0 / frames,
        kinds[0],
        kinds[1],
        kinds[2],
        kinds[3],
        kinds[4],
        split[0] / frames,
        split[1] / (1 << 20) as f64 / frames,
        split[2] / 1e6 / frames,
        split[3] / 1e6 / frames,
        split[4] / 1e6 / frames
    );
    let [ahead, asked] = [0, 1].map(|i| AHEAD[i].swap(0, std::sync::atomic::Ordering::Relaxed));
    if ahead + asked > 0 {
        tracing::info!(
            "the heaps' records per frame (VICTORY_HEAP_SYNC_AHEAD): {:.1} submissions found a round made after their lists \
             were submitted and translated, {:.1} asked for one of their own",
            ahead as f64 / frames,
            asked as f64 / frames
        );
    }
}

/// Diagnostics, since the start: written pieces of a title view heap that
/// reach past the slots the host heap mirrors (a host capped at 1,000,000
/// views, NVIDIA: title slots past about 737,855 are not mirrored, and
/// bindless shaders read them as the null slot), and the title slots in
/// those pieces past them. (Pieces as the write watch finds them, so the
/// slots counted are those in written pages, not each record changed.)
#[cfg(feature = "diagnostics")]
pub(crate) static PAST_CAP: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// Title descriptor slots in a changed byte range that have host counterparts.
/// `range_end` is exclusive.
#[cfg(windows)]
fn changed_slots(
    range_from: usize,
    range_end: usize,
    heap_start: usize,
    step: u64,
    mirrored_count: u32,
) -> std::ops::Range<u64> {
    let from = (range_from - heap_start) as u64;
    let to = (range_end - heap_start) as u64;
    let first = from / step;
    let last = to.div_ceil(step).min(u64::from(mirrored_count));
    first.min(last)..last
}

/// The title's view heap that shaders of a list without one get their views
/// from (`draw.rs`, `bind`): the title's structure builder binds root views
/// only, and the host shows those, and memory by address, through heap slots.
/// The biggest there is. `VICTORY_LENT_HEAP=0`: none, such a dispatch is
/// dropped, as before.
#[cfg(windows)]
pub(crate) fn lent_heap() -> Option<usize> {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*ON.get_or_init(|| std::env::var_os("VICTORY_LENT_HEAP").is_none_or(|v| v != "0")) {
        return None;
    }
    let heaps = SHADER_HEAPS.read().unwrap_or_else(|e| e.into_inner());
    heaps
        .iter()
        // SAFETY: registered heaps are live (removed when dropped).
        .map(|&(_, _, h)| (h, unsafe { &*(h as *const Heap) }))
        .filter(|(_, heap)| !heap.samplers() && matches!(heap.host.get(), Some(Some(_))))
        .max_by_key(|(_, heap)| heap.desc.count)
        .map(|(h, _)| h)
}

/// `f` of the title heap at `heap`, if that heap still exists; it stays
/// until `f` is done.
#[cfg(windows)]
pub(crate) fn with_heap<T>(heap: usize, f: impl FnOnce(&Heap) -> T) -> Option<T> {
    let heaps = SHADER_HEAPS.read().unwrap_or_else(|e| e.into_inner());
    // SAFETY: registered heaps are live (removed when dropped).
    heaps.iter().any(|&(_, _, h)| h == heap).then(|| f(unsafe { &*(heap as *const Heap) }))
}

/// Gives back dynamic slots of the host heap behind the title heap at
/// `heap`, if that heap still exists.
#[cfg(windows)]
#[allow(dead_code)]
pub(crate) fn release_dynamic(heap: usize, first: u32, n: u32) {
    let heaps = SHADER_HEAPS.read().unwrap_or_else(|e| e.into_inner());
    if heaps.iter().any(|&(_, _, h)| h == heap)
        // SAFETY: registered heaps are live (removed when dropped).
        && let Some(Some(host)) = unsafe { &*(heap as *const Heap) }.host.get()
    {
        host.release(first, n);
    }
}

/// Gives back dynamic slot ranges recorded on `entries` (`(heap, first, n)`),
/// taking `SHADER_HEAPS` once and batching consecutive entries per `heap`
/// (PR #1358).
#[cfg(windows)]
pub(crate) fn release_dynamic_many(entries: &[(usize, u32, u32)]) {
    if entries.is_empty() {
        return;
    }
    let heaps = SHADER_HEAPS.read().unwrap_or_else(|e| e.into_inner());
    let mut i = 0;
    while i < entries.len() {
        let (heap, _, _) = entries[i];
        let mut j = i + 1;
        while j < entries.len() && entries[j].0 == heap {
            j += 1;
        }
        if heaps.iter().any(|&(_, _, h)| h == heap)
            // SAFETY: registered heaps are live (removed when dropped).
            && let Some(Some(host)) = unsafe { &*(heap as *const Heap) }.host.get()
        {
            host.release_many(entries[i..j].iter().map(|&(_, first, n)| (first, n)));
        }
        i = j;
    }
}

/// Runs `f` with the host heap of the title's largest view heap, if there is
/// one (nothing is waited for).
#[cfg(windows)]
pub(crate) fn with_view_heap<T>(f: impl FnOnce(&host::HostHeap) -> T) -> Option<T> {
    let heaps = SHADER_HEAPS.try_read().ok()?;
    let host = heaps
        .iter()
        // SAFETY: registered heaps are live (removed when dropped).
        .map(|&(_, _, at)| unsafe { &*(at as *const Heap) })
        .filter(|heap| !heap.samplers())
        .filter_map(|heap| heap.host.get()?.as_ref())
        .max_by_key(|host| host.count())?;
    Some(f(host))
}

/// Makes dynamic slot `index` of the host heap behind the title heap at
/// `heap`, if that heap still exists, the constant buffer view of `size`
/// bytes of `buffer` at `gpu`.
#[cfg(windows)]
pub(crate) fn constant_slot(
    heap: usize,
    index: u32,
    buffer: &windows::Win32::Graphics::Direct3D12::ID3D12Resource,
    gpu: u64,
    size: u32,
) {
    let heaps = SHADER_HEAPS.read().unwrap_or_else(|e| e.into_inner());
    if heaps.iter().any(|&(_, _, h)| h == heap)
        // SAFETY: registered heaps are live (removed when dropped).
        && let Some(Some(host)) = unsafe { &*(heap as *const Heap) }.host.get()
    {
        host.constant_at(index, buffer, gpu, size);
    }
}

#[cfg(windows)]
impl Drop for Heap {
    fn drop(&mut self) {
        let at = std::ptr::from_ref::<Heap>(self) as usize;
        let mut heaps = SHADER_HEAPS.write().unwrap_or_else(|e| e.into_inner());
        heaps.retain(|&(_, _, h)| h != at);
        visible_is(&heaps);
    }
}

/// Bytes per descriptor, by heap type (views, samplers, render targets,
/// depth).
fn increment(kind: u32) -> Option<u32> {
    [32, 16, 128, 128].get(kind as usize).copied()
}

/// Device method.
pub(crate) extern "system" fn increment_size(_: This, kind: u32) -> u32 {
    increment(kind).unwrap_or(0)
}

/// What our render target views hold: the resource and the view
/// description, turned into a host view when a command uses them.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct RtvRecord {
    tag: u32,
    described: u32,
    pub(crate) resource: This,
    desc: [u32; 6],
}
const RTV_TAG: u32 = u32::from_le_bytes(*b"vRTV");
const _: () = assert!(size_of::<RtvRecord>() <= 112);

impl RtvRecord {
    /// All the view it records is made from: records with equal keys have
    /// equal views (of the same host texture).
    #[cfg(windows)]
    pub(crate) fn key(&self) -> (usize, [u32; 7]) {
        let mut words = [self.described; 7];
        words[1..].copy_from_slice(&self.desc);
        (self.resource as usize, words)
    }

    /// The view description in the host's type (the same layout).
    #[cfg(windows)]
    pub(crate) fn desc(
        &self,
    ) -> Option<windows::Win32::Graphics::Direct3D12::D3D12_RENDER_TARGET_VIEW_DESC> {
        const TEXTURE_2D: u32 = 4;
        self.host_desc(TEXTURE_2D)
    }

    /// The depth view description in the host's type (the same layout).
    #[cfg(windows)]
    pub(crate) fn depth_desc(
        &self,
    ) -> Option<windows::Win32::Graphics::Direct3D12::D3D12_DEPTH_STENCIL_VIEW_DESC> {
        const TEXTURE_2D: u32 = 3;
        self.host_desc(TEXTURE_2D)
    }

    /// The description words as a host type, the format as the host has it.
    /// Without one, a typeless host copy gets a 2D view (`dimension`) in
    /// the title's format, which the host needs spelled out.
    #[cfg(windows)]
    fn host_desc<T>(&self, dimension: u32) -> Option<T> {
        assert!(size_of::<T>() <= size_of::<[u32; 6]>());
        let mut words = if self.described != 0 {
            self.desc
        } else {
            [
                crate::resource::view_format(self.resource)?,
                dimension,
                0,
                0,
                0,
                0,
            ]
        };
        // A target or depth view: of a target, in its stand-in format.
        words[0] = crate::resource::target_format(crate::resource::pc_format(words[0]));
        // SAFETY: both host view descriptions are 24 bytes in this layout.
        Some(unsafe { (&raw const words).cast::<T>().read_unaligned() })
    }
}

/// Device method: records the view at `handle` (descriptor memory).
pub(crate) extern "system" fn create_rtv(
    _: This,
    resource: This,
    desc: *const [u32; 6],
    handle: u64,
) {
    if handle == 0 {
        return;
    }
    // SAFETY: the title passes a description or null.
    let described = unsafe { desc.as_ref() };
    let record = RtvRecord {
        tag: RTV_TAG,
        described: u32::from(described.is_some()),
        resource,
        desc: described.copied().unwrap_or_default(),
    };
    // SAFETY: the handle is a descriptor slot, at least 112 bytes.
    unsafe { (handle as *mut RtvRecord).write_unaligned(record) };
}

/// Device method: a depth view, recorded as render target views are.
pub(crate) extern "system" fn create_dsv(
    this: This,
    resource: This,
    desc: *const [u32; 6],
    handle: u64,
) {
    create_rtv(this, resource, desc, handle);
    if handle != 0 {
        // SAFETY: just written by `create_rtv`.
        unsafe { (handle as *mut u32).write_unaligned(DSV_TAG) };
    }
}
const DSV_TAG: u32 = u32::from_le_bytes(*b"vDSV");

/// A shader view or sampler as the title described it (descriptions in the
/// host's layout, kept as words), for the host to build its own from.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum View {
    /// Constant buffer: GPU address and size.
    Constant(u64, u32),
    /// Shader resource: resource, description (none: the resource's own).
    Shader(usize, Option<[u32; 10]>),
    /// Unordered access: resource, counter resource, description.
    Unordered(usize, usize, Option<[u32; 10]>),
    Sampler([u32; 13]),
    /// The console's own sampler description: flags, filters per axis,
    /// addressing, LOD and anisotropy settings, border color, then
    /// console-only tuning words.
    ConsoleSampler([u32; 27]),
    /// A view of memory without a resource object: whether it is unordered
    /// access, the resource description, then the view's (the plain one
    /// followed by the memory address and console fields).
    Placed(bool, [u32; 14], [u32; 16]),
}

/// The most words a view is as words ([`View::words`]): a placed view's.
const VIEW_WORDS: usize = 31;

/// `N` of `words` from `at` on.
fn part<const N: usize>(words: &[u32], at: usize) -> Option<[u32; N]> {
    words.get(at..at + N)?.try_into().ok()
}

/// How many words follow the first of a view as words ([`View::words`]),
/// by that first one.
fn view_words_after(first: u32) -> usize {
    match first {
        0 => 3,
        1 => 2,
        2 => 12,
        3 => 4,
        4 => 14,
        5 => 13,
        6 => 27,
        7 | 8 => 30,
        _ => 0,
    }
}

impl View {
    /// The view as words, and how many: which kind of view it is, then what
    /// it holds (for [`shapes::Entries`], which keeps words).
    fn words(&self) -> ([u32; VIEW_WORDS], usize) {
        let mut words = [0u32; VIEW_WORDS];
        let mut len = 0;
        let mut put = |part: &[u32]| {
            words[len..len + part.len()].copy_from_slice(part);
            len += part.len();
        };
        let halves = |whole: u64| [whole as u32, (whole >> 32) as u32];
        match self {
            View::Constant(address, size) => {
                put(&[0]);
                put(&halves(*address));
                put(&[*size]);
            }
            View::Shader(resource, desc) => {
                put(&[1 + u32::from(desc.is_some())]);
                put(&halves(*resource as u64));
                put(desc.as_ref().map_or(&[], |d| &d[..]));
            }
            View::Unordered(resource, counter, desc) => {
                put(&[3 + u32::from(desc.is_some())]);
                put(&halves(*resource as u64));
                put(&halves(*counter as u64));
                put(desc.as_ref().map_or(&[], |d| &d[..]));
            }
            View::Sampler(desc) => {
                put(&[5]);
                put(desc);
            }
            View::ConsoleSampler(desc) => {
                put(&[6]);
                put(desc);
            }
            View::Placed(unordered, resource, desc) => {
                put(&[7 + u32::from(*unordered)]);
                put(resource);
                put(desc);
            }
        }
        (words, len)
    }

    /// The view that [`View::words`] gave `words` for.
    fn of_words(words: &[u32]) -> Option<View> {
        let whole = |at: usize| Some(u64::from(*words.get(at)?) | u64::from(*words.get(at + 1)?) << 32);
        Some(match *words.first()? {
            0 => View::Constant(whole(1)?, *words.get(3)?),
            1 => View::Shader(whole(1)? as usize, None),
            2 => View::Shader(whole(1)? as usize, Some(part(words, 3)?)),
            3 => View::Unordered(whole(1)? as usize, whole(3)? as usize, None),
            4 => View::Unordered(whole(1)? as usize, whole(3)? as usize, Some(part(words, 5)?)),
            5 => View::Sampler(part(words, 1)?),
            6 => View::ConsoleSampler(part(words, 1)?),
            kind @ (7 | 8) => View::Placed(kind == 8, part(words, 1)?, part(words, 15)?),
            _ => return None,
        })
    }

    /// Whether the view reads buffer memory (constant buffers, buffer views
    /// of resources or of memory) or memory the title placed a texture in:
    /// such views get host slots only for draws.
    #[cfg(windows)]
    fn is_buffer(&self) -> bool {
        match self {
            View::Constant(..) | View::Placed(..) => true,
            View::Shader(r, _) | View::Unordered(r, _, _) => {
                crate::resource::buffer_bytes(*r as This).is_some()
            }
            View::Sampler(_) | View::ConsoleSampler(_) => false,
        }
    }
}

/// Every distinct view in use; a descriptor holds a tag, an index into it
/// and the entry's generation, which survive titles copying descriptors as
/// bytes. A view of a resource lives as long as the resource: when the
/// title releases it, its entries are freed for reuse under a new
/// generation, so descriptors (and host slots made from them) naming the
/// old one go stale instead of naming whatever is made at the same address
/// next.
///
/// Views without a resource object have nothing that releases them, and a
/// title copies descriptors as bytes, so nothing says when the last
/// descriptor naming an entry is gone: such entries were kept for the run.
/// The title writes some 14,000 constant buffer views a frame,
/// each at the address its constants have that frame: 2,450,139 entries
/// after four minutes of play, 1,047 MB with the index, and 11,000 more
/// every second (run 65). So the two kinds that carry an address are not
/// entries any more: their records name them whole ([`constant_words`],
/// [`placed_words`]), and the table holds only what is bounded: views of
/// resource objects (freed with the resource), samplers (as many as there
/// are sampler states), and the shapes of placed views (their descriptions
/// without the address and without the filler the title leaves in them,
/// [`without_filler`]: as many as the title has kinds of textures and sizes
/// of buffers, however often it moves them).
/// `VICTORY_VIEW_INLINE=0`: every view is an entry, as before.
///
/// Read far more often than written: every slot a draw reads through a
/// table is looked up here, on several recording threads at once in the
/// world, 110,000 to 140,000 times a frame (run 91). So what is read is
/// kept beside the table too, where a reader takes no lock ([`shapes`]):
/// the entries in [`ENTRIES`], the shapes in a table of their own.
/// `VICTORY_VIEW_FAST=0`: read here, under the table's lock, as before.
struct Views {
    /// Each entry's view and generation ([`ENTRIES`] holds the same).
    list: Vec<(View, u32)>,
    index: std::collections::BTreeMap<View, u32>,
    /// Entries naming each resource.
    by_resource: std::collections::BTreeMap<usize, Vec<u32>>,
    free: Vec<u32>,
    /// The shapes of views of placed memory, and where each is: filled
    /// only where they are read here ([`shapes_as_before`]).
    shapes: Vec<Shape>,
    shape_index: std::collections::BTreeMap<Shape, u32>,
}

/// The table's entries for readers that take no lock: written with
/// [`Views::list`], under the table's lock held alone.
static ENTRIES: shapes::Entries = shapes::Entries::new();

/// Readers share it; only a view not seen before (a new table entry or
/// shape) and a released resource take it alone.
static VIEWS: std::sync::RwLock<Views> = std::sync::RwLock::new(Views {
    list: Vec::new(),
    index: std::collections::BTreeMap::new(),
    by_resource: std::collections::BTreeMap::new(),
    free: Vec::new(),
    shapes: Vec::new(),
    shape_index: std::collections::BTreeMap::new(),
});
const VIEW_TAG: u32 = u32::from_le_bytes(*b"vVIE");

/// A record is the tag and two words, `i` and `generation` (the host keeps
/// them as one 64-bit key per slot). The top two bits of `generation` say
/// what the other 62 bits are: 0, entry `i` of the table at that
/// generation; [`CONSTANT`], a constant buffer view, whole; [`PLACED`], a
/// view of placed memory: its address and the number of its shape.
const KIND_SHIFT: u32 = 30;
/// Table generations stay below the kind bits (and above 0).
const GENERATIONS: u32 = (1 << KIND_SHIFT) - 1;
const CONSTANT: u32 = 1;
const PLACED: u32 = 2;
/// Bits of a constant buffer view's address in its record: any address a
/// program can have. The 15 bits above them are its size.
const CONSTANT_ADDRESS_BITS: u32 = 47;
/// Bits of a placed view's address in its record: placed memory is title
/// memory, which lies below 1 TiB. The 22 bits above them number its shape.
const PLACED_ADDRESS_BITS: u32 = 40;
const SHAPES: usize = 1 << (62 - PLACED_ADDRESS_BITS);

use shapes::Shape;

/// Whether views are made and read without a lock their threads share
/// ([`shapes`], [`VISIBLE`]). On by default; `VICTORY_VIEW_FAST=0`: under
/// the view table's lock and the heaps', as before.
fn view_fast() -> bool {
    #[cfg(windows)]
    {
        crate::toggled!("VICTORY_VIEW_FAST")
    }
    #[cfg(not(windows))]
    {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| std::env::var_os("VICTORY_VIEW_FAST").is_none_or(|v| v != "0"))
    }
}

/// Whether the shapes are kept in the view table too, under its lock, as
/// they were: only where they are read there, with `VICTORY_VIEW_FAST=0` or
/// with `VICTORY_AB` turning it on and off (both then hold the same shapes
/// under the same numbers).
fn shapes_as_before() -> bool {
    static KEPT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *KEPT.get_or_init(|| {
        #[cfg(all(windows, feature = "diagnostics"))]
        if crate::ab::bit("VICTORY_VIEW_FAST").is_some() {
            return true;
        }
        !view_fast()
    })
}

/// Whether constant buffer views and views of placed memory are named whole
/// in their records ([`Views`]). On by default; `VICTORY_VIEW_INLINE=0`
/// makes every view a table entry, as before.
fn inline() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_VIEW_INLINE").is_none_or(|v| v != "0"))
}

/// The two record words of the 62 bits `payload` of kind `kind`.
fn kind_words(kind: u32, payload: u64) -> [u32; 2] {
    [payload as u32, kind << KIND_SHIFT | (payload >> 32) as u32]
}

/// The 62 bits two record words carry beside their kind.
fn payload(i: u32, generation: u32) -> u64 {
    u64::from(generation & GENERATIONS) << 32 | u64::from(i)
}

/// The record words that name the constant buffer view of `size` bytes at
/// `address` whole; `None` if they cannot: an address past 47 bits, or a
/// size of 16 KiB or more that is no multiple of 256 or reaches 4 MiB (the
/// size has 15 bits: bytes below 16 KiB, else units of 256 bytes). Such a
/// view is a table entry.
fn constant_words(address: u64, size: u32) -> Option<[u32; 2]> {
    if address >> CONSTANT_ADDRESS_BITS != 0 {
        return None;
    }
    let code = if size < 1 << 14 {
        u64::from(size)
    } else if size.is_multiple_of(256) && size >> 8 < 1 << 14 {
        1 << 14 | u64::from(size >> 8)
    } else {
        return None;
    };
    Some(kind_words(CONSTANT, code << CONSTANT_ADDRESS_BITS | address))
}

/// The constant buffer view [`constant_words`] named.
fn constant_of(i: u32, generation: u32) -> View {
    let payload = payload(i, generation);
    let code = (payload >> CONSTANT_ADDRESS_BITS) as u32;
    let size = if code >> 14 == 0 { code } else { (code & 0x3fff) << 8 };
    View::Constant(payload & ((1 << CONSTANT_ADDRESS_BITS) - 1), size)
}

/// Whether the filler of a placed view's descriptions is set to zero before
/// the view is recorded ([`without_filler`]). On by default;
/// `VICTORY_VIEW_CLEAN=0` records them as the title passed them, as before.
fn view_clean() -> bool {
    #[cfg(windows)]
    {
        crate::toggled!("VICTORY_VIEW_CLEAN")
    }
    #[cfg(not(windows))]
    {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| std::env::var_os("VICTORY_VIEW_CLEAN").is_none_or(|v| v != "0"))
    }
}

/// The words of a shader view's union (words 4 to 9 of its description)
/// that a view of `dimension` has a member for, from the first one: a
/// buffer's first element (two words), count, stride and flags; a 2D
/// texture's first level, levels, plane and clamp; and so on, as the host's
/// own descriptions have them. All six for a dimension not known here.
fn shader_union_words(dimension: u32) -> usize {
    match dimension {
        // Buffer, 1D array, cube array.
        1 | 3 | 10 => 5,
        // 1D, 3D, cube.
        2 | 8 | 9 => 3,
        // 2D.
        4 => 4,
        // 2D multisampled (one word that says nothing), its array (first
        // slice and count), a ray-tracing structure (its address).
        6 => 1,
        7 | 11 => 2,
        // 2D array, and whatever else.
        _ => 6,
    }
}

/// The same for an unordered access view's union (words 2 to 9): a buffer's
/// first element (two words), count, stride, counter offset (two words) and
/// flags; a 2D texture's level and plane; and so on.
fn unordered_union_words(dimension: u32) -> usize {
    match dimension {
        1 => 7,
        // 1D, 2D multisampled.
        2 | 6 => 1,
        // 2D, a multisampled array.
        4 | 7 => 2,
        // 1D array, 3D.
        3 | 8 => 3,
        // 2D array.
        5 => 4,
        _ => 8,
    }
}

/// A placed view's descriptions without their filler: the words the title
/// never writes, which hold whatever its stack held.
///
/// The title builds both descriptions on its stack, field by field, and
/// passes them as they are; what lies between and behind the fields is left
/// over from earlier calls: halves of pointers, floats, counters. Its eight
/// call sites, read instruction by instruction (run 88, `mi-pc/formas.py
/// asm`), never write words 1 and 13 of the resource description (the gaps
/// of its layout, after the dimension and at the end:
/// `crate::resource::texture_at` knows them), word 3 of a shader view (the
/// gap before its union), word 15 of an unordered one (the gap at its end)
/// and the last word of a buffer view's union (word 9). Each value of those
/// words made a shape of its own: 1,170,348 shapes in six minutes of the
/// world, 38,796 without them, and the table and its index grew by 100 MB a
/// minute. They are no part of what a view is: the host's descriptions have
/// no field there, and nothing here reads them.
///
/// Words 12 to 14 are kept, and word 15 of a shader view: the title writes
/// them (a code of the view's format, zeros, and 3 or -4 for a texture).
fn without_filler(unordered: bool, mut resource: [u32; 14], mut desc: [u32; 16]) -> ([u32; 14], [u32; 16]) {
    resource[1] = 0;
    resource[13] = 0;
    let dimension = desc[1];
    let union_end = if unordered {
        desc[15] = 0;
        2 + unordered_union_words(dimension)
    } else {
        desc[3] = 0;
        4 + shader_union_words(dimension)
    };
    desc[union_end..10].fill(0);
    (resource, desc)
}

/// The record words that name the view of placed memory at `address` with
/// shape number `shape`.
fn placed_words(shape: u32, address: u64) -> [u32; 2] {
    kind_words(PLACED, u64::from(shape) << PLACED_ADDRESS_BITS | address)
}

/// The number of `shape`, a new one if it has none yet; `None` when the
/// shapes are full (the view is then a table entry).
fn shape_number(shape: &Shape) -> Option<u32> {
    // Nearly every placed view has a shape seen before.
    let known = if view_fast() { shapes::find(shape) } else { views_read().shape_index.get(shape).copied() };
    if known.is_some() {
        return known;
    }
    let (number, new) = if shapes_as_before() {
        // Added under the table's lock, so that the table holds the same
        // shapes under the same numbers.
        let mut views = views_write();
        let (number, new) = shapes::number(shape, SHAPES as u32)?;
        if number as usize == views.shapes.len() {
            views.shapes.push(*shape);
            views.shape_index.insert(*shape, number);
        }
        (number, new)
    } else {
        shapes::number(shape, SHAPES as u32)?
    };
    #[cfg(all(windows, feature = "diagnostics"))]
    if new {
        shapelog::new_shape();
    }
    // The table was thought to hold a few kinds and held millions of
    // shapes for a day (run 84): from a quarter of a million on, each time
    // it has doubled is said.
    if new && number + 1 >= 1 << 18 && (number + 1).is_power_of_two() {
        tracing::warn!(
            shapes = number + 1,
            most = SHAPES,
            "the shapes of placed views kept go on growing; past the most, every new view is a table entry that stays"
        );
    }
    Some(number)
}

/// The view of placed memory [`placed_words`] named.
fn placed_of(i: u32, generation: u32) -> Option<View> {
    let payload = payload(i, generation);
    let address = payload & ((1 << PLACED_ADDRESS_BITS) - 1);
    let number = (payload >> PLACED_ADDRESS_BITS) as u32;
    let shape = if view_fast() { shapes::at(number)? } else { *views_read().shapes.get(number as usize)? };
    let (unordered, resource, desc) = shape.at(address);
    Some(View::Placed(unordered, resource, desc))
}

impl Views {
    /// The record words of `view` as a table entry, if it has one.
    fn entry_of(&self, view: &View) -> Option<[u32; 2]> {
        let &i = self.index.get(view)?;
        Some([i, self.list[i as usize].1])
    }

    /// The record words of `view` as a table entry: its entry (a new or a
    /// freed one if the view is not there yet) and that entry's generation.
    fn entry(&mut self, view: View) -> [u32; 2] {
        let i = match self.index.get(&view) {
            Some(&i) => i,
            None => {
                let i = match self.free.pop() {
                    Some(i) => {
                        self.list[i as usize].0 = view.clone();
                        i
                    }
                    None => {
                        self.list.push((view.clone(), 1));
                        self.list.len() as u32 - 1
                    }
                };
                for r in view.resources().into_iter().filter(|&r| r != 0) {
                    self.by_resource.entry(r).or_default().push(i);
                }
                ENTRIES.set(i, &view.words().0, self.list[i as usize].1);
                self.index.insert(view, i);
                i
            }
        };
        [i, self.list[i as usize].1]
    }
}

/// The two words that name `view` in a record: the view itself where its
/// kind allows ([`Views`]), else its table entry.
fn words_for(view: View) -> [u32; 2] {
    if inline() {
        match &view {
            View::Constant(address, size) => {
                if let Some(words) = constant_words(*address, *size) {
                    #[cfg(all(windows, feature = "diagnostics"))]
                    crate::copystat::named_whole(0);
                    return words;
                }
            }
            View::Placed(unordered, resource, desc) => {
                let (shape, address) = Shape::of(*unordered, resource, desc);
                if address >> PLACED_ADDRESS_BITS == 0
                    && let Some(shape) = shape_number(&shape)
                {
                    #[cfg(all(windows, feature = "diagnostics"))]
                    crate::copystat::named_whole(1);
                    return placed_words(shape, address);
                }
            }
            _ => {}
        }
    }
    // A view written before keeps its entry and generation.
    if let Some(words) = views_read().entry_of(&view) {
        return words;
    }
    views_write().entry(view)
}

fn views_read() -> std::sync::RwLockReadGuard<'static, Views> {
    VIEWS.read().unwrap_or_else(|e| e.into_inner())
}

fn views_write() -> std::sync::RwLockWriteGuard<'static, Views> {
    VIEWS.write().unwrap_or_else(|e| e.into_inner())
}

/// For the memory line: the distinct views kept ([`Views`]), those of them
/// free for reuse, and the bytes the table and its index hold for them (an
/// estimate: an entry of the table, and one of the index with its share of
/// a tree node; the shapes likewise); then the entries that are constant
/// buffer views and views of placed memory (those that did not fit a
/// record, or all of them with `VICTORY_VIEW_INLINE=0`), the shapes of
/// placed views kept, the views named whole in their records since the
/// start (constant buffer views, views of placed memory), and the kinds the
/// shapes are of.
#[cfg(all(windows, feature = "diagnostics"))]
pub(crate) fn views_kept() -> [u64; 9] {
    let views = views_read();
    let each = size_of::<(View, u32)>() as u64;
    let shape = size_of::<Shape>() as u64;
    let (mut constants, mut placed) = (0, 0);
    for (view, _) in &views.list {
        match view {
            View::Constant(..) => constants += 1,
            View::Placed(..) => placed += 1,
            _ => {}
        }
    }
    let [shapes, kinds, bytes] = shapes::kept();
    [
        views.list.len() as u64,
        views.free.len() as u64,
        views.list.capacity() as u64 * each
            + views.index.len() as u64 * each * 3 / 2
            + ENTRIES.bytes()
            + bytes
            + views.shapes.capacity() as u64 * shape
            + views.shape_index.len() as u64 * shape * 3 / 2,
        constants,
        placed,
        shapes,
        crate::copystat::named_whole_so_far(0),
        crate::copystat::named_whole_so_far(1),
        kinds,
    ]
}

impl View {
    /// The resource objects the view names.
    fn resources(&self) -> [usize; 2] {
        match *self {
            View::Shader(r, _) => [r, 0],
            View::Unordered(r, counter, _) => [r, counter],
            _ => [0, 0],
        }
    }

    /// The texture object the view is of, if that texture has no host copy
    /// yet (`crate::resource::host_waits`): a slot written with such a
    /// view is left null until the texture is first used.
    #[cfg(windows)]
    fn waiting_texture(&self) -> Option<usize> {
        match *self {
            View::Shader(r, _) | View::Unordered(r, _, _)
                if crate::resource::host_waits(r as This) =>
            {
                Some(r)
            }
            _ => None,
        }
    }
}

/// Title slots (their handles) written with a view of a texture object
/// that had no host copy then, by texture. A title texture gets its host
/// copy on first use (`resource.rs` `Hosted`), and the title
/// writes each texture's views into its view heap when it creates the
/// texture: making those host slots would make every host copy at once.
/// They are made when the texture is: translated shaders index the heap
/// directly, so a slot is not always made again by the draw that reads it.
#[cfg(windows)]
static WAITING: std::sync::Mutex<std::collections::BTreeMap<usize, Vec<u64>>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

/// Textures given their host copy since [`make_waiting`] last ran.
#[cfg(windows)]
static MADE_LATE: std::sync::Mutex<Vec<usize>> = std::sync::Mutex::new(Vec::new());

/// Title texture `resource` was given its host copy (called under that
/// texture's own lock: nothing else is locked here).
#[cfg(windows)]
pub(crate) fn texture_made(resource: usize) {
    MADE_LATE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(resource);
}

/// The slot at `handle` was written with a view of texture `resource`,
/// which has no host copy: it waits for one.
#[cfg(windows)]
fn wait_for(resource: usize, handle: u64) {
    /// A texture with more slots waiting than this is in use for all we
    /// know (its views are being copied about): its host copy is made.
    const MOST: usize = 64;
    let many = {
        let mut waiting = WAITING.lock().unwrap_or_else(|e| e.into_inner());
        let slots = waiting.entry(resource).or_default();
        if !slots.contains(&handle) {
            slots.push(handle);
        }
        slots.len() > MOST
    };
    if many {
        // Makes it, and notes it made.
        let _ = crate::resource::host_copy(resource as This);
    } else if !crate::resource::host_waits(resource as This) {
        // Made by another thread since the slot was looked at: that making
        // may have been taken by `make_waiting` before this slot was noted.
        texture_made(resource);
    }
}

/// Makes the host slots that waited for a texture's host copy, for the
/// textures made since the last call. Called before a submission runs, by
/// the thread that submits: a slot is read when a list runs.
#[cfg(windows)]
pub(crate) fn make_waiting() {
    let made = std::mem::take(&mut *MADE_LATE.lock().unwrap_or_else(|e| e.into_inner()));
    for resource in made {
        let handles = WAITING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&resource);
        for handle in handles.into_iter().flatten() {
            // Only if the slot still holds a view of that texture: the
            // title may have written it since (and a view of another
            // texture without a host copy must go on waiting).
            // (Looked up first: the handle is read only while its heap is
            // there.)
            // (The heap stays while the lock is held: `mirror`.)
            let heaps = SHADER_HEAPS.read().unwrap_or_else(|e| e.into_inner());
            let Some(&(_, _, at)) = heaps.iter().find(|&&(start, end, _)| (start..end).contains(&handle)) else {
                continue;
            };
            // SAFETY: a registered heap, live while the lock is held.
            let heap = unsafe { &*(at as *const Heap) };
            let Some(index) = heap.index(handle) else {
                continue;
            };
            let same = match view(handle) {
                Some(View::Shader(r, _) | View::Unordered(r, _, _)) => r == resource,
                _ => false,
            };
            if same && let Some(Some(host)) = heap.host.get() {
                host.mirror(index, handle, true);
            }
        }
    }
}

fn record(handle: u64, view: View) {
    if handle == 0 {
        return;
    }
    #[cfg(all(windows, feature = "diagnostics"))]
    {
        use crate::copystat::{C, add};
        add(C::ViewsMade, 1);
        if matches!(view, View::Placed(..)) {
            add(C::PlacedMade, 1);
        }
    }
    // (`VICTORY_SHAPE_LOG`: what the title passed for a view of placed
    // memory, written out whole.)
    #[cfg(all(windows, feature = "diagnostics"))]
    let placed = match &view {
        View::Placed(unordered, resource, desc) if shapelog::on() => Some((*unordered, *resource, *desc)),
        _ => None,
    };
    let [i, generation] = words_for(view);
    #[cfg(all(windows, feature = "diagnostics"))]
    if let Some((unordered, resource, desc)) = placed {
        let shape = (generation >> KIND_SHIFT == PLACED).then(|| (payload(i, generation) >> PLACED_ADDRESS_BITS) as u32);
        shapelog::made(unordered, &resource, &desc, handle, shape, shapelog::take_new());
    }
    // SAFETY: the handle is a descriptor slot, at least 16 bytes.
    unsafe { (handle as *mut [u32; 3]).write_unaligned([VIEW_TAG, i, generation]) };
    #[cfg(windows)]
    mirror(handle);
}

/// The title released `resource`: the views naming it go stale.
pub(crate) fn forget(resource: usize) {
    #[cfg(windows)]
    WAITING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&resource);
    let mut views = views_write();
    let Some(entries) = views.by_resource.remove(&resource) else {
        return;
    };
    for i in entries {
        let (view, generation) = views.list[i as usize].clone();
        // Entries freed through a view's other resource may hold another
        // view by now.
        if views.index.get(&view) != Some(&i) || !view.resources().contains(&resource) {
            continue;
        }
        views.index.remove(&view);
        // (Below the bits that say a record is no table entry.)
        views.list[i as usize].1 = ((generation + 1) & GENERATIONS).max(1);
        ENTRIES.free(i);
        // The view's other resource (a counter) keeps a stale entry, which
        // `forget` of that resource skips.
        views.free.push(i);
    }
    drop(views);
    #[cfg(windows)]
    host::invalidate_make_cache();
}

/// The view the record words `i` and `generation` name: the one they hold
/// whole, or the view of entry `i` if `generation` is still its own.
///
/// Called 110,000 to 140,000 times a frame in the world, by every thread
/// that records or prepares draws: 43,000 to 52,000 times for a table entry,
/// 47,000 to 65,000 for a view of placed memory and 19,000 to 27,000 for a
/// constant buffer view (runs 91 and 93, counted and then no more: the
/// counting was a write the threads shared).
fn view_at(i: u32, generation: u32) -> Option<View> {
    match generation >> KIND_SHIFT {
        // (An entry `ENTRIES` has no room for is read from the table.)
        0 if view_fast() && ENTRIES.holds(i) => View::of_words(&ENTRIES.read(i, generation, view_words_after)?),
        0 => {
            let views = views_read();
            let (view, current) = views.list.get(i as usize)?;
            (*current == generation).then(|| view.clone())
        }
        CONSTANT => Some(constant_of(i, generation)),
        PLACED => placed_of(i, generation),
        _ => None,
    }
}

/// The words of the record at `handle`, if they are a view's.
pub(crate) fn record_at(handle: u64) -> Option<[u32; 3]> {
    if handle == 0 {
        return None;
    }
    // SAFETY: the handle is a descriptor slot the title passes back.
    let words = unsafe { (handle as *const [u32; 3]).read_unaligned() };
    (words[0] == VIEW_TAG).then_some(words)
}

/// The view recorded at `handle`, if one is (and its resource is alive).
pub(crate) fn view(handle: u64) -> Option<View> {
    if handle == 0 {
        return None;
    }
    // SAFETY: the handle is a descriptor slot the title passes back.
    let [tag, i, generation] = unsafe { (handle as *const [u32; 3]).read_unaligned() };
    if tag != VIEW_TAG {
        return None;
    }
    view_at(i, generation)
}

/// The view recorded at `handle`, and what says which record that is
/// (`host::HostHeap::publish`).
#[cfg(windows)]
pub(crate) fn view_and_key(handle: u64) -> Option<(View, u64)> {
    if handle == 0 {
        return None;
    }
    // SAFETY: as in `view`.
    let [tag, i, generation] = unsafe { (handle as *const [u32; 3]).read_unaligned() };
    if tag != VIEW_TAG {
        return None;
    }
    Some((view_at(i, generation)?, u64::from(generation) << 32 | u64::from(i)))
}

/// A description of `N` words, if the title passes one.
fn words<const N: usize>(desc: *const [u32; N]) -> Option<[u32; N]> {
    // SAFETY: the title passes a description or null.
    (!desc.is_null()).then(|| unsafe { desc.read_unaligned() })
}

/// Device method.
pub(crate) extern "system" fn create_cbv(_: This, desc: *const [u32; 4], handle: u64) {
    if let Some([lo, hi, size, _]) = words(desc) {
        let address = u64::from(lo) | u64::from(hi) << 32;
        record(handle, View::Constant(address, size));
    }
}

/// Device method.
pub(crate) extern "system" fn create_srv(
    _: This,
    resource: This,
    desc: *const [u32; 10],
    handle: u64,
) {
    record(handle, View::Shader(resource as usize, words(desc)));
}

/// Device method.
pub(crate) extern "system" fn create_uav(
    _: This,
    resource: This,
    counter: This,
    desc: *const [u32; 10],
    handle: u64,
) {
    let view = View::Unordered(resource as usize, counter as usize, words(desc));
    record(handle, view);
}

/// Device methods 0x230 and 0x238: shader resource and unordered access
/// views of memory the title placed itself, `(resource desc, view desc,
/// handle)`.
pub(crate) extern "system" fn create_placed_srv(
    _: This,
    resource: *const [u32; 14],
    desc: *const [u32; 16],
    handle: u64,
) {
    if let (Some(resource), Some(desc)) = (words(resource), words(desc)) {
        let (resource, desc) = if view_clean() { without_filler(false, resource, desc) } else { (resource, desc) };
        record(handle, View::Placed(false, resource, desc));
    }
}

pub(crate) extern "system" fn create_placed_uav(
    _: This,
    resource: *const [u32; 14],
    desc: *const [u32; 16],
    handle: u64,
) {
    if let (Some(resource), Some(desc)) = (words(resource), words(desc)) {
        let (resource, desc) = if view_clean() { without_filler(true, resource, desc) } else { (resource, desc) };
        record(handle, View::Placed(true, resource, desc));
    }
}

/// Device method.
pub(crate) extern "system" fn create_sampler(_: This, desc: *const [u32; 13], handle: u64) {
    if let Some(desc) = words(desc) {
        record(handle, View::Sampler(desc));
    }
}

/// Device method 0x1e8.
pub(crate) extern "system" fn create_sampler_x(_: This, desc: *const [u32; 27], handle: u64) {
    if let Some(desc) = words(desc) {
        record(handle, View::ConsoleSampler(desc));
    }
}

/// Device method: `count` descriptors of `kind` from `src` to `dst`.
pub(crate) extern "system" fn copy_simple(_: This, count: u32, dst: u64, src: u64, kind: u32) {
    let Some(step) = increment(kind).map(u64::from) else {
        return;
    };
    let len = u64::from(count) * step;
    #[cfg(all(windows, feature = "diagnostics"))]
    crate::copystat::add(crate::copystat::C::DescriptorsCopied, u64::from(count));
    if dst != 0 && src != 0 {
        // SAFETY: both ranges are descriptor slots the title owns.
        #[cfg(windows)]
        unsafe {
            crate::titlewrite::put(dst as *mut u8, src as *const u8, len as usize)
        };
        // SAFETY: as above.
        #[cfg(not(windows))]
        unsafe {
            std::ptr::copy(src as *const u8, dst as *mut u8, len as usize)
        };
        #[cfg(windows)]
        mirror_run(dst, u64::from(count), step);
    }
}

/// Device method: ranges of descriptors (start and count each) gathered
/// from the sources and scattered to the destinations, in order.
#[allow(clippy::too_many_arguments)] // the method's own arguments
pub(crate) extern "system" fn copy(
    _: This,
    dst_ranges: u32,
    dst_starts: *const u64,
    dst_sizes: *const u32,
    src_ranges: u32,
    src_starts: *const u64,
    src_sizes: *const u32,
    kind: u32,
) {
    let Some(step) = increment(kind) else {
        return;
    };
    // Each range as (start, count); a null size array means one descriptor
    // per range.
    let ranges = |n: u32, starts: *const u64, sizes: *const u32| -> Vec<(u64, u32)> {
        (0..n as usize)
            .map(|i| {
                // SAFETY: the title passes `n` starts and sizes (or null sizes).
                unsafe {
                    (
                        *starts.add(i),
                        if sizes.is_null() { 1 } else { *sizes.add(i) },
                    )
                }
            })
            .collect()
    };
    if dst_starts.is_null() || src_starts.is_null() {
        return;
    }
    let src = ranges(src_ranges, src_starts, src_sizes);
    let mut dst = ranges(dst_ranges, dst_starts, dst_sizes).into_iter();
    let (mut to, mut room) = dst.next().unwrap_or((0, 0));
    for (mut from, mut left) in src {
        while left > 0 {
            while room == 0 {
                let Some(next) = dst.next() else { return };
                (to, room) = next;
            }
            let n = left.min(room);
            copy_simple(std::ptr::null(), n, to, from, kind);
            let bytes = u64::from(n) * u64::from(step);
            (to, from, room, left) = (to + bytes, from + bytes, room - n, left - n);
        }
    }
}

/// The view recorded at `handle`, if one is.
pub(crate) fn rtv_record(handle: u64) -> Option<RtvRecord> {
    tagged_record(handle, RTV_TAG)
}

/// The depth view recorded at `handle`, if one is.
pub(crate) fn dsv_record(handle: u64) -> Option<RtvRecord> {
    tagged_record(handle, DSV_TAG)
}

fn tagged_record(handle: u64, tag: u32) -> Option<RtvRecord> {
    if handle == 0 {
        return None;
    }
    // SAFETY: the handle is a descriptor slot the title passes back.
    let record = unsafe { (handle as *const RtvRecord).read_unaligned() };
    (record.tag == tag).then_some(record)
}

/// Device method.
pub(crate) extern "system" fn create_heap(
    _: This,
    desc_ptr: *const HeapDesc,
    iid: *const Iid,
    out: *mut This,
) -> HRESULT {
    // SAFETY: the title passes a description (null is tolerated).
    let Some(&desc) = (unsafe { desc_ptr.as_ref() }) else {
        return E_INVALIDARG;
    };
    let Some(size) = increment(desc.kind).map(|i| u64::from(i) * u64::from(desc.count.max(1)))
    else {
        return E_INVALIDARG;
    };
    // SAFETY: read only as a hint: a title that passes the plain
    // description has its own stack or data after it.
    let placement = unsafe { desc_ptr.add(1).cast::<Placement>().read_unaligned() };
    // shortcut: a placement is recognised by its size matching the count,
    // since the plain and extended descriptions share the slot and the
    // interface version; find the flag that tells them apart if a title
    // trips over this.
    let placed = placement.address != 0 && placement.size == size;
    tracing::debug!(?desc, placed, "descriptor heap");
    let (start, memory) = if placed {
        if placement.address.checked_add(size).is_none() {
            return E_INVALIDARG;
        }
        (placement.address, None)
    } else {
        match Memory::zeroed(size, 64) {
            Ok(memory) => (memory.address(), Some(memory)),
            Err(hr) => return hr,
        }
    };
    let visible = desc.flags & SHADER_VISIBLE != 0 && matches!(desc.kind, VIEWS_KIND | SAMPLERS);
    let heap = Box::new(Heap {
        object: Object::new(&FUNCTIONS),
        desc,
        start,
        memory,
        #[cfg(windows)]
        host: std::sync::OnceLock::new(),
        #[cfg(windows)]
        pending: Default::default(),
        #[cfg(windows)]
        written: (placed && visible)
            .then(|| crate::watch::track(start as usize, size as usize, true))
            .flatten(),
    });
    #[cfg(windows)]
    if visible {
        let at = std::ptr::from_ref::<Heap>(&heap) as usize;
        let mut heaps = SHADER_HEAPS.write().unwrap_or_else(|e| e.into_inner());
        heaps.push((start, start + size, at));
        visible_is(&heaps);
    }
    #[cfg(not(windows))]
    let _ = visible;
    object::hand_out(DESCRIPTOR_HEAP, heap, iid, &HEAP_IIDS, out)
}

extern "system" fn query(this: This, iid: *const Iid, out: *mut This) -> HRESULT {
    let found = object::is(iid, &HEAP_IIDS).then_some(this);
    object::answer(DESCRIPTOR_HEAP, iid, found, out)
}
extern "system" fn release(this: This) -> u32 {
    object::release_boxed::<Heap>(this)
}
extern "system" fn desc(this: This, out: *mut HeapDesc) {
    if !out.is_null() {
        // SAFETY: checked non-null; the title passes room for a description.
        unsafe { out.write(heap(this).desc) };
    }
}
/// The same address for the CPU and the GPU start.
extern "system" fn start(this: This) -> u64 {
    heap(this).start
}

/// IUnknown 3, object 4, device child 1, heap 3.
static FUNCTIONS: Table<24> = {
    let mut f = object::d3d12_object(object::missing_table::<DESCRIPTOR_HEAP, 24>());
    f[0] = query as *const ();
    f[2] = release as *const ();
    f[7] = object::parent_device as *const (); // 0x38
    f[8] = desc as *const (); // 0x40
    f[9] = start as *const (); // 0x48 CPU
    f[10] = start as *const (); // 0x50 GPU
    Table(f)
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::object::{S_OK, slot};

    /// What newer titles pass; tests use it throughout, so that reading the
    /// placement stays inside the value.
    #[repr(C)]
    struct Extended(HeapDesc, Placement);

    fn create(desc: HeapDesc, placement: Placement, out: &mut This) -> HRESULT {
        let extended = Extended(desc, placement);
        create_heap(std::ptr::null(), &extended.0, &HEAP_IIDS[0], out)
    }

    #[cfg(windows)]
    #[test]
    fn raw_heap_sync_stops_before_dynamic_host_slots() {
        let start = 0x1000usize;
        let step = 32;
        let capped = 5;
        assert_eq!(
            changed_slots(
                start + 3 * step + 4,
                start + 4 * step + 8,
                start,
                step as u64,
                capped
            ),
            3..5
        );
        assert_eq!(
            changed_slots(
                start + 6 * step,
                start + 9 * step,
                start,
                step as u64,
                capped
            ),
            5..5
        );
    }

    #[test]
    fn heaps_hold_count_descriptors_from_their_start() {
        let null = std::ptr::null();
        let desc = HeapDesc {
            kind: 0,
            count: 1000,
            flags: 1,
            nodes: 0,
        };
        let none = Placement {
            address: 0,
            size: 0,
        };
        let mut h = null;
        assert_eq!(create(desc, none, &mut h), S_OK);
        let cpu = slot::<extern "system" fn(This) -> u64>(h, 0x48)(h);
        assert_eq!(cpu % 64, 0);
        assert_eq!(slot::<extern "system" fn(This) -> u64>(h, 0x50)(h), cpu);
        assert_eq!(increment_size(null, 0), 32);
        // SAFETY: the heap holds 1000 descriptors of 32 bytes.
        unsafe { (cpu as *mut u8).add(999 * 32 + 31).write(1) };
        assert_eq!(increment_size(null, 9), 0);
        let bad = HeapDesc { kind: 9, ..desc };
        assert_eq!(create(bad, none, &mut h), E_INVALIDARG);
    }

    /// A descriptor copied into a placed heap as bytes is mirrored before
    /// the next submission, even though no descriptor method saw the copy.
    #[cfg(windows)]
    #[test]
    fn records_copied_as_bytes_are_made_at_the_next_sync() {
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree,
        };
        const MEM_WRITE_WATCH: u32 = 0x20_0000;
        let memory = unsafe {
            VirtualAlloc(
                std::ptr::null(),
                crate::watch::PAGE,
                MEM_RESERVE | MEM_COMMIT | MEM_WRITE_WATCH,
                PAGE_READWRITE,
            )
        };
        assert!(!memory.is_null());
        let desc = HeapDesc {
            kind: SAMPLERS,
            count: 64,
            flags: SHADER_VISIBLE,
            nodes: 1,
        };
        let placement = Placement {
            address: memory as u64,
            size: 64 * 16,
        };
        let mut h: This = std::ptr::null();
        assert_eq!(create(desc, placement, &mut h), S_OK);
        if let Some(host) = heap(h).host() {
            let mut elsewhere = [0u64; 2];
            let source = elsewhere.as_mut_ptr() as u64;
            let sampler = [21, 3, 3, 3, 0, 1, 0, 0, 0, 0, 0, 0x7f7f_ffff, 0];
            create_sampler(std::ptr::null(), &sampler, source);
            // SAFETY: the heap slot and source both hold 16 descriptor bytes.
            unsafe {
                std::ptr::copy_nonoverlapping(
                    source as *const u8,
                    memory.cast::<u8>().add(5 * 16),
                    16,
                )
            };
            assert!(!host.made(5));
            sync_heaps();
            assert!(host.made(5));
        }
        slot::<extern "system" fn(This) -> u32>(h, 0x10)(h);
        // SAFETY: this allocation belongs to the test.
        unsafe { VirtualFree(memory, 0, MEM_RELEASE) };
    }

    #[test]
    fn views_survive_copies() {
        let null = std::ptr::null();
        let mut heap = vec![0u64; 4 * 8]; // four 32-byte slots
        let at = |i: usize| heap.as_ptr() as u64 + 32 * i as u64;
        let (s0, s1, s2, s3) = (at(0), at(1), at(2), at(3));
        create_cbv(null, &[0x1000, 1, 256, 0], s0);
        assert_eq!(view(s0), Some(View::Constant(0x1_0000_1000, 256)));
        create_srv(null, null, std::ptr::null(), s1);
        assert_eq!(view(s1), Some(View::Shader(0, None)));
        // The same view twice is one entry.
        create_srv(null, null, std::ptr::null(), s2);
        // SAFETY: both slots are in `heap`.
        assert_eq!(unsafe { *(s1 as *const [u32; 3]) }, unsafe {
            *(s2 as *const [u32; 3])
        });
        // Two ranges of one into one range of two.
        let (dst, dst_n, src, src_n) = ([s2], [2u32], [s0, s1], [1u32, 1]);
        copy(
            null,
            1,
            dst.as_ptr(),
            dst_n.as_ptr(),
            2,
            src.as_ptr(),
            src_n.as_ptr(),
            0,
        );
        assert_eq!(view(s2), view(s0));
        assert_eq!(view(s3), view(s1));
        assert_eq!(view(at(0) + 8), None);
        heap[0] = 0;
    }

    /// Constant buffer views are named whole in their records: any address
    /// a program can have, any size below 16 KiB, multiples of 256 bytes
    /// up to 4 MiB; what does not fit says so.
    #[test]
    fn constant_views_fit_their_records() {
        let top = (1u64 << CONSTANT_ADDRESS_BITS) - 1;
        for address in [0u64, 0x100, 0x2602_0000, 0xd_6b60_0000, 0x7ffd_a34f_0000, top] {
            for size in [0u32, 1, 255, 256, 4000, (1 << 14) - 1, 1 << 14, 65536, (1 << 22) - 256] {
                let [i, generation] = constant_words(address, size).expect("fits");
                assert_eq!(generation >> KIND_SHIFT, CONSTANT);
                assert_eq!(view_at(i, generation), Some(View::Constant(address, size)), "{address:#x} {size}");
            }
        }
        assert_eq!(constant_words(top + 1, 256), None, "an address past 47 bits");
        assert_eq!(constant_words(0x1000, (1 << 14) + 1), None, "16 KiB or more, no multiple of 256");
        assert_eq!(constant_words(0x1000, 1 << 22), None, "4 MiB");
        // Different views never share their words.
        assert_ne!(constant_words(0x1000, 256), constant_words(0x1000, 512));
        assert_ne!(constant_words(0x1000, 256), constant_words(0x1100, 256));
        assert_ne!(constant_words(0x1000, 1 << 14), constant_words(0x1000, 64));
    }

    /// The leak of run 65: a title that writes constant buffer views and
    /// views of placed memory at ever new addresses adds nothing to the
    /// table; one shape stands for all the placed views alike.
    #[test]
    fn views_at_new_addresses_add_no_entries() {
        if !inline() {
            return;
        }
        let null = std::ptr::null();
        let slots = [0u64; 4];
        let at = slots.as_ptr() as u64;
        // A resource description and a view no other test uses.
        let passed: [u32; 14] = std::array::from_fn(|k| 0x5ee0_0000 + k as u32);
        let mut desc: [u32; 16] = std::array::from_fn(|k| 0x7a70_0000 + k as u32);
        // What a view reads back as: the descriptions without their filler.
        let kept = |unordered: bool, desc: [u32; 16]| {
            let (resource, desc) = if view_clean() { without_filler(unordered, passed, desc) } else { (passed, desc) };
            View::Placed(unordered, resource, desc)
        };
        let View::Placed(_, resource, _) = kept(false, desc) else { unreachable!() };
        let mine = |v: &View| match v {
            View::Constant(address, _) => (0x6_0000_0000..0x6_1000_0000).contains(address),
            View::Placed(_, r, _) => *r == resource,
            _ => false,
        };
        let entries = || VIEWS.read().unwrap().list.iter().filter(|(v, _)| mine(v)).count();
        let shapes = || (0..shapes::kept()[0] as u32).filter_map(shapes::at).filter(|s| s.0[1..15] == resource).count();
        for n in 0..20_000u64 {
            let address = 0x6_0000_0000 + n * 0x100;
            create_cbv(null, &[address as u32, (address >> 32) as u32, 512, 0], at);
            assert_eq!(view(at), Some(View::Constant(address, 512)));
            let placed = 0xd_4940_0000 + n * 0x1_0000;
            (desc[10], desc[11]) = (placed as u32, (placed >> 32) as u32);
            create_placed_srv(null, &passed, &desc, at);
            assert_eq!(view(at), Some(kept(false, desc)));
        }
        assert_eq!(entries(), 0, "no table entries");
        assert_eq!(shapes(), 1, "one shape for 20,000 placed views");
        // The same shape, unordered: another shape.
        create_placed_uav(null, &passed, &desc, at);
        assert_eq!(view(at), Some(kept(true, desc)));
        assert_eq!(shapes(), 2);
        // Placed memory past 1 TiB (not title memory) is a table entry.
        (desc[10], desc[11]) = (0, 0x100);
        create_placed_srv(null, &passed, &desc, at);
        assert_eq!(view(at), Some(kept(false, desc)));
        assert_eq!(entries(), 1);
        // A record's words are the same for the same view (the host knows
        // a slot's view by them), and differ with the address.
        // SAFETY: both handles are slots of 32 bytes above.
        let words = |handle: u64| unsafe { *(handle as *const [u32; 3]) };
        let other = [0u64; 4];
        create_cbv(null, &[0x40, 6, 512, 0], at);
        create_cbv(null, &[0x40, 6, 512, 0], other.as_ptr() as u64);
        assert_eq!(words(at), words(other.as_ptr() as u64));
        create_cbv(null, &[0x140, 6, 512, 0], other.as_ptr() as u64);
        assert_ne!(words(at), words(other.as_ptr() as u64));
    }

    /// The leak of run 84: the title leaves what its stack held in the
    /// words of a description it does not write, and every value of them
    /// was a shape of its own (3,500 a second in the world). The filler is
    /// no part of a shape; every word the title does write is.
    #[test]
    fn filler_is_no_part_of_a_shape() {
        if !inline() || !view_clean() {
            return;
        }
        let null = std::ptr::null();
        let slots = [0u64; 8];
        let (a, b) = (slots.as_ptr() as u64, slots.as_ptr() as u64 + 32);
        // SAFETY: both handles are slots of 32 bytes above.
        let words = |handle: u64| unsafe { *(handle as *const [u32; 3]) };
        // A raw view of 32 dwords of a buffer of 128 bytes, as the title's
        // busiest call site passes it, with what run 88 found in the gaps.
        let buffer = |filler: u32, bytes: u32| -> [u32; 14] { [1, filler, 0, 0, bytes, 0, 1, 0x1_0001, 0, 1, 0, 1, 0, filler] };
        let raw = |filler: u32, count: u32| -> [u32; 16] {
            [0x27, 1, 0x1688, filler, 0, 0, count, 0, 1, filler, 0x172a_de60, 0, 0x16, 0, 0, 0]
        };
        create_placed_srv(null, &buffer(0, 128), &raw(0, 32), a);
        for filler in [0x7ff8, 0xda, 0x265, 0x3b80_0000, 0xbf80_0000, u32::MAX] {
            create_placed_srv(null, &buffer(filler, 128), &raw(filler.rotate_left(7), 32), b);
            assert_eq!(words(a), words(b), "filler {filler:#x}");
            assert_eq!(view(b), Some(View::Placed(false, buffer(0, 128), raw(0, 32))));
        }
        // Another size, another count, another format code: other shapes.
        create_placed_srv(null, &buffer(0, 64), &raw(0, 32), b);
        assert_ne!(words(a), words(b));
        create_placed_srv(null, &buffer(0, 128), &raw(0, 16), b);
        assert_ne!(words(a), words(b));
        let mut coded = raw(0, 32);
        coded[12] = 0x14;
        create_placed_srv(null, &buffer(0, 128), &coded, b);
        assert_ne!(words(a), words(b));
        // An unordered view: its union begins at word 2, so word 3 is half
        // of the first element; its gaps are words 9 and 15.
        let unordered = |third: u32, filler: u32| -> [u32; 16] {
            [0x27, 1, 0, third, 32, 0, 0, 0, 1, filler, 0x172a_de60, 0, 0, 0, 0, filler]
        };
        create_placed_uav(null, &buffer(0, 128), &unordered(0, 0), a);
        create_placed_uav(null, &buffer(9, 128), &unordered(0, 0x7ff8), b);
        assert_eq!(words(a), words(b));
        assert_eq!(view(b), Some(View::Placed(true, buffer(0, 128), unordered(0, 0))));
        create_placed_uav(null, &buffer(0, 128), &unordered(1, 0), b);
        assert_ne!(words(a), words(b), "the first element's high half");
    }

    /// What [`without_filler`] leaves of each kind of view: every word the
    /// host's description of that kind has a field for, the address and the
    /// console's words.
    #[test]
    fn filler_by_kind_of_view() {
        let all: [u32; 16] = std::array::from_fn(|k| 0x100 + k as u32);
        let resource: [u32; 14] = std::array::from_fn(|k| 0x200 + k as u32);
        // The words set to zero, for a view of `dimension`.
        let zeroed = |unordered: bool, dimension: u32| -> Vec<usize> {
            let mut desc = all;
            desc[1] = dimension;
            let (r, d) = without_filler(unordered, resource, desc);
            assert_eq!((r[1], r[13]), (0, 0));
            assert!((0..14).filter(|k| ![1, 13].contains(k)).all(|k| r[k] == resource[k]));
            (0..16).filter(|&k| d[k] != desc[k]).collect()
        };
        // Shader views: the gap at word 3, then what the union leaves.
        assert_eq!(zeroed(false, 1), [3, 9], "a buffer");
        assert_eq!(zeroed(false, 2), [3, 7, 8, 9], "1D");
        assert_eq!(zeroed(false, 4), [3, 8, 9], "2D");
        assert_eq!(zeroed(false, 5), [3], "a 2D array");
        assert_eq!(zeroed(false, 8), [3, 7, 8, 9], "3D");
        assert_eq!(zeroed(false, 9), [3, 7, 8, 9], "a cube");
        assert_eq!(zeroed(false, 10), [3, 9], "a cube array");
        assert_eq!(zeroed(false, 11), [3, 6, 7, 8, 9], "a ray-tracing structure");
        assert_eq!(zeroed(false, 0), [3], "no dimension: the union whole");
        assert_eq!(zeroed(false, 77), [3], "a dimension not known: the union whole");
        // Unordered views: the union from word 2 on, and the gap at word 15.
        assert_eq!(zeroed(true, 1), [9, 15], "a buffer");
        assert_eq!(zeroed(true, 4), [4, 5, 6, 7, 8, 9, 15], "2D");
        assert_eq!(zeroed(true, 5), [6, 7, 8, 9, 15], "a 2D array");
        assert_eq!(zeroed(true, 8), [5, 6, 7, 8, 9, 15], "3D");
        assert_eq!(zeroed(true, 0), [15], "no dimension: the union whole");
    }

    /// A measurement, not a test: the placed views a run made
    /// (`VICTORY_SHAPE_LOG`), made again here by as many threads as made
    /// them, and read back, with the time each takes.
    /// `VICTORY_SHAPE_BENCH=<the log's folder>`, then
    /// `cargo test --release -p victory-gpu --lib shape_bench -- --ignored --nocapture`
    /// (`mi-pc/banco-formas.ps1`). First the table is filled with every
    /// description of `shapes.bin`, as the run had it at its end; then the
    /// calls of `calls.bin` are made on the threads of the run, each thread
    /// its own in their order, into slots of its own.
    #[cfg(windows)]
    #[test]
    #[ignore = "a measurement: VICTORY_SHAPE_BENCH=<folder of a shape log>"]
    fn shape_bench() {
        use std::time::Instant;
        let Some(folder) = std::env::var_os("VICTORY_SHAPE_BENCH").map(std::path::PathBuf::from) else {
            println!("VICTORY_SHAPE_BENCH is not set: nothing measured");
            return;
        };
        /// A call: unordered, the two descriptions, the slot and the thread.
        struct Call(bool, [u32; 14], [u32; 16], u64, u32);
        let read = |name: &str| -> Vec<Call> {
            let bytes = std::fs::read(folder.join(name)).expect("the log's file");
            assert_eq!(&bytes[..8], b"VSHAPES1");
            let word = |record: &[u8], at: usize| u32::from_le_bytes(record[at..at + 4].try_into().unwrap());
            bytes[64..]
                .chunks_exact(176)
                .map(|r| {
                    Call(
                        word(r, 0) & 1 != 0,
                        std::array::from_fn(|k| word(r, 8 + 4 * k)),
                        std::array::from_fn(|k| word(r, 64 + 4 * k)),
                        u64::from_le_bytes(r[128..136].try_into().unwrap()),
                        word(r, 160),
                    )
                })
                .collect()
        };
        let make = |call: &Call, at: u64| {
            if call.0 {
                create_placed_uav(std::ptr::null(), &call.1, &call.2, at);
            } else {
                create_placed_srv(std::ptr::null(), &call.1, &call.2, at);
            }
        };
        let kept = || shapes::kept()[0] as usize;
        println!("filler set to zero (VICTORY_VIEW_CLEAN): {}", view_clean());

        // 1. The table as the run had it.
        let shapes = read("shapes.bin");
        let slot = [0u64; 4];
        let began = Instant::now();
        for call in &shapes {
            make(call, slot.as_ptr() as u64);
        }
        let took = began.elapsed();
        println!(
            "filling: {} descriptions in {:.2} s, {:.0} ns each; the table holds {} shapes",
            shapes.len(),
            took.as_secs_f64(),
            took.as_nanos() as f64 / shapes.len() as f64,
            kept()
        );
        drop(shapes);

        // 2. The calls, on the threads that made them.
        let calls = read("calls.bin");
        let mut streams: std::collections::BTreeMap<u32, Vec<&Call>> = Default::default();
        for call in &calls {
            streams.entry(call.4).or_default().push(call);
        }
        let streams: Vec<Vec<&Call>> = streams.into_values().filter(|s| s.len() >= 10_000).collect();
        let total: usize = streams.iter().map(Vec::len).sum();
        println!("calls: {} of {} on {} threads", total, calls.len(), streams.len());
        const SLOTS: usize = 256;
        // What each thread does with its calls: makes each view; makes it and
        // reads it back twice (the host does when it mirrors the slot and
        // when a draw reads it); or reads back the views it made last.
        for (what, passes) in [("made", 3), ("made and read twice", 3), ("read", 12)] {
            let before = kept();
            let start = std::sync::Barrier::new(streams.len());
            let began = Instant::now();
            let spent: Vec<std::time::Duration> = std::thread::scope(|scope| {
                let threads: Vec<_> = streams
                    .iter()
                    .map(|stream| {
                        let start = &start;
                        scope.spawn(move || {
                            let slots = vec![[0u64; 4]; SLOTS];
                            let at = |call: &Call| slots[(call.3 >> 5) as usize % SLOTS].as_ptr() as u64;
                            if what == "read" {
                                for call in stream.iter().take(SLOTS * 8) {
                                    make(call, at(call));
                                }
                            }
                            start.wait();
                            let began = Instant::now();
                            for _ in 0..passes {
                                for call in stream {
                                    let at = at(call);
                                    match what {
                                        "made" => make(call, at),
                                        "read" => {
                                            std::hint::black_box(view(at));
                                        }
                                        _ => {
                                            make(call, at);
                                            std::hint::black_box(view(at));
                                            std::hint::black_box(view(at));
                                        }
                                    }
                                }
                            }
                            began.elapsed()
                        })
                    })
                    .collect();
                threads.into_iter().map(|t| t.join().unwrap()).collect()
            });
            let wall = began.elapsed();
            let work: f64 = spent.iter().map(|d| d.as_nanos() as f64).sum();
            println!(
                "{what}: {:.0} ns a call on its thread ({} threads at once, {:.2} s in all, {:.2} million calls a second); shapes added: {}",
                work / (total * passes) as f64,
                streams.len(),
                wall.as_secs_f64(),
                (total * passes) as f64 / wall.as_secs_f64() / 1e6,
                kept() - before
            );
        }

        // 3. Table entries: views of resource objects (as many as the world
        // has, run 88: 8,800), read by the same threads at once, each all
        // of them again and again.
        const ENTRIES_READ: usize = 8_192;
        let slots = vec![[0u64; 4]; ENTRIES_READ];
        for (n, slot) in slots.iter().enumerate() {
            let desc: [u32; 10] = [28, 4, 0x1688, 0, 0, 1 + n as u32 % 12, 0, 0, 0, 0];
            create_srv(std::ptr::null(), (0x7_0000_0000u64 + n as u64 * 0x40) as This, &desc, slot.as_ptr() as u64);
        }
        let passes = 40;
        let start = std::sync::Barrier::new(streams.len());
        let began = Instant::now();
        let spent: Vec<std::time::Duration> = std::thread::scope(|scope| {
            let threads: Vec<_> = (0..streams.len())
                .map(|t| {
                    let (start, slots) = (&start, &slots);
                    scope.spawn(move || {
                        start.wait();
                        let began = Instant::now();
                        for pass in 0..passes {
                            // (Each thread from another place, in steps that
                            // are not one slot after the other.)
                            for n in 0..ENTRIES_READ {
                                let at = (n * 61 + t * 977 + pass * 131) % ENTRIES_READ;
                                assert!(std::hint::black_box(view(slots[at].as_ptr() as u64)).is_some());
                            }
                        }
                        began.elapsed()
                    })
                })
                .collect();
            threads.into_iter().map(|t| t.join().unwrap()).collect()
        });
        let wall = began.elapsed();
        let work: f64 = spent.iter().map(|d| d.as_nanos() as f64).sum();
        let reads = (ENTRIES_READ * passes * streams.len()) as f64;
        println!(
            "table entries read: {:.0} ns a call on its thread ({} threads at once, {:.2} s in all, {:.2} million calls a second)",
            work / reads,
            streams.len(),
            wall.as_secs_f64(),
            reads / wall.as_secs_f64() / 1e6
        );
    }

    /// Every kind of view is the same view again after it was kept as
    /// words (what a reader without the table's lock gets), and none takes
    /// more words than an entry has room for.
    #[test]
    fn views_are_kept_as_words() {
        let ten: [u32; 10] = std::array::from_fn(|k| 0x1000 + k as u32);
        let views = [
            View::Constant(0x7ffd_a34f_0000, 65536),
            View::Shader(0x1_2345_6789, None),
            View::Shader(usize::MAX, Some(ten)),
            View::Unordered(0x2_0000_0010, 0, None),
            View::Unordered(0x2_0000_0010, 0x2_0000_0990, Some(ten)),
            View::Sampler(std::array::from_fn(|k| 0x2000 + k as u32)),
            View::ConsoleSampler(std::array::from_fn(|k| 0x3000 + k as u32)),
            View::Placed(false, std::array::from_fn(|k| 0x4000 + k as u32), std::array::from_fn(|k| 0x5000 + k as u32)),
            View::Placed(true, std::array::from_fn(|k| 0x6000 + k as u32), std::array::from_fn(|k| 0x7000 + k as u32)),
        ];
        for view in &views {
            let (words, len) = view.words();
            assert!(len <= VIEW_WORDS);
            assert_eq!(len, 1 + view_words_after(words[0]));
            assert_eq!(View::of_words(&words[..len]).as_ref(), Some(view));
            assert_eq!(View::of_words(&words).as_ref(), Some(view), "with the words it does not use");
            // Short of a word, it is no view.
            assert_eq!(View::of_words(&words[..len - 1]), None, "{view:?}");
        }
        assert_eq!(View::of_words(&[]), None);
        assert_eq!(View::of_words(&[9, 0, 0, 0]), None);
    }

    /// A descriptor the title writes into a heap the card sees is made on
    /// the host whether it is written by a view method or copied there by
    /// the device's copy, one slot or a run of them; slots outside every
    /// such heap are left alone.
    #[cfg(windows)]
    #[test]
    fn slots_of_visible_heaps_are_mirrored_and_others_are_not() {
        let null = std::ptr::null();
        let desc = HeapDesc { kind: SAMPLERS, count: 64, flags: SHADER_VISIBLE, nodes: 1 };
        let mut h: This = null;
        assert_eq!(create(desc, Placement { address: 0, size: 0 }, &mut h), S_OK);
        let start = heap(h).start;
        // The bounds a slot is checked against hold this heap.
        let bounds = [0, 1].map(|n| VISIBLE[n].load(std::sync::atomic::Ordering::SeqCst));
        assert!(bounds[0] <= start && start + 64 * 16 <= bounds[1]);
        if let Some(host) = heap(h).host() {
            let sampler = |n: u32| [21, 3, 3, 3, 0, 1, 0, 0, 0, 0, n, 0x7f7f_ffff, 0];
            // Made in the heap itself.
            create_sampler(null, &sampler(1), start + 3 * 16);
            assert!(host.made(3));
            // Made elsewhere (no heap: nothing to mirror), then copied in
            // as a run of three.
            let elsewhere = [0u64; 6];
            let source = elsewhere.as_ptr() as u64;
            for n in 0..3 {
                create_sampler(null, &sampler(10 + n), source + u64::from(n) * 16);
            }
            assert!(!host.made(10) && !host.made(11) && !host.made(12));
            copy_simple(null, 3, start + 10 * 16, source, SAMPLERS);
            assert!(host.made(10) && host.made(11) && host.made(12));
            assert!(!host.made(9) && !host.made(13));
            assert_eq!(view(start + 11 * 16), Some(View::Sampler(sampler(11))));
        }
        slot::<extern "system" fn(This) -> u32>(h, 0x10)(h);
    }

    /// A released resource's views go stale; the same view of a new
    /// resource at the same address is a new record.
    #[test]
    fn views_die_with_their_resource() {
        let null = std::ptr::null();
        let slots = [0u64; 2 * 4];
        let (a, b) = (slots.as_ptr() as u64, slots.as_ptr() as u64 + 32);
        let resource = 0x7777_0000usize as This;
        create_srv(null, resource, std::ptr::null(), a);
        assert_eq!(view(a), Some(View::Shader(0x7777_0000, None)));
        forget(0x7777_0000);
        assert_eq!(view(a), None, "stale after release");
        create_srv(null, resource, std::ptr::null(), b);
        assert_eq!(view(b), Some(View::Shader(0x7777_0000, None)));
        // SAFETY: both slots are in `slots`.
        let (old, new) = unsafe { (*(a as *const [u32; 3]), *(b as *const [u32; 3])) };
        assert_ne!(old, new, "a new generation");
    }

    /// The title places its shader-visible heap in its own memory
    /// and checks that the heap starts there.
    #[test]
    fn placed_heaps_start_at_the_title_memory() {
        let mut memory = vec![0u8; 64 * 32];
        let address = memory.as_mut_ptr() as u64;
        let desc = HeapDesc {
            kind: 0,
            count: 64,
            flags: 1,
            nodes: 1,
        };
        let mut h = std::ptr::null();
        assert_eq!(
            create(
                desc,
                Placement {
                    address,
                    size: 64 * 32
                },
                &mut h
            ),
            S_OK
        );
        assert_eq!(slot::<extern "system" fn(This) -> u64>(h, 0x48)(h), address);
        assert_eq!(slot::<extern "system" fn(This) -> u64>(h, 0x50)(h), address);
        // (Released before its memory goes: a heap the card sees is known
        // by its range, and whatever is allocated there next would be found
        // in this one.)
        slot::<extern "system" fn(This) -> u32>(h, 0x10)(h);
        // A size that does not match the count is not a placement.
        assert_eq!(create(desc, Placement { address, size: 7 }, &mut h), S_OK);
        assert_ne!(slot::<extern "system" fn(This) -> u64>(h, 0x48)(h), address);
        slot::<extern "system" fn(This) -> u32>(h, 0x10)(h);
    }
}
