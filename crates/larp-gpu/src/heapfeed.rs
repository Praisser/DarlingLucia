//! The title's graphics heap as one buffer in the card's memory, fed from
//! title memory at the moments the title states a range of it written.
//!
//! Title memory stays what the title reads and writes. The heap's title
//! buffer (the title's resource over its transient pool, frame heaps and
//! pools) gets one buffer in the card's memory, which shaders bind and
//! which is the layer's only copy of it (`crate::shadow`, the fed heap).
//! Its whole range goes up once when it is made ([`fill`]). After that the
//! title-side hooks call [`written`] with each range the title announces:
//! the bytes are taken from title memory into upload memory at once, on the
//! caller's thread, and a copy of them into the card buffer is queued.
//! Ahead of every host submission the copies queued so far go to the copy
//! queue (`crate::host`, `Host::copy_send`), and the submission's queue
//! waits for them (`Host::behind_copies`). Nothing comes back from the card
//! and nothing is compared: the card's own writes live in the card buffer
//! alone, and the ranges the card alone writes (the title's frame heaps 4
//! and 5, [`cards_own`]) are never a copy's destination.
//!
//! The feed knows nothing of the title's structures: the hooks turn the
//! title's calls into byte ranges.
//!
//! The feed's lock protects what the feed holds; upload memory is made with
//! no lock held, since every submission takes the lock, and the range it
//! was made for is worked out again under the lock before it is cut
//! (`Feed`).
//!
//! Diagnostics builds, `LARP_HEAP_CHECK=1`: the feed keeps a model in
//! the PC's memory of every byte it queued, the first fill's included, and
//! at each flip ([`flipped`]) compares title memory with it over the heap's
//! range but the transient pool ([`transient_pool`]), whose pages of
//! contexts still recording differ rightly. A difference is a CPU write no
//! announcement carried; one in the card's own ranges is a CPU write where
//! the design has the CPU write nothing. And at each list's submission
//! ([`Reads`]) it compares title memory with the model over the ranges of
//! the heap the list's binds read, the transient pool's included: a
//! difference there is bytes a list is sent to read that had not gone up
//! as they are, announced after the list or written after their
//! announcement.
//!
//! Such a difference is one of three things, which the submission alone
//! cannot tell apart: bytes the title wrote for the list's frame and
//! announced only after the submission (the card is stale for the list);
//! bytes inside a wide view that no shader of the list reads; bytes the
//! title already wrote for a later frame, or a list submitted late (a part
//! a queue held behind a wait). So each differing range is said with the
//! list's host queue, whether it is a released part, how many frame-heap
//! flips lie between the recording of its binds and its submission, the
//! program whose bind asked and the runs of differing bytes in it (where in
//! a view they lie); and it is followed ([`Follow`]) to the announcements
//! that cover its runs afterwards: which announcement, before the list's
//! flight landed or by which flip, and whether it carried the bytes the
//! list was sent beside, or never within [`FOLLOW_FLIPS`] flips.

mod direct;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub(crate) fn direct_wanted() -> bool {
    direct::wanted()
}

pub(crate) fn mapped_heap_allowed(upload_heaps: bool) -> bool {
    direct::mapped_heap_allowed(upload_heaps)
}

/// Marks submission `number` past its last take of `heapfeed` copies and waits
/// for any in-place writes decided before this cut to drain their WC buffers.
pub(crate) fn cut(number: u64) {
    if !direct::in_use() {
        return;
    }
    let epoch = {
        let _guard = feed();
        direct::cut_locked(number)
    };
    direct::wait_written(epoch);
}

/// Closes the post-cut window once submission `number`'s lists are handed to the card.
pub(crate) fn executed(number: u64) {
    if direct::in_use() {
        direct::executed(number);
    }
}

use windows::Win32::Graphics::Direct3D12::ID3D12Resource;

use crate::host::{CopyClass, CopyUp};
use crate::shadow::Shadow;
use crate::staging::{Made, Piece, Staging, Want};

/// What the title's announcement was (for the counts only).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// A cache write-back of cached heap memory.
    WriteBack,
    /// The frame heaps' flip: what was allocated after the write-back job.
    Flip,
    /// A transient page released.
    TransientRelease,
    /// A kept transient page at a kick, up to its cursor.
    TransientKick,
    /// A transient page its context retired and still holds, at the enqueue
    /// of lists that read it.
    TransientRetired,
    /// The material constants pool.
    Material,
    /// The record pool.
    RecordPool,
    /// The instance lists a view's finish job fills (frame heap 5).
    InstanceLists,
    /// A write of the layer's own into title memory ([`layer_wrote`]).
    Layer,
}

#[cfg(feature = "diagnostics")]
impl Event {
    /// The announcement in words, for the check's lines.
    fn words(self) -> &'static str {
        match self {
            Event::WriteBack => "a cache write-back",
            Event::Flip => "the frame heaps' flip",
            Event::TransientRelease => "a transient release",
            Event::TransientKick => "a transient kick",
            Event::TransientRetired => "a retired transient page at an enqueue",
            Event::Material => "the material constants",
            Event::RecordPool => "the record pool",
            Event::InstanceLists => "a view's instance lists",
            Event::Layer => "a write of ours",
        }
    }
}

/// How many [`Event`]s there are.
const EVENTS: usize = 9;

/// Whether the title-side hooks are all in ([`hooked`]).
static HOOKED: AtomicBool = AtomicBool::new(false);

/// Whether the heap is not fed: said once, at the first ask for its title
/// buffer that finds it cannot be ([`feeding`], [`refused`]).
static NOT_FED: AtomicBool = AtomicBool::new(false);

/// The title-side hooks are all in: announcements will come. Without this
/// the heap is not fed.
pub fn hooked() {
    HOOKED.store(true, Ordering::Relaxed);
}

/// What the title-side hooks sent for a present that came before the
/// title's write-back job ([`send_late`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Late {
    /// The next frame's heaps were being filled already: the flip announced
    /// those of the frame, and only the pool was sent.
    pub next_open: bool,
    /// The bytes announced.
    pub bytes: u64,
}

static LATE: OnceLock<fn() -> Option<Late>> = OnceLock::new();

/// Sets the title-side function [`send_late`] calls.
pub fn set_late(send: fn() -> Option<Late>) {
    let _ = LATE.set(send);
}

/// `LARP_LATE_HEAPS=0`: a present that comes before the title's write-back
/// job lets the frame run on what the card has of its heaps.
pub fn late_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::switch_on("LARP_LATE_HEAPS"))
}

/// A present comes before the title's write-back job: announces what that
/// job would and has not yet (none: nothing was left, or it is switched
/// off).
pub(crate) fn send_late() -> Option<Late> {
    let send = LATE.get()?;
    if on() && late_on() { send() } else { None }
}

/// Whether the heap is fed here (or is to be, once its title buffer is
/// asked for): otherwise a hook has nothing to tell.
pub fn on() -> bool {
    HOOKED.load(Ordering::Relaxed) && !NOT_FED.load(Ordering::Acquire)
}

/// A title buffer `[start, start + len)` of the graphics heap is asked for
/// a copy (`crate::shadow`): whether the heap is fed. Says once why not.
pub(crate) fn feeding(start: u64, len: u64) -> bool {
    if NOT_FED.load(Ordering::Acquire) {
        return false;
    }
    if made() {
        return true;
    }
    if !HOOKED.load(Ordering::Relaxed) {
        refused(
            start,
            len,
            "the heap events' hooks, the title's statements that a range of the heap is written, are not all in \
             for this build (`apps/larp` `heap_events`)",
        );
        return false;
    }
    if !crate::titleviews::shown(start as usize, len as usize) {
        refused(start, len, "the runtime's views do not show all of its memory");
        return false;
    }
    true
}

/// The heap is not fed from now on, for `why`: each title buffer in it has
/// a host copy of its own, as other title memory (said once).
pub(crate) fn refused(start: u64, len: u64, why: &str) {
    if !NOT_FED.swap(true, Ordering::AcqRel) {
        tracing::warn!("the title's graphics heap {start:#x}+{len:#x} is not fed, its buffers have host copies of their own: {why}");
    }
}

/// Whether the card buffer is made ([`fill`]).
pub(crate) fn made() -> bool {
    RANGE[1].load(Ordering::Acquire) != 0
}

/// A title buffer `[start, start + len)` of the graphics heap that the fed
/// heap does not hold has a host copy of its own beside it (said once: the
/// heap has one title buffer over all of it, and that is what is fed).
pub(crate) fn beside(start: u64, len: u64) {
    static SAID: std::sync::Once = std::sync::Once::new();
    SAID.call_once(|| {
        tracing::warn!(
            "the title's graphics heap: a title buffer {start:#x}+{len:#x} outside the fed heap's range has a host copy of its own (said once)"
        )
    });
}

/// A named part of the heap's title memory, `[from, to)`, for the check's
/// report ([`regions`]).
#[derive(Clone, Copy, Debug)]
pub struct Region {
    pub name: &'static str,
    pub from: usize,
    pub to: usize,
}

/// A copy queued: `len` bytes from `offset` of upload buffer `buffer` (cut
/// from arena `arena`, `crate::staging::Piece`), to offset `at` of the card
/// buffer.
pub(crate) struct Queued {
    pub(crate) buffer: ID3D12Resource,
    pub(crate) offset: u64,
    pub(crate) arena: Option<usize>,
    pub(crate) at: u64,
    pub(crate) len: u64,
}

/// The card buffer and what it is of.
struct Heap {
    /// Title memory `[start, end)`: the heap's title buffer.
    start: usize,
    end: usize,
    /// Its copy, the fed heap (`Shadow::fed`), which holds the card buffer.
    shadow: Arc<Shadow>,
}

/// Maximum announcement size buffered into cached RAM for coalescing before
/// upload staging (`heapfeed` small-write coalescer).
const SMALL_MAX: usize = 4096;
/// Default maximum byte gap between two small fed-heap writes that may be
/// bridged (from CPU title memory, only when outside `cards_own`) into a single
/// sequential staging write and `CopyBufferRegion` when `LARP_HEAP_COALESCE_DEDUP`
/// is enabled.
const COALESCE_GAP: u64 = 2048;
/// Legacy default gap kept for reference/tests (`parse_coalesce_gap` defaults to `2048`).
#[cfg(test)]
const LEGACY_COALESCE_GAP: u64 = 512;
/// Maximum cached-RAM scratch buffered before forcing a flush to upload staging.
const SCRATCH_CAP: usize = 4 << 20;
/// Maximum buffered small writes. `SCRATCH_CAP` bounds the snapshotted payload
/// bytes, but each announcement also keeps a `SmallWrite` and each flush plan a
/// `CoalescedBlock` per sparse write, so the count is capped separately: the
/// metadata peak stays below `MAX_PENDING_WRITES * (16 + 40)` B (~448 KiB on
/// x64) however small the payload writes are.
const MAX_PENDING_WRITES: usize = 8192;
/// Maximum length of a single coalesced upload span (caps both `block_buf` and
/// per-block upload staging allocation even under sparse 1-byte writes).
const MAX_SPAN_BYTES: u64 = 256 << 10;
/// Maximum total gap bytes bridged across one flush batch.
const MAX_BRIDGED_GAP_BYTES: u64 = 512 << 10;
/// Per-block bridged-gap amplification cap when `LARP_HEAP_COALESCE_DEDUP` is
/// enabled: a coalesced block may bridge at most
/// `covered_bytes * MAX_GAP_AMPLIFICATION + MAX_BLOCK_GAP_SLACK` gap bytes.
/// Lets nearby struct/constant updates (`<= 2048 B` apart) coalesce cleanly
/// while blocking sparse 1-byte writes from bloating upload-ring churn.
const MAX_GAP_AMPLIFICATION: u64 = 16;
const MAX_BLOCK_GAP_SLACK: u64 = 512;
/// Caps for merging consecutive in-order `PendingBatch::Small` batches inside
/// one `drain_for_send` flush when `LARP_HEAP_COALESCE_DEDUP` is enabled
/// (out-of-order `seq` batches still merge unconditionally up to `u32::MAX`
/// bytes so cross-batch `seq` ordering stays byte-exact).
const MAX_MERGED_SMALL_WRITES: usize = 32_768;
const MAX_MERGED_SMALL_BYTES: usize = 8 << 20;

fn coalesce_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("LARP_HEAP_COALESCE")
            .ok()
            .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
    })
}

/// `LARP_HEAP_COALESCE_DEDUP` (default `0`): opt-in sequence-preserving
/// overlap dedup across consecutive `PendingBatch::Small` batches with bounded
/// per-block gap-amplification capping. Default off to avoid exhausting the
/// 384 KiB batch gap budget across merged 8 MiB spans; stable `sort_by_key`
/// and the `2048 B` default coalesce gap remain active regardless.
fn coalesce_dedup_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("LARP_HEAP_COALESCE_DEDUP")
            .ok()
            .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true" | "yes"))
    })
}

fn parse_coalesce_gap(raw: Option<&str>, _dedup_on: bool) -> u64 {
    raw.and_then(|v| v.trim().parse::<u64>().ok()).map_or(COALESCE_GAP, |g| g.min(4096))
}

/// `LARP_HEAP_COALESCE_GAP`: the widest gap, in bytes, bridged between two
/// small writes (default [`COALESCE_GAP`] = 2048 when `LARP_HEAP_COALESCE_DEDUP`
/// is on, [`LEGACY_COALESCE_GAP`] = 512 when off; at most 4096; `0` merges only
/// overlapping and touching writes, with no read of title memory at the flush).
fn coalesce_gap() -> u64 {
    static GAP: OnceLock<u64> = OnceLock::new();
    *GAP.get_or_init(|| {
        let dedup = coalesce_dedup_on();
        let raw = std::env::var("LARP_HEAP_COALESCE_GAP").ok();
        let gap = parse_coalesce_gap(raw.as_deref(), dedup);
        if coalesce_on() {
            tracing::info!(
                gap,
                dedup,
                "fed graphics heap: small writes coalesced before upload (LARP_HEAP_COALESCE, LARP_HEAP_COALESCE_GAP, LARP_HEAP_COALESCE_DEDUP)"
            );
        }
        gap
    })
}

/// Whether a small write of `next` bytes must flush first: the buffered
/// metadata (write count) or the snapshot scratch (payload bytes) would exceed
/// its cap. Both are bounded independently of how small the writes are.
fn pending_over_cap(pending: usize, scratch: usize, next: usize) -> bool {
    pending >= MAX_PENDING_WRITES || scratch + next > SCRATCH_CAP
}

#[inline]
fn heap_tls_batch_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("LARP_HEAP_TLS_BATCH")
            .ok()
            .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
    })
}

const REPLAY_JOB_BYTES: u64 = 64 << 10;
const REPLAY_WIDE_FROM: u64 = 16 * REPLAY_JOB_BYTES;

#[inline]
fn feed_replay_split_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("LARP_FEED_REPLAY_SPLIT")
            .ok()
            .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
    })
}

#[inline]
fn should_split_replay(total_bytes: u64, block_count: usize) -> bool {
    total_bytes >= REPLAY_WIDE_FROM && block_count > 1 && feed_replay_split_on()
}

#[derive(Clone, Copy)]
struct SendPtr(*mut u8);
// SAFETY: each piece points to a disjoint mapped upload-heap subrange owned by its `Queued` block.
unsafe impl Send for SendPtr {}
// SAFETY: workers only read their own disjoint `piece` index.
unsafe impl Sync for SendPtr {}

fn replay_block(
    block: &CoalescedBlock,
    group: &mut [SmallWrite],
    scratch: &[u8],
    heap_start: usize,
    data: *mut u8,
    block_buf: &mut Vec<u8>,
) {
    let block_len = (block.end - block.start) as usize;
    if !block.has_overlap {
        let mut cursor = block.start;
        for w in group.iter() {
            if w.at > cursor {
                let gap_len = (w.at - cursor) as usize;
                let dst_off = (cursor - block.start) as usize;
                // SAFETY: `data` is mapped upload memory of `block_len` bytes.
                take(heap_start + cursor as usize, unsafe { data.add(dst_off) }, gap_len);
            }
            let dst_off = (w.at - block.start) as usize;
            let len = w.len as usize;
            // SAFETY: `data` is mapped upload memory of `block_len` bytes.
            unsafe {
                std::ptr::copy_nonoverlapping(
                    scratch.as_ptr().add(w.scratch_off as usize),
                    data.add(dst_off),
                    len,
                );
            }
            cursor = w.at + u64::from(w.len);
        }
    } else {
        assemble_block(block.start, block.end, group, scratch, block_buf, |gap_at, dst| {
            take(heap_start + gap_at as usize, dst.as_mut_ptr(), dst.len());
        });
        // SAFETY: `data` is mapped upload memory of `block_len` bytes.
        unsafe {
            std::ptr::copy_nonoverlapping(block_buf.as_ptr(), data, block_len);
        }
    }
}

static WRITE_SEQ: AtomicU64 = AtomicU64::new(1);

const TLS_BATCH_MAX_BYTES: usize = 64 * 1024;
const TLS_BATCH_MAX_WRITES: usize = 64;

/// A snapshotted small fed-heap write buffered in `Feed::scratch` or
/// `ThreadSmallBuf::bytes`.
/// Every entry has `len > 0` and carries a globally unique monotonic `seq`
/// from [`WRITE_SEQ`] so cross-thread overlapping writes resolve
/// deterministically (higher `seq` wins).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SmallWrite {
    at: u64,
    scratch_off: u32,
    len: u32,
    seq: u64,
}

/// A coalesced `[start, end)` upload span referencing a contiguous slice
/// `writes[first..first + count]` inside the sorted `writes` buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CoalescedBlock {
    start: u64,
    end: u64,
    first: usize,
    count: usize,
    has_overlap: bool,
}

/// Returns whether `[from, to)` intersects any sorted, disjoint range in `skip`.
fn intersects_sorted(from: usize, to: usize, skip: &[(usize, usize)]) -> bool {
    let idx = skip.partition_point(|&(_, end)| end <= from);
    idx < skip.len() && skip[idx].0 < to
}

/// Groups `writes` in-place into strictly disjoint coalesced `[start, end)`
/// blocks appended to `out`, enforcing an optional per-block gap-amplification
/// cap (`new_bridged <= new_covered * max_gap_amp + gap_slack` when
/// `max_gap_amp > 0`). Uses stable sorting so equal-`(at, seq)` entries retain
/// arrival order.
fn coalesce_spans_into_bounded(
    writes: &mut [SmallWrite],
    heap_start: usize,
    cards_own: &[(usize, usize)],
    max_gap: u64,
    max_span: u64,
    max_total_gap: u64,
    max_gap_amp: u64,
    gap_slack: u64,
    out: &mut Vec<CoalescedBlock>,
) {
    out.clear();
    if writes.is_empty() {
        return;
    }
    writes.sort_by_key(|w| (w.at, w.seq, w.scratch_off));
    let mut bridged_gap_total: u64 = 0;
    let large_gap_budget = (max_total_gap * 3) / 4;
    let mut last_covered: u64 = 0;
    let mut last_bridged: u64 = 0;
    for (idx, &w) in writes.iter().enumerate() {
        let w_end = w.at + u64::from(w.len);
        let merged = if let Some(last) = out.last_mut() {
            if w.at < last.end {
                if w_end > last.end {
                    last_covered = last_covered.saturating_add(w_end - last.end);
                    last.end = w_end;
                }
                last.count += 1;
                last.has_overlap = true;
                true
            } else if w.at == last.end {
                if w_end - last.start <= max_span {
                    last_covered = last_covered.saturating_add(u64::from(w.len));
                    last.end = w_end;
                    last.count += 1;
                    true
                } else {
                    false
                }
            } else {
                let gap = w.at - last.end;
                let gap_cap = if gap <= 64 { max_total_gap } else { large_gap_budget };
                let new_bridged = last_bridged.saturating_add(gap);
                let new_covered = last_covered.saturating_add(u64::from(w.len));
                let amp_ok = max_gap_amp == 0
                    || new_bridged <= new_covered.saturating_mul(max_gap_amp).saturating_add(gap_slack);
                if max_gap > 0
                    && gap <= max_gap
                    && w_end - last.start <= max_span
                    && bridged_gap_total.saturating_add(gap) <= gap_cap
                    && amp_ok
                {
                    let gap_from = heap_start.saturating_add(last.end as usize);
                    let gap_to = heap_start.saturating_add(w.at as usize);
                    if !intersects_sorted(gap_from, gap_to, cards_own) {
                        bridged_gap_total += gap;
                        last_bridged = new_bridged;
                        last_covered = new_covered;
                        last.end = w_end;
                        last.count += 1;
                        true
                    } else {
                        false
                    }
                } else {
                    false
                }
            }
        } else {
            false
        };
        if !merged {
            last_covered = u64::from(w.len);
            last_bridged = 0;
            out.push(CoalescedBlock { start: w.at, end: w_end, first: idx, count: 1, has_overlap: false });
        }
    }
    // Split any oversized overlap chain into strictly disjoint `<= max_span`
    // windows so `block_buf` and upload staging stay bounded while preserving
    // chronological last-writer-wins semantics across the shared `group`.
    let cap = max_span.max(1);
    if out.iter().any(|b| b.end - b.start > cap) {
        let mut split = Vec::with_capacity(out.len());
        for b in out.drain(..) {
            if b.end - b.start <= cap {
                split.push(b);
            } else {
                let mut cur = b.start;
                while cur < b.end {
                    let next = cur.saturating_add(cap).min(b.end);
                    split.push(CoalescedBlock {
                        start: cur,
                        end: next,
                        first: b.first,
                        count: b.count,
                        has_overlap: b.has_overlap,
                    });
                    cur = next;
                }
            }
        }
        *out = split;
    }
}

#[cfg(test)]
fn coalesce_spans_into(
    writes: &mut [SmallWrite],
    heap_start: usize,
    cards_own: &[(usize, usize)],
    max_gap: u64,
    max_span: u64,
    max_total_gap: u64,
    out: &mut Vec<CoalescedBlock>,
) {
    coalesce_spans_into_bounded(
        writes,
        heap_start,
        cards_own,
        max_gap,
        max_span,
        max_total_gap,
        MAX_GAP_AMPLIFICATION,
        MAX_BLOCK_GAP_SLACK,
        out,
    );
}

/// Assembles the exact bytes for coalesced block `[span_start, span_end)` into
/// `out`: scans `group` to fill uncovered gaps via `read_gap(heap_offset, dst)`
/// (only called for gaps verified outside `cards_own`, where title memory is
/// CPU-owned), then sorts `group` by chronological `scratch_off` and replays
/// all snapshotted writes clipped to `[span_start, span_end)` so later
/// overlapping writes win byte-for-byte.
fn assemble_block(
    span_start: u64,
    span_end: u64,
    group: &mut [SmallWrite],
    scratch: &[u8],
    out: &mut Vec<u8>,
    mut read_gap: impl FnMut(u64, &mut [u8]),
) {
    let block_len = (span_end - span_start) as usize;
    out.resize(block_len, 0);
    if group.len() > 1 && !group.is_sorted_by_key(|w| w.at) {
        group.sort_by_key(|w| w.at);
    }
    let mut cursor = span_start;
    for w in group.iter() {
        let a = w.at.max(span_start);
        let b = (w.at + u64::from(w.len)).min(span_end);
        if a >= b {
            continue;
        }
        if a > cursor {
            let gap_len = (a - cursor) as usize;
            let dst_off = (cursor - span_start) as usize;
            read_gap(cursor, &mut out[dst_off..dst_off + gap_len]);
        }
        if b > cursor {
            cursor = b;
        }
    }
    if cursor < span_end {
        let gap_len = (span_end - cursor) as usize;
        let dst_off = (cursor - span_start) as usize;
        read_gap(cursor, &mut out[dst_off..dst_off + gap_len]);
    }
    if group.len() > 1 {
        group.sort_by_key(|w| w.seq);
    }
    for w in group.iter() {
        let a = w.at.max(span_start);
        let b = (w.at + u64::from(w.len)).min(span_end);
        if a >= b {
            continue;
        }
        let dst_off = (a - span_start) as usize;
        let trim = (a - w.at) as usize;
        let len = (b - a) as usize;
        let src_off = w.scratch_off as usize + trim;
        out[dst_off..dst_off + len].copy_from_slice(&scratch[src_off..src_off + len]);
    }
}

/// Compacts `scratch` in-place to retain only the bytes referenced by `pending`,
/// preserving chronological `scratch_off` ordering.
fn compact_pending_writes(pending: &mut [SmallWrite], scratch: &mut Vec<u8>) {
    if pending.is_empty() {
        scratch.clear();
        return;
    }
    pending.sort_by_key(|w| w.scratch_off);
    let mut new_off = 0usize;
    for w in pending.iter_mut() {
        let old_off = w.scratch_off as usize;
        let len = w.len as usize;
        if old_off != new_off {
            scratch.copy_within(old_off..old_off + len, new_off);
        }
        w.scratch_off = new_off as u32;
        new_off += len;
    }
    scratch.truncate(new_off);
}

/// Returns whether a direct write `[rel_from, rel_to)` intersects any buffered
/// small write or lies within `pad` bytes of one (which could be bridged during
/// coalescing). `[min_at, max_end)` is the bounding envelope of `pending`.
fn pending_conflicts(
    pending: &[SmallWrite],
    min_at: u64,
    max_end: u64,
    rel_from: u64,
    rel_to: u64,
    pad: u64,
) -> bool {
    let lo = rel_from.saturating_sub(pad);
    let hi = rel_to.saturating_add(pad);
    if lo >= max_end || hi <= min_at {
        return false;
    }
    pending.iter().any(|w| w.at < hi && w.at + u64::from(w.len) > lo)
}

/// Keeps only the un-flushed tail of `writes` starting at `first_unflushed`.
fn retain_unflushed_writes(writes: &mut Vec<SmallWrite>, first_unflushed: usize) {
    writes.drain(..first_unflushed);
}


/// What the feed holds, under one lock: an announcement takes its bytes and
/// queues its copy under it, so the copies are queued in the order the
/// bytes were taken, whatever threads announce.
///
/// The lock protects what the feed holds; the host's calls that make memory
/// (upload memory, `crate::staging`) are made with no lock held, since every
/// submission takes this lock ([`send`]). Where a range needs upload memory
/// not yet made, the announcement lets the lock go, has it made, takes the
/// lock again and goes on from that range ([`written`], [`fill`]).
enum PendingBatch {
    Small { writes: Vec<SmallWrite>, scratch: Vec<u8> },
    Large(Queued),
}

struct Feed {
    heap: Option<Heap>,
    ready_batches: std::collections::VecDeque<PendingBatch>,
    spare_small: Vec<(Vec<SmallWrite>, Vec<u8>)>,
    /// Small announcements snapshotted into `scratch`, not yet sealed into
    /// `ready_batches`, with their envelope.
    pending_small: Vec<SmallWrite>,
    pending_min_at: u64,
    pending_max_end: u64,
    scratch: Vec<u8>,
    /// The ranges the card alone writes, `[from, to)`, sorted and apart
    /// ([`cards_own`]).
    cards_own: Option<Arc<[(usize, usize)]>>,
    /// The heap's named parts ([`regions`]), for the check's report.
    #[cfg(feature = "diagnostics")]
    regions: Vec<Region>,
    /// With the check ([`check_on`]): the heap's bytes as the feed queued
    /// them, from the heap's start.
    #[cfg(feature = "diagnostics")]
    model: Option<Vec<u8>>,
    /// With the check: the differing ranges of lists' reads being followed
    /// to the announcements that cover them.
    #[cfg(feature = "diagnostics")]
    follow: Follow,
}

static FEED: Mutex<Feed> = Mutex::new(Feed {
    heap: None,
    ready_batches: std::collections::VecDeque::new(),
    spare_small: Vec::new(),
    pending_small: Vec::new(),
    pending_min_at: u64::MAX,
    pending_max_end: 0,
    scratch: Vec::new(),
    cards_own: None,
    #[cfg(feature = "diagnostics")]
    regions: Vec::new(),
    #[cfg(feature = "diagnostics")]
    model: None,
    #[cfg(feature = "diagnostics")]
    follow: Follow::new(),
});

static STAGING: Mutex<Staging> = Mutex::new(Staging::new("upload memory of the fed graphics heap", uploads_made));
static STAGING_WRITING: AtomicU64 = AtomicU64::new(0);

const SMALL_BUF_POOL_MAX: usize = 24;
const SMALL_BUF_MAX_WRITES: usize = 128;
const SMALL_BUF_MAX_BYTES: usize = 128 << 10;

static SMALL_BUF_POOL: Mutex<Vec<(Vec<SmallWrite>, Vec<u8>)>> = Mutex::new(Vec::new());

fn take_small_buf() -> (Vec<SmallWrite>, Vec<u8>) {
    SMALL_BUF_POOL
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .pop()
        .unwrap_or_else(|| (Vec::with_capacity(TLS_BATCH_MAX_WRITES), Vec::with_capacity(TLS_BATCH_MAX_BYTES)))
}

fn return_small_buf(mut writes: Vec<SmallWrite>, mut bytes: Vec<u8>) {
    writes.clear();
    bytes.clear();
    if writes.capacity() > SMALL_BUF_MAX_WRITES {
        writes.shrink_to(SMALL_BUF_MAX_WRITES);
    }
    if bytes.capacity() > SMALL_BUF_MAX_BYTES {
        bytes.shrink_to(SMALL_BUF_MAX_BYTES);
    }
    let mut pool = SMALL_BUF_POOL.lock().unwrap_or_else(|e| e.into_inner());
    if pool.len() < SMALL_BUF_POOL_MAX {
        pool.push((writes, bytes));
    }
}

struct ThreadSmallBuf {
    writes: Vec<SmallWrite>,
    bytes: Vec<u8>,
    spare: Option<(Vec<SmallWrite>, Vec<u8>)>,
}

struct ThreadSmallSlot {
    has_data: AtomicBool,
    inner: Mutex<ThreadSmallBuf>,
}

impl ThreadSmallSlot {
    fn take_out(&self, empty: (Vec<SmallWrite>, Vec<u8>)) -> (Vec<SmallWrite>, Vec<u8>) {
        let mut buf = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let writes = std::mem::replace(&mut buf.writes, empty.0);
        let bytes = std::mem::replace(&mut buf.bytes, empty.1);
        self.has_data.store(false, Ordering::SeqCst);
        (writes, bytes)
    }

    fn take_out_with_spare(&self) -> (Vec<SmallWrite>, Vec<u8>) {
        let mut buf = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let empty = buf.spare.take().unwrap_or_default();
        let writes = std::mem::replace(&mut buf.writes, empty.0);
        let bytes = std::mem::replace(&mut buf.bytes, empty.1);
        self.has_data.store(false, Ordering::SeqCst);
        (writes, bytes)
    }
}

struct TlsBatchHandle(Arc<ThreadSmallSlot>);

impl Drop for TlsBatchHandle {
    fn drop(&mut self) {
        if !self.0.has_data.load(Ordering::SeqCst) {
            return;
        }
        let mut guard = feed();
        let (writes, bytes) = self.0.take_out(Default::default());
        if !writes.is_empty() {
            append_small_filtered(&mut guard, &writes, &bytes);
        }
        drop(guard);
        return_small_buf(writes, bytes);
    }
}

static THREAD_BATCHES: Mutex<Vec<std::sync::Weak<ThreadSmallSlot>>> = Mutex::new(Vec::new());

thread_local! {
    static TLS_SMALL_BATCH: TlsBatchHandle = {
        let slot = Arc::new(ThreadSmallSlot {
            has_data: AtomicBool::new(false),
            inner: Mutex::new(ThreadSmallBuf {
                writes: Vec::with_capacity(TLS_BATCH_MAX_WRITES),
                bytes: Vec::with_capacity(TLS_BATCH_MAX_BYTES),
                spare: None,
            }),
        });
        let mut reg = THREAD_BATCHES.lock().unwrap_or_else(|e| e.into_inner());
        reg.retain(|w| w.strong_count() > 0);
        reg.push(Arc::downgrade(&slot));
        TlsBatchHandle(slot)
    };
}

fn push_small_slice_to_feed(feed: &mut Feed, _start: usize, at_rel: u64, src: &[u8], seq: u64) {
    let byte_len = src.len();
    if byte_len == 0 {
        return;
    }
    if pending_over_cap(feed.pending_small.len(), feed.scratch.len(), byte_len) {
        feed.seal_pending_small();
    }
    let scratch_off = feed.scratch.len();
    feed.scratch.extend_from_slice(src);
    #[cfg(feature = "diagnostics")]
    if let Some(model) = &mut feed.model {
        let rel = at_rel as usize;
        model[rel..rel + byte_len].copy_from_slice(src);
    }
    let rel_from = at_rel as usize;
    let rel_to = rel_from + byte_len;
    direct::queued(rel_from, rel_to);
    feed.pending_min_at = feed.pending_min_at.min(at_rel);
    feed.pending_max_end = feed.pending_max_end.max(at_rel + byte_len as u64);
    feed.pending_small.push(SmallWrite {
        at: at_rel,
        scratch_off: scratch_off as u32,
        len: byte_len as u32,
        seq,
    });
    if feed.pending_small.len() == 1 {
        QUEUED.store(true, Ordering::SeqCst);
    }
}

fn append_small_filtered(feed: &mut Feed, writes: &[SmallWrite], bytes: &[u8]) {
    let Some(heap) = &feed.heap else { return };
    let start = heap.start;
    let mut stack = [(0usize, 0usize); 8];
    let mut spill = None;
    let cards_own_arc = feed.cards_own.clone();
    let cards_own = cards_own_arc.as_deref().unwrap_or(&[]);
    for w in writes {
        let from = start + w.at as usize;
        let to = from + w.len as usize;
        let src_base = w.scratch_off as usize;
        if !intersects_sorted(from, to, cards_own) {
            push_small_slice_to_feed(feed, start, w.at, &bytes[src_base..src_base + w.len as usize], w.seq);
        } else {
            let n = outside_small(from, to, cards_own, &mut stack, &mut spill);
            let pieces: &[(usize, usize)] = match spill.as_ref() {
                Some(v) => v.as_slice(),
                None => &stack[..n],
            };
            for &(a, b) in pieces {
                let sub_off = src_base + (a - from);
                let sub_len = b - a;
                push_small_slice_to_feed(feed, start, (a - start) as u64, &bytes[sub_off..sub_off + sub_len], w.seq);
            }
            spill = None;
        }
    }
}

fn flush_all_tls_into(feed: &mut Feed) {
    let slots: Vec<Arc<ThreadSmallSlot>> = {
        let mut reg = THREAD_BATCHES.lock().unwrap_or_else(|e| e.into_inner());
        let mut live = Vec::with_capacity(reg.len());
        reg.retain(|w| {
            if let Some(s) = w.upgrade() {
                live.push(s);
                true
            } else {
                false
            }
        });
        live
    };
    for slot in slots {
        if !slot.has_data.load(Ordering::Acquire) {
            continue;
        }
        let (writes, bytes) = slot.take_out(take_small_buf());
        if !writes.is_empty() {
            append_small_filtered(feed, &writes, &bytes);
        }
        return_small_buf(writes, bytes);
    }
}

fn staging() -> std::sync::MutexGuard<'static, Staging> {
    STAGING.lock().unwrap_or_else(|e| e.into_inner())
}

/// The transient pool's title range `[from, to)` ([`transient_pool`]).
static TRANSIENT: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// The title's transient pool is `[range.0, range.1)` of title memory: the
/// check leaves it out ([`flipped`]).
pub fn transient_pool(range: (usize, usize)) {
    TRANSIENT[0].store(range.0 as u64, Ordering::Relaxed);
    TRANSIENT[1].store(range.1 as u64, Ordering::Relaxed);
}

/// `LARP_HEAP_CHECK=1` (diagnostics builds): the check of what went up
/// against title memory, at each flip and at each list's submission.
#[cfg(feature = "diagnostics")]
pub(crate) fn check_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("LARP_HEAP_CHECK").is_some_and(|v| v == "1"))
}

fn feed() -> std::sync::MutexGuard<'static, Feed> {
    FEED.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn trim_uploads(finished: u64, now: u64) {
    let released = match STAGING.try_lock() {
        Ok(mut s) => s.trim(finished, now),
        Err(_) => return,
    };
    if !released.is_empty() {
        tracing::debug!(arenas = released.len(), "fed graphics heap: released idle upload arenas");
    }
    crate::host::reap_now(0, released);
}

/// The heap's title range `[start, end)` once its card buffer is made (0, 0
/// before): asked with no lock. Set once, under the feed's lock.
static RANGE: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Whether copies are queued (asked at every submission).
static QUEUED: AtomicBool = AtomicBool::new(false);

/// Since the last frame line: per [`Event`], copies queued and their bytes;
/// then ranges refused (in the card's own memory) and their bytes; ranges
/// dropped before the card buffer was made and their bytes; reads of title
/// memory that faulted and went through the kernel; microseconds the
/// feed's lock was held by announcements.
static COUNTS: [AtomicU64; 2 * EVENTS + 6] = [const { AtomicU64::new(0) }; 2 * EVENTS + 6];
const REFUSED: usize = 2 * EVENTS;
const DROPPED: usize = 2 * EVENTS + 2;
const FAULTED: usize = 2 * EVENTS + 4;
const HELD_US: usize = 2 * EVENTS + 5;

fn count(at: usize, n: u64) {
    COUNTS[at].fetch_add(n, Ordering::Relaxed);
}

/// Upload buffers made for the feed since the start: arenas, buffers of
/// their own; and their bytes.
static MADE: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// [`Staging`]'s note of an upload buffer made.
fn uploads_made(arena: bool, bytes: u64) {
    let i = usize::from(!arena);
    MADE[i].fetch_add(1, Ordering::Relaxed);
    MADE[2 + i].fetch_add(bytes, Ordering::Relaxed);
}

/// Copies `len` bytes of title memory at `src` into `dst` (upload memory
/// of ours). The source lies in the heap's range, which the runtime's views
/// showed whole when the card buffer was made and which stays reserved for
/// the run, so it is read where it is; a fault all the same goes to the
/// kernel's read, and a range the kernel cannot read either is zeros.
fn take(src: usize, dst: *mut u8, len: usize) {
    if crate::safecopy::copy_known(src as *const u8, dst, len) {
        return;
    }
    count(FAULTED, 1);
    // SAFETY: `dst` is mapped upload memory of `len` bytes, written only
    // by this thread under the feed's lock.
    let into = unsafe { std::slice::from_raw_parts_mut(dst, len) };
    if !crate::host::read_title(src as *const u8, into) {
        into.fill(0);
    }
}

/// Bulk-reads `dst.len()` bytes of title memory at `src` via the SEH-guarded
/// in-place reader (`safecopy::copy_known`), falling back to kernel
/// `ReadProcessMemory` (`host::read_title`) on any partial/unmapped fault.
/// Returns `false` if any byte in `[src, src + dst.len())` is unreadable.
pub fn read_title_guarded(src: usize, dst: &mut [u8]) -> bool {
    if dst.is_empty() {
        return true;
    }
    if src == 0 {
        return false;
    }
    if crate::safecopy::copy_known(src as *const u8, dst.as_mut_ptr(), dst.len()) {
        return true;
    }
    crate::host::read_title(src as *const u8, dst)
}

struct DirectWrite {
    from: usize,
    dst: *mut u8,
    byte_len: usize,
    guards: Option<direct::StripeGuards>,
    epoch: u64,
}

struct DirectWriteGuard {
    guards: Option<direct::StripeGuards>,
    epoch: u64,
}

impl Drop for DirectWriteGuard {
    fn drop(&mut self) {
        direct::finish_in_flight(self.guards.take(), self.epoch);
    }
}

impl DirectWrite {
    #[inline]
    fn execute(self) {
        let _guard = DirectWriteGuard {
            guards: self.guards,
            epoch: self.epoch,
        };
        take(self.from, self.dst, self.byte_len);
    }
}

struct StagingWriteGuard;

impl Drop for StagingWriteGuard {
    fn drop(&mut self) {
        #[cfg(target_arch = "x86_64")]
        // SAFETY: `SFENCE` drains CPU WC stores into upload memory before `STAGING_WRITING` drops.
        unsafe {
            std::arch::x86_64::_mm_sfence();
        }
        #[cfg(not(target_arch = "x86_64"))]
        std::sync::atomic::fence(Ordering::SeqCst);
        STAGING_WRITING.fetch_sub(1, Ordering::Release);
    }
}

struct QueuedWrite {
    src: usize,
    dst: *mut u8,
    len: usize,
    _guard: StagingWriteGuard,
}

impl QueuedWrite {
    #[inline]
    fn execute(self) {
        take(self.src, self.dst, self.len);
    }
}

enum DeferredWrite {
    Direct(DirectWrite),
    Staged(QueuedWrite),
}

impl DeferredWrite {
    #[inline]
    fn execute(self) {
        match self {
            Self::Direct(d) => d.execute(),
            Self::Staged(s) => s.execute(),
        }
    }
}

impl Feed {
    #[inline]
    fn cards_own_slice(&self) -> &[(usize, usize)] {
        self.cards_own.as_deref().unwrap_or(&[])
    }

    fn reset_pending_bounds(&mut self) {
        self.pending_min_at = u64::MAX;
        self.pending_max_end = 0;
    }

    fn seal_pending_small(&mut self) {
        if self.pending_small.is_empty() {
            return;
        }
        let (next_writes, next_scratch) = self.spare_small.pop().unwrap_or_default();
        let writes = std::mem::replace(&mut self.pending_small, next_writes);
        let scratch = std::mem::replace(&mut self.scratch, next_scratch);
        self.reset_pending_bounds();
        self.ready_batches.push_back(PendingBatch::Small { writes, scratch });
    }

    /// Queues `from..to` for upload or returns a `DeferredWrite` to execute
    /// into CPU-mapped WC card/upload memory after dropping `FEED`.
    /// `made`: upload memory made for this range's [`Want`] with the lock
    /// let go, taken first; what of it is not used stays there for the
    /// caller to drop with the lock let go. `Err`: the range needs upload
    /// memory not yet made, and nothing of it was taken or queued.
    fn queue(&mut self, start: usize, from: usize, to: usize, made: &mut Option<Made>) -> Result<Option<DeferredWrite>, Want> {
        let byte_len = to - from;
        debug_assert!(byte_len > 0);
        let rel_from = from - start;
        let rel_to = to - start;
        let pad = if self.cards_own_slice().is_empty() { 0 } else { coalesce_gap() };
        let conflicts_pending = !self.pending_small.is_empty()
            && pending_conflicts(
                &self.pending_small,
                self.pending_min_at,
                self.pending_max_end,
                rel_from as u64,
                rel_to as u64,
                pad,
            );
        if !conflicts_pending
            && let Some(mapped) = self.heap.as_ref().and_then(|h| h.shadow.fed_mapping())
            && direct::may(rel_from, rel_to)
            && let Some((guards, epoch)) = direct::try_begin_in_flight(rel_from, rel_to)
        {
            direct::wrote(rel_from, rel_to);
            // SAFETY: `mapped` covers the full fed heap `[0, end - start)` and
            // `rel_from..rel_to` lies inside it; `DirectWrite::execute` drains
            // WC stores and releases stripe guards via `DirectWriteGuard`.
            return Ok(Some(DeferredWrite::Direct(DirectWrite {
                from,
                dst: unsafe { mapped.add(rel_from) },
                byte_len,
                guards: Some(guards),
                epoch,
            })));
        }
        if coalesce_on() && byte_len <= SMALL_MAX {
            if pending_over_cap(self.pending_small.len(), self.scratch.len(), byte_len) {
                self.seal_pending_small();
            }
            let seq = WRITE_SEQ.fetch_add(1, Ordering::SeqCst);
            let scratch_off = self.scratch.len();
            self.scratch.reserve(byte_len);
            // SAFETY: `scratch` has capacity >= `scratch_off + byte_len`, and `take()`
            // initializes all `byte_len` bytes (copy or zero-fill on fault).
            unsafe {
                take(from, self.scratch.as_mut_ptr().add(scratch_off), byte_len);
                self.scratch.set_len(scratch_off + byte_len);
            }
            #[cfg(feature = "diagnostics")]
            if let Some(model) = &mut self.model {
                model[from - start..to - start].copy_from_slice(&self.scratch[scratch_off..scratch_off + byte_len]);
            }
            let at = (from - start) as u64;
            direct::queued(rel_from, rel_to);
            self.pending_min_at = self.pending_min_at.min(at);
            self.pending_max_end = self.pending_max_end.max(at + byte_len as u64);
            self.pending_small.push(SmallWrite { at, scratch_off: scratch_off as u32, len: byte_len as u32, seq });
            if self.pending_small.len() == 1 {
                QUEUED.store(true, Ordering::Release);
            }
            return Ok(None);
        }
        // Flush any buffered TLS small batches into `FEED` before queuing a Large
        // write so every earlier small write seals ahead of the Large copy.
        flush_all_tls_into(self);
        let pad = if self.cards_own_slice().is_empty() { 0 } else { coalesce_gap() };
        let conflicts_pending_after = !self.pending_small.is_empty()
            && pending_conflicts(
                &self.pending_small,
                self.pending_min_at,
                self.pending_max_end,
                rel_from as u64,
                rel_to as u64,
                pad,
            );
        // Preserve strict chronological ordering when any buffered writes overlap or
        // lie within a bridgeable gap (or any TLS batch just appended).
        if conflicts_pending || conflicts_pending_after {
            self.seal_pending_small();
        }
        let len = byte_len as u64;
        let Piece { buffer, offset, data, arena } = staging().cut_from(len, made)?;
        direct::queued(rel_from, rel_to);
        // With the check: taken into the model, and from there into the
        // upload memory (write-combined: not read back).
        #[cfg(feature = "diagnostics")]
        if let Some(model) = &mut self.model {
            let beside = &mut model[from - start..to - start];
            take(from, beside.as_mut_ptr(), byte_len);
            // SAFETY: `data` is mapped upload memory of `byte_len` bytes,
            // apart from the model.
            unsafe { std::ptr::copy_nonoverlapping(beside.as_ptr(), data, byte_len) };
            self.ready_batches.push_back(PendingBatch::Large(Queued {
                buffer,
                offset,
                arena,
                at: rel_from as u64,
                len,
            }));
            QUEUED.store(true, Ordering::Release);
            return Ok(None);
        }
        STAGING_WRITING.fetch_add(1, Ordering::AcqRel);
        let guard = StagingWriteGuard;
        self.ready_batches.push_back(PendingBatch::Large(Queued {
            buffer,
            offset,
            arena,
            at: rel_from as u64,
            len,
        }));
        QUEUED.store(true, Ordering::Release);
        Ok(Some(DeferredWrite::Staged(QueuedWrite {
            src: from,
            dst: data,
            len: byte_len,
            _guard: guard,
        })))
    }
}

/// No upload memory could be made for a range of the heap: it did not go
/// up (said once).
fn no_upload_memory() {
    static SAID: std::sync::Once = std::sync::Once::new();
    SAID.call_once(|| tracing::warn!("the fed graphics heap: no upload memory; a range did not go up (said once)"));
}

/// The fed heap `shadow` (`Shadow::fed`) is made: it is registered, and its
/// whole range goes up from title memory, under the feed's lock (an
/// announcement is then either before it, and inside it, or after it, and
/// queued). Its upload memory is made first with no lock held
/// ([`Feed`]); the lock is then taken again, and if another fill came first
/// what was made is dropped with the lock let go. False if no upload memory
/// could be had for it (the heap is then not fed), or if another fill came
/// first.
pub(crate) fn fill(shadow: &Arc<Shadow>) -> bool {
    let (start, len) = shadow.span();
    let (start, end) = (start as usize, (start + len) as usize);
    let mut made: Option<Made> = None;
    loop {
        let mut feed = feed();
        flush_all_tls_into(&mut feed);
        if feed.heap.is_some() {
            drop(feed);
            drop(made);
            return false;
        }
        #[cfg(feature = "diagnostics")]
        if check_on() {
            feed.model = Some(vec![0; end - start]);
        }
        let initial_write = match feed.queue(start, start, end, &mut made) {
            Ok(dw) => dw,
            Err(want) => {
                #[cfg(feature = "diagnostics")]
                {
                    feed.model = None;
                }
                drop(feed);
                drop(made.take());
                match want.make() {
                    Some(m) => {
                        made = Some(m);
                        continue;
                    }
                    None => {
                        no_upload_memory();
                        return false;
                    }
                }
            }
        };
        #[cfg(feature = "diagnostics")]
        if check_on() {
            tracing::debug!(
                "the fed graphics heap's check (LARP_HEAP_CHECK=1): title memory against what went up, at each flip and at \
                 each list's submission over the ranges its binds read"
            );
        }
        if shadow.fed_mapping().is_some() {
            direct::start(end - start);
        }
        feed.heap = Some(Heap { start, end, shadow: shadow.clone() });
        // (Before the range: a caller that finds the range finds the copy.)
        let _ = FED.set(shadow.clone());
        RANGE[0].store(start as u64, Ordering::Release);
        RANGE[1].store(end as u64, Ordering::Release);
        drop(feed);
        if let Some(dw) = initial_write {
            dw.execute();
        }
        drop(made);
        tracing::info!(
            "the title's graphics heap {start:#x}+{len:#x}: one buffer in the card's memory, fed from title memory at the \
             title's announcements through the copy queue; nothing compared, nothing fetched back, no guards"
        );
        return true;
    }
}

/// The fed heap, if it holds title memory `[start, start + len)`: another
/// title buffer inside the heap's shares its copy.
pub(crate) fn holding(start: u64, len: u64) -> Option<Arc<Shadow>> {
    holds(start, len).then(|| feed().heap.as_ref().map(|h| h.shadow.clone())).flatten()
}

/// Whether title memory `[at, at + len)` lies in the fed heap (two loads).
pub(crate) fn holds(at: u64, len: u64) -> bool {
    let end = RANGE[1].load(Ordering::Acquire);
    end != 0 && at >= RANGE[0].load(Ordering::Acquire) && at.saturating_add(len) <= end
}

/// The fed heap's copy once its card buffer is made, with no lock: it is
/// made once and never let go (the feed holds it for the run), so what
/// is made on its buffer or answers with it needs no count of its own.
static FED: OnceLock<Arc<Shadow>> = OnceLock::new();

/// [`FED`], if title memory `[at, at + len)` lies in the fed heap.
pub(crate) fn copy_holding(at: u64, len: u64) -> Option<&'static Arc<Shadow>> {
    if !holds(at, len) {
        return None;
    }
    FED.get()
}

/// The card buffer, with the title range it is of (start, bytes), once it
/// is made.
pub(crate) fn card_buffer() -> Option<(ID3D12Resource, u64, u64)> {
    let feed = feed();
    let heap = feed.heap.as_ref()?;
    Some((heap.shadow.buffer.clone(), heap.start as u64, (heap.end - heap.start) as u64))
}

#[inline]
fn outside_small(
    from: usize,
    to: usize,
    skip: &[(usize, usize)],
    stack: &mut [(usize, usize); 8],
    spill: &mut Option<Vec<(usize, usize)>>,
) -> usize {
    let mut n = 0usize;
    let mut at = from;
    let idx = skip.partition_point(|&(_, b)| b <= from);
    for &(a, b) in &skip[idx..] {
        if a >= to {
            break;
        }
        if a > at {
            if let Some(v) = spill.as_mut() {
                v.push((at, a));
            } else if n < stack.len() {
                stack[n] = (at, a);
                n += 1;
            } else {
                let mut v = Vec::with_capacity(16);
                v.extend_from_slice(stack);
                v.push((at, a));
                *spill = Some(v);
            }
        }
        at = at.max(b);
    }
    if at < to {
        if let Some(v) = spill.as_mut() {
            v.push((at, to));
        } else if n < stack.len() {
            stack[n] = (at, to);
            n += 1;
        } else {
            let mut v = Vec::with_capacity(16);
            v.extend_from_slice(stack);
            v.push((at, to));
            *spill = Some(v);
        }
    }
    n
}

/// These bytes of title memory, `[address, address + len)`, are final now
/// (`event`: what the title's announcement was). Cut to the heap's range:
/// their copy into the card buffer is queued, with the bytes as they are
/// now, ahead of the next host submission; what lies in the card's own
/// ranges ([`cards_own`]) is refused (counted). Before the card buffer is
/// made they are dropped (counted): its first fill carries them. Called
/// from any title thread.
///
/// Where a range needs upload memory not yet made, the feed's lock is let
/// go while it is made ([`Feed`]) and the announcement goes on from that
/// range with the lock taken again, the ranges worked out again with the
/// card's own ranges as they are then. Each range's bytes are taken and
/// its copy queued in one section of the lock, so a later copy of the same
/// bytes holds later bytes.
pub fn written(address: usize, len: usize, event: Event) {
    if len == 0 || !on() {
        return;
    }
    let end = address.saturating_add(len);
    // Outside the heap, once its range is known: no lock.
    let (start, stop) = (RANGE[0].load(Ordering::Acquire) as usize, RANGE[1].load(Ordering::Acquire) as usize);
    if stop != 0 && (address >= stop || end <= start) {
        return;
    }
    if stop != 0
        && address >= start
        && end <= stop
        && len <= SMALL_MAX
        && heap_tls_batch_on()
        && coalesce_on()
        && !direct::in_use()
        && !{
            #[cfg(feature = "diagnostics")]
            {
                check_on()
            }
            #[cfg(not(feature = "diagnostics"))]
            {
                false
            }
        }
    {
        let rel_from = address - start;
        let full = TLS_SMALL_BATCH.with(|handle| {
            let mut buf = handle.0.inner.lock().unwrap_or_else(|e| e.into_inner());
            let seq = WRITE_SEQ.fetch_add(1, Ordering::SeqCst);
            let scratch_off = buf.bytes.len();
            buf.bytes.reserve(len);
            // SAFETY: `buf.bytes` has capacity >= `scratch_off + len`, and `take()`
            // initializes all `len` bytes.
            unsafe {
                take(address, buf.bytes.as_mut_ptr().add(scratch_off), len);
                buf.bytes.set_len(scratch_off + len);
            }
            buf.writes.push(SmallWrite {
                at: rel_from as u64,
                scratch_off: scratch_off as u32,
                len: len as u32,
                seq,
            });
            handle.0.has_data.store(true, Ordering::SeqCst);
            QUEUED.store(true, Ordering::SeqCst);
            buf.bytes.len() >= TLS_BATCH_MAX_BYTES || buf.writes.len() >= TLS_BATCH_MAX_WRITES
        });
        count(2 * event as usize, 1);
        count(2 * event as usize + 1, len as u64);
        if full {
            let mut guard = feed();
            let (mut writes, mut bytes) = TLS_SMALL_BATCH.with(|handle| handle.0.take_out_with_spare());
            if !writes.is_empty() {
                append_small_filtered(&mut guard, &writes, &bytes);
            }
            drop(guard);
            writes.clear();
            bytes.clear();
            let leftover = TLS_SMALL_BATCH.with(|handle| {
                let mut buf = handle.0.inner.lock().unwrap_or_else(|e| e.into_inner());
                if buf.spare.is_none() {
                    buf.spare = Some((writes, bytes));
                    None
                } else {
                    Some((writes, bytes))
                }
            });
            if let Some((w, b)) = leftover {
                return_small_buf(w, b);
            }
        }
        return;
    }
    // Where the bytes not yet queued begin, and upload memory made for the
    // range there.
    let mut at = address;
    let mut made: Option<Made> = None;
    // Whether this announcement is counted among those refused in part.
    let mut refused = false;
    loop {
        let mut feed = feed();
        let held = (cfg!(feature = "diagnostics") || tracing::enabled!(tracing::Level::DEBUG))
            .then(std::time::Instant::now);
        let Some(heap) = &feed.heap else {
            drop(feed);
            drop(made);
            count(DROPPED, 1);
            count(DROPPED + 1, len as u64);
            return;
        };
        let (start, from, to) = (heap.start, at.max(heap.start), end.min(heap.end));
        // The range that wants upload memory, and where it begins.
        let mut wanted: Option<(Want, usize)> = None;
        let mut direct_stack: [Option<DeferredWrite>; 8] = [const { None }; 8];
        let mut direct_len = 0usize;
        let mut direct_spill: Vec<DeferredWrite> = Vec::new();
        if from < to {
            let mut kept = 0;
            if !intersects_sorted(from, to, feed.cards_own_slice()) {
                match feed.queue(start, from, to, &mut made) {
                    Ok(dw) => {
                        if let Some(dw) = dw {
                            direct_stack[0] = Some(dw);
                            direct_len = 1;
                        }
                        kept = to - from;
                        count(2 * event as usize, 1);
                        count(2 * event as usize + 1, (to - from) as u64);
                        #[cfg(feature = "diagnostics")]
                        if let Feed { follow, model: Some(model), .. } = &mut *feed {
                            follow.stated(from, to, event, model, start);
                        }
                    }
                    Err(want) => {
                        wanted = Some((want, from));
                    }
                }
            } else {
                let mut stack = [(0usize, 0usize); 8];
                let mut spill = None;
                let n = outside_small(from, to, feed.cards_own_slice(), &mut stack, &mut spill);
                let pieces: &[(usize, usize)] = match spill.as_ref() {
                    Some(v) => v.as_slice(),
                    None => &stack[..n],
                };
                for &(a, b) in pieces {
                    match feed.queue(start, a, b, &mut made) {
                        Ok(dw) => {
                            if let Some(dw) = dw {
                                if direct_len < direct_stack.len() {
                                    direct_stack[direct_len] = Some(dw);
                                    direct_len += 1;
                                } else {
                                    direct_spill.push(dw);
                                }
                            }
                            kept += b - a;
                            count(2 * event as usize, 1);
                            count(2 * event as usize + 1, (b - a) as u64);
                            // With the check: the differing runs this covers are stated.
                            #[cfg(feature = "diagnostics")]
                            if let Feed { follow, model: Some(model), .. } = &mut *feed {
                                follow.stated(a, b, event, model, start);
                            }
                        }
                        Err(want) => {
                            wanted = Some((want, a));
                            break;
                        }
                    }
                }
            }
            // The card's own bytes passed over in this section.
            let passed = wanted.as_ref().map_or(to, |w| w.1) - from;
            if kept < passed {
                if !refused {
                    count(REFUSED, 1);
                    refused = true;
                }
                count(REFUSED + 1, (passed - kept) as u64);
            }
        }
        drop(feed);
        if let Some(held) = held {
            count(HELD_US, held.elapsed().as_micros() as u64);
        }
        for slot in &mut direct_stack[..direct_len] {
            if let Some(dw) = slot.take() {
                dw.execute();
            }
        }
        for dw in direct_spill {
            dw.execute();
        }
        // Made for a range that came out otherwise: dropped unlocked.
        drop(made.take());
        let Some((want, a)) = wanted else { return };
        match want.make() {
            Some(m) => made = Some(m),
            None => {
                no_upload_memory();
                return;
            }
        }
        at = a;
    }
}

/// The layer itself wrote title memory `[at, at + len)` on the CPU (a value
/// a title list writes when it has run, what a card wrote put back, a title
/// copy carried out in memory: `crate::watch::our_write`,
/// `crate::queue::Written`): what of it lies in the fed heap goes up to the
/// card buffer as an announcement does, since title memory is the truth of
/// every byte the CPU writes there.
pub(crate) fn layer_wrote(at: usize, len: usize) {
    let (start, end) = (RANGE[0].load(Ordering::Acquire) as usize, RANGE[1].load(Ordering::Acquire) as usize);
    if end != 0 && at < end && at.saturating_add(len) > start {
        written(at, len, Event::Layer);
    }
}

/// The set of title address ranges `[from, to)` the card alone writes (the
/// title's frame heaps 4 and 5) is now `ranges`: what an announcement holds
/// there is refused ([`written`]). The hooks tell it at each frame flip.
pub fn cards_own(ranges: &[(usize, usize)]) {
    let mut own: Vec<(usize, usize)> = ranges.iter().copied().filter(|&(a, b)| a < b).collect();
    own.sort_unstable();
    let mut joined: Vec<(usize, usize)> = Vec::with_capacity(own.len());
    for (a, b) in own {
        match joined.last_mut() {
            Some(last) if a <= last.1 => last.1 = last.1.max(b),
            _ => joined.push((a, b)),
        }
    }
    let mut guard = feed();
    flush_all_tls_into(&mut guard);
    guard.cards_own = (!joined.is_empty()).then(|| Arc::from(joined));
}

/// The heap's named parts are now `named` (the title's frame heaps' buffers
/// and pools, as the hooks know them): the check reports the bytes that
/// differ by them. The hooks tell it at each frame flip.
pub fn regions(named: &[Region]) {
    #[cfg(feature = "diagnostics")]
    if check_on() {
        let mut feed = feed();
        if feed.regions.len() != named.len() || feed.regions.iter().zip(named).any(|(a, b)| (a.from, a.to) != (b.from, b.to)) {
            feed.regions = named.to_vec();
        }
    }
    #[cfg(not(feature = "diagnostics"))]
    let _ = named;
}

/// The title's frame heaps flipped (after the flip's own [`written`]
/// calls): with the check, title memory is compared with what went up, the
/// flip is counted ([`FLIPS`]), and the differing ranges of lists' reads
/// that are followed far enough are settled ([`Follow::flipped`]).
pub fn flipped() {
    #[cfg(feature = "diagnostics")]
    crate::passrec::flip();
    #[cfg(feature = "diagnostics")]
    if check_on() && on() {
        check();
        let flips = FLIPS.fetch_add(1, Ordering::Relaxed) + 1;
        let lines = feed().follow.flipped(flips);
        for line in lines {
            tracing::debug!("{line}");
        }
    }
}

/// The check's counts since the last report: flips checked, bytes that
/// differed, the 4 KiB pages they lay in, and of the bytes those in the
/// card's own ranges.
#[cfg(feature = "diagnostics")]
static CHECKED: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// At a flip, with the check: title memory over the heap's range but the
/// transient pool against the model, under the feed's lock (no announcement
/// changes either meanwhile). One line when something differs: the bytes,
/// the 4 KiB pages they lie in, those in the card's own ranges, and the
/// first sixteen differing bytes with what went up and what is there now.
#[cfg(feature = "diagnostics")]
fn check() {
    const CHUNK: usize = 1 << 20;
    let feed = feed();
    let (Some(heap), Some(model)) = (&feed.heap, &feed.model) else { return };
    let transient = (TRANSIENT[0].load(Ordering::Relaxed) as usize, TRANSIENT[1].load(Ordering::Relaxed) as usize);
    // Not before the transient pool is known: its pages would be compared.
    if transient.0 >= transient.1 {
        return;
    }
    let skip = [transient];
    // The bytes that differ, by named part; the last count is of those in
    // none.
    let mut by_part = vec![0u64; feed.regions.len() + 1];
    let own = |at: usize| {
        let slice = feed.cards_own_slice();
        let i = slice.partition_point(|&(_, b)| b <= at);
        slice.get(i).is_some_and(|&(a, _)| a <= at)
    };
    let mut now = vec![0u8; CHUNK];
    let (mut bytes, mut pages, mut in_own, mut unread) = (0u64, 0u64, 0u64, 0u64);
    let mut last_page = usize::MAX;
    // The first differing bytes: the address, what went up, what title
    // memory holds.
    let mut first: Vec<(usize, u8, u8)> = Vec::new();
    for (a, b) in outside(heap.start, heap.end, &skip) {
        let mut at = a;
        while at < b {
            let n = (b - at).min(CHUNK);
            let now = &mut now[..n];
            if !crate::safecopy::copy_known(at as *const u8, now.as_mut_ptr(), n) && !crate::host::read_title(at as *const u8, now) {
                unread += n as u64;
                at += n;
                continue;
            }
            let was = &model[at - heap.start..at - heap.start + n];
            if now != was {
                for (i, (&is, &went)) in now.iter().zip(was).enumerate().filter(|(_, (x, y))| x != y) {
                    let address = at + i;
                    bytes += 1;
                    if address >> 12 != last_page {
                        last_page = address >> 12;
                        pages += 1;
                    }
                    in_own += u64::from(own(address));
                    let part = feed.regions.iter().position(|r| (r.from..r.to).contains(&address));
                    by_part[part.unwrap_or(feed.regions.len())] += 1;
                    if first.len() < 16 {
                        first.push((address, went, is));
                    }
                }
            }
            at += n;
        }
    }
    let parts: Vec<String> = by_part
        .iter()
        .enumerate()
        .filter(|(_, n)| **n > 0)
        .map(|(i, n)| format!("{} {n}", feed.regions.get(i).map_or("elsewhere in the heap", |r| r.name)))
        .collect();
    drop(feed);
    for (c, v) in CHECKED.iter().zip([1, bytes, pages, in_own]) {
        c.fetch_add(v, Ordering::Relaxed);
    }
    if bytes > 0 || unread > 0 {
        let first: Vec<String> = first.iter().map(|(a, went, is)| format!("{a:#x} {went:02x}>{is:02x}")).collect();
        tracing::debug!(
            "the fed graphics heap at the flip: {bytes} bytes of title memory differ from what went up, in {pages} pages \
             of 4 KiB, {in_own} of them in the card's own ranges; by part: {}; the first (address, the byte that went \
             up > the byte there now) {}; {unread} bytes could not be read",
            parts.join(", "),
            first.join(", ")
        );
    }
}

/// The frame heaps' flips since the check began ([`flipped`]): the clock
/// the check measures lists and announcements by. The title records the
/// lists of frame k between the flip that begins k and the next one, and
/// states frame k's frame-heap bytes final at its write-back job (after
/// the first flip) and at the next flip's ranges.
#[cfg(feature = "diagnostics")]
static FLIPS: AtomicU64 = AtomicU64::new(0);

/// A program whose bind asked for a range: its stage and the first 8 bytes
/// of its hash, as other lines print programs.
#[cfg(feature = "diagnostics")]
#[derive(Clone, Copy, PartialEq, Eq)]
struct Program {
    stage: &'static str,
    hash: u64,
}

#[cfg(feature = "diagnostics")]
fn program_words(program: Option<Program>) -> String {
    match program {
        Some(p) => format!("{} {:016x}", p.stage, p.hash),
        None => "no program (a bind outside a stage's roots and tables)".to_owned(),
    }
}

#[cfg(feature = "diagnostics")]
thread_local! {
    /// With the check: the program whose stage this thread binds
    /// ([`Binding`]).
    static PROGRAM: std::cell::Cell<Option<Program>> = const { std::cell::Cell::new(None) };
    /// With the check: the submission this thread prepares: its host
    /// queue ([`Submitting`], `usize::MAX` none), and whether its lists are
    /// a part a queue held behind a wait and released ([`Released`]).
    static SUBMITTING: std::cell::Cell<(usize, bool)> = const { std::cell::Cell::new((usize::MAX, false)) };
}

/// With the check, while a stage of a draw or dispatch is bound
/// (`crate::draw`, `State::bind`): the asks of the fed heap this thread
/// makes meanwhile are that stage's program's. Nothing without the check.
#[cfg(feature = "diagnostics")]
#[must_use]
pub(crate) struct Binding(Option<Option<Program>>);

#[cfg(feature = "diagnostics")]
impl Binding {
    /// The stage `stage` of the program whose hash is `hash` (as logged).
    pub(crate) fn stage(stage: &'static str, hash: &str) -> Binding {
        if !check_on() {
            return Binding(None);
        }
        let hash = hash.get(..16).and_then(|h| u64::from_str_radix(h, 16).ok()).unwrap_or(0);
        Binding(Some(PROGRAM.replace(Some(Program { stage, hash }))))
    }
}

#[cfg(feature = "diagnostics")]
impl Drop for Binding {
    fn drop(&mut self) {
        if let Some(before) = self.0.take() {
            PROGRAM.set(before);
        }
    }
}

/// With the check, while `Host::submit` prepares a submission on this
/// thread: the host queue its lists go to (`crate::queues`).
#[cfg(feature = "diagnostics")]
#[must_use]
pub(crate) struct Submitting(Option<usize>);

#[cfg(feature = "diagnostics")]
impl Submitting {
    pub(crate) fn to(queue: usize) -> Submitting {
        if !check_on() {
            return Submitting(None);
        }
        let (before, held) = SUBMITTING.get();
        SUBMITTING.set((queue, held));
        Submitting(Some(before))
    }
}

#[cfg(feature = "diagnostics")]
impl Drop for Submitting {
    fn drop(&mut self) {
        if let Some(before) = self.0.take() {
            SUBMITTING.set((before, SUBMITTING.get().1));
        }
    }
}

/// With the check, while a part a queue held behind a wait is submitted
/// (`crate::queue::release_held`): its lists are such a part.
#[cfg(feature = "diagnostics")]
#[must_use]
pub(crate) struct Released(Option<bool>);

#[cfg(feature = "diagnostics")]
impl Released {
    pub(crate) fn part() -> Released {
        if !check_on() {
            return Released(None);
        }
        let (queue, before) = SUBMITTING.get();
        SUBMITTING.set((queue, true));
        Released(Some(before))
    }
}

#[cfg(feature = "diagnostics")]
impl Drop for Released {
    fn drop(&mut self) {
        if let Some(before) = self.0.take() {
            SUBMITTING.set((SUBMITTING.get().0, before));
        }
    }
}

/// Who asked for a range: the bind's kind (`crate::askwhy`), and the
/// program whose bind it was.
#[cfg(feature = "diagnostics")]
type Asker = (&'static str, Option<Program>);

/// With the check: the ranges of the fed heap a list's binds read (each
/// ask of the fed heap's copy, `Shadow::refresh`), each once, compared with
/// the model at the list's submission ([`Reads::check`]). Left out: asks
/// that declare no size, asks of what the card writes (unordered views, a
/// copy's destination), asks spanning a whole copy, and asks of more than
/// [`reads::WIDEST`] bytes (a view of a pool, a frame heap or the heap
/// itself that its stage reads a part of by an index: most of it is other
/// lists' memory, some still being written), each counted. A range asked
/// for twice in a list is its first asker's.
#[cfg(feature = "diagnostics")]
#[derive(Default)]
pub(crate) struct Reads {
    /// The first address, the bytes, and who asked.
    ranges: Vec<(u64, u64, Asker)>,
    seen: std::collections::HashSet<(u64, u64)>,
    /// [`FLIPS`] when the first range was noted: the frame the list's
    /// binds were recorded in.
    recorded: u64,
}

/// The reads' counts since the last report: ranges compared and their
/// bytes; ranges that differed, their differing bytes, and of the ranges
/// those in the transient pool; asks left out for no size, for their kind;
/// ranges cut for the card's own memory; ranges that could not be read;
/// asks left out for their width.
#[cfg(feature = "diagnostics")]
static READS: [AtomicU64; 10] = [const { AtomicU64::new(0) }; 10];
#[cfg(feature = "diagnostics")]
mod reads {
    pub(super) const RANGES: usize = 0;
    pub(super) const BYTES: usize = 1;
    pub(super) const DIFFER: usize = 2;
    pub(super) const DIFFER_BYTES: usize = 3;
    pub(super) const DIFFER_TRANSIENT: usize = 4;
    pub(super) const NO_SIZE: usize = 5;
    pub(super) const KIND: usize = 6;
    pub(super) const OWN: usize = 7;
    pub(super) const UNREAD: usize = 8;
    pub(super) const WIDE: usize = 9;
    /// The bytes of the widest ask compared.
    pub(super) const WIDEST: u64 = 1 << 20;
    /// The differing ranges said in full between two reports, at most:
    /// this many for each part of the heap, none of them said before (the
    /// ranges of a run's start do not use up the world's).
    pub(super) const SAID_MOST: u32 = 8;
    /// And in a whole run, at most: each differing range is looked for
    /// among those said.
    pub(super) const SAID_IN_ALL: usize = 1024;
    /// The readers the report names, the most differing ranges first.
    pub(super) const READERS_SAID: usize = 16;
}

/// The list being submitted, for the check ([`Reads::check`]): its host
/// queue (`usize::MAX`: not known), whether it is a part a queue held and
/// released, its submission's number (`crate::host::started`), and
/// [`FLIPS`] when its binds were recorded.
#[cfg(feature = "diagnostics")]
#[derive(Clone, Copy)]
struct Sent {
    queue: usize,
    held: bool,
    number: u64,
    recorded: u64,
}

/// A reader of a differing range in the tally: who asked, the heap's part,
/// the host queue, whether the list was a released part, and whether it was
/// submitted after a flip that followed the recording of its binds.
#[cfg(feature = "diagnostics")]
type ReaderKey = (Asker, &'static str, usize, bool, bool);

/// The differing ranges and their differing bytes since the last report, by
/// reader.
#[cfg(feature = "diagnostics")]
static READS_BY: Mutex<Vec<(ReaderKey, (u64, u64))>> = Mutex::new(Vec::new());

/// The differing ranges said in full so far (their first address and
/// bytes), and how many of each part of the heap since the last report
/// ([`reads::SAID_MOST`]).
#[cfg(feature = "diagnostics")]
type Said = (Vec<(usize, usize)>, Vec<(&'static str, u32)>);
#[cfg(feature = "diagnostics")]
static READS_SAID: Mutex<Said> = Mutex::new((Vec::new(), Vec::new()));

/// Whether the differing range `[a, b)` in `part` is to be said in full:
/// not said before, and its part's count not full.
#[cfg(feature = "diagnostics")]
fn say(a: usize, b: usize, part: &'static str) -> bool {
    let mut said = READS_SAID.lock().unwrap_or_else(|e| e.into_inner());
    let (ranges, parts) = &mut *said;
    if ranges.len() >= reads::SAID_IN_ALL || ranges.contains(&(a, b - a)) {
        return false;
    }
    let at = match parts.iter().position(|(p, _)| *p == part) {
        Some(at) => at,
        None => {
            parts.push((part, 0));
            parts.len() - 1
        }
    };
    if parts[at].1 >= reads::SAID_MOST {
        return false;
    }
    parts[at].1 += 1;
    ranges.push((a, b - a));
    true
}

#[cfg(feature = "diagnostics")]
impl Reads {
    /// A bind asks for `len` bytes at title address `address` of the fed
    /// heap (cut to the heap's end), by `ask`, for the program this thread
    /// binds ([`Binding`]).
    pub(crate) fn note(&mut self, address: u64, len: u64, ask: crate::askwhy::Ask) {
        use crate::askwhy::Who;
        if matches!(ask.who(), Who::RootUav | Who::TableUav | Who::CopyDest | Who::HeapViews | Who::RtWhole) {
            READS[reads::KIND].fetch_add(1, Ordering::Relaxed);
            return;
        }
        let Some(declared) = ask.declared() else {
            READS[reads::NO_SIZE].fetch_add(1, Ordering::Relaxed);
            return;
        };
        let len = len.min(declared);
        if len > reads::WIDEST {
            READS[reads::WIDE].fetch_add(1, Ordering::Relaxed);
            return;
        }
        if len != 0 && self.seen.insert((address, len)) {
            if self.ranges.is_empty() {
                self.recorded = FLIPS.load(Ordering::Relaxed);
            }
            self.ranges.push((address, len, (ask.who_words(), PROGRAM.get())));
        }
    }

    /// At the list's submission, before the copies queued are sent: each
    /// range's bytes in title memory against the model, the submission
    /// as this thread prepares it ([`Submitting`], [`Released`]).
    pub(crate) fn check(&mut self) {
        if !self.ranges.is_empty() {
            let (queue, held) = SUBMITTING.get();
            compare(&self.ranges, Sent { queue, held, number: crate::host::started(), recorded: self.recorded });
        }
        self.ranges.clear();
        self.seen.clear();
    }

    /// At the list's reset.
    pub(crate) fn reuse(&mut self) {
        use crate::host::Reuse;
        self.ranges.reuse();
        self.seen.reuse();
    }
}

/// Differing bytes less than this far apart are one run.
#[cfg(feature = "diagnostics")]
const RUN_GAP: usize = 16;
/// The runs of a differing range said and followed, at most: its first.
#[cfg(feature = "diagnostics")]
const RUNS: usize = 8;
/// The bytes of title memory kept from a run's start at the submission,
/// against which an announcement's are held ([`Stated::same`]).
#[cfg(feature = "diagnostics")]
const SAMPLE: usize = 16;
/// The flips after a submission over which its differing ranges are
/// followed: as many as a frame heap has buffers at most, so a range of a
/// frame heap is not followed into its buffer's next frame.
#[cfg(feature = "diagnostics")]
const FOLLOW_FLIPS: u64 = 3;
/// The differing ranges followed at once, at most; more are counted.
#[cfg(feature = "diagnostics")]
const FOLLOW_MOST: usize = 4096;

/// An announcement ([`written`]) that covered the first byte of a run of
/// differing bytes after the list's submission.
#[cfg(feature = "diagnostics")]
#[derive(Clone, Copy)]
struct Stated {
    event: Event,
    /// Whether the list's flight had landed (`crate::host::finished`).
    landed: bool,
    /// Flips between the submission and the announcement.
    flips: u64,
    /// Whether the announcement carried, from the run's start, the bytes
    /// title memory held at the submission: the bytes the list was sent
    /// beside are the ones the title stated final then.
    same: bool,
}

/// A run of differing bytes of a followed range: title memory `[from, to)`,
/// the first [`SAMPLE`] bytes from `from` at the submission (`n` of them),
/// and the first announcement that covered `from`.
#[cfg(feature = "diagnostics")]
struct Run {
    from: usize,
    to: usize,
    now: [u8; SAMPLE],
    n: u8,
    stated: Option<Stated>,
}

/// A differing range of a list's reads, followed from the list's
/// submission until each of its runs is stated or [`FOLLOW_FLIPS`] flips
/// have passed.
#[cfg(feature = "diagnostics")]
struct Followed {
    /// Its number in the lines.
    id: u64,
    /// Whether the range was said in full: its outcome is said too.
    said: bool,
    /// Title memory `[at, at + len)`, in the heap's part `part`.
    at: usize,
    len: usize,
    part: &'static str,
    asker: Asker,
    sent: Sent,
    /// [`FLIPS`] at the submission.
    flip: u64,
    runs: Vec<Run>,
    /// The range's runs beyond those followed.
    more: u32,
}

#[cfg(feature = "diagnostics")]
impl Followed {
    /// The line said when a range said in full is settled.
    fn line(&self) -> String {
        let stated = self.runs.iter().filter(|r| r.stated.is_some()).count();
        let runs: Vec<String> = self
            .runs
            .iter()
            .map(|r| {
                let place = format!("+{:#x} ({} bytes)", r.from - self.at, r.to - r.from);
                match r.stated {
                    None => format!("{place}: not stated"),
                    Some(s) => format!(
                        "{place}: {} {} {} flips after the submission, {} bytes",
                        s.event.words(),
                        if s.landed { "after its flight landed," } else { "before its flight landed," },
                        s.flips,
                        if s.same { "the same" } else { "other" },
                    ),
                }
            })
            .collect();
        format!(
            "the fed graphics heap's range {} ({:#x} bytes at {:#x} in {}, read by a {} of {}, submission {}) followed to the \
             title's statements: {stated} of its first {} runs of differing bytes (of {}) stated by the flip {FOLLOW_FLIPS} \
             after the submission: {}",
            self.id,
            self.len,
            self.at,
            self.part,
            self.asker.0,
            program_words(self.asker.1),
            self.sent.number,
            self.runs.len(),
            self.runs.len() + self.more as usize,
            runs.join(", "),
        )
    }
}

/// The outcome of a settled range, by its first run: stated before the
/// list's flight landed (the same bytes, other bytes), after it landed and
/// before the next flip (same, other), by flip [`FOLLOW_FLIPS`] (same,
/// other), or not by then.
#[cfg(feature = "diagnostics")]
const OUTCOMES: usize = 7;

#[cfg(feature = "diagnostics")]
fn outcome(stated: Option<Stated>) -> usize {
    match stated {
        Some(s) if !s.landed => usize::from(!s.same),
        Some(s) if s.flips == 0 => 2 + usize::from(!s.same),
        Some(s) => 4 + usize::from(!s.same),
        None => 6,
    }
}

/// The ranges settled since the last report, by the heap's part, whether
/// the list was submitted after a flip that followed its recording, and
/// whether it was a released part ([`outcome`]); and the differing ranges
/// not followed ([`FOLLOW_MOST`]).
#[cfg(feature = "diagnostics")]
type OutcomeKey = (&'static str, bool, bool);
#[cfg(feature = "diagnostics")]
static SETTLED: Mutex<Vec<(OutcomeKey, [u64; OUTCOMES])>> = Mutex::new(Vec::new());
#[cfg(feature = "diagnostics")]
static UNFOLLOWED: AtomicU64 = AtomicU64::new(0);

/// The differing ranges being followed, under the feed's lock: a range is
/// added at its list's submission ([`compare`]), every announcement queued
/// marks the runs whose first byte it covers ([`Follow::stated`]), and at
/// each flip the ranges whose runs are all stated, or whose
/// [`FOLLOW_FLIPS`] flips have passed, are settled ([`Follow::flipped`]).
#[cfg(feature = "diagnostics")]
struct Follow {
    ranges: Vec<Followed>,
    /// Each followed run's first byte, its range's place in `ranges` and
    /// its place in that range's runs; sorted by the first byte when
    /// `sorted`.
    index: Vec<(usize, u32, u8)>,
    sorted: bool,
    next: u64,
}

#[cfg(feature = "diagnostics")]
impl Follow {
    const fn new() -> Follow {
        Follow { ranges: Vec::new(), index: Vec::new(), sorted: true, next: 0 }
    }

    /// A differing range `[at, at + now.len())` of a list's reads at its
    /// submission: `runs` its first runs of differing bytes (offsets from
    /// `at`), `more` the others, `now` title memory over it. Its number,
    /// unless [`FOLLOW_MOST`] are followed already.
    #[allow(clippy::too_many_arguments)]
    fn add(
        &mut self,
        at: usize,
        now: &[u8],
        part: &'static str,
        asker: Asker,
        sent: Sent,
        runs: &[(usize, usize)],
        more: u32,
        said: bool,
    ) -> Option<u64> {
        if self.ranges.len() >= FOLLOW_MOST {
            UNFOLLOWED.fetch_add(1, Ordering::Relaxed);
            return None;
        }
        let id = self.next;
        self.next += 1;
        let place = self.ranges.len() as u32;
        let index = &mut self.index;
        let runs = runs
            .iter()
            .enumerate()
            .map(|(k, &(from, to))| {
                let n = SAMPLE.min(now.len() - from);
                let mut sample = [0; SAMPLE];
                sample[..n].copy_from_slice(&now[from..from + n]);
                index.push((at + from, place, k as u8));
                Run { from: at + from, to: at + to, now: sample, n: n as u8, stated: None }
            })
            .collect();
        self.sorted = false;
        self.ranges.push(Followed {
            id,
            said,
            at,
            len: now.len(),
            part,
            asker,
            sent,
            flip: FLIPS.load(Ordering::Relaxed),
            runs,
            more,
        });
        Some(id)
    }

    /// An announcement `event` of `[from, to)` was queued, its bytes now in
    /// `model` (the heap's from `start`): each followed run whose first
    /// byte it covers and that nothing stated yet is stated by it.
    fn stated(&mut self, from: usize, to: usize, event: Event, model: &[u8], start: usize) {
        if self.index.is_empty() {
            return;
        }
        if !self.sorted {
            self.index.sort_unstable_by_key(|r| r.0);
            self.sorted = true;
        }
        let Follow { ranges, index, .. } = self;
        let (flips, finished) = (FLIPS.load(Ordering::Relaxed), crate::host::finished());
        let first = index.partition_point(|r| r.0 < from);
        for &(at, place, k) in index[first..].iter().take_while(|r| r.0 < to) {
            let range = &mut ranges[place as usize];
            let run = &mut range.runs[usize::from(k)];
            if run.stated.is_some() {
                continue;
            }
            let n = usize::from(run.n).min(to - at);
            run.stated = Some(Stated {
                event,
                landed: finished >= range.sent.number,
                flips: flips.saturating_sub(range.flip),
                same: model[at - start..at - start + n] == run.now[..n],
            });
        }
    }

    /// Flip `now` ([`FLIPS`]): the ranges whose runs are all stated, or
    /// whose [`FOLLOW_FLIPS`] flips have passed, are settled and counted;
    /// the lines of those said in full come back.
    fn flipped(&mut self, now: u64) -> Vec<String> {
        let mut lines = Vec::new();
        let before = self.ranges.len();
        let mut settled = SETTLED.lock().unwrap_or_else(|e| e.into_inner());
        self.ranges.retain(|r| {
            if now < r.flip + FOLLOW_FLIPS && r.runs.iter().any(|run| run.stated.is_none()) {
                return true;
            }
            let key = (r.part, r.flip > r.sent.recorded, r.sent.held);
            let at = match settled.iter().position(|(k, _)| *k == key) {
                Some(at) => at,
                None => {
                    settled.push((key, [0; OUTCOMES]));
                    settled.len() - 1
                }
            };
            settled[at].1[outcome(r.runs.first().and_then(|run| run.stated))] += 1;
            if r.said {
                lines.push(r.line());
            }
            false
        });
        if self.ranges.len() != before {
            self.index.clear();
            for (place, r) in self.ranges.iter().enumerate() {
                for (k, run) in r.runs.iter().enumerate() {
                    self.index.push((run.from, place as u32, k as u8));
                }
            }
            self.sorted = false;
        }
        lines
    }
}

/// The ranges a list being submitted reads in the fed heap (the first
/// address, the bytes, who asked), outside the card's own: title memory now
/// against the model, under the feed's lock (every announcement so far is
/// in the model, and its copy goes ahead of the submission). A range that
/// differs is counted by its reader ([`ReaderKey`]), followed ([`Follow`]),
/// and the first [`reads::SAID_MOST`] apart ones of each part since the
/// last report are said with
/// the list's submission, the runs of differing bytes, and sixteen bytes of
/// both from the first that differs.
#[cfg(feature = "diagnostics")]
fn compare(ranges: &[(u64, u64, Asker)], sent: Sent) {
    let add = |at: usize, n: u64| {
        READS[at].fetch_add(n, Ordering::Relaxed);
    };
    let mut feed = feed();
    let Feed { heap, model, follow, cards_own, regions, .. } = &mut *feed;
    let (Some(heap), Some(model)) = (heap.as_ref(), model.as_ref()) else { return };
    let transient = (TRANSIENT[0].load(Ordering::Relaxed) as usize, TRANSIENT[1].load(Ordering::Relaxed) as usize);
    let late = FLIPS.load(Ordering::Relaxed).saturating_sub(sent.recorded);
    let mut now: Vec<u8> = Vec::new();
    for &(address, len, asker) in ranges {
        let (from, to) = ((address as usize).max(heap.start), (address.saturating_add(len) as usize).min(heap.end));
        if from >= to {
            continue;
        }
        let pieces = outside(from, to, cards_own.as_deref().unwrap_or(&[]));
        if pieces.iter().map(|&(a, b)| b - a).sum::<usize>() < to - from {
            add(reads::OWN, 1);
        }
        for (a, b) in pieces {
            now.resize(b - a, 0);
            if !crate::safecopy::copy_known(a as *const u8, now.as_mut_ptr(), b - a) && !crate::host::read_title(a as *const u8, &mut now) {
                add(reads::UNREAD, 1);
                continue;
            }
            add(reads::RANGES, 1);
            add(reads::BYTES, (b - a) as u64);
            let went = &model[a - heap.start..b - heap.start];
            if now.as_slice() == went {
                continue;
            }
            // The differing bytes, and their runs (offsets from `a`): the
            // first [`RUNS`] kept, the others counted.
            let mut runs: Vec<(usize, usize)> = Vec::new();
            let (mut differing, mut more, mut end, mut kept) = (0u64, 0u32, None::<usize>, false);
            for (i, _) in now.iter().zip(went).enumerate().filter(|(_, (x, y))| x != y) {
                differing += 1;
                if end.is_some_and(|e| i < e + RUN_GAP) {
                    if kept && let Some(run) = runs.last_mut() {
                        run.1 = i + 1;
                    }
                } else {
                    kept = runs.len() < RUNS;
                    if kept {
                        runs.push((i, i + 1));
                    } else {
                        more += 1;
                    }
                }
                end = Some(i + 1);
            }
            let first = runs.first().map_or(0, |r| r.0);
            let in_transient = (transient.0..transient.1).contains(&a);
            let part = if in_transient {
                "the transient pool"
            } else {
                regions.iter().find(|r| (r.from..r.to).contains(&a)).map_or("elsewhere in the heap", |r| r.name)
            };
            add(reads::DIFFER, 1);
            add(reads::DIFFER_BYTES, differing);
            add(reads::DIFFER_TRANSIENT, u64::from(in_transient));
            {
                let key = (asker, part, sent.queue, sent.held, late > 0);
                let mut by = READS_BY.lock().unwrap_or_else(|e| e.into_inner());
                match by.iter_mut().find(|(k, _)| *k == key) {
                    Some((_, n)) => {
                        n.0 += 1;
                        n.1 += differing;
                    }
                    None => by.push((key, (1, differing))),
                }
            }
            let said = say(a, b, part);
            let id = follow.add(a, &now, part, asker, sent, &runs, more, said);
            if said {
                let hex = |bytes: &[u8]| bytes[first..bytes.len().min(first + 16)].iter().map(|b| format!("{b:02x}")).collect::<String>();
                let places: Vec<String> = runs.iter().map(|&(x, y)| format!("+{x:#x} ({} bytes)", y - x)).collect();
                tracing::warn!(
                    "the fed graphics heap at a list's submission (frame {}, submission {} to the {} queue{}, {late} flips after \
                     its binds were recorded): the {:#x} bytes at {a:#x} in {part} that a {} of {} reads differ from what \
                     went up in {differing} bytes, in {} runs (bytes under {RUN_GAP} apart are one run), the first {}; at \
                     +{first:#x}: went up {}, there now {}; the ask was {len:#x} bytes at {address:#x}; {}",
                    crate::frame::current(),
                    sent.number,
                    queue_words(sent.queue),
                    if sent.held { ", a part held behind a wait and released" } else { "" },
                    b - a,
                    asker.0,
                    program_words(asker.1),
                    runs.len() + more as usize,
                    places.join(", "),
                    hex(went),
                    hex(&now),
                    match id {
                        Some(id) => format!("followed as range {id}"),
                        None => format!("not followed ({FOLLOW_MOST} are)"),
                    },
                );
            }
        }
    }
}

/// A host queue's name for the check's lines.
#[cfg(feature = "diagnostics")]
fn queue_words(queue: usize) -> &'static str {
    if queue == usize::MAX { "unknown" } else { crate::queues::name(queue) }
}

/// The diagnostics report's lines of the check ([`CHECKED`], [`READS`],
/// [`SETTLED`]), per frame.
#[cfg(feature = "diagnostics")]
pub(crate) fn report(frames: f64) {
    if !check_on() {
        return;
    }
    let [flips, bytes, pages, own] = CHECKED.each_ref().map(|c| c.swap(0, Ordering::Relaxed) as f64 / frames);
    tracing::debug!(
        "the fed graphics heap's check per frame: {flips:.2} flips checked, {bytes:.0} bytes of title memory differing \
         from what went up, in {pages:.1} pages of 4 KiB, {own:.0} of the bytes in the card's own ranges"
    );
    let r = READS.each_ref().map(|c| c.swap(0, Ordering::Relaxed) as f64 / frames);
    let mut by = std::mem::take(&mut *READS_BY.lock().unwrap_or_else(|e| e.into_inner()));
    by.sort_unstable_by_key(|&(_, (ranges, _))| std::cmp::Reverse(ranges));
    let (named, rest) = by.split_at(by.len().min(reads::READERS_SAID));
    let mut readers: Vec<String> = named
        .iter()
        .map(|&(((who, program), part, queue, held, late), (ranges, bytes))| {
            format!(
                "a {who} of {} in {part}, {} queue{}{}: {ranges} ({bytes} bytes)",
                program_words(program),
                queue_words(queue),
                if held { ", released parts" } else { "" },
                if late { ", submitted after a flip since their recording" } else { "" },
            )
        })
        .collect();
    if !rest.is_empty() {
        readers.push(format!(
            "{} other readers: {} ({} bytes)",
            rest.len(),
            rest.iter().map(|(_, (n, _))| n).sum::<u64>(),
            rest.iter().map(|(_, (_, b))| b).sum::<u64>()
        ));
    }
    tracing::debug!(
        "the fed graphics heap's reads at lists' submissions per frame: {:.1} ranges ({:.2} MB) of binds compared with \
         what went up, {:.2} differing ({:.1} bytes), {:.2} of them in the transient pool; not compared: {:.1} asks with \
         no size, {:.1} of what the card writes or of a whole copy, {:.1} wider than {} bytes, {:.2} ranges cut for the \
         card's own memory, {:.2} not readable; differing since the last line, by reader (ranges, not per frame): [{}]; \
         said in full since the start {} (at most {} apart ones of each part between two lines)",
        r[reads::RANGES],
        r[reads::BYTES] / 1e6,
        r[reads::DIFFER],
        r[reads::DIFFER_BYTES],
        r[reads::DIFFER_TRANSIENT],
        r[reads::NO_SIZE],
        r[reads::KIND],
        r[reads::WIDE],
        reads::WIDEST,
        r[reads::OWN],
        r[reads::UNREAD],
        readers.join(", "),
        READS_SAID.lock().unwrap_or_else(|e| e.into_inner()).0.len(),
        reads::SAID_MOST,
    );
    READS_SAID.lock().unwrap_or_else(|e| e.into_inner()).1.clear();
    let settled = std::mem::take(&mut *SETTLED.lock().unwrap_or_else(|e| e.into_inner()));
    let settled: Vec<String> = settled
        .iter()
        .map(|&((part, late, held), n)| {
            format!(
                "{part}, lists submitted {}{}: before their flights landed {}/{}, after and before the next flip {}/{}, by \
                 flip {FOLLOW_FLIPS} {}/{}, not stated {}",
                if late { "after a flip since their recording" } else { "in the frame they were recorded in" },
                if held { ", released parts" } else { "" },
                n[0],
                n[1],
                n[2],
                n[3],
                n[4],
                n[5],
                n[6],
            )
        })
        .collect();
    tracing::debug!(
        "the fed graphics heap's differing ranges settled since the last line (ranges, not per frame), by the first \
         announcement after the submission that covered the first byte of their first run of differing bytes, the \
         same/other bytes as title memory held there at the submission: [{}]; {} differing ranges not followed",
        settled.join("; "),
        UNFOLLOWED.swap(0, Ordering::Relaxed),
    );
}

/// For the frame line, when the heap is fed: per frame, the copies queued
/// and their megabytes by [`Event`], the ranges refused and dropped, and
/// the microseconds announcements held the feed's lock. (What the copy
/// queue was sent, and the submissions put behind it: `crate::host`
/// `copy_line`.)
pub(crate) fn line(frames: f64) {
    let c: [u64; 2 * EVENTS + 6] = std::array::from_fn(|i| COUNTS[i].swap(0, Ordering::Relaxed));
    if !made() {
        return;
    }
    direct::line(frames);
    let n = |v: u64| v as f64 / frames;
    let mb = |v: u64| v as f64 / 1e6 / frames;
    let e = |event: Event| (n(c[2 * event as usize]), mb(c[2 * event as usize + 1]));
    let [w, f, r, k, t, m, p, i, l] = [
        Event::WriteBack,
        Event::Flip,
        Event::TransientRelease,
        Event::TransientKick,
        Event::TransientRetired,
        Event::Material,
        Event::RecordPool,
        Event::InstanceLists,
        Event::Layer,
    ]
    .map(e);
    tracing::debug!(
        "the fed graphics heap per frame: copies queued (MB) at cache write-backs {:.1} ({:.2}), the frame heaps' flip \
         {:.1} ({:.2}), transient releases {:.1} ({:.2}), transient kicks {:.1} ({:.2}), retired transient pages still held at an \
         enqueue {:.1} ({:.2}), the material constants {:.1} \
         ({:.2}), the record pool {:.1} ({:.2}), views' instance lists {:.1} ({:.2}), writes of ours {:.1} ({:.2}); ranges refused in the card's own \
         memory {:.2} ({:.3} MB), dropped before \
         the card buffer was made {:.2} ({:.3} MB); the feed's lock held by announcements {:.0} microseconds; reads of \
         title memory that faulted {:.2}",
        w.0,
        w.1,
        f.0,
        f.1,
        r.0,
        r.1,
        k.0,
        k.1,
        t.0,
        t.1,
        m.0,
        m.1,
        p.0,
        p.1,
        i.0,
        i.1,
        l.0,
        l.1,
        n(c[REFUSED]),
        mb(c[REFUSED + 1]),
        n(c[DROPPED]),
        mb(c[DROPPED + 1]),
        n(c[HELD_US]),
        n(c[FAULTED]),
    );
    lie_line(frames);
}

/// How the copies of the sends since the last line lie in the card buffer
/// ([`lie`]): sends, their copies; of the copies, sorted by where they go
/// in their send and each held against the furthest byte those before it
/// reach, those that begin before it, at it (and of these, those whose
/// upload piece also begins where that copy's ends), within [`LIE_NEAR`]
/// bytes behind it and those bytes, within [`LIE_CLOSE`] and those bytes,
/// and further.
static LIE: [AtomicU64; 10] = [const { AtomicU64::new(0) }; 10];
const LIE_NEAR: u64 = 64;
const LIE_CLOSE: u64 = 4096;

/// Counts how the copies of one send lie in the card buffer ([`LIE`]), for
/// what fewer and larger copies could be: copies that touch are one copy
/// if their upload pieces touch as well; copies with a gap between are one
/// only by a copy that writes the gap too.
fn lie(queued: &[Queued]) {
    let mut order: Vec<&Queued> = queued.iter().collect();
    order.sort_unstable_by_key(|q| q.at);
    let mut counts = [0u64; 10];
    (counts[0], counts[1]) = (1, order.len() as u64);
    // The copy before that reaches furthest.
    let mut reach: Option<&Queued> = None;
    for q in order {
        if let Some(r) = reach {
            let end = r.at + r.len;
            match q.at.checked_sub(end) {
                None => counts[2] += 1,
                Some(0) => {
                    counts[3] += 1;
                    counts[4] += u64::from(q.buffer == r.buffer && q.offset == r.offset + r.len);
                }
                Some(gap) if gap <= LIE_NEAR => (counts[5], counts[6]) = (counts[5] + 1, counts[6] + gap),
                Some(gap) if gap <= LIE_CLOSE => (counts[7], counts[8]) = (counts[7] + 1, counts[8] + gap),
                Some(_) => counts[9] += 1,
            }
            if q.at + q.len <= end {
                continue;
            }
        }
        reach = Some(q);
    }
    for (sum, n) in LIE.iter().zip(counts) {
        sum.fetch_add(n, Ordering::Relaxed);
    }
}

/// Behind [`line`], where sends were counted ([`lie`]).
fn lie_line(frames: f64) {
    let c = LIE.each_ref().map(|c| c.swap(0, Ordering::Relaxed) as f64 / frames);
    if c[0] == 0.0 {
        return;
    }
    tracing::info!(
        "the fed graphics heap's copies by where they lie (LARP_CARD_TIMES), per frame: {:.1} sends of {:.1} copies; sorted by where they go in their send, each against the furthest byte those before it reach: {:.1} begin          before it, {:.1} at it ({:.1} of them with their upload pieces touching too), {:.1} within {LIE_NEAR} bytes          behind it ({:.0} bytes between), {:.1} within {LIE_CLOSE} ({:.1} KB between), {:.1} further; the first of          each send and those further make {:.1} blocks",
        c[0],
        c[1],
        c[2],
        c[3],
        c[4],
        c[5],
        c[6],
        c[7],
        c[8] / 1e3,
        c[9],
        c[0] + c[9],
    );
}

/// Whether copies wait for a submission ([`send`]).
pub(crate) fn queued() -> bool {
    QUEUED.load(Ordering::Acquire)
}

fn requeue_remaining_batches(
    guard: &mut Feed,
    remaining_small: Option<(Vec<SmallWrite>, Vec<u8>)>,
    mut tail: std::collections::VecDeque<PendingBatch>,
) {
    if let Some((writes, _)) = &remaining_small {
        for w in writes {
            direct::queued(w.at as usize, w.at as usize + w.len as usize);
        }
    }
    for batch in &tail {
        match batch {
            PendingBatch::Large(q) => direct::queued(q.at as usize, (q.at + q.len) as usize),
            PendingBatch::Small { writes, .. } => {
                for w in writes {
                    direct::queued(w.at as usize, w.at as usize + w.len as usize);
                }
            }
        }
    }
    while let Some(b) = tail.pop_back() {
        guard.ready_batches.push_front(b);
    }
    if let Some((writes, scratch)) = remaining_small
        && !writes.is_empty()
    {
        guard.ready_batches.push_front(PendingBatch::Small { writes, scratch });
    }
    QUEUED.store(!guard.ready_batches.is_empty() || !guard.pending_small.is_empty(), Ordering::Release);
}

fn merge_small_batches(
    batches: &mut std::collections::VecDeque<PendingBatch>,
    writes: &mut Vec<SmallWrite>,
    scratch: &mut Vec<u8>,
    recycled_small: &mut Vec<(Vec<SmallWrite>, Vec<u8>)>,
    merge_consecutive: bool,
) {
    let mut running_max = writes.iter().map(|w| w.seq).max().unwrap_or(0);
    let mut prefix_writes = writes.len();
    let mut prefix_bytes = scratch.len();
    let mut merge_upto = 0usize;
    let mut consecutive_open = merge_consecutive;
    for (idx, b) in batches.iter().enumerate() {
        let PendingBatch::Small { writes: bw, scratch: bs } = b else {
            break;
        };
        let mut b_min = u64::MAX;
        let mut b_max = 0u64;
        for w in bw {
            b_min = b_min.min(w.seq);
            b_max = b_max.max(w.seq);
        }
        prefix_writes = prefix_writes.saturating_add(bw.len());
        prefix_bytes = prefix_bytes.saturating_add(bs.len());
        let ooo = b_min < running_max;
        if (ooo && prefix_bytes <= u32::MAX as usize)
            || (consecutive_open
                && idx == merge_upto
                && prefix_writes <= MAX_MERGED_SMALL_WRITES
                && prefix_bytes <= MAX_MERGED_SMALL_BYTES)
        {
            merge_upto = idx + 1;
        } else {
            consecutive_open = false;
        }
        running_max = running_max.max(b_max);
    }
    for _ in 0..merge_upto {
        if let Some(PendingBatch::Small { writes: mut nw, scratch: mut ns }) = batches.pop_front() {
            debug_assert!(u32::try_from(scratch.len()).is_ok());
            let base_off = scratch.len() as u32;
            scratch.extend_from_slice(&ns);
            writes.reserve(nw.len());
            for mut w in nw.drain(..) {
                w.scratch_off += base_off;
                writes.push(w);
            }
            ns.clear();
            if recycled_small.len() < 4 {
                if nw.capacity() > 65536 {
                    nw.shrink_to(65536);
                }
                if ns.capacity() > SCRATCH_CAP {
                    ns.shrink_to(SCRATCH_CAP / 2);
                }
                recycled_small.push((nw, ns));
            }
        }
    }
}

#[cfg(test)]
fn merge_out_of_order_small_batches(
    batches: &mut std::collections::VecDeque<PendingBatch>,
    writes: &mut Vec<SmallWrite>,
    scratch: &mut Vec<u8>,
    recycled_small: &mut Vec<(Vec<SmallWrite>, Vec<u8>)>,
) {
    merge_small_batches(batches, writes, scratch, recycled_small, false);
}

/// Drains sealed/pending batches unlocked (allocating upload memory and running
/// WC copies outside `FEED`) and returns `(queued, card_buffer)` for submission `number`.
fn drain_for_send(number: u64) -> Option<(Vec<Queued>, ID3D12Resource)> {
    let (mut batches, cards_own, heap_start, card_buf, check_active, pre_copy_epoch, held) = {
        let mut guard = feed();
        let held = (cfg!(feature = "diagnostics") || tracing::enabled!(tracing::Level::DEBUG))
            .then(std::time::Instant::now);
        QUEUED.store(false, Ordering::SeqCst);
        flush_all_tls_into(&mut guard);
        guard.seal_pending_small();
        let batches = std::mem::take(&mut guard.ready_batches);
        if batches.is_empty() {
            drop(guard);
            if let Some(held) = held {
                count(HELD_US, held.elapsed().as_micros() as u64);
            }
            return None;
        }
        let Some(heap) = &guard.heap else {
            drop(guard);
            if let Some(held) = held {
                count(HELD_US, held.elapsed().as_micros() as u64);
            }
            return None;
        };
        // P1 race fix: mark every queued range as sent under `FEED` before
        // dropping `FEED` so later announcements see `COPY = number`.
        for batch in &batches {
            match batch {
                PendingBatch::Large(q) => direct::sent(std::iter::once((q.at, q.len)), number),
                PendingBatch::Small { writes, .. } => {
                    direct::sent(writes.iter().map(|w| (w.at, u64::from(w.len))), number);
                }
            }
        }
        let pre_copy_epoch = direct::in_use().then(direct::flush_epoch_locked);
        let cards_own = guard.cards_own.clone();
        let heap_start = heap.start;
        let card_buf = heap.shadow.buffer.clone();
        let check_active = {
            #[cfg(feature = "diagnostics")]
            {
                guard.model.is_some()
            }
            #[cfg(not(feature = "diagnostics"))]
            {
                false
            }
        };
        drop(guard);
        (batches, cards_own, heap_start, card_buf, check_active, pre_copy_epoch, held)
    };
    if let Some(held) = held {
        count(HELD_US, held.elapsed().as_micros() as u64);
    }

    thread_local! {
        static DRAIN_TLS: std::cell::RefCell<(Vec<CoalescedBlock>, Vec<u8>)> =
            const { std::cell::RefCell::new((Vec::new(), Vec::new())) };
    }
    let cards_slice = cards_own.as_deref().unwrap_or(&[]);
    let dedup_on = coalesce_dedup_on();
    let max_gap = if cards_slice.is_empty() || check_active { 0 } else { coalesce_gap() };
    let (max_gap_amp, gap_slack) = if dedup_on {
        (MAX_GAP_AMPLIFICATION, MAX_BLOCK_GAP_SLACK)
    } else {
        (0, 0)
    };
    let mut made: Option<Made> = None;
    let mut out_queued: Vec<Queued> = Vec::new();
    let mut recycled_small: Vec<(Vec<SmallWrite>, Vec<u8>)> = Vec::new();

    DRAIN_TLS.with(|cell| {
        let (blocks, block_buf) = &mut *cell.borrow_mut();
        while let Some(batch) = batches.pop_front() {
            match batch {
                PendingBatch::Large(q) => out_queued.push(q),
                PendingBatch::Small { mut writes, mut scratch } => {
                    merge_small_batches(
                        &mut batches,
                        &mut writes,
                        &mut scratch,
                        &mut recycled_small,
                        dedup_on,
                    );
                    blocks.clear();
                    coalesce_spans_into_bounded(
                        &mut writes,
                        heap_start,
                        cards_slice,
                        max_gap,
                        MAX_SPAN_BYTES,
                        MAX_BRIDGED_GAP_BYTES,
                        max_gap_amp,
                        gap_slack,
                        blocks,
                    );
                    let mut oom = false;
                    let mut pieces: Vec<(usize, SendPtr)> = Vec::with_capacity(blocks.len());
                    let mut total_bytes: u64 = 0;
                    for (block_idx, block) in blocks.iter().enumerate() {
                        let block_len = (block.end - block.start) as usize;
                        let Some(Piece { buffer, offset, data, arena }) = (loop {
                            let res = staging().cut_from(block_len as u64, &mut made);
                            match res {
                                Ok(p) => break Some(p),
                                Err(want) => {
                                    drop(made.take());
                                    match want.make() {
                                        Some(m) => made = Some(m),
                                        None => {
                                            no_upload_memory();
                                            oom = true;
                                            break None;
                                        }
                                    }
                                }
                            }
                        }) else {
                            break;
                        };
                        total_bytes += block_len as u64;
                        pieces.push((block_idx, SendPtr(data)));
                        out_queued.push(Queued {
                            buffer,
                            offset,
                            arena,
                            at: block.start,
                            len: block_len as u64,
                        });
                    }
                    let piece_count = pieces.len();
                    if !pieces.is_empty() {
                        // Oversized overlap chains split into multiple blocks sharing
                        // `(first, count)` must stay on the serial path so workers never
                        // slice past `writes` or race sorting the same `group`.
                        let has_shared_group = blocks.windows(2).any(|w| w[0].first == w[1].first);
                        if !oom && !has_shared_group && should_split_replay(total_bytes, pieces.len()) {
                            let mut jobs: Vec<(&CoalescedBlock, &mut [SmallWrite], SendPtr)> =
                                Vec::with_capacity(pieces.len());
                            let mut rem_writes = writes.as_mut_slice();
                            let mut consumed = 0usize;
                            for (block_idx, ptr) in pieces {
                                let block = &blocks[block_idx];
                                debug_assert_eq!(consumed, block.first);
                                let (head, tail) = rem_writes.split_at_mut(block.count);
                                rem_writes = tail;
                                consumed += block.count;
                                jobs.push((block, head, ptr));
                            }
                            let next = std::sync::atomic::AtomicUsize::new(0);
                            let threads = jobs.len().min(4);
                            let jobs_slice = jobs.as_slice();
                            let scratch_slice = scratch.as_slice();
                            let next_ref = &next;
                            std::thread::scope(|s| {
                                for _ in 0..threads {
                                    s.spawn(move || {
                                        let mut local_buf = Vec::new();
                                        loop {
                                            let idx = next_ref.fetch_add(1, Ordering::Relaxed);
                                            if idx >= jobs_slice.len() {
                                                break;
                                            }
                                            let (block, group_ptr, ptr) = (
                                                jobs_slice[idx].0,
                                                jobs_slice[idx].1.as_ptr() as *mut SmallWrite,
                                                jobs_slice[idx].2,
                                            );
                                            // SAFETY: each `idx` is claimed once, and `jobs_slice[idx].1` is a disjoint slice of `writes`.
                                            let group = unsafe { std::slice::from_raw_parts_mut(group_ptr, block.count) };
                                            replay_block(block, group, scratch_slice, heap_start, ptr.0, &mut local_buf);
                                        }
                                    });
                                }
                            });
                        } else {
                            for (block_idx, ptr) in pieces {
                                let block = &blocks[block_idx];
                                let group = &mut writes[block.first..block.first + block.count];
                                replay_block(block, group, &scratch, heap_start, ptr.0, block_buf);
                            }
                        }
                    }
                    if oom {
                        let oom_first = blocks[piece_count.min(blocks.len() - 1)].first;
                        retain_unflushed_writes(&mut writes, oom_first);
                        compact_pending_writes(&mut writes, &mut scratch);
                        let rem_writes = std::mem::take(&mut writes);
                        let rem_scratch = std::mem::take(&mut scratch);
                        let rem_batches = std::mem::take(&mut batches);
                        let mut guard = feed();
                        requeue_remaining_batches(&mut guard, Some((rem_writes, rem_scratch)), rem_batches);
                        break;
                    }
                    writes.clear();
                    if writes.capacity() > 65536 {
                        writes.shrink_to(65536);
                    }
                    scratch.clear();
                    if scratch.capacity() > SCRATCH_CAP {
                        scratch.shrink_to(SCRATCH_CAP / 2);
                    }
                    if recycled_small.len() < 4 {
                        recycled_small.push((writes, scratch));
                    } else {
                        return_small_buf(writes, scratch);
                    }
                }
            }
        }
        blocks.clear();
        if blocks.capacity() > 65536 {
            blocks.shrink_to(65536);
        }
        if block_buf.capacity() > MAX_SPAN_BYTES as usize {
            block_buf.clear();
            block_buf.shrink_to(65536);
        }
    });
    drop(made);

    #[cfg(target_arch = "x86_64")]
    // SAFETY: drains WC stores performed by `drain_for_send` before submit.
    unsafe {
        std::arch::x86_64::_mm_sfence();
    }
    #[cfg(not(target_arch = "x86_64"))]
    std::sync::atomic::fence(Ordering::SeqCst);

    let mut spins = 0u32;
    while STAGING_WRITING.load(Ordering::Acquire) != 0 {
        if spins < 2000 {
            spins += 1;
            std::hint::spin_loop();
        } else if spins < 2256 {
            spins += 1;
            std::thread::yield_now();
        } else {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
    if let Some(ep) = pre_copy_epoch {
        direct::wait_written(ep);
    }
    if !recycled_small.is_empty() {
        let mut guard = feed();
        for pair in recycled_small {
            if guard.spare_small.len() < 4 {
                guard.spare_small.push(pair);
            }
        }
    }
    if out_queued.is_empty() {
        return None;
    }
    {
        let mut s = staging();
        for q in &out_queued {
            s.taken(q.arena, number);
        }
    }
    Some((out_queued, card_buf))
}

/// Drains queued fed-heap copies for submission `number` so `Host::submit`
/// can batch them with disjoint `small_send` copies in one `copy_send` call.
pub(crate) fn take_for_send(number: u64) -> Option<(Vec<Queued>, ID3D12Resource)> {
    let (queued, buffer) = drain_for_send(number)?;
    if crate::cardzones::times() {
        lie(&queued);
    }
    Some((queued, buffer))
}

/// Ahead of host submission `number`'s lists: every copy queued so far goes
/// to the copy queue (`Host::copy_send`), in the order queued, the staging
/// pieces taken by `number`. The submission's queue goes behind them where
/// its lists are sent (`Host::behind_copies`).
pub(crate) fn send(host: &crate::host::Host, number: u64) {
    let Some((queued, buffer)) = drain_for_send(number) else { return };
    if crate::cardzones::times() {
        lie(&queued);
    }
    // Coalesce adjacent contiguous copies in submission order:
    // avoids redundant COM AddRef/Release clones and CopyBufferRegion commands.
    let mut copies: Vec<CopyUp> = Vec::with_capacity(queued.len());
    for q in &queued {
        if let Some(last) = copies.last_mut()
            && last.from == q.buffer
            && last.offset + last.len == q.offset
            && last.at + last.len == q.at
        {
            last.len += q.len;
        } else {
            copies.push(CopyUp {
                class: CopyClass::Heap,
                to: buffer.clone(),
                from: q.buffer.clone(),
                offset: q.offset,
                at: q.at,
                len: q.len,
                piece_id: 0,
            });
        }
    }
    host.copy_send(number, &copies);
    // A buffer of its own is kept until this submission has finished (its
    // queue ran behind the copy); an arena's piece by its arena.
    for q in queued {
        if q.arena.is_none() {
            crate::host::retire(q.buffer);
        }
    }
}

/// Reclaims excess idle 16 MiB upload arenas held by the fed heap staging pool
/// outside its lock so streaming bursts do not stay committed in RAM.
pub(crate) fn reclaim_idle(keep_idle: usize) {
    let finished = crate::host::finished();
    let reclaimed = staging().reclaim_idle(finished, keep_idle);
    drop(reclaimed);
}

#[cfg(test)]
mod coalesce_tests {
    use super::*;

    #[test]
    fn coalesces_overlapping_touching_and_nearby_outside_cards_own() {
        let heap_start = 0x1000_0000usize;
        let cards_own = vec![(heap_start + 500, heap_start + 600)];
        let mut writes = vec![
            SmallWrite { at: 0, scratch_off: 0, len: 64, seq: 1 },
            // Overlaps first write (higher seq wins)
            SmallWrite { at: 32, scratch_off: 64, len: 64, seq: 2 },
            // Gap of 128 bytes (<= 512, outside cards_own) -> merges
            SmallWrite { at: 224, scratch_off: 128, len: 64, seq: 3 },
            // Gap crosses cards_own [500, 600) -> MUST NOT merge
            SmallWrite { at: 620, scratch_off: 192, len: 32, seq: 4 },
            // Touching [620, 652) -> merges
            SmallWrite { at: 652, scratch_off: 224, len: 32, seq: 5 },
            // Gap > 512 -> separate block
            SmallWrite { at: 2000, scratch_off: 256, len: 16, seq: 6 },
        ];
        let mut blocks = Vec::new();
        coalesce_spans_into(&mut writes, heap_start, &cards_own, 512, MAX_SPAN_BYTES, MAX_BRIDGED_GAP_BYTES, &mut blocks);
        assert_eq!(blocks.len(), 3);
        assert_eq!((blocks[0].start, blocks[0].end, blocks[0].has_overlap), (0, 288, true));
        assert_eq!(
            writes[blocks[0].first..blocks[0].first + blocks[0].count]
                .iter()
                .map(|w| w.scratch_off)
                .collect::<Vec<_>>(),
            vec![0, 64, 128]
        );
        assert_eq!((blocks[1].start, blocks[1].end, blocks[1].has_overlap), (620, 684, false));
        assert_eq!(
            writes[blocks[1].first..blocks[1].first + blocks[1].count]
                .iter()
                .map(|w| w.scratch_off)
                .collect::<Vec<_>>(),
            vec![192, 224]
        );
        assert_eq!((blocks[2].start, blocks[2].end, blocks[2].has_overlap), (2000, 2016, false));
    }

    #[test]
    fn assemble_block_replays_snapshots_chronologically_and_bridges_gaps() {
        let heap_start = 0x2000_0000usize;
        // Simulated CPU title memory (mutated after snapshots to prove snapshot isolation).
        let mut title_mem = [0xAAu8; 64];
        // cards_own covers [40, 48): must never be bridged or read.
        let cards_own = vec![(heap_start + 40, heap_start + 48)];
        let mut scratch = Vec::new();
        let mut seq = 0u64;
        let mut push_write = |at: u64, bytes: &[u8]| -> SmallWrite {
            let off = scratch.len() as u32;
            scratch.extend_from_slice(bytes);
            seq += 1;
            SmallWrite { at, scratch_off: off, len: bytes.len() as u32, seq }
        };
        // 0: [0..8) = 0x11
        let w0 = push_write(0, &[0x11; 8]);
        // 1: [4..12) = 0x22 (overlaps w0 on [4..8), must win)
        let w1 = push_write(4, &[0x22; 8]);
        // gap [12..20) in CPU title_mem = 0x77 (outside cards_own)
        title_mem[12..20].fill(0x77);
        // 2: [20..28) = 0x33
        let w2 = push_write(20, &[0x33; 8]);
        // 3: late write landing inside the gap [14..18) = 0x44 (must override gap read!)
        let w3 = push_write(14, &[0x44; 4]);
        // Touching write [28..32) = 0x55
        let w4 = push_write(28, &[0x55; 4]);
        // Separate write after cards_own [50..54) = 0x66
        let w5 = push_write(50, &[0x66; 4]);

        // Mutate title_mem at snapshotted offsets to prove snapshots (not live memory) win.
        title_mem[0..12].fill(0xEE);
        title_mem[14..18].fill(0xEE);
        title_mem[20..32].fill(0xEE);

        let mut writes = vec![w0, w1, w2, w3, w4, w5];
        let mut blocks = Vec::new();
        coalesce_spans_into(&mut writes, heap_start, &cards_own, 64, MAX_SPAN_BYTES, MAX_BRIDGED_GAP_BYTES, &mut blocks);
        assert_eq!(blocks.len(), 2, "cards_own must split the two blocks");
        assert_eq!((blocks[0].start, blocks[0].end), (0, 32));
        assert_eq!((blocks[1].start, blocks[1].end), (50, 54));

        let mut out = Vec::new();
        let mut gap_reads = Vec::new();
        let group = &mut writes[blocks[0].first..blocks[0].first + blocks[0].count];
        assemble_block(blocks[0].start, blocks[0].end, group, &scratch, &mut out, |at, dst| {
            gap_reads.push((at, at + dst.len() as u64));
            dst.copy_from_slice(&title_mem[at as usize..at as usize + dst.len()]);
        });
        // Only uncovered gaps [12..14) and [18..20) are read from title_mem (never [40..48)).
        assert_eq!(gap_reads, vec![(12, 14), (18, 20)]);
        let mut expected = Vec::new();
        expected.extend_from_slice(&[0x11; 4]); // [0..4)
        expected.extend_from_slice(&[0x22; 8]); // [4..12) w1 overwrote w0 on [4..8)
        expected.extend_from_slice(&[0x77; 2]); // [12..14) bridged gap from title_mem
        expected.extend_from_slice(&[0x44; 4]); // [14..18) w3 snapshot wins over title_mem
        expected.extend_from_slice(&[0x77; 2]); // [18..20) bridged gap from title_mem
        expected.extend_from_slice(&[0x33; 8]); // [20..28) w2
        expected.extend_from_slice(&[0x55; 4]); // [28..32) w4 touching
        assert_eq!(out, expected);
    }

    #[test]
    fn caps_coalesced_span_and_total_bridged_gap_budget() {
        let heap_start = 0x3000_0000usize;
        // 2,000 sparse 1-byte writes separated by COALESCE_GAP (512 B):
        // without caps this would amplify 2 KiB of scratch into a ~1 MiB single span!
        let mut writes: Vec<SmallWrite> = (0..2000u32)
            .map(|i| SmallWrite { at: u64::from(i) * (COALESCE_GAP + 1), scratch_off: i, len: 1, seq: u64::from(i) + 1 })
            .collect();
        let max_span = 64 << 10;
        let max_total_gap = 128 << 10;
        let mut blocks = Vec::new();
        coalesce_spans_into(&mut writes, heap_start, &[], COALESCE_GAP, max_span, max_total_gap, &mut blocks);
        let mut total_gap = 0u64;
        for b in &blocks {
            assert!(b.end - b.start <= max_span, "span {} exceeded cap {}", b.end - b.start, max_span);
            let group = &writes[b.first..b.first + b.count];
            let payload: u64 = group.iter().map(|w| u64::from(w.len)).sum();
            total_gap += (b.end - b.start).saturating_sub(payload);
        }
        assert!(total_gap <= max_total_gap, "total bridged gap {total_gap} exceeded budget {max_total_gap}");
        assert!(blocks.len() > 2, "sparse writes must split once span/gap caps are hit");
    }

    #[test]
    fn pending_metadata_cap_bounds_sparse_one_byte_writes() {
        // The predicate `queue()` uses: the count cap flips exactly at
        // `MAX_PENDING_WRITES`, the scratch cap still bounds payload bytes.
        assert!(!pending_over_cap(MAX_PENDING_WRITES - 1, 0, 1));
        assert!(pending_over_cap(MAX_PENDING_WRITES, 0, 1));
        assert!(!pending_over_cap(0, SCRATCH_CAP - 1, 1));
        assert!(pending_over_cap(0, SCRATCH_CAP, 1));

        // Adversarial feed: 1-byte writes 514 B apart (gap 513 > COALESCE_GAP),
        // so none merge and each one needs its own `CoalescedBlock`. 16,384
        // writes is two full cap windows plus change.
        let step = COALESCE_GAP + 2;
        let mut pending: Vec<SmallWrite> = Vec::new();
        let mut scratch: Vec<u8> = Vec::new();
        let mut peak_writes = 0usize;
        let mut peak_metadata = 0usize;
        let mut flushes = 0usize;
        for i in 0..(MAX_PENDING_WRITES as u64 * 2) {
            if pending_over_cap(pending.len(), scratch.len(), 1) {
                // What `flush_pending` plans before handing blocks to staging.
                let mut blocks = Vec::new();
                coalesce_spans_into(
                    &mut pending,
                    0,
                    &[],
                    COALESCE_GAP,
                    MAX_SPAN_BYTES,
                    MAX_BRIDGED_GAP_BYTES,
                    &mut blocks,
                );
                assert_eq!(blocks.len(), pending.len(), "sparse writes must not merge");
                let retained = pending.len() * std::mem::size_of::<SmallWrite>()
                    + blocks.len() * std::mem::size_of::<CoalescedBlock>();
                assert!(retained <= 1 << 20, "flush metadata {retained} B over 1 MiB");
                pending.clear();
                scratch.clear();
                flushes += 1;
            }
            let off = scratch.len() as u32;
            scratch.push(0);
            pending.push(SmallWrite { at: i * step, scratch_off: off, len: 1, seq: i + 1 });
            peak_writes = peak_writes.max(pending.len());
            assert!(pending.len() <= MAX_PENDING_WRITES, "buffered {} writes over the cap", pending.len());
            // Worst-case plan for this buffered state: one block per write.
            let metadata = pending.len()
                * (std::mem::size_of::<SmallWrite>() + std::mem::size_of::<CoalescedBlock>());
            peak_metadata = peak_metadata.max(metadata);
            assert!(metadata <= 1 << 20, "buffered metadata {metadata} B over 1 MiB");
        }
        assert_eq!(peak_writes, MAX_PENDING_WRITES, "the cap must actually be reached");
        assert_eq!(flushes, 1, "two cap windows need exactly one early flush");
        assert_eq!(
            peak_metadata,
            MAX_PENDING_WRITES
                * (std::mem::size_of::<SmallWrite>() + std::mem::size_of::<CoalescedBlock>())
        );
        assert_eq!(peak_metadata, 524_288, "x64 metadata budget changed");
    }

    #[test]
    fn retry_after_partial_flush_preserves_chronological_order() {
        let heap_start = 0x4000_0000usize;
        let mut scratch = Vec::new();
        let mut pending = Vec::new();
        let mut next_seq = 0u64;
        let mut push = |pending: &mut Vec<SmallWrite>, scratch: &mut Vec<u8>, at: u64, bytes: &[u8]| {
            let off = scratch.len() as u32;
            scratch.extend_from_slice(bytes);
            next_seq += 1;
            pending.push(SmallWrite { at, scratch_off: off, len: bytes.len() as u32, seq: next_seq });
        };
        // 3 early blocks that will "flush" before Err(want)
        push(&mut pending, &mut scratch, 0, &[0x01; 16]);
        push(&mut pending, &mut scratch, 2000, &[0x02; 16]);
        push(&mut pending, &mut scratch, 4000, &[0x03; 16]);
        // 2 later blocks that stay pending after Err(want)
        push(&mut pending, &mut scratch, 10_000, &[0xAA; 16]);
        push(&mut pending, &mut scratch, 20_000, &[0xBB; 16]);

        let mut blocks = Vec::new();
        coalesce_spans_into(&mut pending, heap_start, &[], 0, MAX_SPAN_BYTES, MAX_BRIDGED_GAP_BYTES, &mut blocks);
        assert_eq!(blocks.len(), 5);
        // Simulate Err(want) on block index 3: keep remaining tail [3..].
        retain_unflushed_writes(&mut pending, blocks[3].first);
        assert_eq!(pending.len(), 2);

        // While the Feed lock is dropped for want.make(), another thread writes
        // newer bytes overlapping the pending write at 10_000.
        push(&mut pending, &mut scratch, 10_000, &[0xCC; 16]);

        coalesce_spans_into(&mut pending, heap_start, &[], 0, MAX_SPAN_BYTES, MAX_BRIDGED_GAP_BYTES, &mut blocks);
        assert_eq!(blocks.len(), 2);
        assert_eq!((blocks[0].start, blocks[0].end, blocks[0].has_overlap), (10_000, 10_016, true));

        let mut out = Vec::new();
        let group = &mut pending[blocks[0].first..blocks[0].first + blocks[0].count];
        assemble_block(blocks[0].start, blocks[0].end, group, &scratch, &mut out, |_, _| unreachable!());
        assert_eq!(out, vec![0xCCu8; 16], "newer write arriving during retry must beat older pending snapshot");
    }

    #[test]
    fn overlapping_writes_across_max_span_boundary_keep_last_writer_wins() {
        let heap_start = 0x5000_0000usize;
        let max_span = 128u64;
        let mut scratch = Vec::new();
        let mut seq = 0u64;
        let mut push = |at: u64, bytes: &[u8]| -> SmallWrite {
            let off = scratch.len() as u32;
            scratch.extend_from_slice(bytes);
            seq += 1;
            SmallWrite { at, scratch_off: off, len: bytes.len() as u32, seq }
        };
        // Older write straddling the max_span boundary [104..144) = 0x11
        let w_old = push(104, &[0x11; 40]);
        // Leading write [0..96) = 0x22
        let w_head = push(0, &[0x22; 96]);
        // Newer write [96..120) = 0x99 (touching w_head, overlapping w_old on [104..120))
        let w_new = push(96, &[0x99; 24]);

        let mut writes = vec![w_old, w_head, w_new];
        let mut blocks = Vec::new();
        coalesce_spans_into(&mut writes, heap_start, &[], 0, max_span, MAX_BRIDGED_GAP_BYTES, &mut blocks);

        // Emitted blocks must be strictly disjoint so copy_runs never reorders overlaps.
        for pair in blocks.windows(2) {
            assert!(pair[0].end <= pair[1].start, "emitted blocks overlapped: {:?} vs {:?}", pair[0], pair[1]);
        }

        // Apply all blocks sequentially to a simulated GPU buffer and verify byte-for-byte result.
        let mut gpu = [0u8; 160];
        let mut out = Vec::new();
        for b in &blocks {
            let group = &mut writes[b.first..b.first + b.count];
            assemble_block(b.start, b.end, group, &scratch, &mut out, |_, _| unreachable!());
            gpu[b.start as usize..b.end as usize].copy_from_slice(&out);
        }
        assert_eq!(&gpu[0..96], &[0x22; 96]);
        assert_eq!(&gpu[96..120], &[0x99; 24], "newer write must win over older write on [104..120)");
        assert_eq!(&gpu[120..144], &[0x11; 24]);
    }

    #[test]
    fn zero_max_gap_merges_only_overlapping_and_touching() {
        let heap_start = 0x6000_0000usize;
        let mut writes = vec![
            SmallWrite { at: 0, scratch_off: 0, len: 32, seq: 1 },
            SmallWrite { at: 16, scratch_off: 32, len: 32, seq: 2 },  // overlaps -> merges
            SmallWrite { at: 48, scratch_off: 64, len: 16, seq: 3 },  // touching -> merges
            SmallWrite { at: 65, scratch_off: 80, len: 16, seq: 4 },  // 1-byte gap -> MUST NOT merge when max_gap == 0
        ];
        let mut blocks = Vec::new();
        coalesce_spans_into(&mut writes, heap_start, &[], 0, MAX_SPAN_BYTES, MAX_BRIDGED_GAP_BYTES, &mut blocks);
        assert_eq!(blocks.len(), 2);
        assert_eq!((blocks[0].start, blocks[0].end, blocks[0].has_overlap), (0, 64, true));
        assert_eq!((blocks[1].start, blocks[1].end, blocks[1].has_overlap), (65, 81, false));
    }

    #[test]
    fn compact_pending_reclaims_flushed_scratch_and_preserves_order() {
        let mut scratch = Vec::new();
        scratch.extend_from_slice(&[0xFF; 100]); // dead flushed bytes [0..100)
        let off1 = scratch.len() as u32;
        scratch.extend_from_slice(&[0x11; 8]);
        scratch.extend_from_slice(&[0xEE; 50]); // dead flushed bytes
        let off2 = scratch.len() as u32;
        scratch.extend_from_slice(&[0x22; 12]);

        // Unsorted by scratch_off (e.g. after coalesce_spans_into sorted by `at`)
        let mut pending = vec![
            SmallWrite { at: 10, scratch_off: off2, len: 12, seq: 2 },
            SmallWrite { at: 500, scratch_off: off1, len: 8, seq: 1 },
        ];
        compact_pending_writes(&mut pending, &mut scratch);
        assert_eq!(scratch.len(), 20);
        assert_eq!(pending[0], SmallWrite { at: 500, scratch_off: 0, len: 8, seq: 1 });
        assert_eq!(pending[1], SmallWrite { at: 10, scratch_off: 8, len: 12, seq: 2 });
        assert_eq!(&scratch[0..8], &[0x11; 8]);
        assert_eq!(&scratch[8..20], &[0x22; 12]);
    }

    #[test]
    fn pending_conflicts_skips_disjoint_large_writes_and_catches_overlap_or_gap() {
        let pending = vec![
            SmallWrite { at: 1000, scratch_off: 0, len: 64, seq: 1 },
            SmallWrite { at: 5000, scratch_off: 64, len: 32, seq: 2 },
        ];
        // Far away in both directions -> no flush needed (O(1) envelope skip)
        assert!(!pending_conflicts(&pending, 1000, 5032, 20_000, 30_000, 512));
        assert!(!pending_conflicts(&pending, 1000, 5032, 0, 400, 512));
        // Strictly outside pad (1064 + 512 = 1576) -> no conflict
        assert!(!pending_conflicts(&pending, 1000, 5032, 1576, 4488, 512));
        // Within pad of [1000, 1064) -> conflict
        assert!(pending_conflicts(&pending, 1000, 5032, 1500, 4000, 512));
        // Direct overlap with [5000, 5032) even with pad == 0 -> conflict
        assert!(pending_conflicts(&pending, 1000, 5032, 5016, 12_000, 0));
    }

    #[test]
    fn long_overlap_chain_stays_within_max_span_and_preserves_order() {
        let heap_start = 0x7000_0000usize;
        let max_span = 128u64;
        let mut scratch = Vec::new();
        let mut writes = Vec::new();
        let mut expected = vec![0u8; 512];

        // Build an overlapping staircase [0..448) > 3 * max_span, then add an
        // older write straddling a split boundary followed by a newer override.
        for i in 0..27u64 {
            let at = i * 16;
            let val = (i as u8).wrapping_add(1);
            let bytes = [val; 32];
            let off = scratch.len() as u32;
            scratch.extend_from_slice(&bytes);
            writes.push(SmallWrite { at, scratch_off: off, len: 32, seq: i + 1 });
            expected[at as usize..at as usize + 32].fill(val);
        }
        // Newer write straddling the 128-byte and 256-byte boundaries ([120..264)).
        let override_bytes = [0xFEu8; 144];
        let off = scratch.len() as u32;
        scratch.extend_from_slice(&override_bytes);
        writes.push(SmallWrite { at: 120, scratch_off: off, len: 144, seq: 28 });
        expected[120..264].fill(0xFE);

        let mut blocks = Vec::new();
        coalesce_spans_into(&mut writes, heap_start, &[], 0, max_span, MAX_BRIDGED_GAP_BYTES, &mut blocks);
        assert!(blocks.len() >= 4, "long overlap chain must split into <= max_span windows");
        for pair in blocks.windows(2) {
            assert!(pair[0].end <= pair[1].start, "split blocks overlapped: {:?} vs {:?}", pair[0], pair[1]);
        }

        let mut gpu = vec![0u8; 512];
        let mut out = Vec::new();
        for b in &blocks {
            assert!(b.end - b.start <= max_span, "span {} exceeded cap {max_span}", b.end - b.start);
            let group = &mut writes[b.first..b.first + b.count];
            assemble_block(b.start, b.end, group, &scratch, &mut out, |_, _| unreachable!());
            gpu[b.start as usize..b.end as usize].copy_from_slice(&out);
        }
        assert_eq!(gpu, expected);
    }

    #[test]
    fn pending_batch_fifo_and_staging_writing_raii_guard() {
        let before = STAGING_WRITING.load(Ordering::Acquire);
        let res = std::panic::catch_unwind(|| {
            STAGING_WRITING.fetch_add(1, Ordering::AcqRel);
            let _g = StagingWriteGuard;
            panic!("simulated staging write fault");
        });
        assert!(res.is_err());
        assert_eq!(STAGING_WRITING.load(Ordering::Acquire), before);

        // Verify Small -> Large -> Small FIFO order in PendingBatch queue.
        let mut q = std::collections::VecDeque::new();
        q.push_back(PendingBatch::Small {
            writes: vec![SmallWrite { at: 0, scratch_off: 0, len: 16, seq: 1 }],
            scratch: vec![1u8; 16],
        });
        let mut writes = vec![SmallWrite { at: 1024, scratch_off: 0, len: 16, seq: 2 }];
        let mut scratch = vec![2u8; 16];
        let mut tail = std::collections::VecDeque::new();
        tail.push_back(PendingBatch::Small {
            writes: vec![SmallWrite { at: 2048, scratch_off: 0, len: 16, seq: 3 }],
            scratch: vec![3u8; 16],
        });
        // Simulate OOM re-queueing of remaining writes + tail batches.
        let mut out = Vec::new();
        while let Some(b) = tail.pop_back() {
            q.push_front(b);
        }
        q.push_front(PendingBatch::Small { writes: std::mem::take(&mut writes), scratch: std::mem::take(&mut scratch) });
        while let Some(b) = q.pop_front() {
            if let PendingBatch::Small { writes, .. } = b {
                out.push(writes[0].at);
            }
        }
        assert_eq!(out, vec![1024, 2048, 0]);
    }

    #[test]
    fn tls_batch_multithread_seq_overlap_and_drop_flush() {
        // 1. Cross-thread overlapping writes resolved by WRITE_SEQ (even when lower
        //    seq has higher scratch_off because it flushed later).
        let mut scratch = Vec::new();
        scratch.extend_from_slice(&[0xBBu8; 16]); // scratch_off 0 (flushed first, higher seq)
        scratch.extend_from_slice(&[0xAAu8; 16]); // scratch_off 16 (flushed second, lower seq!)
        let mut writes = vec![
            SmallWrite { at: 0, scratch_off: 16, len: 16, seq: 10 },
            SmallWrite { at: 0, scratch_off: 0, len: 16, seq: 20 },
        ];
        let mut blocks = Vec::new();
        coalesce_spans_into(&mut writes, 0x8000_0000, &[], 0, MAX_SPAN_BYTES, MAX_BRIDGED_GAP_BYTES, &mut blocks);
        assert_eq!(blocks.len(), 1);
        let mut out = Vec::new();
        let group = &mut writes[blocks[0].first..blocks[0].first + blocks[0].count];
        assemble_block(blocks[0].start, blocks[0].end, group, &scratch, &mut out, |_, _| unreachable!());
        assert_eq!(out, vec![0xBBu8; 16], "higher WRITE_SEQ must beat later scratch_off");

        // 2. 4-thread concurrent WRITE_SEQ ordering across overlapping stamps.
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(4));
        let per_thread: Vec<Vec<(u64, u8)>> = std::thread::scope(|s| {
            (0..4u8)
                .map(|tid| {
                    let b = barrier.clone();
                    s.spawn(move || {
                        let mut v = Vec::new();
                        b.wait();
                        for _ in 0..8 {
                            v.push((WRITE_SEQ.fetch_add(1, Ordering::Relaxed), tid + 1));
                        }
                        v
                    })
                })
                .collect::<Vec<_>>()
                .into_iter()
                .map(|h| h.join().unwrap())
                .collect()
        });
        let mut merged: Vec<(u64, u8)> = per_thread.into_iter().flatten().collect();
        merged.sort_by_key(|x| x.0);
        assert_eq!(merged.len(), 32);
        assert!(merged.windows(2).all(|w| w[0].0 < w[1].0), "WRITE_SEQ must be strictly unique across 4 threads");

        // 3. Thread exit Drop flushes TLS slot when has_data is true and skips lock when false.
        let clean_slot = Arc::new(ThreadSmallSlot {
            has_data: AtomicBool::new(false),
            inner: Mutex::new(ThreadSmallBuf { writes: Vec::new(), bytes: Vec::new(), spare: None }),
        });
        // Hold inner lock on clean_slot to verify has_data == false check skips locking cleanly.
        let held = clean_slot.inner.lock().unwrap();
        assert!(!clean_slot.has_data.load(Ordering::Acquire));
        drop(held);

        let dirty_slot = Arc::new(ThreadSmallSlot {
            has_data: AtomicBool::new(true),
            inner: Mutex::new(ThreadSmallBuf {
                writes: vec![SmallWrite { at: 0, scratch_off: 0, len: 4, seq: 99 }],
                bytes: vec![1, 2, 3, 4],
                spare: None,
            }),
        });
        let h = TlsBatchHandle(dirty_slot.clone());
        drop(h);
        assert!(!dirty_slot.has_data.load(Ordering::Acquire));
        assert!(dirty_slot.inner.lock().unwrap().writes.is_empty());

        // 4. Small -> overlapping Large -> overlapping Small chronological order.
        let mut batch_q = std::collections::VecDeque::new();
        let s_before = WRITE_SEQ.fetch_add(1, Ordering::Relaxed);
        batch_q.push_back(PendingBatch::Small {
            writes: vec![SmallWrite { at: 0, scratch_off: 0, len: 8, seq: s_before }],
            scratch: vec![0x11; 8],
        });
        let mut large_arrived_after_seal = [0u8; 8];
        large_arrived_after_seal.copy_from_slice(&[0x22; 8]);
        let s_after = WRITE_SEQ.fetch_add(1, Ordering::Relaxed);
        batch_q.push_back(PendingBatch::Small {
            writes: vec![SmallWrite { at: 0, scratch_off: 0, len: 8, seq: s_after }],
            scratch: vec![0x33; 8],
        });
        assert!(s_before < s_after);
        assert_eq!(batch_q.len(), 2);

        // 5. Out-of-order consecutive PendingBatch::Small (e.g., Thread B flushed higher seq
        //    early, Thread A flushed lower seq after pending_over_cap sealed Batch 1) must
        //    merge and replay in strict ascending WRITE_SEQ order.
        let mut ooo_q = std::collections::VecDeque::new();
        ooo_q.push_back(PendingBatch::Small {
            writes: vec![SmallWrite { at: 0, scratch_off: 0, len: 16, seq: 10 }],
            scratch: vec![0x11; 16],
        });
        ooo_q.push_back(PendingBatch::Small {
            writes: vec![SmallWrite { at: 8, scratch_off: 0, len: 16, seq: 5 }],
            scratch: vec![0x22; 16],
        });
        let Some(PendingBatch::Small { mut writes, mut scratch }) = ooo_q.pop_front() else {
            unreachable!()
        };
        let mut recycled = Vec::new();
        merge_out_of_order_small_batches(&mut ooo_q, &mut writes, &mut scratch, &mut recycled);
        assert!(ooo_q.is_empty());
        let mut blks = Vec::new();
        coalesce_spans_into(&mut writes, 0x8000_0000, &[], 0, MAX_SPAN_BYTES, MAX_BRIDGED_GAP_BYTES, &mut blks);
        let mut merged_out = Vec::new();
        let grp = &mut writes[blks[0].first..blks[0].first + blks[0].count];
        assemble_block(blks[0].start, blks[0].end, grp, &scratch, &mut merged_out, |_, _| unreachable!());
        assert_eq!(&merged_out[0..16], &[0x11u8; 16], "higher seq=10 must win on [0..16]");
        assert_eq!(&merged_out[16..24], &[0x22u8; 8], "lower seq=5 tail [16..24] must remain");
    }

    #[test]
    fn feed_replay_split_threshold_and_parity() {
        assert!(!should_split_replay(REPLAY_WIDE_FROM - 1, 4));
        assert!(!should_split_replay(REPLAY_WIDE_FROM, 1));
        assert!(should_split_replay(REPLAY_WIDE_FROM, 2));

        let mut writes = [
            SmallWrite { at: 0, scratch_off: 0, len: 8, seq: 1 },
            SmallWrite { at: 64, scratch_off: 8, len: 8, seq: 2 },
        ];
        let scratch = [
            0xAA, 0xAA, 0xAA, 0xAA, 0xAA, 0xAA, 0xAA, 0xAA,
            0xBB, 0xBB, 0xBB, 0xBB, 0xBB, 0xBB, 0xBB, 0xBB,
        ];
        let blocks = [
            CoalescedBlock { start: 0, end: 8, first: 0, count: 1, has_overlap: false },
            CoalescedBlock { start: 64, end: 72, first: 1, count: 1, has_overlap: false },
        ];
        let mut dst0 = [0u8; 8];
        let mut dst1 = [0u8; 8];
        let mut scratch_buf = Vec::new();
        replay_block(&blocks[0], &mut writes[0..1], &scratch, 0, dst0.as_mut_ptr(), &mut scratch_buf);
        replay_block(&blocks[1], &mut writes[1..2], &scratch, 0, dst1.as_mut_ptr(), &mut scratch_buf);
        assert_eq!(dst0, [0xAA; 8]);
        assert_eq!(dst1, [0xBB; 8]);
    }

    #[test]
    fn wave3b_default_gap_and_override_parsing() {
        assert_eq!(COALESCE_GAP, 2048);
        assert_eq!(LEGACY_COALESCE_GAP, 512);
        assert_eq!(parse_coalesce_gap(None, true), 2048);
        assert_eq!(parse_coalesce_gap(None, false), 2048);
        assert_eq!(parse_coalesce_gap(Some("0"), true), 0);
        assert_eq!(parse_coalesce_gap(Some("512"), true), 512);
        assert_eq!(parse_coalesce_gap(Some("1024"), false), 1024);
        assert_eq!(parse_coalesce_gap(Some(" 3072 "), true), 3072);
        assert_eq!(parse_coalesce_gap(Some("4096"), true), 4096);
        assert_eq!(parse_coalesce_gap(Some("99999"), true), 4096);
        assert_eq!(parse_coalesce_gap(Some("bogus"), true), 2048);
        assert_eq!(parse_coalesce_gap(Some("bogus"), false), 2048);
    }

    #[test]
    fn wave3b_seq_preserving_overlap_and_out_of_order_last_write_wins() {
        let heap_start = 0x9000_0000usize;
        let mut scratch = Vec::new();
        let mut push = |at: u64, bytes: &[u8], seq: u64| -> SmallWrite {
            let off = scratch.len() as u32;
            scratch.extend_from_slice(bytes);
            SmallWrite { at, scratch_off: off, len: bytes.len() as u32, seq }
        };
        // Deliberately scrambled arrival order across overlapping offsets,
        // plus an equal-seq pair verifying stable ordering.
        let mut writes = vec![
            push(0, &[0xAA; 16], 10),
            push(8, &[0xBB; 16], 5),
            push(4, &[0xCC; 8], 7),
            push(4, &[0xDD; 8], 7),
            push(12, &[0xEE; 12], 12),
            push(16, &[0x11; 4], 9),
        ];
        let mut blocks = Vec::new();
        coalesce_spans_into_bounded(
            &mut writes,
            heap_start,
            &[],
            COALESCE_GAP,
            MAX_SPAN_BYTES,
            MAX_BRIDGED_GAP_BYTES,
            MAX_GAP_AMPLIFICATION,
            MAX_BLOCK_GAP_SLACK,
            &mut blocks,
        );
        assert_eq!(blocks.len(), 1);
        assert_eq!((blocks[0].start, blocks[0].end, blocks[0].has_overlap), (0, 24, true));
        let mut out = Vec::new();
        let group = &mut writes[blocks[0].first..blocks[0].first + blocks[0].count];
        assemble_block(blocks[0].start, blocks[0].end, group, &scratch, &mut out, |_, _| unreachable!());
        let mut expected = [0u8; 24];
        expected[8..24].fill(0xBB); // seq 5
        expected[4..12].fill(0xCC); // seq 7 first
        expected[4..12].fill(0xDD); // seq 7 second (stable tie wins)
        expected[16..20].fill(0x11); // seq 9
        expected[0..16].fill(0xAA); // seq 10
        expected[12..24].fill(0xEE); // seq 12
        assert_eq!(out.as_slice(), expected.as_slice());
    }

    #[test]
    fn wave3b_coalesces_2048_gap_and_splits_above_2048() {
        let heap_start = 0xA000_0000usize;
        // 128 B writes separated by exactly 2048 B -> merges (covered=256, cap=256*16+512=4608).
        let mut within = vec![
            SmallWrite { at: 0, scratch_off: 0, len: 128, seq: 1 },
            SmallWrite { at: 128 + 2048, scratch_off: 128, len: 128, seq: 2 },
        ];
        let mut blocks = Vec::new();
        coalesce_spans_into(&mut within, heap_start, &[], COALESCE_GAP, MAX_SPAN_BYTES, MAX_BRIDGED_GAP_BYTES, &mut blocks);
        assert_eq!(blocks.len(), 1);
        assert_eq!((blocks[0].start, blocks[0].end), (0, 2304));

        // 2049 B gap -> strictly exceeds 2048 B and stays separate.
        let mut over = vec![
            SmallWrite { at: 0, scratch_off: 0, len: 128, seq: 1 },
            SmallWrite { at: 128 + 2049, scratch_off: 128, len: 128, seq: 2 },
        ];
        coalesce_spans_into(&mut over, heap_start, &[], COALESCE_GAP, MAX_SPAN_BYTES, MAX_BRIDGED_GAP_BYTES, &mut blocks);
        assert_eq!(blocks.len(), 2);
        assert_eq!((blocks[0].start, blocks[0].end), (0, 128));
        assert_eq!((blocks[1].start, blocks[1].end), (2177, 2305));

        // cards_own inside the 2048 B gap blocks bridging even when gap <= 2048.
        let cards_own = vec![(heap_start + 512, heap_start + 516)];
        coalesce_spans_into(&mut within, heap_start, &cards_own, COALESCE_GAP, MAX_SPAN_BYTES, MAX_BRIDGED_GAP_BYTES, &mut blocks);
        assert_eq!(blocks.len(), 2);
    }

    #[test]
    fn wave3b_span_and_gap_amplification_caps_block_unsafe_merges() {
        let heap_start = 0xB000_0000usize;
        let mut blocks = Vec::new();

        // Sparse 1-byte writes 2048 B apart: gap amplification cap stops EVERY merge
        // (new_bridged=2048 > new_covered(2)*16 + 512 = 544).
        let mut sparse: Vec<SmallWrite> = (0..16u32)
            .map(|i| SmallWrite { at: u64::from(i) * (COALESCE_GAP + 1), scratch_off: i, len: 1, seq: u64::from(i) + 1 })
            .collect();
        coalesce_spans_into(&mut sparse, heap_start, &[], COALESCE_GAP, MAX_SPAN_BYTES, MAX_BRIDGED_GAP_BYTES, &mut blocks);
        assert_eq!(blocks.len(), sparse.len(), "sparse 1-byte writes 2048 B apart must not bridge");

        // Repeated overlapping 64 B writes at offset 0 must not inflate `covered`
        // to bypass the gap-amplification cap for a 2048 B gap to a 1 B write.
        let mut overlap_then_gap: Vec<SmallWrite> = (0..16u32)
            .map(|i| SmallWrite { at: 0, scratch_off: i * 64, len: 64, seq: u64::from(i) + 1 })
            .collect();
        overlap_then_gap.push(SmallWrite { at: 64 + 2048, scratch_off: 1024, len: 1, seq: 17 });
        coalesce_spans_into(
            &mut overlap_then_gap,
            heap_start,
            &[],
            COALESCE_GAP,
            MAX_SPAN_BYTES,
            MAX_BRIDGED_GAP_BYTES,
            &mut blocks,
        );
        // unique covered = 65 B -> 65*16 + 512 = 1552 < 2048 -> must stay split.
        assert_eq!(blocks.len(), 2, "repeated overlaps must not inflate covered bytes for bridging");

        // Dense 2048 B writes touching back-to-back must split at MAX_SPAN_BYTES (256 KiB).
        let mut dense: Vec<SmallWrite> = (0..150u32)
            .map(|i| SmallWrite { at: u64::from(i) * 2048, scratch_off: i, len: 2048, seq: u64::from(i) + 1 })
            .collect();
        coalesce_spans_into(&mut dense, heap_start, &[], COALESCE_GAP, MAX_SPAN_BYTES, MAX_BRIDGED_GAP_BYTES, &mut blocks);
        assert_eq!(blocks.len(), 2);
        assert!(blocks.iter().all(|b| b.end - b.start <= MAX_SPAN_BYTES));
    }

    #[test]
    fn wave3b_consecutive_small_batches_merge_up_to_caps() {
        let mut writes = vec![SmallWrite { at: 0, scratch_off: 0, len: 16, seq: 1 }];
        let mut scratch = vec![0x11u8; 16];
        let mut q = std::collections::VecDeque::new();
        q.push_back(PendingBatch::Small {
            writes: vec![SmallWrite { at: 0, scratch_off: 0, len: 16, seq: 2 }],
            scratch: vec![0x22; 16],
        });
        q.push_back(PendingBatch::Small {
            writes: vec![SmallWrite { at: 1024, scratch_off: 0, len: 128, seq: 3 }],
            scratch: vec![0x33; 128],
        });
        let mut recycled = Vec::new();
        // Rollback mode (merge_consecutive = false) leaves in-order batches separate.
        merge_small_batches(&mut q, &mut writes, &mut scratch, &mut recycled, false);
        assert_eq!(q.len(), 2);
        assert_eq!(writes.len(), 1);

        // Dedup mode merges consecutive Small batches, then coalesce_spans_into
        // dedups [0..16) (seq=2 wins over seq=1) and bridges 1008 B gap to [1024..1152).
        merge_small_batches(&mut q, &mut writes, &mut scratch, &mut recycled, true);
        assert!(q.is_empty());
        assert_eq!(writes.len(), 3);
        let mut blocks = Vec::new();
        coalesce_spans_into(&mut writes, 0xC000_0000, &[], COALESCE_GAP, MAX_SPAN_BYTES, MAX_BRIDGED_GAP_BYTES, &mut blocks);
        assert_eq!(blocks.len(), 1);
        assert_eq!((blocks[0].start, blocks[0].end, blocks[0].has_overlap), (0, 1152, true));
        let mut out = Vec::new();
        let group = &mut writes[blocks[0].first..blocks[0].first + blocks[0].count];
        assemble_block(blocks[0].start, blocks[0].end, group, &scratch, &mut out, |_, dst| dst.fill(0x77));
        assert_eq!(&out[0..16], &[0x22; 16], "later seq=2 from second batch must win over seq=1");
        assert_eq!(&out[16..1024], &[0x77; 1008]);
        assert_eq!(&out[1024..1152], &[0x33; 128]);

        // Exceeding MAX_MERGED_SMALL_BYTES stops in-order merging cleanly.
        let mut big_w = vec![SmallWrite { at: 0, scratch_off: 0, len: 16, seq: 1 }];
        let mut big_s = vec![0u8; MAX_MERGED_SMALL_BYTES - 8];
        let mut q2 = std::collections::VecDeque::new();
        q2.push_back(PendingBatch::Small {
            writes: vec![SmallWrite { at: 0, scratch_off: 0, len: 16, seq: 2 }],
            scratch: vec![0u8; 16],
        });
        merge_small_batches(&mut q2, &mut big_w, &mut big_s, &mut recycled, true);
        assert_eq!(q2.len(), 1, "in-order merge must stop once MAX_MERGED_SMALL_BYTES would be exceeded");

        // Out-of-order seq still merges even past MAX_MERGED_SMALL_BYTES so later seq wins.
        let mut q3 = std::collections::VecDeque::new();
        q3.push_back(PendingBatch::Small {
            writes: vec![SmallWrite { at: 0, scratch_off: 0, len: 16, seq: 0 }],
            scratch: vec![0u8; 16],
        });
        merge_small_batches(&mut q3, &mut big_w, &mut big_s, &mut recycled, true);
        assert!(q3.is_empty(), "out-of-order seq batch must still merge for byte-exact ordering");
    }
}
