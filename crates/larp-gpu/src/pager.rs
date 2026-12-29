//! The layer's allocator of streamed memory, in place of the title's pager.
//!
//! **What it replaces.** The title's pager hands streamed resources
//! address ranges in two windows (A for the CPU, B for the GPU) and
//! maps pool pages under them with page-mapping calls on its own copy
//! queue. Here the windows are one
//! arena of ordinary title memory, write-watched like any plain reservation
//! (`crate::watch`), and nothing is mapped or unmapped in it: the
//! front end replaces the pager's entry points whole (`apps/larp`
//! `hooks::stream_pager`) and they call this module. `xmem_pager_init`
//! publishes the arena as both windows, so every address the title derives
//! from them (window B to A and back) is the arena address itself; the
//! title's own windows stay reserved and idle.
//!
//! **The arena.** A reservation of the window's size in the title's own
//! window's address range, made by the runtime as the title's plain
//! reservations are (`larp_hle` xmem `XMemVirtualAlloc`, registered in
//! `crate::regions`). Its pages are committed where the title's pager
//! mapped pool pages and decommitted where it unmapped them: a block's
//! first pages, as many as its chunk's size rounded to 64 KiB (the title
//! maps no more of a block), and a small page, at the hand-out; all of them
//! when the block or the emptied small page goes back to the free ones
//! (one a storage read still writes: when it leaves its rest). So what the
//! process has committed of the arena is what is handed out, and a title
//! or layer access to memory given back faults as it would on the console
//! once the unmap ran, where it read whatever the next owner wrote. The
//! layer's own reads of title memory at an address it holds from before a
//! release go through the kernel and fail there (`crate::safecopy`). Two
//! of its accesses come after the recording. The rectangle expansion
//! (`crate::draw`) reads its vertices at the submission: a streamed
//! buffer's only where a pipeline got no rectangle stage and its vertex
//! buffer is a piece (the pieces' line counts those reads). It reads a
//! piece's system copy with a copy that fails instead of faulting
//! (`crate::safecopy` `copy_known`): a page decommitted by then leaves the
//! rectangles zeroed and not drawn (counted in the pieces' line), and one
//! handed out again holds the next owner's bytes, as on the console. A
//! read-back's rows (`crate::host` `read_backs`) are written to the
//! address of the title's buffer object, which for a streamed buffer is
//! its piece's and no memory at all (`crate::pieces`).
//!
//! **The shapes.** As the title's pager hands them out:
//! - A chunk of over 61441 bytes gets a block of its own: 64 KiB pages, a
//!   power of two of them, aligned to the block's size, from a buddy
//!   allocator over the arena's pages ([`Buddy`]); the lowest free address
//!   that fits is taken.
//! - A smaller chunk gets 4 KiB slots in a small page (one 64 KiB page of 16
//!   slots); a chunk of the CPU (a resource map's virtual chunk) and one of
//!   the GPU (a physical chunk) never share a page. The first run of free
//!   slots that fits is taken, in the lowest page that has one.
//! - A map with a page count (`small_pages`, the trim of its last virtual
//!   chunk) gives back all of that chunk but its first slots: its page
//!   becomes a small page whose first `small_pages` slots stay handed out.
//!
//! **The budget.** The title's counter `g_mem_stream_pool_used` is kept as
//! the title's pager keeps it, under the title's own lock
//! (`g_xmem_pager_lock`, through the title's lock functions): a block adds
//! its chunk's size rounded to 64 KiB at the map's success, a new small
//! page adds 64 KiB, a small page emptied takes it back. A map whose
//! estimate does not fit under `g_mem_stream_pool_budget` is refused and
//! sets `g_mem_stream_starved`; a new small page is refused when the
//! counter stands at the budget. The peak is kept. This module keeps its
//! own count from what it holds, for the frame line beside the title's.
//!
//! **The loan.** A budget [`lower_budget`] lowered holds the title to less
//! than its console gives it, and while the game runs the title copes by
//! its own means (its fit, its pressure levels). It cannot while it holds
//! the game until the streaming around a point is in (its streaming pause,
//! [`STREAMING_PAUSE`] of `g_sys_pause_q`): with the pool full of what it
//! may not give back, nothing it waits for can come in, and
//! `xmem_stream_pressure_frame_update_q` takes that for a deadlock. Once
//! the pool was refused at its highest pressure level with nothing to give
//! back three times, and the requests it watches neither fell in number
//! nor moved since its last look, it breaks into the debugger while the
//! pause is held: `int3`, exception `0x80000003` at `title+0x2279daa`,
//! with `al` = 2 (the pause byte) at the break. So in that pause a hand-out
//! the lowered budget refuses raises the budget instead (a loan,
//! [`Locked::lend`]): by what the hand-out needs and [`LOAN_STEP`] more, up
//! to the title's own budget, less what the card has no room for under its
//! target ([`loan_ceiling`]). Once the pause is over the budget steps back
//! down with the use at every hand-out and release ([`repaid`]), never
//! under the use, to the lowered one.
//!
//! **The GPU side.** Nothing of the arena is on the card: a buffer whose
//! memory lies in it has a piece of the layer's buffers (`crate::pieces`),
//! made from its bytes there and released when the memory comes back here
//! (a block, a small page's slots), and the ray-tracing structures named
//! in that memory end with it (`crate::rt::released`). Mip levels hold no
//! range of the arena: they are held under handles (`crate::mips`). A
//! loaded texture's bytes come with its chunk and go to the card under a
//! handle at the place; the pages that hold nothing else stay handed out
//! and committed, their content given up (`crate::streamed::placed`). Where
//! the title's pager would have unmapped pages of window B, the texture
//! events hear it (`crate::texevents::unmapped`).
//!
//! **Reads in flight.** The title's pager counts a block's users: a storage
//! read into a block holds it from its enqueue to its batch's poll, so a
//! block released meanwhile is not handed out again until the read is done.
//! Here a block or an emptied small page that a read the layer serves still
//! writes ([`install`]'s question, answered by the storage queue) rests
//! until it does not, and is looked at again before the next block is taken.
//! The title's count leaves at the release, as the title's does.
//!
//! **Checks.** A wrong hand-out corrupts memory silently. Every hand-out is
//! taken from free space only, so two live ones cannot overlap; every
//! release is checked against what is live there (a block of that shape, or
//! slots all handed out), and one that does not match is refused and said
//! loudly ([`breach`]).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering::{self, Acquire, Relaxed, Release}};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::Duration;

pub mod raise;

/// The pager's page and a small page's slot.
pub const PAGE: usize = 64 << 10;
const SLOT: usize = 4 << 10;
/// The smallest chunk that gets a block of its own (the title's
/// `xmem_pager_alloc_resource_map`: a chunk of 0 to 61441 bytes gets slots).
const BIG: u64 = 61442;
/// Orders of the buddy allocator: blocks of 1 to 2^MAX_ORDER pages.
const MAX_ORDER: usize = 20;

/// Where the title keeps what the allocator works with: offsets resolved to
/// addresses in its image.
#[derive(Clone, Copy, Debug)]
pub struct Title {
    /// `g_xmem_pager_lock` and the title's functions that take and give
    /// it (`fn(&lock)`).
    pub lock: usize,
    pub lock_fn: usize,
    pub unlock_fn: usize,
    /// `g_mem_stream_pool_used`, `g_mem_stream_pool_budget` (eight bytes
    /// each), `g_mem_stream_starved` (a byte) and the peak of the used
    /// count (eight bytes).
    pub used: usize,
    pub budget: usize,
    pub starved: usize,
    pub peak: usize,
    /// `g_mem_stream_category_budgets`: [`CATEGORIES`] budgets of eight
    /// bytes each.
    pub categories: usize,
    /// `g_sys_pause_q`, the title's pause reasons (a byte), of which
    /// [`STREAMING_PAUSE`] is the one the loan goes by; 0: none known (no
    /// loan).
    pub pause: usize,
    /// Where the title keeps the address of its watch over a starved pool
    /// ([`relieve`]); 0: not known.
    pub watch: usize,
}

/// The bit of `g_sys_pause_q` held while the title holds the game until
/// the streaming around a point is in (module comment, **The loan**).
/// `sys_pause_update_q` holds a bit for each kind of pause request held,
/// bit 1 for kind 2, and the title makes a request of kind 2 at one site
/// only: the wait for the streaming around a point, while some of what it
/// counts there is not in.
pub const STREAMING_PAUSE: u8 = 1 << 1;

/// The least a loan raises the budget by past what its hand-out needs: room
/// for the next hand-outs of the same wait, and for the title's own
/// reservations from the pool (its jobs' pages, which it refuses itself at
/// the budget) without a loan each.
const LOAN_STEP: u64 = 64 << 20;

/// The most a burst ([`Locked::burst`]) raises the lowered budget by.
const BURST: u64 = 512 << 20;
/// How long a burst's budget stands after it was last raised, in
/// milliseconds; then it steps back with the use, as a loan does.
const BURST_HOLD_MS: u64 = 15_000;

/// The title's streaming categories, each with a budget of its own.
const CATEGORIES: usize = 10;

/// Where the title keeps the allocator's lock and counters ([`install`]).
static TITLE: OnceLock<Title> = OnceLock::new();
/// The pool budget the launch asked for, in bytes; 0 for the title's own
/// ([`install`], [`lower_budget`]).
static ASKED: AtomicU64 = AtomicU64::new(0);
/// The title's own pool budget and the one [`lower_budget`] lowered it to,
/// in bytes; both 0 while the title's stands (nothing is lent).
static OWN: AtomicU64 = AtomicU64::new(0);
static LOWERED: AtomicU64 = AtomicU64::new(0);
/// The title's own pool budget when the small-allocation reserve is on
/// ([`small_reserve_native_ceiling`]), else `0`.
static NATIVE_BUDGET: AtomicU64 = AtomicU64::new(0);

/// Largest hand-out that may use the small-allocation reserve (256 KiB:
/// 64 KiB small pages, UI and map tiles, gallery thumbnails); large world
/// textures and geometry stay bounded by the lowered pool budget.
const SMALL_RESERVE_MAX_ALLOC: u64 = 256 << 10;
/// Headroom above a lowered pool budget kept for small hand-outs only,
/// never past the title's own budget.
const SMALL_RESERVE_BYTES: u64 = 128 << 20;

/// The ceiling for the small-allocation reserve: on only for an explicit
/// `--stream-budget` with the card's budget known; an automatic budget or
/// an unknown card budget gets none (`0`).
fn small_reserve_native_ceiling(source: BudgetSource, own: u64, process_budget: u64) -> u64 {
    if source == BudgetSource::Set && process_budget > 0 { own } else { 0 }
}

/// The pool ceiling for a hand-out of `bytes`: a small one may go up to
/// [`SMALL_RESERVE_BYTES`] past a lowered `budget` (never past
/// `native_budget`), so the map screen's and the UI's small pieces are not
/// starved when the world's streaming has filled the pool.
fn budget_limit_for(bytes: u64, budget: u64, native_budget: u64) -> u64 {
    if bytes <= SMALL_RESERVE_MAX_ALLOC && native_budget > budget {
        budget.saturating_add(SMALL_RESERVE_BYTES).min(native_budget)
    } else {
        budget
    }
}
/// The most the budget may be lent up to in the title's streaming pause
/// held now, set at the pause's first loan; 0 while none is lent in one.
static CEILING: AtomicU64 = AtomicU64::new(0);
/// Loans made since the start ([`Locked::lend`]).
static LOANS: AtomicU64 = AtomicU64::new(0);
/// Until when ([`burst_now`]) a burst's budget stands; 0: no burst.
/// Written under the title's lock.
static BURST_UNTIL: AtomicU64 = AtomicU64::new(0);
/// Whether the launch explicitly asked for an uncapped pool (`budget == Some(0)`),
/// suppressing auto-lowering.
static EXPLICIT_UNCAPPED: AtomicBool = AtomicBool::new(false);
/// Effective stream pool budget (bytes) and source recorded in [`lower_budget`];
/// 0 before [`open`].
static EFFECTIVE_BUDGET: AtomicU64 = AtomicU64::new(0);
static EFFECTIVE_SOURCE: AtomicU8 = AtomicU8::new(0);
/// Set by the front end when the launch stream budget was chosen automatically.
static BUDGET_AUTO_MARKED: AtomicBool = AtomicBool::new(false);

/// Origin of the active streamed-memory pool budget shown in diagnostic overlays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BudgetSource {
    Title = 1,
    Auto = 2,
    Set = 3,
    /// Past the title's own ([`raise`]).
    Raised = 4,
}

impl BudgetSource {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Title => "title",
            Self::Auto => "auto",
            Self::Set => "set",
            Self::Raised => "raised",
        }
    }

    fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(Self::Title),
            2 => Some(Self::Auto),
            3 => Some(Self::Set),
            4 => Some(Self::Raised),
            _ => None,
        }
    }
}

/// Marks whether the launch stream budget was chosen automatically from GPU VRAM.
pub fn mark_budget_auto(auto: bool) {
    BUDGET_AUTO_MARKED.store(auto, Relaxed);
}

/// Active stream pool budget in bytes and its source (`title`, `auto`, or `set`),
/// once [`lower_budget`] has inspected the title's pool budget.
pub(crate) fn effective_budget() -> Option<(u64, BudgetSource)> {
    let bytes = EFFECTIVE_BUDGET.load(Acquire);
    let source = BudgetSource::from_u8(EFFECTIVE_SOURCE.load(Relaxed))?;
    (bytes != 0).then_some((bytes, source))
}

fn record_effective_budget(bytes: u64, source: BudgetSource) {
    EFFECTIVE_SOURCE.store(source as u8, Relaxed);
    EFFECTIVE_BUDGET.store(bytes, Release);
}

/// Formats an effective stream budget and its source for the F3 perf overlay,
/// matching [`crate::overlay::perf`]'s pool-row size units.
pub(crate) fn format_stream_budget(bytes: u64, source: BudgetSource) -> String {
    let size = if bytes >= 1 << 30 {
        format!("{:.1} GB", bytes as f64 / (1u64 << 30) as f64)
    } else {
        format!("{} MB", bytes >> 20)
    };
    format!("{size} ({})", source.label())
}
/// Whether a storage read the layer serves, not finished, writes `[at, at +
/// len)` (`larp_hle` dstorage `destination_in_flight`).
static IN_FLIGHT: OnceLock<fn(usize, usize) -> bool> = OnceLock::new();
/// The arena's start and length, from [`open`].
static ARENA: [AtomicUsize; 2] = [AtomicUsize::new(0), AtomicUsize::new(0)];
/// The length of the reservation [`open`] was given, which the title is told as its windows'
/// size (the arena is its whole 64 KiB pages).
static RESERVED: AtomicUsize = AtomicUsize::new(0);

/// Whether any of `[at, at + len)` lies in the address range of streamed memory: the
/// reservation published as the pager's windows, `[base, base + its size)` as the title tests
/// an address against them (false before [`open`]). No buffer of `crate::rt` that holds
/// ray-tracing structures has a card range that meets it, so a structure's card address is
/// never a prebuilt structure's title address, nor an address the title would rebase as one
/// of its windows'.
pub(crate) fn meets_window(at: u64, len: u64) -> bool {
    let (base, size) = (ARENA[0].load(Relaxed) as u64, RESERVED.load(Relaxed) as u64);
    size != 0 && at < base + size && base < at.saturating_add(len.max(1))
}

/// Whether `[at, at + len)` lies in the arena (none before [`open`]).
pub(crate) fn in_arena(at: usize, len: usize) -> bool {
    let (base, size) = (ARENA[0].load(Relaxed), ARENA[1].load(Relaxed));
    size != 0 && at >= base && at.checked_add(len).is_some_and(|end| end <= base + size)
}

/// The front end replaced the pager's entry points; `title` is where the
/// title keeps its lock and counters, `in_flight` whether a storage read
/// still writes a range, `budget` the pool budget the launch asked for in
/// place of the title's ([`lower_budget`]). Call before the title runs.
pub fn install(title: Title, in_flight: fn(usize, usize) -> bool, budget: Option<u64>) {
    let _ = TITLE.set(title);
    let _ = IN_FLIGHT.set(in_flight);
    EXPLICIT_UNCAPPED.store(budget == Some(0), Relaxed);
    ASKED.store(budget.unwrap_or(0), Relaxed);
}

fn is_explicit_uncap_str(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "0" | "off" | "none" | "unlimited" | "uncapped" | "title"
    )
}

fn explicit_uncapped_env() -> bool {
    ["LARP_STREAM_BUDGET", "LARP_STREAM_BUDGET_MB"]
        .into_iter()
        .find_map(|key| std::env::var(key).ok().filter(|raw| !raw.trim().is_empty()))
        .is_some_and(|raw| is_explicit_uncap_str(&raw))
}

/// Computes the continuous automatic stream pool budget (in bytes, 64 KiB aligned)
/// from available VRAM (`available_vram_bytes`: live DXGI `process_budget`, or
/// `dedicated * 85%` as startup estimate), hardware ray-tracing state, and output
/// pixel count (`0` treated as `1920x1080`).
///
/// The pool takes a share of what is left after the fixed needs: 80% up to 9000 MiB available,
/// all of it from 10000 MiB on, in between in proportion. So a 12 GB card keeps the title's own
/// budget at 4K. The dynamic governor (`crate::cardmem`) lowers detail where that proves too much.
pub fn compute_auto_stream_budget_bytes(
    available_vram_bytes: u64,
    hw_rt_enabled: bool,
    pixels: u64,
) -> u64 {
    const MIB: u128 = 1 << 20;
    const BASE_FIXED: u128 = 2200 * MIB;
    const RT_OVERHEAD: u128 = 450 * MIB;
    const SAFETY_MARGIN: u128 = 512 * MIB;
    // Use the live allowance (or startup estimate), not nominal board capacity.
    const SMALL_CARD_THRESHOLD: u128 = 9000 * MIB;
    const MIN_POOL_SMALL: u128 = 1800 * MIB;
    const MIN_POOL_LARGE: u128 = 2400 * MIB;
    const SHARE_SMALL: u128 = 80;
    const FULL_SHARE_FROM: u128 = 10_000 * MIB;
    const DEFAULT_PIXELS: u128 = 1920 * 1080;

    let eff_pixels = if pixels == 0 {
        DEFAULT_PIXELS
    } else {
        u128::from(pixels)
    };
    let rt_overhead = if hw_rt_enabled { RT_OVERHEAD } else { 0 };
    let res_overhead = (eff_pixels.saturating_mul(135 * MIB)) / 1_000_000;
    let fixed_total = BASE_FIXED + rt_overhead + res_overhead + SAFETY_MARGIN;
    let available = u128::from(available_vram_bytes);
    let headroom = available.saturating_sub(fixed_total);
    let ramp = FULL_SHARE_FROM - SMALL_CARD_THRESHOLD;
    let into_ramp = available.saturating_sub(SMALL_CARD_THRESHOLD).min(ramp);
    let share = SHARE_SMALL + (100 - SHARE_SMALL) * into_ramp / ramp;
    let floor = if available < SMALL_CARD_THRESHOLD {
        MIN_POOL_SMALL
    } else {
        MIN_POOL_LARGE
    };
    let pool = ((headroom * share) / 100).max(floor);
    (pool.min(u128::from(u64::MAX)) as u64) & !0xFFFF
}

/// What the desktop and small programs hold beside a game on a PC where the
/// start budgets fit.
const OTHERS_USUAL: u64 = 1280 << 20;

/// The part of the system's `budget` to reckon with while `others` is held by
/// other programs. At the start the system gives nearly the whole card
/// whatever they hold, and takes it off once the card fills; the title gives
/// little of a pool back by then. Only what they hold over [`OTHERS_USUAL`]
/// counts, and a budget that is that low already is left.
fn beside_others(budget: u64, physical: u64, others: u64) -> u64 {
    if physical == 0 || others <= OTHERS_USUAL {
        return budget;
    }
    budget.min((physical / 100 * 95).saturating_sub(others - OTHERS_USUAL))
}

fn parse_resolution_pixels(raw: &str) -> Option<u64> {
    let trimmed = raw.trim();
    let sep = trimmed.find(['x', 'X'])?;
    let w = trimmed[..sep].trim().parse::<u64>().ok()?;
    let h = trimmed[sep + 1..].trim().parse::<u64>().ok()?;
    (w > 0 && h > 0).then(|| w.saturating_mul(h))
}

fn env_hw_rt_enabled() -> bool {
    std::env::var("LARP_HW_RT")
        .ok()
        .as_deref()
        .map(str::trim)
        != Some("0")
}

fn resolved_output_pixels() -> u64 {
    ["LARP_NATIVE_OUTPUT", "LARP_NATIVE_SIZE", "LARP_RESOLUTION"]
        .into_iter()
        .find_map(|key| {
            std::env::var(key)
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        })
        .and_then(|res| parse_resolution_pixels(&res))
        .or_else(|| {
            larp_core::NATIVE_OUTPUT
                .get()
                .map(|&(w, h)| u64::from(w).saturating_mul(u64::from(h)))
                .filter(|&px| px > 0)
        })
        .unwrap_or(0)
}

/// The largest of the title's category budgets [`scale_category_budgets`]
/// leaves at the title's size (capped at the new pool budget).
const SMALL_CATEGORY: u64 = 16 << 20;

/// Scales the title's `CATEGORIES` budgets when lowering the pool from `own_pool`
/// to `new_pool`, protecting non-texture categories (`1..CATEGORIES`: vehicles,
/// buildings, geometry, animations, map) at `>= 85%` of their title budgets while
/// guaranteeing Category `0` keeps at least `45%` of `total_target` and staying
/// within the uniform `total_target` envelope, 64 KiB aligned.
pub(crate) fn scale_category_budgets(
    own_pool: u64,
    new_pool: u64,
    own_cats: [u64; CATEGORIES],
) -> [u64; CATEGORIES] {
    if new_pool >= own_pool || own_pool == 0 {
        return own_cats;
    }
    let mut uniform = [0u64; CATEGORIES];
    for (dst, &src) in uniform.iter_mut().zip(&own_cats) {
        *dst = ((u128::from(src) * u128::from(new_pool) / u128::from(own_pool)) as u64) & !0xFFFF;
    }
    let total_target: u64 = uniform.iter().copied().sum();

    let mut desired = [0u64; CATEGORIES];
    for i in 1..CATEGORIES {
        let floor = ((u128::from(own_cats[i]) * 85 / 100) as u64) & !0xFFFF;
        desired[i] = uniform[i].max(floor).min(own_cats[i] & !0xFFFF);
    }
    let non_tex_sum: u64 = desired[1..].iter().copied().sum();
    let non_tex_cap = ((u128::from(total_target) * 55 / 100) as u64) & !0xFFFF;

    let mut out = [0u64; CATEGORIES];
    if non_tex_sum > non_tex_cap && non_tex_sum > 0 {
        for i in 1..CATEGORIES {
            out[i] = (((u128::from(desired[i]) * u128::from(non_tex_cap)) / u128::from(non_tex_sum))
                as u64)
                & !0xFFFF;
        }
    } else {
        out[1..].copy_from_slice(&desired[1..]);
    }
    // Small categories keep the title's budget, capped at the new pool:
    // lowered with the pool (1 to 16 MB at the title's), the map screen can
    // stay on its loading screen for good. Category 0 gives up the difference.
    for i in 1..CATEGORIES {
        if own_cats[i] <= SMALL_CATEGORY {
            out[i] = own_cats[i].min(new_pool);
        }
    }

    let final_non_tex_sum: u64 = out[1..].iter().copied().sum();
    out[0] = total_target
        .saturating_sub(final_non_tex_sum)
        .min(own_cats[0])
        & !0xFFFF;
    out
}

/// The budget the launch asked for (`larp run --stream-budget`) takes
/// the place of the title's, with category budgets scaled through
/// [`scale_category_budgets`]. Where the launch asked for none (or marked it
/// auto from startup dedicated VRAM), [`lower_budget`] computes the
/// authoritative pool from live DXGI `process_budget`, output pixels, and
/// `LARP_HW_RT != 0` via [`compute_auto_stream_budget_bytes`]. Explicit
/// `0`/`off`/`none`/`unlimited`/`uncapped`/`title` suppresses auto-lowering.
///
/// The title's budgets are constants its graphics init sets by the console
/// it sees (`xmem_set_stream_budgets`: the pool's and one for each
/// category), sized for a console's memory; it asks the system nothing.
/// The card's memory the layer takes for streamed textures and buffers
/// follows what the title streams, so a card with less memory than the
/// console needs the title to stream less, and the budgets are the title's
/// own means for that: its fit lowers the level caps of the lowest
/// priority owners of a category that is over its budget, and a hand-out
/// past the pool's is refused. Lowering the pool's alone would refuse
/// loads without telling the fit what to thin, hence the categories.
///
/// Called from [`open`]: the title's init calls the pager's init right
/// after it has set the budgets and has read the pool's for nothing but
/// that call's arguments, and no hand-out comes before it. A budget is a
/// multiple of 64 KiB, as the title counts its use (a small page is
/// refused where the use equals the budget). Only lower: one at or above
/// the title's leaves the title's, but for [`raise`].
fn resolve_auto_or_asked_target(
    asked: u64,
    auto_marked: bool,
    process_budget: u64,
    physical: u64,
    hw_rt_enabled: bool,
    pixels: u64,
) -> u64 {
    if asked != 0 && !auto_marked {
        return asked;
    }
    if process_budget > 0 {
        compute_auto_stream_budget_bytes(process_budget, hw_rt_enabled, pixels)
    } else if asked != 0 {
        asked
    } else if physical > 0 {
        let est_avail = physical.saturating_mul(85) / 100;
        compute_auto_stream_budget_bytes(est_avail, hw_rt_enabled, pixels)
    } else {
        0
    }
}

/// Resolves the effective pool budget and source from launch settings, host VRAM,
/// and the title's own pool budget. Only lowers below `title_own`.
#[allow(clippy::too_many_arguments)]
fn resolve_effective_budget(
    asked: u64,
    explicit_uncapped: bool,
    auto_marked: bool,
    process_budget: u64,
    physical: u64,
    hw_rt_enabled: bool,
    pixels: u64,
    title_own: u64,
) -> Option<(u64, BudgetSource)> {
    if title_own == 0 {
        return None;
    }
    let asked = asked & !0xFFFF;
    if asked == 0 && explicit_uncapped {
        return Some((title_own, BudgetSource::Title));
    }
    let target = resolve_auto_or_asked_target(
        asked,
        auto_marked,
        process_budget,
        physical,
        hw_rt_enabled,
        pixels,
    );
    if target == 0 || target >= title_own {
        return Some((title_own, BudgetSource::Title));
    }
    let source = if asked == 0 || auto_marked {
        BudgetSource::Auto
    } else {
        BudgetSource::Set
    };
    Some((target, source))
}

fn lower_budget() {
    let t = title();
    // SAFETY: the title's pool budget, eight bytes in its mapped image.
    let own = unsafe { (t.budget as *const u64).read_volatile() };
    let asked_raw = ASKED.load(Relaxed) & !0xFFFF;
    let explicit_uncapped = EXPLICIT_UNCAPPED.load(Relaxed) || explicit_uncapped_env();
    let auto_marked = BUDGET_AUTO_MARKED.load(Relaxed);
    let physical = crate::host::host().map_or(0, |h| h.adapter_memory());
    let process = crate::cardmem::figures().map_or(0, |f| {
        let others = crate::neighbours::others(f.used).unwrap_or(0);
        let left = beside_others(f.budget, physical, others);
        tracing::info!(
            others_mb = others >> 20,
            budget_mb = f.budget >> 20,
            reckoned_mb = left >> 20,
            "card memory: what the other programs hold at the start; the system takes it off the budget once the card fills"
        );
        left
    });
    crate::neighbours::say("at the start".to_owned());
    let hw_rt_enabled = env_hw_rt_enabled();
    let pixels = resolved_output_pixels();
    if asked_raw == 0 && explicit_uncapped {
        let would = resolve_auto_or_asked_target(0, false, process, physical, hw_rt_enabled, pixels);
        if would != 0 && would < own {
            tracing::info!(
                auto_mb = would >> 20,
                "streamed memory: keeping the title's own budget (--stream-budget title); auto would lower it on this card"
            );
        } else {
            tracing::info!("streamed memory: keeping the title's own budget (--stream-budget title)");
        }
        if let Some((effective, source)) = resolve_effective_budget(
            0,
            true,
            false,
            process,
            physical,
            hw_rt_enabled,
            pixels,
            own,
        ) {
            record_effective_budget(effective, source);
        }
        return;
    }
    let target = resolve_auto_or_asked_target(
        asked_raw,
        auto_marked,
        process,
        physical,
        hw_rt_enabled,
        pixels,
    );
    let is_auto = asked_raw == 0 || auto_marked;
    let room = resolve_auto_or_asked_target(0, false, process, physical, hw_rt_enabled, pixels);
    if raise::raise(own, if is_auto { 0 } else { asked_raw }, physical, room) {
        return;
    }
    let source_label = if is_auto { "auto for this card's memory" } else { "--stream-budget" };
    if own == 0 || target == 0 || target >= own {
        if target != 0 && (own == 0 || target >= own) {
            if is_auto {
                tracing::info!(
                    auto_mb = target >> 20,
                    title_mb = own >> 20,
                    process_budget_mb = process >> 20,
                    "streamed memory: auto pool ({} MB) meets or exceeds the title's own ({} MB), leaving title's budget uncapped",
                    target >> 20,
                    own >> 20,
                );
            } else {
                tracing::warn!(
                    asked_mb = target >> 20,
                    title_mb = own >> 20,
                    "streamed memory: the budget asked for ({}) is not below the title's, which stays",
                    source_label
                );
            }
        }
        if let Some((effective, source)) = resolve_effective_budget(
            asked_raw,
            explicit_uncapped,
            auto_marked,
            process,
            physical,
            hw_rt_enabled,
            pixels,
            own,
        ) {
            record_effective_budget(effective, source);
        }
        return;
    }
    let Some((effective, effective_source)) = resolve_effective_budget(
        asked_raw,
        explicit_uncapped,
        auto_marked,
        process,
        physical,
        hw_rt_enabled,
        pixels,
        own,
    ) else {
        return;
    };
    // SAFETY: the title's live pool usage, eight bytes in its mapped image.
    let live_used = unsafe { (t.used as *const u64).read_volatile() };
    let live_floor = live_used.saturating_add(192 * 1024 * 1024).min(own);
    let effective = effective.max(live_floor);
    if auto_marked && asked_raw != 0 && effective != asked_raw {
        tracing::info!(
            estimate_mb = asked_raw >> 20,
            live_dxgi_mb = effective >> 20,
            process_budget_mb = process >> 20,
            "streamed memory: auto stream budget refined from {} MB startup estimate to {} MB for live DXGI process budget ({} MB)",
            asked_raw >> 20,
            effective >> 20,
            process >> 20,
        );
    }
    let mut own_cats = [0u64; CATEGORIES];
    for (i, slot) in own_cats.iter_mut().enumerate() {
        let at = (t.categories + i * 8) as *const u64;
        // SAFETY: the title's ten budgets, eight bytes each, in its mapped
        // image; its init thread is in the pager's init and nothing reads
        // them before a hand-out.
        *slot = unsafe { at.read_volatile() };
    }
    let new_cats = scale_category_budgets(own, effective, own_cats);
    for (i, &val) in new_cats.iter().enumerate() {
        let at = (t.categories + i * 8) as *mut u64;
        // SAFETY: as above.
        unsafe { at.write_volatile(val) };
    }
    // SAFETY: the title's pool budget, as above.
    unsafe { (t.budget as *mut u64).write_volatile(effective) };
    OWN.store(own, Relaxed);
    LOWERED.store(effective, Relaxed);
    let reserve_ceiling = small_reserve_native_ceiling(effective_source, own, process);
    NATIVE_BUDGET.store(reserve_ceiling, Relaxed);
    if reserve_ceiling > effective {
        tracing::info!(
            reserve_mb = (budget_limit_for(SMALL_RESERVE_MAX_ALLOC, effective, reserve_ceiling) - effective) >> 20,
            "streamed memory: hand-outs of at most 256 KiB may use a reserve above the lowered pool budget"
        );
    }
    record_effective_budget(effective, effective_source);
    let mb = |cats: &[u64; CATEGORIES]| {
        cats.iter()
            .map(|&v| format!("{:.1}", v as f64 / 1048576.0))
            .collect::<Vec<_>>()
            .join(", ")
    };
    tracing::info!(
        "streamed memory: the title's pool budget lowered from {} MB to {} MB ({}), its category budgets from {} MB to {} MB",
        own >> 20,
        effective >> 20,
        source_label,
        mb(&own_cats),
        mb(&new_cats)
    );
}

/// The arena `[base, base + len)` was reserved (in place of
/// `xmem_pager_init`): hand-outs come from it from now on.
pub fn open(base: usize, len: usize) {
    let pages = (len / PAGE) as u32;
    RESERVED.store(len, Relaxed);
    ARENA[0].store(base, Relaxed);
    ARENA[1].store(pages as usize * PAGE, Relaxed);
    *state() = Some(State::new(base, pages));
    lower_budget();
    tracing::debug!(
        base = format_args!("{base:#x}"),
        len = format_args!("{:#x}", pages as usize * PAGE),
        "streamed memory: the layer's allocator serves the pager's hand-outs from this arena (both of the pager's \
         windows)"
    );
    // A structure buffer made before the range was known may meet it (counted).
    crate::rt::window_opened(base as u64, len as u64);
}

/// The arena of `len` bytes could not be reserved: the pager's windows
/// stay unset (said).
pub fn not_reserved(len: usize) {
    tracing::error!(
        len = format_args!("{len:#x}"),
        "streamed memory: the arena could not be reserved; the pager's windows stay unset"
    );
}

fn title() -> &'static Title {
    TITLE.get().expect("the allocator is installed before the title runs")
}

/// The title's lock, held while this lives.
struct Locked(&'static Title);

impl Locked {
    fn take() -> Locked {
        let t = title();
        // SAFETY: the title's lock function on its lock, as its pager calls it.
        let lock: extern "system" fn(usize) = unsafe { std::mem::transmute(t.lock_fn) };
        lock(t.lock);
        Locked(t)
    }
}

impl Drop for Locked {
    fn drop(&mut self) {
        // SAFETY: as above.
        let unlock: extern "system" fn(usize) = unsafe { std::mem::transmute(self.0.unlock_fn) };
        unlock(self.0.lock);
    }
}

impl Locked {
    fn used(&self) -> u64 {
        // SAFETY: the title's counter, eight bytes in its image; written
        // under the lock this holds.
        unsafe { (self.0.used as *const u64).read_volatile() }
    }
    fn set_used(&self, v: u64) {
        // SAFETY: as above.
        unsafe { (self.0.used as *mut u64).write_volatile(v) }
    }
    fn budget(&self) -> u64 {
        // SAFETY: as above.
        unsafe { (self.0.budget as *const u64).read_volatile() }
    }
    fn starve(&self) {
        // SAFETY: the title's flag, a byte in its image.
        unsafe { (self.0.starved as *mut u8).write_volatile(1) }
    }
    fn peak(&self) {
        let used = self.used();
        // SAFETY: the title's peak, eight bytes in its image.
        unsafe {
            let peak = self.0.peak as *mut u64;
            if peak.read_volatile() < used {
                peak.write_volatile(used);
            }
        }
    }
    fn set_budget(&self, v: u64) {
        // STRICT INVARIANT: never shrink the active streaming pool budget below
        // currently live bytes (`budget >= live_bytes`), which would crash the
        // title under low VRAM.
        let live_aligned = self.used().saturating_add(0xFFFF) & !0xFFFF;
        let safe = v.max(live_aligned);
        // SAFETY: the title's pool budget, eight bytes in its image; the
        // title reads it under the lock this holds (its own reservations
        // from the pool, `xmem_pool_reserve_q`, take the same lock).
        unsafe { (self.0.budget as *mut u64).write_volatile(safe) }
    }
    /// Whether the title holds its streaming pause ([`STREAMING_PAUSE`]).
    fn streaming_pause(&self) -> bool {
        // SAFETY: the title's pause reasons, a byte in its image, written
        // under the title's own lock of its pause requests: a read without
        // it sees the byte before or after a change, either of which is a
        // state the title was in.
        self.0.pause != 0 && unsafe { (self.0.pause as *const u8).read_volatile() } & STREAMING_PAUSE != 0
    }

    /// A hand-out of `asked` bytes does not fit under the budget: in the
    /// title's streaming pause the budget is raised to fit it ([`loan`]),
    /// true; false (the hand-out is refused) outside the pause, where no
    /// budget was lowered, or where it would not fit under the pause's
    /// ceiling ([`loan_ceiling`], set at its first loan and said).
    fn lend(&self, asked: u64) -> bool {
        self.lend_in(asked, crate::cardmem::room())
    }

    /// [`Self::lend`] with the card's `room` given.
    fn lend_in(&self, asked: u64, room: u64) -> bool {
        let lowered = LOWERED.load(Relaxed);
        if lowered == 0 {
            return false;
        }
        if !self.streaming_pause() {
            return crate::perf_flags::opt_pool_burst() && self.burst(asked, room, burst_now());
        }
        let budget = self.budget();
        let mut ceiling = CEILING.load(Relaxed);
        if ceiling == 0 {
            let own = OWN.load(Relaxed);
            ceiling = loan_ceiling(budget, own, room);
            CEILING.store(ceiling, Relaxed);
            let mb = |b: u64| b >> 20;
            tracing::info!(
                used_mb = mb(self.used()),
                own_mb = mb(own),
                card_room_mb = if room == u64::MAX { None } else { Some(mb(room)) },
                "streamed memory: the title holds the game for the streaming around a point and its pool is full at \
                 {} MB: hand-outs past the budget are lent in this pause, up to {} MB (so that it does not take \
                 the pool for deadlocked)",
                mb(budget),
                mb(ceiling)
            );
        }
        let Some(to) = loan(self.used(), asked, budget, ceiling) else {
            return false;
        };
        self.set_budget(to);
        LOANS.fetch_add(1, Relaxed);
        true
    }

    /// The pool is full while the game runs. Entering the world asks for
    /// more at once than the lowered budget holds, and the title then stood
    /// for up to two seconds on refused loads, its character already on
    /// screen. The budget is raised by up to [`BURST`] for a short time
    /// instead, where the card has the room; the categories' budgets stay,
    /// so the title's fit still brings the use back down. False (refused as
    /// before) where that is not enough or the system gives no figures.
    fn burst(&self, asked: u64, room: u64, now: u64) -> bool {
        let (lowered, budget) = (LOWERED.load(Relaxed), self.budget());
        let to = burst_budget(lowered, OWN.load(Relaxed), budget, room);
        if to <= budget || self.used().checked_add(asked).is_none_or(|need| need > to) {
            return false;
        }
        self.set_budget(to);
        if BURST_UNTIL.swap(now + BURST_HOLD_MS, Relaxed) == 0 {
            tracing::info!(
                used_mb = self.used() >> 20,
                room_mb = room >> 20,
                "streamed memory: the pool is full at {} MB; its budget is {} MB for a while",
                budget >> 20,
                to >> 20
            );
        }
        true
    }

    /// Outside the title's streaming pause, a budget raised in one steps
    /// back down with the use ([`repaid`]), to the lowered one (said once
    /// a pause ends and once the budget is back).
    fn repay(&self) {
        let until = BURST_UNTIL.load(Relaxed);
        if until != 0 {
            if burst_now() < until {
                return;
            }
            BURST_UNTIL.store(0, Relaxed);
        }
        let lowered = LOWERED.load(Relaxed);
        if lowered == 0 || (CEILING.load(Relaxed) == 0 && self.budget() <= lowered) || self.streaming_pause() {
            return;
        }
        let budget = self.budget();
        if CEILING.swap(0, Relaxed) != 0 {
            tracing::info!(
                loans = LOANS.load(Relaxed),
                "streamed memory: the title's streaming pause is over with the budget at {} MB (in use {} MB); it \
                 steps back to {} MB as the use falls",
                budget >> 20,
                self.used() >> 20,
                lowered >> 20
            );
        }
        let to = repaid(budget, lowered, self.used());
        if to != budget {
            self.set_budget(to);
            if to == lowered {
                tracing::info!("streamed memory: the budget lent is back at {} MB", lowered >> 20);
            }
        }
    }
}

/// The budget a hand-out of `asked` bytes raises the pool's to while the
/// title holds its streaming pause, with `used` in use: enough for it and
/// [`LOAN_STEP`] more, at most `ceiling`, never under `budget`; `None`
/// where it would not fit under `ceiling` (it is refused). Multiples of 64
/// KiB, as the title counts its use.
fn loan(used: u64, asked: u64, budget: u64, ceiling: u64) -> Option<u64> {
    let need = used.checked_add(asked)?;
    (need <= ceiling).then(|| (need.saturating_add(LOAN_STEP).min(ceiling).max(budget)) & !0xFFFF)
}

/// The budget a burst raises the pool's to: [`BURST`] over the `lowered`
/// one, at most the title's `own`, no further past `budget` than the card's
/// `room`, never under `budget`; `budget` where the system gives no figures.
fn burst_budget(lowered: u64, own: u64, budget: u64, room: u64) -> u64 {
    if room == u64::MAX {
        return budget;
    }
    own.min(lowered.saturating_add(BURST)).min(budget.saturating_add(room)).max(budget) & !0xFFFF
}

/// In the title's watch over a starved pool: the last step it took (-1 for
/// none, 5 the last), and how often it then found nothing left to let go.
const WATCH_STEP: usize = 0xDFC;
const WATCH_SPENT: usize = 0xDF0;
/// The room given above the pool's use to a title that runs out ([`relieve`]).
const RELIEF: u64 = 192 << 20;

/// Whether the title is running out of ways to make room: past its first
/// step, or with none left.
fn runs_out(step: i32, spent: u32) -> bool {
    step >= 1 || spent > 0
}

/// The budget of a pool with `used` in use whose title runs out: [`RELIEF`]
/// above the use, at most the title's `own`, never under `budget`.
fn relief(used: u64, budget: u64, own: u64) -> u64 {
    budget.max(used.saturating_add(RELIEF).min(own) & !0xFFFF)
}

/// Refusal-storm detection threshold and grant sizing: when a lowered pool
/// hits `>= STORM_REFUSALS` budget refusals within `STORM_WINDOW_TICKS` ticks,
/// temporarily grant `+STORM_STEP` up to `+STORM_MAX` above `LOWERED` (capped
/// at `OWN`, always preserving `budget >= live_bytes`).
const STORM_REFUSALS: u64 = 4096;
const STORM_WINDOW_TICKS: u64 = 120;
const STORM_STEP: u64 = 64 << 20;
const STORM_MAX: u64 = 512 << 20;

static STORM_STATE: Mutex<(u64, u64)> = Mutex::new((0, 0));

fn storm_grant(used: u64, budget: u64, lowered: u64, own: u64) -> u64 {
    let ceiling = lowered.saturating_add(STORM_MAX).min(own);
    let live_aligned = used.saturating_add(0xFFFF) & !0xFFFF;
    let bumped = budget.saturating_add(STORM_STEP).min(ceiling);
    bumped.max(budget).max(live_aligned) & !0xFFFF
}

/// Before each of the title's in-game ticks: room for a starved pool.
///
/// While a hand-out is refused and there is nothing the title may let go, its
/// watch takes a step a look, six in all; three looks later it empties what it
/// can and, still refused, stops the game (an `int3`). With the budget lowered
/// here ([`lower_budget`]) a title may come to that which has memory of its own
/// left, so it is given some back once it is past its first step, held as a
/// burst is ([`Locked::burst`]). Also grants incremental `+64 MiB` relief
/// (up to `+512 MiB`) during refusal storms (`>= 4096` refusals / 120 ticks),
/// while strictly maintaining `budget >= live_bytes`.
pub fn relieve() {
    let Some(t) = TITLE.get() else { return };
    let lowered = LOWERED.load(Relaxed);
    if lowered == 0 {
        return;
    }
    let storm_hit = {
        let mut s = STORM_STATE.lock().unwrap_or_else(|e| e.into_inner());
        s.0 = s.0.wrapping_add(1);
        let total = REFUSED_TOTAL.load(Relaxed);
        if total.saturating_sub(s.1) >= STORM_REFUSALS {
            s.0 = 0;
            s.1 = total;
            true
        } else if s.0 >= STORM_WINDOW_TICKS {
            s.0 = 0;
            s.1 = total;
            false
        } else {
            false
        }
    };
    let mut watch_starved = false;
    let (mut step, mut spent) = (-1i32, 0u32);
    if t.watch != 0 {
        // SAFETY: the title's global, eight aligned bytes in its image: null, or
        // its watch, which lives as long as the title; both counts are four
        // aligned bytes of it, written on the thread that calls this.
        unsafe {
            let watch = (t.watch as *const usize).read_volatile();
            if watch != 0 {
                step = ((watch + WATCH_STEP) as *const i32).read_volatile();
                spent = ((watch + WATCH_SPENT) as *const u32).read_volatile();
                watch_starved = runs_out(step, spent);
            }
        }
    }
    if !watch_starved && !storm_hit {
        return;
    }
    let (used, budget, to) = {
        let t = Locked::take();
        let (used, budget) = (t.used(), t.budget());
        let own = OWN.load(Relaxed);
        let to = if watch_starved {
            relief(used, budget, own)
        } else {
            storm_grant(used, budget, lowered, own)
        };
        if to > budget {
            t.set_budget(to);
        }
        BURST_UNTIL.store(burst_now() + BURST_HOLD_MS, Relaxed);
        (used, budget, to)
    };
    if to > budget {
        static TIMES: AtomicU64 = AtomicU64::new(0);
        let times = TIMES.fetch_add(1, Relaxed) + 1;
        if times <= 16 || times.is_power_of_two() {
            tracing::info!(
                step,
                spent,
                storm_hit,
                times,
                used_mb = used >> 20,
                "streamed memory: pool relief raised budget from {} MB to {} MB",
                budget >> 20,
                to >> 20
            );
        }
    }
}

/// Reclaims resting arena blocks and shared small-page slots whose DirectStorage
/// reads have finished. Safe to call after storage requests complete or during
/// periodic RAM pressure ticks.
pub fn settle_idle() {
    if ARENA[1].load(Relaxed) == 0 {
        return;
    }
    let Ok(mut g) = STATE.try_lock() else {
        return;
    };
    let Some(s) = g.as_mut() else {
        return;
    };
    s.settle();
    s.settle_small_slots();
}

/// Milliseconds on the bursts' clock, from 1.
fn burst_now() -> u64 {
    static START: OnceLock<std::time::Instant> = OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64 + 1
}

/// The most the budget is lent up to in one streaming pause: the title's
/// `own` budget, but no further past `budget` than the card's `room` under
/// its target (`crate::cardmem::room`; `u64::MAX` where the system reports
/// no figures), and never under `budget`.
fn loan_ceiling(budget: u64, own: u64, room: u64) -> u64 {
    own.min(budget.saturating_add(room)).max(budget) & !0xFFFF
}

/// The budget once the streaming pause is over, with `used` in use: down
/// to the use (in 64 KiB) or to the `lowered` one, whichever is more, and
/// never up.
fn repaid(budget: u64, lowered: u64, used: u64) -> u64 {
    budget.min(lowered.max(used.saturating_add(0xFFFF) & !0xFFFF))
}

/// What a block was handed out for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    /// A resource map's virtual chunk: the CPU's.
    Cpu,
    /// A physical chunk: the GPU's.
    Gpu,
}

#[derive(Clone, Copy, Debug)]
struct Block {
    order: u8,
    kind: Kind,
    /// Its first pages that are committed: its chunk's.
    committed: u32,
}

/// A small page: whether it holds GPU chunks, and which of its 16 slots are
/// handed out.
#[derive(Clone, Copy, Debug)]
struct Small {
    gpu: bool,
    used: u16,
    /// Storage can still write these released slots on a shared page.
    /// Only `used` is live.
    resting: u16,
}

impl Small {
    #[inline]
    fn occupied(self) -> u16 {
        self.used | self.resting
    }
}

/// The longest run of free slots in a small page's bitmap: its start and
/// length.
fn longest_free(used: u16) -> (u32, u32) {
    let (mut best, mut at, mut run) = ((0, 0), 0, 0);
    for slot in 0..16 {
        if used >> slot & 1 == 0 {
            if run == 0 {
                at = slot;
            }
            run += 1;
            if run > best.1 {
                best = (at, run);
            }
        } else {
            run = 0;
        }
    }
    best
}

/// The first run of `n` free slots in a small page's bitmap.
fn first_fit(used: u16, n: u32) -> Option<u32> {
    let mask = ((1u32 << n) - 1) as u16;
    (0..=16 - n).find(|&slot| used & (mask << slot) == 0)
}

/// The buddy allocator over the arena's pages: free blocks by order, each
/// at a page aligned to its size.
struct Buddy {
    free: Vec<BTreeSet<u32>>,
}

impl Buddy {
    fn new(pages: u32) -> Buddy {
        let mut free = vec![BTreeSet::new(); MAX_ORDER + 1];
        let mut at = 0u32;
        while at < pages {
            let order = (0..=MAX_ORDER as u32)
                .rev()
                .find(|&k| at % (1 << k) == 0 && at as u64 + (1u64 << k) <= pages as u64)
                .unwrap_or(0);
            free[order as usize].insert(at);
            at += 1 << order;
        }
        Buddy { free }
    }

    /// A block of 2^`order` pages: the lowest free one that fits.
    fn take(&mut self, order: usize) -> Option<u32> {
        let (mut k, at) =
            (order..=MAX_ORDER).filter_map(|k| Some((k, *self.free[k].first()?))).min_by_key(|&(_, at)| at)?;
        self.free[k].remove(&at);
        while k > order {
            k -= 1;
            self.free[k].insert(at + (1 << k));
        }
        Some(at)
    }

    fn give(&mut self, mut at: u32, mut order: usize) {
        while order < MAX_ORDER {
            let buddy = at ^ (1 << order);
            if !self.free[order].remove(&buddy) {
                break;
            }
            at = at.min(buddy);
            order += 1;
        }
        self.free[order].insert(at);
    }
}

/// The order of the block for `bytes`: the power of two of pages that holds
/// them.
fn order_for(bytes: u64) -> usize {
    let pages = bytes.div_ceil(PAGE as u64).max(1);
    pages.next_power_of_two().trailing_zeros() as usize
}

fn round64k(bytes: u64) -> u64 {
    bytes.wrapping_add(0xFFFF) & !0xFFFF
}

struct State {
    base: usize,
    pages: u32,
    buddy: Buddy,
    /// Live blocks by first page.
    blocks: BTreeMap<u32, Block>,
    /// Small pages by page, and per class (CPU 0, GPU 1) and longest free
    /// run (1 to 16) the pages that have it.
    small: BTreeMap<u32, Small>,
    runs: [[BTreeSet<u32>; 17]; 2],
    /// Blocks given back while a storage read still wrote them (first
    /// page, order and committed pages): free again once it does not
    /// ([`State::settle`]).
    resting: Vec<(u32, usize, u32)>,
    /// Shared small pages with at least one resting slot.
    resting_small: Vec<u32>,
    /// What is handed out, by the allocator's own count: blocks of chunks
    /// (their chunks' bytes rounded to 64 KiB), small pages (64 KiB each).
    counted: u64,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn state() -> std::sync::MutexGuard<'static, Option<State>> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

impl State {
    fn new(base: usize, pages: u32) -> State {
        State {
            base,
            pages,
            buddy: Buddy::new(pages),
            blocks: BTreeMap::new(),
            small: BTreeMap::new(),
            runs: std::array::from_fn(|_| std::array::from_fn(|_| BTreeSet::new())),
            resting: Vec::new(),
            resting_small: Vec::new(),
            counted: 0,
        }
    }

    fn address(&self, page: u32) -> usize {
        self.base + page as usize * PAGE
    }

    /// The arena page of `address`, if it lies in the arena.
    fn page_of(&self, address: usize) -> Option<u32> {
        let off = address.checked_sub(self.base)?;
        let page = (off / PAGE) as u32;
        (page < self.pages).then_some(page)
    }

    /// Whether a storage read still writes the block of 2^`order` pages at
    /// `page`. Asks the scheduler's destination index with the allocator's
    /// lock held: counted, with its time.
    fn written(&self, page: u32, order: usize) -> bool {
        let Some(f) = IN_FLIGHT.get() else { return false };
        let started = std::time::Instant::now();
        let written = f(self.address(page), PAGE << order);
        add(IN_FLIGHT_ASKS, 1);
        add(IN_FLIGHT_NS, started.elapsed().as_nanos() as u64);
        written
    }

    /// A block nothing holds any more, its first `committed` pages
    /// committed, goes back to the free ones and its pages to the system,
    /// unless a storage read still writes it: then it rests as it is.
    fn give(&mut self, page: u32, order: usize, committed: u32) {
        if self.written(page, order) {
            self.resting.push((page, order, committed));
            add(RESTED, 1);
        } else {
            self.decommit(page, committed);
            self.buddy.give(page, order);
        }
    }

    /// Releases any resting slots on shared small pages whose storage reads
    /// have finished.
    fn settle_small_slots(&mut self) {
        if self.resting_small.is_empty() {
            return;
        }
        let check = IN_FLIGHT.get().copied();
        let pages = std::mem::take(&mut self.resting_small);
        for page in pages {
            let Some(mut s) = self.small.get(&page).copied() else {
                continue;
            };
            if s.resting == 0 {
                continue;
            }
            let base = self.address(page);
            let mut still = 0u16;
            if let Some(in_flight) = check {
                let mut bits = s.resting;
                while bits != 0 {
                    let i = bits.trailing_zeros();
                    bits &= bits - 1;
                    if in_flight(base + i as usize * SLOT, SLOT) {
                        still |= 1u16 << i;
                    }
                }
            }
            if still != s.resting {
                s.resting = still;
                self.set_small(page, s);
            }
            if still != 0 {
                self.resting_small.push(page);
            }
        }
    }

    /// The resting blocks whose reads are done go back to the free ones.
    fn settle(&mut self) {
        if self.resting.is_empty() {
            return;
        }
        let resting = std::mem::take(&mut self.resting);
        for (page, order, committed) in resting {
            if self.written(page, order) {
                self.resting.push((page, order, committed));
            } else {
                self.decommit(page, committed);
                self.buddy.give(page, order);
            }
        }
    }

    /// Commits `pages` pages from `page`, which a hand-out takes from the
    /// free ones (none of them committed); false if the host refused.
    fn commit(&self, page: u32, pages: u32) -> bool {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, PAGE_READWRITE, VirtualAlloc};
        let _zone = larp_tracy::zone_fine!("streamed: arena pages committed");
        let started = std::time::Instant::now();
        let (at, len) = (self.address(page), pages as usize * PAGE);
        // SAFETY: inside the arena's reservation, which is ours.
        let done = unsafe { VirtualAlloc(at as *const _, len, MEM_COMMIT, PAGE_READWRITE) };
        add(SYSTEM_NS, started.elapsed().as_nanos() as u64);
        if done.is_null() {
            let os_err = std::io::Error::last_os_error();
            tracing::error!(
                at = format_args!("{at:#x}"),
                len = format_args!("{len:#x}"),
                error = os_err.to_string(),
                "streamed memory: the host refused to commit pages of the arena; the hand-out is refused"
            );
            crate::doctor::note_commit_failure(os_err.raw_os_error());
            return false;
        }
        add(COMMITS, 1);
        COMMITTED.fetch_add(len as u64, Relaxed);
        true
    }

    /// The `pages` committed pages from `page`, of a block that goes back
    /// to the free ones, go back to the system. Refused (said): they stay
    /// committed and counted, a later hand-out's commit finds them so, and
    /// the count of committed bytes runs high by them from then on.
    fn decommit(&self, page: u32, pages: u32) {
        use windows_sys::Win32::System::Memory::{MEM_DECOMMIT, VirtualFree};
        let _zone = larp_tracy::zone_fine!("streamed: arena pages decommitted");
        let started = std::time::Instant::now();
        let (at, len) = (self.address(page), pages as usize * PAGE);
        // SAFETY: pages of the arena's reservation that nothing is handed
        // out in and no storage read writes (`give`, `settle`).
        let done = unsafe { VirtualFree(at as *mut _, len, MEM_DECOMMIT) } != 0;
        add(SYSTEM_NS, started.elapsed().as_nanos() as u64);
        if !done {
            tracing::error!(
                at = format_args!("{at:#x}"),
                len = format_args!("{len:#x}"),
                error = std::io::Error::last_os_error().to_string(),
                "streamed memory: the host refused to decommit pages of the arena; they stay committed"
            );
            return;
        }
        add(DECOMMITS, 1);
        COMMITTED.fetch_sub(len as u64, Relaxed);
    }

    /// A block that holds `bytes`, handed out as `kind`: it counts `bytes`
    /// (a multiple of 64 KiB).
    fn block(&mut self, bytes: u64, kind: Kind) -> Option<usize> {
        let order = order_for(bytes);
        self.settle();
        let Some(page) = self.buddy.take(order) else {
            add(REFUSED_ROOM, 1);
            return None;
        };
        let committed = (round64k(bytes) / PAGE as u64) as u32;
        if !self.commit(page, committed) {
            self.buddy.give(page, order);
            add(REFUSED_ROOM, 1);
            return None;
        }
        self.blocks.insert(page, Block { order: order as u8, kind, committed });
        self.counted += round64k(bytes);
        Some(self.address(page))
    }

    /// Gives back the block at `address` that was handed out as `kind` for
    /// `bytes`: its bytes counted, or None (said) if no such block is live.
    fn unblock(&mut self, address: usize, bytes: u64, kind: Kind, what: &str) -> Option<Block> {
        let page = self.page_of(address).filter(|&p| self.address(p) == address);
        let Some((page, b)) = page.and_then(|p| Some((p, *self.blocks.get(&p)?))) else {
            breach(format_args!("{what}: {address:#x}+{bytes:#x} is no block handed out; nothing is given back"));
            return None;
        };
        if b.kind != kind || (PAGE << b.order) < round64k(bytes) as usize {
            breach(format_args!(
                "{what}: {address:#x}+{bytes:#x} does not match the block handed out there ({:?}, {:#x} bytes); \
                 nothing is given back",
                b.kind,
                PAGE << b.order
            ));
            return None;
        }
        self.blocks.remove(&page);
        self.give(page, b.order as usize, b.committed);
        self.counted = self.counted.saturating_sub(round64k(bytes));
        // The buffers whose memory lies in it have their pieces released, and the
        // ray-tracing structures named in it end.
        crate::pieces::released(address, PAGE << b.order);
        crate::rt::released(address, PAGE << b.order);
        Some(b)
    }

    fn index(&mut self, page: u32, s: Small, on: bool) {
        let occ = s.occupied();
        let run = if occ == u16::MAX { 0 } else { longest_free(occ).1 } as usize;
        if run == 0 {
            return;
        }
        let set = &mut self.runs[usize::from(s.gpu)][run];
        if on {
            set.insert(page);
        } else {
            set.remove(&page);
        }
    }

    fn set_small(&mut self, page: u32, s: Small) {
        if let Some(old) = self.small.insert(page, s) {
            self.index(page, old, false);
        }
        self.index(page, s, true);
    }

    /// `n` slots (1 to 16) in a small page of the class, from an existing
    /// page if one has them; a new page adds 64 KiB to the title's count,
    /// unless it stands at the budget.
    fn slots(&mut self, t: &Locked, n: u32, gpu: bool) -> Option<usize> {
        if n <= 15 {
            for attempt in 0..2 {
                let found = (n as usize..=16)
                    .filter_map(|run| self.runs[usize::from(gpu)][run].first().copied())
                    .min();
                if let Some(page) = found {
                    let mut s = self.small[&page];
                    let slot = first_fit(s.occupied(), n).expect("a page indexed by its longest free run has it");
                    s.used |= (((1u32 << n) - 1) as u16) << slot;
                    self.set_small(page, s);
                    return Some(self.address(page) + slot as usize * SLOT);
                }
                if attempt == 0 && !self.resting_small.is_empty() {
                    self.settle_small_slots();
                } else {
                    break;
                }
            }
        }
        // At or past it: a budget stepping back from a loan stands at the
        // use, never under it ([`repaid`]), but no small page may take the
        // use past it.
        // A small page may use the small-allocation reserve ([`budget_limit_for`]).
        let limit = budget_limit_for(PAGE as u64, t.budget(), NATIVE_BUDGET.load(Relaxed));
        if t.used() >= limit && !t.lend(PAGE as u64) {
            add(REFUSED_BUDGET, 1);
            return None;
        }
        self.settle();
        let Some(page) = self.buddy.take(0) else {
            add(REFUSED_ROOM, 1);
            return None;
        };
        if !self.commit(page, 1) {
            self.buddy.give(page, 0);
            add(REFUSED_ROOM, 1);
            return None;
        }
        t.set_used(t.used() + PAGE as u64);
        self.counted += PAGE as u64;
        self.set_small(page, Small { gpu, used: ((1u32 << n) - 1) as u16, resting: 0 });
        add(SMALL_PAGES, 1);
        Some(self.address(page))
    }

    /// Gives back `n` slots from `address` (the title's
    /// `xmem_pager_free_small`): a page handed out as a one-page block
    /// becomes a small page first, all of its slots handed out; a small page
    /// emptied goes back, and takes 64 KiB from the title's count. Returns
    /// the largest contiguous free slot run left on the touched small-page class.
    fn unslot(&mut self, t: &Locked, address: usize, n: u32, what: &str) -> FreedSlots {
        let Some(page) = self.page_of(address) else {
            breach(format_args!("{what}: {address:#x} is outside the arena; nothing is given back"));
            return FreedSlots::default();
        };
        let slot = ((address - self.address(page)) / SLOT) as u32;
        if n == 0 || slot + n > 16 || address % SLOT != 0 {
            breach(format_args!(
                "{what}: {n} slots from {address:#x} do not lie in one small page; nothing is given back"
            ));
            return FreedSlots::default();
        }
        if !self.small.contains_key(&page) {
            match self.blocks.get(&page) {
                Some(b) if b.order == 0 => {
                    let gpu = b.kind == Kind::Gpu;
                    self.blocks.remove(&page);
                    // Its 64 KiB stay counted, as the small page's.
                    self.set_small(page, Small { gpu, used: u16::MAX, resting: 0 });
                    add(MADE_SMALL, 1);
                }
                _ => {
                    breach(format_args!(
                        "{what}: {n} slots from {address:#x}, a page that is no small page; nothing is given back"
                    ));
                    return FreedSlots::default();
                }
            }
        }
        let mut s = self.small[&page];
        let mask = (((1u32 << n) - 1) as u16) << slot;
        if s.used & mask != mask {
            breach(format_args!(
                "{what}: {n} slots from {address:#x}, of which some were not handed out (page {:#06x}); nothing is \
                 given back",
                s.used
            ));
            return FreedSlots::default();
        }
        s.used &= !mask;
        // The buffers whose memory lies in the slots have their pieces
        // released, and the ray-tracing structures named in them end.
        crate::pieces::released(address, (n as usize) << 12);
        crate::rt::released(address, (n as usize) << 12);
        if s.used != 0 {
            if let Some(in_flight) = IN_FLIGHT.get().copied()
                && in_flight(address, (n as usize) * SLOT)
            {
                let was_resting = s.resting != 0;
                s.resting |= mask;
                if !was_resting {
                    self.resting_small.push(page);
                }
            }
            self.set_small(page, s);
            return FreedSlots::single(s.gpu, longest_free(s.occupied()).1);
        }
        self.index(page, self.small[&page], false);
        self.small.remove(&page);
        self.give(page, 0, 1);
        t.set_used(t.used().wrapping_sub(PAGE as u64));
        self.counted = self.counted.saturating_sub(PAGE as u64);
        add(SMALL_EMPTIED, 1);
        // The title's pager unmaps it for both processors.
        let at = self.address(page);
        crate::texevents::unmapped(at, PAGE);
        FreedSlots::single(s.gpu, MAX_REUSABLE_SLOTS as u32)
    }
}

/// Why a [`FreeSignal`] wait ended, from the condvar result.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum WaitEnd {
    Freed,
    Timeout,
}

/// Maximum contiguous slot run that can fit inside an already-charged small page.
const MAX_REUSABLE_SLOTS: usize = 15;
const REFUSAL_KINDS: usize = 1 + 2 * MAX_REUSABLE_SLOTS;

/// Largest contiguous free slot run left in a small page touched by [`free_map`].
#[derive(Clone, Copy, Default)]
struct FreedSlots {
    cpu_run: u32,
    gpu_run: u32,
}

impl FreedSlots {
    fn single(gpu: bool, run: u32) -> Self {
        if gpu { Self { cpu_run: 0, gpu_run: run } } else { Self { cpu_run: run, gpu_run: 0 } }
    }

    fn merge(&mut self, other: Self) {
        self.cpu_run = self.cpu_run.max(other.cpu_run);
        self.gpu_run = self.gpu_run.max(other.gpu_run);
    }
}

/// Generation and condvar family woken by [`free_map`] after releasing the
/// title's pager lock.
struct FreeSignal<const N: usize> {
    generations: [AtomicU64; N],
    waiters: [AtomicUsize; N],
    wait: (Mutex<u64>, Condvar),
}

impl<const N: usize> FreeSignal<N> {
    const fn new() -> Self {
        Self {
            generations: [const { AtomicU64::new(0) }; N],
            waiters: [const { AtomicUsize::new(0) }; N],
            wait: (Mutex::new(0), Condvar::new()),
        }
    }

    fn epoch(&self, idx: usize) -> u64 {
        self.generations[idx].load(Acquire)
    }

    fn notify_up_to(&self, count: usize) {
        let limit = count.min(N);
        if limit == 0 {
            return;
        }
        let mut last = 0u64;
        for g in &self.generations[..limit] {
            last = g.fetch_add(1, Ordering::SeqCst).wrapping_add(1);
        }
        if self.waiters[..limit].iter().any(|w| w.load(Ordering::SeqCst) != 0) {
            let mut guard = self.wait.0.lock().unwrap_or_else(|e| e.into_inner());
            *guard = last;
            self.wait.1.notify_all();
        }
    }

    fn wait_timeout_with_hook(
        &self,
        idx: usize,
        epoch: u64,
        backoff: Duration,
        on_enter_wait: impl FnOnce(),
    ) -> WaitEnd {
        let guard = self.wait.0.lock().unwrap_or_else(|e| e.into_inner());
        let waiter = WaiterGuard::enter(&self.waiters[idx]);
        if self.generations[idx].load(Ordering::SeqCst) == epoch {
            on_enter_wait();
            let (guard, timed_out) = self
                .wait
                .1
                .wait_timeout_while(guard, backoff, |_| self.generations[idx].load(Acquire) == epoch)
                .unwrap_or_else(|e| e.into_inner());
            drop(waiter);
            drop(guard);
            if timed_out.timed_out() { WaitEnd::Timeout } else { WaitEnd::Freed }
        } else {
            drop(waiter);
            drop(guard);
            WaitEnd::Freed
        }
    }
}

static BUDGET_FREE: FreeSignal<1> = FreeSignal::new();
static CPU_SLOT_FREE: FreeSignal<MAX_REUSABLE_SLOTS> = FreeSignal::new();
static GPU_SLOT_FREE: FreeSignal<MAX_REUSABLE_SLOTS> = FreeSignal::new();

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum RefusalKind {
    Budget,
    CpuSlots(u32),
    GpuSlots(u32),
}

impl RefusalKind {
    fn for_failed_chunk(size: u64, gpu: bool) -> Self {
        if size >= BIG {
            return Self::Budget;
        }
        let slots = slots_for(size);
        if slots > MAX_REUSABLE_SLOTS as u32 {
            return Self::Budget;
        }
        if gpu { Self::GpuSlots(slots) } else { Self::CpuSlots(slots) }
    }

    fn slot_index(n: u32) -> usize {
        (n as usize).saturating_sub(1).min(MAX_REUSABLE_SLOTS - 1)
    }

    fn spin_index(self) -> usize {
        match self {
            Self::Budget => 0,
            Self::CpuSlots(n) => 1 + Self::slot_index(n),
            Self::GpuSlots(n) => 1 + MAX_REUSABLE_SLOTS + Self::slot_index(n),
        }
    }

    fn epoch(self) -> u64 {
        match self {
            Self::Budget => BUDGET_FREE.epoch(0),
            Self::CpuSlots(n) => CPU_SLOT_FREE.epoch(Self::slot_index(n)),
            Self::GpuSlots(n) => GPU_SLOT_FREE.epoch(Self::slot_index(n)),
        }
    }

    fn wait_timeout_with_hook(self, epoch: u64, backoff: Duration, on_enter_wait: impl FnOnce()) -> WaitEnd {
        match self {
            Self::Budget => BUDGET_FREE.wait_timeout_with_hook(0, epoch, backoff, on_enter_wait),
            Self::CpuSlots(n) => CPU_SLOT_FREE.wait_timeout_with_hook(Self::slot_index(n), epoch, backoff, on_enter_wait),
            Self::GpuSlots(n) => GPU_SLOT_FREE.wait_timeout_with_hook(Self::slot_index(n), epoch, backoff, on_enter_wait),
        }
    }
}

const REFUSAL_SPIN_THRESHOLD: u32 = 4;
const REFUSAL_BACKOFF: Duration = Duration::from_millis(2);

fn notify_freed(freed_budget: bool, freed_slots: FreedSlots) {
    if freed_budget {
        BUDGET_FREE.notify_up_to(1);
        CPU_SLOT_FREE.notify_up_to(MAX_REUSABLE_SLOTS);
        GPU_SLOT_FREE.notify_up_to(MAX_REUSABLE_SLOTS);
    } else {
        CPU_SLOT_FREE.notify_up_to(freed_slots.cpu_run as usize);
        GPU_SLOT_FREE.notify_up_to(freed_slots.gpu_run as usize);
    }
}

#[derive(Clone, Copy, Default)]
struct RefusalSpin {
    epoch: u64,
    streak: u32,
}

thread_local! {
    static REFUSAL_SPIN: std::cell::RefCell<[RefusalSpin; REFUSAL_KINDS]> = const {
        std::cell::RefCell::new([RefusalSpin { epoch: 0, streak: 0 }; REFUSAL_KINDS])
    };
    static REFUSAL_SPIN_ACTIVE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn reset_refusal_spin() {
    if REFUSAL_SPIN_ACTIVE.replace(false) {
        REFUSAL_SPIN.with(|cell| {
            for spin in cell.borrow_mut().iter_mut() {
                spin.streak = 0;
            }
        });
    }
}

fn rebase_refusal_spin(kind: RefusalKind, gen_before: u64) {
    let epoch = kind.epoch();
    REFUSAL_SPIN.with(|cell| {
        let mut spins = cell.borrow_mut();
        let spin = &mut spins[kind.spin_index()];
        if spin.epoch == gen_before {
            spin.epoch = epoch;
        }
    });
}

struct WaiterGuard<'a>(&'a AtomicUsize);

impl<'a> WaiterGuard<'a> {
    fn enter(waiters: &'a AtomicUsize) -> Self {
        waiters.fetch_add(1, Ordering::SeqCst);
        Self(waiters)
    }
}

impl Drop for WaiterGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Release);
    }
}

/// Throttles tight title streaming spin-loops that hammer [`alloc_map`] after
/// the pool budget or arena room is exhausted. Must be called AFTER dropping
/// [`Locked`] and [`state()`].
fn backoff_refusal_with_hook(kind: RefusalKind, backoff: Duration, on_enter_wait: impl FnOnce()) -> WaitEnd {
    if backoff.is_zero() {
        return WaitEnd::Timeout;
    }
    let epoch = kind.epoch();
    let idx = kind.spin_index();
    let should_wait = REFUSAL_SPIN.with(|cell| {
        let mut spins = cell.borrow_mut();
        let spin = &mut spins[idx];
        if spin.streak == 0 || spin.epoch != epoch {
            spin.epoch = epoch;
            spin.streak = 1;
            false
        } else {
            spin.streak = spin.streak.saturating_add(1);
            spin.streak > REFUSAL_SPIN_THRESHOLD
        }
    });
    REFUSAL_SPIN_ACTIVE.set(true);
    if !should_wait {
        return WaitEnd::Timeout;
    }
    kind.wait_timeout_with_hook(epoch, backoff, on_enter_wait)
}

fn backoff_refusal_with(kind: RefusalKind, backoff: Duration) -> WaitEnd {
    backoff_refusal_with_hook(kind, backoff, || {})
}

fn backoff_refusal(kind: RefusalKind) {
    backoff_refusal_with(kind, REFUSAL_BACKOFF);
}

/// A chunk of a resource map, 24 bytes from +16: `{source, destination,
/// size}`; the virtual chunks first.
///
/// # Safety
/// `map` is a live resource map with at least `i + 1` chunks.
unsafe fn chunk(map: *mut u8, i: usize) -> *mut u64 {
    // SAFETY: by the contract.
    unsafe { map.add(16 + 24 * i).cast::<u64>() }
}

/// In place of `xmem_pager_alloc_resource_map(cmds, map)`: every chunk of
/// the map gets its memory (the destination of each written in the map,
/// the map's base the first chunk's), or none does. True if they did.
///
/// # Safety
/// `map` is the title's resource map (`virtual_count` at +0,
/// `physical_count` at +1, the base at +8, the chunks from +16), alive and
/// the caller's for the call.
pub unsafe fn alloc_map(map: *mut u8) -> bool {
    let t = Locked::take();
    // SAFETY: the map's header and chunks, by the contract.
    let (virtuals, physicals) = unsafe { (usize::from(map.read()), usize::from(map.add(1).read())) };
    let count = virtuals + physicals;
    // SAFETY: as above.
    let size = |i: usize| unsafe { chunk(map, i).add(2).read_unaligned() };
    // The title's estimate before any hand-out: blocks by their 64 KiB, the
    // slots of the small chunks (4 KiB each, summed in 32 bits) by the 64
    // KiB pages they would fill together.
    let (mut slots, mut blocks) = (0u32, 0u64);
    for i in 0..count {
        let s = size(i);
        if s.wrapping_add(4095) < 0x10000 {
            slots = slots.wrapping_add((s.wrapping_add(4095) & 0xF000) as u32);
        } else {
            blocks = blocks.wrapping_add(round64k(s));
        }
    }
    let total = blocks.wrapping_add(u64::from(slots.wrapping_add(0xFFFF) & 0xFFFF_0000));
    t.repay();
    let limit = budget_limit_for(total, t.budget(), NATIVE_BUDGET.load(Relaxed));
    if t.used().wrapping_add(total) > limit && !t.lend(total) {
        t.starve();
        add(REFUSED_BUDGET, 1);
        drop(t);
        backoff_refusal(RefusalKind::Budget);
        return false;
    }
    let mut g = state();
    let Some(st) = g.as_mut() else {
        breach(format_args!("a resource map's hand-out before the arena was opened; it is refused"));
        return false;
    };
    let mut done = 0;
    for i in 0..count {
        let s = size(i);
        let gpu = i >= virtuals;
        let at = if s < BIG {
            st.slots(&t, slots_for(s), gpu)
        } else {
            st.block(round64k(s), if gpu { Kind::Gpu } else { Kind::Cpu })
        };
        let Some(at) = at else { break };
        // SAFETY: as above.
        unsafe { chunk(map, i).add(1).write_unaligned(at as u64) };
        done += 1;
    }
    if done < count {
        let refusal_kind = RefusalKind::for_failed_chunk(size(done), done >= virtuals);
        // What was handed out goes back, the last first; the title's count
        // keeps only what its small pages did.
        let used_before = t.used();
        let mut freed_slots = FreedSlots::default();
        for i in (0..done).rev() {
            let s = size(i);
            // SAFETY: as above.
            let at = unsafe { chunk(map, i).add(1).read_unaligned() } as usize;
            if s < BIG {
                freed_slots.merge(st.unslot(&t, at, slots_for(s), "a refused map's hand-out back"));
            } else {
                let kind = if i >= virtuals { Kind::Gpu } else { Kind::Cpu };
                let _ = st.unblock(at, round64k(s), kind, "a refused map's hand-out back");
            }
        }
        let freed_budget = t.used() < used_before;
        add(REFUSED_MAPS, 1);
        drop(g);
        drop(t);
        if freed_budget || freed_slots.cpu_run != 0 || freed_slots.gpu_run != 0 {
            let gen_before = refusal_kind.epoch();
            notify_freed(freed_budget, freed_slots);
            rebase_refusal_spin(refusal_kind, gen_before);
        }
        backoff_refusal(refusal_kind);
        return false;
    }
    for i in 0..count {
        let s = size(i);
        let gpu = i >= virtuals;
        if s >= BIG {
            t.set_used(t.used().wrapping_add(round64k(s)));
            add(if gpu { BLOCKS_GPU } else { BLOCKS_CPU }, 1);
        } else {
            add(if gpu { SLOTS_GPU } else { SLOTS_CPU }, 1);
        }
    }
    t.peak();
    // SAFETY: as above; the title's map takes its first chunk's address as
    // its base (whatever +24 holds when the map is empty).
    unsafe { map.add(8).cast::<u64>().write_unaligned(map.add(24).cast::<u64>().read_unaligned()) };
    drop(g);
    drop(t);
    reset_refusal_spin();
    true
}

/// The slots of a small chunk of `size` bytes; a chunk of no bytes takes
/// one, so that its address is its own.
fn slots_for(size: u64) -> u32 {
    (size.wrapping_add(4095) >> 12).clamp(1, 16) as u32
}

/// In place of `xmem_pager_free_resource_map(cmds, map)`: the map's chunks
/// go back, but with a page count at +2 (`small_pages`) the last virtual
/// chunk keeps its first `small_pages` slots (as a small page), and the
/// title's loop then walks one chunk fewer from the first.
///
/// # Safety
/// As [`alloc_map`].
pub unsafe fn free_map(map: *mut u8) {
    let t = Locked::take();
    // SAFETY: the map's header, by the contract.
    let (mut virtuals, physicals, kept) =
        unsafe { (usize::from(map.read()), usize::from(map.add(1).read()), map.add(2).cast::<u16>().read_unaligned()) };
    // SAFETY: the map's chunks.
    let field = |i: usize, f: usize| unsafe { chunk(map, i).add(f).read_unaligned() };
    let mut g = state();
    let Some(st) = g.as_mut() else {
        breach(format_args!("a resource map's release before the arena was opened; nothing is given back"));
        return;
    };
    let used_before = t.used();
    let mut freed_slots = FreedSlots::default();
    // The first physical chunk, as the header says.
    let first_physical = virtuals;
    if kept != 0 && virtuals != 0 {
        let i = virtuals - 1;
        let (at, size) = (field(i, 1) as usize, field(i, 2));
        freed_slots.merge(trim(st, &t, at, size, kept));
        virtuals -= 1;
    } else if kept != 0 {
        breach(format_args!("a map with a page count and no virtual chunk; the count is not read"));
    }
    if kept != 0 && physicals != 0 {
        breach(format_args!(
            "a map with a page count and {physicals} physical chunks: the title's release walks its chunks from the \
             first to one before the last, as here"
        ));
    }
    for i in 0..virtuals + physicals {
        let (at, size) = (field(i, 1) as usize, field(i, 2));
        let gpu = i >= first_physical;
        if size < BIG {
            freed_slots.merge(st.unslot(&t, at, slots_for(size), "a map's small chunk"));
            add(if gpu { FREED_SLOTS_GPU } else { FREED_SLOTS_CPU }, 1);
            continue;
        }
        let bytes = round64k(size);
        if st.unblock(at, bytes, if gpu { Kind::Gpu } else { Kind::Cpu }, "a map's chunk").is_none() {
            continue;
        }
        t.set_used(t.used().wrapping_sub(bytes));
        add(if gpu { FREED_GPU } else { FREED_CPU }, 1);
        if gpu {
            crate::texevents::unmapped(at, bytes as usize);
        }
    }
    t.repay();
    let freed_budget = t.used() < used_before;
    drop(g);
    drop(t);
    notify_freed(freed_budget, freed_slots);
}

/// The trim of the chunk at `at`, `size` bytes, to its first `kept` slots
/// (the title's release of a map with a page count): the 64 KiB pages past
/// the kept slots' go back (and leave the title's count), and the kept
/// slots' last page becomes a small page whose slots past them go back.
fn trim(st: &mut State, t: &Locked, at: usize, size: u64, kept: u16) -> FreedSlots {
    add(TRIMS, 1);
    let keep = (u64::from(kept) << 12).wrapping_add(0xFFFF) & 0x1FFF_0000;
    let gone = (size.wrapping_add(4095) & !0xFFFF).wrapping_sub(keep);
    if size >= BIG {
        let Some(page) = st.page_of(at).filter(|&p| st.address(p) == at) else {
            breach(format_args!("a trim of {at:#x}+{size:#x}, which is no block; nothing is given back"));
            return FreedSlots::default();
        };
        let Some(b) = st.blocks.get(&page).copied() else {
            breach(format_args!("a trim of {at:#x}+{size:#x}, which is no block; nothing is given back"));
            return FreedSlots::default();
        };
        if b.order != 0 || gone != 0 {
            // The title's trim writer trims chunks of at most 64 KiB, which
            // are one page.
            breach(format_args!(
                "a trim of {at:#x}+{size:#x} to {kept} slots, a block of {} pages: not a shape the title makes; the \
                 chunk is kept whole",
                1u32 << b.order
            ));
            return FreedSlots::default();
        }
        if kept & 0xF != 0 {
            return st.unslot(t, at + (usize::from(kept) << 12), 16 - u32::from(kept & 0xF), "a trim");
        }
        return FreedSlots::default();
    }
    // A chunk of slots: the slots past the kept ones go back. Under 61441
    // bytes the title's own arithmetic would also give back a range of
    // pages that is not there (its 64 KiB rounding of the size is 0 and of
    // the kept slots is not).
    if gone != 0 {
        breach(format_args!(
            "a trim of the small chunk {at:#x}+{size:#x} to {kept} slots, which the title's release would mishandle; \
             its slots past those go back"
        ));
    }
    let n = slots_for(size);
    if u32::from(kept) < n {
        return st.unslot(t, at + (usize::from(kept) << 12), n - u32::from(kept), "a trim of a small chunk");
    }
    FreedSlots::default()
}

/// Something the allocator was asked that does not match what it holds:
/// said loudly (the first [`SAID`] of them), counted for the report.
fn breach(what: std::fmt::Arguments) {
    const SAID: u64 = 64;
    let n = BREACHES.fetch_add(1, Relaxed);
    if n < SAID {
        tracing::error!("streamed memory: {what} (an invariant of the allocator broken; {} so far)", n + 1);
    } else if n == SAID {
        tracing::error!("streamed memory: further broken invariants are counted in the report only");
    }
}

// Per-frame counts.
const BLOCKS_CPU: usize = 0;
const BLOCKS_GPU: usize = 1;
const SLOTS_CPU: usize = 2;
const SLOTS_GPU: usize = 3;
const FREED_CPU: usize = 5;
const FREED_GPU: usize = 6;
const FREED_SLOTS_CPU: usize = 7;
const FREED_SLOTS_GPU: usize = 8;
const SMALL_PAGES: usize = 10;
const SMALL_EMPTIED: usize = 11;
const MADE_SMALL: usize = 12;
const TRIMS: usize = 13;
const REFUSED_BUDGET: usize = 14;
const REFUSED_MAPS: usize = 15;
const REFUSED_ROOM: usize = 16;
const RESTED: usize = 21;
const COMMITS: usize = 22;
const DECOMMITS: usize = 23;
/// Nanoseconds in the system's commits and decommits.
const SYSTEM_NS: usize = 24;
/// Asks whether a storage read writes a block ([`State::written`]), and
/// the nanoseconds in them.
const IN_FLIGHT_ASKS: usize = 25;
const IN_FLIGHT_NS: usize = 26;
const COUNTS: usize = 27;

static FRAME: [AtomicU64; COUNTS] = [const { AtomicU64::new(0) }; COUNTS];
static BREACHES: AtomicU64 = AtomicU64::new(0);
/// Hand-outs refused since the start, for budget or arena room: never reset,
/// so `crate::cardmem`'s streaming pressure takes per-frame differences.
static REFUSED_TOTAL: AtomicU64 = AtomicU64::new(0);
/// Bytes of the arena committed now.
static COMMITTED: AtomicU64 = AtomicU64::new(0);

fn add(i: usize, n: u64) {
    FRAME[i].fetch_add(n, Relaxed);
    if i == REFUSED_BUDGET || i == REFUSED_ROOM {
        REFUSED_TOTAL.fetch_add(n, Relaxed);
    }
}

/// The streamed pool as `crate::cardmem`'s streaming pressure reads it:
/// hand-outs refused since the start, and the title's pool use and budget in
/// bytes. `None` before the arena is open (the title's counters are not known
/// yet).
pub(crate) fn pressure_sample() -> Option<(u64, u64, u64)> {
    if ARENA[1].load(Acquire) == 0 {
        return None;
    }
    let t = TITLE.get()?;
    // SAFETY: the title's counters, eight bytes each in its image; read
    // without its lock, for the per-frame pressure sample.
    let (used, budget) =
        unsafe { ((t.used as *const u64).read_volatile(), (t.budget as *const u64).read_volatile()) };
    Some((REFUSED_TOTAL.load(Relaxed), used, budget))
}

/// The allocator's frame line, in every build, beside the line of changes
/// of title memory's mapping (`crate::host`).
pub(crate) fn line(frames: f64) {
    if ARENA[1].load(Relaxed) == 0 {
        return;
    }
    let c: [f64; COUNTS] = std::array::from_fn(|i| FRAME[i].swap(0, Relaxed) as f64 / frames);
    // The registry walk and allocator lock below are only for the debug
    // line. Do not stop a title present or streaming worker for a hidden line.
    if !tracing::enabled!(tracing::Level::DEBUG) { return; }
    let (counted, resting) = state().as_ref().map_or((0, 0), |s| (s.counted, s.resting.len()));
    let t = title();
    // SAFETY: the title's counters, eight bytes each in its image; read
    // without its lock, for the log.
    let (used, budget) =
        unsafe { ((t.used as *const u64).read_volatile(), (t.budget as *const u64).read_volatile()) };
    let mb = |b: u64| b as f64 / (1 << 20) as f64;
    let (textures, texture_bytes, texture_pages) =
        crate::texevents::placed_in(ARENA[0].load(Relaxed) as u64, ARENA[1].load(Relaxed) as u64);
    tracing::debug!(
        "streamed memory per frame (the layer's allocator): handed out {:.1} CPU blocks, {:.1} GPU blocks, {:.1} CPU \
         slot runs, {:.1} GPU slot runs ({:.1} new small pages); given back {:.1} CPU blocks, {:.1} GPU blocks, \
         {:.1} CPU slot runs, {:.1} GPU slot runs ({:.1} small pages emptied, {:.2} trims, {:.2} blocks made small \
         pages); refused {:.2} for the budget, {:.2} maps undone, {:.2} for room in the arena; blocks given back \
         under a read {:.2} (resting now {}); now in use {:.1} MB by its count, {:.1} MB by the title's \
         (g_mem_stream_pool_used, budget {:.1} MB), arena committed {:.1} MB ({:.1} commits and {:.1} decommits a \
         frame, {:.3} ms in them); {:.1} asks whether a storage read writes a block, {:.3} ms in them; \
         textures placed in it now {} of \
         {:.1} MB, {:.1} MB of that on pages that hold nothing else; loaded textures' pages given up to the system \
         since the start {:.1} MB; broken invariants since the start {}",
        c[BLOCKS_CPU],
        c[BLOCKS_GPU],
        c[SLOTS_CPU],
        c[SLOTS_GPU],
        c[SMALL_PAGES],
        c[FREED_CPU],
        c[FREED_GPU],
        c[FREED_SLOTS_CPU],
        c[FREED_SLOTS_GPU],
        c[SMALL_EMPTIED],
        c[TRIMS],
        c[MADE_SMALL],
        c[REFUSED_BUDGET],
        c[REFUSED_MAPS],
        c[REFUSED_ROOM],
        c[RESTED],
        resting,
        mb(counted),
        mb(used),
        mb(budget),
        mb(COMMITTED.load(Relaxed)),
        c[COMMITS],
        c[DECOMMITS],
        c[SYSTEM_NS] / 1e6,
        c[IN_FLIGHT_ASKS],
        c[IN_FLIGHT_NS] / 1e6,
        textures,
        mb(texture_bytes),
        mb(texture_pages),
        mb(crate::mips::given_up_bytes()),
        BREACHES.load(Relaxed),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: u64 = 1 << 20;

    #[test]
    fn a_crowded_card_starts_with_less() {
        const MB: u64 = 1 << 20;
        let left = |budget: u64, others: u64| beside_others(budget * MB, 8000 * MB, others * MB) / MB;
        assert_eq!(left(7250, 0), 7250);
        assert_eq!(left(7250, 1280), 7250, "a usual desktop changes nothing");
        assert_eq!(left(7250, 2280), 6600);
        assert_eq!(left(5000, 2280), 5000, "taken off by the system already");
        assert_eq!(beside_others(7250, 0, u64::MAX), 7250);
    }

    #[test]
    fn continuous_dxgi_physics_formula_scales_smoothly_across_gpus_resolutions_and_rt() {
        let px_1080 = 1920 * 1080;
        let px_1440 = 2560 * 1440;
        let px_4k = 3840 * 2160;

        // 6 GB @ 1080p RT-Off (process = 5100 MiB) -> floored at 1800 MiB
        let b_6g = compute_auto_stream_budget_bytes(5100 * MIB, false, px_1080);
        assert_eq!(b_6g & 0xFFFF, 0);
        assert_eq!(b_6g >> 20, 1800);

        // 8 GB @ 1080p / 1440p / 4K RT-Off (process = 6678 MiB)
        let b_8g_1080 = compute_auto_stream_budget_bytes(6678 * MIB, false, px_1080);
        let b_8g_1440 = compute_auto_stream_budget_bytes(6678 * MIB, false, px_1440);
        let b_8g_4k = compute_auto_stream_budget_bytes(6678 * MIB, false, px_4k);
        assert_eq!(b_8g_1080 >> 20, 2948);
        assert_eq!(b_8g_1440 >> 20, 2774);
        assert_eq!(b_8g_4k >> 20, 2277);
        assert!(b_8g_1080 > b_8g_1440 && b_8g_1440 > b_8g_4k);

        // 8 GB live DXGI (7181 MiB) @ 1080p / 4K RT-On stays well above city/building starvation floors
        let b_8g_1080_rt = compute_auto_stream_budget_bytes(7181 * MIB, true, px_1080);
        let b_8g_4k_rt = compute_auto_stream_budget_bytes(7181 * MIB, true, px_4k);
        assert_eq!(b_8g_1080_rt >> 20, 2991);
        assert_eq!(b_8g_4k_rt >> 20, 2319);
        assert_eq!(compute_auto_stream_budget_bytes(7181 * MIB, false, px_4k) >> 20, 2679);

        // 12 GB @ 4K RT-On (process = 10591 MiB, 450 MiB RT overhead) -> 6309 MiB >= 6236 MiB (uncapped)
        let b_12g_4k_rt = compute_auto_stream_budget_bytes(10591 * MIB, true, px_4k);
        assert_eq!(b_12g_4k_rt >> 20, 6309);
        assert!(b_12g_4k_rt >= 6236 * MIB);

        // 16 GB+ @ 4K RT-On (process = 14800 MiB, 450 MiB RT overhead) -> 10518 MiB >= 6236 MiB (uncapped)
        let b_16g_4k_rt = compute_auto_stream_budget_bytes(14800 * MIB, true, px_4k);
        assert_eq!(b_16g_4k_rt >> 20, 10518);
        assert!(b_16g_4k_rt >= 6236 * MIB);

        // Unknown pixels (`0`) defaults to 1080p; extreme pressure floors at 1800 MiB; no u64::MAX overflow.
        assert_eq!(compute_auto_stream_budget_bytes(6678 * MIB, false, 0), b_8g_1080);
        assert_eq!(compute_auto_stream_budget_bytes(2000 * MIB, true, px_4k), 1800 * MIB);
        assert_eq!(compute_auto_stream_budget_bytes(8999 * MIB, true, u64::MAX), 1800 * MIB);
        assert_eq!(compute_auto_stream_budget_bytes(9000 * MIB, true, u64::MAX), 2400 * MIB);
        let max_b = compute_auto_stream_budget_bytes(u64::MAX, true, px_4k);
        assert!(max_b > 0 && (max_b & 0xFFFF) == 0);
    }

    #[test]
    fn explicit_uncap_strings_match_cli_and_env() {
        for s in ["0", "off", "OFF", "none", "unlimited", "uncapped", " off ", "title", " Title "] {
            assert!(is_explicit_uncap_str(s), "expected '{s}' to be uncapped");
        }
        assert!(!is_explicit_uncap_str("2500"));
        assert!(!is_explicit_uncap_str(""));
    }

    #[test]
    fn resolve_effective_budget_respects_overrides_and_refines_auto_from_live_dxgi() {
        const GIB: u64 = 1 << 30;
        let title_own = 6236 * MIB;
        let px_4k = 3840 * 2160;
        let px_1080 = 1920 * 1080;

        // Explicit uncapped keeps the title's pool budget and labels it `title`.
        assert_eq!(
            resolve_effective_budget(0, true, false, 6678 * MIB, 8 * GIB, false, px_4k, title_own),
            Some((title_own, BudgetSource::Title))
        );
        // 16 GB+ live DXGI (14800 MiB) @ 4K RT-On gives 10518 MiB >= 6236 MiB -> leaves title's own uncapped.
        assert_eq!(
            resolve_effective_budget(6373 * MIB, false, true, 14800 * MIB, 16 * GIB, true, px_4k, title_own),
            Some((title_own, BudgetSource::Title))
        );
        // 12 GB live DXGI (10591 MiB) @ 4K RT-On leaves the title's own too, whatever the startup estimate was.
        assert_eq!(
            resolve_effective_budget(6163 * MIB, false, true, 10591 * MIB, 12 * GIB, true, px_4k, title_own),
            Some((title_own, BudgetSource::Title))
        );
        // With less of it free (9500 MiB) the startup estimate is refined from live DXGI.
        let (eff_12g, src_12g) = resolve_effective_budget(
            6163 * MIB,
            false,
            true,
            9500 * MIB,
            12 * GIB,
            true,
            px_4k,
            title_own,
        )
        .unwrap();
        assert_eq!(src_12g, BudgetSource::Auto);
        assert_eq!(
            eff_12g,
            compute_auto_stream_budget_bytes(9500 * MIB, true, px_4k)
        );

        // Live DXGI (7181 MiB) on an 8 GB card is used directly without an artificial 85% clamp.
        let (eff_8g_startup, _) = resolve_effective_budget(
            2386 * MIB,
            false,
            true,
            7181 * MIB,
            8 * GIB,
            true,
            px_1080,
            title_own,
        )
        .unwrap();
        assert_eq!(
            eff_8g_startup,
            compute_auto_stream_budget_bytes(7181 * MIB, true, px_1080)
        );

        // 8 GB live DXGI (6678 MiB) @ 1080p RT-Off refines startup estimate to 2948 MiB.
        let (eff_8g, src_8g) = resolve_effective_budget(
            3100 * MIB,
            false,
            true,
            6678 * MIB,
            8 * GIB,
            false,
            px_1080,
            title_own,
        )
        .unwrap();
        assert_eq!(src_8g, BudgetSource::Auto);
        assert_eq!(eff_8g >> 20, 2948);

        // Zero DXGI process_budget falls back to startup estimate (if auto_marked) or physical*85%.
        assert_eq!(
            resolve_effective_budget(2685 * MIB, false, true, 0, 8 * GIB, false, px_1080, title_own),
            Some((2685 * MIB, BudgetSource::Auto))
        );
        let (eff_phys, src_phys) =
            resolve_effective_budget(0, false, false, 0, 8 * GIB, false, px_1080, title_own).unwrap();
        assert_eq!(src_phys, BudgetSource::Auto);
        assert_eq!(eff_phys, compute_auto_stream_budget_bytes((8 * GIB) * 85 / 100, false, px_1080));

        // Explicit `--stream-budget` (`auto_marked = false`) is NEVER modified by DXGI `process_budget`.
        assert_eq!(
            resolve_effective_budget(2500 * MIB, false, false, 5000 * MIB, 8 * GIB, true, px_4k, title_own),
            Some((2500 * MIB, BudgetSource::Set))
        );
        assert_eq!(
            resolve_effective_budget(7000 * MIB, false, false, 6678 * MIB, 8 * GIB, true, px_4k, title_own),
            Some((title_own, BudgetSource::Title))
        );
        // Zero title budget stays unrecorded (`None`), and `(0, 0)` keeps title's own.
        assert_eq!(
            resolve_effective_budget(0, false, false, 8 * GIB, 8 * GIB, false, px_1080, 0),
            None
        );
        assert_eq!(
            resolve_effective_budget(0, false, false, 0, 0, false, px_1080, title_own),
            Some((title_own, BudgetSource::Title))
        );
    }

    #[test]
    fn small_alloc_reserve_protects_small_handouts_without_raising_large_cap() {
        const KIB: u64 = 1 << 10;
        const MIB: u64 = 1 << 20;
        let (lowered, native) = (2048 * MIB, 3977 * MIB);
        assert_eq!(budget_limit_for(64 * KIB, lowered, native), (2048 + 128) * MIB);
        assert_eq!(budget_limit_for(256 * KIB, lowered, native), (2048 + 128) * MIB);
        assert_eq!(budget_limit_for(320 * KIB, lowered, native), lowered);
        assert_eq!(budget_limit_for(4 * MIB, lowered, native), lowered);
        assert_eq!(budget_limit_for(64 * KIB, native, 0), native);
        assert_eq!(budget_limit_for(64 * KIB, native, native), native);
        assert_eq!(budget_limit_for(64 * KIB, native - 32 * MIB, native), native);
        assert_eq!(small_reserve_native_ceiling(BudgetSource::Set, native, 7250 * MIB), native);
        assert_eq!(small_reserve_native_ceiling(BudgetSource::Auto, native, 7250 * MIB), 0);
        assert_eq!(small_reserve_native_ceiling(BudgetSource::Set, native, 0), 0);
    }

    #[test]
    fn small_category_budgets_keep_the_titles_when_the_pool_is_lowered() {
        const MB: u64 = 1 << 20;
        let own_cats = [1029 * MB, 96 * MB, 100 * MB, 80 * MB, 100 * MB, 16 * MB, 8 * MB, 16 * MB, MB, 0];
        let (own, asked) = (3977 * MB, 2048 * MB);
        let out = scale_category_budgets(own, asked, own_cats);
        assert_eq!(&out[5..], &own_cats[5..], "the small categories keep the title's");
        for i in 1..5 {
            assert!(out[i] < own_cats[i] && out[i] & 0xFFFF == 0);
        }
        let uniform: u64 =
            own_cats.iter().map(|&c| ((u128::from(c) * u128::from(asked) / u128::from(own)) as u64) & !0xFFFF).sum();
        assert!(out.iter().sum::<u64>() <= uniform, "the total stays in the lowered envelope");
        // A small category never passes the pool's budget.
        let tiny = scale_category_budgets(own, 8 * MB, own_cats);
        assert!(tiny[5..].iter().all(|&c| c <= 8 * MB));
    }

    #[test]
    fn scale_category_budgets_protects_non_texture_categories_and_conserves_budget() {
        let own_pool = 6236 * MIB;
        let own_cats = [
            5200 * MIB, // Cat 0: textures
            260 * MIB,  // Cat 1: vehicles / geometry
            180 * MIB,  // Cat 2: buildings / world
            120 * MIB,  // Cat 3
            90 * MIB,   // Cat 4
            80 * MIB,   // Cat 5
            70 * MIB,   // Cat 6
            60 * MIB,   // Cat 7
            50 * MIB,   // Cat 8
            40 * MIB,   // Cat 9
        ];

        // When new_pool >= own_pool or own_pool == 0, categories stay unchanged.
        assert_eq!(scale_category_budgets(own_pool, own_pool, own_cats), own_cats);
        assert_eq!(scale_category_budgets(own_pool, own_pool + 512 * MIB, own_cats), own_cats);
        assert_eq!(scale_category_budgets(0, 2000 * MIB, own_cats), own_cats);

        // Moderate reduction (6236 -> 2485 MiB): non-texture categories keep >= 85%, Cat 0 >= 45%.
        let new_pool_8g = 2485 * MIB;
        let scaled = scale_category_budgets(own_pool, new_pool_8g, own_cats);
        let uniform_target: u64 = own_cats
            .iter()
            .map(|&c| ((u128::from(c) * u128::from(new_pool_8g) / u128::from(own_pool)) as u64) & !0xFFFF)
            .sum();
        let scaled_sum: u64 = scaled.iter().sum();
        assert!(scaled_sum <= uniform_target);
        assert!(scaled[0] >= (uniform_target * 45) / 100);
        for i in 0..CATEGORIES {
            assert_eq!(scaled[i] & 0xFFFF, 0, "cat {i} must be 64 KiB aligned");
            assert!(scaled[i] <= own_cats[i], "cat {i} must not exceed own");
            if i >= 1 {
                let floor85 = ((u128::from(own_cats[i]) * 85 / 100) as u64) & !0xFFFF;
                assert!(scaled[i] >= floor85, "cat {i} ({}) fell below 85% floor ({floor85})", scaled[i]);
            }
        }

        // Severe reduction (6236 -> 1024 MiB) triggers 55% clamp on non-texture sum so Cat 0 >= 45%.
        let new_pool_tight = 1024 * MIB;
        let tight = scale_category_budgets(own_pool, new_pool_tight, own_cats);
        let tight_target: u64 = own_cats
            .iter()
            .map(|&c| ((u128::from(c) * u128::from(new_pool_tight) / u128::from(own_pool)) as u64) & !0xFFFF)
            .sum();
        let tight_sum: u64 = tight.iter().sum();
        assert!(tight_sum <= tight_target);
        assert!(tight[0] >= (tight_target * 45) / 100);
        let non_tex_sum: u64 = tight[1..].iter().sum();
        assert!(non_tex_sum <= (tight_target * 55) / 100);
        for i in 0..CATEGORIES {
            assert_eq!(tight[i] & 0xFFFF, 0);
            assert!(tight[i] <= own_cats[i]);
        }
    }

    #[test]
    fn format_stream_budget_matches_overlay_units_and_source_labels() {
        assert_eq!(
            format_stream_budget(2500 << 20, BudgetSource::Set),
            "2.4 GB (set)"
        );
        assert_eq!(
            format_stream_budget(768 << 20, BudgetSource::Auto),
            "768 MB (auto)"
        );
        assert_eq!(
            format_stream_budget(1536 << 20, BudgetSource::Auto),
            "1.5 GB (auto)"
        );
        assert_eq!(
            format_stream_budget(4 << 30, BudgetSource::Title),
            "4.0 GB (title)"
        );
    }

    #[test]
    fn a_loan_fits_the_hand_out_and_a_step_up_to_the_ceiling() {
        // The pool full at a budget of 2000 MB: a hand-out of 4 MB
        // raises it by what it needs and the step.
        assert_eq!(loan(2000 * MIB, 4 * MIB, 2000 * MIB, 3977 * MIB), Some(2068 * MIB));
        // Near the ceiling: up to it and no further.
        assert_eq!(loan(3950 * MIB, 4 * MIB, 3950 * MIB, 3977 * MIB), Some(3977 * MIB));
        // Past it: refused, as with no loan.
        assert_eq!(loan(3975 * MIB, 4 * MIB, 3975 * MIB, 3977 * MIB), None);
        // Never under the budget.
        assert_eq!(loan(2000 * MIB, 4 * MIB, 3000 * MIB, 3977 * MIB), Some(3000 * MIB));
        // A garbage estimate that overflows is refused.
        assert_eq!(loan(u64::MAX, 1, 0, u64::MAX), None);
    }

    #[test]
    fn the_ceiling_is_the_titles_budget_less_what_the_card_has_no_room_for() {
        assert_eq!(loan_ceiling(2000 * MIB, 3977 * MIB, 2500 * MIB), 3977 * MIB);
        // No figures from the system: the title's budget.
        assert_eq!(loan_ceiling(2000 * MIB, 3977 * MIB, u64::MAX), 3977 * MIB);
        assert_eq!(loan_ceiling(2000 * MIB, 3977 * MIB, 700 * MIB), 2700 * MIB);
        // No room, or a budget still stepping back from a loan: never under it.
        assert_eq!(loan_ceiling(2000 * MIB, 3977 * MIB, 0), 2000 * MIB);
        assert_eq!(loan_ceiling(3000 * MIB, 3977 * MIB, 0), 3000 * MIB);
    }

    #[test]
    fn a_title_out_of_room_is_given_some_up_to_its_own() {
        const MIB: u64 = 1 << 20;
        let given = |used: u64, budget: u64| relief(used * MIB, budget * MIB, 3977 * MIB) / MIB;
        assert_eq!(given(2641, 2641), 2833);
        assert_eq!(given(3900, 3900), 3977);
        assert_eq!(given(1000, 2641), 2641);
        assert_eq!([runs_out(-1, 0), runs_out(0, 0), runs_out(1, 0), runs_out(5, 2)], [false, false, true, true]);
    }

    #[test]
    fn a_burst_stays_within_the_card_the_title_and_its_most() {
        assert_eq!(burst_budget(2741 * MIB, 3977 * MIB, 2741 * MIB, 1200 * MIB), 3253 * MIB);
        assert_eq!(burst_budget(2741 * MIB, 3977 * MIB, 2741 * MIB, 100 * MIB), 2841 * MIB);
        assert_eq!(burst_budget(2741 * MIB, 3000 * MIB, 2741 * MIB, 1200 * MIB), 3000 * MIB);
        assert_eq!(burst_budget(2741 * MIB, 3977 * MIB, 2741 * MIB, 0), 2741 * MIB);
        assert_eq!(burst_budget(2741 * MIB, 3977 * MIB, 2741 * MIB, u64::MAX), 2741 * MIB);
        // A budget still raised by a loan is never lowered by it.
        assert_eq!(burst_budget(2741 * MIB, 3977 * MIB, 3500 * MIB, 1200 * MIB), 3500 * MIB);
    }

    #[test]
    fn a_budget_lent_steps_back_with_the_use_and_never_under_it() {
        assert_eq!(repaid(3000 * MIB, 2000 * MIB, 2500 * MIB), 2500 * MIB);
        // The use in 64 KiB, as the title counts it.
        assert_eq!(repaid(3000 * MIB, 2000 * MIB, 2500 * MIB + 1), 2500 * MIB + 0x10000);
        assert_eq!(repaid(3000 * MIB, 2000 * MIB, 1800 * MIB), 2000 * MIB);
        // Never up.
        assert_eq!(repaid(2500 * MIB, 2000 * MIB, 2600 * MIB), 2500 * MIB);
        assert_eq!(repaid(2000 * MIB, 2000 * MIB, 2600 * MIB), 2000 * MIB);
        // Refusal-storm grant adds 64 MiB up to +512 MiB above lowered, never below live bytes.
        assert_eq!(storm_grant(2000 * MIB, 2000 * MIB, 2000 * MIB, 3977 * MIB), 2064 * MIB);
        assert_eq!(storm_grant(2512 * MIB, 2512 * MIB, 2000 * MIB, 3977 * MIB), 2512 * MIB);
        assert_eq!(storm_grant(2600 * MIB, 2500 * MIB, 2000 * MIB, 3977 * MIB), 2600 * MIB);
    }

    /// The only test that installs a title: its counters, budgets and
    /// pause byte are these statics, and its lock functions do nothing.
    #[test]
    fn only_the_streaming_pause_lends_and_the_loan_is_repaid_after_it() {
        static USED: AtomicU64 = AtomicU64::new(2000 * MIB);
        static BUDGET: AtomicU64 = AtomicU64::new(2000 * MIB);
        static STARVED: AtomicU8 = AtomicU8::new(0);
        static PEAK: AtomicU64 = AtomicU64::new(0);
        static CATEGORY_BUDGETS: [AtomicU64; CATEGORIES] = [const { AtomicU64::new(0) }; CATEGORIES];
        static PAUSE: AtomicU8 = AtomicU8::new(0);
        extern "system" fn nothing(_: usize) {}
        let _ = TITLE.set(Title {
            lock: 0,
            lock_fn: nothing as *const () as usize,
            unlock_fn: nothing as *const () as usize,
            used: USED.as_ptr() as usize,
            budget: BUDGET.as_ptr() as usize,
            starved: STARVED.as_ptr() as usize,
            peak: PEAK.as_ptr() as usize,
            categories: CATEGORY_BUDGETS.as_ptr() as usize,
            pause: PAUSE.as_ptr() as usize,
            watch: 0,
        });
        OWN.store(3977 * MIB, Relaxed);
        LOWERED.store(2000 * MIB, Relaxed);
        let t = Locked::take();

        // While the game runs, the lowered budget refuses as before where the
        // system gives no figures. The room is given here: other tests'
        // devices set the real one.
        assert!(!t.lend_in(4 * MIB, u64::MAX));
        assert_eq!(BUDGET.load(Relaxed), 2000 * MIB);
        // Another kind of pause alone lends nothing.
        PAUSE.store(1, Relaxed);
        assert!(!t.lend_in(4 * MIB, u64::MAX));
        // The streaming pause (alone or with the other) lends.
        PAUSE.store(STREAMING_PAUSE | 1, Relaxed);
        assert!(t.lend_in(4 * MIB, u64::MAX));
        assert_eq!(BUDGET.load(Relaxed), 2068 * MIB);
        assert_eq!(CEILING.load(Relaxed), 3977 * MIB);
        USED.store(2004 * MIB, Relaxed);
        // In the pause nothing is repaid.
        t.repay();
        assert_eq!(BUDGET.load(Relaxed), 2068 * MIB);
        // Over: back to the use, then to the lowered budget as it falls.
        PAUSE.store(0, Relaxed);
        t.repay();
        assert_eq!(CEILING.load(Relaxed), 0);
        assert_eq!(BUDGET.load(Relaxed), 2004 * MIB);
        USED.store(1900 * MIB, Relaxed);
        t.repay();
        assert_eq!(BUDGET.load(Relaxed), 2000 * MIB);
        // The pool full while the game runs: a burst, held for its time.
        USED.store(2000 * MIB, Relaxed);
        assert!(!t.burst(4 * MIB, u64::MAX, burst_now()), "no figures, no burst");
        assert!(!t.burst(4 * MIB, 2 * MIB, burst_now()), "no room on the card");
        assert_eq!(BUDGET.load(Relaxed), 2000 * MIB);
        assert!(t.burst(4 * MIB, 3000 * MIB, burst_now()));
        assert_eq!(BUDGET.load(Relaxed), 2512 * MIB);
        USED.store(1900 * MIB, Relaxed);
        t.repay();
        assert_eq!(BUDGET.load(Relaxed), 2512 * MIB);
        // Past the most a burst gives: refused.
        USED.store(2510 * MIB, Relaxed);
        assert!(!t.burst(4 * MIB, 3000 * MIB, burst_now()));
        // Its time over: down with the use to the lowered budget.
        BURST_UNTIL.store(1, Relaxed);
        std::thread::sleep(Duration::from_millis(2));
        USED.store(2300 * MIB, Relaxed);
        t.repay();
        assert_eq!((BUDGET.load(Relaxed), BURST_UNTIL.load(Relaxed)), (2300 * MIB, 0));
        USED.store(1900 * MIB, Relaxed);
        t.repay();
        assert_eq!(BUDGET.load(Relaxed), 2000 * MIB);
        // With no budget lowered nothing is lent.
        LOWERED.store(0, Relaxed);
        PAUSE.store(STREAMING_PAUSE, Relaxed);
        USED.store(2000 * MIB, Relaxed);
        assert!(!t.lend_in(4 * MIB, u64::MAX));
        assert_eq!(BUDGET.load(Relaxed), 2000 * MIB);
    }
}

#[cfg(test)]
mod refusal_backoff_tests {
    use super::*;
    use std::cell::Cell;
    use std::sync::mpsc;

    static TEST_SERIAL: Mutex<()> = Mutex::new(());

    #[test]
    fn refusal_backoff_skips_short_bursts_and_wakes_on_matching_signal() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        reset_refusal_spin();

        let parked = Cell::new(false);
        for _ in 0..REFUSAL_SPIN_THRESHOLD {
            assert_eq!(
                backoff_refusal_with_hook(RefusalKind::Budget, Duration::from_millis(50), || parked.set(true)),
                WaitEnd::Timeout
            );
        }
        assert!(!parked.get(), "short bursts up to threshold must not park");

        reset_refusal_spin();
        let (entered_tx, entered_rx) = mpsc::channel();
        let handle = std::thread::spawn(move || {
            for _ in 0..REFUSAL_SPIN_THRESHOLD {
                backoff_refusal_with(RefusalKind::Budget, Duration::from_secs(5));
            }
            backoff_refusal_with_hook(RefusalKind::Budget, Duration::from_secs(5), || {
                let _ = entered_tx.send(());
            })
        });

        entered_rx.recv_timeout(Duration::from_secs(2)).expect("waiter should enter condvar");
        notify_freed(true, FreedSlots::default());
        let end = handle.join().expect("waiter thread panicked");
        assert_eq!(end, WaitEnd::Freed);
    }

    #[test]
    fn rebase_refusal_spin_absorbs_only_own_rollback_advance() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        reset_refusal_spin();

        let kind = RefusalKind::GpuSlots(1);
        for _ in 0..REFUSAL_SPIN_THRESHOLD {
            backoff_refusal_with(kind, Duration::from_millis(1));
        }

        let gen_before = kind.epoch();
        notify_freed(false, FreedSlots::single(true, 1));
        rebase_refusal_spin(kind, gen_before);

        // Streak was rebased across own rollback, so next refusal still exceeds threshold and parks.
        let parked = Cell::new(false);
        backoff_refusal_with_hook(kind, Duration::from_millis(1), || parked.set(true));
        assert!(parked.get(), "rebased streak should remain past threshold");

        // External free without rebase restores the burst budget.
        notify_freed(false, FreedSlots::single(true, 1));
        let parked_after_free = Cell::new(false);
        backoff_refusal_with_hook(kind, Duration::from_millis(1), || parked_after_free.set(true));
        assert!(!parked_after_free.get(), "external free must reset refusal streak");
    }
}
