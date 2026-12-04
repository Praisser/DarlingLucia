//! Windows of title memory that have memory only where the title has some.
//!
//! A window outside buffers (`crate::shadow`, `loose`) was one host buffer
//! of its whole 4 MiB cell in the PC's memory shared with the card, all of
//! it locked there, whatever the title has under it. luisd's run 100 (16 GiB
//! of RAM, a card of 8 GB): 2,688 MB of windows on the boat, 922 MB of it
//! over memory the title had committed, 636 MB with a byte that is not
//! zero; 3,520 MB while the world loaded.
//!
//! Here a window is a reserved buffer (`CreateReservedResource`): it has
//! the cell's whole range of card addresses, so every view, vertex buffer
//! and root address into it is what it was, and no memory. Its 64 KiB
//! pages are given tiles of heaps of ours in the PC's memory, which the
//! CPU maps, one by one as title memory is copied into them
//! (`Shadow::copy_paged`); a page without a tile reads zeros on the card,
//! as the zeros the host filled in did. Run 104, the same scene: 712 MB.
//!
//! The parts:
//! - [`probe`]: what the card's driver makes of all this, asked once
//!   before the first window is made ([`on`]). The runtime's rules were
//!   found with the software adapter (tiles of a reserved buffer may lie
//!   in a custom heap the CPU maps, beside a buffer placed over the same
//!   heap; not in a heap opened on memory of ours, see `crate::inplace`).
//! - The pool ([`take`], [`give_back`]): heaps of 64 tiles. A page takes
//!   the lowest free tile of the fullest heap; a heap goes back to the
//!   system when it is whole again, and the emptiest are emptied into the
//!   others when many tiles are free ([`leaving`], [`Tiles::leave`]).
//! - [`Tiles`], one for each window: where each page's bytes are. A page
//!   gets a tile when a copy finds a byte in it that is not zero
//!   ([`Tiles::give`]; the card is told once for a refresh,
//!   [`Tiles::settle`]), and loses it a while after the title let go of
//!   the page ([`Tiles::gone`], [`Tiles::look`], [`Tiles::wane`]).
//! - A window shaders write gets a heap of its own, whole
//!   ([`Tiles::whole`]): what finds shader writes works on whole ranges.
//!
//! What the card reads through a window while its tiles change is always
//! defined: a tile is named and unnamed in the order of the queue's lists
//! (`UpdateTileMappings`), a page without one reads zeros, and a tile goes
//! back to the pool only when the lists in the air have landed
//! (`crate::host::retire`). `VICTORY_WINDOW_SPARSE=0`: whole buffers, as
//! before.

use std::sync::Mutex;
use std::sync::atomic::Ordering::{AcqRel, Acquire, Relaxed, Release};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize};

use windows::Win32::Graphics::Direct3D12::*;

use crate::inplace::{Rig, buffer_desc, hr, working_set_mb};

/// The card's tile, and the console's page.
pub(crate) const TILE: u64 = 64 << 10;

/// A heap of `tiles` tiles in the PC's memory, which the CPU maps and
/// which tiles of reserved buffers can be mapped to.
pub(crate) fn heap(device: &ID3D12Device, tiles: u32) -> windows::core::Result<ID3D12Heap> {
    let desc = D3D12_HEAP_DESC {
        SizeInBytes: u64::from(tiles) * TILE,
        Properties: D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_CUSTOM,
            CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
            MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
            ..Default::default()
        },
        Alignment: 0,
        Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS | crate::host::not_resident(),
    };
    let mut made: Option<ID3D12Heap> = None;
    // SAFETY: plain creation; the out pointer is ours.
    unsafe { device.CreateHeap::<ID3D12Heap>(&raw const desc, &raw mut made)? };
    let made = made.ok_or_else(windows::core::Error::empty)?;
    crate::host::resident(device, &made)?;
    Ok(made)
}

/// One buffer over all of `heap` (`tiles` tiles), mapped: where the CPU
/// writes the heap's bytes.
pub(crate) fn mapped(device: &ID3D12Device, heap: &ID3D12Heap, tiles: u32) -> windows::core::Result<(ID3D12Resource, *mut u8)> {
    let mut placed: Option<ID3D12Resource> = None;
    let desc = buffer_desc(u64::from(tiles) * TILE, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
    // SAFETY: plain creation in a live heap, and the mapping of a buffer the CPU can map.
    unsafe {
        device.CreatePlacedResource(heap, 0, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut placed)?;
        let placed = placed.ok_or_else(windows::core::Error::empty)?;
        let mut data = std::ptr::null_mut();
        placed.Map(0, None, Some(&mut data))?;
        Ok((placed, data.cast()))
    }
}

/// A buffer of `bytes` bytes without memory, which shaders may read and
/// write, in the common state.
pub(crate) fn reserved(device: &ID3D12Device, bytes: u64) -> windows::core::Result<ID3D12Resource> {
    let mut made: Option<ID3D12Resource> = None;
    let desc = buffer_desc(bytes.next_multiple_of(TILE), D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
    // SAFETY: plain creation; a buffer has no clear value.
    unsafe { device.CreateReservedResource(&desc, D3D12_RESOURCE_STATE_COMMON, None, &mut made)? };
    made.ok_or_else(windows::core::Error::empty)
}

/// Gives the `count` tiles of `buffer` from tile `first` on the tiles of
/// `heap` from `at` on, or none (they read zeros) without a heap. Takes
/// effect on `queue` in the order of the call among its lists.
pub(crate) fn map(queue: &ID3D12CommandQueue, buffer: &ID3D12Resource, first: u32, count: u32, heap: Option<(&ID3D12Heap, u32)>) {
    let at = D3D12_TILED_RESOURCE_COORDINATE { X: first, Y: 0, Z: 0, Subresource: 0 };
    let size = D3D12_TILE_REGION_SIZE { NumTiles: count, ..Default::default() };
    let flags = if heap.is_some() { D3D12_TILE_RANGE_FLAG_NONE } else { D3D12_TILE_RANGE_FLAG_NULL };
    let start = heap.map_or(0, |h| h.1);
    // SAFETY: a live reserved buffer and a live heap; one region of
    // `count` tiles and one range of as many, whose arrays are these
    // locals.
    unsafe {
        queue.UpdateTileMappings(
            buffer,
            1,
            Some(&raw const at),
            Some(&raw const size),
            heap.map(|h| h.0),
            1,
            Some(&raw const flags),
            Some(&raw const start),
            Some(&raw const count),
            D3D12_TILE_MAPPING_FLAG_NONE,
        );
    }
}

// The pool: heaps of the PC's memory whose tiles the windows are given.

/// Tiles in one heap of the pool: 4 MiB, as much as a window's cell. A
/// heap is the unit the PC's memory is taken and given back in.
const HEAP_TILES: u32 = 64;

/// One heap of the pool.
struct Heap {
    heap: ID3D12Heap,
    /// The buffer over all of it, which is what the CPU maps.
    _view: ID3D12Resource,
    /// Where its bytes are mapped.
    base: usize,
    /// A bit a tile: free.
    free: u64,
    /// It is being emptied to go back to the system ([`leaving`]): no tile
    /// of it is given any more.
    leaving: bool,
}

// SAFETY: D3D12 objects are free-threaded, and `base` is the address of a
// mapping that lives as long as `_view` does.
unsafe impl Send for Heap {}

/// The pool's heaps by place; a place is empty after its heap went back to
/// the system (a window names the heaps of its tiles by place).
static POOL: Mutex<Vec<Option<Heap>>> = Mutex::new(Vec::new());

/// Now: such windows alive, the bytes of title memory they are windows of,
/// the bytes of the pool's tiles they hold, the bytes of the pool's heaps.
/// Since the start: tiles given, calls of `UpdateTileMappings`, their
/// microseconds, tiles taken back because the title had nothing there any
/// more, windows given a heap of their own because shaders write them. Now:
/// the bytes of those heaps. Since the start: heaps made for the pool,
/// heaps given back, pages that got no tile because no heap could be had,
/// tiles moved out of heaps that were to go back.
pub(crate) static STATS: [AtomicU64; 14] = [const { AtomicU64::new(0) }; 14];
const WINDOWS: usize = 0;
const SPAN: usize = 1;
const HELD: usize = 2;
const POOLED: usize = 3;
const GIVEN: usize = 4;
const CALLS: usize = 5;
const CALL_US: usize = 6;
const TAKEN_BACK: usize = 7;
const WHOLE: usize = 8;
const OWN: usize = 9;
const HEAPS_MADE: usize = 10;
const HEAPS_GONE: usize = 11;
const REFUSED: usize = 12;
const MOVED: usize = 13;

/// What tiles are given with.
#[derive(Clone)]
pub(crate) struct Gear {
    pub(crate) device: ID3D12Device,
    /// The queue the lists that read the windows run on: a tile is given,
    /// or taken away, in order with them.
    pub(crate) queue: ID3D12CommandQueue,
    /// Whether a window's range of card addresses is waited for until the
    /// card has it (`crate::host::mapped`; not on a device of a test's own).
    pub(crate) wait: bool,
}

/// Some tiles of one heap of the pool, one after the other: the heap, its
/// place, the first tile, how many, and where the first one's bytes are.
struct Run {
    heap: ID3D12Heap,
    place: u32,
    first: u32,
    count: u32,
    at: usize,
}

/// A new heap for the pool, every tile free. (Not waited for: the card
/// comes to a tile only through a window's addresses, once the queue has
/// named the tile there, and the system maps the heap before that.)
fn fresh(gear: &Gear) -> Option<Heap> {
    let made = (|| -> windows::core::Result<Heap> {
        let pool = heap(&gear.device, HEAP_TILES)?;
        let (view, base) = mapped(&gear.device, &pool, HEAP_TILES)?;
        Ok(Heap { heap: pool, _view: view, base: base as usize, free: u64::MAX, leaving: false })
    })();
    match made {
        Ok(heap) => {
            STATS[HEAPS_MADE].fetch_add(1, Relaxed);
            STATS[POOLED].fetch_add(u64::from(HEAP_TILES) * TILE, Relaxed);
            Some(heap)
        }
        Err(e) => {
            static SAID: AtomicU64 = AtomicU64::new(0);
            if SAID.fetch_add(1, Relaxed) < 8 {
                tracing::warn!(error = %e, "no heap for the windows' tiles: their pages read zeros until one can be had");
            }
            None
        }
    }
}

/// `count` tiles of the pool, in as many runs as it takes; fewer if no
/// heap could be made.
fn take(gear: &Gear, count: u32) -> Vec<Run> {
    let mut pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
    let mut runs = Vec::new();
    let mut left = count;
    while left > 0 {
        // The fullest heap that has a tile free and stays: the emptier ones
        // drain as their windows go.
        let fullest = pool
            .iter()
            .enumerate()
            .filter_map(|(place, h)| h.as_ref().filter(|h| h.free != 0 && !h.leaving).map(|h| (h.free.count_ones(), place)))
            .min();
        let place = match fullest {
            Some((_, place)) => place,
            None => {
                let Some(heap) = fresh(gear) else { break };
                match pool.iter().position(Option::is_none) {
                    Some(place) => {
                        pool[place] = Some(heap);
                        place
                    }
                    None => {
                        pool.push(Some(heap));
                        pool.len() - 1
                    }
                }
            }
        };
        let Some(h) = pool[place].as_mut() else { break };
        // Its lowest free tiles, a run at a time.
        while left > 0 && h.free != 0 {
            let first = h.free.trailing_zeros();
            let count = (h.free >> first).trailing_ones().min(left);
            h.free &= !(u64::MAX >> (64 - count) << first);
            runs.push(Run { heap: h.heap.clone(), place: place as u32, first, count, at: h.base + first as usize * TILE as usize });
            left -= count;
        }
    }
    STATS[HELD].fetch_add(u64::from(count - left) * TILE, Relaxed);
    runs
}

/// Lets the heaps of `pool` that have every tile free go back to the
/// system: those that are leaving, and of the others all but a heap's
/// worth of free tiles (no heap is made and given back in turns).
fn let_go(pool: &mut [Option<Heap>]) {
    let mut spare: u32 = pool.iter().flatten().filter(|h| h.free != u64::MAX && !h.leaving).map(|h| h.free.count_ones()).sum();
    for place in pool.iter_mut() {
        let Some(h) = place else { continue };
        if h.free != u64::MAX {
            continue;
        }
        if h.leaving || spare >= HEAP_TILES {
            *place = None;
            STATS[HEAPS_GONE].fetch_add(1, Relaxed);
            STATS[POOLED].fetch_sub(u64::from(HEAP_TILES) * TILE, Relaxed);
        } else {
            spare += HEAP_TILES;
        }
    }
}

/// Gives tiles (place, tile) back to the pool.
fn give_back(tiles: &[(u32, u32)]) {
    if tiles.is_empty() {
        return;
    }
    let mut pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
    for &(place, tile) in tiles {
        if let Some(Some(h)) = pool.get_mut(place as usize) {
            h.free |= 1 << tile;
        }
    }
    STATS[HELD].fetch_sub(tiles.len() as u64 * TILE, Relaxed);
    let_go(&mut pool);
}

/// The heaps of the pool that are to go back to the system, by place, for
/// the windows to move their tiles out of ([`Tiles::leave`]); none while
/// the pool has few tiles free.
///
/// Windows go, and pages lose their tiles, here and there in every heap:
/// luisd's run 101 had 1,336 MB of heaps for 852 MB of tiles after 170
/// windows went. A heap goes back only whole, so the emptiest heaps are
/// emptied into the free tiles of the others: as many heaps as the free
/// tiles above an allowance (a sixteenth of the tiles held, a heap at
/// least) come to.
pub(crate) fn leaving() -> Vec<u32> {
    let mut pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut free, mut used) = (0u32, 0u32);
    for h in pool.iter().flatten().filter(|h| !h.leaving) {
        free += h.free.count_ones();
        used += HEAP_TILES - h.free.count_ones();
    }
    // What the heaps already leaving still hold moves into the others too.
    let coming: u32 = pool.iter().flatten().filter(|h| h.leaving).map(|h| HEAP_TILES - h.free.count_ones()).sum();
    let more = more_to_leave(free, used, coming);
    if more > 0 {
        // The emptiest first: the fewest tiles to move for a heap.
        let mut stay: Vec<(u32, usize)> =
            pool.iter().enumerate().filter_map(|(place, h)| h.as_ref().filter(|h| !h.leaving).map(|h| (HEAP_TILES - h.free.count_ones(), place))).collect();
        stay.sort_unstable();
        for &(_, place) in stay.iter().take(more) {
            if let Some(h) = pool[place].as_mut() {
                h.leaving = true;
            }
        }
        let_go(&mut pool);
    }
    pool.iter().enumerate().filter(|(_, h)| h.as_ref().is_some_and(|h| h.leaving)).map(|(place, _)| place as u32).collect()
}

/// How many more heaps are to leave the pool, when the heaps that stay
/// have `free` tiles free and `used` in use, and those already leaving
/// still hold `coming` tiles, which move into the others: as many as the
/// free tiles left over come to, above an allowance of a sixteenth of the
/// tiles in use and a heap at least. (A heap that leaves takes its own free
/// tiles with it and fills as many of the others with what it held: 64
/// free tiles fewer, whatever it held.)
fn more_to_leave(free: u32, used: u32, coming: u32) -> usize {
    let allowance = ((used + coming) / 16).max(HEAP_TILES);
    (free.saturating_sub(coming + allowance) / HEAP_TILES) as usize
}

/// Tiles on their way back to the pool: given back when this is dropped.
struct Returned(Vec<(u32, u32)>);

impl Drop for Returned {
    fn drop(&mut self) {
        give_back(&self.0);
    }
}

/// Names tiles of `window` in one call: for each piece (first page, first
/// tile, tiles), that many pages get that many tiles of `heap`, or none
/// (they read zeros) without a heap. Takes effect on `queue` in the order
/// of the call among its lists.
fn update(queue: &ID3D12CommandQueue, window: &ID3D12Resource, heap: Option<&ID3D12Heap>, pieces: &[(u32, u32, u32)]) {
    if pieces.is_empty() {
        return;
    }
    let at: Vec<D3D12_TILED_RESOURCE_COORDINATE> =
        pieces.iter().map(|p| D3D12_TILED_RESOURCE_COORDINATE { X: p.0, Y: 0, Z: 0, Subresource: 0 }).collect();
    let sizes: Vec<D3D12_TILE_REGION_SIZE> = pieces.iter().map(|p| D3D12_TILE_REGION_SIZE { NumTiles: p.2, ..Default::default() }).collect();
    let flags = vec![if heap.is_some() { D3D12_TILE_RANGE_FLAG_NONE } else { D3D12_TILE_RANGE_FLAG_NULL }; pieces.len()];
    let starts: Vec<u32> = pieces.iter().map(|p| p.1).collect();
    let counts: Vec<u32> = pieces.iter().map(|p| p.2).collect();
    let began = std::time::Instant::now();
    // SAFETY: a live reserved buffer and a live heap; as many regions as
    // ranges, each range of its region's tiles, in arrays of that length
    // that live through the call.
    unsafe {
        queue.UpdateTileMappings(
            window,
            pieces.len() as u32,
            Some(at.as_ptr()),
            Some(sizes.as_ptr()),
            heap,
            pieces.len() as u32,
            Some(flags.as_ptr()),
            Some(starts.as_ptr()),
            Some(counts.as_ptr()),
            D3D12_TILE_MAPPING_FLAG_NONE,
        );
    }
    STATS[CALLS].fetch_add(1, Relaxed);
    STATS[CALL_US].fetch_add(began.elapsed().as_micros() as u64, Relaxed);
}

/// Whether every byte of `bytes` is zero.
pub(crate) fn all_zero(bytes: &[u8]) -> bool {
    // SAFETY: any eight bytes are a word.
    let (head, words, tail) = unsafe { bytes.align_to::<u64>() };
    head.iter().all(|&b| b == 0) && tail.iter().all(|&b| b == 0) && words.chunks(8).all(|some| some.iter().fold(0, |all, &word| all | word) == 0)
}

/// No tile of the pool.
const NONE: u32 = u32::MAX;

/// How long a page whose title memory was found gone keeps its tile, in
/// milliseconds: the title unmaps a page and maps another in its place all
/// the time while it streams (run 101, taking tiles away at once: 18,842
/// taken back for 35,975 given in 100 s, each a call to the queue, and each
/// tile given again a moment later another).
const GRACE_MS: u64 = 3000;

/// The tiles of one window.
pub(crate) struct Tiles {
    gear: Gear,
    /// By 64 KiB page of the window: where its tile's bytes are (0: the
    /// page has no tile).
    at: Box<[AtomicUsize]>,
    /// Held by whoever changes `at`.
    held: Mutex<Held>,
    /// Whether tiles were given that the card has not been told of yet
    /// ([`Tiles::settle`]).
    unsettled: AtomicBool,
    /// Whether pages wait to lose their tiles ([`Tiles::wane`]).
    waning: AtomicBool,
    /// By page, a bit each: the title showed the page in a view of its
    /// pages when the tile was given ([`Tiles::look`] asks about those).
    views: Box<[AtomicU64]>,
}

/// The pieces (first page, first tile, tiles) of one heap's tiles, with the
/// heap and its place.
type Pieces = (u32, ID3D12Heap, Vec<(u32, u32, u32)>);

struct Held {
    /// By page: the pool's heap (its place, times [`HEAP_TILES`]) plus the
    /// tile; [`NONE`] for a page without a tile, or with one of `own`.
    places: Box<[u32]>,
    /// A heap of the window's own that every page has a tile of, in order
    /// ([`Tiles::whole`]), and the buffer it is mapped with.
    own: Option<(ID3D12Heap, ID3D12Resource)>,
    /// Tiles given that the card has not been told of yet, by heap.
    unnamed: Vec<Pieces>,
    /// Pages that were to get a tile and got none, for want of a heap
    /// ([`Tiles::refused`]).
    refused: Vec<usize>,
    /// Pages whose title memory was found gone, when (`host::now_ms`), and
    /// whether by the title's views alone ([`Tiles::look`]: the tile still
    /// holds what the page held) and not by a copy that found nothing
    /// (the tile holds zeros).
    gone: Vec<(u32, u64, bool)>,
}

/// Notes that tile `tile` of the heap at `place` is page `page`'s, with the
/// pieces of that heap.
fn piece(pieces: &mut Vec<Pieces>, run: &Run, page: u32, tile: u32) {
    let at = match pieces.iter().position(|p| p.0 == run.place) {
        Some(at) => at,
        None => {
            pieces.push((run.place, run.heap.clone(), Vec::new()));
            pieces.len() - 1
        }
    };
    match pieces[at].2.last_mut() {
        Some((first, from, n)) if *first + *n == page && *from + *n == tile => *n += 1,
        _ => pieces[at].2.push((page, tile, 1)),
    }
}

impl Tiles {
    /// For a window of `bytes` bytes, no page of which has a tile yet.
    pub(crate) fn new(gear: Gear, bytes: u64) -> Tiles {
        let pages = bytes.div_ceil(TILE) as usize;
        STATS[WINDOWS].fetch_add(1, Relaxed);
        STATS[SPAN].fetch_add(pages as u64 * TILE, Relaxed);
        Tiles {
            gear,
            at: (0..pages).map(|_| AtomicUsize::new(0)).collect(),
            held: Mutex::new(Held { places: vec![NONE; pages].into(), own: None, unnamed: Vec::new(), refused: Vec::new(), gone: Vec::new() }),
            unsettled: AtomicBool::new(false),
            waning: AtomicBool::new(false),
            views: (0..pages.div_ceil(64)).map(|_| AtomicU64::new(0)).collect(),
        }
    }

    /// Where the bytes of page `page` are, if it has a tile.
    pub(crate) fn at(&self, page: usize) -> Option<*mut u8> {
        match self.at.get(page)?.load(Acquire) {
            0 => None,
            at => Some(at as *mut u8),
        }
    }

    /// Gives a tile to each of `pages` (in order) that has none. What the
    /// tiles hold is whatever their last owner left: the caller writes all
    /// of each. The card is told with [`Tiles::settle`], which must come
    /// before the lists that are to read the pages. `shown` says whether
    /// the title shows a page in a view of its pages now. The pages that
    /// got a tile (fewer than had none if no heap could be had).
    pub(crate) fn give(&self, pages: &[usize], shown: impl Fn(usize) -> bool) -> Vec<usize> {
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        let want: Vec<usize> = pages.iter().copied().filter(|&page| self.at.get(page).is_some_and(|at| at.load(Relaxed) == 0)).collect();
        if want.is_empty() || held.own.is_some() {
            return Vec::new();
        }
        let runs = take(&self.gear, want.len() as u32);
        let mut given = Vec::with_capacity(want.len());
        let mut next = want.iter().copied();
        for run in &runs {
            for k in 0..run.count {
                let Some(page) = next.next() else { break };
                piece(&mut held.unnamed, run, page as u32, run.first + k);
                held.places[page] = run.place * HEAP_TILES + run.first + k;
                self.at[page].store(run.at + k as usize * TILE as usize, Release);
                let bit = 1u64 << (page % 64);
                if shown(page) {
                    self.views[page / 64].fetch_or(bit, Relaxed);
                } else {
                    self.views[page / 64].fetch_and(!bit, Relaxed);
                }
                given.push(page);
            }
        }
        self.unsettled.store(true, Release);
        STATS[GIVEN].fetch_add(given.len() as u64, Relaxed);
        if given.len() < want.len() {
            // No heap could be had: these read zeros until they are copied
            // again, which whoever looks after the window sees to
            // ([`Tiles::refused`]).
            STATS[REFUSED].fetch_add((want.len() - given.len()) as u64, Relaxed);
            held.refused.extend(next);
        }
        given
    }

    /// The pages that were to get a tile since the last call and got none
    /// because no heap could be had: their bytes are in no tile, so the
    /// copy must take them again (`Shadow::forget`).
    pub(crate) fn refused(&self) -> Vec<usize> {
        std::mem::take(&mut self.held.lock().unwrap_or_else(|e| e.into_inner()).refused)
    }

    /// How many pages got no tile for want of a heap, since the start.
    pub(crate) fn refused_so_far() -> u64 {
        STATS[REFUSED].load(Relaxed)
    }

    /// Tells the card of the tiles given since the last time, in order
    /// with the lists of the queue: one call for each heap they are of.
    pub(crate) fn settle(&self, window: &ID3D12Resource) {
        if !self.unsettled.swap(false, AcqRel) {
            return;
        }
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        for (_, heap, pieces) in held.unnamed.drain(..) {
            update(&self.gear.queue, window, Some(&heap), &pieces);
        }
    }

    /// The title has nothing left where page `page` was copied from: its
    /// tile, which holds zeros now, is taken away if it still holds zeros
    /// a while later ([`Tiles::wane`]).
    pub(crate) fn gone(&self, page: usize) {
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        if held.places.get(page).is_none_or(|&place| place == NONE) || held.gone.iter().any(|g| g.0 == page as u32) {
            return;
        }
        held.gone.push((page as u32, crate::host::now_ms(), false));
        self.waning.store(true, Release);
    }

    /// Looks at the pages that have a tile and were a view of the title's
    /// pages when they got it: one the title shows no more (`shown` says)
    /// is noted gone, to lose its tile a while later ([`Tiles::wane`]).
    ///
    /// The title unmaps pages of its pool as it streams the world, and
    /// nothing copies a page again that no list asks for: its tile kept the
    /// bytes the title had there, for as long as the window lived (luisd's
    /// run 104: 121 MB of 670 in tiles over pages unmapped, half of them
    /// for more than two minutes).
    pub(crate) fn look(&self, now: u64, shown: impl Fn(usize) -> bool) {
        let mut found: Vec<u32> = Vec::new();
        for (word, views) in self.views.iter().enumerate() {
            let mut bits = views.load(Relaxed);
            while bits != 0 {
                let page = word * 64 + bits.trailing_zeros() as usize;
                bits &= bits - 1;
                if self.at.get(page).is_some_and(|at| at.load(Relaxed) != 0) && !shown(page) {
                    found.push(page as u32);
                }
            }
        }
        if found.is_empty() {
            return;
        }
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        if held.own.is_some() {
            return;
        }
        for page in found {
            if held.places[page as usize] != NONE && !held.gone.iter().any(|g| g.0 == page) {
                held.gone.push((page, now, true));
                self.waning.store(true, Release);
            }
        }
    }

    /// Takes away the tiles of the pages found gone ([`Tiles::gone`],
    /// [`Tiles::look`]) more than [`GRACE_MS`] before `now` that are gone
    /// still: those a copy found empty if their tile holds zeros still,
    /// those the title's views said if it shows them no more (`shown`).
    /// They read zeros from then on, as what the title does not have, and
    /// the tiles go back to the pool once the lists in the air, which may
    /// still read them, have landed. The pages that lost a tile of the
    /// second kind, whose bytes went with it. Call while nothing copies
    /// into the window.
    pub(crate) fn wane(&self, window: &ID3D12Resource, now: u64, shown: impl Fn(usize) -> bool) -> Vec<usize> {
        if !self.waning.load(Acquire) {
            return Vec::new();
        }
        self.settle(window);
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        let (mut pieces, mut back): (Vec<(u32, u32, u32)>, Vec<(u32, u32)>) = (Vec::new(), Vec::new());
        let mut gone = std::mem::take(&mut held.gone);
        let mut forgotten = Vec::new();
        gone.sort_unstable();
        gone.retain(|&(page, when, by_views)| {
            if now < when + GRACE_MS {
                return true;
            }
            let place = held.places[page as usize];
            let tile = self.at[page as usize].load(Relaxed);
            let still = if by_views {
                !shown(page as usize)
            } else {
                // SAFETY: the page's tile, 64 KiB, which nothing writes now.
                tile != 0 && all_zero(unsafe { std::slice::from_raw_parts(tile as *const u8, TILE as usize) })
            };
            if place != NONE && tile != 0 && still {
                if by_views {
                    forgotten.push(page as usize);
                }
                self.at[page as usize].store(0, Release);
                held.places[page as usize] = NONE;
                back.push((place / HEAP_TILES, place % HEAP_TILES));
                match pieces.last_mut() {
                    Some((first, _, n)) if *first + *n == page => *n += 1,
                    _ => pieces.push((page, 0, 1)),
                }
            }
            false
        });
        self.waning.store(!gone.is_empty(), Release);
        held.gone = gone;
        if !back.is_empty() {
            update(&self.gear.queue, window, None, &pieces);
            STATS[TAKEN_BACK].fetch_add(back.len() as u64, Relaxed);
            crate::host::retire(Returned(back));
        }
        forgotten
    }

    /// Moves at most `most` of the window's tiles out of the heaps at
    /// `leaving` (in order) into tiles of the heaps that stay, bytes and
    /// all, and counts them off `most`. The old tiles go back to the pool
    /// once the lists in the air have landed. Call while nothing copies
    /// into the window.
    pub(crate) fn leave(&self, window: &ID3D12Resource, leaving: &[u32], most: &mut u32) {
        if *most == 0 {
            return;
        }
        self.settle(window);
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        if held.own.is_some() {
            return;
        }
        let pages: Vec<usize> = (0..held.places.len())
            .filter(|&page| held.places[page] != NONE && leaving.binary_search(&(held.places[page] / HEAP_TILES)).is_ok())
            .take(*most as usize)
            .collect();
        if pages.is_empty() {
            return;
        }
        let runs = take(&self.gear, pages.len() as u32);
        let (mut pieces, mut back): (Vec<Pieces>, Vec<(u32, u32)>) = (Vec::new(), Vec::new());
        let mut next = pages.iter().copied();
        for run in &runs {
            for k in 0..run.count {
                let Some(page) = next.next() else { break };
                let (from, to) = (self.at[page].load(Relaxed), run.at + k as usize * TILE as usize);
                // SAFETY: two tiles, 64 KiB each, apart; nothing writes
                // the page's now.
                unsafe { std::ptr::copy_nonoverlapping(from as *const u8, to as *mut u8, TILE as usize) };
                piece(&mut pieces, run, page as u32, run.first + k);
                let old = std::mem::replace(&mut held.places[page], run.place * HEAP_TILES + run.first + k);
                back.push((old / HEAP_TILES, old % HEAP_TILES));
                self.at[page].store(to, Release);
            }
        }
        for (_, heap, pieces) in &pieces {
            update(&self.gear.queue, window, Some(heap), pieces);
        }
        *most = most.saturating_sub(back.len() as u32);
        STATS[MOVED].fetch_add(back.len() as u64, Relaxed);
        crate::host::retire(Returned(back));
    }

    /// A tile for every page, of one heap of the window's own and in
    /// order, so that the window's bytes lie one after the other where the
    /// CPU maps them: their address. What the pages held goes with them,
    /// and the pool's tiles go back once the lists in the air have landed.
    /// For a window shaders write: what finds their writes compares and
    /// copies whole ranges of the window. Call while nothing copies into
    /// the window.
    pub(crate) fn whole(&self, window: &ID3D12Resource) -> Option<*mut u8> {
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        if held.own.is_some() {
            return self.at(0);
        }
        let pages = self.at.len();
        let made = (|| -> windows::core::Result<(ID3D12Heap, ID3D12Resource, *mut u8)> {
            let own = heap(&self.gear.device, pages as u32)?;
            let (view, base) = mapped(&self.gear.device, &own, pages as u32)?;
            Ok((own, view, base))
        })();
        let (own, view, base) = match made {
            Ok(made) => made,
            Err(e) => {
                tracing::warn!(error = %e, pages, "no heap of its own for a window shaders write: their writes are not found");
                return None;
            }
        };
        let k = TILE as usize;
        let mut back = Vec::new();
        for page in 0..pages {
            // SAFETY: the new heap's mapping holds `pages` tiles; a page's
            // tile holds one, and nothing writes either meanwhile (the
            // caller's word).
            unsafe {
                match self.at[page].load(Relaxed) {
                    0 => std::ptr::write_bytes(base.add(page * k), 0, k),
                    from => std::ptr::copy_nonoverlapping(from as *const u8, base.add(page * k), k),
                }
            }
            let place = std::mem::replace(&mut held.places[page], NONE);
            if place != NONE {
                back.push((place / HEAP_TILES, place % HEAP_TILES));
            }
        }
        // (All of them are named anew.)
        held.unnamed.clear();
        held.gone.clear();
        self.unsettled.store(false, Release);
        self.waning.store(false, Release);
        update(&self.gear.queue, window, Some(&own), &[(0, 0, pages as u32)]);
        for page in 0..pages {
            self.at[page].store(base as usize + page * k, Release);
        }
        held.own = Some((own, view));
        STATS[WHOLE].fetch_add(1, Relaxed);
        STATS[OWN].fetch_add(pages as u64 * TILE, Relaxed);
        if !back.is_empty() {
            crate::host::retire(Returned(back));
        }
        Some(base)
    }

    /// Reads page `page`'s bytes with `read`, if it has a tile, while
    /// nothing takes the tile away.
    #[cfg_attr(not(any(test, feature = "diagnostics")), allow(dead_code))]
    pub(crate) fn with<T>(&self, page: usize, read: impl FnOnce(&[u8]) -> T) -> Option<T> {
        let _held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        let at = self.at(page)?;
        // SAFETY: a tile's bytes, which stay the page's while the lock is
        // held. Whoever copies into the page may be writing them: what is
        // read is looked at, not used.
        Some(read(unsafe { std::slice::from_raw_parts(at.cast_const(), TILE as usize) }))
    }
}

impl Drop for Tiles {
    fn drop(&mut self) {
        let pages = self.at.len() as u64;
        let held = self.held.get_mut().unwrap_or_else(|e| e.into_inner());
        let back: Vec<(u32, u32)> =
            held.places.iter().filter(|&&place| place != NONE).map(|&place| (place / HEAP_TILES, place % HEAP_TILES)).collect();
        // (The window went when no list could read it any more.)
        give_back(&back);
        if held.own.is_some() {
            STATS[OWN].fetch_sub(pages * TILE, Relaxed);
        }
        STATS[WINDOWS].fetch_sub(1, Relaxed);
        STATS[SPAN].fetch_sub(pages * TILE, Relaxed);
    }
}

/// Whether there are windows with memory page by page.
pub(crate) fn any() -> bool {
    STATS[WINDOWS].load(Relaxed) != 0
}

/// The most tiles moved out of heaps that are to go back, for each tenth
/// of a second since the last time (`crate::shadow::tidy`): 3 MB, a third
/// of a millisecond of copying and a few calls to the queue.
pub(crate) const MOVES: u32 = 48;

/// Whether windows are made without memory: the card can
/// ([`probe`], run once, when the first window is asked for) and nothing
/// says otherwise. `VICTORY_WINDOW_SPARSE=0`: every window a buffer of its
/// whole cell in the PC's memory, as before. Not while a frame may be
/// recorded (`VICTORY_RECORD`: the recording does not know tiles).
pub(crate) fn on() -> bool {
    // 0: not asked yet; 1: no; 2: yes.
    static ON: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
    static ASKING: Mutex<()> = Mutex::new(());
    match ON.load(Relaxed) {
        1 => return false,
        2 => return true,
        _ => {}
    }
    let _one = ASKING.lock().unwrap_or_else(|e| e.into_inner());
    match ON.load(Relaxed) {
        1 => return false,
        2 => return true,
        _ => {}
    }
    // (Without a host nothing is made at all: asked again next time.)
    let Some(host) = crate::host::host() else {
        return false;
    };
    let on = if std::env::var_os("VICTORY_WINDOW_SPARSE").is_some_and(|v| v == "0") {
        tracing::info!("windows of title memory outside buffers are a buffer of their whole cell each (VICTORY_WINDOW_SPARSE=0)");
        false
    } else if std::env::var_os("VICTORY_RECORD").is_some() {
        tracing::info!("windows of title memory outside buffers are a buffer of their whole cell each while a frame may be recorded (VICTORY_RECORD)");
        false
    } else {
        let began = std::time::Instant::now();
        let probe = probe(&host.device, &|| host.video_memory(), 0);
        for line in &probe.lines {
            tracing::info!("sparse windows probe: {line}");
        }
        tracing::info!(
            on = probe.ok(),
            ms = began.elapsed().as_millis() as u64,
            "windows of title memory outside buffers take the PC's memory page by page, where the title has some (VICTORY_WINDOW_SPARSE=0: a whole cell each, as before)"
        );
        probe.ok()
    };
    ON.store(if on { 2 } else { 1 }, Relaxed);
    on
}

/// The account of the windows with memory page by page, every half minute
/// while there are any (called once a second by the thread that submits,
/// `host::sweep`), and with every memory line of a build with diagnostics.
pub(crate) fn tick() {
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = crate::host::now_ms();
    let last = LAST.load(Relaxed);
    if now < last + 30_000 || LAST.compare_exchange(last, now, Relaxed, Relaxed).is_err() {
        return;
    }
    say();
}

/// [`tick`]'s line, now.
pub(crate) fn say() {
    let s: Vec<u64> = STATS.iter().map(|s| s.load(Relaxed)).collect();
    if s[WINDOWS] == 0 && s[GIVEN] == 0 {
        return;
    }
    let mb = |bytes: u64| bytes >> 20;
    tracing::info!(
        "windows page by page: {} windows of {} MB of title memory hold {} MB of the PC's memory in tiles, and {} MB in heaps of their own \
         (shaders write them); the tiles' heaps are {} MB ({} made, {} given back); since the start {} tiles given, {} taken back, \
         {} moved out of heaps that went back, {} pages left without one for want of a heap, {} windows given a heap of their own, \
         {} calls of UpdateTileMappings in {} ms",
        s[WINDOWS],
        mb(s[SPAN]),
        mb(s[HELD]),
        mb(s[OWN]),
        mb(s[POOLED]),
        s[HEAPS_MADE],
        s[HEAPS_GONE],
        s[GIVEN],
        s[TAKEN_BACK],
        s[MOVED],
        s[REFUSED],
        s[WHOLE],
        s[CALLS],
        s[CALL_US] / 1000
    );
}

/// What tiles are given with on the host's device.
pub(crate) fn gear() -> Option<Gear> {
    let host = crate::host::host()?;
    Some(Gear { device: host.device.clone(), queue: host.queue().clone(), wait: true })
}

/// What the probe found. The lines are the whole account; the flags are
/// what windows without memory need.
#[derive(Default)]
pub(crate) struct Probe {
    pub(crate) lines: Vec<String>,
    /// The card says it reads zeros from tiles without memory and drops
    /// writes to them (tiled resources tier 2).
    pub(crate) tier: i32,
    /// A reserved buffer reads zeros as it is made, with no tile named.
    pub(crate) fresh: bool,
    /// A heap in the PC's memory that the CPU maps takes tiles of a
    /// reserved buffer, and the card reads through them what the CPU wrote,
    /// also what it wrote afterwards with no call in between.
    pub(crate) reads: bool,
    /// A tile without memory reads zeros, between two that have some.
    pub(crate) holes: bool,
    /// What the card writes through the reserved buffer (a copy, and a
    /// shader through unordered access) the CPU reads in the heap.
    pub(crate) writes: bool,
    /// A shader's store to a tile without memory is dropped, the device
    /// stays.
    pub(crate) dropped: bool,
    /// A tile taken away reads zeros again and its heap bytes are intact.
    pub(crate) taken_back: bool,
}

impl Probe {
    /// Whether windows without memory can be made on this card.
    pub(crate) fn ok(&self) -> bool {
        self.tier >= 2 && self.fresh && self.reads && self.holes && self.writes && self.dropped && self.taken_back
    }
}

fn pattern(len: usize, seed: u8) -> Vec<u8> {
    (0..len).map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed) | 1).collect()
}

/// Tries windows without memory on `device` with a queue of the probe's
/// own; `memory` gives the card's memory account (`Host::video_memory`)
/// where there is one. With `cost`, also what the calls cost and what the
/// memory accounts say of `cost` windows of 4 MiB made both ways.
pub(crate) fn probe(device: &ID3D12Device, memory: &dyn Fn() -> Option<[u64; 4]>, cost: u32) -> Probe {
    let mut p = Probe::default();
    let mut rig = match Rig::new(device) {
        Ok(rig) => rig,
        Err(e) => {
            p.lines.push(format!("no queue of its own: {e}"));
            return p;
        }
    };
    let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS::default();
    // SAFETY: a plain query that fills our structure.
    let _ = unsafe { device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS, (&raw mut options).cast(), size_of_val(&options) as u32) };
    p.tier = options.TiledResourcesTier.0;
    p.lines.push(format!(
        "the device: tiled resources tier {} (2 and up: tiles without memory read zeros), heap tier {}",
        p.tier, options.ResourceHeapTier.0
    ));
    const TILES: u32 = 64;
    let k = TILE as usize;
    let pool = heap(device, TILES);
    p.lines.push(format!("a heap of {} MiB in the PC's memory that the CPU maps (custom, write-back, pool L0, buffers only): {}", TILES / 16, hr(&pool)));
    let Ok(pool) = pool else { return p };
    let view = mapped(device, &pool, TILES);
    p.lines.push(format!("  one buffer placed over all of it and mapped: {}", hr(&view)));
    let Ok((_view, base)) = view else { return p };
    let window = reserved(device, u64::from(TILES) * TILE);
    p.lines.push(format!("a reserved buffer of 4 MiB (unordered access): {}", hr(&window)));
    let Ok(window) = window else { return p };
    // SAFETY: a live buffer.
    let gpu = unsafe { window.GetGPUVirtualAddress() };
    // As it is made, with no call for its tiles yet.
    let fresh = rig.fetch(&window, 3 * TILE, 2 * k);
    p.fresh = fresh.as_ref().is_ok_and(|got| got.iter().all(|&x| x == 0));
    p.lines.push(format!("  its card address: {gpu:#x}; read as it was made, before any tile was named, it gives zeros: {} ({})", p.fresh, hr(&fresh)));
    // The window's tile 5 on the heap's tile 0, its tiles 9 and 10 on the
    // heap's 2 and 3; all others without memory.
    map(&rig.queue, &window, 5, 1, Some((&pool, 0)));
    map(&rig.queue, &window, 9, 2, Some((&pool, 2)));
    let settled = rig.run(|_| {});
    p.lines.push(format!("  tiles given from the heap (UpdateTileMappings), the device afterwards: {}", hr(&settled)));
    if settled.is_err() {
        return p;
    }
    // SAFETY (the rest of the function): `base` maps the heap's `TILES`
    // tiles; every offset used lies inside it.
    unsafe {
        let (a, b) = (pattern(k, 7), pattern(2 * k, 99));
        std::ptr::copy_nonoverlapping(a.as_ptr(), base, k);
        std::ptr::copy_nonoverlapping(b.as_ptr(), base.add(2 * k), 2 * k);
        let first = rig.fetch(&window, 5 * TILE, k).is_ok_and(|got| got == a) && rig.fetch(&window, 9 * TILE, 2 * k).is_ok_and(|got| got == b);
        let a2 = pattern(k, 201);
        std::ptr::copy_nonoverlapping(a2.as_ptr(), base, k);
        let second = rig.fetch(&window, 5 * TILE, k).is_ok_and(|got| got == a2);
        p.reads = first && second;
        p.lines.push(format!("  the card reads through the window what the CPU wrote in the heap: {first}; and what it wrote afterwards, with no call in between: {second}"));
        // Tiles 4 to 11 in one read: zeros, tile 5, zeros, 9 and 10, zeros.
        let across = rig.fetch(&window, 4 * TILE, 8 * k);
        p.holes = across.as_ref().is_ok_and(|got| {
            got[..k].iter().all(|&x| x == 0)
                && got[k..2 * k] == a2[..]
                && got[2 * k..5 * k].iter().all(|&x| x == 0)
                && got[5 * k..7 * k] == b[..]
                && got[7 * k..].iter().all(|&x| x == 0)
        });
        p.lines.push(format!("  one read across tiles with and without memory gives zeros where there is none: {} ({})", p.holes, hr(&across)));
        // The card writes: a copy into tile 5, a shader's store there.
        let new: Vec<u8> = (0..4096).map(|i| (i as u8) ^ 0x5a).collect();
        let stored = rig.store(&window, 5 * TILE + 4096, &new);
        let copied = stored.is_ok() && std::slice::from_raw_parts(base.add(4096), 4096) == &new[..];
        base.cast::<[u32; 3]>().write([40, 2, 0]);
        let shaded = rig.shade(gpu + 5 * TILE);
        let shader = shaded.is_ok() && base.cast::<[u32; 3]>().read()[2] == 42;
        p.writes = copied && shader;
        p.lines.push(format!("  the CPU reads in the heap what the card wrote through the window: by a copy {copied} ({}); by a shader through unordered access {shader} ({})", hr(&stored), hr(&shaded)));
        // A shader loads from and stores to a tile without memory.
        let holed = rig.shade(gpu + 7 * TILE);
        let after = rig.fetch(&window, 7 * TILE, 64);
        p.dropped = holed.is_ok() && after.as_ref().is_ok_and(|got| got.iter().all(|&x| x == 0));
        p.lines.push(format!("  a shader's store to a tile without memory is dropped and the device stays: {} ({}, {})", p.dropped, hr(&holed), hr(&after)));
        // Tile 5 is taken away again.
        let kept = std::slice::from_raw_parts(base, k).to_vec();
        map(&rig.queue, &window, 5, 1, None);
        let gone = rig.fetch(&window, 5 * TILE, k);
        p.taken_back = gone.as_ref().is_ok_and(|got| got.iter().all(|&x| x == 0)) && std::slice::from_raw_parts(base, k) == &kept[..];
        p.lines.push(format!("  a tile taken away reads zeros again, its bytes in the heap as they were: {} ({})", p.taken_back, hr(&gone)));
        if cost > 0 {
            costs(&mut p, &mut rig, memory, cost);
        }
    }
    p.lines.push(format!(
        "VERDICT: windows without memory {}: tier {}, zeros as made {}, reads {}, holes read zeros {}, writes {}, stores to holes dropped {}, tiles taken back {}",
        if p.ok() { "can be made" } else { "CANNOT be made" },
        p.tier,
        p.fresh,
        p.reads,
        p.holes,
        p.writes,
        p.dropped,
        p.taken_back
    ));
    p
}

/// What the calls cost, and what `n` windows of 4 MiB take of the PC's
/// memory made as reserved buffers with four tiles each and as buffers of
/// today's kind.
unsafe fn costs(p: &mut Probe, rig: &mut Rig, memory: &dyn Fn() -> Option<[u64; 4]>, n: u32) {
    const TILES: u32 = 64;
    let shared = || memory().map_or(0, |m| m[3] >> 20);
    let available = || crate::host::available_physical_ram().map_or(0, |b| b >> 20);
    let device = rig.device.clone();
    let us = |from: std::time::Instant, calls: u32| from.elapsed().as_secs_f64() * 1e6 / f64::from(calls.max(1));
    // Reserved buffers, four tiles each from heaps of 16 MiB.
    let (set, account, free) = (working_set_mb(), shared(), available());
    let started = std::time::Instant::now();
    let windows: Vec<ID3D12Resource> = (0..n).filter_map(|_| reserved(&device, u64::from(TILES) * TILE).ok()).collect();
    let made = us(started, n);
    let per_heap = 256u32;
    let started = std::time::Instant::now();
    let heaps: Vec<(ID3D12Heap, ID3D12Resource, *mut u8)> = (0..(n * 4).div_ceil(per_heap))
        .filter_map(|_| {
            let pool = heap(&device, per_heap).ok()?;
            let (view, base) = mapped(&device, &pool, per_heap).ok()?;
            Some((pool, view, base))
        })
        .collect();
    let heaps_ms = started.elapsed().as_secs_f64() * 1000.0;
    let started = std::time::Instant::now();
    let mut calls = 0;
    for (i, window) in windows.iter().enumerate() {
        let tile = i as u32 * 4;
        let Some((pool, ..)) = heaps.get((tile / per_heap) as usize) else { break };
        // Four tiles apart in the window, as pages copied one by one.
        for j in 0..4 {
            map(&rig.queue, window, 3 + 16 * j, 1, Some((pool, tile % per_heap + j)));
            calls += 1;
        }
    }
    let mapped_us = us(started, calls);
    let settled = rig.run(|_| {});
    let settle_ms = started.elapsed().as_secs_f64() * 1000.0;
    p.lines.push(format!(
        "cost, {n} reserved windows of 4 MiB with four tiles each: made in {made:.0} us each; {} heaps of 16 MiB made and mapped in {heaps_ms:.1} ms; \
         {calls} calls of UpdateTileMappings of one tile, {mapped_us:.0} us each to return, {settle_ms:.1} ms until the queue had done them all ({}); \
         working set {set} -> {} MB; shared with the card {account} -> {} MB; the PC's available memory {free} -> {} MB",
        heaps.len(),
        hr(&settled),
        working_set_mb(),
        shared(),
        available()
    ));
    // One call for many tiles, and how fast the card reads through them.
    if let (Some(window), Some((pool, _, base))) = (windows.first(), heaps.first()) {
        let started = std::time::Instant::now();
        map(&rig.queue, window, 0, TILES, Some((pool, 0)));
        let one = us(started, 1);
        // SAFETY: the heap's first 64 tiles, mapped.
        unsafe { std::ptr::write_bytes(*base, 0x5a, (u64::from(TILES) * TILE) as usize) };
        let speed = rig.copy_ms(window, u64::from(TILES) * TILE);
        p.lines.push(format!(
            "cost, one call of UpdateTileMappings for all 64 tiles of a window: {one:.0} us; the card copies 4 MiB out through the window in {} ms",
            speed.as_ref().map_or_else(|e| format!("? ({e})"), |ms| format!("{ms:.2}"))
        ));
    }
    drop(windows);
    drop(heaps);
    let _ = rig.run(|_| {});
    // Today's kind: a committed buffer of 4 MiB each, mapped.
    let (set, account, free) = (working_set_mb(), shared(), available());
    let started = std::time::Instant::now();
    let today: Vec<(ID3D12Resource, *mut u8)> = (0..n)
        .filter_map(|_| {
            let heap = D3D12_HEAP_PROPERTIES {
                Type: D3D12_HEAP_TYPE_CUSTOM,
                CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
                MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
                ..Default::default()
            };
            let mut buffer: Option<ID3D12Resource> = None;
            let desc = buffer_desc(u64::from(TILES) * TILE, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
            // SAFETY: plain creation and mapping of a buffer the CPU can map.
            unsafe {
                device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut buffer).ok()?;
                let buffer = buffer?;
                let mut data = std::ptr::null_mut();
                buffer.Map(0, None, Some(&mut data)).ok()?;
                Some((buffer, data.cast()))
            }
        })
        .collect();
    let made = us(started, n);
    let settled = rig.run(|_| {});
    let speed = today.first().map(|(buffer, base)| {
        // SAFETY: the buffer's 4 MiB, mapped.
        unsafe { std::ptr::write_bytes(*base, 0x5a, (u64::from(TILES) * TILE) as usize) };
        rig.copy_ms(buffer, u64::from(TILES) * TILE)
    });
    p.lines.push(format!(
        "cost, for comparison, {n} windows of today's kind (a committed buffer of 4 MiB each, mapped): made in {made:.0} us each ({}); \
         working set {set} -> {} MB; shared with the card {account} -> {} MB; the PC's available memory {free} -> {} MB; the card copies 4 MiB out of one in {} ms",
        hr(&settled),
        working_set_mb(),
        shared(),
        available(),
        speed.map_or("?".to_owned(), |s| s.map_or_else(|e| format!("? ({e})"), |ms| format!("{ms:.2}")))
    ));
    drop(today);
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Dxgi::*;
    use windows::core::Interface;

    /// The first adapter that is a card, its device, and its memory account.
    fn card() -> Option<(ID3D12Device, IDXGIAdapter3)> {
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
        // SAFETY: plain DXGI queries and device creation.
        unsafe {
            let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).ok()?;
            let adapter: IDXGIAdapter = factory.EnumAdapters(0).ok()?;
            let desc = adapter.cast::<IDXGIAdapter1>().ok()?.GetDesc1().ok()?;
            if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
                return None;
            }
            let mut device: Option<ID3D12Device> = None;
            D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device).ok()?;
            Some((device?, adapter.cast().ok()?))
        }
    }

    /// The probe on the software adapter: the runtime's rules, which hold
    /// on every card.
    #[test]
    fn warp_windows_without_memory_read_their_tiles_and_zeros() {
        let _turn = crate::indirect::tests::warp_turn();
        let Some(device) = crate::inplace::tests::warp() else { return };
        let probe = probe(&device, &|| None, 0);
        for line in &probe.lines {
            eprintln!("sparse probe: {line}");
        }
        if probe.tier < 2 {
            return;
        }
        assert!(probe.ok(), "windows without memory on the software adapter");
    }

    /// A window's pages get tiles one by one, lose them, and get a heap of
    /// the window's own: the card reads through the window what the CPU
    /// writes at each page's address, and zeros where a page has none.
    #[test]
    fn warp_a_windows_pages_get_tiles_and_give_them_back() {
        let _turn = crate::indirect::tests::warp_turn();
        let Some(device) = crate::inplace::tests::warp() else { return };
        let mut rig = Rig::new(&device).unwrap();
        let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS::default();
        // SAFETY: a plain query that fills our structure.
        let _ = unsafe { device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS, (&raw mut options).cast(), size_of_val(&options) as u32) };
        if options.TiledResourcesTier.0 < 2 {
            return;
        }
        let k = TILE as usize;
        let window = reserved(&device, 8 * TILE).unwrap();
        let tiles = Tiles::new(Gear { device: device.clone(), queue: rig.queue.clone(), wait: false }, 8 * TILE);
        assert!((0..8).all(|page| tiles.at(page).is_none()));
        assert_eq!(tiles.give(&[2, 3, 5], |page| page == 5), [2, 3, 5]);
        // A page that has one keeps it; only the others are given.
        assert_eq!(tiles.give(&[3, 4], |_| false), [4]);
        // The card reads zeros until it is told.
        assert!(rig.fetch(&window, 0, 8 * k).unwrap().iter().all(|&b| b == 0));
        tiles.settle(&window);
        let fill = |page: usize, seed: u8| {
            let bytes = pattern(k, seed);
            // SAFETY: the page's tile, 64 KiB.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), tiles.at(page).unwrap(), k) };
            bytes
        };
        let (two, three, four, five) = (fill(2, 2), fill(3, 3), fill(4, 4), fill(5, 5));
        let all = rig.fetch(&window, 0, 8 * k).unwrap();
        let zeros = vec![0u8; k];
        let expected: Vec<&[u8]> = vec![&zeros, &zeros, &two, &three, &four, &five, &zeros, &zeros];
        for (page, want) in expected.iter().enumerate() {
            assert!(all[page * k..(page + 1) * k] == **want, "page {page}");
        }
        // A page found gone keeps its tile for a while, and loses it then
        // only if it holds zeros still: 3 does, 5 was written meanwhile.
        // SAFETY: the pages' tiles, 64 KiB each.
        unsafe { std::ptr::write_bytes(tiles.at(3).unwrap(), 0, k) };
        tiles.gone(3);
        tiles.gone(5);
        tiles.gone(6);
        let now = crate::host::now_ms();
        assert!(tiles.wane(&window, now, |_| true).is_empty());
        assert!(tiles.at(3).is_some(), "not yet");
        assert!(tiles.wane(&window, now + GRACE_MS + 1, |_| true).is_empty());
        assert!(tiles.at(3).is_none() && tiles.at(5).is_some());
        // Of the pages that were views of the title's pages when they got
        // their tile (5), one the title shows no more loses the tile a
        // while later, bytes and all, unless the title shows it again.
        tiles.look(now, |_| true);
        assert!(tiles.wane(&window, now + GRACE_MS + 1, |_| false).is_empty(), "nothing was noted");
        tiles.look(now, |_| false);
        assert!(tiles.wane(&window, now + GRACE_MS + 1, |_| true).is_empty(), "shown again");
        assert!(tiles.at(5).is_some() && tiles.at(2).is_some());
        let all = rig.fetch(&window, 2 * k as u64, 3 * k).unwrap();
        assert!(all[..k] == two[..] && all[k..2 * k] == zeros[..] && all[2 * k..] == four[..]);
        assert!(tiles.with(3, |_| ()).is_none() && tiles.with(4, |bytes| bytes == &four[..]) == Some(true));
        // Its tiles move out of a heap that is to go back, bytes and all.
        let places: Vec<u32> = [2usize, 4, 5].iter().map(|&page| tiles.held.lock().unwrap().places[page] / HEAP_TILES).collect();
        let mut leaving = places.clone();
        leaving.sort_unstable();
        leaving.dedup();
        for &place in &leaving {
            POOL.lock().unwrap()[place as usize].as_mut().unwrap().leaving = true;
        }
        let mut most = 2;
        tiles.leave(&window, &leaving, &mut most);
        assert_eq!(most, 0, "two at the most");
        let mut most = 8;
        tiles.leave(&window, &leaving, &mut most);
        assert_eq!(most, 7, "the third");
        for page in [2usize, 4, 5] {
            assert!(!leaving.contains(&(tiles.held.lock().unwrap().places[page] / HEAP_TILES)), "page {page} moved");
        }
        let all = rig.fetch(&window, 2 * k as u64, 4 * k).unwrap();
        assert!(all[..k] == two[..] && all[k..2 * k] == zeros[..] && all[2 * k..3 * k] == four[..] && all[3 * k..] == five[..]);
        // The page the title showed in a view, and shows no more.
        tiles.look(now, |_| false);
        assert_eq!(tiles.wane(&window, now + GRACE_MS + 1, |_| false), [5]);
        assert!(tiles.at(5).is_none() && tiles.at(2).is_some() && tiles.at(4).is_some());
        let all = rig.fetch(&window, 2 * k as u64, 4 * k).unwrap();
        assert!(all[..k] == two[..] && all[2 * k..3 * k] == four[..] && all[3 * k..] == zeros[..]);
        assert_eq!(tiles.give(&[5], |_| false), [5]);
        // SAFETY: the page's tile, 64 KiB.
        unsafe { std::ptr::copy_nonoverlapping(five.as_ptr(), tiles.at(5).unwrap(), k) };
        tiles.settle(&window);
        for &place in &leaving {
            if let Some(heap) = POOL.lock().unwrap()[place as usize].as_mut() {
                heap.leaving = false;
            }
        }
        // A heap of the window's own: every page has a tile, in order, and
        // holds what it held.
        let base = tiles.whole(&window).unwrap();
        assert_eq!(tiles.whole(&window), Some(base), "once");
        // SAFETY: the heap's mapping, eight tiles.
        let cpu = unsafe { std::slice::from_raw_parts_mut(base, 8 * k) };
        assert!(cpu[2 * k..3 * k] == two[..] && cpu[3 * k..4 * k] == zeros[..] && cpu[4 * k..5 * k] == four[..] && cpu[5 * k..6 * k] == five[..]);
        assert!(cpu[..2 * k].iter().all(|&b| b == 0) && cpu[6 * k..].iter().all(|&b| b == 0));
        assert!((0..8).all(|page| tiles.at(page) == Some(base.wrapping_add(page * k))));
        cpu[7 * k + 5] = 0x77;
        let all = rig.fetch(&window, 0, 8 * k).unwrap();
        assert!(all == *cpu, "the card reads the window's own heap");
        // What the card writes through the window is in the heap.
        rig.store(&window, 6 * k as u64 + 16, &[0xa5; 64]).unwrap();
        assert!(cpu[6 * k + 16..6 * k + 80] == [0xa5; 64]);
    }

    /// Heaps leave the pool while the free tiles are more than the
    /// allowance and a heap.
    #[test]
    fn heaps_leave_while_many_tiles_are_free() {
        // Nothing held: one heap's worth stays.
        assert_eq!(more_to_leave(0, 0, 0), 0);
        assert_eq!(more_to_leave(64, 0, 0), 0);
        assert_eq!(more_to_leave(128, 0, 0), 1);
        // 13,000 tiles in use (812 MB): 812 may be free; run 101's 7,700
        // free are 107 heaps too many.
        assert_eq!(more_to_leave(812, 13_000, 0), 0);
        assert_eq!(more_to_leave(812 + 63, 13_000, 0), 0);
        assert_eq!(more_to_leave(812 + 64, 13_000, 0), 1);
        assert_eq!(more_to_leave(7_700, 13_000, 0), 107);
        // What heaps already leaving still hold needs its room.
        assert_eq!(more_to_leave(1_000, 13_000, 200), 0);
        assert_eq!(more_to_leave(2_000, 13_000, 200), 15);
    }

    /// The pool gives tiles of its heaps, each to one taker, and takes them
    /// back.
    #[test]
    fn warp_the_pool_gives_tiles_of_its_fullest_heap() {
        let _turn = crate::indirect::tests::warp_turn();
        let Some(device) = crate::inplace::tests::warp() else { return };
        let Ok(rig) = Rig::new(&device) else { return };
        let gear = Gear { device: device.clone(), queue: rig.queue.clone(), wait: false };
        let runs = take(&gear, 70);
        let total: u32 = runs.iter().map(|run| run.count).sum();
        assert_eq!(total, 70);
        // Runs of one heap lie apart, and their addresses are their tiles'.
        for run in &runs {
            assert!(run.first + run.count <= HEAP_TILES);
            let pool = POOL.lock().unwrap();
            let heap = pool[run.place as usize].as_ref().unwrap();
            assert_eq!(run.at, heap.base + run.first as usize * TILE as usize);
            assert_eq!(heap.free >> run.first & 1, 0, "taken");
        }
        let back: Vec<(u32, u32)> = runs.iter().flat_map(|run| (0..run.count).map(move |i| (run.place, run.first + i))).collect();
        give_back(&back[..3]);
        // As many are taken again, each one free until then.
        let again = take(&gear, 3);
        assert_eq!(again.iter().map(|run| run.count).sum::<u32>(), 3);
        let tiles: Vec<(u32, u32)> = again.iter().flat_map(|run| (0..run.count).map(move |i| (run.place, run.first + i))).collect();
        {
            let pool = POOL.lock().unwrap();
            assert!(tiles.iter().all(|&(place, tile)| pool[place as usize].as_ref().unwrap().free >> tile & 1 == 0));
        }
        give_back(&tiles);
        give_back(&back[3..]);
    }

    /// The probe on this PC's card, with the costs:
    /// `cargo test -p victory-gpu --features diagnostics card_sparse_probe -- --ignored --nocapture`.
    #[test]
    #[ignore = "opens the PC's card and takes some hundreds of MB for a moment"]
    fn card_sparse_probe() {
        let Some((device, adapter)) = card() else {
            eprintln!("no card here");
            return;
        };
        let memory = || {
            let mut own = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
            let mut shared = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
            // SAFETY: plain queries that fill our structures.
            unsafe {
                adapter.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut own).ok()?;
                adapter.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL, &mut shared).ok()?;
            }
            Some([own.Budget, own.CurrentUsage, shared.Budget, shared.CurrentUsage])
        };
        let n = std::env::var("VICTORY_SPARSE_PROBE_N").ok().and_then(|v| v.parse().ok()).unwrap_or(64);
        let probe = probe(&device, &memory, n);
        for line in &probe.lines {
            eprintln!("sparse probe: {line}");
        }
        assert!(probe.ok(), "windows without memory on this card");
    }
}
