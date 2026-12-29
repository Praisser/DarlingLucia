//! The title's alias pool on the host: its resources' host copies share
//! memory where the title has them share physical pages.
//!
//! The title's render targets, the other textures its passes write and its
//! pass-lifetime buffers lie in one reservation, the alias pool, whose
//! address pages show few physical pages: resources whose passes do not
//! overlap are given the same pages.
//! A drive as a Series S had 1,739 MiB of addresses over 360 MiB of pages.
//! A host copy of memory of its own for each resource holds what the
//! addresses come to, not what the pages do: 1,072 MiB for the 530
//! resources used in one run, 1,645 for all 644.
//!
//! Here the pool's resources are placed in one heap, and two of them
//! overlap in it only if the title has them share a physical page. That
//! restriction is what makes the title's own records enough: the title
//! takes a resource into use by a barrier from the undefined layout, with
//! the discard flag or a clear behind it for a texture, and at that barrier
//! puts every resource that shares a page with it back to undefined
//! (`crate::barriers` passes them unchanged), which is what D3D12 asks of
//! resources that share memory. Two resources the title does not have
//! share get no such barriers between them, however far apart their passes
//! are, so they never overlap here. The title's pages cannot be followed
//! page by page: it gives a resource pages that are not next to each
//! other, and a placed resource is one range of its heap. So the layer
//! packs them itself under the restriction, which came to 387 MiB for
//! those 530 resources and 476 for the 644.
//!
//! **The members** are the title's objects at addresses in the pool
//! ([`member`], at `crate::resource` `create_at_address`; [`gone`] at their
//! end). The title places the pool and creates every object of it before
//! any is used, at start-up and again at a frame reset, where it frees the
//! reservation and takes a new one.
//!
//! **The layout** of a reservation is made at the first host copy asked
//! for in it ([`texture`], [`buffer`]): each member's size and alignment
//! from the device, the physical pages under it from `larp_hle`
//! (`crate::regions::pool_pages`), the members packed largest first at the
//! lowest offset where everything they would overlap shares a page with
//! them, and a heap of what that comes to. A host whose heaps hold one kind
//! of resource gets a heap for targets, one for other textures and one for
//! buffers. A member made after the layout, or whose description is not
//! the one laid out, gets memory of its own as before (counted).
//!
//! A placed resource holds its heap (private data), so a layout whose
//! reservation the title freed is dropped here and its heap goes with the
//! last resource in it.
//!
//! Sharing is for a card that has no room for a host copy each
//! (`crate::cardmem::share_pool`); with room, nothing here is used.
//!
//! Lock order: [`STATE`] is taken under a texture's own lock
//! (`crate::resource` `hosted`); a buffer's copy asks for its place with no
//! lock of `crate::shadow`'s held. Under it only the reservations' lock
//! (`crate::regions`) is taken, and `larp_hle`'s table of pages is
//! asked without waiting for it. A place is fixed per member and nothing
//! is reserved by asking: a copy made and let go unused (another thread's
//! was stored first) leaves nothing behind.

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D12::{
    D3D12_FEATURE_D3D12_OPTIONS, D3D12_FEATURE_DATA_D3D12_OPTIONS, D3D12_HEAP_DESC, D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
    D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES, D3D12_HEAP_FLAG_ALLOW_ONLY_RT_DS_TEXTURES,
    D3D12_HEAP_FLAG_CREATE_NOT_ZEROED, D3D12_HEAP_FLAG_NONE, D3D12_HEAP_FLAGS, D3D12_HEAP_PROPERTIES,
    D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_BUFFER, D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL,
    D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, D3D12_RESOURCE_HEAP_TIER_2, ID3D12Heap, ID3D12Resource,
};

const PAGE: usize = 64 << 10;
/// Maximum target size per placed alias-pool `ID3D12Heap` (512 MiB) when
/// demand paging is disabled (`LARP_ALIAS_DEMAND_PAGE=0`).
const MAX_ALIAS_HEAP_BYTES: u64 = 512 << 20;
/// Demand-paged alias chunk target (`16 MiB`, `LARP_ALIAS_DEMAND_PAGE=1`,
/// default ON): splits non-overlapping alias bands into 16 MiB chunks and
/// allocates each chunk's `ID3D12Heap` lazily on first actual resource placement,
/// avoiding up-front VRAM allocation for declared-but-unused alias members.
const DEMAND_CHUNK_BYTES: u64 = 16 << 20;

fn alias_demand_page_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| crate::switch_on("LARP_ALIAS_DEMAND_PAGE"))
}

/// Backing heap chunk of an alias layout: allocated lazily on first placement
/// when `LARP_ALIAS_DEMAND_PAGE=1` (or eagerly in `lay_out` when disabled).
struct ChunkHeap {
    desc: D3D12_HEAP_DESC,
    fallback_flags: D3D12_HEAP_FLAGS,
    label: String,
    heap: Option<ID3D12Heap>,
    failed: bool,
}

impl ChunkHeap {
    fn ensure(&mut self, host: &crate::host::Host) -> Option<ID3D12Heap> {
        if let Some(heap) = &self.heap {
            return Some(heap.clone());
        }
        if self.failed {
            return None;
        }
        let desc = self.desc;
        let fallback_flags = self.fallback_flags;
        let made = crate::cardmem::rescue::retry_oom(|| {
            let mut heap: Option<ID3D12Heap> = None;
            // SAFETY: plain heap creation.
            let res = unsafe { host.device.CreateHeap(&desc, &mut heap) };
            if res.is_err() && desc.Flags != fallback_flags {
                let mut fallback_desc = desc;
                fallback_desc.Flags = fallback_flags;
                heap = None;
                // SAFETY: retry without CREATE_NOT_ZEROED.
                unsafe { host.device.CreateHeap(&fallback_desc, &mut heap) }?;
            } else {
                res?;
            }
            heap.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_POINTER))
        });
        let Ok(heap) = made else {
            self.failed = true;
            tracing::warn!(
                error = ?made.err(),
                bytes = desc.SizeInBytes,
                label = %self.label,
                "alias pool: demand chunk allocation failed; falling back to individual allocations"
            );
            return None;
        };
        crate::hostmem::heap(crate::hostmem::Pool::AliasPool, &heap);
        crate::residency::set_heap(&host.device, &heap, crate::residency::Priority::Critical);
        let label = self.label.clone();
        crate::host::name(&heap, || label);
        self.heap = Some(heap.clone());
        Some(heap)
    }
}

/// A title object at an address of the pool.
struct Member {
    /// The object (several may be made at one address; the last is the
    /// member).
    object: usize,
    /// The end of its title memory.
    end: usize,
    /// Its host copy's description (a buffer's: its bytes on 64 KiB), and
    /// the formats a texture's host copy is made castable to
    /// (`crate::formatviews::casts_for`).
    desc: D3D12_RESOURCE_DESC,
    casts: Box<[u32]>,
}

/// Where a member's host copy lies.
struct Place {
    heap: usize,
    offset: u64,
    desc: D3D12_RESOURCE_DESC,
}

/// A reservation's layout.
struct Layout {
    range: (usize, usize),
    /// Which placement of the pool it is of
    /// (`crate::regions::pool_placements`).
    placement: u64,
    heaps: Vec<ChunkHeap>,
    places: HashMap<usize, Place>,
}

#[derive(Default)]
struct State {
    /// By address.
    members: BTreeMap<usize, Member>,
    layouts: Vec<Layout>,
    /// Reservations (with their placement) no heap could be made for: not
    /// tried again.
    refused: Vec<(usize, usize, u64)>,
}
// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for State {}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn state() -> std::sync::MutexGuard<'static, Option<State>> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

// Since the start.
const LAID_OUT: usize = 0;
const PLACED_TEXTURES: usize = 1;
const PLACED_BUFFERS: usize = 2;
/// A host copy asked for at a pool address that the layout does not have
/// (made after it), and one whose description is not the one laid out.
const LATE: usize = 3;
const UNLIKE: usize = 4;
/// The pages could not be asked without waiting; a heap was refused; a
/// placement was refused (the caller then makes the copy on its own).
const BUSY: usize = 5;
const NO_HEAP: usize = 6;
const REFUSED: usize = 7;
const COUNTS: usize = 8;
static COUNT: [AtomicU64; COUNTS] = [const { AtomicU64::new(0) }; COUNTS];
/// Of the layout made last: members, the bytes of a host copy each, the
/// heaps' bytes.
static LAST: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// The title made `object`, of host description `desc`, at `[address,
/// end)` (a buffer's: its bytes on 64 KiB): a member, if the address is in
/// the pool.
/// `casts`: the formats a texture's host copy is made castable to.
pub(crate) fn member(object: usize, address: usize, end: usize, desc: D3D12_RESOURCE_DESC, casts: Box<[u32]>) {
    if crate::regions::pool_range_of(address).is_none() {
        return;
    }
    state().get_or_insert_with(State::default).members.insert(address, Member { object, end, desc, casts });
}

/// `object` at `address` ended.
pub(crate) fn gone(object: usize, address: usize) {
    let mut g = state();
    let Some(s) = g.as_mut() else { return };
    if s.members.get(&address).is_some_and(|m| m.object == object) {
        s.members.remove(&address);
    }
}

/// Where the host copy of the texture at `address`, of host description
/// `desc`, is placed: the heap and the offset. `None`: it is made with
/// memory of its own.
pub(crate) fn texture(address: usize, desc: &D3D12_RESOURCE_DESC) -> Option<(ID3D12Heap, u64)> {
    let found = place(address, desc);
    if found.is_some() {
        COUNT[PLACED_TEXTURES].fetch_add(1, Relaxed);
    }
    found
}

/// As [`texture`], for the host copy of the buffer at `address` of `size`
/// bytes (on 64 KiB).
pub(crate) fn buffer(address: usize, size: u64) -> Option<(ID3D12Heap, u64)> {
    let found = place(address, &buffer_desc(size));
    if found.is_some() {
        COUNT[PLACED_BUFFERS].fetch_add(1, Relaxed);
    }
    found
}

/// A placement the host refused: the caller made the copy on its own.
pub(crate) fn refused() {
    COUNT[REFUSED].fetch_add(1, Relaxed);
}

/// `resource`, placed in `heap`, holds it until the host destroys it.
/// `false` where it cannot be made to (said once): the caller lets the
/// resource go and makes the copy on its own.
pub(crate) fn hold(resource: &ID3D12Resource, heap: &ID3D12Heap) -> bool {
    // {8E0B2F64-6C1D-4E57-9A33-51D0C7A4E2B9}

    // SAFETY: a plain call on a live object; the host takes a reference of
    // its own to the heap and releases it when it destroys the resource.
    match unsafe { resource.SetPrivateDataInterface(&KEY, heap) } {
        Ok(()) => true,
        Err(e) => {
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| tracing::warn!(error = %e, "alias pool: a resource placed in its heap could not be made to hold the heap: made on its own (said once)"));
            false
        }
    }
}

/// The description of a host buffer of `size` bytes, as
/// `Host::uav_buffer_from` makes it.
pub(crate) fn buffer_desc(size: u64) -> D3D12_RESOURCE_DESC {
    use windows::Win32::Graphics::Direct3D12::{D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_TEXTURE_LAYOUT_ROW_MAJOR};
    use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: size.max(1),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    }
}

fn same(a: &D3D12_RESOURCE_DESC, b: &D3D12_RESOURCE_DESC) -> bool {
    (a.Dimension, a.Width, a.Height, a.DepthOrArraySize, a.MipLevels, a.Format, a.SampleDesc.Count, a.SampleDesc.Quality, a.Flags)
        == (b.Dimension, b.Width, b.Height, b.DepthOrArraySize, b.MipLevels, b.Format, b.SampleDesc.Count, b.SampleDesc.Quality, b.Flags)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Fmt26Mode {
    Off,
    /// Step 1 on tight (`<= 8 GiB`) cards: allow `R11G11B10` to share strictly
    /// with whole-resource identical-coverage partners while blocking partial
    /// overlaps.
    WholeOverlapOnly,
    /// Full isolation: `R11G11B10` shares with no other resource.
    Full,
}

fn fmt26_mode() -> Fmt26Mode {
    match std::env::var("LARP_POOLHEAP_ISOLATE_FMT26").as_deref() {
        Ok("0") => Fmt26Mode::Off,
        Ok("1") => Fmt26Mode::Full,
        _ if crate::cardmem::tight_budget() => Fmt26Mode::WholeOverlapOnly,
        _ => Fmt26Mode::Full,
    }
}

/// Two-step `R11G11B10` isolation predicate: full isolation by default,
/// degrading on tight (`<= 8 GiB`) cards to allow whole-resource identical
/// overlaps while still preventing partial-overlap corruption.
fn fmt26_conflicts_detailed(
    a_format: i32,
    b_format: i32,
    mode: Fmt26Mode,
    whole_identical_overlap: bool,
) -> bool {
    const DXGI_FORMAT_R11G11B10_FLOAT: i32 = 26;
    let involves = a_format == DXGI_FORMAT_R11G11B10_FLOAT || b_format == DXGI_FORMAT_R11G11B10_FLOAT;
    if !involves {
        return false;
    }
    match mode {
        Fmt26Mode::Off => false,
        Fmt26Mode::WholeOverlapOnly => !whole_identical_overlap,
        Fmt26Mode::Full => true,
    }
}

#[cfg(test)]
fn fmt26_conflicts(a_format: i32, b_format: i32, isolate: bool) -> bool {
    fmt26_conflicts_detailed(
        a_format,
        b_format,
        if isolate { Fmt26Mode::Full } else { Fmt26Mode::Off },
        false,
    )
}

fn alias_overlap_limit_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_ALIAS_OVERLAP_LIMIT").as_deref() != Ok("0"))
}

/// Max host bytes `(a, b)` may overlap, scaled conservatively from shared console bytes.
fn max_host_overlap_bytes(
    shared_console_bytes: u64,
    a_console_bytes: u64,
    b_console_bytes: u64,
    a_host_bytes: u64,
    b_host_bytes: u64,
) -> u64 {
    if shared_console_bytes == 0 || a_console_bytes == 0 || b_console_bytes == 0 {
        return 0;
    }
    let lim_a = (shared_console_bytes as u128 * a_host_bytes as u128 / a_console_bytes as u128) as u64;
    let lim_b = (shared_console_bytes as u128 * b_host_bytes as u128 / b_console_bytes as u128) as u64;
    lim_a.min(lim_b)
}

fn place(address: usize, desc: &D3D12_RESOURCE_DESC) -> Option<(ID3D12Heap, u64)> {
    let range = crate::regions::pool_range_of(address)?;
    if !crate::cardmem::share_pool() {
        return None;
    }
    let placement = crate::regions::pool_placements();
    // Synchronously release superseded layout heap references before laying out
    // a replacement pool (e.g. upscaler preset switch) so old and new alias
    // pools never overlap in WDDM VRAM simultaneously.
    reclaim_replaced_pools_now();
    let mut g = state();
    let s = g.as_mut()?;
    if !s.layouts.iter().any(|l| l.range == range && l.placement == placement) {
        if s.refused.contains(&(range.0, range.1, placement)) {
            return None;
        }
        match lay_out(&s.members, range, placement) {
            Ok(layout) => s.layouts.push(layout),
            Err(Why::Busy) => {
                COUNT[BUSY].fetch_add(1, Relaxed);
                return None;
            }
            Err(Why::NoHeap) => {
                COUNT[NO_HEAP].fetch_add(1, Relaxed);
                s.refused.push((range.0, range.1, placement));
                return None;
            }
        }
    }
    let host = crate::host::host()?;
    let layout = s
        .layouts
        .iter_mut()
        .find(|l| l.range == range && l.placement == placement)?;
    let Some(place) = layout.places.get(&address) else {
        COUNT[LATE].fetch_add(1, Relaxed);
        return None;
    };
    if !same(&place.desc, desc) {
        COUNT[UNLIKE].fetch_add(1, Relaxed);
        return None;
    }
    let heap_idx = place.heap;
    let offset = place.offset;
    let heap = layout.heaps.get_mut(heap_idx)?.ensure(host)?;
    Some((heap, offset))
}

/// Synchronously detaches and releases superseded alias-pool layouts from
/// earlier pool placements or freed reservations so their `ID3D12Heap`
/// references are dropped immediately (resources still alive continue holding
/// their heap via `SetPrivateDataInterface` until GPU retirement).
pub(crate) fn reclaim_replaced_pools_now() {
    let stale: Vec<Layout> = {
        let mut g = state();
        let Some(s) = g.as_mut() else { return };
        if s.layouts.is_empty() && s.refused.is_empty() {
            return;
        }
        let placement = crate::regions::pool_placements();
        let live = crate::regions::pool_ranges();
        s.refused.retain(|r| r.2 == placement && live.contains(&(r.0, r.1)));
        let mut keep = Vec::with_capacity(s.layouts.len());
        let mut stale = Vec::new();
        for l in s.layouts.drain(..) {
            if l.placement == placement && live.contains(&l.range) {
                keep.push(l);
            } else {
                stale.push(l);
            }
        }
        s.layouts = keep;
        stale
    };
    // Drop outside `STATE`: each placed resource holds its own COM reference
    // to its heap until GPU destruction, so dropping our layout's reference
    // immediately frees unreferenced heaps without GPU hazard.
    drop(stale);
}

/// Reclaims stale layouts from earlier pool placements or freed reservations.
#[allow(dead_code)]
pub(crate) fn reclaim_stale() {
    reclaim_replaced_pools_now();
}

enum Why {
    Busy,
    NoHeap,
}

/// Which heap a resource of `desc` goes in on a host whose heaps hold one
/// kind: targets, other textures, buffers.
fn kind(desc: &D3D12_RESOURCE_DESC) -> usize {
    if desc.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER {
        2
    } else if (desc.Flags & (D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET | D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL)).0 != 0 {
        0
    } else {
        1
    }
}

/// The layout of reservation `range`, the pool's `placement`th, for
/// `members` (module comment).
fn lay_out(members: &BTreeMap<usize, Member>, range: (usize, usize), placement: u64) -> Result<Layout, Why> {
    let host = crate::host::host().ok_or(Why::NoHeap)?;
    let pages = crate::regions::pool_pages(range.0, range.1).ok_or(Why::Busy)?;
    // (The pages come in address order.)
    let under = |from: usize, to: usize| {
        let first = pages.partition_point(|p| p.0 < from & !(PAGE - 1));
        pages[first..].iter().take_while(move |p| p.0 < to).map(|p| p.1)
    };
    struct One {
        address: usize,
        desc: D3D12_RESOURCE_DESC,
        size: u64,
        console_bytes: u64,
        alignment: u64,
        heap: usize,
    }
    let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS::default();
    // SAFETY: a plain query into a structure of the size given.
    let one_heap = unsafe {
        host.device.CheckFeatureSupport(
            D3D12_FEATURE_D3D12_OPTIONS,
            (&raw mut options).cast(),
            size_of::<D3D12_FEATURE_DATA_D3D12_OPTIONS>() as u32,
        )
    }
    .is_ok()
        && options.ResourceHeapTier.0 >= D3D12_RESOURCE_HEAP_TIER_2.0;
    let small_apart = crate::nvidia_fix("LARP_SMALL_TEXTURES_APART");
    let mut ones: Vec<One> = Vec::new();
    let mut by_page: HashMap<[usize; 2], Vec<usize>> = HashMap::new();
    for (&address, m) in members.range(range.0..range.1) {
        // One the title gave no pages has no memory of the pool's.
        let mut page_count = 0u64;
        for page in under(address, m.end) {
            by_page.entry(page).or_default().push(ones.len());
            page_count += 1;
        }
        if page_count == 0 {
            continue;
        }
        let console_bytes = page_count * PAGE as u64;
        let (size, alignment) = if m.desc.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER {
            (m.desc.Width.next_multiple_of(PAGE as u64), PAGE as u64)
        } else {
            // SAFETY: a plain query on a live device.
            let info = unsafe { host.device.GetResourceAllocationInfo(0, &[m.desc]) };
            if info.SizeInBytes == u64::MAX || info.Alignment == 0 {
                by_page.values_mut().for_each(|v| v.retain(|&i| i != ones.len()));
                continue;
            }
            // What it takes made castable, where the host says: no less
            // than that.
            let castable = castable_info(host, &m.desc, &m.casts);
            (
                info.SizeInBytes.max(castable.map_or(0, |c| c.0)),
                info.Alignment.max(castable.map_or(0, |c| c.1)).max(PAGE as u64),
            )
        };
        // A small texture keeps memory of its own: in the shared heap a neighbour's
        // discard clears it while the title still reads it.
        if small_apart && m.desc.Dimension != D3D12_RESOURCE_DIMENSION_BUFFER && size <= PAGE as u64 {
            by_page.values_mut().for_each(|v| v.retain(|&i| i != ones.len()));
            continue;
        }
        ones.push(One {
            address,
            desc: m.desc,
            size,
            console_bytes,
            alignment,
            heap: if one_heap { 0 } else { kind(&m.desc) },
        });
    }
    let mut shares: Vec<Vec<bool>> = vec![vec![false; ones.len()]; ones.len()];
    let mut shared_bytes: Vec<Vec<u64>> = vec![vec![0; ones.len()]; ones.len()];
    for there in by_page.values() {
        for &i in there {
            for &j in there {
                if i != j {
                    shares[i][j] = true;
                    shared_bytes[i][j] += PAGE as u64;
                }
            }
        }
    }
    let fmt26 = fmt26_mode();
    let limit_overlap = alias_overlap_limit_on();
    let mut max_overlap: Vec<Vec<u64>> = vec![vec![0; ones.len()]; ones.len()];
    for i in 0..ones.len() {
        for j in (i + 1)..ones.len() {
            let whole_identical = shared_bytes[i][j] == ones[i].console_bytes
                && ones[i].console_bytes == ones[j].console_bytes
                && ones[i].size == ones[j].size;
            if !shares[i][j]
                || fmt26_conflicts_detailed(
                    ones[i].desc.Format.0,
                    ones[j].desc.Format.0,
                    fmt26,
                    whole_identical,
                )
            {
                shares[i][j] = false;
                shares[j][i] = false;
                continue;
            }
            let cap = if limit_overlap {
                max_host_overlap_bytes(
                    shared_bytes[i][j],
                    ones[i].console_bytes,
                    ones[j].console_bytes,
                    ones[i].size,
                    ones[j].size,
                )
            } else {
                u64::MAX
            };
            max_overlap[i][j] = cap;
            max_overlap[j][i] = cap;
        }
    }
    let heaps_n = if one_heap { 1 } else { 3 };
    let items: Vec<(u64, u64, usize, usize)> = ones
        .iter()
        .map(|o| (o.size, o.alignment, o.heap, o.address))
        .collect();
    let (offsets, placed, baseline_held) = pack_alias_heaps(&items, &shares, &max_overlap, heaps_n);
    let flags: [D3D12_HEAP_FLAGS; 3] = if one_heap {
        [D3D12_HEAP_FLAG_NONE; 3]
    } else {
        [D3D12_HEAP_FLAG_ALLOW_ONLY_RT_DS_TEXTURES, D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES, D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS]
    };
    let demand_page = alias_demand_page_enabled();
    let chunk_cap = if demand_page {
        DEMAND_CHUNK_BYTES
    } else {
        MAX_ALIAS_HEAP_BYTES
    };
    let mut heaps: Vec<ChunkHeap> = Vec::new();
    let mut final_heap = vec![None; ones.len()];
    let mut final_offset: Vec<u64> = offsets;
    let alignments: Vec<u64> = ones.iter().map(|o| o.alignment).collect();
    let mut held = 0u64;
    for (n, there) in placed.iter().enumerate() {
        if there.is_empty() {
            continue;
        }
        let chunks = split_heap_bands(there, &alignments, chunk_cap);
        for (chunk_idx, (chunk_items, top, alignment)) in chunks.into_iter().enumerate() {
            let desc = D3D12_HEAP_DESC {
                SizeInBytes: top.next_multiple_of(alignment),
                Properties: D3D12_HEAP_PROPERTIES {
                    Type: D3D12_HEAP_TYPE_DEFAULT,
                    ..Default::default()
                },
                Alignment: alignment,
                Flags: flags[n] | D3D12_HEAP_FLAG_CREATE_NOT_ZEROED,
            };
            let mut chunk = ChunkHeap {
                desc,
                fallback_flags: flags[n],
                label: format!(
                    "the alias pool {:#x}+{:#x}, heap {n}.{chunk_idx}",
                    range.0,
                    range.1 - range.0
                ),
                heap: None,
                failed: false,
            };
            if !demand_page && chunk.ensure(host).is_none() {
                continue;
            }
            let heap_slot = heaps.len();
            install_chunk(&mut final_heap, &mut final_offset, heap_slot, &chunk_items);
            held += desc.SizeInBytes;
            heaps.push(chunk);
        }
    }
    if heaps.is_empty() {
        return Err(Why::NoHeap);
    }
    let fallback: u64 = ones.iter().zip(&final_heap).filter(|(_, slot)| slot.is_none()).map(|(o, _)| o.size).sum();
    held = held.saturating_add(fallback);
    let own: u64 = ones.iter().map(|o| o.size).sum();
    COUNT[LAID_OUT].fetch_add(1, Relaxed);
    LAST[0].store(ones.len() as u64, Relaxed);
    LAST[1].store(own, Relaxed);
    LAST[2].store(held, Relaxed);
    let saved_mb = baseline_held.saturating_sub(held) >> 20;
    let msg = format!(
        "alias pool: {:#x}+{:#x} laid out on the host: {} members of {} with pages under them, {} MB with memory of its \
         own each, {} MB across {} heap(s) and {fallback} individual bytes (greedy baseline {} MB, saved {} MB), members overlapping only where the title \
         has them share a page",
        range.0,
        range.1 - range.0,
        ones.len(),
        members.range(range.0..range.1).count(),
        own >> 20,
        held >> 20,
        heaps.len(),
        baseline_held >> 20,
        saved_mb,
    );
    if saved_mb > 0 {
        tracing::info!("{msg}");
    } else {
        tracing::debug!("{msg}");
    }
    let places = ones
        .iter()
        .enumerate()
        .filter_map(|(i, o)| Some((o.address, Place { heap: final_heap[i]?, offset: final_offset[i], desc: o.desc })))
        .collect();
    Ok(Layout { range, placement, heaps, places })
}

// Only complete chunks get slots. A hole is handled by the ordinary
// committed-resource path and must never resolve to heap zero.
fn install_chunk(slots: &mut [Option<usize>], offsets: &mut [u64], heap: usize, items: &[(u64, u64, usize)]) {
    for &(from, _, member) in items {
        slots[member] = Some(heap);
        offsets[member] = from;
    }
}

#[test]
fn failed_middle_chunk_keeps_independent_aliases() {
    let page = PAGE as u64;
    let chunks = split_heap_bands(&[(0, page, 0), (0, page, 1), (page, page*2, 2), (page*2, page*3, 3)], &[page; 4], page);
    let mut slots = [None; 4];
    let mut offsets = [0; 4];
    for ((items, _, _), allocated) in chunks.into_iter().zip([Some(0), None, Some(1)]) {
        if let Some(heap) = allocated {
            install_chunk(&mut slots, &mut offsets, heap, &items);
        }
    }
    assert_eq!(slots, [Some(0), Some(0), None, Some(1)]);
    assert_eq!(offsets, [0; 4]);
}

/// Splits a packed logical heap into one or more `<= cap` byte chunks at
/// non-overlapping interval boundaries so aliasing pairs always remain in the
/// same heap at identical relative offsets and alignments.
fn split_heap_bands(
    there: &[(u64, u64, usize)],
    alignments: &[u64],
    cap: u64,
) -> Vec<(Vec<(u64, u64, usize)>, u64, u64)> {
    let top_all = there.iter().map(|p| p.1).max().unwrap_or(0).max(PAGE as u64).next_multiple_of(PAGE as u64);
    let align_all = there.iter().map(|p| alignments[p.2]).max().unwrap_or(PAGE as u64);
    if there.is_empty() || top_all.next_multiple_of(align_all) <= cap {
        return vec![(there.to_vec(), top_all, align_all)];
    }

    let mut sorted = there.to_vec();
    sorted.sort_by_key(|&(from, to, idx)| (from, to, idx));

    // Group overlapping intervals into disjoint connected bands.
    struct Band {
        base: u64,
        span: u64,
        align: u64,
        items: Vec<(u64, u64, usize)>,
    }
    let mut bands: Vec<Band> = Vec::new();
    let mut i = 0;
    while i < sorted.len() {
        let mut band_end = sorted[i].1;
        let mut j = i + 1;
        while j < sorted.len() && sorted[j].0 < band_end {
            band_end = band_end.max(sorted[j].1);
            j += 1;
        }
        let slice = &sorted[i..j];
        let band_align = slice.iter().map(|p| alignments[p.2]).max().unwrap_or(PAGE as u64).max(PAGE as u64);
        let raw_start = slice[0].0;
        let band_base = raw_start - (raw_start % band_align);
        let span = (band_end - band_base).max(PAGE as u64).next_multiple_of(PAGE as u64);
        bands.push(Band { base: band_base, span, align: band_align, items: slice.to_vec() });
        i = j;
    }

    let mut chunks: Vec<(Vec<(u64, u64, usize)>, u64, u64)> = Vec::new();
    let mut cur_items: Vec<(u64, u64, usize)> = Vec::new();
    let mut cur_top = 0u64;
    let mut cur_align = PAGE as u64;
    for band in bands {
        let next_start = cur_top.next_multiple_of(band.align);
        let next_top = (next_start + band.span).next_multiple_of(PAGE as u64);
        let next_align = cur_align.max(band.align);
        if !cur_items.is_empty() && next_top.next_multiple_of(next_align) > cap {
            chunks.push((std::mem::take(&mut cur_items), cur_top.max(PAGE as u64), cur_align));
            cur_top = 0;
            cur_align = PAGE as u64;
        }
        let place_base = cur_top.next_multiple_of(band.align);
        for (from, to, idx) in band.items {
            let shifted_from = place_base + (from - band.base);
            let shifted_to = place_base + (to - band.base);
            cur_items.push((shifted_from, shifted_to, idx));
            cur_top = cur_top.max(shifted_to);
        }
        cur_top = cur_top.next_multiple_of(PAGE as u64);
        cur_align = cur_align.max(band.align);
    }
    if !cur_items.is_empty() {
        chunks.push((cur_items, cur_top.max(PAGE as u64), cur_align));
    }
    chunks
}

/// Evaluates one deterministic placement `(order, max_overlap_fit)` for
/// `items = [(size, alignment, heap, tie_key)]` under the strict overlap rule
/// (`i` and `j` may overlap iff `shares[i][j]`), returning `(offsets, placed, total_heap_bytes)`.
fn pack_one_order(
    items: &[(u64, u64, usize, usize)],
    shares: &[Vec<bool>],
    max_overlap: &[Vec<u64>],
    heaps_n: usize,
    order: &[usize],
    max_overlap_fit: bool,
) -> (Vec<u64>, Vec<Vec<(u64, u64, usize)>>, u64) {
    let mut placed: Vec<Vec<(u64, u64, usize)>> = vec![Vec::new(); heaps_n];
    let mut ends: Vec<Vec<u64>> = vec![vec![0]; heaps_n];
    let mut heap_top: Vec<u64> = vec![0; heaps_n];
    let mut offsets = vec![0u64; items.len()];
    for &i in order {
        let (size, alignment, heap, _) = items[i];
        let there = &mut placed[heap];
        let cur_top = heap_top[heap];
        let at = if !max_overlap_fit {
            ends[heap]
                .iter()
                .map(|&end| end.next_multiple_of(alignment))
                .find(|&at| {
                    let end_at = at + size;
                    there.iter().all(|&(from, to, j)| {
                        to <= at
                            || from >= end_at
                            || (shares[i][j] && (to.min(end_at) - from.max(at)) <= max_overlap[i][j])
                    })
                })
                .unwrap_or(0)
        } else {
            // Prefer valid placements that keep the heap top minimal and maximize
            // shared-byte overlap with already-placed partners so non-sharing space
            // remains available for later items.
            let mut best: Option<(u64, u64, u64)> = None; // (new_top, Reverse-scored overlap, at)
            let mut last_at = u64::MAX;
            for &end in &ends[heap] {
                let at = end.next_multiple_of(alignment);
                if at == last_at {
                    continue;
                }
                last_at = at;
                let end_at = at + size;
                let mut valid = true;
                let mut overlap = 0u64;
                for &(from, to, j) in there.iter() {
                    if to <= at || from >= end_at {
                        continue;
                    }
                    if !shares[i][j] {
                        valid = false;
                        break;
                    }
                    let ov = to.min(end_at) - from.max(at);
                    if ov > max_overlap[i][j] {
                        valid = false;
                        break;
                    }
                    overlap += ov;
                }
                if !valid {
                    continue;
                }
                let new_top = cur_top.max(end_at);
                let better = match best {
                    None => true,
                    Some((b_top, b_ov, b_at)) => {
                        new_top < b_top
                            || (new_top == b_top && (overlap > b_ov || (overlap == b_ov && at < b_at)))
                    }
                };
                if better {
                    best = Some((new_top, overlap, at));
                }
            }
            best.map_or(0, |(_, _, at)| at)
        };
        offsets[i] = at;
        let end = at + size;
        there.push((at, end, i));
        heap_top[heap] = heap_top[heap].max(end);
        let ends = &mut ends[heap];
        if let Err(spot) = ends.binary_search(&end) {
            ends.insert(spot, end);
        }
    }
    let total_bytes: u64 = placed
        .iter()
        .map(|there| {
            let top = there
                .iter()
                .map(|p| p.1)
                .max()
                .unwrap_or(0)
                .max(PAGE as u64)
                .next_multiple_of(PAGE as u64);
            let align = there
                .iter()
                .map(|p| items[p.2].1)
                .max()
                .unwrap_or(PAGE as u64);
            top.next_multiple_of(align)
        })
        .sum();
    (offsets, placed, total_bytes)
}

/// Packs alias-pool members across several fast deterministic orderings and
/// overlap-fit heuristics, returning the smallest valid layout alongside the
/// original greedy baseline's total byte size.
fn pack_alias_heaps(
    items: &[(u64, u64, usize, usize)],
    shares: &[Vec<bool>],
    max_overlap: &[Vec<u64>],
    heaps_n: usize,
) -> (Vec<u64>, Vec<Vec<(u64, u64, usize)>>, u64) {
    let n = items.len();
    let mut size_order: Vec<usize> = (0..n).collect();
    size_order.sort_by_key(|&i| (std::cmp::Reverse(items[i].0), items[i].3));

    let baseline = pack_one_order(items, shares, max_overlap, heaps_n, &size_order, false);
    let baseline_bytes = baseline.2;
    if n <= 2 {
        return (baseline.0, baseline.1, baseline_bytes);
    }

    let mut conflict_weight = vec![0u64; n];
    let mut conflict_degree = vec![0u64; n];
    let mut sharing_degree = vec![0usize; n];
    for i in 0..n {
        let mut cw = 0u64;
        let mut cd = 0u64;
        let mut sd = 0usize;
        for j in 0..n {
            if i == j || items[i].2 != items[j].2 {
                continue;
            }
            if shares[i][j] {
                sd += 1;
            } else {
                cw = cw.saturating_add(items[j].0);
                cd += 1;
            }
        }
        conflict_weight[i] = cw;
        conflict_degree[i] = cd;
        sharing_degree[i] = sd;
    }

    let mut cw_order: Vec<usize> = (0..n).collect();
    cw_order.sort_by_key(|&i| (std::cmp::Reverse(conflict_weight[i]), std::cmp::Reverse(items[i].0), items[i].3));

    let mut pinned_order: Vec<usize> = (0..n).collect();
    pinned_order.sort_by_key(|&i| (sharing_degree[i], std::cmp::Reverse(items[i].0), items[i].3));

    let mut prod_order: Vec<usize> = (0..n).collect();
    prod_order.sort_by_key(|&i| (std::cmp::Reverse(items[i].0.saturating_mul(conflict_degree[i] + 1)), items[i].3));

    let mut best = baseline;
    for (order, max_ov) in [
        (&size_order, true),
        (&cw_order, false),
        (&cw_order, true),
        (&pinned_order, false),
        (&pinned_order, true),
        (&prod_order, true),
    ] {
        let cand = pack_one_order(items, shares, max_overlap, heaps_n, order, max_ov);
        if cand.2 < best.2 {
            best = cand;
        }
    }
    (best.0, best.1, baseline_bytes)
}

/// The size and alignment of a texture of `desc` made castable to `casts`,
/// where there are any and the host has the call that says.
fn castable_info(host: &crate::host::Host, desc: &D3D12_RESOURCE_DESC, casts: &[u32]) -> Option<(u64, u64)> {
    use windows::Win32::Graphics::Direct3D12::{D3D12_MIP_REGION, D3D12_RESOURCE_DESC1, ID3D12Device12};
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;
    use windows::core::Interface;
    if casts.is_empty() {
        return None;
    }
    let device: ID3D12Device12 = host.device.cast().ok()?;
    let desc1 = D3D12_RESOURCE_DESC1 {
        Dimension: desc.Dimension,
        Alignment: desc.Alignment,
        Width: desc.Width,
        Height: desc.Height,
        DepthOrArraySize: desc.DepthOrArraySize,
        MipLevels: desc.MipLevels,
        Format: desc.Format,
        SampleDesc: desc.SampleDesc,
        Layout: desc.Layout,
        Flags: desc.Flags,
        SamplerFeedbackMipRegion: D3D12_MIP_REGION::default(),
    };
    let formats: Vec<DXGI_FORMAT> = casts.iter().map(|&f| DXGI_FORMAT(f as i32)).collect();
    let (count, list) = (formats.len() as u32, formats.as_ptr());
    // SAFETY: one description, its one list of `count` formats.
    let info = unsafe { device.GetResourceAllocationInfo3(0, 1, &desc1, Some(&count), Some(&list), None) };
    (info.SizeInBytes != u64::MAX && info.Alignment != 0).then_some((info.SizeInBytes, info.Alignment))
}

/// The diagnostics report's line.
#[cfg(feature = "diagnostics")]
pub(crate) fn report() {
    let c: [u64; COUNTS] = std::array::from_fn(|i| COUNT[i].load(Relaxed));
    let members = state().as_ref().map_or(0, |s| s.members.len());
    tracing::debug!(
        "memory of the alias pool, shared on the host (on: {}): {members} title objects in it now; layouts made {}, the last \
         of {} members, {} MB with memory of its own each, {} MB in its heaps; host copies placed in a heap since the start: \
         {} textures, {} buffers; made with memory of their own: {} not in the layout (made after it), {} of another \
         description than laid out, {} whose placement the host refused (each expected 0); layouts put off because the \
         pages' table was busy {}, heaps refused {}",
        u8::from(crate::cardmem::share_pool()),
        c[LAID_OUT],
        LAST[0].load(Relaxed),
        LAST[1].load(Relaxed) >> 20,
        LAST[2].load(Relaxed) >> 20,
        c[PLACED_TEXTURES],
        c[PLACED_BUFFERS],
        c[LATE],
        c[UNLIKE],
        c[REFUSED],
        c[BUSY],
        c[NO_HEAP],
    );
}


const KEY: windows::core::GUID = windows::core::GUID::from_u128(0x8e0b2f64_6c1d_4e57_9a33_51d0c7a4e2b9);
pub(crate) fn pooled(resource: &ID3D12Resource) -> bool {
    let mut size = 0u32;
    // SAFETY: a plain query on a live object; no data is asked for, only its size.
    let asked = unsafe { resource.GetPrivateData(&KEY, &mut size, None) };
    held(&asked, size)
}
fn held(asked: &windows::core::Result<()>, size: u32) -> bool {
    use windows::Win32::Graphics::Dxgi::DXGI_ERROR_MORE_DATA;
    size != 0 && asked.as_ref().map_or_else(|e| e.code() == DXGI_ERROR_MORE_DATA, |()| true)
}

#[cfg(test)]
mod tests {
    use super::{PAGE, fmt26_conflicts, max_host_overlap_bytes, pack_alias_heaps};

    #[test]
    fn multi_order_packer_respects_sharing_alignment_and_beats_or_matches_greedy() {
        let m = PAGE as u64;
        let items = vec![
            (4 * m, m, 0, 0x1000),
            (3 * m, m, 0, 0x2000),
            (3 * m, m, 0, 0x3000),
            (3 * m, m, 0, 0x4000),
            (3 * m, m, 0, 0x5000),
        ];
        let mut shares = vec![vec![false; 5]; 5];
        for (a, b) in [(0, 1), (0, 2), (1, 3), (2, 4), (3, 4)] {
            shares[a][b] = true;
            shares[b][a] = true;
        }
        let max_overlap = vec![vec![u64::MAX; 5]; 5];
        let (offsets, placed, baseline) = pack_alias_heaps(&items, &shares, &max_overlap, 1);
        let packed_top = placed[0].iter().map(|p| p.1).max().unwrap_or(0);
        assert!(packed_top <= baseline, "packed {packed_top} exceeded baseline {baseline}");
        for &(a_from, a_to, i) in &placed[0] {
            assert_eq!(offsets[i], a_from);
            assert_eq!(a_from % items[i].1, 0);
            for &(b_from, b_to, j) in &placed[0] {
                if i != j && a_from < b_to && b_from < a_to {
                    assert!(shares[i][j], "non-sharing items {i} and {j} overlapped");
                }
            }
        }
    }

    #[test]
    fn fmt26_conflicts_with_every_format_when_enabled() {
        assert!(fmt26_conflicts(26, 87, true));
        assert!(fmt26_conflicts(87, 26, true));
        assert!(fmt26_conflicts(26, 26, true));
        assert!(!fmt26_conflicts(87, 87, true));
        assert!(!fmt26_conflicts(26, 87, false));
    }

    #[test]
    fn overlap_limit_bounds_host_bytes() {
        let m = PAGE as u64;
        assert_eq!(max_host_overlap_bytes(0, 4 * m, 4 * m, 8 * m, 8 * m), 0);
        // 2 shared console pages out of 4 pages (50%) on a 4M/8M host pair caps overlap at 2M.
        assert_eq!(max_host_overlap_bytes(2 * m, 4 * m, 4 * m, 4 * m, 8 * m), 2 * m);
        let items = vec![(4 * m, m, 0, 0x1000), (8 * m, m, 0, 0x2000)];
        let shares = vec![vec![false, true], vec![true, false]];
        let max_overlap = vec![vec![0, 2 * m], vec![2 * m, 0]];
        let (_offsets, placed, _) = pack_alias_heaps(&items, &shares, &max_overlap, 1);
        let (a_from, a_to, _) = placed[0][0];
        let (b_from, b_to, _) = placed[0][1];
        let ov = a_to.min(b_to).saturating_sub(a_from.max(b_from));
        assert!(ov <= 2 * m, "overlap {ov} exceeded bound {}", 2 * m);
    }

    #[test]
    fn split_heap_bands_caps_heaps_and_preserves_overlapping_pairs() {
        let mb = 1u64 << 20;
        let align = 64 << 10;
        // Band 0: [0, 300M) with overlapping pair (0, 1); Band 1: [300M, 600M) non-overlapping item 2.
        let there = vec![(0, 300 * mb, 0), (100 * mb, 250 * mb, 1), (300 * mb, 600 * mb, 2)];
        let alignments = vec![align, align, align];
        let chunks = super::split_heap_bands(&there, &alignments, 512 * mb);
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].0.len(), 2);
        assert!(chunks[0].1 <= 512 * mb);
        assert_eq!(chunks[0].0[0], (0, 300 * mb, 0));
        assert_eq!(chunks[0].0[1], (100 * mb, 250 * mb, 1));
        assert_eq!(chunks[1].0, vec![(0, 300 * mb, 2)]);
        assert!(chunks[1].1 <= 512 * mb);
    }
}
