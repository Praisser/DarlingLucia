//! List calls that only write down their arguments (`LARP_DEFER_LISTS=1`);
//! what they mean is worked out by threads of ours, beside the title's.
//!
//! Why: the title's render workers spend most of their time inside our
//! translation of its list calls. An xperf at a heavy spot (12/07,
//! larp-r4-720p): six recording threads about 55% busy each, 72% of their
//! time inside larp and the driver below it, 28% in the title's own code;
//! the title's submitting thread hands them a phase of work and waits for
//! all of them (66% of its time), so the frame is that loop, while the rest
//! of a 36-thread processor sits idle. On the console such a call writes a
//! few words into the list's memory and the card reads them when the list
//! runs. So it is here now: a call appends its arguments (and copies of what
//! they point at) to a stream of words; threads of ours run the stream, call
//! by call and in order, through the list methods there were before, on a
//! list of ours ([`Recording::back`]) the title never sees. They begin while
//! the title still records (every [`CHUNK`] words are handed over), many
//! lists at a time. A submission waits until its lists are translated
//! (`crate::queue` takes the lists of ours in their place).
//!
//! Designed for this tree's lists: the title's submitting
//! thread waits at its submission, and translates the list itself if no
//! thread of ours has begun it.
//!
//! What may be looked at later than before, and why that is all right: all
//! that the console's card looks at when the list runs (descriptor heaps,
//! tables, constants, upload memory, indirect arguments) must stay as it is
//! until the list has run. What D3D12 reads at the call is copied at the
//! call: the arrays and structures passed, and the render target, depth and
//! clear views, whose slots may be written again right after. What the
//! title's thread told us just before the call (a table it filled,
//! `crate::tablefill::noted`; a root view's size, `crate::rootsize`) is
//! taken at the call. A rewrite of a global block's table, once a frame,
//! first waits until what was handed over before it is translated
//! ([`drain`]): the rewrite puts a null entry there for a moment.
//!
//! A method not written down here still works: its function reaches the
//! list through `with_state` / `host_list`, which wait until the stream so
//! far is translated and give it the list of ours ([`for_external`]).
//!
//! `LARP_DEFER_LISTS=auto`: lists are written down, and whether threads of
//! ours or the title's own translate them is tried and chosen while the
//! title runs ([`adapt`]).
//!
//! Translating threads: the logical processors less two, at most 8 (the
//! best of 4, 8, 16 and 32 at a heavy spot; more contend inside
//! translation).

use super::*;
use crate::prep_meter as meter;
use meter::wave4 as w4;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use crate::draw::{IndexView, VertexView};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D12::D3D12_VIEWPORT;

const CHUNK: usize = 1536;

fn chunk() -> usize {
    static SZ: OnceLock<usize> = OnceLock::new();
    *SZ.get_or_init(|| {
        std::env::var("LARP_THIN_CHUNK")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .map(|n| n.clamp(128, 8192))
            .unwrap_or(CHUNK)
    })
}

#[inline]
fn wake_coalesce_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_THIN_WAKE_COALESCE").as_deref() != Ok("0"))
}

const WORKER_QUANTUM: usize = 1;

fn thin_demand_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("LARP_THIN_DEMAND")
            .ok()
            .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
    })
}

static SUBMITTING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[inline]
fn pack_owner(slot: usize, epoch: u64) -> u64 {
    if slot >= 255 {
        return 0;
    }
    ((slot as u64) + 1) | (epoch << 8)
}

#[inline]
fn unpack_owner(packed: u64) -> Option<(usize, u64)> {
    let tag = (packed & 0xff) as usize;
    if tag == 0 {
        return None;
    }
    Some((tag - 1, packed >> 8))
}

#[cfg(windows)]
fn duplicate_current_thread_handle() -> usize {
    use windows_sys::Win32::Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentThread, THREAD_SET_INFORMATION};
    let mut handle: HANDLE = std::ptr::null_mut();
    // SAFETY: pseudo-handles refer to the current process/thread; closed by `WorkerRegistration::drop`.
    let ok = unsafe {
        let proc = GetCurrentProcess();
        DuplicateHandle(proc, GetCurrentThread(), proc, &raw mut handle, THREAD_SET_INFORMATION, 0, 0)
    };
    if ok != 0 {
        return handle as usize;
    }
    let ok = unsafe {
        let proc = GetCurrentProcess();
        DuplicateHandle(proc, GetCurrentThread(), proc, &raw mut handle, 0, 0, DUPLICATE_SAME_ACCESS)
    };
    if ok != 0 { handle as usize } else { 0 }
}

#[cfg(not(windows))]
fn duplicate_current_thread_handle() -> usize {
    0
}

#[cfg(windows)]
fn set_thread_priority_os(handle: usize, is_self: bool, above_normal: bool) -> bool {
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL, THREAD_PRIORITY_NORMAL,
    };
    let level = if above_normal { THREAD_PRIORITY_ABOVE_NORMAL } else { THREAD_PRIORITY_NORMAL };
    let target: HANDLE = if handle != 0 {
        handle as HANDLE
    } else if is_self {
        // SAFETY: pseudo-handle used synchronously on the calling thread.
        unsafe { GetCurrentThread() }
    } else {
        return false;
    };
    // SAFETY: `target` is either this thread's pseudo-handle or a live worker handle.
    unsafe { SetThreadPriority(target, level) != 0 }
}

#[cfg(not(windows))]
fn set_thread_priority_os(_handle: usize, _is_self: bool, _above_normal: bool) -> bool {
    false
}

struct WorkerRegistration<'a>(&'a WorkerSlot);

impl Drop for WorkerRegistration<'_> {
    fn drop(&mut self) {
        let handle = std::mem::take(&mut held(&self.0.ctrl).handle);
        #[cfg(windows)]
        if handle != 0 {
            // SAFETY: unique duplicate handle removed from the slot.
            unsafe { windows_sys::Win32::Foundation::CloseHandle(handle as _) };
        }
    }
}

struct WorkerCtrl {
    handle: usize,
    boosted: bool,
}

#[repr(align(64))]
struct WorkerSlot {
    epoch: AtomicU64,
    boosted: AtomicBool,
    ctrl: Mutex<WorkerCtrl>,
}

impl WorkerSlot {
    const fn new() -> Self {
        Self {
            epoch: AtomicU64::new(0),
            boosted: AtomicBool::new(false),
            ctrl: Mutex::new(WorkerCtrl { handle: 0, boosted: false }),
        }
    }

    fn register_current_thread(&self) -> WorkerRegistration<'_> {
        let mut ctrl = held(&self.ctrl);
        ctrl.handle = duplicate_current_thread_handle();
        WorkerRegistration(self)
    }

    #[inline]
    fn is_boosted(&self) -> bool {
        self.boosted.load(Acquire)
    }

    #[inline]
    fn begin_recording(&self) -> u64 {
        let ep = self.epoch.fetch_add(1, SeqCst) + 1;
        debug_assert!(ep & 1 == 1);
        ep
    }

    #[inline]
    fn end_recording(&self, expected_epoch: u64) {
        let prev = self.epoch.fetch_add(1, SeqCst);
        debug_assert_eq!(prev, expected_epoch);
        if self.boosted.load(Acquire) {
            self.ensure_normal();
        }
    }

    fn boost_if_epoch(&self, expected_epoch: u64, is_self: bool) {
        if self.epoch.load(SeqCst) != expected_epoch || self.boosted.load(Acquire) {
            return;
        }
        let mut ctrl = held(&self.ctrl);
        if self.epoch.load(SeqCst) != expected_epoch || ctrl.boosted {
            return;
        }
        if set_thread_priority_os(ctrl.handle, is_self, true) {
            ctrl.boosted = true;
            self.boosted.store(true, Release);
        }
    }

    fn ensure_normal(&self) {
        if !self.boosted.load(Acquire) {
            return;
        }
        let mut ctrl = held(&self.ctrl);
        if ctrl.boosted {
            let _ = set_thread_priority_os(ctrl.handle, true, false);
            ctrl.boosted = false;
            self.boosted.store(false, Release);
        }
    }
}

static WORKER_SLOTS: [WorkerSlot; 16] = [const { WorkerSlot::new() }; 16];

struct OwnerGuard<'a> {
    owner: &'a AtomicU64,
    worker: &'a WorkerSlot,
    token: u64,
    epoch: u64,
}

impl Drop for OwnerGuard<'_> {
    fn drop(&mut self) {
        let _ = self.owner.compare_exchange(self.token, 0, AcqRel, Relaxed);
        self.worker.end_recording(self.epoch);
    }
}

struct SubmittingGuard;

impl Drop for SubmittingGuard {
    fn drop(&mut self) {
        SUBMITTING.fetch_sub(1, Release);
    }
}

fn handoff(ready: &mut VecDeque<Arc<Recording>>, current: &Arc<Recording>) -> Option<Arc<Recording>> {
    let pos = ready
        .iter()
        .position(|r| r.required.load(Acquire) || r.critical.load(Acquire) != 0)?;
    let next = ready.remove(pos)?;
    ready.push_back(Arc::clone(current));
    Some(next)
}

/// Translating threads with a lock of their own of each table ([`LOCKS`]);
/// more share the last.
const MOST_THREADS: usize = 32;

fn parse_defer_flag(asked: Option<&str>) -> (bool, bool) {
    let auto = asked == Some("auto");
    let enabled = !matches!(asked, Some("0" | "off" | "false" | "no"));
    (enabled, auto)
}

/// Whether list calls are only written down (`LARP_DEFER_LISTS=1`, with a
/// host device).
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let asked = std::env::var("LARP_DEFER_LISTS").ok().map(|v| v.trim().to_ascii_lowercase());
        let (enabled, auto) = parse_defer_flag(asked.as_deref());
        if !enabled {
            return false;
        }
        // Asked for but no host device yet: said, so a tester does not take a run without it
        // for one with it (jfm1894 on #3863; every caller today comes after the device).
        if crate::host::host().is_none() {
            tracing::warn!(asked = asked.as_deref(), "LARP_DEFER_LISTS asked for before the host device was made: off for this run");
            return false;
        }
        let _ = AUTO.set(auto);
        start();
        true
    })
}

mod adapt;
mod compare;

/// `LARP_DEFER_LISTS=auto` ([`adapt`]).
static AUTO: OnceLock<bool> = OnceLock::new();
/// Whether threads of ours translate what is handed over now (always with
/// `LARP_DEFER_LISTS=1`; as [`adapt`] decides with `auto`).
static DEFERRING: AtomicBool = AtomicBool::new(true);
static ADAPT: Mutex<Option<adapt::Adapt>> = Mutex::new(None);

fn deferring() -> bool {
    DEFERRING.load(Relaxed)
}

/// A frame the title presented (`crate::host`'s meter): with
/// `LARP_DEFER_LISTS=auto`, tells [`adapt`], which may switch who translates.
pub(crate) fn frame(now: std::time::Instant) {
    if let Some(counts) = compare::counts() {
        compare_frame(now, counts);
        return;
    }
    if !AUTO.get().copied().unwrap_or(false) {
        return;
    }
    let mut adapt = held(&ADAPT);
    let adapt = adapt.get_or_insert_with(|| {
        tracing::info!("deferred lists (auto): trying threads of ours and the title's own in turn");
        adapt::Adapt::new(now)
    });
    let verdict = adapt.frame(now, crate::draw::drawn());
    DEFERRING.store(adapt.defer(), Relaxed);
    if let Some(v) = verdict {
        tracing::info!(
            ours = v.defer,
            pairs = v.pairs,
            ours_better_in = v.wins,
            score_ours_over_titles = format_args!("{:.3}", v.ratio),
            "deferred lists (auto): {} translate for the next {} s",
            if v.defer { "threads of ours" } else { "the title's threads" },
            adapt::HOLD.as_secs(),
        );
    }
}

/// `LARP_THIN_COMPARE`: changes how many threads translate when a turn ends,
/// and logs the turn.
fn compare_frame(now: std::time::Instant, counts: [usize; 2]) {
    static TURNS: Mutex<Option<compare::Turns>> = Mutex::new(None);
    let mut turns = held(&TURNS);
    let first = turns.is_none();
    let turns = turns.get_or_insert_with(|| compare::Turns::new(counts, now));
    let before = turns.threads();
    if let Some(t) = turns.frame(now, crate::draw::drawn()) {
        tracing::info!(
            threads = t.threads,
            frames = t.frames,
            draws_per_frame = t.draws_per_frame,
            mean_us = t.mean_us,
            median_us = t.median_us,
            p95_us = t.p95_us,
            over_60ms = t.over_60ms,
            "larp_thin_turn_v1"
        );
    }
    let threads = turns.threads();
    if first || threads != before {
        // Under the lock the threads wait with, so none misses the change.
        let _ready = held(&READY);
        compare::set_active(threads);
        PARKED.notify_all();
    }
}

fn held<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    let _timer = meter::wave7::span(3, meter::wave7::options().locks && meter::wave7::sample(1));
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Calls COM `IUnknown::AddRef` (vtable slot 1) on a non-null object pointer.
///
/// # Safety
/// `ptr` must be null or point to a live COM `Object` whose vtable slot 1 is `AddRef`.
#[inline]
unsafe fn com_add_ref(ptr: This) {
    if ptr.is_null() {
        return;
    }
    // SAFETY: every console/host COM object starts with a vtable pointer whose
    // slot 1 is `extern "system" fn(This) -> u32` (`AddRef`).
    let vtable = unsafe { (*ptr).table() };
    let add_ref: extern "system" fn(This) -> u32 = unsafe { std::mem::transmute(*vtable.add(1)) };
    add_ref(ptr);
}

/// Calls COM `IUnknown::Release` (vtable slot 2) on a non-null object pointer.
///
/// # Safety
/// `ptr` must match a prior [`com_add_ref`] call on a live COM `Object`.
#[inline]
unsafe fn com_release(ptr: This) {
    if ptr.is_null() {
        return;
    }
    let vtable = unsafe { (*ptr).table() };
    let release: extern "system" fn(This) -> u32 = unsafe { std::mem::transmute(*vtable.add(2)) };
    release(ptr);
}

fn release_refs(refs: Vec<usize>) {
    for ptr in refs {
        // SAFETY: every entry came from `Front::retain`, which called `com_add_ref`.
        unsafe { com_release(ptr as This) };
    }
}

/// What a title list keeps: the recording being written and its words not
/// handed over yet.
#[inline]
fn dedup_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_THIN_DEDUP").as_deref() != Ok("0"))
}

#[inline]
fn batch_lock_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_THIN_BATCH_LOCK").as_deref() != Ok("0"))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RootShadow {
    Unknown,
    /// Transient table filled via `tablefill::noted` (guaranteed `Described::Transient`).
    TransientTable(u64),
    View(u64, u64),
}

struct CaptureShadow {
    pipeline: Option<usize>,
    quad_mask: Option<u64>,
    topology: Option<u32>,
    stencil_ref: Option<u32>,
    depth_bounds: Option<(u32, u32)>,
    blend_factor: Option<[u32; 4]>,
    viewports_len: u8,
    viewports: [[u32; 6]; 4],
    scissors_len: u8,
    scissors: [[i32; 4]; 4],
    heaps_len: u8,
    heaps: [usize; 2],
    index_buffer: Option<Option<IndexView>>,
    vertex_valid: u32,
    vertex: [VertexView; 32],
    roots: [[RootShadow; 32]; 2],
}

impl Default for CaptureShadow {
    fn default() -> Self {
        Self {
            pipeline: None,
            quad_mask: None,
            topology: None,
            stencil_ref: None,
            depth_bounds: None,
            blend_factor: None,
            viewports_len: 0,
            viewports: [[0; 6]; 4],
            scissors_len: 0,
            scissors: [[0; 4]; 4],
            heaps_len: 0,
            heaps: [0; 2],
            index_buffer: None,
            vertex_valid: 0,
            vertex: [VertexView::default(); 32],
            roots: [[RootShadow::Unknown; 32]; 2],
        }
    }
}

impl CaptureShadow {
    fn clear(&mut self) {
        *self = Self::default();
    }
}

pub(super) struct Front {
    recording: Option<Arc<Recording>>,
    words: Vec<u64>,
    /// COM objects (`Pipeline`, `Resource`, `Heap`, `Signature`, ...) referenced
    /// by `words` that have been `AddRef`d on the title thread and will move
    /// into [`Recording`]'s `inner.refs` at [`Self::hand_over`].
    refs: Vec<usize>,
    /// 64-slot direct-mapped COM pointer dedup table for the lifetime of the
    /// current `Recording` (cleared only in `leave()`/`begin()`, never on `hand_over()`).
    retained_set: [usize; 64],
    shadow: CaptureShadow,
    closed: bool,
    submitted: bool,
    /// Blocks [`allocate_upload`] handed out while nothing was recorded (the
    /// list closed): kept until the next reset, as without the deferral.
    unrecorded: Vec<Vec<u8>>,
}

impl Default for Front {
    fn default() -> Self {
        Self {
            recording: None,
            words: Vec::new(),
            refs: Vec::new(),
            retained_set: [0; 64],
            shadow: CaptureShadow::default(),
            closed: false,
            submitted: false,
            unrecorded: Vec::new(),
        }
    }
}

impl Drop for Front {
    fn drop(&mut self) {
        self.leave();
    }
}

#[inline]
fn early_handover_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("LARP_THIN_EARLY_HANDOVER")
            .ok()
            .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
    })
}

impl Front {
    /// Pins a COM object pointer (`Pipeline`, `Resource`, `Heap`, `Signature`, ...)
    /// until this recording finishes translating or drops, preventing UAF on
    /// `larp-list-*` translator threads if the title frees the object early.
    #[inline]
    fn retain(&mut self, ptr: This) {
        if self.closed || self.recording.is_none() || ptr.is_null() {
            return;
        }
        let addr = ptr as usize;
        let slot = (addr.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 58) as usize;
        if self.retained_set[slot] == addr {
            return;
        }
        // SAFETY: title is actively passing this COM pointer into a list call.
        unsafe { com_add_ref(ptr) };
        self.refs.push(addr);
        self.retained_set[slot] = addr;
    }

    /// Lets go of the recording there is: one never submitted is not run
    /// any further (its calls are passed over).
    fn leave(&mut self) {
        if let Some(recording) = self.recording.take()
            && !self.submitted
        {
            recording.abandoned.store(true, Release);
        }
        drain_upload_ops(&self.words);
        self.words.clear();
        if !self.unrecorded.is_empty() {
            recycle_uploads(std::mem::take(&mut self.unrecorded));
        }
        self.retained_set = [0; 64];
        self.shadow.clear();
        if !self.refs.is_empty() {
            let refs = std::mem::take(&mut self.refs);
            release_refs(refs);
        }
    }

    /// Begins a recording, with `pipeline` bound.
    pub(super) fn begin(&mut self, kind: u32, pipeline: This) {
        self.leave();
        if self.words.capacity() < chunk() + 256 {
            self.words = take_word_buf();
        }
        let recording = Arc::new(Recording::new(kind));
        self.recording = Some(recording);
        if !self.unrecorded.is_empty() {
            recycle_uploads(std::mem::take(&mut self.unrecorded));
        }
        self.closed = false;
        self.submitted = false;
        self.shadow.pipeline = Some(pipeline as usize);
        self.retain(pipeline);
        self.put(RESET, &[pipeline as u64]);
    }

    #[inline]
    fn put(&mut self, op: u64, args: &[u64]) {
        if self.closed || self.recording.is_none() {
            return;
        }
        let need = 1 + args.len();
        let len = self.words.len();
        if self.words.capacity() - len < need {
            self.words.reserve(need.max(chunk() + 256));
        }
        // SAFETY: capacity >= len + need verified above.
        unsafe {
            let dst = self.words.as_mut_ptr().add(len);
            dst.write(op | (args.len() as u64) << 16);
            std::ptr::copy_nonoverlapping(args.as_ptr(), dst.add(1), args.len());
            self.words.set_len(len + need);
        }
        if len + need >= chunk() {
            self.hand_over();
        }
    }

    /// [`Self::put`] of some words and then the bytes of some things.
    fn put_with(&mut self, op: u64, args: &[u64], blobs: &[&[u8]]) {
        if self.closed || self.recording.is_none() {
            return;
        }
        let blob_words: usize = blobs.iter().map(|b| b.len().div_ceil(8)).sum();
        let need = 1 + args.len() + blob_words;
        let at = self.words.len();
        if self.words.capacity() - at < need {
            self.words.reserve(need.max(chunk() + 256));
        }
        self.words.push(op | ((args.len() + blob_words) as u64) << 16);
        self.words.extend_from_slice(args);
        for blob in blobs {
            let from = self.words.len();
            let wlen = blob.len().div_ceil(8);
            self.words.resize(from + wlen, 0);
            // SAFETY: resized room for `blob.len()` bytes.
            unsafe {
                std::ptr::copy_nonoverlapping(blob.as_ptr(), self.words.as_mut_ptr().add(from).cast(), blob.len());
            }
        }
        if self.words.len() >= chunk() {
            self.hand_over();
        }
    }

    fn hand_over(&mut self) {
        let Some(recording) = &self.recording else { return };
        if self.words.is_empty() {
            return;
        }
        let fresh = take_word_buf();
        let words = std::mem::replace(&mut self.words, fresh);
        recording.handed.fetch_add(1, Release);
        let schedule = {
            let mut inner = held(&recording.inner);
            let queued = if w4::options().profile { Some(std::time::Instant::now()) } else { meter::stamp() };
            inner.chunks.push_back((words, queued));
            if !self.refs.is_empty() {
                inner.refs.append(&mut self.refs);
            }
            !std::mem::replace(&mut inner.scheduled, true)
        };
        if !schedule {
            return;
        }
        if !deferring() && !REWRITING.get() {
            recording.clone().run_guarded();
            return;
        }
        let should_wake = {
            let mut ready = held(&READY);
            enqueue(&mut ready, recording);
            !wake_coalesce_on() || IDLE_WORKERS.load(Relaxed) > 0
        };
        if should_wake {
            WORK.notify_one();
        }
    }

    fn close(&mut self) {
        if self.closed {
            return;
        }
        self.put(CLOSE, &[]);
        self.closed = true;
        if merge_submit_lists_on()
            && self.recording.as_ref().is_some_and(|r| r.handed.load(Acquire) == 0)
            && !self.words.is_empty()
            && (!early_handover_on() || self.words.len() < 256)
        {
            return;
        }
        self.hand_over();
    }
}

/// Streams' memory to use again.
static WORDS: Mutex<Pool> = Mutex::new(Pool::new());

/// The most bytes of streams [`WORDS`] keeps: a stream is usually made with
/// `chunk() + 256` words (5 KiB), so 1,024 of them are 5 MiB. Without a
/// ceiling in bytes, 1,024 streams grown to `16 * CHUNK` words would be kept
/// for good (48 MiB).
const POOL_BYTES: usize = 16 << 20;

/// Streams kept to use again, at most 1,024 and [`POOL_BYTES`].
struct Pool {
    streams: Vec<Vec<u64>>,
    bytes: usize,
}

impl Pool {
    const fn new() -> Self {
        Pool { streams: Vec::new(), bytes: 0 }
    }

    fn take(&mut self) -> Option<Vec<u64>> {
        let s = self.streams.pop()?;
        self.bytes -= s.capacity() * 8;
        Some(s)
    }

    /// Keeps `s` if it fits; else it is freed.
    fn keep(&mut self, mut s: Vec<u64>) {
        let bytes = s.capacity() * 8;
        if self.streams.len() < 1024 && s.capacity() <= 16 * CHUNK && self.bytes + bytes <= POOL_BYTES {
            s.clear();
            self.bytes += bytes;
            self.streams.push(s);
        }
    }
}

/// Thread-local word-buffer cache so recording & translator threads recycle
/// 384-word chunks without hitting the global `WORDS` mutex on every hand-over.
const TLS_WORDS_MAX: usize = 8;
const TLS_WORDS_BATCH: usize = 4;

thread_local! {
    static TLS_WORDS: std::cell::RefCell<Vec<Vec<u64>>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn take_word_buf() -> Vec<u64> {
    if let Ok(Some(buf)) = TLS_WORDS.try_with(|c| c.borrow_mut().pop()) {
        return buf;
    }
    let mut pulled = [const { None }; TLS_WORDS_BATCH];
    let mut n = 0;
    {
        let mut pool = held(&WORDS);
        while n < TLS_WORDS_BATCH {
            if let Some(s) = pool.take() {
                pulled[n] = Some(s);
                n += 1;
            } else {
                break;
            }
        }
    }
    if n == 0 {
        return Vec::with_capacity(chunk() + 256);
    }
    let first = pulled[0].take().unwrap();
    if n > 1 {
        let _ = TLS_WORDS.try_with(|c| {
            let mut local = c.borrow_mut();
            for slot in &mut pulled[1..n] {
                if let Some(s) = slot.take() {
                    local.push(s);
                }
            }
        });
    }
    first
}

fn give_back(streams: Vec<Vec<u64>>) {
    if streams.is_empty() {
        return;
    }
    let mut spill = Vec::new();
    let kept_local = TLS_WORDS.try_with(|c| {
        let mut local = c.borrow_mut();
        for mut s in streams {
            if s.capacity() <= 16 * CHUNK && local.len() < TLS_WORDS_MAX {
                s.clear();
                local.push(s);
            } else {
                spill.push(s);
            }
        }
    });
    if kept_local.is_err() || !spill.is_empty() {
        let mut words = held(&WORDS);
        for s in spill {
            words.keep(s);
        }
    }
}

/// Recordings with words to translate, waiting for a thread.
static READY: Mutex<VecDeque<Arc<Recording>>> = Mutex::new(VecDeque::new());
static WORK: Condvar = Condvar::new();
/// Where the threads whose turn it is not wait (`LARP_THIN_COMPARE`).
static PARKED: Condvar = Condvar::new();
static ARRIVALS: AtomicU64 = AtomicU64::new(0);
/// Number of `larp-list-*` workers currently sleeping in `WORK.wait()` (mutated only under `READY`).
static IDLE_WORKERS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

fn enqueue(ready: &mut VecDeque<Arc<Recording>>, rec: &Arc<Recording>) {
    if w4::options().profile { rec.enqueued.store(w4::now(), Relaxed); }
    ready.push_back(rec.clone());
    if w4::options().wait { ARRIVALS.fetch_add(1, Release); }
}

// Serve the oldest entry after seven priority bypasses, even under continuous
// submission. Never change the order of the chunks inside an individual list.
fn pick(ready: &mut VecDeque<Arc<Recording>>, streak: &mut u8, priority: bool) -> Option<Arc<Recording>> {
    if !priority || ready.is_empty() { return ready.pop_front(); }
    if *streak >= 7 {
        *streak = 0;
        w4::add(SHARD.get(), w4::FAIR, 1);
        return ready.pop_front();
    }
    let mut pos = ready.iter().position(|rec| rec.critical.load(Acquire) != 0).unwrap_or(0);
    if meter::wave9::options().cost && ready.len() > 1 && ready[pos].critical.load(Acquire) != 0 {
        let mut best = 0;
        let first = pos;
        for (i, r) in ready.iter().enumerate().skip(first).take(8) {
            if r.critical.load(Acquire) == 0 { continue; }
            let n = r.handed.load(Acquire).saturating_sub(r.translated.load(Acquire));
            let score = meter::wave9::score(n, r.estimate_ns.load(Relaxed));
            if score > best { pos = i; best = score; }
        }
        meter::wave9::note(if pos == first { 15 } else { 16 });
    }
    // Critical timestamps use the same monotonic origin. Retain cost ranking on ties.
    if meter::wave12::options().oldest && w4::options().profile && ready.len() > 1 {
        let mut stamp = ready[pos].critical.load(Acquire);
        let prior = pos;
        if stamp != 0 {
            for (i, rec) in ready.iter().enumerate().take(16) {
                let age = rec.critical.load(Acquire);
                if age != 0 && age < stamp { stamp = age; pos = i; }
            }
            if prior != pos { meter::wave12::add(4, 1); }
        }
    }
    if pos == 0 {
        *streak = 0;
    } else {
        *streak += 1;
        w4::add(SHARD.get(), w4::PRIORITIZED, 1);
    }
    ready.remove(pos)
}

fn should_yield(burst: usize, critical: bool, waiting: bool, competing: bool) -> bool {
    burst >= 8 && !critical && !waiting && competing
}


/// Lists of ours no recording uses.
static BACKS: Mutex<Vec<usize>> = Mutex::new(Vec::new());

const TLS_BACKS_MAX: usize = 4;
thread_local! {
    static TLS_BACKS: std::cell::RefCell<Vec<usize>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// A title list's calls, handed over in chunks, and the list of ours they
/// are made on.
pub(crate) struct Recording {
    estimate_ns: AtomicU64,
    critical: AtomicU64,
    enqueued: AtomicU64,
    required: AtomicBool,
    owner: AtomicU64,
    kind: u32,
    inner: Mutex<Inner>,
    /// Translated to its end.
    done: AtomicBool,
    /// Number of threads currently waiting on [`Self::moved`]; avoids calling
    /// `Condvar::notify_all()` on every chunk when no submitter is waiting.
    waiters: std::sync::atomic::AtomicU32,
    /// Mirror of `inner.back` for lock-free reads once created.
    back_ptr: std::sync::atomic::AtomicUsize,
    /// Told when chunks are translated and when it is done.
    moved: Condvar,
    /// Only submitted lists use this channel. Partial readers still use moved.
    finished: Condvar,
    abandoned: AtomicBool,
    /// Chunks handed over, and translated.
    handed: AtomicU64,
    translated: AtomicU64,
}

#[derive(Default)]
struct Inner {
    chunks: VecDeque<(Vec<u64>, Option<std::time::Instant>)>,
    finish_waiters: usize,
    completed_at: Option<std::time::Instant>,
    /// Streams translated (commands may name places in them until the end).
    kept: Vec<Vec<u64>>,
    /// COM objects (`This`) pinned via `AddRef` for the duration of this
    /// recording; released after `CLOSE` finishes translating or on `Drop`.
    refs: Vec<usize>,
    /// It is among [`READY`] or being translated.
    scheduled: bool,
    /// The list of ours (0: none yet).
    back: usize,
    /// That list was closed by the stream.
    closed: bool,
}

impl Recording {
    fn new(kind: u32) -> Self {
        Recording {
            estimate_ns: AtomicU64::new(0),
            critical: AtomicU64::new(0),
            enqueued: AtomicU64::new(0),
            required: AtomicBool::new(false),
            owner: AtomicU64::new(0),
            kind,
            inner: Mutex::default(),
            done: AtomicBool::new(false),
            waiters: std::sync::atomic::AtomicU32::new(0),
            back_ptr: std::sync::atomic::AtomicUsize::new(0),
            moved: Condvar::new(),
            finished: Condvar::new(),
            abandoned: AtomicBool::new(false),
            handed: AtomicU64::new(0),
            translated: AtomicU64::new(0),
        }
    }

    fn done(&self) -> bool {
        self.done.load(Acquire)
    }

    /// The list of ours it went to (null: none yet).
    fn back(&self) -> This {
        let p = self.back_ptr.load(Acquire);
        if p != 0 {
            return p as This;
        }
        held(&self.inner).back as This
    }

    /// Takes it out of [`READY`] if no thread has taken it yet: the caller
    /// translates it ([`Self::run`]).
    fn claim(self: &Arc<Self>) -> bool {
        let mut ready = held(&READY);
        match ready.iter().position(|r| Arc::ptr_eq(r, self)) {
            Some(i) => {
                ready.remove(i);
                true
            }
            None => false,
        }
    }

    /// Waits until the chunks handed over so far are translated (and with
    /// `whole`, until it is done); translates it here if no thread of ours
    /// has taken it.
    fn wait(self: &Arc<Self>, whole: bool) {
        let target = self.handed.load(Acquire);
        loop {
            let finished = if whole { self.done() } else { self.translated.load(Acquire) >= target };
            if finished {
                return;
            }
            if self.claim() {
                self.run_guarded();
                continue;
            }
            let inner = held(&self.inner);
            let finished = if whole { self.done() } else { self.translated.load(Acquire) >= target };
            if finished {
                return;
            }
            self.waiters.fetch_add(1, AcqRel);
            // (Timed: a chunk handed after the check is told too, but a
            // claim of ours races the thread that takes it.)
            let res = self.moved.wait_timeout(inner, std::time::Duration::from_millis(2));
            self.waiters.fetch_sub(1, Release);
            drop(res);
        }
    }

    // Registration and publication use the same mutex. A late submitter
    // observes done under the lock instead of missing its notification.
    fn publish_done(&self, mut inner: std::sync::MutexGuard<'_, Inner>) {
        let wake = inner.finish_waiters != 0;
        let single = inner.finish_waiters == 1 && meter::wave11::options().wake;
        if wake || self.waiters.load(Acquire) != 0 { inner.completed_at = meter::stamp(); }
        self.done.store(true, Release);
        drop(inner);
        if single {
            self.finished.notify_one();
            meter::wave11::add(1, 1);
        } else if wake { self.finished.notify_all(); }
    }

    fn run_guarded(self: &Arc<Self>) {
        let _ = self.run_guarded_worker(None);
    }

    fn run_guarded_worker(self: &Arc<Self>, slot: Option<usize>) -> Option<Arc<Self>> {
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.run_inner(slot))) {
            Ok(next) => next,
            Err(_) => crate::host::fail(format_args!("a thread that translates lists panicked")),
        }
    }

    /// Translates what there is. Combines recording the previous chunk's
    /// completion with popping the next chunk under a single `self.inner` lock.
    fn run_inner(self: &Arc<Self>, slot: Option<usize>) -> Option<Arc<Self>> {
        let cfg = w4::options();
        let worker = TRANSLATOR.get();
        let demand_prio = thin_demand_on() && worker;
        let active_epoch = if demand_prio {
            slot.filter(|&s| s < WORKER_SLOTS.len()).map(|s| (s, WORKER_SLOTS[s].begin_recording()))
        } else {
            None
        };
        let _owner_guard = active_epoch.map(|(s, ep)| {
            let token = pack_owner(s, ep);
            self.owner.store(token, Release);
            OwnerGuard {
                owner: &self.owner,
                worker: &WORKER_SLOTS[s],
                token,
                epoch: ep,
            }
        });
        if demand_prio
            && let Some((s, ep)) = active_epoch
            && self.required.load(Acquire)
            && SUBMITTING.load(Acquire) != 0
        {
            WORKER_SLOTS[s].boost_if_epoch(ep, true);
        }
        let mut completed = 0usize;
        let mut burst = 0;
        let mut previous = None;
        let mut prev: Option<(Vec<u64>, bool)> = None;
        let mut back: This = std::ptr::null();
        loop {
            let (chunk, wake_done) = {
                let mut inner = held(&self.inner);
                if let Some((done_chunk, closed)) = prev.take() {
                    completed += 1;
                    inner.kept.push(done_chunk);
                    self.translated.fetch_add(1, Release);
                    let wake = self.waiters.load(Acquire) != 0;
                    if closed {
                        inner.closed = true;
                        let kept = std::mem::take(&mut inner.kept);
                        let next_chunk = inner.chunks.pop_front();
                        let refs = if next_chunk.is_none() {
                            inner.scheduled = false;
                            std::mem::take(&mut inner.refs)
                        } else {
                            Vec::new()
                        };
                        self.publish_done(inner);
                        give_back(kept);
                        if !refs.is_empty() {
                            release_refs(refs);
                        }
                        if wake {
                            self.moved.notify_all();
                        }
                        let Some(next_chunk) = next_chunk else {
                            return None;
                        };
                        (next_chunk, false)
                    } else {
                        if demand_prio
                            && SUBMITTING.load(Acquire) != 0
                            && completed.is_multiple_of(WORKER_QUANTUM)
                            && !self.required.load(Acquire)
                            && !inner.chunks.is_empty()
                            && !wake
                            && let Ok(mut ready) = READY.try_lock()
                            && let Some(next) = handoff(&mut ready, self)
                        {
                            return Some(next);
                        }
                        // Only hand off at a translated boundary. Keep scheduled
                        // true and the next chunk intact. Never block on READY
                        // while holding inner or yield a synchronous caller.
                        if worker && burst >= 4 && !inner.chunks.is_empty() && (cfg.distribution || meter::wave12::options().redirect) {
                            let redirect = meter::wave12::options().redirect && meter::wave12::blocked();
                            let normal = cfg.distribution && burst >= 8;
                            if normal { burst = 0; }
                            if (normal || redirect) && let Ok(mut ready) = READY.try_lock()
                                && should_yield(8, self.critical.load(Acquire) != 0,
                                    wake || inner.finish_waiters != 0, !ready.is_empty())
                                && (normal || ready.iter().take(8).any(|r| r.critical.load(Acquire) != 0))
                            {
                                if !normal { meter::wave12::add(3, 1); }
                                enqueue(&mut ready, self);
                                let should_wake = !wake_coalesce_on() || IDLE_WORKERS.load(Relaxed) > 0;
                                drop(inner);
                                drop(ready);
                                w4::add(SHARD.get(), w4::YIELDS, 1);
                                if should_wake {
                                    WORK.notify_one();
                                }
                                return None;
                            }
                        }
                        let next_chunk = inner.chunks.pop_front();
                        if next_chunk.is_none() {
                            inner.scheduled = false;
                            drop(inner);
                            if wake {
                                self.moved.notify_all();
                            }
                            return None;
                        }
                        (next_chunk.unwrap(), wake)
                    }
                } else {
                    let Some(chunk) = inner.chunks.pop_front() else {
                        inner.scheduled = false;
                        let wake = self.waiters.load(Acquire) != 0;
                        drop(inner);
                        if wake {
                            self.moved.notify_all();
                        }
                        return None;
                    };
                    if inner.back == 0 {
                        let b = back_list(self.kind) as usize;
                        inner.back = b;
                        self.back_ptr.store(b, Release);
                    }
                    back = inner.back as This;
                    (chunk, false)
                }
            };
            if wake_done {
                self.moved.notify_all();
            }
            if demand_prio && let Some((s, ep)) = active_epoch {
                let slot = &WORKER_SLOTS[s];
                let required = self.required.load(Acquire);
                let waiting = self.waiters.load(Acquire) != 0;
                if slot.is_boosted() {
                    if !required && !waiting && SUBMITTING.load(Acquire) == 0 {
                        slot.ensure_normal();
                    }
                } else if waiting || (required && SUBMITTING.load(Acquire) != 0) {
                    slot.boost_if_epoch(ep, true);
                }
            }
            // (A global table is read under [`reading`], at each draw.)
            let (chunk, queued) = chunk;
            let started = queued.filter(|_| worker).map(|_| std::time::Instant::now());
            let w9 = meter::wave9::options();
            let stalls = meter::wave6::options().stalls;
            let chunk_timer = (stalls || w9.cost || w9.profile).then(std::time::Instant::now);
            let chunk8 = meter::wave8::begin(SHARD.get(), worker);
            let chunk7 = meter::wave7::begin(SHARD.get(), worker);
            let (_calls, closed) = translate(back, &chunk, &self.abandoned);
            drop(chunk7);
            drop(chunk8);
            if let Some(begin) = chunk_timer {
                let ns = begin.elapsed().as_nanos() as u64;
                if w9.cost {
                    self.estimate_ns.store(meter::wave9::smooth(self.estimate_ns.load(Relaxed), ns), Relaxed);
                }
                if w9.profile { meter::wave9::tail(ns); }
                if stalls { meter::wave6::chunk(begin, SHARD.get(), worker, _calls, chunk.len()); }
            }
            burst += 1;
            if let (Some(start), Some(enqueued)) = (started, queued) {
                let end = std::time::Instant::now();
                let duration = end.duration_since(start).as_nanos() as u64;
                if meter::enabled() {
                    meter::chunk(SHARD.get(), start.duration_since(enqueued).as_nanos() as u64, duration);
                }
                if cfg.profile {
                    w4::chunk(SHARD.get(), enqueued, start, previous, duration, self.translated.load(Relaxed) + 1);
                    previous = Some(end);
                }
            }
            prev = Some((chunk, closed));
        }
    }
}

#[test]
fn lifecycle_front_reuse_only_abandons_unsubmitted_work() {
    let mut front = Front::default();
    for submitted in [false, true, true, false] {
        front.begin(0, std::ptr::null());
        let old = front.recording.as_ref().unwrap().clone();
        front.submitted = submitted;
        front.begin(1, std::ptr::null());
        let next = front.recording.as_ref().unwrap();
        assert!(!Arc::ptr_eq(&old, next));
        assert_eq!(old.abandoned.load(Acquire), !submitted);
        assert!(!next.abandoned.load(Acquire));
        assert!(!front.submitted);
        assert_eq!(front.words.len(), 2);
        assert_eq!(front.words[0] & 0xffff, RESET);
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        let inner = self.inner.get_mut().unwrap_or_else(|e| e.into_inner());
        for (words, _) in &inner.chunks {
            drain_upload_ops(words);
        }
        for words in &inner.kept {
            drain_upload_ops(words);
        }
        give_back(inner.chunks.drain(..).map(|(words, _)| words).chain(std::mem::take(&mut inner.kept)).collect());
        if inner.back != 0 {
            if !inner.closed {
                // Left in the middle.
                super::close(inner.back as This);
            }
            if let Some(fg) = super::recording_inputs(inner.back as This) {
                fg.discard();
            }
            const BACKS_MOST: usize = 256;
            let pushed_tls = TLS_BACKS
                .try_with(|c| {
                    let mut local = c.borrow_mut();
                    if local.len() < TLS_BACKS_MAX {
                        local.push(inner.back);
                        true
                    } else {
                        false
                    }
                })
                .unwrap_or(false);
            if !pushed_tls {
                let keep = {
                    let mut backs = held(&BACKS);
                    (backs.len() < BACKS_MOST).then(|| backs.push(inner.back)).is_some()
                };
                if !keep {
                    // SAFETY: `back_list` made it with `Box::into_raw`; nobody uses it.
                    unsafe { drop(Box::from_raw(inner.back as *mut List)) };
                }
            }
        }
        let refs = std::mem::take(&mut inner.refs);
        if !refs.is_empty() {
            release_refs(refs);
        }
    }
}

/// A list of ours, closed (opened by its stream's first call, a reset).
fn back_list(kind: u32) -> This {
    if let Ok(Some(back)) = TLS_BACKS.try_with(|c| c.borrow_mut().pop()) {
        // SAFETY: a list of ours nobody uses.
        unsafe { (*(back as *mut List)).kind = kind };
        return back as This;
    }
    if let Some(back) = held(&BACKS).pop() {
        // SAFETY: a list of ours nobody uses.
        unsafe { (*(back as *mut List)).kind = kind };
        return back as This;
    }
    Box::into_raw(super::back_list_boxed(kind)).cast_const().cast()
}

thread_local! {
    /// This thread is one of ours that translates.
    static TRANSLATOR: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn default_threads_for_cpus(cpus: usize) -> usize {
    match cpus {
        0..=12 => 2, // 6C/12T (e.g. i5-12400F): avoids core contention
        _ => 4,      // 8C/16T+: feeds GPU without pegging CPU to 99.9%
    }
}

fn threads() -> usize {
    if let Some([a, b]) = compare::counts() {
        return a.max(b);
    }
    let requested = std::env::var("LARP_THIN_THREADS");
    if let Ok(raw) = requested
        && let Ok(n) = raw.trim().parse::<usize>()
        && n >= 1
    {
        return n.min(MOST_THREADS);
    }
    let cpus = std::thread::available_parallelism().map_or(8, |n| n.get());
    default_threads_for_cpus(cpus)
}

fn start() {
    let n = threads();
    let cpus = std::thread::available_parallelism().map_or(12, |c| c.get());
    for i in 0..n {
        let ideal_cpu = if cpus <= 12 {
            const PRIMARY_CORES: [u32; 4] = [0, 2, 4, 6];
            Some(PRIMARY_CORES[i % PRIMARY_CORES.len()] % (cpus.max(1) as u32))
        } else {
            None
        };
        let worker = move || {
            if let Some(cpu) = ideal_cpu {
                use windows::Win32::System::Threading::{GetCurrentThread, SetThreadIdealProcessor};
                // SAFETY: sets a soft scheduling hint for this worker thread only.
                unsafe { SetThreadIdealProcessor(GetCurrentThread(), cpu) };
                tracing::info!(worker = i, cpus, ideal_cpu = cpu, "deferred lists: larp-list-* worker prefers primary physical core (SetThreadIdealProcessor)");
            }
            TRANSLATOR.set(true);
            SHARD.set(i.min(MOST_THREADS - 1));
            let slot = (i < WORKER_SLOTS.len()).then_some(i);
            let _reg = slot.map(|s| WORKER_SLOTS[s].register_current_thread());
            let cfg = w4::options();
            let mut streak = 0;
            loop {
                let mut idle_ns = 0;
                let (recording, depth) = {
                    let mut ready = held(&READY);
                    loop {
                        if compare::parked(i) {
                            // It may have taken a wake meant for a thread
                            // that translates: passed on before it parks.
                            if !ready.is_empty() {
                                WORK.notify_one();
                            }
                            ready = PARKED.wait(ready).unwrap_or_else(|e| e.into_inner());
                            continue;
                        }
                        if let Some(r) = pick(&mut ready, &mut streak, cfg.priority) {
                            break (r, ready.len() + 1);
                        }
                        let idle = if cfg.profile { Some(std::time::Instant::now()) } else { meter::stamp() };
                        IDLE_WORKERS.fetch_add(1, Relaxed);
                        ready = WORK.wait(ready).unwrap_or_else(|e| e.into_inner());
                        IDLE_WORKERS.fetch_sub(1, Relaxed);
                        if let Some(t) = idle { idle_ns += t.elapsed().as_nanos() as u64; }
                    }
                };
                if meter::enabled() { meter::dispatch(SHARD.get(), idle_ns, depth); }
                if cfg.profile {
                    w4::dispatch(i, recording.enqueued.load(Relaxed), recording.critical.load(Acquire),
                        recording.handed.load(Acquire).saturating_sub(recording.translated.load(Acquire)), idle_ns);
                }
                let mut next = recording.run_guarded_worker(slot);
                while let Some(rec) = next {
                    next = rec.run_guarded_worker(slot);
                }
            }
        };
        if let Err(e) = std::thread::Builder::new().name(format!("larp-list-{i}")).spawn(worker) {
            tracing::warn!(error = %e, "deferred lists: a thread less to translate them");
        }
    }
    tracing::info!(threads = n, "deferred lists: list calls are written down and translated by threads of ours (LARP_DEFER_LISTS=1, or auto: as tried)");
}

/// The front of a title list whose calls are written down.
fn front<'a>(this: This) -> &'a mut Front {
    // SAFETY: the title passes one of our lists; a list is recorded by one
    // thread at a time.
    unsafe { &mut (*this.cast_mut().cast::<List>()).thin }
}

/// Whether `this` is a title list whose calls are written down.
pub(crate) fn is_front(this: This) -> bool {
    if this.is_null() {
        return false;
    }
    // SAFETY: an object whose first field is its function table.
    let table = unsafe { this.cast::<*const ()>().read() };
    table == super::THIN_FUNCTIONS.0.as_ptr().cast() || table == super::NEWER_THIN_FUNCTIONS.0.as_ptr().cast()
}

/// The list of ours to use for `this` now, for a call made outside the
/// stream (a method not written down, an upscaler's or a ray tracing
/// build's recording): what was handed over before is translated first, so
/// the call takes its place in order. `this` itself if it is not a title
/// list written down; null if it has no recording.
pub(crate) fn for_external(this: This) -> This {
    if !is_front(this) {
        return this;
    }
    let front = front(this);
    front.shadow.clear();
    front.hand_over();
    let Some(recording) = front.recording.clone() else {
        return std::ptr::null();
    };
    recording.wait(false);
    recording.back()
}

/// The list a submission of `this` will name in its place ([`submitted`]):
/// the list of ours of its recording so far (no wait), else `this`.
pub(crate) fn submitted_as(this: This) -> This {
    if !is_front(this) {
        return this;
    }
    match &front(this).recording {
        Some(recording) => recording.back(),
        None => std::ptr::null(),
    }
}

/// A kicked batch of submitted command lists (`kick_submitted`): holds each
/// `Arc<Recording>` alive until its translated host `Back` list is detached.
pub(crate) struct SubmittedBatch {
    slots: Vec<SubmittedSlot>,
    has_direct: bool,
}

enum SubmittedSlot {
    Direct(usize),
    Recording(Arc<Recording>),
}

// SAFETY: `Recording` is `Send + Sync`, and `Direct(usize)` is only used when
// `!has_direct` is false (fallback path on the submit thread).
unsafe impl Send for SubmittedBatch {}

impl SubmittedBatch {
    pub(crate) fn has_direct(&self) -> bool {
        self.has_direct
    }

    pub(crate) fn len(&self) -> usize {
        self.slots.len()
    }

    /// Waits/steals until every `Recording` in this batch has finished
    /// translating and returns the host `Back` (and any direct) list pointers in
    /// exact submission order. Keeps `&mut self` (`Arc<Recording>`s) alive until
    /// the caller finishes detaching them.
    pub(crate) fn finish(&mut self) -> Vec<This> {
        crate::prep_meter::measure(crate::prep_meter::THIN, || self.finish_inner())
    }

    fn unfinished(&self) -> impl Iterator<Item = &Arc<Recording>> {
        self.slots.iter().filter_map(|slot| match slot {
            SubmittedSlot::Recording(r) if !r.done() => Some(r),
            _ => None,
        })
    }

    fn finish_inner(&self) -> Vec<This> {
        let cfg11 = meter::wave11::options();
        let started = cfg11.profile.then(std::time::Instant::now);
        let mut stats = meter::Completion::default();
        stats.events[meter::BATCHES] = 1;
        stats.events[meter::SLOTS] = self.slots.len() as u64;
        // Slots keep all recordings alive. No extra Arc owners or pending
        // allocation when workers have already finished the batch.
        let mut pending = stats.timed(meter::PENDING, || self.unfinished().collect::<Vec<_>>());
        let _submitting_guard = if thin_demand_on() && !pending.is_empty() {
            SUBMITTING.fetch_add(1, Release);
            for r in &pending {
                r.required.store(true, Release);
                if let Some((slot, ep)) = unpack_owner(r.owner.load(Acquire))
                    && slot < WORKER_SLOTS.len()
                {
                    WORKER_SLOTS[slot].boost_if_epoch(ep, false);
                }
            }
            Some(SubmittingGuard)
        } else {
            None
        };
        stats.events[meter::INCOMPLETE] = pending.len() as u64;
        stats.events[meter::FAST] = u64::from(pending.is_empty());
        let tail = if pending.is_empty() { None } else { meter::stamp() };
        let mut first = true;
        let cfg = w4::options();
        let mut retry = None;
        while let Some(&target) = pending.first() {
            // After a failed claim, no new recording can become claimable
            // without an enqueue. Skip at most one scan, never extend a wait.
            if let Some((epoch, prior)) = retry.take()
                && can_skip(epoch, ARRIVALS.load(Acquire), std::ptr::eq(prior, target.as_ref()), target.done())
            {
                w4::add(SHARD.get(), w4::SAVED, 1);
                meter::wave12::add(5, 1);
                wait_for_progress(target, &mut stats);
                stats.timed(meter::PENDING, || pending.retain(|r| !r.done()));
                continue;
            }
            let epoch = if cfg.wait { ARRIVALS.load(Acquire) } else { 0 };
            let claimed = {
                stats.events[meter::LOCKS] += 1;
                let mut ready = stats.timed(meter::READY_LOCK, || held(&READY));
                let action = if first && !cfg.priority { QueueAction::ClaimAndPromote } else { QueueAction::Claim };
                if cfg11.batch && action == QueueAction::Claim && pending.len() > 1 && !ready.is_empty() {
                    // Match the batch against a bounded ready prefix in one
                    // scan. Claim exactly one, leaving the rest for workers.
                    let hit = stats.timed(meter::SEARCH, || ready.iter().take(8).position(|r| {
                        !r.done() && pending.iter().take(16).any(|p| Arc::ptr_eq(r, p))
                    }));
                    stats.events[meter::SEARCHES] += 1;
                    if let Some(i) = hit {
                        meter::wave11::add(3, 1);
                        stats.timed(meter::PROMOTE, || ready.remove(i))
                    } else {
                        meter::wave11::add(4, 1);
                        order_pending(&mut ready, pending.iter().copied(), action, &mut stats)
                    }
                } else {
                    order_pending(&mut ready, pending.iter().copied(), action, &mut stats)
                }
            };
            first = false;
            if let Some(rec) = claimed {
                stats.events[meter::CLAIMS] += 1;
                stats.timed(meter::TRANSLATE_HERE, || rec.run_guarded());
            } else if wait_for_progress(target, &mut stats) && cfg.wait {
                retry = Some((epoch, Arc::as_ptr(target)));
            }
            stats.timed(meter::PENDING, || pending.retain(|r| !r.done()));
        }
        if let Some(t) = tail { stats.tail(t.elapsed().as_nanos() as u64); }
        let out = stats.timed(meter::COLLECT, || self.collect_lists());
        if let Some(t) = started {
            meter::wave11::batch(t, self.slots.len(), stats.events[meter::INCOMPLETE] as usize,
                stats.events[meter::CLAIMS], stats.events[meter::WAITS]);
        }
        stats.publish();
        out
    }

    fn collect_lists(&self) -> Vec<This> {
        let mut final_out = Vec::with_capacity(self.slots.len());
        for slot in &self.slots {
            match slot {
                SubmittedSlot::Direct(ptr) => final_out.push(*ptr as This),
                SubmittedSlot::Recording(recording) => {
                    let back = recording.back();
                    if !back.is_null() {
                        final_out.push(back);
                    }
                }
            }
        }
        final_out
    }
}

// Claim only work still owned by READY. On the first pass place the rest
// in a stable prefix for workers, without allocating or cloning in the lock.
// The suffix retains its original order, including non-batch recordings.
#[derive(Clone, Copy, PartialEq, Eq)]
enum QueueAction { Promote, ClaimAndPromote, Claim }

fn order_pending<'a>(
    ready: &mut VecDeque<Arc<Recording>>,
    pending: impl Iterator<Item = &'a Arc<Recording>>,
    action: QueueAction,
    stats: &mut meter::Completion,
) -> Option<Arc<Recording>> {
    let mut claimed = None;
    let mut prefix = 0;
    for rec in pending {
        if prefix == ready.len() {
            break;
        }
        if rec.done() {
            continue;
        }
        stats.events[meter::SEARCHES] += 1;
        let found = stats.timed(meter::SEARCH, || ready.range(prefix..).position(|r| Arc::ptr_eq(r, rec)));
        let Some(distance) = found else { continue };
        let pos = prefix + distance;
        if action != QueueAction::Promote && claimed.is_none() {
            claimed = stats.timed(meter::PROMOTE, || ready.remove(pos));
            if action == QueueAction::Claim {
                break;
            }
        } else {
            if pos != prefix {
                stats.events[meter::MOVES] += 1;
                stats.timed(meter::PROMOTE, || {
                    let item = ready.remove(pos).expect("matched ready entry");
                    ready.insert(prefix, item);
                });
            }
            prefix += 1;
        }
    }
    claimed
}

fn can_skip(epoch: u64, current: u64, same: bool, done: bool) -> bool {
    same && !done && epoch == current
}

fn wait_for_progress(target: &Recording, stats: &mut meter::Completion) -> bool {
    if target.done() { return false; }
    if meter::wave11::options().wake && meter::wave11::pause(|| target.done()) {
        meter::wave11::add(2, 1);
        return false;
    }
    let mut inner = stats.timed(meter::INNER_LOCK, || held(&target.inner));
    if target.done() { return false; }
    let before = target.translated.load(Acquire);
    let only_done = meter::completion_only();
    let signal = if only_done {
        inner.finish_waiters += 1;
        &target.finished
    } else {
        target.waiters.fetch_add(1, AcqRel);
        &target.moved
    };
    let start = meter::stamp();
    let blocked = meter::wave12::options().profile && meter::wave12::blocked();
    let (mut guard, timeout) = stats.timed(meter::WAIT, || {
        signal.wait_timeout(inner, std::time::Duration::from_millis(1))
            .unwrap_or_else(|e| e.into_inner())
    });
    let end = meter::stamp();
    if only_done {
        guard.finish_waiters -= 1;
    } else {
        target.waiters.fetch_sub(1, Release);
    }
    let completed = guard.completed_at;
    let advanced = timeout.timed_out() && !target.done() && target.translated.load(Acquire) != before;
    drop(guard);
    if advanced { w4::add(SHARD.get(), w4::PROGRESS, 1); }
    if let (Some(a), Some(b)) = (start, end) {
        let ns = b.duration_since(a).as_nanos() as u64;
        meter::wave12::add(if blocked { 6 } else { 7 }, ns);
        meter::wave12::add(if timeout.timed_out() { 8 } else { 9 }, 1);
        stats.wake(timeout.timed_out(), ns,
            completed.map(|c| b.duration_since(c).as_nanos() as u64));
    }
    stats.events[meter::WAITS] += 1;
    stats.events[meter::TIMEOUTS] += u64::from(timeout.timed_out());
    // Skip at most one redundant scan, guarded by target identity and ARRIVALS.
    let idle = meter::wave12::options().retry && timeout.timed_out() && !advanced && !target.done();
    if idle { meter::wave12::add(11, 1); }
    advanced || idle
}

/// `LARP_MERGE_SUBMIT_LISTS=0|off|false|no` disables coalescing consecutive
/// small thin-recorded lists onto a single host command list (default ON).
fn merge_submit_lists_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| meter::switch("LARP_MERGE_SUBMIT_LISTS", true))
}

const MERGE_MAX_DRAWS: usize = 64;

/// Scans `words` of an un-handed single-chunk `Front` (`handed == 0`).
/// Returns `Some(draw_count)` if it contains no wait, bottom-of-pipe write,
/// query, or sync op that requires a separate `HostList` boundary.
fn small_merge_draws(words: &[u64]) -> Option<usize> {
    let mut i = 0;
    let mut draws = 0usize;
    while i < words.len() {
        let head = words[i];
        let op = head & 0xffff;
        let argc = (head >> 16) as usize;
        if op == Plain::WAIT_VALUE as u64
            || op == Plain::WAIT_VALUE64 as u64
            || op == Plain::WRITE32 as u64
            || op == Plain::WRITE64 as u64
            || op == Plain::BEGIN_QUERY as u64
            || op == Plain::END_QUERY as u64
            || op == Plain::RESOLVE_QUERIES as u64
            || op == Plain::SYNC_CACHE as u64
            || op == Plain::SYNC_WAIT as u64
        {
            return None;
        }
        if category(op) == 0 {
            draws += 1;
            if draws > MERGE_MAX_DRAWS {
                return None;
            }
        }
        i += 1 + argc;
    }
    Some(draws)
}

/// Coalesces consecutive small closed `Front`s in `lists` onto the first
/// `Front` in each run (`RESET_STATE` replaces subsequent `RESET`s, intermediate
/// `CLOSE`s are stripped). Returns a boolean mask of indices absorbed into an
/// earlier `Front`.
fn coalesce_small_fronts(lists: &[This]) -> Vec<bool> {
    let mut absorbed = vec![false; lists.len()];
    if !merge_submit_lists_on() || lists.len() < 2 {
        return absorbed;
    }
    let max_words = chunk().saturating_mul(4);
    let mut i = 0;
    while i < lists.len() {
        let l0 = lists[i];
        if !is_front(l0) {
            i += 1;
            continue;
        }
        let f0 = front(l0);
        let Some(rec0) = f0.recording.as_ref().cloned() else {
            i += 1;
            continue;
        };
        if !f0.closed || f0.words.is_empty() || rec0.handed.load(Acquire) != 0 {
            i += 1;
            continue;
        }
        let Some(mut total_draws) = small_merge_draws(&f0.words) else {
            i += 1;
            continue;
        };
        let kind0 = rec0.kind;
        let mut j = i + 1;
        while j < lists.len() {
            let lj = lists[j];
            if !is_front(lj) {
                break;
            }
            let fj = front(lj);
            let Some(recj) = fj.recording.as_ref() else {
                break;
            };
            if !fj.closed
                || fj.words.is_empty()
                || recj.kind != kind0
                || recj.handed.load(Acquire) != 0
                || f0.words.len() + fj.words.len() > max_words
            {
                break;
            }
            let Some(d) = small_merge_draws(&fj.words) else {
                break;
            };
            if total_draws + d > MERGE_MAX_DRAWS {
                break;
            }
            // Strip trailing CLOSE from f0.words.
            if f0.words.last().is_some_and(|&w| (w & 0xffff) == CLOSE) {
                f0.words.pop();
            }
            // Replace leading RESET with RESET_STATE in fj.words.
            if fj.words.first().is_some_and(|&w| (w & 0xffff) == RESET) {
                let argc = (fj.words[0] >> 16) as usize;
                fj.words[0] = RESET_STATE | ((argc as u64) << 16);
            }
            f0.words.extend_from_slice(&fj.words);
            f0.refs.append(&mut fj.refs);
            fj.words.clear();
            fj.retained_set = [0; 64];
            fj.submitted = true;
            fj.recording = Some(rec0.clone());
            absorbed[j] = true;
            total_draws += d;
            j += 1;
        }
        i = j;
    }
    absorbed
}

fn close_submitted(lists: &[This]) -> SubmittedBatch {
    let mut slots = Vec::with_capacity(lists.len());
    let mut has_direct = false;
    let pre = meter::wave11::options().prepare && lists.len() > 1 && w4::options().priority;
    // Promote work already handed to translators before closing the
    // first list. Neither close order nor GPU submission order changes.
    if pre {
        for &l in lists {
            if is_front(l) && let Some(rec) = &front(l).recording && !rec.done() {
                rec.critical.store(if w4::options().profile { w4::now() } else { 1 }, Release);
                meter::wave11::add(0, 1);
            }
        }
    }
    for &l in lists {
        if is_front(l) {
            front(l).close();
        }
    }
    let absorbed = coalesce_small_fronts(lists);
    for (idx, &l) in lists.iter().enumerate() {
        if absorbed[idx] {
            continue;
        }
        if !is_front(l) {
            has_direct = true;
            slots.push(SubmittedSlot::Direct(l as usize));
            continue;
        }
        let front = front(l);
        if !front.words.is_empty() {
            front.hand_over();
        }
        let cfg = w4::options();
        if !pre && (cfg.priority || cfg.distribution || cfg.profile) && let Some(rec) = &front.recording {
            rec.critical.store(if cfg.profile { w4::now() } else { 1 }, Release);
        }
        front.submitted = true;
        if let Some(recording) = front.recording.clone() {
            slots.push(SubmittedSlot::Recording(recording));
        }
    }
    SubmittedBatch { slots, has_direct }
}

/// Async callers may delay finish, so keep the early promotion here.
pub(crate) fn kick_submitted(lists: &[This]) -> SubmittedBatch {
    let batch = close_submitted(lists);
    if w4::options().priority { return batch; }
    let mut stats = meter::Completion::default();
    {
        let mut pending = batch.unfinished().peekable();
        if pending.peek().is_some() {
            let mut ready = stats.timed(meter::KICK, || held(&READY));
            order_pending(&mut ready, pending, QueueAction::Promote, &mut stats);
        }
    }
    stats.publish();
    batch
}

/// Synchronous batches claim and promote together at finish. Keep the
/// two-pass scheduling path available for controlled comparisons.
pub(crate) fn submitted(lists: &[This]) -> Vec<This> {
    static COMBINE: OnceLock<bool> = OnceLock::new();
    if *COMBINE.get_or_init(|| meter::switch("LARP_WAVE2_COMBINE", true)) {
        close_submitted(lists).finish()
    } else {
        kick_submitted(lists).finish()
    }
}

#[cfg(test)]
mod completion_tests {
    use super::*;

    #[test]
    fn wave4_priority_is_bounded_and_stable() {
        let background = Arc::new(Recording::new(0));
        let mut ready = VecDeque::from([background.clone()]);
        for i in 1..10 {
            let rec = Arc::new(Recording::new(i));
            rec.critical.store(1, Release);
            ready.push_back(rec);
        }
        let mut streak = 0;
        let mut fifo = ready.clone();
        assert_eq!(pick(&mut fifo, &mut streak, false).unwrap().kind, 0);
        let order: Vec<_> = std::iter::from_fn(|| pick(&mut ready, &mut streak, true)).map(|r| r.kind).collect();
        assert_eq!(order, [1,2,3,4,5,6,7,0,8,9]);
    }

    #[test]
    fn wave4_handoff_requires_background_work_and_competition() {
        for n in 0..16 {
            let take = should_yield(if n & 1 == 0 { 7 } else { 8 }, n & 2 != 0, n & 4 != 0, n & 8 != 0);
            assert_eq!(take, n == 9);
        }
    }

    #[test]
    fn wave4_retry_rechecks_arrivals_and_target() {
        assert!(can_skip(11, 11, true, false));
        assert!(!can_skip(11, 12, true, false));
        assert!(!can_skip(11, 11, false, false));
        assert!(!can_skip(11, 11, true, true));
    }

    #[test]
    fn wave4_switches_match_process_and_category_map() {
        let cfg = w4::options();
        for (flag, key) in [(cfg.priority,"PRIORITY"),(cfg.distribution,"DISTRIBUTION"),(cfg.wait,"WAIT"),(cfg.profile,"PROFILE")] {
            assert_eq!(flag, if key == "PROFILE" { meter::enabled() && meter::switch("LARP_WAVE4_PROFILE", true) } else { meter::switch(&format!("LARP_WAVE4_{key}"), true) });
        }
        let mut q = VecDeque::new();
        let normal = Arc::new(Recording::new(0));
        let urgent = Arc::new(Recording::new(1));
        urgent.critical.store(1, Release);
        enqueue(&mut q, &normal);
        enqueue(&mut q, &urgent);
        assert_eq!(pick(&mut q, &mut 0, cfg.priority).unwrap().kind, u32::from(cfg.priority));
        assert_eq!(normal.enqueued.load(Relaxed) != 0, cfg.profile);
        assert_eq!([Plain::DRAW as u64, Plain::SET_PIPELINE as u64, BARRIER, UPLOAD, CLOSE, TABLE].map(category), [0,1,2,3,4,5]);
    }

    #[test]
    fn completion_waiters_are_released_together_at_close() {
        let rec = Recording::new(0);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            for _ in 0..3 {
                let tx = tx.clone();
                let rec = &rec;
                scope.spawn(move || {
                    let mut guard = held(&rec.inner);
                    guard.finish_waiters += 1;
                    tx.send(()).unwrap();
                    let (mut guard, timeout) = rec.finished.wait_timeout_while(
                        guard, std::time::Duration::from_secs(5), |_| !rec.done()
                    ).unwrap();
                    guard.finish_waiters -= 1;
                    assert!(!timeout.timed_out() && rec.done());
                });
            }
            for _ in 0..3 { rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap(); }
            let guard = held(&rec.inner);
            assert_eq!(guard.finish_waiters, 3);
            assert_eq!(rec.waiters.load(Acquire), 0);
            rec.moved.notify_all();
            assert!(!rec.done());
            rec.publish_done(guard);
        });
        assert_eq!(held(&rec.inner).finish_waiters, 0);
    }

    #[test]
    fn unfinished_wait_unregisters_even_on_timeout() {
        let rec = Recording::new(0);
        let mut stats = meter::Completion::default();
        wait_for_progress(&rec, &mut stats);
        assert_eq!(stats.events[meter::WAITS], 1);
        assert_eq!(held(&rec.inner).finish_waiters, 0);
        assert_eq!(rec.waiters.load(Acquire), 0);
        rec.publish_done(held(&rec.inner));
        wait_for_progress(&rec, &mut stats);
        assert_eq!(stats.events[meter::WAITS], 1);
    }

    #[test]
    fn ready_order_matches_extract_and_restore() {
        let pool: Vec<_> = (0..8).map(|i| Arc::new(Recording::new(i))).collect();
        pool[7].done.store(true, Release);
        for seed in 0..1024usize {
            let pending: Vec<_> = (0..6).map(|i| &pool[(seed >> (2 * i)) & 7]).collect();
            for action in [QueueAction::ClaimAndPromote, QueueAction::Promote, QueueAction::Claim] {
                let mut ready: VecDeque<_> = pool.iter().cycle().skip(seed % 7).take(7).cloned().collect();
                let mut expected = ready.clone();
                let mut selected = VecDeque::new();
                for rec in &pending {
                    if !rec.done() && let Some(pos) = expected.iter().position(|x| Arc::ptr_eq(x, rec)) {
                        selected.push_back(expected.remove(pos).unwrap());
                        if action == QueueAction::Claim {
                            break;
                        }
                    }
                }
                let first = if action == QueueAction::Promote { None } else { selected.pop_front() };
                selected.append(&mut expected);
                let actual = order_pending(&mut ready, pending.iter().copied(), action, &mut meter::Completion::default());
                assert_eq!(actual.map(|x| x.kind), first.map(|x| x.kind));
                assert!(ready.iter().map(|x| x.kind).eq(selected.iter().map(|x| x.kind)));
            }
        }
    }

    #[test]
    fn completed_slots_keep_order_and_omit_null_backs() {
        let rec = Arc::new(Recording::new(0));
        rec.done.store(true, Release);
        let values = [1usize, 2, 3];
        let [a, b, c] = values.each_ref().map(|v| std::ptr::from_ref(v).cast::<Object>());
        let mut batch = SubmittedBatch {
            slots: vec![SubmittedSlot::Direct(a as usize), SubmittedSlot::Recording(rec.clone()), SubmittedSlot::Direct(c as usize)],
            has_direct: true,
        };
        assert_eq!(batch.unfinished().count(), 0);
        assert_eq!(batch.finish(), [a, c]);
        rec.back_ptr.store(b as usize, Release);
        assert_eq!(batch.finish(), [a, b, c]);
    }

    #[test]
    fn already_completed_recording_never_waits() {
        let rec = Recording::new(0);
        rec.done.store(true, Release);
        let mut stats = meter::Completion::default();
        wait_for_progress(&rec, &mut stats);
        assert_eq!(stats.events[meter::WAITS], 0);
        assert_eq!(rec.waiters.load(Acquire), 0);
    }
}

/// Before the title rewrites a global block's table (once a frame): while the
/// returned guard lives, each persistent table this thread writes is kept from
/// the draws being translated, from its first write on ([`table_writing`]).
/// The caller lets one rewrite run at a time (the front end's lock): a rewrite
/// takes tables' locks in the order it writes them. (Waiting first for
/// everything handed over to be translated cost the title's threads ~119 ms a
/// frame at a heavy spot.)
pub(crate) fn drain() -> Option<Rewriting> {
    on().then(Rewriting::begin)
}

/// The title's persistent tables: 62 global blocks, two frame halves each. A
/// set of them is a `u128`; more tables would share locks.
const TABLES: usize = 128;

/// Per persistent table, a lock per translating thread (and one for the
/// others), each on its own cache line: a draw being translated reads a table
/// under its thread's ([`reading`]); a rewrite takes them all. With one lock
/// for all tables every draw stayed out of any rewrite: in a trace of a heavy
/// spot, seven or eight of eight translating threads stood at it a quarter of
/// the time a submission waited for them. A draw holds one table's lock at a
/// time and waits for no other, so a rewrite may take them in any order.
#[repr(align(64))]
struct Shard(std::sync::RwLock<()>);
const SHARDS: usize = MOST_THREADS + 1;
static LOCKS: [[Shard; SHARDS]; TABLES] = [const { [const { Shard(std::sync::RwLock::new(())) }; SHARDS] }; TABLES];

/// The locks a table has in use: one for each translating thread and one for
/// the others.
fn lanes() -> usize {
    static LANES: OnceLock<usize> = OnceLock::new();
    *LANES.get_or_init(|| threads().min(MOST_THREADS) + 1)
}

thread_local! {
    /// This thread's lock of each table.
    static SHARD: std::cell::Cell<usize> = const { std::cell::Cell::new(MOST_THREADS) };
    /// A rewrite is under way on this thread (what it hands over then goes to
    /// threads of ours, whatever [`adapt`] says), the tables it has locked,
    /// and their locks.
    static REWRITING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static LOCKED: std::cell::Cell<u128> = const { std::cell::Cell::new(0) };
    static HELD: std::cell::RefCell<Vec<std::sync::RwLockWriteGuard<'static, ()>>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// A rewrite of a global table under way on this thread (not `Send`: the locks
/// it takes are the thread's).
pub(crate) struct Rewriting(std::marker::PhantomData<*const ()>);

impl Rewriting {
    fn begin() -> Self {
        REWRITING.set(true);
        Rewriting(std::marker::PhantomData)
    }
}

impl Drop for Rewriting {
    fn drop(&mut self) {
        REWRITING.set(false);
        LOCKED.set(0);
        HELD.with_borrow_mut(Vec::clear);
    }
}

/// Whether this thread is rewriting a global table.
pub(crate) fn rewriting() -> bool {
    REWRITING.get()
}

/// Persistent table `i` is about to be written on this thread: in a rewrite,
/// no draw reads it until the rewrite ends.
pub(crate) fn table_writing(i: u32) {
    if i as usize >= TABLES {
        // Tables past the locks' count share them (more waiting, no lock missed): said once.
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| tracing::info!(table = i, locks = TABLES, "deferred lists: a table past the lock count; it shares a lock"));
    }
    let table = i as usize % TABLES;
    if !REWRITING.get() || LOCKED.get() >> table & 1 != 0 {
        return;
    }
    HELD.with_borrow_mut(|held| {
        held.extend(LOCKS[table][..lanes()].iter().map(|s| s.0.write().unwrap_or_else(|e| e.into_inner())));
    });
    LOCKED.set(LOCKED.get() | 1 << table);
}

/// Around a draw's reading of persistent table `i` (`crate::draw`), with
/// calls written down: not while it is rewritten.
pub(crate) fn reading(i: u32) -> Option<std::sync::RwLockReadGuard<'static, ()>> {
    if !on() {
        return None;
    }
    let lane = SHARD.get().min(lanes() - 1);
    let timer = w4::sample_read().then(std::time::Instant::now);
    let _read7 = meter::wave7::span(4, meter::wave7::options().locks && meter::wave7::sample(2));
    let guard = LOCKS[i as usize % TABLES][lane].0.read().unwrap_or_else(|e| e.into_inner());
    if let Some(t) = timer {
        w4::add(SHARD.get(), w4::TABLE_NS, t.elapsed().as_nanos() as u64);
        w4::add(SHARD.get(), w4::TABLE_COUNT, 1);
    }
    Some(guard)
}

// ---------------------------------------------------------------------------
// The words of a call.

/// An argument as a word.
trait Word: Copy {
    fn word(self) -> u64;
    fn unword(w: u64) -> Self;
    /// Retain any COM object pointer carried by this argument.
    #[inline]
    fn retain(self, _front: &mut Front) {}
}
macro_rules! words {
    ($($t:ty),*) => { $(impl Word for $t {
        #[inline]
        fn word(self) -> u64 { self as u64 }
        #[inline]
        fn unword(w: u64) -> Self { w as $t }
    })* };
}
words!(u8, u32, i32, u64);
impl Word for This {
    #[inline]
    fn word(self) -> u64 {
        self as u64
    }
    #[inline]
    fn unword(w: u64) -> Self {
        w as This
    }
    #[inline]
    fn retain(self, front: &mut Front) {
        front.retain(self);
    }
}
impl Word for f32 {
    #[inline]
    fn word(self) -> u64 {
        u64::from(self.to_bits())
    }
    #[inline]
    fn unword(w: u64) -> Self {
        f32::from_bits(w as u32)
    }
}

/// The methods whose arguments are all plain values: the one the title
/// calls, and the call made of it later.
macro_rules! plain {
    (
        dedup { $($dop:ident $dname:ident = $dwas:path, ($($da:ident: $dt:ty),*);)* }
        $($op:ident $name:ident = $was:path, ($($a:ident: $t:ty),*);)*
    ) => {
        #[allow(clippy::upper_case_acronyms, non_camel_case_types)]
        #[repr(u64)]
        enum Plain { $($dop),* , $($op),* , END }
        $(extern "system" fn $name(this: This $(, $a: $t)*) {
            let f = front(this);
            $(Word::retain($a, f);)*
            f.put(Plain::$op as u64, &[$(Word::word($a)),*]);
        })*
        /// Whether `op` was one of them; made on `list`.
        #[inline]
        fn run_plain(op: u64, list: This, w: &[u64]) -> bool {
            match op {
                $(n if n == Plain::$dop as u64 => {
                    let mut words = w.iter();
                    $(let $da: $dt = Word::unword(words.next().copied().unwrap_or(0));)*
                    let _ = words;
                    let _ = $dwas(list $(, $da)*);
                })*
                $(n if n == Plain::$op as u64 => {
                    let mut words = w.iter();
                    $(let $a: $t = Word::unword(words.next().copied().unwrap_or(0));)*
                    let _ = words;
                    let _ = $was(list $(, $a)*);
                })*
                _ => return false,
            }
            true
        }
    };
}

extern "system" fn topology(this: This, v: u32) {
    let f = front(this);
    if dedup_on() && f.shadow.topology == Some(v) {
        return;
    }
    f.shadow.topology = Some(v);
    f.put(Plain::TOPOLOGY as u64, &[u64::from(v)]);
}

extern "system" fn stencil_ref(this: This, v: u32) {
    let f = front(this);
    if dedup_on() && f.shadow.stencil_ref == Some(v) {
        return;
    }
    f.shadow.stencil_ref = Some(v);
    f.put(Plain::STENCIL_REF as u64, &[u64::from(v)]);
}

extern "system" fn depth_bounds(this: This, min: f32, max: f32) {
    let f = front(this);
    let k = (min.to_bits(), max.to_bits());
    if dedup_on() && f.shadow.depth_bounds == Some(k) {
        return;
    }
    f.shadow.depth_bounds = Some(k);
    f.put(Plain::DEPTH_BOUNDS as u64, &[Word::word(min), Word::word(max)]);
}

extern "system" fn quad_mask(this: This, mask: u64) {
    let f = front(this);
    if dedup_on() && f.shadow.quad_mask == Some(mask) {
        return;
    }
    f.shadow.quad_mask = Some(mask);
    f.put(Plain::QUAD_MASK as u64, &[mask]);
}

extern "system" fn compute_constant(this: This, slot: u32, value: u32, offset: u32) {
    let f = front(this);
    if (slot as usize) < 32 {
        f.shadow.roots[1][slot as usize] = RootShadow::Unknown;
    }
    f.put(Plain::COMPUTE_CONSTANT as u64, &[u64::from(slot), u64::from(value), u64::from(offset)]);
}

extern "system" fn graphics_constant(this: This, slot: u32, value: u32, offset: u32) {
    let f = front(this);
    if (slot as usize) < 32 {
        f.shadow.roots[0][slot as usize] = RootShadow::Unknown;
    }
    f.put(Plain::GRAPHICS_CONSTANT as u64, &[u64::from(slot), u64::from(value), u64::from(offset)]);
}

fn cbv_view(this: This, compute: bool, op: u64, slot: u32, address: u64) {
    let f = front(this);
    if dedup_on() && (slot as usize) < 32 {
        let entry = &mut f.shadow.roots[usize::from(compute)][slot as usize];
        if *entry == RootShadow::View(address, 0) {
            return;
        }
        *entry = RootShadow::View(address, 0);
    }
    f.put(op, &[u64::from(slot), address]);
}

extern "system" fn compute_view(this: This, slot: u32, address: u64) {
    cbv_view(this, true, Plain::COMPUTE_VIEW as u64, slot, address);
}

extern "system" fn graphics_view(this: This, slot: u32, address: u64) {
    cbv_view(this, false, Plain::GRAPHICS_VIEW as u64, slot, address);
}

extern "system" fn set_pipeline(this: This, pipeline: This) {
    let f = front(this);
    if dedup_on() && f.shadow.pipeline == Some(pipeline as usize) && f.shadow.quad_mask.is_none() {
        return;
    }
    f.shadow.pipeline = Some(pipeline as usize);
    f.shadow.quad_mask = None;
    f.retain(pipeline);
    f.put(Plain::SET_PIPELINE as u64, &[pipeline as u64]);
}

plain! {
    dedup {
        TOPOLOGY topology = state::topology, (v: u32);
        STENCIL_REF stencil_ref = state::stencil_ref, (v: u32);
        DEPTH_BOUNDS depth_bounds = state::depth_bounds, (min: f32, max: f32);
        QUAD_MASK quad_mask = state::quad_mask, (mask: u64);
        COMPUTE_CONSTANT compute_constant = state::compute_constant, (slot: u32, value: u32, offset: u32);
        GRAPHICS_CONSTANT graphics_constant = state::graphics_constant, (slot: u32, value: u32, offset: u32);
        COMPUTE_VIEW compute_view = state::compute_view, (slot: u32, address: u64);
        GRAPHICS_VIEW graphics_view = state::graphics_view, (slot: u32, address: u64);
        SET_PIPELINE set_pipeline = super::set_pipeline, (pipeline: This);
    }
    DRAW draw = state::draw, (vertices: u32, instances: u32, first: u32, first_instance: u32);
    DRAW_INDEXED draw_indexed = state::draw_indexed, (indices: u32, instances: u32, first: u32, base: i32, first_instance: u32);
    DISPATCH dispatch = state::dispatch, (x: u32, y: u32, z: u32);
    DISPATCH_X dispatch_x = super::dispatch_x, (x: u32, y: u32, z: u32, flags: u32);
    DISPATCH_MESH dispatch_mesh = state::dispatch_mesh, (x: u32, y: u32, z: u32);
    DISPATCH_MESH_X dispatch_mesh_x = state::dispatch_mesh_x, (x: u32, flags: u64, indirect: u64, payload: u64);
    COPY_BUFFER copy_buffer_region = super::copy_buffer_region, (dst: This, dst_offset: u64, src: This, src_offset: u64, len: u64);
    COPY_RESOURCE copy_resource = super::copy_resource, (dst: This, src: This);
    COPY_RESOURCE_X copy_resource_x = super::copy_resource_x, (dst: This, src: This, flags: u32);
    COPY_MEMORY copy_memory = super::copy_memory, (dst: u64, src: u64, len: u64, flags: u32);
    RESOLVE resolve = super::resolve, (dst: This, dst_sub: u32, src: This, src_sub: u32, format: u32);
    BEGIN_QUERY begin_query = super::begin_query, (heap: This, kind: u32, index: u32);
    END_QUERY end_query = super::end_query, (heap: This, kind: u32, index: u32);
    RESOLVE_QUERIES resolve_queries = super::resolve_queries, (heap: This, kind: u32, first: u32, count: u32, buffer: This, offset: u64);
    EXECUTE_INDIRECT execute_indirect = super::execute_indirect, (signature: This, max: u32, arguments: This, offset: u64, count: This, count_offset: u64);
    WRITE32 write32 = super::write32, (address: u64, value: u32, flush: u32, flags: u32);
    WRITE64 write64 = super::write64, (address: u64, value: u64, flush: u32, flags: u32);
    WAIT_VALUE wait_value = super::wait_value, (address: u64, comparison: u32, reference: u32, mask: u32, flags: u32);
    WAIT_VALUE64 wait_value64 = super::wait_value64, (address: u64, comparison: u32, reference: u64, flags: u32);
    SYNC_CACHE sync_cache = super::sync_cache, (flags: u32, control: u32, address: u64, size: u64);
    SYNC_WAIT sync_wait = super::sync_wait, (flags: u32, control: u32, address: u64, size: u64);
}

const fn after(n: u64) -> u64 {
    Plain::END as u64 + n
}
const RESET: u64 = after(0);
const CLOSE: u64 = after(1);
const UPLOAD: u64 = after(2);
const BARRIER: u64 = after(3);
const BARRIER_GROUPS: u64 = after(4);
const VIEWPORTS: u64 = after(5);
const SCISSORS: u64 = after(6);
const BLEND_FACTOR: u64 = after(7);
const HEAPS: u64 = after(8);
const COMPUTE_CONSTANTS: u64 = after(9);
const GRAPHICS_CONSTANTS: u64 = after(10);
const INDEX_BUFFER: u64 = after(11);
const VERTEX_BUFFERS: u64 = after(12);
const TARGETS: u64 = after(13);
const CLEAR_RTV: u64 = after(14);
const CLEAR_DSV: u64 = after(15);
const COPY_TEXTURE: u64 = after(16);
const TABLE: u64 = after(17);
const ROOT_VIEW: u64 = after(18);
const RESET_STATE: u64 = after(22);
// after(19) .. after(21): UAV clears and discards, recorded where the list has them (not in this line:
// its list table leaves those methods unimplemented, so they are not written down).

/// The bytes of `count` things at `items` (none if null).
fn bytes_of<'a, T>(items: *const T, count: usize) -> &'a [u8] {
    if items.is_null() || count == 0 {
        return &[];
    }
    // SAFETY: the title passes `count` items.
    unsafe { std::slice::from_raw_parts(items.cast(), count * size_of::<T>()) }
}

/// Where the things are in a stream (null for none).
fn at<T>(w: &[u64], from: usize, count: usize) -> *const T {
    if count == 0 || from >= w.len() { std::ptr::null() } else { w[from..].as_ptr().cast() }
}

/// [`at`] where an empty array is not null.
fn at_or<T>(w: &[u64], from: usize) -> *const T {
    // SAFETY: at most one past the end.
    unsafe { w.as_ptr().add(from.min(w.len())).cast() }
}

/// A render target or depth view's record: as large as `RtvRecord` (the
/// title's view slots are 128 bytes apart).
const RECORD: usize = size_of::<crate::descriptor::RtvRecord>().div_ceil(8);
fn record(handle: u64) -> [u64; RECORD] {
    let mut words = [0u64; RECORD];
    if handle != 0 {
        // SAFETY: a view slot the title passes (larger than a record).
        unsafe {
            std::ptr::copy_nonoverlapping(
                handle as *const u8,
                words.as_mut_ptr().cast(),
                size_of::<crate::descriptor::RtvRecord>(),
            )
        };
    }
    words
}

// ---------------------------------------------------------------------------
// The methods that write their calls down.

extern "system" fn list_close(this: This) -> HRESULT {
    front(this).close();
    S_OK
}
extern "system" fn list_reset(this: This, allocator: This, pipeline: This) -> HRESULT {
    if allocator.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: the title passes one of our lists.
    let kind = unsafe { (*this.cast::<List>()).kind };
    front(this).begin(kind, pipeline);
    S_OK
}
extern "system" fn list_reset_x(this: This, allocator: This, pipeline: This, _flags: u32) -> HRESULT {
    list_reset(this, allocator, pipeline)
}

const TLS_UPLOADS_MAX: usize = 8;
const GLOBAL_UPLOADS_MAX: usize = 64;
const RECYCLED_UPLOAD_MAX_CAP: usize = 256 << 10;

thread_local! {
    static TLS_UPLOADS: std::cell::RefCell<Vec<Vec<u8>>> = const { std::cell::RefCell::new(Vec::new()) };
}
static GLOBAL_UPLOADS: Mutex<Vec<Vec<u8>>> = Mutex::new(Vec::new());

fn pop_matching_upload(pool: &mut Vec<Vec<u8>>, len: usize, max_cap: usize) -> Option<Vec<u8>> {
    let idx = pool.iter().position(|b| b.capacity() >= len && b.capacity() <= max_cap)?;
    Some(pool.swap_remove(idx))
}

fn take_upload_buf(len: usize) -> Vec<u8> {
    let max_cap = len.max(4096).saturating_mul(4);
    if let Ok(Some(mut buf)) = TLS_UPLOADS.try_with(|c| pop_matching_upload(&mut c.borrow_mut(), len, max_cap)) {
        buf.resize(len, 0);
        buf.fill(0);
        return buf;
    }
    if let Some(mut buf) = pop_matching_upload(&mut GLOBAL_UPLOADS.lock().unwrap_or_else(|e| e.into_inner()), len, max_cap) {
        buf.resize(len, 0);
        buf.fill(0);
        return buf;
    }
    vec![0u8; len]
}

fn recycle_upload_buf(mut buf: Vec<u8>) {
    if buf.capacity() == 0 || buf.capacity() > RECYCLED_UPLOAD_MAX_CAP {
        return;
    }
    buf.clear();
    let pushed = TLS_UPLOADS
        .try_with(|c| {
            let mut local = c.borrow_mut();
            if local.len() < TLS_UPLOADS_MAX {
                local.push(buf.clone_into_empty());
                true
            } else {
                false
            }
        })
        .unwrap_or(false);
    if !pushed {
        let mut g = GLOBAL_UPLOADS.lock().unwrap_or_else(|e| e.into_inner());
        if g.len() < GLOBAL_UPLOADS_MAX {
            g.push(buf);
        }
    }
}

trait VecEmptyMove {
    fn clone_into_empty(&mut self) -> Vec<u8>;
}
impl VecEmptyMove for Vec<u8> {
    fn clone_into_empty(&mut self) -> Vec<u8> {
        std::mem::take(self)
    }
}

pub(super) fn recycle_uploads(bufs: Vec<Vec<u8>>) {
    for buf in bufs {
        recycle_upload_buf(buf);
    }
}

/// Reconstructs and recycles raw `Vec<u8>` allocations embedded in untranslated
/// `UPLOAD` records so abandoned or left `Front`/`Recording` streams never leak.
fn drain_upload_ops(words: &[u64]) {
    let mut i = 0usize;
    while i < words.len() {
        let head = words[i];
        let op = head & 0xffff;
        let argc = (head >> 16) as usize;
        if op == UPLOAD && argc >= 5 && i + 5 < words.len() {
            let w = &words[i + 1..i + 6];
            // SAFETY: raw parts packed by `allocate_upload` and not yet consumed by `translate`.
            let block = unsafe { Vec::from_raw_parts(w[0] as *mut u8, w[1] as usize, w[2] as usize) };
            recycle_upload_buf(block);
        }
        i += 1 + argc;
    }
}

/// As [`super::allocate_upload`]: the block is made now (the title writes
/// it at once); the list of ours keeps it and its state is told its range
/// in order.
extern "system" fn allocate_upload(this: This, size: u32, alignment: u32) -> *mut u8 {
    let (size, align) = (u64::from(size), (alignment as usize).max(16));
    let Some(len) = usize::try_from(size).ok().and_then(|s| s.checked_add(align)) else {
        return std::ptr::null_mut();
    };
    if this.is_null() || !align.is_power_of_two() {
        return std::ptr::null_mut();
    }
    let f = front(this);
    let mut block = take_upload_buf(len);
    let start = block.as_mut_ptr();
    // SAFETY: the offset is below `align`, so `size` bytes fit after it.
    let place = unsafe { start.add(start.align_offset(align)) };
    if f.closed || f.recording.is_none() {
        // Not null: without the deferral a block is handed out whatever the
        // list's state, and the title reads through what it is given.
        f.unrecorded.push(block);
        return place;
    }
    let mut raw = std::mem::ManuallyDrop::new(block);
    f.put(
        UPLOAD,
        &[
            raw.as_mut_ptr() as u64,
            raw.len() as u64,
            raw.capacity() as u64,
            place as u64,
            size,
        ],
    );
    place
}

extern "system" fn barrier(this: This, count: u32, barriers: *const Barrier) -> u32 {
    if !barriers.is_null() {
        let f = front(this);
        // SAFETY: the title passes `count` barriers.
        let slice = unsafe { std::slice::from_raw_parts(barriers, count as usize) };
        for b in slice {
            f.retain(b.first);
            if b.kind == 1 {
                f.retain(b.second as This);
            }
        }
        f.put_with(BARRIER, &[u64::from(count)], &[bytes_of(barriers, count as usize)]);
    }
    0
}

/// `D3D12_BARRIER_GROUP` as the title builds it (`crate::barriers`): its
/// records' size by kind (global, texture, buffer).
#[repr(C)]
#[derive(Clone, Copy)]
struct Group {
    kind: u32,
    count: u32,
    records: *const u8,
}
const _: () = assert!(size_of::<Group>() == 16);
fn group_record_size(kind: u32) -> Option<usize> {
    match kind {
        0 => Some(16),
        1 => Some(64),
        2 => Some(40),
        _ => None,
    }
}
/// The most groups and records a call has (as `crate::barriers` reads them).
const MOST_GROUPS: u32 = 256;
const MOST_RECORDS: u32 = 1024;

/// The groups and their records copied: `(count, carried)`, then per group
/// its kind and count, then the records. Not carried (a group of a kind
/// unknown, too many): null groups, which `crate::barriers` takes as a full
/// barrier.
extern "system" fn barrier_groups(this: This, count: u32, groups: *const u8) {
    let carried = !groups.is_null() && count > 0 && count <= MOST_GROUPS && {
        // SAFETY: the title passes `count` groups.
        let gs = unsafe { std::slice::from_raw_parts(groups.cast::<Group>(), count as usize) };
        gs.iter().all(|g| {
            group_record_size(g.kind).is_some() && (g.count == 0 || (!g.records.is_null() && g.count <= MOST_RECORDS))
        })
    };
    if !carried {
        front(this).put(BARRIER_GROUPS, &[u64::from(count), 0]);
        return;
    }
    // SAFETY: as above.
    let gs = unsafe { std::slice::from_raw_parts(groups.cast::<Group>(), count as usize) };
    let f = front(this);
    let retain_group = |f: &mut Front, g: &Group, bytes: &[u8], size: usize| {
        let res_off = match g.kind {
            1 => Some(24usize),
            2 => Some(16usize),
            _ => None,
        };
        if let Some(off) = res_off
            && size >= off + size_of::<usize>()
        {
            for rec in bytes.chunks_exact(size) {
                let raw = usize::from_ne_bytes(rec[off..off + size_of::<usize>()].try_into().unwrap());
                f.retain(raw as This);
            }
        }
    };
    if gs.len() <= 8 {
        let mut args = [0u64; 10];
        let mut blobs: [&[u8]; 8] = [&[]; 8];
        args[0] = u64::from(count);
        args[1] = 1;
        for (i, g) in gs.iter().enumerate() {
            args[2 + i] = u64::from(g.kind) | u64::from(g.count) << 32;
            let size = group_record_size(g.kind).unwrap_or(0);
            let bytes = bytes_of(g.records, size * g.count as usize);
            retain_group(f, g, bytes, size);
            blobs[i] = bytes;
        }
        f.put_with(BARRIER_GROUPS, &args[..2 + gs.len()], &blobs[..gs.len()]);
        return;
    }
    let mut args: Vec<u64> = Vec::with_capacity(2 + gs.len());
    let mut blobs: Vec<&[u8]> = Vec::with_capacity(gs.len());
    args.push(u64::from(count));
    args.push(1);
    for g in gs {
        args.push(u64::from(g.kind) | u64::from(g.count) << 32);
        let size = group_record_size(g.kind).unwrap_or(0);
        let bytes = bytes_of(g.records, size * g.count as usize);
        retain_group(f, g, bytes, size);
        blobs.push(bytes);
    }
    f.put_with(BARRIER_GROUPS, &args, &blobs);
}

extern "system" fn viewports(this: This, count: u32, items: *const D3D12_VIEWPORT) {
    let f = front(this);
    let count = if items.is_null() { 0 } else { count };
    if dedup_on() {
        if count > 0 && count <= 4 {
            // SAFETY: title passes `count` viewports.
            let slice = unsafe { std::slice::from_raw_parts(items, count as usize) };
            let mut next = [[0u32; 6]; 4];
            for (i, v) in slice.iter().enumerate() {
                next[i] = [v.TopLeftX.to_bits(), v.TopLeftY.to_bits(), v.Width.to_bits(), v.Height.to_bits(), v.MinDepth.to_bits(), v.MaxDepth.to_bits()];
            }
            if f.shadow.viewports_len as u32 == count && f.shadow.viewports[..count as usize] == next[..count as usize] {
                return;
            }
            f.shadow.viewports_len = count as u8;
            f.shadow.viewports[..count as usize].copy_from_slice(&next[..count as usize]);
        } else {
            f.shadow.viewports_len = 0;
        }
    }
    f.put_with(VIEWPORTS, &[u64::from(count)], &[bytes_of(items, count as usize)]);
}
extern "system" fn scissors(this: This, count: u32, items: *const RECT) {
    let f = front(this);
    let count = if items.is_null() { 0 } else { count };
    if dedup_on() {
        if count > 0 && count <= 4 {
            // SAFETY: title passes `count` rects.
            let slice = unsafe { std::slice::from_raw_parts(items, count as usize) };
            let mut next = [[0i32; 4]; 4];
            for (i, r) in slice.iter().enumerate() {
                next[i] = [r.left, r.top, r.right, r.bottom];
            }
            if f.shadow.scissors_len as u32 == count && f.shadow.scissors[..count as usize] == next[..count as usize] {
                return;
            }
            f.shadow.scissors_len = count as u8;
            f.shadow.scissors[..count as usize].copy_from_slice(&next[..count as usize]);
        } else {
            f.shadow.scissors_len = 0;
        }
    }
    f.put_with(SCISSORS, &[u64::from(count)], &[bytes_of(items, count as usize)]);
}
extern "system" fn blend_factor(this: This, factor: *const [f32; 4]) {
    let f = front(this);
    let given = !factor.is_null();
    if dedup_on() {
        if given {
            // SAFETY: non-null factor pointer.
            let raw = unsafe { *factor };
            let bits = [raw[0].to_bits(), raw[1].to_bits(), raw[2].to_bits(), raw[3].to_bits()];
            if f.shadow.blend_factor == Some(bits) {
                return;
            }
            f.shadow.blend_factor = Some(bits);
        } else {
            f.shadow.blend_factor = None;
        }
    }
    f.put_with(BLEND_FACTOR, &[u64::from(given)], &[bytes_of(factor, usize::from(given))]);
}
extern "system" fn heaps(this: This, count: u32, items: *const This) {
    let count = if items.is_null() { 0 } else { count };
    let f = front(this);
    if dedup_on() {
        if count > 0 && count <= 2 {
            // SAFETY: title passes `count` heap pointers.
            let slice = unsafe { std::slice::from_raw_parts(items, count as usize) };
            let mut next = [0usize; 2];
            for (i, &h) in slice.iter().enumerate() {
                next[i] = h as usize;
            }
            if f.shadow.heaps_len as u32 == count && f.shadow.heaps[..count as usize] == next[..count as usize] {
                return;
            }
            f.shadow.heaps_len = count as u8;
            f.shadow.heaps = next;
        } else {
            f.shadow.heaps_len = 0;
        }
    }
    if count > 0 {
        // SAFETY: the title passes `count` descriptor heap pointers.
        for &heap in unsafe { std::slice::from_raw_parts(items, count as usize) } {
            f.retain(heap);
        }
    }
    f.put_with(HEAPS, &[u64::from(count)], &[bytes_of(items, count as usize)]);
}
fn constants(this: This, op: u64, slot: u32, count: u32, values: *const u32, offset: u32) {
    let f = front(this);
    let compute = op == COMPUTE_CONSTANTS;
    if (slot as usize) < 32 {
        f.shadow.roots[usize::from(compute)][slot as usize] = RootShadow::Unknown;
    }
    let count = if values.is_null() { 0 } else { count };
    f.put_with(
        op,
        &[u64::from(slot) | u64::from(offset) << 32, u64::from(count)],
        &[bytes_of(values, count as usize)],
    );
}
extern "system" fn compute_constants(this: This, slot: u32, count: u32, values: *const u32, offset: u32) {
    constants(this, COMPUTE_CONSTANTS, slot, count, values, offset);
}
extern "system" fn graphics_constants(this: This, slot: u32, count: u32, values: *const u32, offset: u32) {
    constants(this, GRAPHICS_CONSTANTS, slot, count, values, offset);
}

/// A table bound: with the layout of the fill this thread made just before
/// (`crate::tablefill::noted`, taken now: it is this thread's).
fn bind_table(this: This, compute: bool, slot: u32, handle: u64) {
    let noted = crate::tablefill::noted(handle);
    let f = front(this);
    if dedup_on() && (slot as usize) < 32 {
        let entry = &mut f.shadow.roots[usize::from(compute)][slot as usize];
        if noted.is_none() && *entry == RootShadow::TransientTable(handle) {
            return;
        }
        *entry = if noted.is_some() { RootShadow::TransientTable(handle) } else { RootShadow::Unknown };
    }
    f.put(
        TABLE,
        &[u64::from(compute) | u64::from(noted.is_some()) << 1 | u64::from(slot) << 32, handle, noted.unwrap_or(0)],
    );
}
extern "system" fn compute_table(this: This, slot: u32, handle: u64) {
    bind_table(this, true, slot, handle);
}
extern "system" fn graphics_table(this: This, slot: u32, handle: u64) {
    bind_table(this, false, slot, handle);
}

/// A root shader resource or unordered access view: with the size the
/// engine's setter stored on this thread (`crate::rootsize`, taken now).
fn root_view(this: This, compute: bool, uav: bool, slot: u32, address: u64) {
    let size = state::root_size(compute, uav, slot, address);
    let f = front(this);
    if dedup_on() && (slot as usize) < 32 {
        let entry = &mut f.shadow.roots[usize::from(compute)][slot as usize];
        if *entry == RootShadow::View(address, size) {
            return;
        }
        *entry = RootShadow::View(address, size);
    }
    f.put(ROOT_VIEW, &[u64::from(compute) | u64::from(slot) << 32, address, size]);
}
extern "system" fn compute_srv(this: This, slot: u32, address: u64) {
    root_view(this, true, false, slot, address);
}
extern "system" fn graphics_srv(this: This, slot: u32, address: u64) {
    root_view(this, false, false, slot, address);
}
extern "system" fn compute_uav(this: This, slot: u32, address: u64) {
    root_view(this, true, true, slot, address);
}
extern "system" fn graphics_uav(this: This, slot: u32, address: u64) {
    root_view(this, false, true, slot, address);
}

extern "system" fn index_buffer(this: This, view: *const IndexView) {
    let f = front(this);
    let given = !view.is_null();
    if dedup_on() {
        // SAFETY: checked non-null.
        let next = if given { Some(unsafe { *view }) } else { None };
        if f.shadow.index_buffer == Some(next) {
            return;
        }
        f.shadow.index_buffer = Some(next);
    }
    f.put_with(INDEX_BUFFER, &[u64::from(given)], &[bytes_of(view, usize::from(given))]);
}
extern "system" fn vertex_buffers(this: This, start: u32, count: u32, views: *const VertexView) {
    let f = front(this);
    let given = !views.is_null();
    if dedup_on() && count > 0 && (start as usize) + (count as usize) <= 32 {
        let s = start as usize;
        let c = count as usize;
        if given {
            // SAFETY: title passes `count` vertex buffer views.
            let slice = unsafe { std::slice::from_raw_parts(views, c) };
            let mut lo = c;
            let mut hi = 0usize;
            for (i, &v) in slice.iter().enumerate() {
                let bit = 1u32 << (s + i);
                if (f.shadow.vertex_valid & bit) == 0 || f.shadow.vertex[s + i] != v {
                    if lo == c {
                        lo = i;
                    }
                    hi = i + 1;
                    f.shadow.vertex[s + i] = v;
                    f.shadow.vertex_valid |= bit;
                }
            }
            if lo == c {
                return;
            }
            let trim_start = start + lo as u32;
            let trim_count = (hi - lo) as u32;
            f.put_with(
                VERTEX_BUFFERS,
                &[u64::from(trim_start) | u64::from(trim_count) << 32, 1],
                // SAFETY: `lo < c` and `hi - lo <= c - lo`.
                &[bytes_of(unsafe { views.add(lo) }, hi - lo)],
            );
            return;
        } else {
            let zero = VertexView::default();
            let mut any = false;
            for i in 0..c {
                let bit = 1u32 << (s + i);
                if (f.shadow.vertex_valid & bit) == 0 || f.shadow.vertex[s + i] != zero {
                    f.shadow.vertex[s + i] = zero;
                    f.shadow.vertex_valid |= bit;
                    any = true;
                }
            }
            if !any {
                return;
            }
        }
    } else if dedup_on() {
        f.shadow.vertex_valid = 0;
    }
    f.put_with(
        VERTEX_BUFFERS,
        &[u64::from(start) | u64::from(count) << 32, u64::from(given)],
        &[bytes_of(views, if given { count as usize } else { 0 })],
    );
}
extern "system" fn targets(this: This, count: u32, handles: *const u64, one_range: i32, depth: *const u64) {
    let count = if handles.is_null() { 0 } else { (count as usize).min(8) };
    // SAFETY: the title passes a handle or null.
    let depth = unsafe { depth.as_ref() }.copied().unwrap_or(0);
    let mut records = [0u64; RECORD * 9];
    let mut present = 0u64;
    for i in 0..count {
        // SAFETY: the title passes `count` handles, or the first of a range
        // of views 128 bytes apart.
        let handle = unsafe { if one_range != 0 { *handles + 128 * i as u64 } else { *handles.add(i) } };
        present |= u64::from(handle != 0) << i;
        records[i * RECORD..(i + 1) * RECORD].copy_from_slice(&record(handle));
    }
    records[count * RECORD..(count + 1) * RECORD].copy_from_slice(&record(depth));
    let records = &records[..(count + 1) * RECORD];
    front(this).put_with(
        TARGETS,
        &[count as u64, present, u64::from(depth != 0)],
        &[bytes_of(records.as_ptr(), records.len())],
    );
}
extern "system" fn clear_rtv(this: This, handle: u64, color: *const [f32; 4], count: u32, rects: *const Rect) {
    if handle == 0 || color.is_null() {
        return;
    }
    let count = if rects.is_null() { 0 } else { count };
    let view = record(handle);
    front(this).put_with(
        CLEAR_RTV,
        &[u64::from(count)],
        &[bytes_of(view.as_ptr(), RECORD), bytes_of(color, 1), bytes_of(rects, count as usize)],
    );
}
extern "system" fn clear_dsv(
    this: This,
    handle: u64,
    flags: u32,
    depth: f32,
    stencil: u8,
    count: u32,
    rects: *const Rect,
) {
    if handle == 0 {
        return;
    }
    let count = if rects.is_null() { 0 } else { count };
    let view = record(handle);
    front(this).put_with(
        CLEAR_DSV,
        &[u64::from(count), u64::from(flags) | u64::from(stencil) << 32, Word::word(depth)],
        &[bytes_of(view.as_ptr(), RECORD), bytes_of(rects, count as usize)],
    );
}
extern "system" fn copy_texture_region(
    this: This,
    dst: *const CopyLocation,
    x: u32,
    y: u32,
    z: u32,
    src: *const CopyLocation,
    source_box: *const [u32; 6],
) {
    if dst.is_null() || src.is_null() {
        return;
    }
    let f = front(this);
    // SAFETY: checked non-null; the title passes copy locations.
    unsafe {
        f.retain((*dst).resource);
        f.retain((*src).resource);
    }
    let boxed = !source_box.is_null();
    f.put_with(
        COPY_TEXTURE,
        &[u64::from(x) | u64::from(y) << 32, u64::from(z) | u64::from(boxed) << 32],
        &[bytes_of(dst, 1), bytes_of(src, 1), bytes_of(source_box, usize::from(boxed))],
    );
}
#[allow(clippy::too_many_arguments)] // the method's own arguments
extern "system" fn copy_texture_region_x(
    this: This,
    dst: *const CopyLocation,
    x: u32,
    y: u32,
    z: u32,
    src: *const CopyLocation,
    source_box: *const [u32; 6],
    _flags: u32,
) {
    copy_texture_region(this, dst, x, y, z, src, source_box);
}

// ---------------------------------------------------------------------------
// The calls made of the words.

/// Makes the calls of a stream on `list`: how many, and whether the last
/// one closed it. A recording let go of passes its calls over (all but
/// its reset and close, and the upload blocks it took).
fn category(op: u64) -> usize {
    if (Plain::DRAW as u64..=Plain::DISPATCH_MESH_X as u64).contains(&op) || op == Plain::EXECUTE_INDIRECT as u64 {
        0
    } else if op == Plain::SET_PIPELINE as u64 { 1 }
    else if matches!(op, BARRIER | BARRIER_GROUPS) { 2 }
    else if matches!(op, UPLOAD | COPY_TEXTURE) || (Plain::COPY_BUFFER as u64..=Plain::RESOLVE as u64).contains(&op) { 3 }
    else if matches!(op, RESET | CLOSE) { 4 }
    else { 5 }
}

fn translate(list: This, stream: &[u64], abandoned: &AtomicBool) -> (u64, bool) {
    let _detail = meter::wave6::sample();
    let deep = meter::wave5::sample();
    let sample = w4::sample_chunk();
    let batch_lock = batch_lock_on();
    // SAFETY: `list` is a `Back` `List` exclusively owned by this translator thread for this chunk.
    let back = unsafe { &*list.cast::<List>() };
    let mut held_state: Option<std::sync::MutexGuard<'_, crate::draw::State>> = None;
    macro_rules! drop_state { () => {{ #[allow(unused_assignments)] { held_state = None; } }}; }
    macro_rules! state_and_host {
        () => {{
            if let Some(host) = back.host.as_ref() {
                back.fresh_state.store(false, Relaxed);
                let s = held_state.get_or_insert_with(|| back.state.lock().unwrap_or_else(|e| e.into_inner()));
                Some((host, &mut **s))
            } else {
                None
            }
        }};
    }
    let (mut i, mut calls, mut closed) = (0, 0, false);
    let mut skip = abandoned.load(Acquire);
    while i < stream.len() {
        let (op, len) = (stream[i] & 0xffff, (stream[i] >> 16) as usize);
        let _deep = deep.then(|| meter::wave5::Command::new(category(op)));
        let _sample = sample.then(|| w4::Sample::new(category(op)));
        let w = &stream[i + 1..(i + 1 + len).min(stream.len())];
        i += 1 + len;
        calls += 1;
        if calls % 64 == 0 {
            skip = abandoned.load(Acquire);
        }
        if op == UPLOAD {
            // SAFETY: raw parts packed by `allocate_upload`, named once.
            let block = unsafe { Vec::from_raw_parts(w[0] as *mut u8, w[1] as usize, w[2] as usize) };
            let (place, size) = (w[3], w[4]);
            back.uploads.lock().unwrap_or_else(|e| e.into_inner()).push(block);
            if !skip && let Some((_, s)) = state_and_host!() {
                s.upload_block(place, size);
            }
            continue;
        }
        if skip && op != CLOSE && op != RESET {
            continue;
        }
        if batch_lock {
            let handled = match op {
                n if n == Plain::TOPOLOGY as u64 => { if let Some((h, s)) = state_and_host!() { s.set_topology(h, w[0] as u32); } true }
                n if n == Plain::STENCIL_REF as u64 => { if let Some((h, s)) = state_and_host!() { s.set_stencil_ref(h, w[0] as u32); } true }
                n if n == Plain::DEPTH_BOUNDS as u64 => { if let Some((h, s)) = state_and_host!() { s.set_depth_bounds(h, Word::unword(w[0]), Word::unword(w[1])); } true }
                n if n == Plain::QUAD_MASK as u64 => { if let Some((_, s)) = state_and_host!() { s.set_quad_mask(w[0]); } true }
                n if n == Plain::COMPUTE_CONSTANT as u64 => { if let Some((_, s)) = state_and_host!() { s.set_constants(true, w[0] as u32, &[w[1] as u32], w[2] as u32); } true }
                n if n == Plain::GRAPHICS_CONSTANT as u64 => { if let Some((_, s)) = state_and_host!() { s.set_constants(false, w[0] as u32, &[w[1] as u32], w[2] as u32); } true }
                n if n == Plain::COMPUTE_VIEW as u64 => { if let Some((_, s)) = state_and_host!() { s.set_view(true, w[0] as u32, w[1], 0); } true }
                n if n == Plain::GRAPHICS_VIEW as u64 => { if let Some((_, s)) = state_and_host!() { s.set_view(false, w[0] as u32, w[1], 0); } true }
                TABLE => {
                    let (compute, noted, slot) = (w[0] & 1 != 0, w[0] & 2 != 0, (w[0] >> 32) as u32);
                    if let Some((_, s)) = state_and_host!() { s.set_table_noted(compute, slot, w[1], noted.then_some(w[2])); }
                    true
                }
                ROOT_VIEW => {
                    let (compute, slot) = (w[0] & 1 != 0, (w[0] >> 32) as u32);
                    if let Some((_, s)) = state_and_host!() { s.set_view(compute, slot, w[1], w[2]); }
                    true
                }
                VIEWPORTS => {
                    let n = w.first().map_or(0, |&n| n as usize);
                    let ptr: *const D3D12_VIEWPORT = at(w, 1, n);
                    if let Some((h, s)) = state_and_host!() {
                        let slice = if ptr.is_null() { &[] } else { unsafe { std::slice::from_raw_parts(ptr, n) } };
                        s.set_viewports(h, slice);
                    }
                    true
                }
                SCISSORS => {
                    let n = w.first().map_or(0, |&n| n as usize);
                    let ptr: *const RECT = at(w, 1, n);
                    if let Some((h, s)) = state_and_host!() {
                        let slice = if ptr.is_null() { &[] } else { unsafe { std::slice::from_raw_parts(ptr, n) } };
                        s.set_scissors(h, slice);
                    }
                    true
                }
                BLEND_FACTOR => {
                    let n = w.first().map_or(0, |&n| n as usize);
                    let ptr: *const [f32; 4] = at(w, 1, n);
                    if let Some((h, s)) = state_and_host!() {
                        s.set_blend_factor(h, unsafe { ptr.as_ref() });
                    }
                    true
                }
                HEAPS => {
                    let n = w.first().map_or(0, |&n| n as usize);
                    let ptr: *const This = at(w, 1, n);
                    if let Some((_, s)) = state_and_host!() {
                        let slice = if ptr.is_null() { &[] } else { unsafe { std::slice::from_raw_parts(ptr, n) } };
                        s.set_heaps(slice);
                    }
                    true
                }
                COMPUTE_CONSTANTS | GRAPHICS_CONSTANTS => {
                    let cnt = w[1] as usize;
                    let ptr: *const u32 = at(w, 2, cnt);
                    if let Some((_, s)) = state_and_host!() {
                        let slice = if ptr.is_null() { &[] } else { unsafe { std::slice::from_raw_parts(ptr, cnt) } };
                        s.set_constants(op == COMPUTE_CONSTANTS, w[0] as u32, slice, (w[0] >> 32) as u32);
                    }
                    true
                }
                INDEX_BUFFER => {
                    let n = w.first().map_or(0, |&n| n as usize);
                    let ptr: *const IndexView = at(w, 1, n);
                    if let Some((_, s)) = state_and_host!() {
                        s.set_index_buffer(unsafe { ptr.as_ref() });
                    }
                    true
                }
                VERTEX_BUFFERS => {
                    let (start, cnt) = (w[0] as u32, (w[0] >> 32) as u32);
                    if let Some((_, s)) = state_and_host!() {
                        if w[1] != 0 {
                            let ptr: *const VertexView = at_or(w, 2);
                            s.set_vertex_buffers(start, unsafe { std::slice::from_raw_parts(ptr, cnt as usize) });
                        } else {
                            s.clear_vertex_buffers(start, cnt);
                        }
                    }
                    true
                }
                n if n == Plain::SET_PIPELINE as u64 => {
                    let pipeline = w[0] as This;
                    crate::pipeline::bound(pipeline);
                    if let Some((_, s)) = state_and_host!() {
                        s.set_pipeline(pipeline);
                    }
                    true
                }
                n if n == Plain::DRAW as u64 => {
                    super::count_draw();
                    if let Some((h, s)) = state_and_host!() {
                        s.draw(h, w[0] as u32, w[1] as u32, w[2] as u32, w[3] as u32);
                    }
                    true
                }
                n if n == Plain::DRAW_INDEXED as u64 => {
                    super::count_draw();
                    if let Some((h, s)) = state_and_host!() {
                        s.draw_indexed(h, w[0] as u32, w[1] as u32, w[2] as u32, w[3] as u32 as i32, w[4] as u32);
                    }
                    true
                }
                n if n == Plain::DISPATCH as u64 => {
                    super::count_dispatch();
                    if let Some((h, s)) = state_and_host!() {
                        s.dispatch(h, w[0] as u32, w[1] as u32, w[2] as u32, false);
                    }
                    true
                }
                n if n == Plain::DISPATCH_X as u64 => {
                    super::count_dispatch();
                    if let Some((h, s)) = state_and_host!() {
                        s.dispatch(h, w[0] as u32, w[1] as u32, w[2] as u32, (w[3] as u32) & super::USE_THREAD_DIMENSIONS != 0);
                    }
                    true
                }
                n if n == Plain::DISPATCH_MESH as u64 => {
                    super::count_draw();
                    let (x, y, z) = (w[0] as u32, w[1] as u32, w[2] as u32);
                    if y * z != 1 {
                        static ONCE: std::sync::Once = std::sync::Once::new();
                        ONCE.call_once(|| tracing::warn!(x, y, z, "mesh dispatches: one with y or z groups; only x is run (said once)"));
                    }
                    if let Some((h, s)) = state_and_host!() {
                        s.dispatch_mesh(h, x);
                    }
                    true
                }
                n if n == Plain::DISPATCH_MESH_X as u64 => {
                    super::count_draw();
                    let (x, indirect) = (w[0] as u32, w[2]);
                    if indirect != 0 {
                        static ONCE: std::sync::Once = std::sync::Once::new();
                        ONCE.call_once(|| tracing::warn!("mesh dispatches: an indirect one dropped (said once)"));
                    } else if let Some((h, s)) = state_and_host!() {
                        s.dispatch_mesh(h, x);
                    }
                    true
                }
                n if n == Plain::EXECUTE_INDIRECT as u64 => {
                    super::count_draw();
                    if let Some((h, s)) = state_and_host!() {
                        super::execute_indirect_with_state(
                            h,
                            s,
                            w[0] as This,
                            w[1] as u32,
                            w[2] as This,
                            w[3],
                            w[4] as This,
                            w[5],
                        );
                    }
                    true
                }
                _ => false,
            };
            if handled {
                continue;
            }
        }
        drop_state!();
        if run_plain(op, list, w) {
            continue;
        }
        let n = w.first().map_or(0, |&n| n as usize);
        match op {
            RESET => {
                // (Only whether there is an allocator is looked at.)
                let allocator: This = std::ptr::NonNull::<u64>::dangling().as_ptr().cast_const().cast();
                super::reset(list, allocator, w[0] as This);
            }
            RESET_STATE => {
                super::reset_state(list, w[0] as This);
            }
            CLOSE => {
                super::close(list);
                closed = true;
            }
            BARRIER => {
                super::barrier(list, n as u32, at_or(w, 1));
            }
            BARRIER_GROUPS => {
                let carried = w.get(1) == Some(&1);
                if !carried {
                    super::barrier_groups(list, n as u32, std::ptr::null());
                    continue;
                }
                let mut groups: Vec<Group> = Vec::with_capacity(n);
                let mut from = 2 + n;
                for k in 0..n {
                    let head = w[2 + k];
                    let (kind, count) = (head as u32, (head >> 32) as u32);
                    let bytes = group_record_size(kind).unwrap_or(0) * count as usize;
                    groups.push(Group { kind, count, records: at(w, from, bytes) });
                    from += bytes.div_ceil(8);
                }
                super::barrier_groups(list, n as u32, groups.as_ptr().cast());
            }
            VIEWPORTS => state::viewports(list, n as u32, at(w, 1, n)),
            SCISSORS => state::scissors(list, n as u32, at(w, 1, n)),
            BLEND_FACTOR => state::blend_factor(list, at(w, 1, n)),
            HEAPS => state::heaps(list, n as u32, at(w, 1, n)),
            COMPUTE_CONSTANTS => {
                state::compute_constants(list, w[0] as u32, w[1] as u32, at(w, 2, w[1] as usize), (w[0] >> 32) as u32)
            }
            GRAPHICS_CONSTANTS => {
                state::graphics_constants(list, w[0] as u32, w[1] as u32, at(w, 2, w[1] as usize), (w[0] >> 32) as u32)
            }
            TABLE => {
                let (compute, noted, slot) = (w[0] & 1 != 0, w[0] & 2 != 0, (w[0] >> 32) as u32);
                let (handle, layout) = (w[1], noted.then_some(w[2]));
                with_state(list, |_, s| s.set_table_noted(compute, slot, handle, layout));
            }
            ROOT_VIEW => {
                let (compute, slot) = (w[0] & 1 != 0, (w[0] >> 32) as u32);
                let (address, size) = (w[1], w[2]);
                with_state(list, |_, s| s.set_view(compute, slot, address, size));
            }
            INDEX_BUFFER => state::index_buffer(list, at(w, 1, n)),
            VERTEX_BUFFERS => {
                let views = if w[1] != 0 { at_or(w, 2) } else { std::ptr::null() };
                state::vertex_buffers(list, w[0] as u32, (w[0] >> 32) as u32, views);
            }
            TARGETS => {
                let mut handles = [0u64; 8];
                let place = |k: usize| w[3 + k * RECORD..].as_ptr() as u64;
                for (k, h) in handles.iter_mut().enumerate().take(n) {
                    if w[1] >> k & 1 != 0 {
                        *h = place(k);
                    }
                }
                let depth = if w[2] != 0 { place(n) } else { 0 };
                state::targets(list, n as u32, handles.as_ptr(), 0, &depth);
            }
            CLEAR_RTV => {
                super::clear_rtv(list, w[1..].as_ptr() as u64, at_or(w, 1 + RECORD), n as u32, at(w, 1 + RECORD + 2, n));
            }
            CLEAR_DSV => {
                super::clear_dsv(
                    list,
                    w[3..].as_ptr() as u64,
                    w[1] as u32,
                    Word::unword(w[2]),
                    (w[1] >> 32) as u8,
                    n as u32,
                    at(w, 3 + RECORD, n),
                );
            }
            COPY_TEXTURE => {
                let step = size_of::<CopyLocation>().div_ceil(8);
                let boxed = (w[1] >> 32) as usize;
                super::copy_texture_region(
                    list,
                    at_or(w, 2),
                    w[0] as u32,
                    (w[0] >> 32) as u32,
                    w[1] as u32,
                    at_or(w, 2 + step),
                    at(w, 2 + 2 * step, boxed),
                );
            }
            _ => {}
        }
    }
    drop_state!();
    crate::draw::flush_tls_counts();
    (calls, closed)
}

/// The table of a list whose calls are written down: that of the others
/// with the methods that record replaced (slots as in [`super::METHODS`]).
pub(super) const fn table(newer: bool) -> [*const (); 160] {
    let mut f = super::list_table(newer);
    let mut i = 0;
    while i < MINE.len() {
        let (slot, method) = MINE[i];
        f[if newer { newer_slot(slot) } else { slot }] = method;
        i += 1;
    }
    if newer {
        f[142] = quad_mask as *const ();
        f[146] = barrier_groups as *const ();
        f[148] = allocate_upload as *const ();
    }
    f
}

const MINE: [(usize, *const ()); 56] = [
    (9, list_close as *const ()),
    (10, list_reset as *const ()),
    (12, draw as *const ()),
    (13, draw_indexed as *const ()),
    (14, dispatch as *const ()),
    (15, copy_buffer_region as *const ()),
    (16, copy_texture_region as *const ()),
    (17, copy_resource as *const ()),
    (19, resolve as *const ()),
    (20, topology as *const ()),
    (21, viewports as *const ()),
    (22, scissors as *const ()),
    (23, blend_factor as *const ()),
    (24, stencil_ref as *const ()),
    (25, set_pipeline as *const ()),
    (26, barrier as *const ()),
    (28, begin_query as *const ()),
    (29, end_query as *const ()),
    (30, resolve_queries as *const ()),
    (32, heaps as *const ()),
    (35, compute_table as *const ()),
    (36, graphics_table as *const ()),
    (37, compute_constant as *const ()),
    (38, graphics_constant as *const ()),
    (39, compute_constants as *const ()),
    (40, graphics_constants as *const ()),
    (41, compute_view as *const ()),
    (42, graphics_view as *const ()),
    (43, compute_srv as *const ()),
    (44, graphics_srv as *const ()),
    (45, compute_uav as *const ()),
    (46, graphics_uav as *const ()),
    (47, index_buffer as *const ()),
    (48, vertex_buffers as *const ()),
    (50, targets as *const ()),
    (51, clear_dsv as *const ()),
    (52, clear_rtv as *const ()),
    (59, execute_indirect as *const ()),
    (60, copy_memory as *const ()),
    (68, depth_bounds as *const ()),
    (69, write32 as *const ()),
    (70, write64 as *const ()),
    (71, wait_value as *const ()),
    (72, wait_value64 as *const ()),
    (78, dispatch_x as *const ()),
    (83, copy_texture_region_x as *const ()),
    (84, copy_resource_x as *const ()),
    (98, dispatch_mesh_x as *const ()),
    (127, dispatch_mesh as *const ()),
    (129, sync_cache as *const ()),
    (130, sync_wait as *const ()),
    (137, list_reset_x as *const ()),
    // (Kept as they are, written here so the table says so: they do not
    // touch the list.)
    (33, super::ignored_state as *const ()),
    (34, super::ignored_state as *const ()),
    (73, super::ignored_state as *const ()),
    (124, super::ignored_state as *const ()),
];

#[cfg(test)]
mod pool_tests {
    use super::*;

    #[test]
    fn the_pool_keeps_at_most_its_bytes() {
        let mut pool = Pool::new();
        // 1,024 streams grown to the most a stream may be kept at: 48 MiB
        // without the ceiling.
        for _ in 0..1024 {
            pool.keep(Vec::with_capacity(16 * CHUNK));
        }
        assert!(pool.bytes <= POOL_BYTES, "{} bytes kept", pool.bytes);
        assert_eq!(pool.bytes, pool.streams.iter().map(|s| s.capacity() * 8).sum::<usize>());
        // Bigger than a stream is kept at: freed.
        let before = pool.streams.len();
        let mut pool2 = Pool::new();
        pool2.keep(Vec::with_capacity(16 * CHUNK + 1));
        assert!(pool2.streams.is_empty() && pool2.bytes == 0);
        // Taking gives the bytes back, and room for another.
        let s = pool.take().expect("a stream kept");
        assert!(s.is_empty());
        assert_eq!(pool.streams.len(), before - 1);
        assert_eq!(pool.bytes, pool.streams.iter().map(|s| s.capacity() * 8).sum::<usize>());
        pool.keep(s);
        assert_eq!(pool.streams.len(), before);
        assert!(pool.bytes <= POOL_BYTES);
    }

    #[test]
    fn streams_of_the_usual_size_are_kept_as_before() {
        let mut pool = Pool::new();
        for _ in 0..2000 {
            pool.keep(Vec::with_capacity(chunk() + 256));
        }
        // The count, not the bytes, is what stops them (5 MiB < 8 MiB).
        assert_eq!(pool.streams.len(), 1024);
        assert!(pool.bytes <= POOL_BYTES);
        while pool.take().is_some() {}
        assert_eq!(pool.bytes, 0);
    }
}

#[cfg(test)]
mod table_tests {
    use super::*;

    /// Methods of the list table that a list written down may keep as they
    /// are: they do not touch the list's host side, or only for PIX (a
    /// front list has no host list, so its markers are logged only).
    fn kept_as_is() -> [*const (); 8] {
        [
            super::super::list_query as *const (),
            super::super::list_release as *const (),
            object::parent_device as *const (),
            super::super::list_type as *const (),
            super::super::ignored_state as *const (),
            super::super::driver_hint as *const (),
            // Uses `with_state` -> `for_external`, draining the stream so `cpu` descriptor & `resource` stay live.
            super::super::clear_uav_uint as *const (),
            super::super::clear_uav_float as *const (),
        ]
    }

    /// Every method the list table implements is written down by a list
    /// whose calls are written down, or is one of [`kept_as_is`]: a method
    /// added to the table later and not written down would reach the front
    /// list, which has no host list, and its call would be lost.
    #[test]
    fn every_implemented_list_method_is_written_down_or_kept_on_purpose() {
        let missing = object::d3d12_object(object::missing_table::<LIST, 160>());
        let kept = kept_as_is();
        for newer in [false, true] {
            let plain = super::super::list_table(newer);
            let thin = table(newer);
            for slot in 0..160 {
                if plain[slot] == missing[slot] {
                    assert_eq!(thin[slot], missing[slot], "slot {slot} (newer {newer}) is new in the thin table only");
                    continue;
                }
                if kept.contains(&plain[slot]) {
                    continue;
                }
                assert_ne!(
                    thin[slot], plain[slot],
                    "slot {slot} (newer {newer}): implemented by the list table but not written down (thin::MINE)"
                );
            }
        }
    }
}

#[cfg(test)]
mod table_lock_tests {
    use super::*;

    /// No lock of table `i` is held for writing.
    fn free(i: usize) -> bool {
        LOCKS[i][..lanes()].iter().all(|s| s.0.try_read().is_ok())
    }

    #[test]
    fn a_rewrite_keeps_draws_from_the_tables_it_writes_and_no_others() {
        // Outside a rewrite nothing is taken.
        table_writing(6);
        assert!(free(6));
        let rewrite = Rewriting::begin();
        assert!(free(6) && free(9));
        table_writing(6);
        table_writing(6);
        assert!(!free(6) && free(9));
        // A second table of the same rewrite (a block's setter binding another).
        table_writing(9);
        assert!(!free(6) && !free(9));
        drop(rewrite);
        assert!(free(6) && free(9) && !rewriting());
    }
}

#[cfg(test)]
mod upload_tests {
    use super::super::*;

    fn closed_list() -> Box<List> {
        let mut list = Box::new(List {
            object: Object::new(&NEWER_LIST_FUNCTIONS),
            kind: 0,
            put: [0; 5],
            reserved: [0; 64],
            graphics_root_headers: [0; 128],
            compute_root_headers: [0; 128],
            pipeline_shadow: [0; 8],
            newer: [0; 256],
            uploads: Default::default(),
            host: None,
            state: Default::default(),
            earlier: Vec::new(),
            gate: Vec::new(),
            taken: std::sync::atomic::AtomicBool::new(false),
            worked: std::sync::atomic::AtomicBool::new(false),
            syncs: std::sync::atomic::AtomicU32::new(0),
            fresh_state: std::sync::atomic::AtomicBool::new(true),
            fg: Default::default(),
            thin: thin::Front::default(),
        });
        list.thin.closed = true;
        list
    }

    /// A list closed (or never recorded) still gets a block, aligned and
    /// kept until its next reset, as without the deferral: the title reads
    /// through the pointer it is given.
    #[test]
    fn a_closed_list_still_gets_an_upload_block() {
        let list = closed_list();
        let this: This = (&*list as *const List).cast();
        let place = super::allocate_upload(this, 100, 256);
        assert!(!place.is_null());
        assert_eq!(place as usize % 256, 0);
        // SAFETY: 100 bytes were handed out.
        unsafe { std::ptr::write_bytes(place, 0xab, 100) };
        assert_eq!(list.thin.unrecorded.len(), 1);
        assert!(list.thin.words.is_empty(), "nothing is written down on a closed list");
    }

    #[test]
    fn deferred_recording_pins_com_objects_until_drop() {
        use std::sync::atomic::{AtomicBool, Ordering};
        #[repr(C)]
        struct Dummy {
            object: Object,
            dropped: *const AtomicBool,
        }
        impl Drop for Dummy {
            fn drop(&mut self) {
                unsafe { (*self.dropped).store(true, Ordering::SeqCst) };
            }
        }
        extern "system" fn dummy_release(this: This) -> u32 {
            object::release_boxed::<Dummy>(this)
        }
        static DUMMY_TABLE: Table<8> = {
            let mut f = object::missing_table::<{ object::PIPELINE }, 8>();
            f[2] = dummy_release as *const ();
            Table(f)
        };

        let dropped = AtomicBool::new(false);
        let dummy = Box::into_raw(Box::new(Dummy {
            object: Object::new(&DUMMY_TABLE),
            dropped: &dropped,
        }))
        .cast_const()
        .cast::<Object>();
        object::add_ref(dummy); // title's initial ref = 1

        let mut list = closed_list();
        let this: This = (&*list as *const List).cast();
        // Closed list must not retain.
        list.thin.retain(dummy);
        assert!(list.thin.refs.is_empty());

        // Begin a recording and bind `dummy` as pipeline.
        list.thin.begin(0, dummy);
        // Repeated consecutive bind is deduplicated (still 1 retained ref).
        super::set_pipeline(this, dummy);
        assert_eq!(list.thin.refs.len(), 1);

        // Simulate title releasing its own reference while the deferred recording is still live!
        assert_eq!(dummy_release(dummy), 1);
        assert!(!dropped.load(Ordering::SeqCst), "recording must keep COM object alive");

        // Leaving/dropping the recording must release the pinned ref and free `Dummy`.
        list.thin.leave();
        assert!(dropped.load(Ordering::SeqCst), "pinned COM object must be released when recording ends");
    }

    #[test]
    fn defer_flag_defaults_on_and_respects_zero_off() {
        use super::{default_threads_for_cpus, parse_defer_flag};
        assert_eq!(default_threads_for_cpus(8), 2);
        assert_eq!(default_threads_for_cpus(12), 2);
        assert_eq!(default_threads_for_cpus(16), 4);
        assert_eq!(parse_defer_flag(None), (true, false));
        assert_eq!(parse_defer_flag(Some("1")), (true, false));
        assert_eq!(parse_defer_flag(Some("auto")), (true, true));
        assert_eq!(parse_defer_flag(Some("0")), (false, false));
        assert_eq!(parse_defer_flag(Some("off")), (false, false));
    }

    #[test]
    fn thin_replay_preserves_compute_dispatch_and_root_view_order() {
        use std::sync::atomic::AtomicBool;
        let back = Box::new(List {
            object: Object::new(&NEWER_LIST_FUNCTIONS),
            kind: 0,
            put: [0; 5],
            reserved: [0; 64],
            graphics_root_headers: [0; 128],
            compute_root_headers: [0; 128],
            pipeline_shadow: [0; 8],
            newer: [0; 256],
            uploads: Default::default(),
            host: None,
            state: Default::default(),
            earlier: Vec::new(),
            gate: Vec::new(),
            taken: std::sync::atomic::AtomicBool::new(false),
            worked: std::sync::atomic::AtomicBool::new(false),
            syncs: std::sync::atomic::AtomicU32::new(0),
            fresh_state: std::sync::atomic::AtomicBool::new(true),
            fg: Default::default(),
            thin: thin::Front::default(),
        });
        let back_this: This = (&*back as *const List).cast();
        let mut front = closed_list();
        let front_this: This = (&*front as *const List).cast();
        front.thin.begin(0, std::ptr::null());
        // Record compute SRV root view (0 = unset -> #6324 null/zero path) + dispatch + close.
        super::thin::compute_srv(front_this, 1, 0);
        super::thin::dispatch_x(front_this, 8, 8, 1, 0);
        super::thin::list_close(front_this);
        if !front.thin.words.is_empty() {
            front.thin.hand_over();
        }
        let chunks: Vec<Vec<u64>> = front
            .thin
            .recording
            .as_ref()
            .unwrap()
            .inner
            .lock()
            .unwrap()
            .chunks
            .drain(..)
            .map(|(words, _)| words)
            .collect();
        let mut closed = false;
        let mut total_calls = 0u64;
        for chunk in chunks {
            let (calls, c) = super::thin::translate(back_this, &chunk, &AtomicBool::new(false));
            total_calls += calls;
            closed |= c;
        }
        assert!(closed, "CLOSE must replay at the end of the stream");
        assert_eq!(total_calls, 4, "RESET + compute_srv + dispatch_x + CLOSE must replay in order");
        front.thin.leave();
    }

    #[test]
    fn merge_submit_lists_coalesces_consecutive_small_fronts_and_respects_boundaries() {
        use super::thin::{CLOSE, Plain, RESET, RESET_STATE, front};
        let mut f1 = closed_list();
        let mut f2 = closed_list();
        let mut f3 = closed_list();
        let mut f4 = closed_list();
        for f in [&mut f1, &mut f2, &mut f3, &mut f4] {
            f.object = Object::new(&super::THIN_FUNCTIONS);
        }
        let t1: This = (&*f1 as *const List).cast();
        let t2: This = (&*f2 as *const List).cast();
        let t3: This = (&*f3 as *const List).cast();
        let t4: This = (&*f4 as *const List).cast();
        f1.thin.begin(0, std::ptr::null());
        super::thin::draw(t1, 3, 1, 0, 0);
        super::thin::list_close(t1);
        front(t2).begin(0, std::ptr::null());
        super::thin::draw(t2, 6, 1, 0, 0);
        super::thin::list_close(t2);
        // f3 contains a WAIT_VALUE boundary: must not be merged into f1/f2.
        front(t3).begin(0, std::ptr::null());
        super::thin::wait_value(t3, 0x1000, 0, 1, 1, 0);
        super::thin::list_close(t3);
        // f4 is a different kind (1 = compute): must not merge with f3.
        front(t4).begin(1, std::ptr::null());
        super::thin::dispatch_x(t4, 1, 1, 1, 0);
        super::thin::list_close(t4);

        let absorbed = super::thin::coalesce_small_fronts(&[t1, t2, t3, t4]);
        assert_eq!(absorbed, vec![false, true, false, false]);
        // Coalesced stream in f1: RESET, DRAW, RESET_STATE, DRAW, CLOSE.
        let mut ops = Vec::new();
        let mut idx = 0;
        let words = &front(t1).words;
        while idx < words.len() {
            ops.push(words[idx] & 0xffff);
            idx += 1 + ((words[idx] >> 16) as usize);
        }
        assert_eq!(
            ops,
            vec![RESET, Plain::DRAW as u64, RESET_STATE, Plain::DRAW as u64, CLOSE]
        );
        for t in [t1, t2, t3, t4] {
            front(t).leave();
        }
    }

    #[test]
    fn allocate_upload_inline_round_trips_recycles_and_frees_on_abandoned_drop() {
        let mut rec = super::thin::Recording::new(0);
        let mut block1 = super::thin::take_upload_buf(4096);
        let cap1 = block1.capacity();
        let ptr1 = block1.as_mut_ptr();
        let mut raw1 = std::mem::ManuallyDrop::new(block1);
        let stream1 = vec![
            super::thin::UPLOAD | (5u64 << 16),
            raw1.as_mut_ptr() as u64,
            raw1.len() as u64,
            raw1.capacity() as u64,
            ptr1 as u64,
            4096,
        ];
        // Simulate Recording::drop draining untranslated UPLOAD chunks without leaking.
        rec.inner.get_mut().unwrap().chunks.push_back((stream1, None));
        drop(rec);

        // Next take_upload_buf(4096) reuses the recycled buffer capacity without allocating.
        let reused = super::thin::take_upload_buf(4096);
        assert_eq!(reused.capacity(), cap1);
        assert_eq!(reused.as_ptr(), ptr1);
        super::thin::recycle_uploads(vec![reused]);

        // Also verify Front::leave drains un-handed UPLOAD ops cleanly.
        let list = closed_list();
        let f_box: This = (&*list as *const List).cast();
        super::thin::front(f_box).begin(0, std::ptr::null());
        let p = super::thin::allocate_upload(f_box, 1024, 64);
        assert!(!p.is_null());
        super::thin::front(f_box).leave();
    }

    #[test]
    fn thin_demand_handoff_and_owner_guard_cleanup() {
        use std::collections::VecDeque;
        use std::sync::Arc;
        use std::sync::atomic::Ordering::{Acquire, Release};

        let current = Arc::new(super::thin::Recording::new(0));
        let background = Arc::new(super::thin::Recording::new(0));
        let required = Arc::new(super::thin::Recording::new(0));
        required.required.store(true, Release);
        let mut ready = VecDeque::from([background.clone(), required.clone()]);
        let picked = super::thin::handoff(&mut ready, &current).expect("required recording must be handed off");
        assert!(Arc::ptr_eq(&picked, &required));
        assert_eq!(ready.len(), 2);
        assert!(Arc::ptr_eq(ready.back().unwrap(), &current));

        let slot = &super::thin::WORKER_SLOTS[15];
        let ep = slot.begin_recording();
        let token = super::thin::pack_owner(15, ep);
        current.owner.store(token, Release);
        {
            let _guard = super::thin::OwnerGuard {
                owner: &current.owner,
                worker: slot,
                token,
                epoch: ep,
            };
            assert_eq!(super::thin::unpack_owner(current.owner.load(Acquire)), Some((15, ep)));
        }
        assert_eq!(current.owner.load(Acquire), 0);
        assert_eq!(slot.epoch.load(Acquire) & 1, 0);
    }
}
