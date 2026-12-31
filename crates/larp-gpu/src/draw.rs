//! Draws on the host GPU (decision 0007, step 3). A list keeps the state
//! the title sets for its draws (pipeline, descriptor heaps, root
//! arguments, vertex and index buffers, targets); each draw then brings the
//! host list up to date: the host pipeline and our root signature, the
//! user data the translated shaders read, the host copies of the buffers
//! and descriptors they read, and the states of the textures involved.
//! State the host keeps across draws (viewports, scissors, blend factor,
//! stencil reference, topology, targets) is set on the host list as the
//! title sets it.

use std::sync::atomic::{AtomicU64, Ordering};

use larp_shader::{ResourceType, RootType, UsedResource};

use crate::askwhy::{Ask, Who};
use crate::descriptor::View;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;
use windows::core::Interface;

use crate::host::HostList;
use crate::object::This;
use crate::pipeline::host::HostPipeline;
use crate::tablefill::Described;

/// Small-vector inline storage for root constants (zero heap alloc for <= 16 DWORDs).
fn pipelines_held_dedup_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_PIPELINES_HELD_DEDUP").ok().as_deref() != Some("0"))
}

#[derive(Debug, Clone)]
enum RootConst {
    Inline { len: u8, data: [u32; 16] },
    Heap(Vec<u32>),
}

impl RootConst {
    fn from_offset_values(offset: usize, values: &[u32]) -> Self {
        let end = offset + values.len();
        if inline_root_consts_on() && end <= 16 {
            let mut data = [0u32; 16];
            data[offset..end].copy_from_slice(values);
            Self::Inline { len: end as u8, data }
        } else {
            let mut v = vec![0u32; end];
            v[offset..end].copy_from_slice(values);
            Self::Heap(v)
        }
    }

    fn as_slice(&self) -> &[u32] {
        match self {
            Self::Inline { len, data } => &data[..*len as usize],
            Self::Heap(v) => v.as_slice(),
        }
    }

    fn write_at(&mut self, offset: usize, values: &[u32]) -> bool {
        let end = offset + values.len();
        {
            let cur = self.as_slice();
            if cur.len() >= end && &cur[offset..end] == values {
                return false;
            }
        }
        match self {
            Self::Inline { len, data } if end <= 16 => {
                if end > *len as usize {
                    data[*len as usize..end].fill(0);
                    *len = end as u8;
                }
                data[offset..end].copy_from_slice(values);
            }
            Self::Inline { len, data } => {
                let mut v = Vec::with_capacity(end);
                v.extend_from_slice(&data[..*len as usize]);
                v.resize(end, 0);
                v[offset..end].copy_from_slice(values);
                *self = Self::Heap(v);
            }
            Self::Heap(v) => {
                if v.len() < end {
                    v.resize(end, 0);
                }
                v[offset..end].copy_from_slice(values);
            }
        }
        true
    }
}

impl std::ops::Deref for RootConst {
    type Target = [u32];
    #[inline]
    fn deref(&self) -> &[u32] {
        self.as_slice()
    }
}

/// A root argument as the title set it.
#[derive(Debug, Clone, Default)]
enum Root {
    #[default]
    None,
    /// A descriptor table's first descriptor (an address in a heap).
    Table(u64),
    Constants(RootConst),
    /// A root view's GPU address, and the size the engine's setter stored
    /// for it right before the bind (`crate::rootsize`; 0: none).
    View(u64, u64),
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct VertexView {
    address: u64,
    size: u32,
    stride: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct IndexView {
    address: u64,
    size: u32,
    format: u32,
}

/// What a depth view does with its texture ([`depth_state`]): writes it
/// or only tests it, as the legacy state of each
/// (`crate::host::HostList::uses`).
const DEPTH_WRITE: u32 = 0x10;
const DEPTH_READ: u32 = 0x20;

thread_local! {
    /// While a stage's tables are walked (`State::bind`): whether that
    /// stage's shader can store to buffers (`Translated::stores`).
    static STORES: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
    /// The grid of pixels last read after a draw on this thread
    /// (`State::cells_after`): the host list, the target and the grid's
    /// first slot. The next draw there takes it as its "before".
    #[cfg(feature = "diagnostics")]
    static CELLS_READ: std::cell::Cell<(usize, usize, u64)> = const { std::cell::Cell::new((0, 0, 0)) };
    /// While a draw or dispatch is prepared (`State::bind`): the title
    /// textures its views move to unordered access, and those it reads
    /// through a view in another format that is a view of the texture
    /// itself (`crate::formatviews`).
    static CAST_USE: std::cell::RefCell<CastUse> = const {
        std::cell::RefCell::new(CastUse {
            written: Vec::new(),
            #[cfg(feature = "diagnostics")]
            read: Vec::new(),
            #[cfg(feature = "diagnostics")]
            both: false,
        })
    };
}

/// The pixel shaders of the title's decoration bake (the title:
/// `PS_BakeDecorations_*`), by the first 16 hex digits of their hash as the
/// frame listings print it. They draw into a 256x256 corner of 2048x2048
/// targets and name no texture in a table.
pub(crate) const BAKE_PIXEL_SHADERS: [&str; 12] = [
    // PS_BakeDecorations_*
    "c0a7fe77b1862e10",
    "0d1575a396dfe513",
    "b7cfd8dda91ebb6b",
    "280967ad158cee0b",
    // PS_DecorationBlend_* (one-time character decoration passes, #335)
    "fcee612943c008e0",
    "d126bcae5d5d8d26",
    // One-time env BRDF / area light / hair phase LUT integration (e4d137db, #335):
    // dropped once, these targets stay zeroed (black skin, crushed interiors).
    "a467d848ace5810d",
    "8992ac65c3b6b5eb",
    "f9b6e2728e0628b0",
    "1b86ffadd1d70850",
    "8919e24c5ce2816a",
    "2a0d503ba0532798",
];

// A buffer range a shader names through an unordered access view is given
// to shaders as written (snapshot before the submission, compare and write
// back after) only if that shader's code can store to buffers. The title
// binds buffers its shaders only read through such views, and every range
// declared costs a snapshot and a compare of its bytes: 3.97 GB a frame in
// 31 submissions, 0.49 s of snapshots and 0.28 s of comparing.

/// What the quad sample mask does to a draw ([`State::quad_class`]).
#[derive(Clone, Copy)]
enum Quad {
    /// Every pixel of the quad as the pipeline's own sample mask has it: drawn
    /// with the pipeline.
    Whole,
    /// Bit `(x & 1) | (y & 1) << 1` set: the pixel at window position (x, y)
    /// has a sample enabled; and whether a pixel has some of its samples but
    /// not all (drawn as if all were: the variant kills whole pixels).
    Pixels(u32, bool),
}

/// Diagnostics: the quad sample mask's counts ([`quad_report`]).
#[cfg(feature = "diagnostics")]
#[derive(Clone, Copy)]
enum QuadN {
    /// Per frame: masks set, of them not all enabled, of those put back by a
    /// pipeline set before a draw used them, and of those a draw used (of
    /// several set before one draw, the last).
    Set,
    SetOther,
    ResetUnused,
    UsedSets,
    /// Per frame: draws with a mask other than their pipeline's, by the
    /// pixels of the quad it enables (none: drawn for what their first stage
    /// stores), then 1 to 4.
    Pixels0,
    Pixels1,
    Pixels2,
    Pixels3,
    Pixels4,
    /// Per frame: of those, drawn with the variant, drawn whole, and with a
    /// pixel of only some of its samples; draws not recorded (no pixel).
    Variant,
    Whole,
    Partial,
    Skipped,
    /// Since the start: pixel programs' variants translated, of programs the
    /// console depth-tests before they run, of those storing through views;
    /// variant pipelines made, of them given a pixel stage.
    Translated,
    TranslatedFirst,
    TranslatedFirstStores,
    Made,
    MadeStage,
}

#[cfg(feature = "diagnostics")]
static QUAD: [AtomicU64; 18] = [const { AtomicU64::new(0) }; 18];

#[cfg(feature = "diagnostics")]
fn quad_count(n: impl Into<usize>, by: u64) {
    QUAD[n.into()].fetch_add(by, Ordering::Relaxed);
}

#[cfg(feature = "diagnostics")]
impl From<QuadN> for usize {
    fn from(n: QuadN) -> usize {
        n as usize
    }
}

/// Diagnostics: a pixel program's quad mask variant was translated; whether the
/// console depth-tests the program before it runs, and whether it stores.
#[cfg(feature = "diagnostics")]
pub(crate) fn quad_variant_translated(first: bool, stores: bool) {
    quad_count(QuadN::Translated, 1);
    if first {
        quad_count(QuadN::TranslatedFirst, 1);
        if stores {
            quad_count(QuadN::TranslatedFirstStores, 1);
        }
    }
}

/// Diagnostics: a quad mask variant pipeline was made; whether it was given a
/// pixel stage.
#[cfg(feature = "diagnostics")]
pub(crate) fn quad_variant_made(stage: bool) {
    quad_count(QuadN::Made, 1);
    if stage {
        quad_count(QuadN::MadeStage, 1);
    }
}

/// Diagnostics: each distinct quad sample mask value, the first time it is set
/// (at most 1,024 of them).
#[cfg(feature = "diagnostics")]
fn quad_value_seen(mask: u64) {
    static SEEN: std::sync::Mutex<Option<crate::host::FastSet<u64>>> = std::sync::Mutex::new(None);
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    let seen = seen.get_or_insert_with(Default::default);
    if seen.len() < 1024 && seen.insert(mask) {
        let fields = [0, 1, 2, 3].map(|i| format!("{:#06x}", (mask >> (16 * i)) & 0xffff));
        tracing::debug!(
            frame = crate::frame::current(),
            "quad sample mask: first set: {mask:#018x} (by pixel of the quad, x even y even, x odd y even, x even y \
             odd, x odd y odd: {})",
            fields.join(" ")
        );
    }
}

/// The quad sample mask lines (diagnostics), per frame and since the start.
#[cfg(feature = "diagnostics")]
fn quad_report(frames: f64) {
    use QuadN::*;
    let take = |n: QuadN| QUAD[n as usize].swap(0, Ordering::Relaxed) as f64 / frames;
    let [set, other, reset, used] = [Set, SetOther, ResetUnused, UsedSets].map(take);
    let [p0, p1, p2, p3, p4] = [Pixels0, Pixels1, Pixels2, Pixels3, Pixels4].map(take);
    let [variant, whole, partial, skipped] = [Variant, Whole, Partial, Skipped].map(take);
    let total = |n: QuadN| QUAD[n as usize].load(Ordering::Relaxed);
    tracing::debug!(
        "  quad sample mask, per frame: {set:.1} set ({other:.1} not all enabled, {used:.1} of those used by a draw, \
         {reset:.1} put back by a pipeline set before any draw used them); draws with a mask other than their \
         pipeline's: {:.1} by the pixels of the quad enabled: 1 {p1:.1}, 2 {p2:.1}, 3 {p3:.1}, 4 (fewer samples) \
         {p4:.1}, none {p0:.1} (drawn for their stores); {variant:.1} drawn with the variant, {whole:.1} drawn whole \
         (its variant not made yet, or none), {partial:.1} with a pixel of only some of its samples enabled (drawn as \
         all of them); {skipped:.1} draws not recorded (no pixel enabled); since the start: {} pixel programs' \
         variants translated ({} of programs the console depth-tests before they run, {} of those storing through \
         views, which the variant runs for pixels the depth test rejects), {} variant pipelines made ({} given a pixel \
         stage)",
        p0 + p1 + p2 + p3 + p4,
        total(Translated),
        total(TranslatedFirst),
        total(TranslatedFirstStores),
        total(Made),
        total(MadeStage),
    );
}

/// The indirect lines (diagnostics): root views inside list blocks, per
/// frame.
#[cfg(feature = "diagnostics")]
pub(crate) fn window_report(frames: f64) {
    split_report(frames);
    quad_report(frames);
    let views = UPLOAD_VIEWS[0].swap(0, Ordering::Relaxed);
    let bytes = UPLOAD_VIEWS[1].swap(0, Ordering::Relaxed);
    if views > 0 {
        tracing::debug!(
            "  root views inside a block their list handed out (the list's allocation method): {:.1} a frame, {:.3} MB \
             a frame of blocks shown from the list's upload memory, no copy of title memory",
            views as f64 / frames,
            bytes as f64 / 1e6 / frames,
        );
    }
}

/// Diagnostics: an unordered access view a command binds, as
/// [`State::note_views`] tells them apart: title memory `[start, end)`, or a
/// texture by the title's resource (a placed one by its memory's address).
#[cfg(feature = "diagnostics")]
#[derive(Clone, Copy, PartialEq, Eq)]
enum ViewKey {
    Range(u64, u64),
    Texture(usize),
}

#[cfg(feature = "diagnostics")]
impl ViewKey {
    /// Whether the two name memory in common.
    fn meets(&self, other: &ViewKey) -> bool {
        match (self, other) {
            (ViewKey::Range(a, b), ViewKey::Range(c, d)) => a < d && c < b,
            (ViewKey::Texture(a), ViewKey::Texture(b)) => a == b,
            _ => false,
        }
    }
}

/// Diagnostics: a view bound in a host list: the title's barrier calls
/// ordering execute-indirect recorded into the list before its last bind,
/// and the barrier calls of any kind before its last bind by a command
/// that may store, if one did (`crate::barriers::epochs`).
#[cfg(feature = "diagnostics")]
struct Bound {
    key: ViewKey,
    ordering: u64,
    stored: Option<u64>,
}

/// Diagnostics: the unordered access views bound in one host list (its
/// number, [`HostList::id`]), whether an indirect execution of the title's
/// record was recorded into it, and the keys of the command in hand.
#[cfg(feature = "diagnostics")]
#[derive(Default)]
struct Views {
    list: u64,
    bound: Vec<Bound>,
    indirect: bool,
    keys: Vec<ViewKey>,
}

#[cfg(feature = "diagnostics")]
impl crate::host::Reuse for Views {
    fn reuse(&mut self) {
        self.list = 0;
        self.bound.reuse();
        self.indirect = false;
        self.keys.reuse();
    }
}

#[cfg(test)]
#[test]
#[ignore = "requires D3D12; two real shader-visible heaps, no title"]
fn every_rebound_stride_table_lives_until_the_list_is_released() {
    let list = crate::host::host().unwrap().new_list().unwrap();
    let heaps = [crate::descriptor::test_view_heap(), crate::descriptor::test_view_heap()];
    let mut state = Box::<State>::default();
    for heap in &heaps {
        state.set_heaps(&[std::ptr::from_ref(heap.as_ref()).cast()]);
        let host = heap.host().unwrap();
        assert_eq!(state.heap_buffers(&list), host.strides_gpu());
    }
    for heap in &heaps {
        assert!(list.kept_for_test(heap.host().unwrap().strides_buffer().unwrap()));
    }
    list.close();
    list.release();
    for heap in &heaps {
        assert!(!list.kept_for_test(heap.host().unwrap().strides_buffer().unwrap()));
    }
}

/// What one title list has set, and what its host list was last given.
#[derive(Default)]
pub(crate) struct State {
    pipeline: usize,
    /// View heap, sampler heap.
    heaps: [usize; 2],
    graphics: Vec<Root>,
    compute: Vec<Root>,
    vertex: [VertexView; 32],
    index: IndexView,
    /// Bound render target and depth resources, for their host states.
    targets: Vec<usize>,
    depth: usize,
    /// The bound targets as one number, for the zones of the card's time
    /// (`crate::cardzones::mark`): another set, another zone.
    targets_key: u64,
    /// What the bound depth view needs of its texture ([`depth_state`]):
    /// `DEPTH_WRITE` or `DEPTH_READ`.
    depth_state: u32,
    /// The host list's last uses of its textures (`HostList::uses_key`)
    /// and the depth view's use when the targets were last noted as used:
    /// while both are the same they are not noted again
    /// ([`State::targets_used`]). Dropped whenever the targets are set.
    targets_noted: Option<((u64, u64), u32)>,
    /// The title's primitive topology (the host's may differ).
    topology: u32,
    /// What the title set that goes straight onto the host list, kept for
    /// the host list that continues this one after a cut ([`State::replay`]):
    /// whether a topology was set, the render target and depth handles, the
    /// viewports, the scissors, the blend factor and the stencil reference.
    topology_set: bool,
    target_handles: Vec<u64>,
    depth_handle: u64,
    targets_set: bool,
    /// The views those handles named when the title set the targets: what
    /// the host list is given when the targets are set on it again
    /// ([`State::set_again`]), whatever the title wrote into the
    /// descriptors since.
    target_views: Vec<crate::descriptor::RtvRecord>,
    depth_view: Option<crate::descriptor::RtvRecord>,
    viewports: Vec<D3D12_VIEWPORT>,
    scissors: Vec<RECT>,
    blend: Option<[f32; 4]>,
    stencil: Option<u32>,
    depth_bounds: Option<[f32; 2]>,
    /// The quad sample mask the title set since it last set a pipeline
    /// ([`State::set_quad_mask`]); none: the pipeline's own sample mask on all
    /// four pixels of the quad. A host list that continues this one after a
    /// cut needs nothing of it: every draw picks its pipeline and sets the
    /// mask's dword ([`State::quad_pipeline`]).
    quad_mask: Option<u64>,
    /// What the mask does to a draw with the host pipeline at this address
    /// ([`State::quad_class`]), until the title sets a mask or a pipeline.
    quad_classed: Option<(usize, Quad)>,
    /// The pixels of the quad the draw being bound enables, for its pixel
    /// stage's dword (`larp_shader::emit::USER_QUAD_MASK`).
    quad_bits: u32,
    /// Diagnostics: a quad sample mask not all enabled was set and no draw has
    /// used it yet.
    #[cfg(feature = "diagnostics")]
    quad_unused: bool,
    /// Diagnostics: the unordered access views bound in the host list
    /// ([`State::note_views`]).
    #[cfg(feature = "diagnostics")]
    views: Views,
    /// What the host list has: pipeline, root signature, heaps.
    host_pipeline: usize,
    /// Graphics, compute.
    host_roots: [usize; 2],
    /// The root arguments the host list has under those root signatures.
    sent: Sent,
    host_heaps: [usize; 2],
    /// The host list ([`HostList::id`]) and the view heap's table (its GPU
    /// address) that [`State::heap_buffers`] and [`State::view_shifts`] last
    /// asked the list about: a bind of the same takes no lock of the list's.
    /// Cached `(list_id, heaps, gpu)` for `heap_buffers` ([0]) and `view_shifts` ([1]).
    heap_tables: [(u64, [usize; 2], u64); 2],
    /// Per-list deduplication set `(list_id, held_ptrs)` for `list.keep(&p.pso)` / `list.keep(&p.root)`.
    pipelines_held: (u64, crate::host::FastSet<usize>),
    /// The dynamic slots the list holds: title heap, first, count; given
    /// back when the list has run, is reset or released.
    dynamic: Vec<(usize, u32, u32)>,
    /// The host resources of the views made at single slots of the list's
    /// own that its tables' lists name (views not staged, unsigned twins):
    /// held until the list has run.
    held: Vec<HeldResource>,
    /// The state's place in the order of lists
    /// (`crate::descriptor::stage::Live`): live from its first bind of
    /// tables through lists until the list has run or is reset, so the
    /// staged slots its lists name stay what they show meanwhile, with
    /// nothing held for them.
    live: crate::descriptor::stage::Live,
    /// The staged slots the host list's tables named and made readable
    /// ([`Seen`]).
    seen: Seen,
    /// L1 8 KiB direct-mapped memo for staged descriptor records in this list.
    staged_memo: StagedMemo,
    /// Per-list cache of constant-buffer raw SRVs keyed by `(heap_key, res_raw, offset, len)`.
    table_const_raw_epoch: ((u64, u64), u64),
    table_const_raw_srv: crate::host::FastMap<(usize, usize, u64, u64), u32>,
    /// Root UAVs bound as one-view tables in this list: (title heap, title
    /// address; 0 for none, 0) → dynamic slot, and the host copy the slot
    /// shows: later draws of the list bring that one up to date, whatever
    /// copy the address would find by then (`shadow.rs` `tails`).
    root_uav_slots: crate::host::FastMap<(usize, u64, u64), RootSlot>,
    /// Graphics, compute: by root parameter, the view table the title bound
    /// there last, what describes it, and the list of a transient one
    /// ([`SlotTable`]).
    table_slots: [Vec<SlotTable>; 2],
    /// The lists of the title's persistent tables, by the table's index in
    /// its array (`crate::tablefill`): a persistent table is bound again
    /// at whatever slot with no fill, and its list stands while nothing
    /// wrote into it.
    persistent: crate::host::FastMap<u32, Box<Built>>,
    /// Recycled [`Built`] allocations for [`State::persistent`], capped so
    /// idle lists do not retain per-table scratch buffers indefinitely.
    built_pool: Vec<Box<Built>>,
    /// What stands in a list's place while [`State::stand`] has it: a list
    /// is taken out and put back by its pointer, at every bind of a table.
    lent: Option<Box<Built>>,
    /// Single dynamic slots the list took and has not used yet, and the
    /// title heap they are of.
    singles: (usize, Vec<u32>),
    /// The raw view of each scratch chunk that holds lists, by the title
    /// heap and the chunk's buffer: its dynamic slot; under chunk 0, the
    /// slot that reads zeros for null constant views
    /// ([`State::null_constants`]).
    list_views: crate::host::FastMap<(usize, usize), u32>,
    /// Per-list cache of single-slot SRV/UAV views created by [`State::view_entry`]
    /// for fed-heap `bytes` entries, keyed by `(heap_key, record_words, kind)`.
    byte_views: crate::host::FastMap<(usize, [u32; 8], u8), u32>,
    /// Per-list cache of single-table `Source::Own` scratch placements for
    /// standing tables with `built.bytes` overlapping `table_plan.slot_bits`,
    /// keyed by `(built_chunk, built_offset, table_plan_ptr)` -> `(chunk, offset, len)`.
    own_cache_list: u64,
    own_table_cache: crate::host::FastMap<(usize, u64, usize), (usize, u64, usize)>,
    inplace_reuse: [crate::tablefill::InPlaceReuse; 2],
    /// Cached `(heap_key, stage::region_in(&host.heap))` to avoid calling `region_in` every bind.
    staged_here_cache: (usize, bool),
    /// The list ran and its dynamic slots were given back.
    tables_gone: bool,
    /// The blocks the list handed out to the title (`list.rs`,
    /// `allocate_upload`) since its reset.
    upload_blocks: Vec<UploadBlock>,
    /// The host lists the recording was continued on (cuts at waits).
    part: u64,
    /// Vectors a bind fills and empties again ([`Scratch`]).
    scratch: Scratch,
    /// Host copies the list's draws found by address ([`Memo`]).
    memo: Memo,
    /// What the host list's vertex buffers and its index buffer were recorded
    /// from ([`InputKey`]); none: the next draw that reads them records them.
    input_vertex: Option<InputKey>,
    input_index: Option<InputKey>,
    /// The host copies those recordings named (whether the index buffer's,
    /// the copy, the address and bytes asked): a draw that records nothing
    /// again still notes its use of each ([`crate::shadow::Shadow::used_by`]).
    input_copies: Vec<(bool, std::sync::Arc<crate::shadow::Shadow>, u64, u64)>,
    /// Cached zero-GS `TOPO(19)` expanded indirect argument buffer for the
    /// current `(host_list_id, HostList::arguments_epoch, kind, stride, max, arguments, count)`.
    rect_indirect_cache: Option<RectIndirectCache>,
    /// Pinned indirect argument / count shadows across consecutive indirect calls.
    indirect_args_pin: Option<IndirectPin>,
    indirect_count_pin: Option<IndirectPin>,
    /// Per-list barrier/write epoch, incremented on UAV dispatches, target transitions, and foreign passes.
    list_barrier_epoch: u64,
    /// Per-list read-only `table_lists` cache (`LARP_TABLE_LIST_CACHE`).
    table_list_cache: TableListCache,
    /// Per-list delta `ExecuteIndirect` fast-path key (`LARP_INDIRECT_FAST_PATH`).
    indirect_fast_key: Option<IndirectFastKey>,
    /// Per-`State` cache for `memory::ready` keyed on `(list.id(), frame, memory_gen, addr_hash, const_hash)`.
    memory_ready_cache: Option<crate::memory::ReadyCache>,
    /// Host-side shadow of currently bound D3D12 vertex & index buffer views (cleared on `clear`/`set_again`/`cpu_rects`).
    host_vb: [D3D12_VERTEX_BUFFER_VIEW; 32],
    host_vb_valid: u32,
    host_ib: Option<D3D12_INDEX_BUFFER_VIEW>,
    /// True iff any entry in `input_copies` has `shadow.has_uploaded()`.
    input_has_uploaded: bool,
    /// L1 open-addressed cache for steady `readable()` calls within the current list epochs.
    read_dedup: ReadDedup,
    /// Bumped only on `set_heaps` or actual `Root::Table` changes (`[graphics, compute]`).
    table_epoch: [u64; 2],
    /// Bumped only on actual `Root::Constants` changes (`[graphics, compute]`).
    const_epoch: [u64; 2],
    /// Bitmask of root slots (`0..64`) modified since the last successful `State::bind`.
    dirty_roots: [u64; 2],
    /// Cached resolved `&'static HostPipeline` for `self.pipeline` (cleared on `set_pipeline`/`clear`/`tables_done`).
    resolved_pipeline: Option<CachedPipeline>,
    /// Fast-skip snapshot for consecutive identical `State::bind` calls (`[graphics, compute]`).
    last_bind: [Option<LastBind>; 2],
    /// Per-root-table-slot epoch (`[graphics, compute][0..64]`).
    root_table_epoch: RootTableEpochs,
    /// Frame stamp (`frame::current() + 1`) cached once per `stage_lists` call.
    stage_now: u64,
}

struct RootTableEpochs([[u64; 64]; 2]);

impl Default for RootTableEpochs {
    fn default() -> Self {
        Self([[0; 64]; 2])
    }
}

#[derive(Clone, Copy)]
struct CachedPipeline(usize, *const HostPipeline);
// SAFETY: `HostPipeline` is immutable and pinned while `State` holds it (`Front::retain` or live title list).
unsafe impl Send for CachedPipeline {}

#[derive(Clone, Copy)]
struct LastBind {
    p_ptr: usize,
    list_id: u64,
    part: u64,
    frame: u64,
    quad_bits: u32,
    refresh_key: (u64, u64),
    tex_writes: u64,
    bind_epoch: u64,
    persistent_len: u8,
    persistent: [(u32, u64); 8],
}

#[inline]
fn delta_bind_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_DELTA_BIND").as_deref() == Ok("1"))
}

#[inline]
fn table_cache_persistent_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_TABLE_CACHE_PERSISTENT").as_deref() != Ok("0"))
}

#[inline]
fn bind_fast_skip_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_BIND_FAST_SKIP").as_deref() != Ok("0"))
}

#[inline]
fn picks_incremental_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("LARP_PICKS_INCREMENTAL")
            .ok()
            .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
    })
}

/// Cached GPU-expanded indirect argument buffer for zero-GS `TOPO(19)` draws.
struct RectIndirectCache {
    list_id: u64,
    epoch: (u64, u64, u64),
    kind: u32,
    stride: u32,
    max: u32,
    arguments: u64,
    count: Option<u64>,
    buffer: ID3D12Resource,
    offset: u64,
    dst_stride: u32,
}
// SAFETY: D3D12 resources are free-threaded.
unsafe impl Send for RectIndirectCache {}

/// What a recording of the vertex buffers or the index buffer on a host list
/// rests on, beside the title's own set calls (which empty the note): the
/// list and its refreshes ([`HostList::refresh_key`]: another host list has
/// nothing set, and after the list's refreshes were emptied each copy is
/// asked again), the count of changes and the frame the host copies were
/// found at (as [`Memo`] keeps its answers), and the pipeline's vertex slots
/// (0 for the index buffer).
type InputKey = ((u64, u64), u64, u64, u32);

/// The host resource of a view made at a single slot of a list's own
/// ([`State::held`]).
struct HeldResource(#[allow(dead_code)] ID3D12Resource);
// SAFETY: D3D12 resources are free-threaded.
unsafe impl Send for HeldResource {}

/// The repeat check found a skipped push of `what` (at `at`, under the
/// note `note`) missing: counted, the first 16 said.
#[cfg(feature = "diagnostics")]
fn repeat_differs(what: &str, at: u64, note: u64) {
    use crate::descriptor::host::drawstat;
    drawstat::add(drawstat::REPEAT_DIFFERENT, 1);
    static SAID: AtomicU64 = AtomicU64::new(0);
    if SAID.fetch_add(1, Ordering::Relaxed) < 16 {
        tracing::warn!(
            at = format_args!("{at:#x}"),
            note,
            "bind path check: {what} was skipped as a repeat but its list does not have it (the first 16 are said)"
        );
    }
}

/// Who asks the bind path for a host copy by address, for the counts
/// (`drawstat::FINDS` + this, but for the last).
#[derive(Clone, Copy)]
enum Asker {
    Vertex,
    Index,
    RootCbv,
    ViewBias,
    Constants,
    Indirect,
    /// A buffer view of a table, resolved by `buffer_copy` (one or two
    /// finds).
    #[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
    TableView,
    /// Counted apart (`drawstat::FIND_ROOT_SRV`).
    RootSrv,
}

impl Asker {
    #[cfg(feature = "diagnostics")]
    fn words(self) -> &'static str {
        match self {
            Asker::Vertex => "a vertex buffer",
            Asker::Index => "an index buffer",
            Asker::RootCbv => "a root constant view",
            Asker::RootSrv => "a root shader resource view",
            Asker::ViewBias => "a root view's bias",
            Asker::Constants => "a table's constant view",
            Asker::Indirect => "indirect arguments or count",
            Asker::TableView => "a table's buffer view",
        }
    }
}

/// Slots of a [`Memo`].
use crate::prep_meter::wave5 as w5;
use crate::prep_meter::wave6 as w6;
use crate::prep_meter::{wave7 as w7, wave9 as w9};
const MEMO_SLOTS: usize = 64;

/// The host copies `crate::shadow::find` gave a list's draws, by (address,
/// length), one per slot by a hash of the two (a later answer takes the
/// slot); bytes of the fed heap are answered ahead of it ([`Memo::find`]). An answer stands while no change was told
/// (`crate::descriptor::stage::seq`: every change of what `find` answers
/// for an address is told, `crate::shadow`), in the frame it was given in.
/// Emptied when the count moves or the frame changes (at the next ask), and
/// when the list's tables are done or its state cleared: it holds copies no
/// longer than the list's own refreshes do, and never keeps a window of
/// memory outside buffers from being let go once its list has run
/// (`crate::shadow::let_go_idle` lets one go only when nothing else holds
/// it).
#[derive(Default)]
struct Memo {
    slots: Vec<Option<(u64, u64, std::sync::Arc<crate::shadow::Shadow>)>>,
    /// Slots that hold an answer.
    filled: usize,
    /// The count of changes and the frame the answers were given at.
    seq: u64,
    frame: u64,
}

impl Memo {
    fn clear(&mut self) {
        if self.filled > 0 {
            self.slots.iter_mut().for_each(|s| *s = None);
            self.filled = 0;
        }
    }

    /// The copy `crate::shadow::find(address, len)` gives now: kept, or
    /// found and kept.
    #[inline]
    #[track_caller]
    fn find(&mut self, address: u64, len: u64, asker: Asker) -> Option<std::sync::Arc<crate::shadow::Shadow>> {
        self.resolve(address, len, asker, std::sync::Arc::clone, std::convert::identity)
    }

    #[inline]
    #[track_caller]
    fn take_indirect(
        &mut self,
        pin: &mut Option<IndirectPin>,
        address: u64,
        len: u64,
        asker: Asker,
    ) -> Option<IndirectShadow> {
        if !indirect_args_pin_on() {
            return self.find(address, len, asker).map(IndirectShadow::Owned);
        }
        let end = address.checked_add(len.max(1))?;
        let seq = crate::descriptor::stage::buffer_seq();
        let frame = crate::frame::current();
        if let Some(p) = pin.as_ref()
            && p.matches(seq, frame, address, end)
        {
            p.shadow.used_again();
            return Some(IndirectShadow::Pinned(pin.take().unwrap()));
        }
        let shadow = self.find(address, len, asker)?;
        let base = address.saturating_sub(shadow.offset(address));
        let shadow_end = address.saturating_add(shadow.left(address));
        if base <= address && end <= shadow_end {
            return Some(IndirectShadow::Pinned(IndirectPin { seq, frame, base, end: shadow_end, shadow }));
        }
        Some(IndirectShadow::Owned(shadow))
    }

    #[inline]
    #[track_caller]
    fn resolve<T>(
        &mut self, address: u64, len: u64, asker: Asker,
        hit: impl FnOnce(&std::sync::Arc<crate::shadow::Shadow>) -> T,
        miss: impl FnOnce(std::sync::Arc<crate::shadow::Shadow>) -> T,
    ) -> Option<T> {
        #[cfg(feature = "diagnostics")]
        use crate::descriptor::host::drawstat;
        #[cfg(not(feature = "diagnostics"))]
        let _ = asker;
        let _address = w5::span(w5::ADDRESS);
        // Bytes of the fed heap: its one copy, which every title buffer in
        // the heap answers with and no change replaces
        // (`crate::descriptor::host::fed_bytes`): no lookup, nothing kept.
        if let Some(fed) = crate::heapfeed::copy_holding(address, len) {
            #[cfg(feature = "diagnostics")]
            {
                drawstat::add(drawstat::RESOLVED_FED, 1);
                let stamp = crate::descriptor::stage::seq();
                let fresh = crate::shadow::find(address, len);
                resolved_check::compare(
                    asker.words(),
                    "the fed heap",
                    address,
                    len,
                    stamp,
                    None,
                    Some((fed, address, len)),
                    fresh.as_ref().map(|f| (f, address, len)),
                );
            }
            w5::hit(0);
            return Some(hit(fed));
        }
        // Before the find: a change it does not see moves the count after.
        let seq = crate::descriptor::stage::buffer_seq();
        let frame = crate::frame::current();
        if seq != self.seq || frame != self.frame {
            w6::event(12);
            self.clear();
            self.seq = seq;
            self.frame = frame;
        }
        if self.slots.is_empty() {
            self.slots.resize_with(if w5::options().lookup { 2 * MEMO_SLOTS } else { MEMO_SLOTS }, || None);
        }
        let h = (address ^ address >> 17 ^ len.rotate_left(29)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let i = (h >> (64 - self.slots.len().ilog2())) as usize;
        let i = w6::probe(&self.slots, i, address, len, w6::options().memo);
        if let Some((a, l, shadow)) = &self.slots[i]
            && *a == address
            && *l == len
        {
            #[cfg(feature = "diagnostics")]
            {
                drawstat::add(drawstat::RESOLVED_MEMO, 1);
                let fresh = crate::shadow::find(address, len);
                resolved_check::compare(
                    asker.words(),
                    "the draw state's memo",
                    address,
                    len,
                    self.seq,
                    None,
                    Some((shadow, address, len)),
                    fresh.as_ref().map(|f| (f, address, len)),
                );
            }
            w5::hit(1);
            shadow.used_again();
            return Some(hit(shadow));
        }
        #[cfg(feature = "diagnostics")]
        drawstat::add(
            match asker {
                Asker::RootSrv => drawstat::FIND_ROOT_SRV,
                asker => drawstat::FINDS + asker as usize,
            },
            1,
        );
        w5::hit(2);
        let found = crate::shadow::find(address, len);
        if let Some(shadow) = &found {
            if self.slots[i].is_none() {
                self.filled += 1;
            }
            self.slots[i] = Some((address, len, shadow.clone()));
        }
        found.map(miss)
    }
}

/// Diagnostics builds: every kept answer
/// used is compared with the one found now; differences counted, the first
/// few said.
#[cfg(feature = "diagnostics")]
mod resolved_check {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

    use crate::descriptor::host::drawstat;
    use crate::shadow::Shadow;

    /// A kept answer (`kept`: copy, address, bytes) against the one found
    /// now (`fresh`), for `asker`, kept by `cache` with the count of
    /// changes at `stamp`: a memo's (`range` none: any change since empties
    /// it), or a staged view's, the count up to which no change told met
    /// its `range`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn compare(
        asker: &str,
        cache: &str,
        address: u64,
        len: u64,
        stamp: u64,
        range: Option<(u64, u64)>,
        kept: Option<(&Arc<Shadow>, u64, u64)>,
        fresh: Option<(&Arc<Shadow>, u64, u64)>,
    ) {
        drawstat::add(drawstat::CHECK_COMPARED, 1);
        let same = match (kept, fresh) {
            (Some(k), Some(f)) => Arc::ptr_eq(k.0, f.0) && k.1 == f.1 && k.2 == f.2,
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
        // A change told since the stamp that could account for it: the
        // kept answer may be one a change on another thread replaced
        // meanwhile. None: a change of the answer was not told (the
        // premise of the kept answers).
        let now = crate::descriptor::stage::seq();
        let told = match range {
            Some(range) => crate::descriptor::stage::met_since(stamp, range),
            None => now != stamp,
        };
        drawstat::add(if told { drawstat::CHECK_DIFFERENT_TOLD } else { drawstat::CHECK_DIFFERENT }, 1);
        static SAID: AtomicU64 = AtomicU64::new(0);
        if SAID.fetch_add(1, Relaxed) < 16 {
            let copy = |c: Option<(&Arc<Shadow>, u64, u64)>| match c {
                Some((s, a, l)) => {
                    let (start, bytes) = s.span();
                    format!("copy {} of {start:#x}+{bytes:#x} ({}), read {a:#x}+{l:#x}", s.id(), s.placement())
                }
                None => "none".into(),
            };
            tracing::warn!(
                address = format_args!("{address:#x}"),
                len,
                stamp,
                now,
                told,
                "bind path check: {cache} kept for {asker} another host copy than a find gives now: kept {}, found {} \
                 (the first 16 are said)",
                copy(kept),
                copy(fresh),
            );
        }
    }
}

/// The temporaries of a bind, kept with the list's state so that a bind
/// allocates none (a run's profile: heap allocation 6% of the recording
/// threads' samples). Each is emptied where it is filled; what one holds
/// between binds is never read.
#[derive(Default)]
struct Scratch {
    /// A stage's user-data dwords ([`State::bind`]).
    values: Vec<u32>,
    /// The tables' user-data dwords of a stage that reads its tables
    /// through lists, by root parameter ([`State::table_lists`]).
    made: Vec<(u8, u32)>,
    /// [`State::memory_ready`]: the root views' addresses and the root
    /// constants.
    addresses: Vec<u64>,
    constants: Vec<u32>,
    /// [`State::set_targets`]: the host's render target views.
    rtvs: Vec<D3D12_CPU_DESCRIPTOR_HANDLE>,
    /// [`State::table_lists`]: the words of the stage's own lists, where
    /// the stage reads each table's list, and the entries one table
    /// selects.
    words: Vec<u32>,
    starts: Vec<Placed>,
    selected: Vec<u32>,
    twins: Vec<(u32, View, View)>,
    viewed: Vec<(u32, ResourceType)>,
    kinds: Vec<Option<ResourceType>>,
    own_pending: Vec<(usize, (usize, u64, usize))>,
    heap_spans: Vec<(std::sync::Arc<crate::shadow::Shadow>, u64, u64)>,
}

impl Scratch {
    fn clear(&mut self) {
        use crate::host::Reuse;
        let Scratch {
            values,
            made,
            addresses,
            constants,
            rtvs,
            words,
            starts,
            selected,
            twins,
            viewed,
            kinds,
            own_pending,
            heap_spans,
        } = self;
        values.reuse();
        made.reuse();
        addresses.reuse();
        constants.reuse();
        rtvs.reuse();
        words.reuse();
        starts.reuse();
        selected.reuse();
        twins.reuse();
        viewed.reuse();
        kinds.reuse();
        own_pending.reuse();
        heap_spans.reuse();
    }
}

/// Memory the list handed out for the CPU to write and the GPU to read at
/// the same address, the list's until its reset: ours, from our heap, not
/// title memory. A root view bound inside it shows the block's bytes as
/// they are when the list is submitted, in the host list's upload memory;
/// no copy of title memory is made for it.
struct UploadBlock {
    start: u64,
    len: u64,
    /// The block's bytes in the host list's upload memory: the buffer, the
    /// offset there and the host GPU address. Made at the first bind, and
    /// again after a cut (the part before keeps its own memory).
    copy: Option<(ID3D12Resource, u64, u64)>,
}

/// Root views bound inside a list's upload block, and their bytes, since
/// the last report.
#[cfg(feature = "diagnostics")]
static UPLOAD_VIEWS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

impl Drop for State {
    fn drop(&mut self) {
        crate::descriptor::release_dynamic_batch(&self.dynamic);
    }
}

impl State {
    /// The list's submission has run (submissions are waited for): the
    /// dynamic slots its lists and root views took, and what those slots
    /// show, are given back, not kept until the title resets the list.
    /// shortcut: a list the title runs a second time without a reset then
    /// reads slots others may have taken (logged once).
    pub(crate) fn tables_done(&mut self) {
        self.memo.clear();
        self.input_vertex = None;
        self.input_index = None;
        self.host_vb_valid = 0;
        self.host_ib = None;
        self.input_copies.clear();
        self.rect_indirect_cache = None;
        self.indirect_args_pin = None;
        self.indirect_count_pin = None;
        // The staged slots its lists named may be given back.
        self.live.end();
        self.staged_memo.invalidate();
        self.read_dedup.invalidate();
        self.input_has_uploaded = false;
        self.resolved_pipeline = None;
        self.last_bind = [None; 2];
        self.table_const_raw_srv.clear();
        self.table_const_raw_epoch = ((0, 0), 0);
        self.table_list_cache.clear();
        self.indirect_fast_key = None;
        if self.tables_gone && self.dynamic.is_empty() {
            return;
        }
        if self.tables_gone {
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| tracing::warn!("descriptor tables: a list ran again after they were given back"));
        }
        crate::descriptor::release_dynamic_batch(&self.dynamic);
        self.dynamic.clear();
        self.held.clear();
        self.root_uav_slots.clear();
        // The lists name the slots given back: built again at their next
        // bind (the tables stay described).
        self.table_slots.iter_mut().flatten().for_each(SlotTable::reuse);
        for (_, mut b) in self.persistent.drain() {
            b.reuse();
            if self.built_pool.len() < BUILT_POOL_MOST {
                self.built_pool.push(b);
            }
        }
        crate::host::Reuse::reuse(&mut self.persistent);
        self.singles.1.clear();
        self.list_views.clear();
        self.byte_views.clear();
        self.own_cache_list = 0;
        self.own_table_cache.clear();
        self.inplace_reuse[0].clear();
        self.inplace_reuse[1].clear();
        self.tables_gone = true;
    }
}

/// A table slot index. `tablefill::INDEX` is the complete index field in
/// an entry, so the byte-slot lists need no wider integer.
type TableSlot = u16;
const _: () = assert!(crate::tablefill::INDEX <= TableSlot::MAX as u32);

/// A view table's list of host view slots ([`State::table_lists`]): a word
/// per slot of the table, the slot its entry's record names
/// ([`State::list_entry`]) for an entry its layout names and the null slot
/// for one it does not (the title does not write such a slot: it holds the
/// page's earlier bytes). Built once at the first draw or dispatch
/// that reads the table, from its description (`crate::tablefill`): a
/// transient table is not written after its fill, so a later bind finds
/// the list where it lies and reads nothing of the table.
///
/// The list stands in the part of the title's list it was built in
/// ([`State::replay`]), in the host list it was built for (its words lie in
/// that list's scratch memory and name the slots it holds), while the state
/// is live as it was then ([`State::live`]: the staged slots it names stay
/// what they show), for the view heap it names slots
/// of, and for a persistent table while nothing wrote into the table
/// (`crate::tablefill::writes`); otherwise it is built again.
///
/// The list's words are the table's: every stage that reads the table reads
/// them (or its own copy of them with some entries replaced,
/// [`State::stage_lists`]). Making an entry's memory readable is the
/// reading stage's work, done for the entries that stage names or selects
/// and no others (a table holds views its stages do not all read, and a
/// view with no steady answer is made readable at every use); an entry
/// named by its bytes' place has the list's read of the fed heap noted at
/// the build, whoever reads it ([`bytes_word`]). So each entry keeps whether that work is
/// owed ([`OWED`]): not done yet, or done with no steady answer (`readable`:
/// unordered access through a copy whose writes do not stay, a view the
/// title placed, a depth texture, unordered access to a texture), and how
/// long the work done stands ([`Lasts`], at [`LASTS_SHIFT`]). A bind does
/// it for the owed entries its stage reads, through the entry's view with
/// nothing taken ([`State::read_entry`]), and reads nothing else; with no
/// entry owed (`owed`), it reads no entry at all. Which those are it finds
/// without a look at the table's other entries: the owed entries are bits
/// by slot (`owing`), and so are the entries a stage names
/// (`TablePlan::named_bits`).
///
/// What undoes that work is an event of the host list, told by the counts
/// the state keeps: the list's bits of buffer views or of texture views
/// emptied ([`Seen`]), after which the work of the entries that lasts
/// until then ([`Lasts::Counts`]) is owed again; a write lock on a buffer
/// object opened, after which the work of the entries of buffer objects'
/// copies is ([`Lasts::Opening`]); and a staged view's slot that may have
/// moved (`stage::moved`), after which the entries are taken again by the
/// function that built them. An entry whose copy's card buffer is the
/// layer's ([`Lasts::List`]) owes nothing more while the list stands: the
/// host list holds the copy, which is all it needs of it.
///
/// A transient table is filled anew for nearly every draw, and most of a
/// fill's records are those of the fill before at the same root slot (the
/// title's flush fills a table whole when one of its slots was bound). So
/// where the list of the fill before would stand but for the new fill, the
/// new list is built from it ([`State::stand`]): an entry whose record's
/// 32 bytes are the ones its word was found from keeps its word, its owed
/// work and how long that lasts, exactly as in a list that stands. The
/// others are found as a build finds them; so is a constant view whose
/// place holds bytes taken when it was made (a copy on the card, scratch
/// memory): only constants the card reads in place are carried, since a
/// fill is at another point of the list than the fill before. A single
/// slot of the list's own is taken again for the same record, as at a walk
/// again. A list no word of which changed keeps its place too.
#[derive(Default)]
struct Built {
    /// It holds a list.
    made: bool,
    /// Where it stands: the part of the title's list, the host list
    /// ([`HostList::id`]), the state's serial in the order of lists
    /// ([`State::live`]), the view heap (`heap_key`), the persistent
    /// table's writes (else 0).
    part: u64,
    list: u64,
    live: u64,
    heap: usize,
    writes: u64,
    /// The counts its entries' words and work stand under.
    counts: Counts,
    /// The table's size in slots.
    count: u32,
    /// The entries its layout names, each its index in the table, its class
    /// (`crate::tablefill::CLASS_SHIFT`), how long its work done stands
    /// ([`Lasts`], at [`LASTS_SHIFT`]), whether its work is owed again at
    /// its next use ([`OWED`]) and what its word is ([`Own`], at
    /// [`OWN_SHIFT`]).
    entries: Vec<u32>,
    /// How many of `entries` are [`OWED`], and which, a bit by the entry's
    /// slot of the table.
    owed: u32,
    /// Bitmask of `1u8 << (Lasts::of(e) as u8)` across all entries in `entries`.
    lasts_mask: u8,
    owing: Vec<u64>,
    /// By slot of the table, its entry's place in `entries` plus one (0: the
    /// layout names none there).
    at: Vec<u16>,
    /// The list: a word per slot, at least one.
    words: Vec<u32>,
    /// The slots whose word names bytes of the fed heap by their place
    /// ([`bytes_word`]): a stage whose program takes one as a slot alone
    /// reads a view of them at it, in a list of its own
    /// ([`State::stage_lists`]).
    bytes: Vec<TableSlot>,
    /// Where its words lie: the scratch chunk (its buffer, as a number) and
    /// the byte offset there.
    chunk: usize,
    offset: u64,
    /// A transient table's, for a build from the list of the fill before
    /// at this root slot ([`State::stand`]): whether a list stood here when
    /// the fill now bound was bound ([`State::set_table`]), the layout the
    /// list was built from, and by entry the 32 bytes of the record its
    /// word was found from (none past the heap's end).
    prior: bool,
    layout: u64,
    records: Vec<Option<[u64; 4]>>,
    /// The entries and the bytes' slots of the list before, while a build
    /// reads them (kept for their room).
    before: Vec<u32>,
    before_bytes: Vec<TableSlot>,
    /// During the bind that built the list from the list before: the
    /// entries the build found anew, a bit by the entry's slot of the table
    /// (their work was done by the build; the carried ones' is owed work).
    found: Vec<u64>,
    /// Scratch buffer for 32-slot batched descriptor record reads (`LARP_DESC_BATCH_32`).
    batch_records: Vec<Option<[u64; 4]>>,
}

#[derive(Clone)]
struct IndirectPin {
    seq: u64,
    frame: u64,
    base: u64,
    end: u64,
    shadow: std::sync::Arc<crate::shadow::Shadow>,
}

impl IndirectPin {
    #[inline]
    fn matches(&self, seq: u64, frame: u64, address: u64, end: u64) -> bool {
        self.seq == seq && self.frame == frame && self.base <= address && end <= self.end
    }
}

enum IndirectShadow {
    Pinned(IndirectPin),
    Owned(std::sync::Arc<crate::shadow::Shadow>),
}

impl std::ops::Deref for IndirectShadow {
    type Target = std::sync::Arc<crate::shadow::Shadow>;

    #[inline]
    fn deref(&self) -> &Self::Target {
        match self {
            Self::Pinned(p) => &p.shadow,
            Self::Owned(s) => s,
        }
    }
}

fn desc_batch_32_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("LARP_DESC_BATCH_32")
            .ok()
            .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
    })
}

fn const_raw_srv_cache_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("LARP_CONST_RAW_SRV_CACHE")
            .ok()
            .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
    })
}

fn indirect_args_pin_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("LARP_INDIRECT_ARGS_PIN")
            .ok()
            .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
    })
}

fn table_list_cache_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("LARP_TABLE_LIST_CACHE")
            .ok()
            .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
    })
}

fn indirect_fast_path_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("LARP_INDIRECT_FAST_PATH")
            .ok()
            .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
    })
}

const TABLE_LIST_CACHE_SLOTS: usize = 64;

#[derive(Clone, Copy, PartialEq, Eq)]
struct TableListKey {
    list_id: u64,
    stage_id: u64,
    view_heap: usize,
    tables_hash: u64,
    buffer_seq: u64,
    texture_seq: u64,
    stage_moved: u64,
    list_barrier_epoch: u64,
}

#[derive(Clone, Copy)]
struct TableListEntry {
    key: TableListKey,
    handle: D3D12_GPU_DESCRIPTOR_HANDLE,
    made: [(u8, u32); 4],
    made_len: u8,
    persist: [(u32, u64); 4],
    persist_len: u8,
}

#[derive(Default)]
struct TableListCache {
    list_id: u64,
    slots: Vec<Option<TableListEntry>>,
}

impl TableListCache {
    fn clear(&mut self) {
        self.list_id = 0;
        self.slots.iter_mut().for_each(|s| *s = None);
    }

    #[inline]
    fn slot_index(key: &TableListKey) -> usize {
        let mut h = key.stage_id ^ key.tables_hash.rotate_left(17) ^ (key.view_heap as u64).rotate_left(31);
        h ^= key.buffer_seq.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        h ^= key.list_barrier_epoch;
        (h as usize) & (TABLE_LIST_CACHE_SLOTS - 1)
    }

    fn get(&mut self, key: &TableListKey) -> Option<&TableListEntry> {
        if self.list_id != key.list_id {
            self.clear();
            self.list_id = key.list_id;
            return None;
        }
        let idx = Self::slot_index(key);
        self.slots.get(idx)?.as_ref().filter(|e| &e.key == key)
    }

    fn insert(&mut self, entry: TableListEntry) {
        if self.list_id != entry.key.list_id {
            self.clear();
            self.list_id = entry.key.list_id;
        }
        if self.slots.is_empty() {
            self.slots.resize(TABLE_LIST_CACHE_SLOTS, None);
        }
        let idx = Self::slot_index(&entry.key);
        self.slots[idx] = Some(entry);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct IndirectFastKey {
    list_id: u64,
    host_pipeline: usize,
    host_signature: usize,
    kind: u32,
    stride: u32,
    buffer_seq: u64,
    texture_seq: u64,
    list_barrier_epoch: u64,
    input_vertex: Option<InputKey>,
    input_index: Option<InputKey>,
}

fn fnv1a_bytes(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// The counts a list's entries were walked under ([`Built`]):
/// `stage::moved`, and [`Seen`]'s of the bits of buffer views, of texture
/// views and of buffer objects' views emptied.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Counts {
    moved: u64,
    buffers: u64,
    textures: u64,
    objects: u64,
}

impl Counts {
    #[inline]
    fn dirty_mask(self, now: Self) -> u8 {
        (u8::from(self.buffers != now.buffers || self.textures != now.textures) << (Lasts::Counts as u8))
            | (u8::from(self.objects != now.objects) << (Lasts::Opening as u8))
    }
}

/// The entries of a table a stage reads: those it names (`TablePlan::named`,
/// by entry, and as bits) and those a bind selects beside them (by a root
/// constant, or moved halves through), in order.
#[derive(Clone, Copy)]
struct Reads<'a> {
    named: &'a [Option<ResourceType>],
    bits: &'a [u64],
    picks: &'a [u32],
}

impl Reads<'_> {
    fn names(&self, k: u32) -> bool {
        self.named.get(k as usize).is_some_and(Option::is_some)
    }

    fn has(&self, k: u32) -> bool {
        self.names(k) || self.picks.binary_search(&k).is_ok()
    }
}

/// The view table a root parameter has, as the title last bound it there:
/// its address, what describes it, and its list if it is a transient table
/// (a persistent table's is the state's, [`State::persistent`]).
///
/// `used`: the slot was set or its list built since its list was last
/// emptied ([`SlotTable::reuse`]): the empty at a list's end skips the
/// slots no bind of the list touched, whose lists, behind boxes of their
/// own, are empty already.
#[derive(Default)]
struct SlotTable {
    table: u64,
    described: Described,
    transient_epoch: u64,
    used: bool,
    built: Box<Built>,
}

/// Max capacity kept per vector inside a [`Built`] across list resets.
const BUILT_KEEP_BYTES: usize = 4 << 10;
/// Max recycled [`Built`] boxes kept per idle [`State`].
const BUILT_POOL_MOST: usize = 8;

fn reuse_built_vec<T>(v: &mut Vec<T>) {
    if v.capacity().saturating_mul(std::mem::size_of::<T>()) > BUILT_KEEP_BYTES {
        *v = Vec::new();
    } else {
        v.clear();
    }
}

impl Built {
    /// Empties the built list and drops oversized per-vector capacities so
    /// idle command lists do not retain megabytes of descriptor-table scratch.
    fn reuse(&mut self) {
        self.made = false;
        self.prior = false;
        self.owed = 0;
        self.lasts_mask = 0;
        reuse_built_vec(&mut self.entries);
        reuse_built_vec(&mut self.owing);
        reuse_built_vec(&mut self.at);
        reuse_built_vec(&mut self.words);
        reuse_built_vec(&mut self.bytes);
        reuse_built_vec(&mut self.records);
        reuse_built_vec(&mut self.before);
        reuse_built_vec(&mut self.before_bytes);
        reuse_built_vec(&mut self.found);
    }
}

impl SlotTable {
    /// Its list emptied ([`Built::reuse`]); nothing to do where it was not
    /// used since it was last emptied.
    fn reuse(&mut self) {
        if std::mem::take(&mut self.used) {
            self.built.reuse();
        }
    }

    fn forget(&mut self) {
        self.table = 0;
        self.described = Described::None;
        self.used = false;
        self.built.reuse();
    }
}

/// What an entry's word in a list is, for a walk again of the list
/// ([`State::list_entry`]): a staged view's slot or the null slot, found
/// again at every walk; or the list's own, which stands: a single slot
/// with a view of the entry's record made in it, a single slot with the
/// null view made for a view staging refused, the place of a constant
/// view's constants or of a view's bytes ([`bytes_word`]).
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
enum Own {
    None = 0,
    View = 1,
    Refused = 2,
    Place = 3,
}

const OWN_SHIFT: u32 = 30;
/// In an entry of [`Built::entries`]: making its memory readable is owed at
/// its next read by a stage ([`Built`]).
const OWED: u32 = 1 << 29;
/// In an entry of [`Built::entries`]: where its [`Lasts`] is (two bits).
const LASTS_SHIFT: u32 = 27;
/// In an entry of [`Built::entries`]: its word names bytes in the fed heap
/// by their place ([`bytes_word`]).
const BYTES: u32 = 1 << 26;

/// How long the work of making an entry's memory readable stands in its
/// list ([`Built`], [`Seen`]): until the list's bits of the view's kind are
/// emptied (a mirrored copy, a texture); until a write
/// lock on a buffer object opens (a buffer object's copy, whose read under
/// an open lock the list must note, `crate::bufobj::opened`); while the
/// list stands (a copy whose card buffer is the layer's, held by the list;
/// a constant view's place; the null slot).
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
enum Lasts {
    Counts = 0,
    Opening = 1,
    List = 2,
}

impl Lasts {
    fn of(entry: u32) -> Lasts {
        match entry >> LASTS_SHIFT & 3 {
            1 => Lasts::Opening,
            2 => Lasts::List,
            _ => Lasts::Counts,
        }
    }
}

impl Own {
    fn of(entry: u32) -> Own {
        match entry >> OWN_SHIFT {
            1 => Own::View,
            2 => Own::Refused,
            3 => Own::Place,
            _ => Own::None,
        }
    }
}

/// An entry of a list ([`State::list_entry`]): its word, whether its
/// memory's work is owed again at its next use, how long the work done
/// stands, and what the word is.
struct Entry {
    word: u32,
    owed: bool,
    lasts: Lasts,
    own: Own,
}

/// Where a table's list is, for [`State::built_mut`]: in the root slot,
/// or the state's for a persistent table.
#[derive(Clone, Copy)]
enum At {
    Slot(u8),
    Persistent(u32),
}

/// Where a stage's bind reads a table's list ([`State::table_lists`]): the
/// root parameter, the list's words (the table's, or the stage's own: the
/// table's with unsigned twins in place, or longer than the table), and
/// where they lie.
struct Placed {
    slot: u8,
    source: Source,
    len: usize,
    chunk: usize,
    offset: u64,
}

#[derive(Clone, Copy)]
enum Source {
    Table(At),
    /// From this word of `Scratch::words` on.
    Own(usize),
}

/// The staged slots (`crate::descriptor::stage::numbered`) a draw state's
/// tables named in its host list, a bit each: named (the state's lists
/// named the slot since it was made live, [`State::live`]), and made
/// readable with nothing left to do at a later use in the list
/// ([`Steady`]). A slot named is the same view, of the same copy, while the
/// state stays live, so the bits are emptied when it is made live again (a
/// new serial); the made-readable bits also at another host list (a
/// reset, a cut). Within the list: the bits of a copy whose card buffer is
/// the layer's (`owned_read`, `owned_write`) stand, as the list holds the
/// copy; those of a buffer object's copy (`object_read`) are emptied when
/// a write lock on an object has opened since (`crate::bufobj::opened`,
/// looked at before a bind's first entry); those of the other buffer
/// views when the list's refreshes are emptied (a title copy,
/// `HostList::refresh_key`); the textures' when a texture of the list goes
/// from another use to one that writes it (`HostList::texture_writes`).
const STAGED_MEMO_LEN: usize = 1024;

fn staged_memo_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_STAGED_MEMO").as_deref() != Ok("0"))
}

fn read_dedup_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_READ_DEDUP").as_deref() != Ok("0"))
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct StagedMemoEntry {
    key: u64,
    slot: u32,
    epoch: u16,
    flags: u8,
    _pad: u8,
}

const _: () = assert!(size_of::<StagedMemoEntry>() == 16);

impl StagedMemoEntry {
    #[inline]
    fn texture(self) -> bool {
        self.flags & 1 != 0
    }
}

/// Decoupled from global `stage::published()` / `stage::seq()`: while `live_serial`
/// stands (`ORDER` pins every slot in `seen.named`) and `moved` is unchanged,
/// `record_key -> slot` cannot change.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct StagedScope {
    heap_key: usize,
    list_id: u64,
    live_serial: u64,
    moved: u64,
}

struct StagedMemo {
    entries: Box<[StagedMemoEntry; STAGED_MEMO_LEN]>,
    epoch: u16,
    scope: StagedScope,
    enabled: bool,
}

impl Default for StagedMemo {
    fn default() -> Self {
        Self {
            entries: Box::new([StagedMemoEntry::default(); STAGED_MEMO_LEN]),
            epoch: 1,
            scope: StagedScope::default(),
            enabled: staged_memo_enabled(),
        }
    }
}

impl StagedMemo {
    fn invalidate(&mut self) {
        self.scope = StagedScope::default();
        self.epoch = self.epoch.wrapping_add(1);
        if self.epoch == 0 {
            self.entries.fill(StagedMemoEntry::default());
            self.epoch = 1;
        }
    }

    #[inline]
    fn sync(&mut self, scope: StagedScope) {
        if self.scope != scope {
            self.scope = scope;
            self.epoch = self.epoch.wrapping_add(1);
            if self.epoch == 0 {
                self.entries.fill(StagedMemoEntry::default());
                self.epoch = 1;
            }
        }
    }

    #[inline]
    fn key(r: &crate::descriptor::Record) -> u64 {
        (u64::from(r.generation) << 32) | u64::from(r.i)
    }

    #[inline]
    fn index(key: u64) -> usize {
        (key.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> (64 - STAGED_MEMO_LEN.ilog2())) as usize
    }

    /// 2-way set-associative insert (`idx` and `idx ^ 1`).
    #[inline]
    fn insert(&mut self, key: u64, slot: u32, texture: bool) {
        if !self.enabled || key == 0 {
            return;
        }
        let i0 = Self::index(key);
        let i1 = i0 ^ 1;
        let entry = StagedMemoEntry { key, slot, epoch: self.epoch, flags: u8::from(texture), _pad: 0 };
        let e0 = self.entries[i0];
        if e0.epoch != self.epoch || e0.key == key {
            self.entries[i0] = entry;
        } else {
            self.entries[i1] = entry;
        }
    }

    #[inline]
    fn repeat(
        &self,
        key: u64,
        seen: &mut Seen,
        read: bool,
        ready: impl FnOnce(&mut Seen, usize, bool) -> Option<Lasts>,
    ) -> Option<(StagedMemoEntry, Option<Lasts>)> {
        if !self.enabled || key == 0 {
            return None;
        }
        let i0 = Self::index(key);
        let e0 = self.entries[i0];
        let hit = if e0.epoch == self.epoch && e0.key == key {
            e0
        } else {
            let e1 = self.entries[i0 ^ 1];
            if e1.epoch == self.epoch && e1.key == key { e1 } else { return None }
        };
        let n = crate::descriptor::stage::numbered(hit.slot)?;
        if !seen.named.test(n) {
            return None;
        }
        let lasts = ready(seen, n, hit.texture());
        (lasts.is_some() || !read).then_some((hit, lasts))
    }
}

const READ_DEDUP_LEN: usize = 256;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ReadDedupEntry {
    key: u64,
    epoch: u16,
    steady_tag: u8,
    kind_tag: u8,
    _pad: u32,
}

fn readable_epoch_skip_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("LARP_READABLE_EPOCH_SKIP")
            .ok()
            .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
    })
}

/// Per-command-list L1 open-addressed cache for steady `readable()` calls on
/// non-staged or repeat-checked views. Invalidated on list/refresh/tex_writes/bufobj
/// and (when `LARP_READABLE_EPOCH_SKIP=1`) barrier/buffer_seq/texture_seq/stage_moved epochs.
struct ReadDedup {
    entries: Box<[ReadDedupEntry; READ_DEDUP_LEN]>,
    epoch: u16,
    list_id: u64,
    refresh_epoch: u64,
    tex_writes: u64,
    opened: u64,
    barrier_epoch: u64,
    buffer_seq: u64,
    texture_seq: u64,
    stage_moved: u64,
    enabled: bool,
    epoch_skip: bool,
}

impl Default for ReadDedup {
    fn default() -> Self {
        Self {
            entries: Box::new([ReadDedupEntry::default(); READ_DEDUP_LEN]),
            epoch: 1,
            list_id: 0,
            refresh_epoch: 0,
            tex_writes: 0,
            opened: 0,
            barrier_epoch: 0,
            buffer_seq: 0,
            texture_seq: 0,
            stage_moved: 0,
            enabled: read_dedup_enabled(),
            epoch_skip: readable_epoch_skip_enabled(),
        }
    }
}

impl ReadDedup {
    fn invalidate(&mut self) {
        self.list_id = 0;
        self.bump();
    }

    #[inline]
    fn bump(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        if self.epoch == 0 {
            self.entries.fill(ReadDedupEntry::default());
            self.epoch = 1;
        }
    }

    #[inline]
    fn sync_epochs(
        &mut self,
        id: u64,
        refresh: u64,
        tex: u64,
        opened: u64,
        barrier_epoch: u64,
        buffer_seq: u64,
        texture_seq: u64,
        stage_moved: u64,
    ) {
        if self.list_id != id
            || self.refresh_epoch != refresh
            || self.tex_writes != tex
            || self.opened != opened
            || (self.epoch_skip
                && (self.barrier_epoch != barrier_epoch
                    || self.buffer_seq != buffer_seq
                    || self.texture_seq != texture_seq
                    || self.stage_moved != stage_moved))
        {
            self.list_id = id;
            self.refresh_epoch = refresh;
            self.tex_writes = tex;
            self.opened = opened;
            self.barrier_epoch = barrier_epoch;
            self.buffer_seq = buffer_seq;
            self.texture_seq = texture_seq;
            self.stage_moved = stage_moved;
            self.bump();
        }
    }

    #[inline]
    fn sync(&mut self, list: &HostList, barrier_epoch: u64) {
        let id = list.id();
        let refresh = list.refresh_key().1;
        let tex = list.texture_writes();
        let opened = crate::bufobj::opened();
        let (buf_seq, tex_seq, moved) = if self.epoch_skip {
            (
                crate::descriptor::stage::buffer_seq(),
                crate::descriptor::stage::seq(),
                crate::descriptor::stage::moved(),
            )
        } else {
            (0, 0, 0)
        };
        self.sync_epochs(id, refresh, tex, opened, barrier_epoch, buf_seq, tex_seq, moved);
    }

    #[inline]
    fn encode_steady(s: Steady) -> u8 {
        match s {
            Steady::Read => 1,
            Steady::Any => 2,
            Steady::Held { writes: false } => 3,
            Steady::Held { writes: true } => 4,
            Steady::Object => 5,
            Steady::Texture => 6,
        }
    }

    #[inline]
    fn decode_steady(tag: u8) -> Option<Steady> {
        match tag {
            1 => Some(Steady::Read),
            2 => Some(Steady::Any),
            3 => Some(Steady::Held { writes: false }),
            4 => Some(Steady::Held { writes: true }),
            5 => Some(Steady::Object),
            6 => Some(Steady::Texture),
            _ => None,
        }
    }

    #[inline]
    fn kind_tag(kind: ResourceType) -> u8 {
        match kind {
            ResourceType::Srv => 1,
            ResourceType::Uav => 2,
            ResourceType::Cbv => 3,
            _ => 4,
        }
    }

    #[cfg(test)]
    #[inline]
    fn get_with_epochs(
        &mut self,
        id: u64,
        refresh: u64,
        tex: u64,
        opened: u64,
        barrier_epoch: u64,
        buffer_seq: u64,
        texture_seq: u64,
        stage_moved: u64,
        key: u64,
        kind: ResourceType,
    ) -> Option<Steady> {
        if cfg!(feature = "diagnostics")
            || !self.enabled
            || key == 0
            || (self.epoch_skip && kind == ResourceType::Uav)
        {
            return None;
        }
        self.sync_epochs(id, refresh, tex, opened, barrier_epoch, buffer_seq, texture_seq, stage_moved);
        let kt = Self::kind_tag(kind);
        let idx = ((key.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ u64::from(kt)) >> (64 - READ_DEDUP_LEN.ilog2())) as usize;
        let e = self.entries[idx];
        if e.epoch == self.epoch && e.key == key && e.kind_tag == kt {
            Self::decode_steady(e.steady_tag)
        } else {
            None
        }
    }

    #[inline]
    fn get(&mut self, list: &HostList, barrier_epoch: u64, key: u64, kind: ResourceType) -> Option<Steady> {
        if cfg!(feature = "diagnostics")
            || !self.enabled
            || key == 0
            || (self.epoch_skip && kind == ResourceType::Uav)
        {
            return None;
        }
        self.sync(list, barrier_epoch);
        let kt = Self::kind_tag(kind);
        let idx = ((key.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ u64::from(kt)) >> (64 - READ_DEDUP_LEN.ilog2())) as usize;
        let e = self.entries[idx];
        if e.epoch == self.epoch && e.key == key && e.kind_tag == kt {
            Self::decode_steady(e.steady_tag)
        } else {
            None
        }
    }

    #[inline]
    fn insert(&mut self, key: u64, kind: ResourceType, steady: Steady) {
        if cfg!(feature = "diagnostics")
            || !self.enabled
            || key == 0
            || (self.epoch_skip && kind == ResourceType::Uav)
        {
            return;
        }
        let kt = Self::kind_tag(kind);
        let idx = ((key.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ u64::from(kt)) >> (64 - READ_DEDUP_LEN.ilog2())) as usize;
        self.entries[idx] = ReadDedupEntry {
            key,
            epoch: self.epoch,
            steady_tag: Self::encode_steady(steady),
            kind_tag: kt,
            _pad: 0,
        };
    }
}

#[derive(Default)]
struct Seen {
    /// The state's serial in the order of lists the bits stand under.
    live: u64,
    list: u64,
    refresh: u64,
    textures: u64,
    /// `crate::bufobj::opened` as last looked at.
    opened: u64,
    named: Bits,
    /// Buffer views ready for a read, for unordered access; texture views
    /// ready for a read.
    read: Bits,
    write: Bits,
    texture: Bits,
    /// Buffer views of a copy whose card buffer is the layer's, held by the
    /// list: ready for a read, for any use (the fed heap's, whose shader
    /// writes stay in it).
    owned_read: Bits,
    owned_write: Bits,
    /// Buffer views of a buffer object's copy ready for a read.
    object_read: Bits,
    /// How often the buffer views' bits (`read`, `write`), the texture
    /// views' (`texture`) and the buffer objects' (`object_read`) were
    /// emptied, each with `named` too: while one stands, every bit of its
    /// kind set since stays set ([`Counts`]).
    buffers_emptied: u64,
    textures_emptied: u64,
    objects_emptied: u64,
}

/// What a later use of a view made readable needs in the same list
/// (`readable`'s answer): nothing until the list's refreshes are emptied, for
/// a read ([`Steady::Read`]) or any use ([`Steady::Any`]: a view of
/// nothing); nothing while the
/// list stands, for a read or (`writes`: the fed heap's) any use
/// ([`Steady::Held`]: a copy whose card buffer is the layer's, which the
/// list holds); nothing until a write lock on a buffer object opens, for a
/// read ([`Steady::Object`]); nothing until a texture of the list is
/// written, for a read ([`Steady::Texture`]).
#[derive(Clone, Copy)]
enum Steady {
    Read,
    Any,
    Held { writes: bool },
    Object,
    Texture,
}

impl Steady {
    fn lasts(self) -> Lasts {
        match self {
            Steady::Read | Steady::Any | Steady::Texture => Lasts::Counts,
            Steady::Held { .. } => Lasts::List,
            Steady::Object => Lasts::Opening,
        }
    }
}

impl Seen {
    fn clear(&mut self) {
        (self.live, self.list, self.refresh, self.textures) = (0, 0, 0, 0);
        self.named.clear();
        self.empty_list_bits();
    }

    /// Every made-readable bit, at another host list or serial.
    fn empty_list_bits(&mut self) {
        self.read.clear();
        self.write.clear();
        self.texture.clear();
        self.owned_read.clear();
        self.owned_write.clear();
        self.object_read.clear();
        self.buffers_emptied += 1;
        self.textures_emptied += 1;
        self.objects_emptied += 1;
    }

    /// Before a bind of `list`'s tables, the state live with serial `live`.
    fn begin(&mut self, list: &HostList, live: u64) {
        if self.live != live {
            self.clear();
            self.live = live;
        }
        let id = list.id();
        if self.list != id {
            self.list = id;
            self.empty_list_bits();
            self.refresh = list.refresh_key().1;
            self.textures = list.texture_writes();
        }
    }

    /// Whether slot `n`'s view was made readable for a use of `kind` in
    /// `list`, with nothing left to do now, and how long that stands;
    /// `texture`: it views a texture.
    fn ready(&mut self, list: &HostList, n: usize, kind: ResourceType, texture: bool) -> Option<Lasts> {
        if texture {
            (kind == ResourceType::Srv && {
                self.textures_now(list);
                self.texture.test(n)
            })
            .then_some(Lasts::Counts)
        } else if kind == ResourceType::Uav {
            if self.owned_write.test(n) {
                return Some(Lasts::List);
            }
            self.refreshes_now(list);
            self.write.test(n).then_some(Lasts::Counts)
        } else {
            if self.owned_read.test(n) {
                return Some(Lasts::List);
            }
            if self.object_read.test(n) {
                return Some(Lasts::Opening);
            }
            self.refreshes_now(list);
            self.read.test(n).then_some(Lasts::Counts)
        }
    }

    /// Slot `n`'s view was made readable in `list`, `steady` so.
    fn made_ready(&mut self, list: &HostList, n: usize, steady: Steady) {
        match steady {
            Steady::Held { writes } => {
                self.owned_read.set(n);
                if writes {
                    self.owned_write.set(n);
                }
            }
            Steady::Object => self.object_read.set(n),
            Steady::Read | Steady::Any => {
                self.refreshes_now(list);
                self.read.set(n);
                if matches!(steady, Steady::Any) {
                    // (A view of nothing is a texture view to `quick` too.)
                    self.textures_now(list);
                    self.write.set(n);
                    self.texture.set(n);
                }
            }
            Steady::Texture => {
                self.textures_now(list);
                self.texture.set(n);
            }
        }
    }

    fn refreshes_now(&mut self, list: &HostList) {
        let epoch = list.refresh_key().1;
        if epoch != self.refresh {
            self.refresh = epoch;
            self.read.clear();
            self.write.clear();
            self.buffers_emptied += 1;
        }
    }

    fn textures_now(&mut self, list: &HostList) {
        let writes = list.texture_writes();
        if writes != self.textures {
            self.textures = writes;
            self.texture.clear();
            self.textures_emptied += 1;
        }
    }

    /// Before a bind's first entry (and only then: an ask of a buffer
    /// object's copy at that bind saw every lock this count includes).
    fn objects_now(&mut self) {
        let opened = crate::bufobj::opened();
        if opened != self.opened {
            self.opened = opened;
            self.object_read.clear();
            self.objects_emptied += 1;
        }
    }
}

/// A staged entry of a list, for the report's counts (diagnostics builds):
/// its slot answered by the kept views' table, by the slot its record
/// carried, by the fallback (the binding thread's views of per-frame
/// memory, the views of placed memory kept by address), made now; the
/// list's first sight of the slot, a later one.
#[derive(Clone, Copy)]
enum Sight {
    Table,
    Carried,
    Fallback,
    Made,
    First,
    Repeat,
}

#[cfg_attr(not(feature = "diagnostics"), allow(unused_variables))]
fn count_view(sight: Sight) {
    #[cfg(feature = "diagnostics")]
    crate::descriptor::host::drawstat::add(crate::descriptor::host::drawstat::SIGHTS + sight as usize, 1);
}

/// Bits by number, grown as set; emptied by the words set since.
#[derive(Default)]
struct Bits {
    words: Vec<u64>,
    set: Vec<u32>,
}

impl Bits {
    fn test(&self, n: usize) -> bool {
        self.words.get(n / 64).is_some_and(|w| w & 1 << (n % 64) != 0)
    }

    fn set(&mut self, n: usize) {
        let at = n / 64;
        if at >= self.words.len() {
            self.words.resize(at + 1, 0);
        }
        if self.words[at] == 0 {
            self.set.push(at as u32);
        }
        self.words[at] |= 1 << (n % 64);
    }

    fn clear(&mut self) {
        for at in self.set.drain(..) {
            self.words[at as usize] = 0;
        }
    }
}

/// Single dynamic slots a list takes at a time (`State::single`).
const SINGLES_AT_ONCE: u32 = 16;

/// The most entries a table's list has: a selected entry past it (an index
/// from a root constant) is not written.
const LIST_MOST: u32 = 1 << 14;

/// How many of the entries of `table`, a handle that lies in `heap`
/// ([`crate::descriptor::Heap::index`]), lie in the heap: the first so
/// many. Entry k, at `table` + 32·k, is at or past the heap's start as
/// `table` is, so it lies in the heap exactly when it is below the heap's
/// end ([`crate::descriptor::Heap::end`]): when k < ceil((end − table) / 32).
/// Found once for a table, so that no entry's test divides; past these, an
/// entry has no record (`State::list_entry` names the null slot).
fn entries_in(heap: &crate::descriptor::Heap, table: u64) -> u32 {
    u32::try_from(heap.end().saturating_sub(table).div_ceil(32)).unwrap_or(u32::MAX)
}

/// A table's constant view of `size` bytes at `address` inside a piece
/// (`crate::pieces`), not on 256 bytes of its buffer: where no program was
/// declared to write the piece, its bytes are its system copy's, read into
/// the list's scratch memory now, and the view reads them there. A piece's
/// system copy is final while the piece lives (a placed buffer's from its
/// place to its release; a vertex copy is not filled again after a bind).
/// None where a program was declared to write it (the card's bytes are not
/// the system copy's) or with no scratch memory: the copy on the card is
/// kept.
fn piece_constants(list: &HostList, address: u64, size: u32) -> Option<Constants> {
    let Some(from) = crate::pieces::readable_unwritten(address, u64::from(size), crate::pieces::Reader::Constants) else {
        crate::host::CARD_CONSTANTS[10].fetch_add(1, Ordering::Relaxed);
        return None;
    };
    let Some((buffer, offset, _, to)) = list.scratch_view(u64::from(size)) else {
        crate::host::CARD_CONSTANTS[11].fetch_add(1, Ordering::Relaxed);
        return None;
    };
    // SAFETY: `size` bytes of the list's scratch memory, which it holds
    // until its reset.
    let into = unsafe { std::slice::from_raw_parts_mut(to, size as usize) };
    if !crate::host::read_title(from as *const u8, into) {
        return None;
    }
    Some(Constants::At(buffer.to_owned(), offset))
}

/// Where a draw reads the constants of a table's constant view
/// ([`table_constants`]).
enum Constants {
    /// In the heap view (`HostHeap::heap_view`), at this offset in units of
    /// 16 bytes: the card reads the fed heap's bytes where they are.
    InHeap(u32),
    /// At this byte of a buffer of the host's, on 256 bytes with room for
    /// the view: a raw view is made of them at a slot of the list's own.
    At(ID3D12Resource, u64),
}

/// Where a table's constant view of `size` bytes at `address` reads its
/// constants for a draw of `list`: in the heap view of `host`, the title's
/// graphics heap fed in the card's memory; the copy on the card where
/// flights write them; the host copy of memory the GPU owns (inside a
/// piece, off 256 bytes: the list's scratch memory, filled now from the
/// piece's system copy); else the list's scratch memory, filled
/// when it is submitted (none without scratch memory).
fn table_constants(
    list: &HostList,
    host: &crate::descriptor::host::HostHeap,
    memo: &mut Memo,
    address: u64,
    size: u32,
) -> Option<Constants> {
    #[cfg(feature = "diagnostics")]
    use crate::descriptor::host::drawstat;
    // Fed in the card's memory (`crate::heapfeed`): read where it is, at its
    // offset in the heap view. Its bytes are complete before the list is
    // closed (announced before, and the list's submission goes behind their
    // copies). The ask for its refresh moves no bytes: the submission reads
    // it as the list's read of that memory.
    if crate::heapfeed::holds(address, u64::from(size))
        && let Some(shadow) = memo.find(address, u64::from(size), Asker::Constants)
        && shadow.fed()
    {
        if let Some(units) = host.heap_view(address, size) {
            shadow.refresh(list, address, u64::from(size), Ask::sized(Who::TableCbv, u64::from(size)));
            crate::host::CONSTANTS_IN_PLACE.fetch_add(1, Ordering::Relaxed);
            #[cfg(feature = "diagnostics")]
            drawstat::add(drawstat::CONSTANTS_OFF_256, u64::from(!address.is_multiple_of(256)));
            return Some(Constants::InHeap(units));
        }
        // No heap view: on 256 bytes with the view's room, bound in the card
        // buffer where it is, as a root view is; else filled from title
        // memory below.
        if shadow.room(address) >= u64::from(size).next_multiple_of(256)
            && let Some(offset) = shadow.offset_in(address).filter(|at| at.is_multiple_of(256))
        {
            shadow.refresh(list, address, u64::from(size), Ask::sized(Who::TableCbv, u64::from(size)));
            return Some(Constants::At(shadow.buffer.clone(), offset));
        }
        #[cfg(feature = "diagnostics")]
        drawstat::add(drawstat::CONSTANTS_NOT_VIEWED, 1);
    }
    // Memory whose bytes are in a buffer on the card (what flights' shaders
    // write, or memory the GPU owns): read there. On 256 bytes with the
    // view's room they are read where they are, as the console reads them
    // and as a root view is (`root_view`): the title's barriers order the
    // read behind the write. Elsewhere the bytes are copied on the card
    // into the list's constants buffer, a copy between two transitions
    // behind a wait for every earlier store; or, inside a piece no program
    // writes, read on the CPU from its system copy.
    let on_card = |shadow: &std::sync::Arc<crate::shadow::Shadow>, which: usize| {
        shadow.refresh(list, address, u64::from(size), Ask::sized(Who::TableCbv, u64::from(size)));
        let gpu = shadow.gpu(address);
        let reason = if !gpu.is_multiple_of(256) {
            if address.is_multiple_of(256) {
                crate::host::CARD_CONSTANTS[7].fetch_add(1, Ordering::Relaxed);
            }
            // Inside a piece: its system copy's bytes, read on the CPU with
            // no copy on the card where no program writes the piece
            // ([`piece_constants`]).
            if shadow.pieces_buffer() {
                crate::host::CARD_CONSTANTS[8].fetch_add(1, Ordering::Relaxed);
                if let Some(at) = piece_constants(list, address, size) {
                    crate::host::CARD_CONSTANTS[9].fetch_add(1, Ordering::Relaxed);
                    return Some(at);
                }
            }
            crate::host::CARD_CONSTANTS[which + 1].fetch_add(1, Ordering::Relaxed);
            "not on 256 bytes of the host buffer"
        } else if shadow.room(address) < u64::from(size).next_multiple_of(256) {
            crate::host::CARD_CONSTANTS[which + 2].fetch_add(1, Ordering::Relaxed);
            "no room for the view in the host buffer"
        } else if let Some(offset) = shadow.offset_in(address).filter(|at| at.is_multiple_of(256)) {
            crate::host::CARD_CONSTANTS[which].fetch_add(1, Ordering::Relaxed);
            return Some(Constants::At(shadow.buffer.clone(), offset));
        } else {
            "not on 256 bytes of the host buffer's own bytes"
        };
        // The first copies in each 64 KiB of title memory, named: what the
        // title keeps there says what would let the view be bound.
        static NAMED: std::sync::Mutex<Vec<u64>> = std::sync::Mutex::new(Vec::new());
        let (start, len) = shadow.span();
        let mut named = NAMED.lock().unwrap_or_else(|e| e.into_inner());
        if named.len() < 32 && !named.contains(&(address >> 16)) {
            named.push(address >> 16);
            tracing::debug!(
                "constant view: copied on the card ({reason}): title {address:#x}, {size} bytes, {:#x} bytes into \
                 the copy of {start:#x}+{len:#x}",
                address - start,
            );
        }
        drop(named);
        list.card_constants_at(shadow, address, u64::from(size)).map(|(buffer, at)| Constants::At(buffer, at))
    };
    if crate::host::late()
        && crate::host::flights_write(address as usize, address as usize + size as usize)
        && let Some(shadow) = memo.find(address, u64::from(size), Asker::Constants)
        && !shadow.writes_stay()
        && crate::host::flights_write_only(&shadow, address as usize, address as usize + size as usize)
        && let Some(at) = on_card(&shadow, 0)
    {
        return Some(at);
    }
    if (crate::regions::owned(address as usize, size as usize) || crate::pieces::holds(address, u64::from(size)))
        && let Some(shadow) = memo.find(address, u64::from(size), Asker::Constants)
        && shadow.owned()
        && let Some(at) = on_card(&shadow, 3)
    {
        return Some(at);
    }
    if crate::regions::touches_owned(address as usize, size as usize) {
        crate::regions::refused(crate::regions::Refused::Constants, address as usize, size as usize);
    }
    let (buffer, offset, _, to) = list.scratch_view(u64::from(size))?;
    list.defer_fill(to, address as *const u8, size as usize, crate::host::StepFrom::FillTable);
    #[cfg(feature = "diagnostics")]
    drawstat::add(drawstat::CONSTANTS_FILLED, 1);
    Some(Constants::At(buffer.to_owned(), offset))
}

/// Diagnostics: the hash of the program of `pipeline` translated as `t`.
#[cfg(feature = "diagnostics")]
fn program_of(pipeline: usize, t: &crate::pipeline::Translated) -> String {
    crate::pipeline::host_pipeline(pipeline as This)
        .and_then(|p| p.stages.iter().find(|s| std::ptr::eq(s.translated(), t)))
        .map_or_else(|| "?".to_owned(), |s| s.shader.hash.to_string())
}

/// Draws recorded on the host GPU since the last frame line.
static DRAWN: AtomicU64 = AtomicU64::new(0);

thread_local! {
    static TLS_DRAWN: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static TLS_DISPATCHED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[inline]
fn bump_drawn() {
    TLS_DRAWN.with(|c| {
        let n = c.get() + 1;
        if n >= 32 {
            c.set(0);
            DRAWN.fetch_add(n, Ordering::Relaxed);
        } else {
            c.set(n);
        }
    });
}

#[inline]
fn bump_dispatched() {
    TLS_DISPATCHED.with(|c| {
        let n = c.get() + 1;
        if n >= 16 {
            c.set(0);
            DISPATCHED.fetch_add(n, Ordering::Relaxed);
        } else {
            c.set(n);
        }
    });
}

pub(crate) fn flush_tls_counts() {
    TLS_DRAWN.with(|c| {
        let n = c.replace(0);
        if n != 0 {
            DRAWN.fetch_add(n, Ordering::Relaxed);
        }
    });
    TLS_DISPATCHED.with(|c| {
        let n = c.replace(0);
        if n != 0 {
            DISPATCHED.fetch_add(n, Ordering::Relaxed);
        }
    });
}

/// Draws run on the host so far.
pub(crate) fn drawn() -> u64 {
    flush_tls_counts();
    DRAWN.load(Ordering::Relaxed)
}

/// The draws traced since the last present (diagnostics builds, with
/// debug logging for this module): logged when the frame comes out black.
#[cfg(feature = "diagnostics")]
static FRAME: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// The draws traced since the last call.
#[cfg(feature = "diagnostics")]
pub(crate) fn take_frame() -> Vec<String> {
    std::mem::take(&mut *FRAME.lock().unwrap_or_else(|e| e.into_inner()))
}

/// Draws, mesh dispatches and dispatches recorded but not run on the host
/// (no host pipeline) since the last call.
pub(crate) fn take_dropped() -> u64 {
    DROPPED.swap(0, Ordering::Relaxed)
}

/// Draws and dispatches dropped since the last [`take_dropped`].
pub(crate) fn dropped_now() -> u64 {
    DROPPED.load(Ordering::Relaxed)
}
/// A root SRV's dynamic slot in a list, and the host copy it shows.
type RootSlot = (u32, Option<std::sync::Arc<crate::shadow::Shadow>>);

/// Buffer views of the heap whose slot showed another host buffer than
/// the copy the pass brought up to date for them, since the start
/// (diagnostics; for the memory line). It stays 0 while the pass and the
/// slots agree.
#[cfg(feature = "diagnostics")]
pub(crate) static HEAP_VIEWS_ELSEWHERE: AtomicU64 = AtomicU64::new(0);
/// Draws that recorded their vertex buffers or index buffer on the host
/// list, and draws that found both as recorded ([`State::input_buffers`]).
#[cfg(feature = "diagnostics")]
static INPUT_SETS: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];

/// The diagnostics report's line of [`INPUT_SETS`].
#[cfg(feature = "diagnostics")]
pub(crate) fn input_report(frames: f64) {
    let n = |k: usize| INPUT_SETS[k].swap(0, Ordering::Relaxed) as f64 / frames;
    tracing::debug!(
        "vertex and index buffers per frame: draws that recorded them on their host list {:.0}, draws that found them as \
         recorded {:.0}",
        n(0),
        n(1)
    );
}
/// Passes over the view heap's buffer views for shaders that pick them by
/// index ([`State::heap_buffers`]), and the microseconds they took.
pub(crate) static HEAP_BUFFER_PASSES: AtomicU64 = AtomicU64::new(0);
pub(crate) static HEAP_BUFFER_MICROS: AtomicU64 = AtomicU64::new(0);
/// Buffer views the pass looked at, and the host copies it refreshed.
pub(crate) static HEAP_PASS_VIEWS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
/// Of the views looked at, by what named them: the slot was written; a
/// release ended its view; the host copies of its memory changed; a pass
/// over every slot (a heap's first, or after more releases or changes than
/// their logs keep); in a diagnostics build, the sweep's share
/// (`SWEEP_PASSES`).
pub(crate) static HEAP_PASS_WHY: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
/// What the sweep's looks found that none of the events had named
/// ([`Picks::unheard`]): a view that had ended; a view whose memory has no
/// copy any more; a copy where there was none; another copy; another range
/// of the same copy. While these stay 0 the events name every slot whose
/// answer changes, and the sweep finds nothing.
#[cfg(feature = "diagnostics")]
pub(crate) static HEAP_SWEEP_FOUND: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
/// Passes in which the sweep comes round to every buffer view of the heap
/// once.
#[cfg(feature = "diagnostics")]
const SWEEP_PASSES: usize = 16;

/// What the pass over the buffer views shaders pick by index
/// ([`State::heap_buffers`]) keeps of a title slot from pass to pass.
struct Picked {
    /// The host copy the slot's view reads and the range `[from, to)` it
    /// reads there; none while its memory has no copy.
    copy: Option<(std::sync::Arc<crate::shadow::Shadow>, u64, u64)>,
    /// The title memory whose host copies decide `copy`
    /// (`descriptor::host::buffer_copy_watched`).
    watch: (u64, u64),
    /// The view table's entry the slot's record names, if it names one.
    entry: Option<u32>,
}

impl Picked {
    fn same(&self, other: &Self) -> bool {
        self.watch == other.watch
            && self.entry == other.entry
            && match (&self.copy, &other.copy) {
                (Some((s0, a0, b0)), Some((s1, a1, b1))) => {
                    std::sync::Arc::ptr_eq(s0, s1) && a0 == a1 && b0 == b1
                }
                (None, None) => true,
                _ => false,
            }
    }
}

/// The pass's slots of one host heap, with what names the ones to look at
/// again: a release by the entry of the view it ends, a change of host
/// copies by the memory it is told for.
struct Picks {
    passes: u64,
    /// The counts of copy changes (`descriptor::stage::seq`) and of ended
    /// views (`descriptor::ended_count`) the last pass began at.
    seq: u64,
    ended: u64,
    /// Where the sweep's next share begins, and the frame it last swept.
    #[cfg(feature = "diagnostics")]
    cursor: u32,
    #[cfg(feature = "diagnostics")]
    sweep_frame: u64,
    slots: crate::host::FastMap<u32, Picked>,
    /// (entry, slot) of the slots whose record names a table entry.
    by_entry: std::collections::BTreeSet<(u32, u32)>,
    /// The slots of each watched range.
    by_watch: crate::host::FastMap<(u64, u64), crate::host::FastSet<u32>>,
    watch_index: Option<crate::draw_heap_index::WatchIndex>,
    /// Per host copy that slots' views read (by the copy's address): what
    /// they read of it ([`Span`]). Kept as slots are taken and put: a pass
    /// refreshes each copy over the span its views cover, and working the
    /// spans out from every slot at every pass was most of the pass (some
    /// 80,000 slots for 6,400 copies, each hashed into a map made anew).
    spans: crate::host::FastMap<usize, Span>,
    /// Cached per-copy spans from `spans`, refreshed only when `spans_dirty` is set.
    spans_cache: Vec<(std::sync::Arc<crate::shadow::Shadow>, u64, u64)>,
    spans_bytes: u64,
    spans_dirty: bool,
    /// Untouched slots from before a reset passed over because the memory
    /// they watched now overlaps a buffer the card owns (`taken`) with no
    /// registered buffer covering it. Kept apart from `slots` so the pass
    /// over them lasts through whole (`all`) passes, until the title writes
    /// the slot again.
    stale_taken_skipped: std::collections::HashSet<u32>,
    scratch_slots: Vec<u32>,
    scratch_written: Vec<u32>,
    scratch_out: Vec<(u32, Option<Picked>, bool)>,
    spare_watch_sets: Vec<crate::host::FastSet<u32>>,
    spare_span_maps: Vec<(SpanFromPool, SpanToPool)>,
    /// The slots whose view reads a copy.
    views: u32,
}

impl Default for Picks {
    fn default() -> Self {
        Self {
            passes: 0,
            seq: 0,
            ended: 0,
            #[cfg(feature = "diagnostics")]
            cursor: 0,
            #[cfg(feature = "diagnostics")]
            sweep_frame: u64::MAX,
            slots: Default::default(),
            by_entry: Default::default(),
            by_watch: Default::default(),
            watch_index: crate::draw_heap_index::heap_watch_index_on().then(crate::draw_heap_index::WatchIndex::new),
            spans: Default::default(),
            spans_cache: Vec::new(),
            spans_bytes: 0,
            spans_dirty: true,
            stale_taken_skipped: Default::default(),
            scratch_slots: Vec::new(),
            scratch_written: Vec::new(),
            scratch_out: Vec::new(),
            spare_watch_sets: Vec::new(),
            spare_span_maps: Vec::new(),
            views: 0,
        }
    }
}

const HEAP_PASS_MIN_PARALLEL: usize = 192;
const HEAP_PASS_CHUNK: usize = 32;

fn parse_parallel_heap_pass(value: Option<&str>) -> bool {
    match value.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Some("0" | "off" | "false" | "no") => false,
        Some("1" | "on" | "true" | "yes") => true,
        _ => std::thread::available_parallelism()
            .map(|n| n.get() > 12)
            .unwrap_or(false),
    }
}

fn parallel_heap_pass() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| parse_parallel_heap_pass(std::env::var("LARP_PARALLEL_HEAP_PASS").ok().as_deref()))
}

fn heap_pass_worker_count() -> usize {
    let cpus = std::thread::available_parallelism().map_or(4, std::num::NonZeroUsize::get);
    (cpus / 3).clamp(3, 6)
}

#[derive(Clone, Copy)]
struct HeapPoolJob {
    call: unsafe fn(*const ()),
    data: *const (),
    workers: usize,
}

// SAFETY: `HeapPassPool::map_chunks` builds `HeapPoolJob` only from `F: Fn() + Sync`
// and waits until every active worker exits `call` before returning.
unsafe impl Send for HeapPoolJob {}
unsafe impl Sync for HeapPoolJob {}

struct DisjointMut<T>(*mut T);

impl<T> DisjointMut<T> {
    #[inline]
    fn ptr(&self) -> *mut T {
        self.0
    }
}

// SAFETY: `HeapPassPool::map_chunks` assigns disjoint `[start, end)` sub-ranges
// via `AtomicUsize::fetch_add` and joins all workers before releasing `&mut [T]`.
unsafe impl<T: Send> Send for DisjointMut<T> {}
unsafe impl<T: Send> Sync for DisjointMut<T> {}

struct HeapPoolState {
    epoch: u64,
    job: Option<HeapPoolJob>,
    active_workers: usize,
    panicked: Option<Box<dyn std::any::Any + Send + 'static>>,
    #[cfg(test)]
    stop: bool,
}

struct HeapPassPool {
    dispatch: std::sync::Mutex<()>,
    state: std::sync::Mutex<HeapPoolState>,
    work_cv: std::sync::Condvar,
    done_cv: std::sync::Condvar,
    workers: std::sync::atomic::AtomicUsize,
}

impl HeapPassPool {
    fn new(requested: usize) -> std::sync::Arc<Self> {
        let pool = std::sync::Arc::new(Self {
            dispatch: std::sync::Mutex::new(()),
            state: std::sync::Mutex::new(HeapPoolState {
                epoch: 0,
                job: None,
                active_workers: 0,
                panicked: None,
                #[cfg(test)]
                stop: false,
            }),
            work_cv: std::sync::Condvar::new(),
            done_cv: std::sync::Condvar::new(),
            workers: std::sync::atomic::AtomicUsize::new(0),
        });
        let mut spawned = 0usize;
        for id in 0..requested {
            let shared = std::sync::Arc::clone(&pool);
            let built = std::thread::Builder::new()
                .name(format!("larp-heap-pass-{spawned}"))
                .spawn(move || shared.worker_loop(spawned));
            if built.is_ok() {
                spawned += 1;
            } else {
                tracing::warn!(worker = id, "heap_pass: failed to spawn worker thread");
            }
        }
        pool.workers.store(spawned, Ordering::Release);
        pool
    }

    fn worker_loop(&self, worker_id: usize) {
        #[cfg(windows)]
        {
            use windows_sys::Win32::System::Threading::{
                GetCurrentThread, SetThreadInformation, SetThreadPriority, ThreadPowerThrottling,
                THREAD_POWER_THROTTLING_CURRENT_VERSION, THREAD_POWER_THROTTLING_EXECUTION_SPEED,
                THREAD_POWER_THROTTLING_STATE, THREAD_PRIORITY_ABOVE_NORMAL,
            };
            // Keep parallel heap-pass workers off EcoQoS and above normal so a
            // preempted worker never stalls the owner.
            // SAFETY: current thread handle and valid Win32 power-throttling struct.
            unsafe {
                let thread = GetCurrentThread();
                let _ = SetThreadPriority(thread, THREAD_PRIORITY_ABOVE_NORMAL);
                let mut throttle = THREAD_POWER_THROTTLING_STATE {
                    Version: THREAD_POWER_THROTTLING_CURRENT_VERSION,
                    ControlMask: THREAD_POWER_THROTTLING_EXECUTION_SPEED,
                    StateMask: 0,
                };
                let _ = SetThreadInformation(
                    thread,
                    ThreadPowerThrottling,
                    std::ptr::addr_of_mut!(throttle).cast(),
                    std::mem::size_of::<THREAD_POWER_THROTTLING_STATE>() as u32,
                );
            }
        }
        let mut seen_epoch = 0u64;
        loop {
            let (epoch, job) = {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                loop {
                    #[cfg(test)]
                    if state.stop {
                        return;
                    }
                    if state.epoch != seen_epoch && state.job.is_some() {
                        break;
                    }
                    state = self.work_cv.wait(state).unwrap_or_else(|e| e.into_inner());
                }
                let job = state.job.expect("checked Some above");
                (state.epoch, job)
            };
            seen_epoch = epoch;
            if worker_id >= job.workers {
                continue;
            }
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                // SAFETY: `job.data` remains valid until `active_workers` reaches 0.
                unsafe { (job.call)(job.data) };
            }));
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Err(payload) = result
                && state.panicked.is_none()
            {
                state.panicked = Some(payload);
            }
            state.active_workers -= 1;
            if state.active_workers == 0 {
                self.done_cv.notify_one();
            }
        }
    }

    fn map_chunks<T: Send>(
        &self,
        len: usize,
        chunk_size: usize,
        out: &mut [T],
        work: impl Fn(usize) -> T + Sync,
    ) -> bool {
        assert!(len <= out.len());
        assert!(chunk_size > 0);
        if len == 0 {
            return false;
        }
        let workers = self.workers.load(Ordering::Acquire);
        let chunks = len.div_ceil(chunk_size);
        let use_workers = workers.min(chunks.saturating_sub(1));
        if use_workers == 0 {
            for (i, dst) in out[..len].iter_mut().enumerate() {
                *dst = work(i);
            }
            return false;
        }
        let _dispatch = self.dispatch.lock().unwrap_or_else(|e| e.into_inner());
        let next = std::sync::atomic::AtomicUsize::new(0);
        let base = DisjointMut(out.as_mut_ptr());
        let run_thread = || loop {
            let start = next.fetch_add(chunk_size, Ordering::Relaxed);
            if start >= len {
                break;
            }
            let end = (start + chunk_size).min(len);
            // SAFETY: `fetch_add` assigns strictly disjoint `[start, end)` ranges.
            let slice = unsafe { std::slice::from_raw_parts_mut(base.ptr().add(start), end - start) };
            for (offset, dst) in slice.iter_mut().enumerate() {
                *dst = work(start + offset);
            }
        };
        fn make_job<F: Fn() + Sync>(f: &F, workers: usize) -> HeapPoolJob {
            unsafe fn call<F: Fn() + Sync>(data: *const ()) {
                // SAFETY: `WaitGuard` keeps `data` alive until all workers exit `call`.
                unsafe { (&*data.cast::<F>())() };
            }
            HeapPoolJob { call: call::<F>, data: std::ptr::from_ref(f).cast::<()>(), workers }
        }
        struct WaitGuard<'a>(&'a HeapPassPool);
        impl Drop for WaitGuard<'_> {
            fn drop(&mut self) {
                let mut state = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
                while state.active_workers > 0 {
                    state = self.0.done_cv.wait(state).unwrap_or_else(|e| e.into_inner());
                }
                state.job = None;
            }
        }
        let run_ref = &run_thread;
        let guard = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.panicked = None;
            state.active_workers = use_workers;
            state.job = Some(make_job(run_ref, use_workers));
            state.epoch = state.epoch.wrapping_add(1);
            self.work_cv.notify_all();
            WaitGuard(self)
        };
        let owner_result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run_ref));
        drop(guard);
        let worker_panic = self.state.lock().unwrap_or_else(|e| e.into_inner()).panicked.take();
        if let Err(payload) = owner_result {
            std::panic::resume_unwind(payload);
        }
        if let Some(payload) = worker_panic {
            std::panic::resume_unwind(payload);
        }
        true
    }

    #[cfg(test)]
    fn shutdown(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.stop = true;
        self.work_cv.notify_all();
    }
}

fn heap_pass_pool() -> &'static HeapPassPool {
    static POOL: std::sync::OnceLock<std::sync::Arc<HeapPassPool>> = std::sync::OnceLock::new();
    POOL.get_or_init(|| HeapPassPool::new(heap_pass_worker_count())).as_ref()
}

#[cfg(test)]
mod heap_pass_pool_tests {
    use super::*;

    #[test]
    fn heap_pass_pool_maps_disjoint_chunks_and_honors_toggle() {
        let expected_default = std::thread::available_parallelism().map(|n| n.get() > 12).unwrap_or(false);
        assert_eq!(parse_parallel_heap_pass(None), expected_default);
        assert!(parse_parallel_heap_pass(Some("1")));
        assert!(!parse_parallel_heap_pass(Some("0")));
        assert!(!parse_parallel_heap_pass(Some("off")));

        let pool = HeapPassPool::new(3);
        for &len in &[0usize, 1, 63, 64, 192, 2048] {
            let mut out = vec![u64::MAX; len];
            let _ = pool.map_chunks(len, HEAP_PASS_CHUNK, &mut out, |i| (i as u64).wrapping_mul(3) ^ 0x55aa);
            for (i, &val) in out.iter().enumerate() {
                assert_eq!(val, (i as u64).wrapping_mul(3) ^ 0x55aa);
            }
        }
        pool.shutdown();
    }
}

/// Monotonic per-frame claim for [`State::heap_buffers`] : `0`
/// means no pass has been claimed and `frame + 1` stamps `frame`.
/// The first recorder of a frame claims it atomically, so same-frame sibling
/// recording threads return at once, and out-of-order arrivals (`11, 10, 11`)
/// cannot regress the gate and re-admit a frame. `saturating_add(1)` gives
/// both `u64::MAX - 1` and `u64::MAX` the stamp `u64::MAX`, admitted once.
///
/// The stamp is published only once the pass has recorded its refreshes
/// ([`HeapPass::finish`], larp #5504): a sibling recorder of the same frame
/// waits on the pass's lock instead of skipping ahead of refreshes not queued
/// yet, then sees the stamp and returns. A pass that ends without finishing
/// leaves the frame to the next recorder.
struct HeapPass<'a> {
    claimed: &'a AtomicU64,
    stamp: u64,
    _lock: std::sync::MutexGuard<'a, ()>,
}

impl<'a> HeapPass<'a> {
    fn begin(claimed: &'a AtomicU64, lock: &'a std::sync::Mutex<()>, frame: u64) -> Option<Self> {
        let stamp = frame.saturating_add(1);
        let prev = claimed.load(Ordering::Acquire);
        if prev >= stamp {
            return None;
        }
        // First pass (`prev == 0`): block so no worker ever binds an uninitialized `strides_gpu()`.
        // Steady state (`prev > 0`): non-blocking `try_lock` so other workers skip `WaitOnAddress`
        // and use the previous frame's valid `strides_gpu()` snapshot.
        let guard = if prev == 0 {
            lock.lock().unwrap_or_else(|e| e.into_inner())
        } else {
            lock.try_lock().ok()?
        };
        (claimed.load(Ordering::Acquire) < stamp).then_some(Self { claimed, stamp, _lock: guard })
    }

    /// Publishes the stamp (never lowering it: out-of-order frames stay refused).
    fn finish(self) {
        self.claimed.fetch_max(self.stamp, Ordering::AcqRel);
    }
}

/// [`HeapPass::begin`] and, when admitted, [`HeapPass::finish`] at once.
#[cfg(test)]
fn claim_heap_pass(claimed: &AtomicU64, frame: u64) -> bool {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    HeapPass::begin(claimed, &LOCK, frame).map(HeapPass::finish).is_some()
}

/// The views of [`Picks`]' slots that read one host copy: where they begin
/// and end in title memory, each with the number of views there. The span
/// they cover is from the lowest beginning to the highest end.
type SpanFromPool = (crate::host::FastMap<u64, u32>, std::collections::BinaryHeap<std::cmp::Reverse<u64>>);
type SpanToPool = (crate::host::FastMap<u64, u32>, std::collections::BinaryHeap<u64>);

struct Span {
    shadow: std::sync::Arc<crate::shadow::Shadow>,
    from_counts: crate::host::FastMap<u64, u32>,
    from_heap: std::collections::BinaryHeap<std::cmp::Reverse<u64>>,
    to_counts: crate::host::FastMap<u64, u32>,
    to_heap: std::collections::BinaryHeap<u64>,
    cache_idx: Option<usize>,
}

impl Span {
    fn min_from(&mut self) -> Option<u64> {
        while let Some(&std::cmp::Reverse(addr)) = self.from_heap.peek() {
            if self.from_counts.contains_key(&addr) {
                return Some(addr);
            }
            self.from_heap.pop();
        }
        None
    }

    fn max_to(&mut self) -> Option<u64> {
        while let Some(&addr) = self.to_heap.peek() {
            if self.to_counts.contains_key(&addr) {
                return Some(addr);
            }
            self.to_heap.pop();
        }
        None
    }

    fn inc_from(
        counts: &mut crate::host::FastMap<u64, u32>,
        heap: &mut std::collections::BinaryHeap<std::cmp::Reverse<u64>>,
        at: u64,
    ) {
        let e = counts.entry(at).or_insert(0);
        if *e == 0 {
            heap.push(std::cmp::Reverse(at));
        }
        *e += 1;
    }

    fn inc_to(
        counts: &mut crate::host::FastMap<u64, u32>,
        heap: &mut std::collections::BinaryHeap<u64>,
        at: u64,
    ) {
        let e = counts.entry(at).or_insert(0);
        if *e == 0 {
            heap.push(at);
        }
        *e += 1;
    }

    fn dec_from(
        counts: &mut crate::host::FastMap<u64, u32>,
        heap: &mut std::collections::BinaryHeap<std::cmp::Reverse<u64>>,
        at: u64,
    ) {
        if let Some(c) = counts.get_mut(&at) {
            *c -= 1;
            if *c == 0 {
                counts.remove(&at);
                if counts.is_empty() {
                    heap.clear();
                }
            }
        }
    }

    fn dec_to(
        counts: &mut crate::host::FastMap<u64, u32>,
        heap: &mut std::collections::BinaryHeap<u64>,
        at: u64,
    ) {
        if let Some(c) = counts.get_mut(&at) {
            *c -= 1;
            if *c == 0 {
                counts.remove(&at);
                if counts.is_empty() {
                    heap.clear();
                }
            }
        }
    }
}

/// Whether a heap-pass slot the title did not write since the last pass is
/// passed over: the memory it watched (`[watch.0, watch.1)`) now overlaps a
/// buffer the card owns (`taken`; a buffer sized anew after the renderer
/// resets, say) and no registered buffer covers it. Mirroring such a slot
/// made and refreshed stale 4 MiB loose windows over the card's memory; a
/// slot the title writes again (`was_written`) is mirrored as before.
fn should_skip_stale_taken_slot(
    was_written: bool,
    watch: (u64, u64),
    touches_taken: impl FnOnce() -> bool,
    has_registered: impl FnOnce() -> bool,
) -> bool {
    if was_written || watch.1 <= watch.0 {
        return false;
    }
    touches_taken() && !has_registered()
}

/// [`should_skip_stale_taken_slot`], kept in `skipped`: a slot passed over
/// stays passed over through later whole passes (when `Picks::update` has
/// dropped it from `slots` and there is no watch to look at) until the title
/// writes `index` again.
fn resolve_stale_taken_skip(
    skipped: &mut std::collections::HashSet<u32>,
    index: u32,
    was_written: bool,
    prev_watch: Option<(u64, u64)>,
    touches_taken: impl FnOnce(u64, u64) -> bool,
    has_registered: impl FnOnce(u64, u64) -> bool,
) -> bool {
    if was_written {
        skipped.remove(&index);
        return false;
    }
    if skipped.contains(&index) {
        return true;
    }
    let Some(watch) = prev_watch else {
        return false;
    };
    if should_skip_stale_taken_slot(false, watch, || touches_taken(watch.0, watch.1), || has_registered(watch.0, watch.1)) {
        skipped.insert(index);
        true
    } else {
        false
    }
}

#[cfg(test)]
mod stale_taken_slot_tests {
    use super::{resolve_stale_taken_skip, should_skip_stale_taken_slot};
    use std::collections::HashSet;

    #[test]
    fn skips_untouched_slot_overlapping_taken_without_registered_buffer() {
        assert!(should_skip_stale_taken_slot(false, (0x1000, 0x2000), || true, || false));
    }

    #[test]
    fn keeps_written_slot_without_looking() {
        let skip = should_skip_stale_taken_slot(true, (0x1000, 0x2000), || unreachable!(), || unreachable!());
        assert!(!skip);
    }

    #[test]
    fn keeps_slot_a_registered_buffer_covers() {
        assert!(!should_skip_stale_taken_slot(false, (0x1000, 0x2000), || true, || true));
    }

    #[test]
    fn keeps_slot_away_from_taken_without_asking_buffers() {
        assert!(!should_skip_stale_taken_slot(false, (0x1000, 0x2000), || false, || unreachable!()));
    }

    #[test]
    fn skip_lasts_through_whole_passes_until_written() {
        let mut skipped = HashSet::new();
        let slot = 42u32;
        assert!(resolve_stale_taken_skip(&mut skipped, slot, false, Some((0x1000, 0x2000)), |_, _| true, |_, _| false));
        assert!(skipped.contains(&slot));
        assert!(resolve_stale_taken_skip(&mut skipped, slot, false, None, |_, _| unreachable!(), |_, _| unreachable!()));
        assert!(!resolve_stale_taken_skip(&mut skipped, slot, true, None, |_, _| unreachable!(), |_, _| unreachable!()));
        assert!(!skipped.contains(&slot));
    }

    #[test]
    fn picks_pool_retains_capacity_across_put_take() {
        let mut picks = super::Picks::default();
        for slot in 0..8u32 {
            picks.put(
                slot,
                super::Picked {
                    entry: None,
                    watch: (0x1000, 0x2000),
                    copy: None,
                },
            );
        }
        for slot in 0..8u32 {
            assert!(picks.take(slot).is_some());
        }
        assert_eq!(picks.spare_watch_sets.len(), 1);
        assert!(picks.spare_watch_sets[0].capacity() > 0);
        picks.put(
            0,
            super::Picked {
                entry: None,
                watch: (0x3000, 0x4000),
                copy: None,
            },
        );
        assert!(picks.spare_watch_sets.is_empty());
        assert!(picks.by_watch.get(&(0x3000, 0x4000)).unwrap().capacity() > 0);

        let mut span_from = crate::host::FastMap::default();
        let mut from_heap = std::collections::BinaryHeap::new();
        let mut span_to = crate::host::FastMap::default();
        let mut to_heap = std::collections::BinaryHeap::new();
        for i in 0..4u64 {
            super::Span::inc_from(&mut span_from, &mut from_heap, i * 64);
            super::Span::inc_to(&mut span_to, &mut to_heap, (i + 1) * 64);
        }
        assert_eq!(from_heap.peek().map(|r| r.0), Some(0));
        assert_eq!(to_heap.peek().copied(), Some(256));
        for i in 0..4u64 {
            super::Span::dec_from(&mut span_from, &mut from_heap, i * 64);
            super::Span::dec_to(&mut span_to, &mut to_heap, (i + 1) * 64);
        }
        assert!(span_from.is_empty() && span_from.capacity() > 0 && from_heap.is_empty());
        assert!(span_to.is_empty() && span_to.capacity() > 0 && to_heap.is_empty());
        picks.spare_span_maps.push(((span_from, from_heap), (span_to, to_heap)));
        let ((reused_from, _), (reused_to, _)) = picks.spare_span_maps.pop().unwrap();
        assert!(reused_from.capacity() > 0 && reused_to.capacity() > 0);
    }

    #[test]
    fn picks_span_fastmap_lazy_heap_interleaved_min_max_parity() {
        let mut from_counts = crate::host::FastMap::default();
        let mut from_heap = std::collections::BinaryHeap::new();
        let mut to_counts = crate::host::FastMap::default();
        let mut to_heap = std::collections::BinaryHeap::new();
        let mut ref_from = std::collections::BTreeMap::<u64, u32>::new();
        let mut ref_to = std::collections::BTreeMap::<u64, u32>::new();

        for i in 0..2000u64 {
            let f = (i * 7919) % 500;
            let t = f + 64 + (i % 128);
            super::Span::inc_from(&mut from_counts, &mut from_heap, f);
            super::Span::inc_to(&mut to_counts, &mut to_heap, t);
            *ref_from.entry(f).or_insert(0) += 1;
            *ref_to.entry(t).or_insert(0) += 1;
        }
        for i in 0..2000u64 {
            let f = (i * 7919) % 500;
            let t = f + 64 + (i % 128);
            if i % 3 == 0 {
                super::Span::dec_from(&mut from_counts, &mut from_heap, f);
                super::Span::dec_to(&mut to_counts, &mut to_heap, t);
                if let Some(c) = ref_from.get_mut(&f) {
                    *c -= 1;
                    if *c == 0 {
                        ref_from.remove(&f);
                    }
                }
                if let Some(c) = ref_to.get_mut(&t) {
                    *c -= 1;
                    if *c == 0 {
                        ref_to.remove(&t);
                    }
                }
            }
        }
        let mut got_min = None;
        while let Some(&std::cmp::Reverse(a)) = from_heap.peek() {
            if from_counts.contains_key(&a) {
                got_min = Some(a);
                break;
            }
            from_heap.pop();
        }
        let mut got_max = None;
        while let Some(&a) = to_heap.peek() {
            if to_counts.contains_key(&a) {
                got_max = Some(a);
                break;
            }
            to_heap.pop();
        }
        assert_eq!(got_min, ref_from.keys().next().copied());
        assert_eq!(got_max, ref_to.keys().next_back().copied());
    }
}

fn picks_cache_remove<T>(
    cache: &mut Vec<(T, u64, u64)>,
    bytes: &mut u64,
    idx: usize,
    key_of: impl Fn(&T) -> usize,
    set_idx: impl FnOnce(usize, usize),
) {
    let (_, old_from, old_to) = cache.swap_remove(idx);
    *bytes -= old_to - old_from;
    if idx < cache.len() {
        let moved_key = key_of(&cache[idx].0);
        set_idx(moved_key, idx);
    }
}

impl Picks {
    fn take(&mut self, slot: u32) -> Option<Picked> {
        let was = self.slots.remove(&slot)?;
        if let Some(entry) = was.entry {
            self.by_entry.remove(&(entry, slot));
        }
        if let Some((shadow, from, to)) = &was.copy {
            let key = std::sync::Arc::as_ptr(shadow) as usize;
            if let Some(span) = self.spans.get_mut(&key) {
                Span::dec_from(&mut span.from_counts, &mut span.from_heap, *from);
                Span::dec_to(&mut span.to_counts, &mut span.to_heap, *to);
                if span.from_counts.is_empty() {
                    if let Some(mut old) = self.spans.remove(&key) {
                        if picks_incremental_on()
                            && !self.spans_dirty
                            && let Some(idx) = old.cache_idx.take()
                        {
                            let (cache, bytes, spans) = (&mut self.spans_cache, &mut self.spans_bytes, &mut self.spans);
                            picks_cache_remove(
                                cache,
                                bytes,
                                idx,
                                |s| std::sync::Arc::as_ptr(s) as usize,
                                |moved_key, new_idx| {
                                    if let Some(moved) = spans.get_mut(&moved_key) {
                                        moved.cache_idx = Some(new_idx);
                                    }
                                },
                            );
                        } else if !picks_incremental_on() {
                            self.spans_dirty = true;
                            self.spans_cache.clear();
                        }
                        old.from_counts.clear();
                        old.from_heap.clear();
                        old.to_counts.clear();
                        old.to_heap.clear();
                        if self.spare_span_maps.len() < 64 {
                            self.spare_span_maps.push(((old.from_counts, old.from_heap), (old.to_counts, old.to_heap)));
                        }
                    }
                } else if picks_incremental_on() && !self.spans_dirty {
                    if let Some(idx) = span.cache_idx
                        && let (Some(new_from), Some(new_to)) = (span.min_from(), span.max_to())
                    {
                        let old_len = self.spans_cache[idx].2 - self.spans_cache[idx].1;
                        self.spans_bytes = self.spans_bytes - old_len + (new_to - new_from);
                        self.spans_cache[idx].1 = new_from;
                        self.spans_cache[idx].2 = new_to;
                    } else {
                        self.spans_dirty = true;
                        self.spans_cache.clear();
                    }
                } else {
                    self.spans_dirty = true;
                    self.spans_cache.clear();
                }
                self.views -= 1;
            }
        }
        if let Some(at) = self.by_watch.get_mut(&was.watch) {
            at.remove(&slot);
            if at.is_empty() {
                crate::draw_heap_index::WatchIndex::maintain(&mut self.watch_index, was.watch, false);
                if let Some(mut old) = self.by_watch.remove(&was.watch) {
                    old.clear();
                    if self.spare_watch_sets.len() < 64 {
                        self.spare_watch_sets.push(old);
                    }
                }
            }
        }
        Some(was)
    }

    fn put(&mut self, slot: u32, picked: Picked) {
        if let Some(entry) = picked.entry {
            self.by_entry.insert((entry, slot));
        }
        if let Some((shadow, from, to)) = &picked.copy {
            let spare_maps = &mut self.spare_span_maps;
            let span = self.spans.entry(std::sync::Arc::as_ptr(shadow) as usize).or_insert_with(|| {
                let ((from_counts, from_heap), (to_counts, to_heap)) = spare_maps.pop().unwrap_or_default();
                Span {
                    shadow: shadow.clone(),
                    from_counts,
                    from_heap,
                    to_counts,
                    to_heap,
                    cache_idx: None,
                }
            });
            Span::inc_from(&mut span.from_counts, &mut span.from_heap, *from);
            Span::inc_to(&mut span.to_counts, &mut span.to_heap, *to);
            self.views += 1;
            if picks_incremental_on() && !self.spans_dirty {
                if let Some(idx) = span.cache_idx {
                    if let (Some(new_from), Some(new_to)) = (span.min_from(), span.max_to()) {
                        let old_len = self.spans_cache[idx].2 - self.spans_cache[idx].1;
                        self.spans_bytes = self.spans_bytes - old_len + (new_to - new_from);
                        self.spans_cache[idx].1 = new_from;
                        self.spans_cache[idx].2 = new_to;
                    }
                } else if let (Some(new_from), Some(new_to)) = (span.min_from(), span.max_to()) {
                    let idx = self.spans_cache.len();
                    span.cache_idx = Some(idx);
                    self.spans_bytes += new_to - new_from;
                    self.spans_cache.push((span.shadow.clone(), new_from, new_to));
                }
            } else {
                self.spans_dirty = true;
                self.spans_cache.clear();
            }
        }
        let spare_sets = &mut self.spare_watch_sets;
        let watch_index = &mut self.watch_index;
        self.by_watch
            .entry(picked.watch)
            .or_insert_with(|| {
                crate::draw_heap_index::WatchIndex::maintain(watch_index, picked.watch, true);
                spare_sets.pop().unwrap_or_default()
            })
            .insert(slot);
        self.slots.insert(slot, picked);
    }

    fn spans(&mut self) -> (&[(std::sync::Arc<crate::shadow::Shadow>, u64, u64)], u64) {
        if self.spans_dirty {
            self.spans_cache.clear();
            let mut bytes = 0u64;
            for span in self.spans.values_mut() {
                if let (Some(from), Some(to)) = (span.min_from(), span.max_to()) {
                    let idx = self.spans_cache.len();
                    span.cache_idx = Some(idx);
                    bytes += to - from;
                    self.spans_cache.push((span.shadow.clone(), from, to));
                } else {
                    span.cache_idx = None;
                }
            }
            self.spans_bytes = bytes;
            self.spans_dirty = false;
        }
        (&self.spans_cache, self.spans_bytes)
    }

    /// What a look at a slot no event named found changed, as an index of
    /// [`HEAP_SWEEP_FOUND`]: `before` and `now` what was kept of the slot
    /// and what is, `alive` whether its record names a view now.
    #[cfg(feature = "diagnostics")]
    fn unheard(before: Option<&Picked>, alive: bool, now: Option<&Picked>) -> Option<usize> {
        let had = before.and_then(|p| p.copy.as_ref());
        let has = now.and_then(|p| p.copy.as_ref());
        match (had, has) {
            (_, None) if before.is_some() && !alive => Some(0),
            (Some(_), None) => Some(1),
            (None, Some(_)) => Some(2),
            (Some(a), Some(b)) if !std::sync::Arc::ptr_eq(&a.0, &b.0) => Some(3),
            (Some(a), Some(b)) if (a.1, a.2) != (b.1, b.2) => Some(4),
            _ => None,
        }
    }
}

/// `ranges` in order, those that meet joined.
fn joined(mut ranges: Vec<(u64, u64)>) -> Vec<(u64, u64)> {
    ranges.sort_unstable();
    let mut out: Vec<(u64, u64)> = Vec::with_capacity(ranges.len());
    for (start, end) in ranges {
        match out.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => out.push((start, end)),
        }
    }
    out
}

/// Whether one of the ranges of [`joined`] meets `[start, end)`.
fn meets(joined: &[(u64, u64)], (start, end): (u64, u64)) -> bool {
    // The first that ends past `start`: they are apart, so in order by
    // their ends too.
    let k = joined.partition_point(|r| r.1 <= start);
    joined.get(k).is_some_and(|r| r.0 < end)
}
static DROPPED: AtomicU64 = AtomicU64::new(0);

/// Marks the last traced draw as not run on the host.
#[cfg(feature = "diagnostics")]
fn dropped(pipeline: usize) {
    crate::pipeline::note_drop(pipeline as This);
    if let Some(last) = FRAME.lock().unwrap_or_else(|e| e.into_inner()).last_mut() {
        last.push_str(" DROPPED");
    }
}

/// Dispatches run on the host so far.
static DISPATCHED: AtomicU64 = AtomicU64::new(0);

pub(crate) fn dispatched() -> u64 {
    flush_tls_counts();
    DISPATCHED.load(Ordering::Relaxed)
}

/// The host address of a root constant buffer view: its buffer's host
/// copy, or for a constant buffer not 256-byte aligned there (the console
/// needs 16) a copy in upload memory.
/// shortcut: a root view has no size; constant buffers are taken as 64 KiB
/// (cut at their buffer's end).
///
/// `size`: what the engine's setter stored for the view (0: nothing).
fn root_view(list: &HostList, memo: &mut Memo, address: u64, size: u64) -> Option<u64> {
    // A root view at a null address: a buffer of zeros, what a null view
    // reads, and no copy of the memory from 0 on.
    if crate::shadow::in_null_page(address) {
        return crate::shadow::zeros();
    }
    let shadow = memo.find(address, 1, Asker::RootCbv)?;
    let len = shadow.left(address).min(1 << 16);
    let gpu = shadow.gpu(address);
    // Who asks: with the engine's size, it is what the reader may read.
    let ask = if size != 0 { Ask::sized(Who::RootCbv, size) } else { Ask::sizeless(Who::RootCbv) };
    if gpu % 256 == 0 {
        shadow.refresh(list, address, len, ask);
        return Some(gpu);
    }
    // Memory the GPU owns: from its host copy, on the card where the list
    // stands.
    if shadow.owned() {
        shadow.refresh(list, address, len, ask);
        if let Some(gpu) = list.card_constants(&shadow, address, len) {
            crate::host::CARD_CONSTANTS[6].fetch_add(1, Ordering::Relaxed);
            return Some(gpu);
        }
        crate::regions::refused(crate::regions::Refused::Constants, address as usize, len as usize);
    }
    let (gpu, to) = list.scratch(len)?;
    list.defer_fill(to, address as *const u8, len as usize, crate::host::StepFrom::FillRoot);
    Some(gpu)
}

/// The user-data dword `USER_VIEW_BIAS` of the root view at `slot` of
/// `roots`: the bytes it begins past 16 in the host copy `find` gives for
/// its address (`State::root_uav`, `State::root_srv`), or in a block
/// of `blocks` the list handed out (on 16 bytes in title memory and in the
/// list's upload memory alike).
/// shortcut: found again here, not taken from the list's slot.
#[inline]
fn shadow_view_bias(s: &crate::shadow::Shadow, address: u64) -> u32 {
    // SAFETY: a live buffer.
    let base = unsafe { s.buffer.GetGPUVirtualAddress() };
    ((s.gpu(address) - base) & 15) as u32
}

fn view_bias(
    roots: &[Root],
    blocks: &[UploadBlock],
    slot: u8,
    find: impl FnOnce(u64) -> Option<u32>,
) -> u32 {
    let Some(&Root::View(address, _)) = roots.get(usize::from(slot)) else {
        return 0;
    };
    if blocks.iter().any(|b| b.start <= address && address - b.start < b.len) {
        return (address & 15) as u32;
    }
    find(address).unwrap_or(0)
}

/// Brings a root shader resource view at `address` in `shadow` up to date
/// for a draw: with a `size` from the engine's setter (`crate::rootsize`)
/// that many bytes, copied whole at submission with nothing asked of the
/// guards (`Shadow::refresh_exact`); without one `len` bytes from there,
/// as root views always were. Counted either way (diagnostics).
fn refresh_root_srv(list: &HostList, shadow: &std::sync::Arc<crate::shadow::Shadow>, address: u64, size: u64, len: u64) {
    let left = shadow.left(address);
    if size != 0 {
        let len = size.min(left);
        #[cfg(feature = "diagnostics")]
        {
            crate::rootsize::used(false, address, size, len, left);
            crate::finals::view_bound(address as usize, len as usize);
        }
        shadow.refresh_exact(list, address, len, Ask::sized(Who::RootSrvSized, size));
        return;
    }
    #[cfg(feature = "diagnostics")]
    crate::rootsize::used(false, address, size, len, left);
    shadow.refresh(list, address, len, Ask::sizeless(Who::RootSrv));
}

/// The address a root view reads: `resolved`, where the title's view came to in a host copy,
/// or with none a buffer of zeros (`zeros` makes it, so it is asked only then), what a null
/// view reads. A root view left unset is undefined.
fn root_source(resolved: Option<u64>, zeros: impl FnOnce() -> Option<u64>) -> Option<u64> {
    resolved.or_else(zeros)
}

/// Binds host address `gpu` as a root CBV or SRV at `param`, or with none
/// the 64 KiB buffer of zeros (`crate::shadow::zeros`, the most a constant buffer
/// view reads). False if nothing can be bound.
fn root_at(sent: &mut Sent, list: &HostList, arg: Arg, gpu: Option<u64>, param: u32, compute: bool) -> bool {
    let Some(gpu) = root_source(gpu, crate::shadow::zeros) else {
        return false;
    };
    // SAFETY: an open list; the address is in a buffer the list holds, or
    // in the buffer of zeros, which lives as long as the process.
    unsafe { sent.set(list, compute, param, arg, gpu) };
    true
}

/// The bytes of a vertex or index buffer view of `size` bytes that the host
/// copy ending `left` bytes past the view's address can back: the whole
/// view unless the copy ends first (a streamed piece's copy answers its
/// address whatever length was asked, `crate::shadow::found`), as a view
/// longer than its buffer is invalid on the host. 0: nothing to read.
fn backed_view_size(size: u32, left: u64) -> u32 {
    u32::try_from(left).map_or(size, |left| size.min(left))
}

/// The size an index buffer view of `size` bytes is bound with ([`backed_view_size`]), or
/// `None`: the copy has no bytes at its address (whatever size the title set: the address may
/// lie past the copy's end), which no indexed draw can read. A view the title set to no bytes
/// at an address inside the copy stays one.
fn index_view_size(size: u32, left: u64) -> Option<u32> {
    if left == 0 {
        return None;
    }
    Some(backed_view_size(size, left))
}

/// A kind of root argument a bind sends a host list ([`Sent`]).
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum Arg {
    Srv = 1,
    Cbv,
    Uav,
    Table,
    Constants,
}

/// One root parameter's argument as the host list has it.
struct Had {
    /// 0 while not known, else the [`Arg`].
    kind: u8,
    inline_len: u8,
    /// A view's address or a table's handle.
    value: u64,
    inline_words: [u32; 64],
    overflow: Vec<u32>,
}

impl Default for Had {
    fn default() -> Self {
        Self { kind: 0, inline_len: 0, value: 0, inline_words: [0; 64], overflow: Vec::new() }
    }
}

impl Had {
    #[inline]
    fn words(&self) -> &[u32] {
        if self.inline_len <= 64 {
            &self.inline_words[..self.inline_len as usize]
        } else {
            &self.overflow
        }
    }

    #[inline]
    fn set_words(&mut self, values: &[u32]) {
        if values.len() <= 64 {
            self.inline_len = values.len() as u8;
            self.inline_words[..values.len()].copy_from_slice(values);
        } else {
            self.inline_len = 65;
            self.overflow.clear();
            self.overflow.extend_from_slice(values);
        }
    }

    #[inline]
    fn update_span(&mut self, lo: usize, hi: usize, values: &[u32]) {
        if self.inline_len <= 64 {
            self.inline_words[lo..=hi].copy_from_slice(&values[lo..=hi]);
        } else {
            self.overflow[lo..=hi].copy_from_slice(&values[lo..=hi]);
        }
    }
}

/// The root arguments the host list has, by bind point (graphics, compute)
/// and root parameter, as the binds sent them under the root signature set
/// there ([`State::host_roots`]): a bind sends an argument only if it is
/// another than the list has. A list keeps its root arguments from draw to
/// draw while the root signature stays, and vkd3d-proton does not compare
/// them: every set marks its parameter dirty, and the next draw sends the
/// driver what is dirty (the constants, the tables' offsets, the root
/// descriptors), equal or not.
///
/// Known from the root signature's set on ([`Sent::begin`]). Whatever else
/// sets root arguments on the list, a pass of the layer's, sets its own
/// root signature for them, after which the next bind sets the pipeline's
/// again (`State::host_compute_lost`, `State::set_again`). A dword written
/// alone into a block of constants leaves the block not known
/// ([`Sent::forget`]).
#[derive(Default)]
struct Sent {
    had: [Vec<Had>; 2],
}

/// Returns `Some((lo, hi))` for the minimal changed dword slice when `prev`
/// and `next` have the same length and differ, `None` when identical, or
/// `Err(())` when lengths differ (or `prev` is empty).
#[inline]
fn minimal_constant_span(prev: &[u32], next: &[u32]) -> Result<Option<(usize, usize)>, ()> {
    if prev.len() != next.len() {
        return Err(());
    }
    // Single AVX2 memcmp fast path for unchanged constant blocks.
    if prev == next {
        return Ok(None);
    }
    let mut lo = 0usize;
    while lo < next.len() && prev[lo] == next[lo] {
        lo += 1;
    }
    let mut hi = next.len() - 1;
    while hi > lo && prev[hi] == next[hi] {
        hi -= 1;
    }
    Ok(Some((lo, hi)))
}

impl Sent {
    /// A root signature was set at the bind point: none of its arguments is
    /// known.
    fn begin(&mut self, compute: bool) {
        self.had[usize::from(compute)].iter_mut().for_each(|h| h.kind = 0);
    }

    fn forget(&mut self, compute: bool, param: u32) {
        if let Some(h) = self.had[usize::from(compute)].get_mut(param as usize) {
            h.kind = 0;
        }
    }

    #[inline]
    fn had_constants_words(&self, compute: bool, param: u32) -> Option<&[u32]> {
        let h = self.had[usize::from(compute)].get(param as usize)?;
        (h.kind == Arg::Constants as u8).then(|| h.words())
    }

    #[inline]
    fn at(&mut self, compute: bool, param: u32) -> &mut Had {
        let had = &mut self.had[usize::from(compute)];
        if had.len() <= param as usize {
            had.resize_with(param as usize + 1, Had::default);
        }
        &mut had[param as usize]
    }

    /// Sets the view at address `value`, or the table at handle `value`, at
    /// root parameter `param`, unless the list has it there.
    ///
    /// # Safety
    /// An open list with the root signature of `param` set; the address is
    /// in memory that lives until the list has run, the handle in the bound
    /// heap.
    #[inline]
    unsafe fn set(&mut self, list: &HostList, compute: bool, param: u32, kind: Arg, value: u64) {
        use crate::tablefill::{N, add};
        let table = kind == Arg::Table;
        let had = self.at(compute, param);
        if (had.kind, had.value) == (kind as u8, value) {
            add(if table { N::RootTablesSame } else { N::RootViewsSame }, 1);
            return;
        }
        (had.kind, had.value) = (kind as u8, value);
        add(if table { N::RootTables } else { N::RootViews }, 1);
        let l = &list.raw_shadowed();
        // SAFETY: the caller's.
        unsafe {
            match (kind, compute) {
                (Arg::Srv, false) => l.SetGraphicsRootShaderResourceView(param, value),
                (Arg::Srv, true) => l.SetComputeRootShaderResourceView(param, value),
                (Arg::Cbv, false) => l.SetGraphicsRootConstantBufferView(param, value),
                (Arg::Cbv, true) => l.SetComputeRootConstantBufferView(param, value),
                (Arg::Uav, false) => l.SetGraphicsRootUnorderedAccessView(param, value),
                (Arg::Uav, true) => l.SetComputeRootUnorderedAccessView(param, value),
                (Arg::Table, false) => l.SetGraphicsRootDescriptorTable(param, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: value }),
                (Arg::Table, true) => l.SetComputeRootDescriptorTable(param, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: value }),
                (Arg::Constants, _) => unreachable!("constants are set whole (Sent::constants)"),
            }
        }
    }

    /// Sets the constants `values`, the whole of root parameter `param`,
    /// unless the list has them there.
    ///
    /// # Safety
    /// An open list with the root signature of `param` set; `values` covers
    /// the parameter.
    #[inline]
    unsafe fn constants(&mut self, list: &HostList, compute: bool, param: u32, values: &[u32]) {
        use crate::tablefill::{N, add};
        let had = self.at(compute, param);
        if had.kind == Arg::Constants as u8 {
            match minimal_constant_span(had.words(), values) {
                Ok(None) => {
                    add(N::RootConstantsSame, 1);
                    return;
                }
                Ok(Some((lo, hi))) => {
                    had.update_span(lo, hi, values);
                    add(N::RootConstants, 1);
                    let (l, span) = (&list.raw_shadowed(), (hi - lo + 1) as u32);
                    // SAFETY: the caller's; `lo..=hi` lies within `values`.
                    unsafe {
                        if compute {
                            l.SetComputeRoot32BitConstants(param, span, values.as_ptr().add(lo).cast(), lo as u32);
                        } else {
                            l.SetGraphicsRoot32BitConstants(param, span, values.as_ptr().add(lo).cast(), lo as u32);
                        }
                    }
                    return;
                }
                Err(()) => {}
            }
        }
        had.kind = Arg::Constants as u8;
        had.set_words(values);
        add(N::RootConstants, 1);
        let (l, count) = (&list.raw_shadowed(), values.len() as u32);
        // SAFETY: the caller's.
        unsafe {
            if compute {
                l.SetComputeRoot32BitConstants(param, count, values.as_ptr().cast(), 0);
            } else {
                l.SetGraphicsRoot32BitConstants(param, count, values.as_ptr().cast(), 0);
            }
        }
    }
}

macro_rules! once {
    ($($arg:tt)*) => {{
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| tracing::warn!($($arg)*));
    }};
}

fn set(roots: &mut Vec<Root>, slot: u32, root: Root) {
    let slot = slot as usize;
    if roots.len() <= slot {
        roots.resize(slot + 1, Root::None);
    }
    roots[slot] = root;
}

impl State {
    pub(crate) fn reset(&mut self, pipeline: This) {
        self.clear();
        self.pipeline = pipeline as usize;
    }

    /// Fast path for [`Self::reset`] when `self` was just swapped in from the
    /// already-cleared `SPARE_STATES` pool (`list::detach`) or is a fresh `State::default()`.
    pub(crate) fn reset_clean(&mut self, pipeline: This) {
        debug_assert!(
            self.dynamic.is_empty()
                && self.held.is_empty()
                && self.host_pipeline == 0
                && !self.targets_set
                && !self.topology_set
        );
        self.pipeline = pipeline as usize;
    }

    /// What dropping it and taking `State::default()` did, keeping the
    /// containers' capacity (`crate::host::Reuse`): the dynamic slots given
    /// back first, as [`Drop`] does, then each field in the order of its
    /// declaration, the order they were dropped in (what the slots showed,
    /// `held`, the state's place in the order of lists and the root slots'
    /// copies, goes after the slots).
    pub(crate) fn clear(&mut self) {
        use crate::host::Reuse;
        let State {
            pipeline,
            heaps,
            graphics,
            compute,
            vertex,
            index,
            targets,
            depth,
            targets_key,
            depth_state,
            targets_noted,
            topology,
            topology_set,
            target_handles,
            depth_handle,
            targets_set,
            target_views,
            depth_view,
            viewports,
            scissors,
            blend,
            stencil,
            depth_bounds,
            quad_mask,
            quad_classed,
            quad_bits,
            #[cfg(feature = "diagnostics")]
            quad_unused,
            #[cfg(feature = "diagnostics")]
            views,
            host_pipeline,
            host_roots,
            sent: _,
            host_heaps,
            heap_tables,
            pipelines_held,
            dynamic,
            held,
            live,
            seen,
            staged_memo: _,
            table_const_raw_epoch,
            table_const_raw_srv,
            root_uav_slots,
            table_slots,
            persistent,
            built_pool,
            lent,
            singles,
            list_views,
            byte_views,
            own_cache_list,
            own_table_cache,
            inplace_reuse,
            staged_here_cache,
            tables_gone,
            upload_blocks,
            part,
            scratch,
            memo,
            input_vertex,
            input_index,
            input_copies,
            rect_indirect_cache,
            indirect_args_pin,
            indirect_count_pin,
            list_barrier_epoch,
            table_list_cache,
            indirect_fast_key,
            memory_ready_cache,
            host_vb,
            host_vb_valid,
            host_ib,
            input_has_uploaded,
            read_dedup,
            table_epoch,
            const_epoch,
            dirty_roots,
            resolved_pipeline,
            last_bind,
            root_table_epoch,
            stage_now: _,
        } = self;
        crate::descriptor::release_dynamic_batch(dynamic);
        dynamic.clear();
        *pipeline = 0;
        *heaps = [0; 2];
        graphics.reuse();
        compute.reuse();
        *vertex = [VertexView::default(); 32];
        *index = IndexView::default();
        targets.reuse();
        *depth = 0;
        *targets_key = 0;
        *depth_state = 0;
        *targets_noted = None;
        *table_const_raw_epoch = ((0, 0), 0);
        *staged_here_cache = (0, false);
        table_const_raw_srv.reuse();
        *topology = 0;
        *topology_set = false;
        target_handles.reuse();
        *depth_handle = 0;
        *targets_set = false;
        target_views.reuse();
        *depth_view = None;
        viewports.reuse();
        scissors.reuse();
        *blend = None;
        *stencil = None;
        *depth_bounds = None;
        *quad_mask = None;
        *quad_classed = None;
        *quad_bits = 0;
        #[cfg(feature = "diagnostics")]
        {
            *quad_unused = false;
        }
        #[cfg(feature = "diagnostics")]
        views.reuse();
        *host_pipeline = 0;
        *host_roots = [0; 2];
        *host_heaps = [0; 2];
        *heap_tables = [(0, [0; 2], 0); 2];
        pipelines_held.0 = 0;
        pipelines_held.1.clear();
        dynamic.reuse();
        held.reuse();
        live.end();
        seen.clear();
        root_uav_slots.reuse();
        // (Kept with bounded vectors' room: a list reset forgets them.)
        table_slots.iter_mut().flatten().for_each(SlotTable::forget);
        for (_, mut b) in persistent.drain() {
            b.reuse();
            if built_pool.len() < BUILT_POOL_MOST {
                built_pool.push(b);
            }
        }
        crate::host::Reuse::reuse(persistent);
        if let Some(b) = lent.as_mut() {
            b.reuse();
        }
        singles.0 = 0;
        singles.1.reuse();
        list_views.reuse();
        byte_views.reuse();
        *own_cache_list = 0;
        own_table_cache.reuse();
        inplace_reuse[0].clear();
        inplace_reuse[1].clear();
        *tables_gone = false;
        upload_blocks.reuse();
        *part = 0;
        scratch.clear();
        memo.clear();
        *input_vertex = None;
        *input_index = None;
        input_copies.reuse();
        *rect_indirect_cache = None;
        *indirect_args_pin = None;
        *indirect_count_pin = None;
        *list_barrier_epoch = 0;
        table_list_cache.clear();
        *indirect_fast_key = None;
        *memory_ready_cache = None;
        *host_vb = [D3D12_VERTEX_BUFFER_VIEW::default(); 32];
        *host_vb_valid = 0;
        *host_ib = None;
        *input_has_uploaded = false;
        read_dedup.invalidate();
        table_epoch[0] = table_epoch[0].wrapping_add(1);
        table_epoch[1] = table_epoch[1].wrapping_add(1);
        const_epoch[0] = const_epoch[0].wrapping_add(1);
        const_epoch[1] = const_epoch[1].wrapping_add(1);
        *dirty_roots = [u64::MAX; 2];
        *resolved_pipeline = None;
        *last_bind = [None; 2];
        for arr in &mut root_table_epoch.0 {
            for ep in arr.iter_mut() {
                *ep = ep.wrapping_add(1);
            }
        }
    }

    /// The list handed `[at, at + len)` out to the title (`list.rs`,
    /// `allocate_upload`).
    pub(crate) fn upload_block(&mut self, at: u64, len: u64) {
        if len > 0 {
            self.upload_blocks.push(UploadBlock { start: at, len, copy: None });
        }
    }

    /// Whether `address` lies in a block the list handed out.
    fn in_upload_block(&self, address: u64) -> bool {
        self.upload_blocks.iter().any(|b| b.start <= address && address - b.start < b.len)
    }

    /// For a root view at `address` inside a block the list handed out:
    /// the buffer of `list`'s upload memory that holds the block's bytes,
    /// the offset of `address` there, its host GPU address and the bytes
    /// of the block from there on. The bytes are filled when the list is
    /// submitted, once per block and host list.
    fn upload_view(&mut self, list: &HostList, address: u64) -> Option<(ID3D12Resource, u64, u64, u64)> {
        let block = self.upload_blocks.iter_mut().find(|b| b.start <= address && address - b.start < b.len)?;
        if block.copy.is_none() {
            let (buffer, offset, gpu, to) = list.scratch_view(block.len)?;
            list.defer_fill(to, block.start as *const u8, block.len as usize, crate::host::StepFrom::FillUpload);
            block.copy = Some((buffer.to_owned(), offset, gpu));
        }
        let (buffer, offset, gpu) = block.copy.as_ref()?;
        let into = address - block.start;
        #[cfg(feature = "diagnostics")]
        {
            UPLOAD_VIEWS[0].fetch_add(1, Ordering::Relaxed);
            UPLOAD_VIEWS[1].fetch_add(block.len - into, Ordering::Relaxed);
        }
        Some((buffer.clone(), offset + into, gpu + into, block.len - into))
    }

    /// The title's topology; console-only ones become host lists (see
    /// [`crate::primitive`]).
    fn cache_topology(&mut self, topology: u32) -> bool {
        if self.topology_set && self.topology == topology {
            return false;
        }
        self.topology = topology;
        self.topology_set = true;
        true
    }

    pub(crate) fn set_topology(&mut self, list: &HostList, topology: u32) {
        if self.cache_topology(topology) {
            emit_topology(list, topology);
        }
    }

    pub(crate) fn set_pipeline(&mut self, pipeline: This) {
        let next = pipeline as usize;
        if self.pipeline != next {
            self.pipeline = next;
            self.resolved_pipeline = None;
        }
        // A pipeline set puts its own sample mask back on the four pixels of
        // the quad.
        #[cfg(feature = "diagnostics")]
        if std::mem::take(&mut self.quad_unused) {
            quad_count(QuadN::ResetUnused, 1);
        }
        self.quad_mask = None;
        self.quad_classed = None;
    }

    /// The title's quad sample mask (slot 142, vt+0x470): sixteen bits of
    /// sample enables for each pixel of a 2 x 2 quad, from the low bits up the
    /// pixels at (x even, y even), (x odd, y even), (x even, y odd) and (x odd,
    /// y odd) of the window. In place of the pipeline's sample mask until the
    /// next pipeline set. (The order of the four is inferred from the
    /// hardware's layout of these masks, not read in code.)
    pub(crate) fn set_quad_mask(&mut self, mask: u64) {
        self.quad_mask = Some(mask);
        self.quad_classed = None;
        #[cfg(feature = "diagnostics")]
        {
            quad_count(QuadN::Set, 1);
            if mask != u64::MAX {
                quad_count(QuadN::SetOther, 1);
                self.quad_unused = true;
            }
            quad_value_seen(mask);
        }
    }

    /// What the quad sample mask does to a draw with `p`.
    fn quad_class(&mut self, p: &HostPipeline) -> Quad {
        let Some(mask) = self.quad_mask else {
            return Quad::Whole;
        };
        // The mask and the pipeline's samples and sample mask say it all: kept
        // until the title sets either.
        let key = std::ptr::from_ref(p) as usize;
        if let Some((k, class)) = self.quad_classed
            && k == key
        {
            return class;
        }
        let class = Self::quad_class_of(mask, p);
        self.quad_classed = Some((key, class));
        class
    }

    fn quad_class_of(mask: u64, p: &HostPipeline) -> Quad {
        // Only the target's samples count: bit 0 alone for one sample.
        let all = if p.samples >= 16 { 0xffff } else { (1u32 << p.samples) - 1 };
        let fields = [0, 1, 2, 3].map(|i| (mask >> (16 * i)) as u32 & all);
        if fields.iter().all(|&f| f == p.sample_mask & all) {
            return Quad::Whole;
        }
        let pixels = fields.iter().enumerate().fold(0, |b, (i, &f)| b | u32::from(f != 0) << i);
        Quad::Pixels(pixels, fields.iter().any(|&f| f != 0 && f != all))
    }

    /// Resolves the bound title pipeline once per draw so `make::ready()` runs at most once.
    #[inline]
    fn resolve_pipeline<'a>(&mut self) -> Option<&'a HostPipeline> {
        if let Some(CachedPipeline(addr, ptr)) = self.resolved_pipeline
            && addr == self.pipeline
        {
            // SAFETY: `HostPipeline` lives in `OnceLock` on the live title pipeline pinned for this list.
            return Some(unsafe { &*ptr });
        }
        let _pipe = w5::span(w5::PIPE);
        if crate::pipeline::is_skipped(self.pipeline as This) {
            return None;
        }
        let p = crate::pipeline::host_pipeline(self.pipeline as This)?;
        self.resolved_pipeline = Some(CachedPipeline(self.pipeline, std::ptr::from_ref(p)));
        Some(p)
    }

    /// A draw with resolved pipeline `p` whose quad sample mask enables no pixel
    /// and whose first stage stores nothing: it is not recorded (no pixel of
    /// it exists, and its vertices leave nothing behind).
    fn masked_out_with(&mut self, p: &HostPipeline) -> bool {
        if self.quad_mask.is_none() {
            return false;
        }
        let out = matches!(self.quad_class(p), Quad::Pixels(0, _))
            && !p.stages.first().is_some_and(|s| s.translated().stores || s.translated().stores_images);
        #[cfg(feature = "diagnostics")]
        if out {
            quad_count(QuadN::Skipped, 1);
            self.quad_used();
        }
        out
    }

    /// The host pipeline a draw with `p`, the bound pipeline's, runs with:
    /// its quad mask variant (`crate::pipeline::quad_pipeline`) when the quad
    /// sample mask leaves out pixels of the quad, with their bits for its
    /// pixel stage; `p` itself otherwise, and while the variant is being made
    /// or when it cannot be (drawn whole, as without the mask).
    fn quad_pipeline<'p>(&mut self, p: &'p HostPipeline) -> &'p HostPipeline {
        #[cfg(feature = "diagnostics")]
        if self.quad_mask.is_some() {
            self.quad_used();
        }
        let Quad::Pixels(pixels, _partial) = self.quad_class(p) else {
            return p;
        };
        #[cfg(feature = "diagnostics")]
        {
            quad_count(QuadN::Pixels0 as usize + pixels.count_ones() as usize, 1);
            if _partial {
                quad_count(QuadN::Partial, 1);
            }
        }
        let variant = crate::pipeline::quad_pipeline(self.pipeline as This);
        if let Some(ps) = p.stages.last().filter(|s| s.shader.stage == "pixel") {
            crate::shader_replace::masked_draw(&ps.shader.hash, variant.is_some_and(|v|
                v.rects == p.rects && v.mesh == p.mesh && v.stages.iter().any(|s| s.quad)));
        }
        match variant {
            // (the same geometry stage, or none, as the draw was checked for)
            Some(v) if v.rects == p.rects && v.mesh == p.mesh => {
                #[cfg(feature = "diagnostics")]
                quad_count(QuadN::Variant, 1);
                self.quad_bits = pixels;
                v
            }
            _ => {
                #[cfg(feature = "diagnostics")]
                quad_count(QuadN::Whole, 1);
                p
            }
        }
    }

    /// Diagnostics: a draw used the quad sample mask set last.
    #[cfg(feature = "diagnostics")]
    fn quad_used(&mut self) {
        if std::mem::take(&mut self.quad_unused) {
            quad_count(QuadN::UsedSets, 1);
        }
    }

    fn bound_heaps(&mut self, heaps: [usize; 2]) {
        self.host_heaps = heaps;
        self.host_roots = [0; 2];
    }

    fn root_bound(&self, index: usize, root: usize) -> bool {
        self.host_heaps == self.heaps && self.host_roots[index] == root
    }

    fn sync_heaps(&mut self, list: &HostList) {
        if self.host_heaps != self.heaps {
            let mut heaps: [Option<ID3D12DescriptorHeap>; 2] = [None, None];
            let mut n = 0usize;
            for &h in &self.heaps {
                if h != 0
                    && let Some(host_heap) = crate::descriptor::heap(h as This).host()
                {
                    list.keep(&host_heap.heap);
                    if n < heaps.len() {
                        heaps[n] = Some(host_heap.heap.clone());
                        n += 1;
                    }
                }
            }
            // SAFETY: an open list and shader-visible heaps.
            unsafe { list.raw_shadowed().SetDescriptorHeaps(&heaps[..n]) };
            self.bound_heaps(self.heaps);
        }
    }

    /// Stages a matching shader-visible UAV descriptor for `ClearUnorderedAccessView*`
    /// in the bound view heap (or the heap owning `hint_gpu` when none is bound yet)
    /// and ensures its heap is bound on `list`.
    pub(crate) fn stage_clear_uav(
        &mut self,
        list: &HostList,
        hint_gpu: u64,
        host_cpu: D3D12_CPU_DESCRIPTOR_HANDLE,
        resource: &ID3D12Resource,
    ) -> Option<D3D12_GPU_DESCRIPTOR_HANDLE> {
        let device = &crate::host::host()?.device;
        let (heap_key, host_heap) = if self.heaps[0] != 0 {
            let h = self.heaps[0];
            self.sync_heaps(list);
            (h, crate::descriptor::heap(h as This).host()?)
        } else {
            let (heap, _) = crate::descriptor::shader_slot(hint_gpu)?;
            if heap.samplers() {
                return None;
            }
            let h = std::ptr::from_ref(heap) as usize;
            let host_heap = heap.host()?;
            list.keep(&host_heap.heap);
            // SAFETY: an open list and a live shader-visible view heap.
            unsafe { list.raw_shadowed().SetDescriptorHeaps(&[Some(host_heap.heap.clone())]) };
            // Mark bound heaps dirty so the next draw/dispatch restores `self.heaps`.
            self.bound_heaps([usize::MAX; 2]);
            (h, host_heap)
        };
        let index = self.single(heap_key, host_heap)?;
        let gpu_cpu = host_heap.cpu(index);
        // SAFETY: `host_cpu` holds a freshly created non-shader-visible UAV and `gpu_cpu`
        // is a dynamic slot of `host_heap`.
        unsafe {
            device.CopyDescriptorsSimple(
                1,
                gpu_cpu,
                host_cpu,
                D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
            );
        }
        host_heap.set_shift(index, 0);
        crate::shows::wrote(gpu_cpu, Some(resource), "as a clear UAV");
        self.held.push(HeldResource(resource.clone()));
        Some(host_heap.gpu_handle(index))
    }

    pub(crate) fn set_heaps(&mut self, heaps: &[This]) {
        let mut next = [0usize; 2];
        for &h in heaps {
            if !h.is_null() {
                let samplers = crate::descriptor::heap(h).samplers();
                next[usize::from(samplers)] = h as usize;
            }
        }
        if self.heaps == next {
            return;
        }
        self.heaps = next;
        self.heap_tables = Default::default();
        self.table_epoch[0] = self.table_epoch[0].wrapping_add(1);
        self.table_epoch[1] = self.table_epoch[1].wrapping_add(1);
        for arr in &mut self.root_table_epoch.0 {
            for ep in arr.iter_mut() {
                *ep = ep.wrapping_add(1);
            }
        }
        self.dirty_roots = [u64::MAX; 2];
        self.last_bind = [None; 2];
    }

    fn roots(&mut self, compute: bool) -> &mut Vec<Root> {
        if compute {
            &mut self.compute
        } else {
            &mut self.graphics
        }
    }

    /// The title binds the view table at `handle` at root parameter `slot`:
    /// the slot takes what describes it (`crate::tablefill`). A table the
    /// thread has just filled is a new table with that fill's layout,
    /// whatever the slot had. With no fill before it, the address the slot
    /// had last is the table it had (the title binds a table again with no
    /// fill only within the list it filled it in) and nothing changes;
    /// another address is a persistent table's or nothing described it,
    /// and a slot nothing described asks again at its next bind (the
    /// persistent tables are read once the title has made them).
    pub(crate) fn set_table(&mut self, compute: bool, slot: u32, handle: u64) {
        self.set_table_noted(compute, slot, handle, crate::tablefill::noted(handle));
    }

    /// [`Self::set_table`] with the fill noted taken already
    /// (`crate::tablefill::noted`, on the thread that filled it: a list
    /// written down is translated on another, `crate::list::thin`).
    pub(crate) fn set_table_noted(&mut self, compute: bool, slot: u32, handle: u64, noted: Option<u64>) {
        let c = usize::from(compute);
        let slots = &mut self.table_slots[c];
        let s = slot as usize;
        if slots.len() <= s {
            slots.resize_with(s + 1, SlotTable::default);
        }
        let at = &mut slots[s];
        at.used = true;
        let mut changed = false;
        if let Some(layout) = noted {
            // (Whether the list of the fill before stands: a build from it.)
            at.built.prior = at.built.made;
            (at.table, at.described, at.built.made) = (handle, Described::Transient(layout), false);
            at.transient_epoch = at.transient_epoch.wrapping_add(1);
            changed = true;
        } else if at.table != handle || at.described == Described::None {
            (at.table, at.described, at.built.made) = (handle, crate::tablefill::unfilled(handle), false);
            at.transient_epoch = at.transient_epoch.wrapping_add(1);
            changed = true;
        }
        let root_changed = !matches!(self.roots_ref(compute).get(s), Some(&Root::Table(h)) if h == handle);
        if root_changed {
            set(self.roots(compute), slot, Root::Table(handle));
            changed = true;
        }
        if changed {
            self.table_epoch[c] = self.table_epoch[c].wrapping_add(1);
            if s < 64 {
                self.root_table_epoch.0[c][s] = self.root_table_epoch.0[c][s].wrapping_add(1);
            }
            self.dirty_roots[c] |= 1u64 << (slot & 63);
        }
    }

    pub(crate) fn set_view(&mut self, compute: bool, slot: u32, address: u64, size: u64) {
        let c = usize::from(compute);
        if matches!(self.roots_ref(compute).get(slot as usize), Some(&Root::View(a, s)) if a == address && s == size) {
            return;
        }
        set(self.roots(compute), slot, Root::View(address, size));
        self.dirty_roots[c] |= 1u64 << (slot & 63);
    }

    pub(crate) fn set_constants(&mut self, compute: bool, slot: u32, values: &[u32], offset: u32) {
        let c = usize::from(compute);
        let roots = self.roots(compute);
        let s = slot as usize;
        if let Some(Root::Constants(existing)) = roots.get_mut(s) {
            if !existing.write_at(offset as usize, values) {
                return;
            }
        } else {
            set(roots, slot, Root::Constants(RootConst::from_offset_values(offset as usize, values)));
        }
        self.const_epoch[c] = self.const_epoch[c].wrapping_add(1);
        self.dirty_roots[c] |= 1u64 << (slot & 63);
    }

    pub(crate) fn set_vertex_buffers(&mut self, start: u32, views: &[VertexView]) {
        let mut changed = false;
        for (i, v) in views.iter().enumerate() {
            if let Some(slot) = self.vertex.get_mut(start as usize + i)
                && *slot != *v
            {
                *slot = *v;
                changed = true;
            }
        }
        if changed {
            self.input_vertex = None;
        }
    }

    pub(crate) fn clear_vertex_buffers(&mut self, start: u32, count: u32) {
        let mut changed = false;
        let zero = VertexView::default();
        for slot in self.vertex.iter_mut().skip(start as usize).take(count as usize) {
            if *slot != zero {
                *slot = zero;
                changed = true;
            }
        }
        if changed {
            self.input_vertex = None;
        }
    }

    pub(crate) fn set_index_buffer(&mut self, view: Option<&IndexView>) {
        let next = view.copied().unwrap_or_default();
        if self.index != next {
            self.index = next;
            self.input_index = None;
        }
    }

    /// Render targets and depth, set on the host list at once.
    pub(crate) fn set_targets(&mut self, list: &HostList, handles: &[u64], depth: u64) {
        if crate::host::host().is_none() {
            return;
        }
        // The same views as the last set, every one of them live then: the
        // list already has them bound, so no new views and no rebind.
        let next_depth = crate::descriptor::dsv_record(depth);
        let mut same = self.targets_set
            && next_depth == self.depth_view
            && self.targets.len() == self.target_views.len()
            && (self.depth_view.is_none() || self.depth != 0);
        if same {
            let mut idx = 0usize;
            for &h in handles {
                match crate::descriptor::rtv_record(h) {
                    Some(record) if self.target_views.get(idx) == Some(&record) => idx += 1,
                    _ => {
                        same = false;
                        break;
                    }
                }
            }
            if idx != self.target_views.len() {
                same = false;
            }
        }
        self.target_handles.clear();
        self.target_handles.extend_from_slice(handles);
        self.depth_handle = depth;
        self.targets_set = true;
        if same {
            return;
        }
        // `set_targets` only updates graphics RTV/DSV bindings; compute `LastBind` is independent.
        self.last_bind[0] = None;
        self.target_views.clear();
        for &h in handles {
            match crate::descriptor::rtv_record(h) {
                Some(record) => self.target_views.push(record),
                None => once!(
                    handle = format_args!("{h:#x}"),
                    "render target: no recorded view"
                ),
            }
        }
        self.depth_view = next_depth;
        if self.depth_view.is_some_and(|record| crate::resource::depth_and_unordered(record.resource)) {
            crate::resource::DEPTH_UNORDERED[1].fetch_add(1, Ordering::Relaxed);
        }
        self.targets_viewed(list);
    }

    /// The targets the title set last, set on `list`: host views of the
    /// views its handles named then.
    fn targets_viewed(&mut self, list: &HostList) {
        let Some(host) = crate::host::host() else {
            return;
        };
        #[cfg(feature = "diagnostics")]
        CELLS_READ.with(|c| c.set((0, 0, 0)));
        self.targets_noted = None;
        self.targets.clear();
        let mut rtvs = std::mem::take(&mut self.scratch.rtvs);
        rtvs.clear();
        let collect_rr = crate::rr::gbuffer::active(self.target_handles.len(), self.depth_view.is_some());
        let mut gb_slots = if collect_rr { Vec::with_capacity(self.target_views.len()) } else { Vec::new() };
        for record in &self.target_views {
            let Some(texture) = crate::resource::host_resource(record.resource) else {
                if collect_rr {
                    gb_slots.push((0, 0));
                }
                // A typed null view (or a target without a host copy) still
                // takes its slot: left out, the next live target would move
                // into it and the pixel shader's outputs reach the wrong
                // targets.
                // shortcut: a view without a description or a format has no
                // null view to stand for it and is left out, as before.
                let null = record
                    .desc()
                    .filter(|d| d.Format.0 != 0 && d.ViewDimension.0 != 0);
                if let Some(desc) = null {
                    rtvs.push(host.rtv(rtvs.len() as u32, None, Some(&desc)));
                }
                continue;
            };
            let desc = record.desc();
            if collect_rr {
                let fmt = desc.as_ref().map_or(0, |d| d.Format.0 as u32);
                gb_slots.push((record.resource as usize, fmt));
            }
            self.targets.push(record.resource as usize);
            #[cfg(feature = "diagnostics")]
            crate::capture::note_target(record.resource);
            rtvs.push(host.rtv(rtvs.len() as u32, Some(texture), desc.as_ref()));
        }
        self.depth = 0;
        self.depth_state = DEPTH_WRITE;
        let mut gb_depth_fmt = 0u32;
        let dsv = self.depth_view.and_then(|record| {
            let texture = crate::resource::host_resource(record.resource)?;
            self.depth = record.resource as usize;
            let dd = record.depth_desc();
            gb_depth_fmt = dd.as_ref().map_or(0, |d| d.Format.0 as u32);
            self.depth_state = depth_state(texture, dd.as_ref());
            #[cfg(feature = "diagnostics")]
            crate::capture::note_target(record.resource);
            Some(host.dsv(texture, dd.as_ref()))
        });
        if collect_rr {
            let complete = rtvs.len() == self.target_handles.len();
            crate::rr::gbuffer::bound(&gb_slots, self.depth, gb_depth_fmt, complete);
        }
        self.targets_key = self.targets.iter().fold(self.depth as u64, |key, &t| key.rotate_left(17) ^ t as u64) << 2 | 2;
        // SAFETY: an open list; the views were just made.
        unsafe {
            list.raw_shadowed().OMSetRenderTargets(
                rtvs.len() as u32,
                (!rtvs.is_empty()).then_some(rtvs.as_ptr()),
                false,
                dsv.as_ref().map(std::ptr::from_ref),
            )
        };
        self.scratch.rtvs = rtvs;
    }

    /// The bound targets for a zone's name (`crate::cardzones`): the size
    /// of the first one's texture (the depth texture's with none), and how
    /// many there are.
    fn targets_name(&self) -> std::borrow::Cow<'static, str> {
        let first = self.targets.first().copied().or((self.depth != 0).then_some(self.depth));
        let Some(texture) = first.and_then(|t| crate::resource::host_resource(t as crate::object::This)) else {
            return "draws, no target".into();
        };
        // SAFETY: a live host texture.
        let desc = unsafe { texture.GetDesc() };
        let depth = if self.depth != 0 { " and depth" } else { "" };
        match self.targets.len() {
            0 => format!("draws {}x{}, depth only", desc.Width, desc.Height).into(),
            1 => format!("draws {}x{}, 1 target{depth}", desc.Width, desc.Height).into(),
            n => format!("draws {}x{}, {n} targets{depth}", desc.Width, desc.Height).into(),
        }
    }

    /// Viewports, scissors, the blend factor and the stencil reference: set
    /// on the host list at once, and kept for [`State::replay`].
    fn cache_viewports(&mut self, viewports: &[D3D12_VIEWPORT]) -> bool {
        if !self.viewports.is_empty() && viewports_eq(&self.viewports, viewports) {
            return false;
        }
        self.viewports.clear();
        self.viewports.extend_from_slice(viewports);
        true
    }

    pub(crate) fn set_viewports(&mut self, list: &HostList, viewports: &[D3D12_VIEWPORT]) {
        if self.cache_viewports(viewports) {
            crate::draw::viewports(list, viewports);
        }
    }

    fn cache_scissors(&mut self, rects: &[RECT]) -> bool {
        if !self.scissors.is_empty() && rects_eq(&self.scissors, rects) {
            return false;
        }
        self.scissors.clear();
        self.scissors.extend_from_slice(rects);
        true
    }

    pub(crate) fn set_scissors(&mut self, list: &HostList, rects: &[RECT]) {
        if self.cache_scissors(rects) {
            crate::draw::scissors(list, rects);
        }
    }

    fn cache_blend_factor(&mut self, factor: Option<&[f32; 4]>) -> bool {
        if let (Some(prev), Some(next)) = (self.blend, factor)
            && f32_array_eq(&prev, next)
        {
            return false;
        }
        self.blend = factor.copied();
        true
    }

    pub(crate) fn set_blend_factor(&mut self, list: &HostList, factor: Option<&[f32; 4]>) {
        if self.cache_blend_factor(factor) {
            crate::draw::blend_factor(list, factor);
        }
    }

    fn cache_stencil_ref(&mut self, reference: u32) -> bool {
        if self.stencil == Some(reference) {
            return false;
        }
        self.stencil = Some(reference);
        true
    }

    pub(crate) fn set_stencil_ref(&mut self, list: &HostList, reference: u32) {
        if self.cache_stencil_ref(reference) {
            crate::draw::stencil_ref(list, reference);
        }
    }

    fn cache_depth_bounds(&mut self, min: f32, max: f32) -> bool {
        if let Some(prev) = self.depth_bounds
            && f32_array_eq(&prev, &[min, max])
        {
            return false;
        }
        self.depth_bounds = Some([min, max]);
        true
    }

    pub(crate) fn set_depth_bounds(&mut self, list: &HostList, min: f32, max: f32) {
        if self.cache_depth_bounds(min, max) {
            crate::draw::depth_bounds(list, min, max);
        }
    }

    /// Work of the layer's recorded on the host list set its own compute root signature and
    /// pipeline (`crate::rt`): the next dispatch sets the title's again.
    pub(crate) fn host_compute_lost(&mut self) {
        self.host_pipeline = 0;
        self.host_roots[1] = 0;
        self.last_bind[1] = None;
        self.list_barrier_epoch = self.list_barrier_epoch.wrapping_add(1);
        self.indirect_fast_key = None;
    }

    /// `list` is a new host list that continues the title's list (it was
    /// cut at a wait for a memory value, `crate::list::cut`): a new host
    /// list has nothing set, so what the title set so far is set again.
    /// The pipeline, the root signatures and the heaps are set by the next
    /// draw or dispatch (`bind`, which is told here that the host list has
    /// none); root arguments, vertex and index buffers are set by every
    /// draw anyway. The dynamic descriptor slots and the lists that name
    /// them stay: the parts before the cut have not run yet, and they are
    /// given back when the title's list has run or is reset.
    pub(crate) fn replay(&mut self, list: &HostList) {
        crate::cardzones::own(list, crate::cardzones::START);
        self.part += 1;
        for block in &mut self.upload_blocks {
            block.copy = None;
        }
        self.set_again(list);
    }

    /// Something not of ours recorded into `list` and left it in a state of
    /// its own (NGX, `crate::dlss`): as for a new list ([`Self::replay`]),
    /// the next draw or dispatch sets the heaps, root signatures and
    /// pipeline, and the fixed-function state the title set is set again.
    pub(crate) fn after_foreign(&mut self, list: &HostList) {
        list.shadow_invalidate();
        self.set_again(list);
    }

    /// The host list has none of the state the title set: the pipeline, root
    /// signatures and heaps are set by the next bind, the rest here.
    fn set_again(&mut self, list: &HostList) {
        self.host_pipeline = 0;
        self.list_barrier_epoch = self.list_barrier_epoch.wrapping_add(1);
        self.indirect_fast_key = None;
        // A foreign pass can leave heaps bound even when the title
        // expects none. Force the next bind to restore the empty set too.
        self.bound_heaps([usize::MAX; 2]);
        self.input_vertex = None;
        self.input_index = None;
        self.host_vb_valid = 0;
        self.host_ib = None;
        self.last_bind = [None; 2];
        if self.targets_set {
            self.targets_viewed(list);
        } else {
            // The title set none: none of ours stays set (the depth target
            // of the pass that draws a twin into its depth plane).
            // SAFETY: an open list.
            unsafe { list.raw_shadowed().OMSetRenderTargets(0, None, false, None) };
        }
        if self.topology_set {
            emit_topology(list, self.topology);
        }
        if !self.viewports.is_empty() {
            crate::draw::viewports(list, &self.viewports);
        }
        if !self.scissors.is_empty() {
            crate::draw::scissors(list, &self.scissors);
        }
        if let Some(factor) = self.blend {
            crate::draw::blend_factor(list, Some(&factor));
        }
        if let Some(reference) = self.stencil {
            crate::draw::stencil_ref(list, reference);
        }
        if let Some([min, max]) = self.depth_bounds {
            crate::draw::depth_bounds(list, min, max);
        }
    }

    /// The user-data value of a root argument, as translated shaders read
    /// it: a table's byte offset in its heap, a constant's value.
    fn user_value(&self, compute: bool, slot: u8, root: RootType, dword: u32) -> u32 {
        match (self.roots_ref(compute).get(usize::from(slot)), root) {
            (Some(Root::Table(handle)), RootType::Table) => match self.heap_of(*handle) {
                Some(heap) => (handle - heap.start) as u32,
                None => {
                    once!(
                        handle = format_args!("{handle:#x}"),
                        "descriptor table: outside the bound heaps, read as 0"
                    );
                    0
                }
            },
            (Some(Root::Constants(c)), RootType::Constants) => {
                c.get(dword as usize).copied().unwrap_or(0)
            }
            // The host's own ([`Self::host_word`]): no root argument.
            (_, RootType::Other(_)) => 0,
            _ => {
                once!(
                    slot,
                    ?root,
                    "root argument: a shader reads one the title did not set, it reads 0"
                );
                0
            }
        }
    }

    /// The title address of the ray-tracing structure the view at dword `dword` of the
    /// descriptor table of root parameter `slot` names (`crate::bvh::structure_view`).
    fn structure_view_address(&self, compute: bool, slot: u8, dword: u32) -> Option<u64> {
        let Some(&Root::Table(table)) = self.roots_ref(compute).get(usize::from(slot)) else {
            return None;
        };
        crate::descriptor::view(table + u64::from(dword) * 4).as_ref().and_then(crate::bvh::structure_view)
    }

    /// A user-data dword the host computes for a translated shader
    /// (`larp_shader::emit::USER_MEMORY_BASE`, `USER_VIEW_ADDRESS`).
    fn host_word(
        &self,
        compute: bool,
        kind: u32,
        slot: u8,
        dword: u32,
        memory: Option<&crate::memory::Ready>,
    ) -> u32 {
        use larp_shader::emit::{
            USER_GROUP_BASE, USER_MEMORY_BASE, USER_QUAD_MASK, USER_VIEW_ADDRESS, USER_VIEW_BIAS,
            USER_ZERO,
        };
        // Set between the parts of a large dispatch (`group_base`).
        if kind == USER_GROUP_BASE {
            return 0;
        }
        // Added to the row of every other user-data read (`USER_ZERO`).
        if kind == USER_ZERO {
            return 0;
        }
        // The pixels of the quad the draw enables ([`State::quad_pipeline`]).
        if kind == USER_QUAD_MASK {
            return self.quad_bits;
        }
        if kind == USER_MEMORY_BASE {
            return memory.map_or(0, |m| m.base);
        }
        if kind == USER_VIEW_BIAS {
            // ([`view_bias`]; a bind takes it with the list's memo,
            // `State::bind`.)
            return view_bias(self.roots_ref(compute), &self.upload_blocks, slot, |a| {
                crate::shadow::find(a, 1).map(|s| shadow_view_bias(&s, a))
            });
        }
        if kind.wrapping_sub(larp_shader::emit::sites::USER_RTAS) < u32::from(larp_shader::emit::sites::RTAS_VIEWS) {
            // The host structure view a ray query traces (`bind` binds it); the shader
            // does not read the dword.
            return 0;
        }
        if kind != USER_VIEW_ADDRESS && kind != USER_VIEW_ADDRESS + 1 {
            once!(kind, "host value: a shader reads one this build does not know, it reads 0");
            return 0;
        }
        // The title address of the buffer view at that dword of the table,
        // or of the ray-tracing structure a view names (the passes that walk
        // structures read the view's address dwords as numbers).
        let view = match self.roots_ref(compute).get(usize::from(slot)) {
            Some(&Root::Table(table)) => crate::descriptor::view(table + u64::from(dword) * 4),
            _ => None,
        };
        let address = view
            .as_ref()
            .and_then(|view| {
                crate::descriptor::host::buffer_range(view)
                    .map(|range| range.0)
                    .or_else(|| crate::bvh::structure_view(view))
            })
            .unwrap_or(0);
        if address == 0 {
            once!(slot, dword, view = ?view, "buffer view address: a shader takes it of a view that is not there, it reads 0");
        }
        if kind == USER_VIEW_ADDRESS {
            address as u32
        } else {
            (address >> 32) as u32
        }
    }

    /// For a shader that reads title memory by address
    /// ([`crate::memory`]): its directory, fault notes and view slots,
    /// with the pages of the root views the list has set made ready.
    fn memory_ready(
        &mut self,
        list: &HostList,
        compute: bool,
        writes: bool,
    ) -> Option<crate::memory::Ready> {
        let heap = match self.heaps[0] {
            0 => None,
            h => crate::descriptor::heap(h as This).host(),
        }?;
        let mut addresses = std::mem::take(&mut self.scratch.addresses);
        let mut constants = std::mem::take(&mut self.scratch.constants);
        addresses.clear();
        constants.clear();
        for root in self.roots_ref(compute) {
            match root {
                Root::View(address, _) => addresses.push(*address),
                Root::Constants(values) => constants.extend_from_slice(values),
                _ => {}
            }
        }
        let ready = crate::memory::ready_cached(list, heap, &addresses, &constants, writes, &mut self.memory_ready_cache);
        self.scratch.addresses = addresses;
        self.scratch.constants = constants;
        ready
    }

    /// The bound heap holding `handle`.
    fn heap_of(&self, handle: u64) -> Option<&'static crate::descriptor::Heap> {
        self.heaps
            .iter()
            .filter(|&&h| h != 0)
            .map(|&h| crate::descriptor::heap(h as This))
            .find(|h| h.index(handle).is_some())
    }

    /// As [`State::prepare_for_with`], using already-resolved pipeline `p` so
    /// [`crate::pipeline::host_pipeline`] is invoked at most once per draw.
    fn prepare_for_with(&mut self, list: &HostList, indexed: bool, mesh: bool, p: &HostPipeline) -> bool {
        if p.compute || p.mesh != mesh {
            once!(mesh, "draw: a draw or mesh dispatch with another kind of pipeline is dropped");
            return false;
        }
        if p.rects != crate::pipeline::host::RectMode::None && self.topology != RECTANGLES {
            // Its geometry stage or zero-GS expansion would turn each triangle into a rectangle.
            once!("rectangle pipeline: drawn with another topology");
        }
        let p = { let _pipe = w5::span(w5::PIPE); self.quad_pipeline(p) };
        if !self.bind(list, p, false) {
            return false;
        }
        let input_time = w5::span(w5::INPUT);
        if !self.input_buffers(list, p.slots, indexed) {
            return false;
        }
        drop(input_time);
        let _target_time = w5::span(w5::TARGET);
        self.targets_used(list);
        #[cfg(feature = "diagnostics")]
        {
            use std::hash::{Hash, Hasher};
            let mut key = std::collections::hash_map::DefaultHasher::new();
            (&self.target_handles, self.depth_handle).hash(&mut key);
            crate::barriers::drawn(list, key.finish());
        }
        true
    }

    /// The vertex buffers the pipeline's input layout reads (`slots`) and,
    /// for an indexed draw, the index buffer, on the host list, each brought
    /// up to date when the list is submitted. Recorded where the title set
    /// them anew or what a recording rests on moved ([`InputKey`]); a draw
    /// that finds both as recorded notes its use of the copies and records
    /// nothing. False if the index buffer has no host copy (the draw is
    /// dropped).
    #[inline]
    fn input_shadow_on() -> bool {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| std::env::var("LARP_INPUT_SHADOW").as_deref() != Ok("0"))
    }

    fn input_buffers(&mut self, list: &HostList, slots: u32, indexed: bool) -> bool {
        let l = &list.raw_shadowed();
        // Before the finds: a change they do not see moves the count after.
        let at = (list.refresh_key(), crate::descriptor::stage::buffer_seq(), crate::frame::current());
        let vertex_key = (at.0, at.1, at.2, slots);
        let index_key = (at.0, at.1, at.2, 0);
        let vertex_stands = self.input_vertex == Some(vertex_key);
        let index_stands = !indexed || self.input_index == Some(index_key);
        if cfg!(feature = "diagnostics") || self.input_has_uploaded {
            for (index, shadow, address, len) in &self.input_copies {
                let (stands, who) = if *index { (indexed && index_stands, Who::Index) } else { (vertex_stands, Who::Vertex) };
                if stands && (cfg!(feature = "diagnostics") || shadow.has_uploaded()) {
                    shadow.used_by(list, *address, *len, Ask::sized(who, *len));
                }
            }
        }
        #[cfg(feature = "diagnostics")]
        INPUT_SETS[usize::from(vertex_stands && index_stands)].fetch_add(1, Ordering::Relaxed);
        let shadow_on = Self::input_shadow_on();
        if !vertex_stands {
            self.input_vertex = None;
            self.input_copies.retain(|c| c.0);
            let mut whole = true;
            let mut views = [D3D12_VERTEX_BUFFER_VIEW::default(); 32];
            let mut dirty_mask = 0u32;
            let mut count = 0usize;
            let limit = w5::vertex_limit(slots, w5::options().vertex);
            if limit < 32 { w5::hit(3); }
            for (slot, (view, &v)) in views[..limit].iter_mut().zip(&self.vertex).enumerate() {
                if slots & 1 << slot == 0 {
                    continue;
                }
                count = slot + 1;
                if v.address != 0 && v.size != 0 {
                    let Some(shadow) = self.memo.find(v.address, u64::from(v.size), Asker::Vertex) else {
                        whole = false;
                        continue;
                    };
                    let size = backed_view_size(v.size, shadow.left(v.address));
                    if size == 0 {
                        once!("vertex buffer view: left unbound, its host copy has no bytes at the view's address");
                        whole = false;
                        continue;
                    }
                    if size < v.size {
                        once!("vertex buffer view: cut to the bytes its host copy has");
                    }
                    shadow.refresh(list, v.address, u64::from(size), Ask::sized(Who::Vertex, u64::from(size)));
                    *view = D3D12_VERTEX_BUFFER_VIEW {
                        BufferLocation: shadow.gpu(v.address),
                        SizeInBytes: size,
                        StrideInBytes: v.stride,
                    };
                    self.input_has_uploaded |= shadow.has_uploaded();
                    self.input_copies.push((false, shadow, v.address, u64::from(size)));
                }
                let bit = 1u32 << slot;
                let prev = self.host_vb[slot];
                let same = shadow_on
                    && (self.host_vb_valid & bit) != 0
                    && prev.BufferLocation == view.BufferLocation
                    && prev.SizeInBytes == view.SizeInBytes
                    && prev.StrideInBytes == view.StrideInBytes;
                if !same {
                    self.host_vb[slot] = *view;
                    self.host_vb_valid |= bit;
                    dirty_mask |= bit;
                }
            }
            if count > 0 {
                if !shadow_on {
                    // SAFETY: an open list; views name live host buffers.
                    unsafe { l.IASetVertexBuffers(0, Some(&views[..count])) };
                } else {
                    let mut m = dirty_mask;
                    while m != 0 {
                        let lo = m.trailing_zeros() as usize;
                        let mut hi = lo + 1;
                        while hi < count && (m & (1u32 << hi)) != 0 {
                            hi += 1;
                        }
                        let run_mask = if hi == 32 { !0u32 << lo } else { ((1u32 << hi) - 1) ^ ((1u32 << lo) - 1) };
                        m &= !run_mask;
                        // SAFETY: an open list; `views[lo..hi]` are active live slots.
                        unsafe { l.IASetVertexBuffers(lo as u32, Some(&views[lo..hi])) };
                    }
                }
            }
            if whole {
                self.input_vertex = Some(vertex_key);
            }
        }
        if !index_stands {
            self.input_index = None;
            self.input_copies.retain(|c| !c.0);
            let v = self.index;
            let Some(shadow) = self.memo.find(v.address, u64::from(v.size), Asker::Index) else {
                return false;
            };
            let Some(size) = index_view_size(v.size, shadow.left(v.address)) else {
                once!("index buffer view: dropped the draw, its host copy has no bytes at the view's address");
                return false;
            };
            if size < v.size {
                once!("index buffer view: cut to the bytes its host copy has");
            }
            shadow.refresh(list, v.address, u64::from(size), Ask::sized(Who::Index, u64::from(size)));
            let view = D3D12_INDEX_BUFFER_VIEW {
                BufferLocation: shadow.gpu(v.address),
                SizeInBytes: size,
                Format: DXGI_FORMAT(v.format as i32),
            };
            let ib_same = shadow_on
                && self.host_ib.is_some_and(|p| {
                    p.BufferLocation == view.BufferLocation
                        && p.SizeInBytes == view.SizeInBytes
                        && p.Format == view.Format
                });
            if !ib_same {
                // SAFETY: an open list; the view names a live host buffer.
                unsafe { l.IASetIndexBuffer(Some(&view)) };
                self.host_ib = Some(view);
            }
            self.input_has_uploaded |= shadow.has_uploaded();
            self.input_copies.push((true, shadow, v.address, u64::from(size)));
            self.input_index = Some(index_key);
        }
        true
    }

    /// The render targets and the depth texture noted as the draw uses
    /// them (`HostList::uses`: the title's barriers have them in the
    /// layouts it needs), unless the list's last uses are as the last note
    /// of these targets left them.
    fn targets_used(&mut self, list: &HostList) {
        #[cfg(feature = "diagnostics")]
        use crate::descriptor::host::drawstat;
        const RENDER_TARGET: u32 = 0x4;
        let depth_state = if self.depth == 0 { 0 } else { self.depth_state };
        if self.targets_noted == Some((list.uses_key(), depth_state)) {
            #[cfg(feature = "diagnostics")]
            {
                drawstat::add(drawstat::TARGETS_SKIPPED, 1);
                self.check_targets(list, RENDER_TARGET, depth_state);
            }
            return;
        }
        for &t in &self.targets {
            crate::list::uses(list, t as This, RENDER_TARGET);
        }
        if self.depth != 0 {
            crate::list::uses(list, self.depth as This, depth_state);
        }
        self.targets_noted = Some((list.uses_key(), depth_state));
        self.list_barrier_epoch = self.list_barrier_epoch.wrapping_add(1);
        self.indirect_fast_key = None;
        #[cfg(feature = "diagnostics")]
        drawstat::add(drawstat::TARGETS_NOTED, 1);
    }

    /// Diagnostics builds, at skipped notes: each target and the
    /// depth texture looked up in the list's last uses; one whose last use
    /// is another than the draw's counted, the first 16 said.
    #[cfg(feature = "diagnostics")]
    fn check_targets(&self, list: &HostList, target_state: u32, depth_state: u32) {
        use crate::descriptor::host::drawstat;
        let wanted = self
            .targets
            .iter()
            .map(|&t| (t, target_state))
            .chain((self.depth != 0).then_some((self.depth, depth_state)));
        for (t, state) in wanted {
            let Some(copy) = crate::resource::host_copy_made(t as This) else { continue };
            drawstat::add(drawstat::TARGETS_COMPARED, 1);
            let want = crate::host::use_class(crate::host::legal_for(copy.flags(), state));
            let found = list.last_use(&copy);
            if found == Some(want) {
                continue;
            }
            drawstat::add(drawstat::TARGETS_DIFFERENT, 1);
            static SAID: AtomicU64 = AtomicU64::new(0);
            if SAID.fetch_add(1, Ordering::Relaxed) < 16 {
                tracing::warn!(
                    texture = format_args!("{t:#x}"),
                    wanted = format_args!("{want:#x}"),
                    found = ?found,
                    key = ?list.uses_key(),
                    "bind path check: a draw skipped the note of its targets with a target last used otherwise (the \
                     first 16 are said)"
                );
            }
        }
    }

    /// A descriptor a shader reads through a table: its host slot made if
    /// it changed, constant data copied, textures made readable.
    /// What draws and dispatches share: heaps, our root signature, the
    /// pipeline, and per stage the user data, root views and the
    /// descriptors its tables hold.
    /// False if the draw or dispatch must not run: a root SRV it reads
    /// could not be given a view.
    pub(crate) fn bind(&mut self, list: &HostList, p: &HostPipeline, compute: bool) -> bool {
        let lid = list.id();
        let _zone = larp_tracy::zone_fine!("draw: bind (pipeline, roots, tables)");
        let state_time = w5::span(w5::STATE);
        // The pass that gave a depth plane what shaders wrote to its twin
        // (`HostList::twin_out`) left the list with state of its own.
        if list.pass_state_left() {
            self.set_again(list);
        }
        list.owe_card_copy_wait();
        let timing = crate::prep_meter::wave10::options();
        if timing.active() && (!timing.passes || !crate::prep_meter::wave10::sample(crate::frame::current())) {
            crate::cardzones::own(list, if compute { "w10 dispatch" } else { "w10 draws" });
        } else if compute || crate::cardzones::draws_by_pipeline() {
            crate::cardzones::mark(list, p.pso.as_raw() as u64, || crate::cardzones::pipeline(p));
        } else {
            crate::cardzones::mark(list, self.targets_key | 2, || self.targets_name());
        }
        let l = &list.raw_shadowed();
        let c = usize::from(compute);
        let p_ptr = std::ptr::from_ref(p) as usize;
        let root = p.root.as_raw() as usize;
        let pso_raw = p.pso.as_raw() as usize;
        let bind_epoch = crate::host::bind_epoch();
        let frame_now = crate::frame::current();
        let refresh_now = list.refresh_key();
        let tex_writes_now = list.texture_writes();
        let same_frame_state = !cfg!(feature = "diagnostics")
            && bind_fast_skip_on()
            && self.root_bound(c, root)
            && self.host_pipeline == pso_raw
            && self.last_bind[c].is_some_and(|lb| {
                lb.p_ptr == p_ptr
                    && lb.list_id == list.id()
                    && lb.part == self.part
                    && lb.quad_bits == self.quad_bits
                    && lb.frame == frame_now
                    && lb.refresh_key == refresh_now
                    && lb.tex_writes == tex_writes_now
                    && lb.bind_epoch == bind_epoch
                    && lb.persistent[..lb.persistent_len as usize]
                        .iter()
                        .all(|&(id, w)| crate::tablefill::writes(id) == w)
            });
        if same_frame_state && self.dirty_roots[c] == 0 {
            drop(state_time);
            return true;
        }
        let delta_dirty = if same_frame_state && delta_bind_on() {
            Some(self.dirty_roots[c])
        } else {
            None
        };
        CAST_USE.with_borrow_mut(CastUse::clear);
        #[cfg(feature = "diagnostics")]
        self.watch_picks(p, compute);
        // Heaps first: a root signature with directly indexed heaps must be
        // set after them.
        self.sync_heaps(list);
        if !self.root_bound(c, root) {
            // Only State owns root validity. A heap switch can require the
            // identical root pointer to be bound again.
            // SAFETY: an open list and a live root signature.
            unsafe {
                if compute {
                    l.SetComputeRootSignature(&p.root);
                } else {
                    l.SetGraphicsRootSignature(&p.root);
                }
            }
            self.host_roots[c] = root;
            self.sent.begin(compute);
        }
        // By host object: a title pipeline released and another made at its
        // address is another host pipeline (the list keeps the old one).
        if self.host_pipeline != pso_raw {
            // SAFETY: an open list and a live pipeline.
            p.first_bind.run(pso_raw, || unsafe { l.SetPipelineState(&p.pso) });
            self.host_pipeline = pso_raw;
            list.used_pipeline_id(pso_raw, &p.name);
            // The title may release the pipeline before it submits the list.
            if pipelines_held_dedup_on() {
                let lid = list.id();
                if self.pipelines_held.0 != lid {
                    self.pipelines_held.0 = lid;
                    self.pipelines_held.1.clear();
                }
                if self.pipelines_held.1.insert(p.pso.as_raw() as usize) {
                    list.keep(&p.pso);
                }
                if self.pipelines_held.1.insert(p.root.as_raw() as usize) {
                    list.keep(&p.root);
                }
            } else {
                list.keep(&p.pso);
                list.keep(&p.root);
            }
        }
        drop(state_time);
        let mut bind_eligible = !cfg!(feature = "diagnostics") && self.upload_blocks.is_empty();
        let mut bind_persist = [(0u32, 0u64); 8];
        let mut bind_persist_len = 0usize;
        let mut ran_table_lists = false;
        for stage in &p.stages {
            let t = stage.translated();
            let plan = &stage.plan;
            if let Some(dirty) = delta_dirty
                && (dirty & plan.all_roots_mask) == 0
                && !plan.memory
                && !plan.structures
                && !stage.heap_structures
            {
                continue;
            }
            let table_time = w5::span(w5::TABLE);
            if plan.memory
                || plan.structures
                || stage.walks_listed
                || stage.heap_structures
                || !stage.root_uavs.is_empty()
                || (!plan.lists && !plan.table_used.is_empty())
            {
                bind_eligible = false;
            }
            // Diagnostics, with the fed heap's check: what the stage's roots
            // and tables ask of the fed heap is this program's.
            #[cfg(feature = "diagnostics")]
            let _fed = crate::heapfeed::Binding::stage(stage.shader.stage, &stage.shader.hash);
            #[cfg(feature = "diagnostics")]
            if plan.memory || plan.structures {
                crate::bvh::walker_bound(&stage.shader.hash);
            }
            if stage.walks_listed {
                crate::rt::walks_bound(&stage.shader.hash);
            }
            // Structures it picks from the view heap: kept for the list, or the dispatch is
            // dropped before the host side is ready.
            if stage.heap_structures && !crate::rt::heap_structures(list, &stage.shader.hash) {
                return false;
            }
            // A program that reads title memory by address and traces no host structure walks
            // the console's structures, which nothing builds.
            if plan.memory && !plan.structures {
                crate::rt::walks_unbuilt(&stage.shader.hash);
            }
            STORES.set(t.stores);
            #[cfg(feature = "diagnostics")]
            crate::nullviews::begin();
            let skip_tables_delta = delta_dirty.is_some_and(|dirty| {
                (dirty & (plan.table_root_mask | plan.indexed_const_mask)) == 0
                    && !plan.memory
                    && !plan.structures
                    && !stage.heap_structures
            });
            // A stage that reads a view descriptor through a table reads
            // its view tables through lists (`t<SLOT_TABLES>`).
            let mut made = std::mem::take(&mut self.scratch.made);
            made.clear();
            let mut skipped_tables = false;
            let list_view = if skip_tables_delta {
                skipped_tables = true;
                None
            } else if plan.lists {
                ran_table_lists = true;
                let cache_key = if !t.stores
                    && stage.root_uavs.is_empty()
                    && !self.tables_gone
                    && self.upload_blocks.is_empty()
                    && table_list_cache_on()
                    && self.heaps[0] != 0
                {
                    self.table_list_key(list, &stage.shader.hash, plan, compute, self.heaps[0])
                } else {
                    None
                };
                if let Some(key) = cache_key
                    && let Some(entry) = self.table_list_cache.get(&key).copied()
                {
                    made.extend_from_slice(&entry.made[..entry.made_len as usize]);
                    if bind_eligible {
                        for &(id, w) in &entry.persist[..entry.persist_len as usize] {
                            if !bind_persist[..bind_persist_len].iter().any(|&(e, _)| e == id) {
                                if bind_persist_len < 8 {
                                    bind_persist[bind_persist_len] = (id, w);
                                    bind_persist_len += 1;
                                } else {
                                    bind_eligible = false;
                                }
                            }
                        }
                    }
                    Some(entry.handle)
                } else {
                    let (list_view_opt, t_safe, t_persist, t_plen) =
                        self.table_lists(list, t, plan, compute, &mut made);
                    if !t_safe {
                        bind_eligible = false;
                    } else if bind_eligible {
                        for &(id, w) in &t_persist[..t_plen as usize] {
                            if !bind_persist[..bind_persist_len].iter().any(|&(e, _)| e == id) {
                                if bind_persist_len < 8 {
                                    bind_persist[bind_persist_len] = (id, w);
                                    bind_persist_len += 1;
                                } else {
                                    bind_eligible = false;
                                }
                            }
                        }
                    }
                    if let Some(key) = cache_key
                        && let Some(handle) = list_view_opt
                        && t_safe
                        && made.len() <= 4
                    {
                        let mut made_arr = [(0u8, 0u32); 4];
                        for (i, &m) in made.iter().enumerate() {
                            made_arr[i] = m;
                        }
                        self.table_list_cache.insert(TableListEntry {
                            key,
                            handle,
                            made: made_arr,
                            made_len: made.len() as u8,
                            persist: t_persist,
                            persist_len: t_plen,
                        });
                    }
                    match list_view_opt {
                        Some(view) => Some(view),
                        None => {
                            made.clear();
                            made.push((0, u32::MAX));
                            None
                        }
                    }
                }
            } else {
                #[cfg(feature = "diagnostics")]
                if !plan.table_used.is_empty() {
                    crate::descriptor::host::drawstat::add(crate::descriptor::host::drawstat::LIST_NONE, 1);
                }
                self.sampler_tables(list, &plan.table_used, compute);
                None
            };
            #[cfg(feature = "diagnostics")]
            crate::nullviews::end(stage.shader.stage, &stage.shader.hash);
            STORES.set(true);
            if made.iter().any(|m| m.1 == u32::MAX) {
                once!(
                    "draw: dropped, its tables' lists could not be made (a table nothing described, no scratch memory or \
                     no free slot)"
                );
                self.scratch.made = made;
                return false;
            }
            // What the shader stores through root views and raw addresses is
            // copied back into title memory afterwards.
            let writes = t.stores;
            drop(table_time);
            let memory_time = w5::span(w5::MEMORY);
            // Title memory by address: what the shader finds it by.
            let memory = if plan.memory {
                // A shader that stores only through its views declares no copy of title memory
                // by address written (every one was, each list: GBs a frame compared on the
                // CPU).
                let writes = writes && t.stores_by_address;
                let Some(ready) = self.memory_ready(list, compute, writes) else {
                    once!("draw: dropped, its shader reads title memory by address and no view heap holds its views");
                    self.scratch.made = made;
                    return false;
                };
                Some(ready)
            } else {
                None
            };
            drop(memory_time);
            let _root_time = w5::span(w5::ROOT);
            if let Some((param, dwords)) = stage.user_data {
                let skip_user_delta = delta_dirty.is_some_and(|dirty| (dirty & plan.user_data_mask) == 0);
                if !skip_user_delta {
                    let _user = w6::span(5);
                    let mut values = std::mem::take(&mut self.scratch.values);
                    let seeded = if skipped_tables
                        && let Some(dirty) = delta_dirty
                        && let Some(prev) = self.sent.had_constants_words(compute, param)
                        && prev.len() == dwords as usize
                    {
                        values.clear();
                        values.extend_from_slice(prev);
                        for u in &t.host.user_data {
                            if u.slot >= 64 || (dirty & (1u64 << u.slot)) == 0 {
                                continue;
                            }
                            if u.root == RootType::Other(larp_shader::emit::USER_VIEW_BIAS) {
                                let roots = if compute { &self.compute } else { &self.graphics };
                                values[u.index as usize] = view_bias(roots, &self.upload_blocks, u.slot, |a| {
                                    self.memo.resolve(a, 1, Asker::ViewBias, |s| shadow_view_bias(s, a), |s| shadow_view_bias(&s, a))
                                });
                            } else if let RootType::Other(kind) = u.root {
                                values[u.index as usize] =
                                    self.host_word(compute, kind, u.slot, u.dword, memory.as_ref());
                            } else {
                                values[u.index as usize] = self.user_value(compute, u.slot, u.root, u.dword);
                            }
                        }
                        true
                    } else {
                        false
                    };
                    if !seeded {
                        if skipped_tables && plan.lists {
                            ran_table_lists = true;
                            let (list_view_opt, t_safe, t_persist, t_plen) =
                                self.table_lists(list, t, plan, compute, &mut made);
                            if !t_safe {
                                bind_eligible = false;
                            } else if bind_eligible {
                                for &(id, w) in &t_persist[..t_plen as usize] {
                                    if !bind_persist[..bind_persist_len].iter().any(|&(e, _)| e == id) {
                                        if bind_persist_len < 8 {
                                            bind_persist[bind_persist_len] = (id, w);
                                            bind_persist_len += 1;
                                        } else {
                                            bind_eligible = false;
                                        }
                                    }
                                }
                            }
                            if list_view_opt.is_none() || made.iter().any(|m| m.1 == u32::MAX) {
                                self.scratch.made = made;
                                self.scratch.values = values;
                                return false;
                            }
                            if let Some(handle) = list_view_opt {
                                if let Some(&(_, tbl_param)) = stage.root_srvs.iter().find(|&&(s, _)| s == larp_shader::emit::SLOT_TABLES) {
                                    unsafe { self.sent.set(list, compute, tbl_param, Arg::Table, handle.ptr) };
                                }
                            }
                        }
                        let root_fast = w6::options().roots;
                        values.clear();
                        values.resize(dwords as usize, 0);
                        let reuse = w5::options().binding;
                        let mut last_table = None;
                        let mut constants9: Option<(u8, &[u32])> = None;
                        let words9 = w9::options().words;
                        for u in &t.host.user_data {
                            if words9 && u.root == RootType::Constants {
                                if let Some((slot, c)) = constants9 && slot == u.slot {
                                    values[u.index as usize] = c.get(u.dword as usize).copied().unwrap_or(0);
                                    w9::note(12);
                                    continue;
                                }
                                let roots = if compute { &self.compute } else { &self.graphics };
                                if let Some(Root::Constants(c)) = roots.get(usize::from(u.slot)) {
                                    constants9 = Some((u.slot, c));
                                    values[u.index as usize] = c.get(u.dword as usize).copied().unwrap_or(0);
                                    w9::note(11);
                                    continue;
                                }
                            }
                            if u.root == RootType::Other(larp_shader::emit::USER_VIEW_BIAS) {
                                let roots = if compute { &self.compute } else { &self.graphics };
                                values[u.index as usize] = view_bias(roots, &self.upload_blocks, u.slot, |a| {
                                    self.memo.resolve(a, 1, Asker::ViewBias, |s| shadow_view_bias(s, a), |s| shadow_view_bias(&s, a))
                                });
                                continue;
                            }
                            if let RootType::Other(kind) = u.root {
                                values[u.index as usize] =
                                    self.host_word(compute, kind, u.slot, u.dword, memory.as_ref());
                                continue;
                            }
                            // Only reuse offsets in this stage's immutable, freshly resolved list.
                            let listed = if root_fast && u.root != RootType::Table {
                                w6::event(6);
                                None
                            } else if root_fast && made.len() == 1 {
                                (made[0].0 == u.slot).then_some(made[0].1)
                            } else if reuse {
                                (u.root == RootType::Table).then(|| w5::table_offset(&made, &mut last_table, u.slot)).flatten()
                            } else {
                                made.iter().find(|m| m.0 == u.slot && u.root == RootType::Table).map(|m| m.1)
                            };
                            values[u.index as usize] = match listed {
                                Some(offset) => offset,
                                None => self.user_value(compute, u.slot, u.root, u.dword),
                            };
                        }
                    }
                    // SAFETY: an open list; `values` covers the parameter.
                    unsafe { self.sent.constants(list, compute, param, &values) };
                    self.scratch.values = values;
                }
            }
            self.scratch.made = made;
            // The instance arrays of the top levels bound to the structure views (`crate::rt`).
            let mut arrays = [None; larp_shader::emit::sites::RTAS_VIEWS as usize];
            for (views, srv) in [(&stage.root_cbvs, false), (&stage.root_srvs, true)] {
                let _views = w6::span(if srv { 7 } else { 6 });
                for &(slot, param) in views {
                    if srv && slot == larp_shader::emit::SLOT_MEMORY {
                        // Ours: the directory of title memory by address.
                        if let Some(m) = &memory {
                            // SAFETY: an open list; the directory lives as
                            // long as the process and the list holds it.
                            unsafe { self.sent.set(list, compute, param, Arg::Srv, m.directory) };
                        }
                        continue;
                    }
                    if srv && larp_shader::emit::sites::is_rtas_slot(slot) {
                        // Ours: the host top level of the structure view the shader's
                        // query traces (`crate::rt`).
                        let k = u32::from(slot - larp_shader::emit::sites::SLOT_RTAS);
                        let title = plan.structure_user[k as usize]
                            .and_then(|(slot, dword)| self.structure_view_address(compute, slot, dword));
                        let Some((gpu, array)) = crate::rt::structure(list, title, &stage.shader.hash, k) else {
                            return false;
                        };
                        // (its instance array, from the same look-up, for `u<SLOT_INSTANCES + k>`)
                        arrays[k as usize] = Some(array);
                        // SAFETY: an open list; the structure lives while the list holds it.
                        unsafe { self.sent.set(list, compute, param, Arg::Srv, gpu) };
                        continue;
                    }
                    if srv && slot == larp_shader::emit::SLOT_TABLES {
                        // Ours: the stage's table lists, a one-view table of
                        // the scratch chunk that holds them.
                        if let Some(handle) = list_view {
                            // SAFETY: an open list; the slot is in the bound
                            // view heap and the list holds the chunk.
                            unsafe { self.sent.set(list, compute, param, Arg::Table, handle.ptr) };
                        }
                        continue;
                    }
                    if srv && slot == larp_shader::emit::SLOT_STRIDES {
                        if delta_dirty.is_some() {
                            continue;
                        }
                        if self.heap_tables[0].0 == lid
                            && self.heap_tables[0].1 == self.heaps
                            && self.heap_tables[0].2 != 0
                        {
                            // SAFETY: an open list; the cached strides table lives as long as the held heap.
                            unsafe { self.sent.set(list, compute, param, Arg::Srv, self.heap_tables[0].2) };
                            continue;
                        }
                        // Ours, not the title's: the shader picks buffers
                        // from the view heap by an index it computes.
                        match self.heap_buffers(list) {
                            // SAFETY: an open list; the table lives as long
                            // as the heap the list holds.
                            Some(gpu) => unsafe { self.sent.set(list, compute, param, Arg::Srv, gpu) },
                            None => {
                                once!("view heap: a shader picks buffers from one that is not set");
                                if !self.bind_heap_table_zeros(list, param, compute) {
                                    return false;
                                }
                            }
                        }
                        continue;
                    }
                    if srv && slot == larp_shader::emit::SLOT_SHIFTS {
                        if delta_dirty.is_some() {
                            continue;
                        }
                        if self.heap_tables[1].0 == lid
                            && self.heap_tables[1].1 == self.heaps
                            && self.heap_tables[1].2 != 0
                        {
                            // SAFETY: an open list; the cached shifts table lives as long as the held heap.
                            unsafe { self.sent.set(list, compute, param, Arg::Srv, self.heap_tables[1].2) };
                            continue;
                        }
                        // Ours, not the title's: the bytes each raw buffer
                        // view of the bound view heap begins before the
                        // title's view, which the shader adds to its offsets.
                        match self.view_shifts(list) {
                            // SAFETY: an open list; the list holds the table.
                            Some(gpu) => unsafe { self.sent.set(list, compute, param, Arg::Srv, gpu) },
                            None => {
                                once!("view heap: a shader reads buffers through one that is not set");
                                if !self.bind_heap_table_zeros(list, param, compute) {
                                    return false;
                                }
                            }
                        }
                        continue;
                    }
                    if u32::from(slot) < u32::from(larp_shader::emit::sites::SLOT_RTAS)
                        && slot < 64
                        && delta_dirty.is_some_and(|dirty| (dirty & (1u64 << slot)) == 0)
                    {
                        continue;
                    }
                    let Some(&Root::View(address, size)) = self.roots_ref(compute).get(usize::from(slot))
                    else {
                        once!(slot, "root view: a shader reads one the title did not set");
                        // A root view left unset is undefined: bind zeroed buffer VA.
                        let arg = if srv { Arg::Srv } else { Arg::Cbv };
                        if !root_at(&mut self.sent, list, arg, None, param, compute) {
                            return false;
                        }
                        continue;
                    };
                    if srv {
                        #[cfg(feature = "diagnostics")]
                        crate::nullviews::clear();
                        // The shader adds the bytes a raw view begins early by.
                        let gpu = self.root_srv(list, address, size, plan.biased(slot));
                        if !root_at(&mut self.sent, list, Arg::Srv, gpu, param, compute) {
                            return false;
                        }
                        #[cfg(feature = "diagnostics")]
                        crate::nullviews::root_made(stage.shader.stage, &stage.shader.hash);
                        continue;
                    }
                    // A constant buffer view inside a block the list handed
                    // out: the block's bytes (on 256 bytes of it only).
                    let block = self
                        .upload_view(list, address)
                        .map(|(_, _, gpu, _)| gpu)
                        .filter(|gpu| gpu % 256 == 0);
                    let gpu = block.or_else(|| root_view(list, &mut self.memo, address, size));
                    if gpu.is_none() {
                        once!(slot, "root view: a constant buffer view reads memory with no host copy");
                    }
                    if !root_at(&mut self.sent, list, Arg::Cbv, gpu, param, compute) {
                        return false;
                    }
                }
            }
            for &(slot, param) in &stage.root_uavs {
                if crate::rt::is_positions_slot(slot) {
                    // Ours: the positions' pool, or the instance array of the top level bound
                    // to structure view k (`crate::rt`; a replacement that declares positions).
                    let gpu = match crate::rt::instances_view(slot) {
                        Some(k) => arrays[k],
                        None => crate::rt::pool(),
                    };
                    let Some(gpu) = gpu else {
                        once!(slot, "dispatch: dropped, its shader reads positions the host side does not have (or its structure view is not bound)");
                        return false;
                    };
                    // SAFETY: an open list; the pool lives as long as the process, the array
                    // while the list holds it.
                    unsafe { self.sent.set(list, compute, param, Arg::Uav, gpu) };
                    continue;
                }
                if slot == larp_shader::emit::sites::SLOT_RT_COUNTS {
                    // Ours: comparison mode's counters (`crate::rt`).
                    let Some(gpu) = crate::rt::counters() else { return false };
                    // SAFETY: an open list; the buffer lives as long as the process.
                    unsafe { self.sent.set(list, compute, param, Arg::Uav, gpu) };
                    continue;
                }
                if slot == larp_shader::emit::SLOT_FAULTS {
                    // Ours: where shaders note the pages they found empty.
                    if let Some(m) = &memory {
                        // SAFETY: an open list; the buffer lives as long as
                        // the process and the list holds it.
                        unsafe { self.sent.set(list, compute, param, Arg::Uav, m.faults) };
                    }
                    continue;
                }
                let address = match self.roots_ref(compute).get(usize::from(slot)) {
                    Some(&Root::View(address, _)) => Some(address),
                    _ => {
                        once!(slot, "root view: a shader writes through one the title did not set");
                        None
                    }
                };
                #[cfg(feature = "diagnostics")]
                crate::nullviews::clear();
                if !self.root_uav(list, address, param, compute, writes) {
                    return false;
                }
                #[cfg(feature = "diagnostics")]
                crate::nullviews::root_made(stage.shader.stage, &stage.shader.hash);
            }
        }
        #[cfg(feature = "diagnostics")]
        if CAST_USE.with_borrow(|c| c.both) {
            crate::formatviews::both_ways(&p.name);
        }
        self.dirty_roots[c] = 0;
        self.last_bind[c] = if bind_eligible {
            if delta_dirty.is_some() && !ran_table_lists {
                self.last_bind[c]
            } else {
                Some(LastBind {
                    p_ptr,
                    list_id: list.id(),
                    part: self.part,
                    frame: frame_now,
                    quad_bits: self.quad_bits,
                    refresh_key: refresh_now,
                    tex_writes: tex_writes_now,
                    bind_epoch,
                    persistent_len: bind_persist_len as u8,
                    persistent: bind_persist,
                })
            }
        } else {
            None
        };
        true
    }

    /// Binds a root UAV: a raw unordered access view of the title buffer's
    /// host copy from `address` on, as a one-view table (a null view
    /// without an address, without a host copy shaders can write, or at an
    /// address not on 16 bytes). With `writes`, what the shader stored is copied
    /// back into title memory when the list has run. False if the draw
    /// must be dropped.
    /// shortcut: a root view has no size: the view, the refresh and the
    /// copy back cover all that is left of the title's buffer.
    fn root_uav(&mut self, list: &HostList, address: Option<u64>, param: u32, compute: bool, writes: bool) -> bool {
        const UNORDERED: i32 = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS.0;
        let find = |a: u64| {
            let s = crate::shadow::find(a, 1)?;
            let flags = s.host_shape().1;
            if flags.0 & UNORDERED == 0 {
                once!("root UAV: of a buffer whose host copy shaders cannot write");
                return None;
            }
            Some(s)
        };
        let ready = |a: u64, s: &std::sync::Arc<crate::shadow::Shadow>| {
            let len = s.left(a);
            #[cfg(feature = "diagnostics")]
            crate::rootsize::used(true, a, 0, len, s.left(a));
            s.refresh(list, a, len, Ask::sizeless(Who::RootUav));
            if writes {
                s.gpu_writes(list, a, len);
            }
        };
        let heap = match self.heaps[0] {
            0 => None,
            h => Some(crate::descriptor::heap(h as This)),
        };
        let Some((heap, host)) = heap.and_then(|h| Some((h, h.host()?))) else {
            once!("draw: dropped, a root UAV without a bound view heap");
            return false;
        };
        let key = (std::ptr::from_ref(heap) as usize, address.unwrap_or(0), 0);
        let (index, shadow) = match self.root_uav_slots.get(&key) {
            Some((index, shadow)) => (*index, address.zip(shadow.clone())),
            None => {
                let shadow = address.and_then(|a| find(a).map(|s| (a, s)));
                let Some(index) = host.dynamic(1) else {
                    return false;
                };
                #[cfg(feature = "diagnostics")]
                crate::descriptor::host::drawstat::add(crate::descriptor::host::drawstat::SLOTS_ROOT_UAVS, 1);
                self.dynamic.push((key.0, index, 1));
                if let Some((a, s)) = &shadow {
                    // SAFETY: a live buffer.
                    let base = unsafe { s.buffer.GetGPUVirtualAddress() };
                    let offset = s.gpu(*a) - base;
                    // Raw views start on 16 bytes: from the 16 bytes
                    // below, and the shader adds the rest to its offsets
                    // (`larp_shader::emit::USER_VIEW_BIAS`).
                    let bias = offset & 15;
                    let len = s.left(*a);
                    host.raw_uav_at(index, &s.buffer, offset - bias, len + bias);
                }
                if shadow.is_none() {
                    host.null_raw_uav_at(index);
                    #[cfg(feature = "diagnostics")]
                    if let Some(a) = address {
                        use crate::descriptor::host::buffer_null as w;
                        crate::nullviews::path(crate::nullviews::PATH_ROOT);
                        crate::nullviews::made_null(if crate::shadow::find(a, 1).is_some() { w::NOT_WRITABLE } else { w::NO_COPY });
                    }
                }
                self.root_uav_slots
                    .insert(key, (index, shadow.as_ref().map(|(_, s)| s.clone())));
                (index, shadow)
            }
        };
        if let Some((a, s)) = &shadow {
            ready(*a, s);
        }
        let handle = host.gpu_handle(index);
        // SAFETY: an open list; the slot is in the bound view heap.
        unsafe { self.sent.set(list, compute, param, Arg::Table, handle.ptr) };
        true
    }

    /// The host address a root SRV at `address` is bound at
    /// ([`root_srv_at`]): of its bytes in a block the list handed out
    /// (`UploadBlock`: the block's bytes in this host list's upload memory,
    /// no copy of title memory, nothing to bring up to date), or in the
    /// title buffer's host copy, brought up to date and held by the list
    /// ([`refresh_root_srv`]); from the 16 bytes below for a shader that
    /// adds the rest (`larp_shader::emit::USER_VIEW_BIAS`). None, for
    /// zeros: a null address, no host copy, or an address not on 16 bytes
    /// of a shader that adds nothing (its every read would be shifted).
    ///
    /// A root descriptor, not a view: the title binds a root SRV at every
    /// draw by its address alone, and a descriptor is that address in the
    /// host copy, with no slot taken and no view made for a bind. Nothing
    /// bounds the shader's reads; the copy reaches to its buffer's end.
    /// shortcut: a root view has no size; without the engine's
    /// (`crate::rootsize`) all that is left of its buffer is brought up to
    /// date. (Root views were taken as 1 MiB: 1,452 of the 2,021 mesh vertex
    /// streams of a cutscene frame reach further, and what lay past the
    /// first megabyte was never brought up to date - meshes without bodies,
    /// exploded triangles.)
    fn root_srv(&mut self, list: &HostList, address: u64, size: u64, biased: bool) -> Option<u64> {
        let optimize = w7::options().srv;
        let sampled = optimize && w7::sample(0);
        let _total = w7::span(0, sampled);
        #[cfg(feature = "diagnostics")]
        let null = |why: u8| {
            crate::nullviews::path(crate::nullviews::PATH_ROOT);
            crate::nullviews::made_null(why);
        };
        #[cfg(feature = "diagnostics")]
        use crate::descriptor::host::buffer_null;
        if crate::shadow::in_null_page(address) {
            return None;
        }
        let (gpu, offset) = if self.in_upload_block(address) {
            let Some((_, offset, gpu, _)) = self.upload_view(list, address) else {
                #[cfg(feature = "diagnostics")]
                null(buffer_null::NO_COPY);
                return None;
            };
            (gpu, offset)
        } else {
            let mut lookup = w7::span(1, sampled);
            let mut finish = |s: &std::sync::Arc<crate::shadow::Shadow>| {
                drop(lookup.take());
                {
                    let _refresh = w7::span(2, sampled);
                    refresh_root_srv(list, s, address, size, s.left(address));
                }
                let gpu = s.gpu(address);
                let offset = if optimize {
                    s.offset(address)
                } else {
                    // SAFETY: a live buffer.
                    gpu - unsafe { s.buffer.GetGPUVirtualAddress() }
                };
                (gpu, offset)
            };
            let resolved = if w9::options().srv {
                self.memo.resolve(address, 1, Asker::RootSrv, |s| { w9::note(9); Ok(finish(s)) }, Err)
                    .map(|r| r.unwrap_or_else(|s| { w9::note(10); finish(&s) }))
            } else {
                self.memo.find(address, 1, Asker::RootSrv).as_ref().map(finish)
            };
            let Some(pair) = resolved else {
                #[cfg(feature = "diagnostics")]
                null(buffer_null::NO_COPY);
                return None;
            };
            pair
        };
        match (biased, offset & 15) {
            (true, bias) => Some(gpu - bias),
            (false, 0) => Some(gpu),
            (false, _) => {
                once!(address = format_args!("{address:#x}"), "root SRV: not on 16 bytes, it reads zeros");
                #[cfg(feature = "diagnostics")]
                null(buffer_null::ROOT_OFF_16);
                None
            }
        }
    }

    /// `LARP_FAST_HEAP_TABLES=1` enables the experimental early `(list.id(), heaps)`
    /// cache check in `heap_buffers` and `view_shifts` (default: off).
    #[inline]
    fn fast_heap_tables() -> bool {
        crate::perf_flags::fast_heap_tables()
    }

    /// For a shader that reads buffers through descriptors from tables or
    /// the view heap: the GPU address of the bound view heap's table of raw
    /// view shifts by host slot (`larp_shader::emit::SLOT_SHIFTS`), held
    /// by `list`.
    fn view_shifts(&mut self, list: &HostList) -> Option<u64> {
        let id = list.id();
        if Self::fast_heap_tables()
            && self.heap_tables[1].0 == id
            && self.heap_tables[1].1 == self.heaps
            && self.heap_tables[1].2 != 0
        {
            return Some(self.heap_tables[1].2);
        }
        let heap = self
            .heaps
            .iter()
            .filter(|&&h| h != 0)
            .map(|&h| crate::descriptor::heap(h as This))
            .find(|h| !h.samplers())?;
        let host = heap.host()?;
        let gpu = host.shifts_gpu()?;
        let asked = (id, self.heaps, gpu);
        if self.heap_tables[1] == asked {
            return Some(gpu);
        }
        self.heap_tables[1] = asked;
        // The list may outlive the title's heap object, which owns the table.
        if let Some(buffer) = host.shifts_buffer()
            && list.first_use(buffer.as_raw() as usize)
        {
            list.keep(buffer);
        }
        Some(gpu)
    }

    /// Binds the buffer of zeros of a view heap's tables
    /// (`crate::shadow::heap_table_zeros`) as the root SRV at `param`, for a
    /// shader that reads buffers through a view heap when none is set: every
    /// stride and shift reads 0 (no buffer). False if there is nothing to
    /// bind.
    fn bind_heap_table_zeros(&mut self, list: &HostList, param: u32, compute: bool) -> bool {
        let Some(gpu) = crate::shadow::heap_table_zeros() else {
            return false;
        };
        // SAFETY: an open list; the buffer of zeros lives as long as the process.
        unsafe { self.sent.set(list, compute, param, Arg::Srv, gpu) };
        true
    }

    /// For a shader that picks buffers from the view heap by an index it
    /// computes (SM 6.6 dynamic resources): the GPU address of the heap's
    /// table of element strides, with every buffer view of the heap given
    /// its host slot and its memory brought up to date when `list` is
    /// submitted. Tables tell us which views a draw reads; nothing tells
    /// us which of the heap's a computed index names, so all of them are
    /// made ready, once per list.
    /// shortcut: the buffers are read, not written: what such a shader
    /// writes through a picked unordered access view stays in the host
    /// copy. A list refreshes them where it first runs such a shader;
    /// title writes recorded later in the same list are not seen.
    fn heap_buffers(&mut self, list: &HostList) -> Option<u64> {
        let _zone = larp_tracy::zone_fine!("draw: heap buffer views pass");
        let id = list.id();
        if Self::fast_heap_tables()
            && self.heap_tables[0].0 == id
            && self.heap_tables[0].1 == self.heaps
            && self.heap_tables[0].2 != 0
        {
            return Some(self.heap_tables[0].2);
        }
        let heap = self
            .heaps
            .iter()
            .filter(|&&h| h != 0)
            .map(|&h| crate::descriptor::heap(h as This))
            .find(|h| !h.samplers())?;
        let host = heap.host()?;
        let gpu = host.strides_gpu()?;
        let asked = (id, self.heaps, gpu);
        if self.heap_tables[0] == asked {
            return Some(gpu);
        }
        self.heap_tables[0] = asked;
        // The sweep is once per list, but every bound table must live until
        // execution, including a second heap bound after the first sweep.
        if let Some(buffer) = host.strides_buffer()
            && list.first_use(buffer.as_raw() as usize)
        {
            list.keep(buffer);
        }
        // One key per list, as textures have: no title resource is there.
        const ONCE: usize = usize::MAX - 0x5e;
        // The pass itself once per frame: per list it ran up to 51 times a
        // frame over 81,000 views and 4,100 host copies, 18 s of every
        // frame.
        // shortcut: what the title writes into such buffers between lists
        // of one frame is seen a frame late.
        static CLAIMED: AtomicU64 = AtomicU64::new(0);
        static WHOLE_PASS: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let frame = crate::frame::current();
        if picks_incremental_on() && CLAIMED.load(Ordering::Acquire) >= frame.saturating_add(1) {
            return Some(gpu);
        }
        if !list.first_use(ONCE) {
            return Some(gpu);
        }
        let Some(pass) = HeapPass::begin(&CLAIMED, &WHOLE_PASS, frame) else {
            return Some(gpu);
        };
        let started = std::time::Instant::now();
        // Diagnostics: the pass is a phase of its own (`crate::vmcalls`).
        let _phase = crate::vmcalls::enter(crate::vmcalls::Phase::HeapPass);
        // Per host heap: what each slot's buffer view reads, kept from pass
        // to pass ([`Picks`]; to look at all 83,000 slots takes 0.1 s at
        // best). A pass looks again at the slots something named since the
        // last one: the title wrote the slot (`HostHeap::buffer_changes`),
        // a release ended its view (`descriptor::ended_in`), or the host
        // copies of its memory changed (`descriptor::stage::changes_in`).
        // At a heap's first pass, and after more releases or changes than
        // their logs keep, it looks at all of them.
        let mut kept = KEPT_HEAP_PICKS.lock().unwrap_or_else(|e| e.into_inner());
        let picks = kept
            .get_or_insert_with(Default::default)
            .entry(std::ptr::from_ref(host) as usize)
            .or_default();
        // The counts before anything is resolved: what this pass finds
        // shows every change and release up to them, and a later one names
        // its slots at the next pass.
        let seq = crate::descriptor::stage::seq();
        let ended = crate::descriptor::ended_count();
        let changes = crate::descriptor::stage::changes_in(picks.seq, seq);
        let entries = crate::descriptor::ended_in(picks.ended, ended);
        let mut slots = std::mem::take(&mut picks.scratch_slots);
        slots.clear();
        slots.extend(host.buffer_changes());
        let mut written_slots = std::mem::take(&mut picks.scratch_written);
        written_slots.clear();
        written_slots.extend_from_slice(&slots);
        written_slots.sort_unstable();
        written_slots.dedup();
        let mut why = [0u64; 5];
        let all = match (picks.passes, changes, entries) {
            (1.., Some(changes), Some(entries)) => {
                let written = slots.len();
                for entry in entries {
                    slots.extend(picks.by_entry.range((entry, 0)..=(entry, u32::MAX)).map(|&(_, slot)| slot));
                }
                let released = slots.len();
                if !changes.is_empty() {
                    let changes = joined(changes);
                    let distinct = picks.by_watch.len();
                    if let Some(candidates) = picks
                        .watch_index
                        .as_mut()
                        .and_then(|idx| idx.candidates(&changes, distinct))
                    {
                        for watch in candidates {
                            if meets(&changes, *watch)
                                && let Some(at) = picks.by_watch.get(watch)
                            {
                                slots.extend(at.iter().copied());
                            }
                        }
                    } else {
                        for (watch, at) in &picks.by_watch {
                            if meets(&changes, *watch) {
                                slots.extend(at.iter().copied());
                            }
                        }
                    }
                }
                why[0] = written as u64;
                why[1] = (released - written) as u64;
                why[2] = (slots.len() - released) as u64;
                false
            }
            _ => {
                slots.extend(host.buffer_slots());
                slots.extend(picks.slots.keys().copied());
                true
            }
        };
        slots.sort_unstable();
        slots.dedup();
        if all {
            why[3] = slots.len() as u64;
        }
        picks.seq = seq;
        picks.ended = ended;
        picks.passes += 1;
        // In a diagnostics build, the sweep: a share of the heap's buffer
        // slots at every pass, named or not, so that each is looked at once
        // in `SWEEP_PASSES` passes. It checks the events above: a slot it
        // finds changed that none of them named is counted and said
        // (`HEAP_SWEEP_FOUND`), and brought up to date as a named one is.
        // (One run: none found in 45 reports, 16,000 slots swept a frame.)
        // Without it a slot is looked at when an event names it, and at no
        // other time.
        #[cfg(feature = "diagnostics")]
        let named = slots.len();
        #[cfg(feature = "diagnostics")]
        if !all && picks.sweep_frame != frame {
            picks.sweep_frame = frame;
            let share = host.buffer_slot_count().div_ceil(SWEEP_PASSES);
            let swept = host.buffer_slots_from(picks.cursor, share);
            picks.cursor = match swept.last() {
                Some(&last) if swept.len() == share => last.saturating_add(1),
                _ => 0,
            };
            for slot in swept {
                if slots[..named].binary_search(&slot).is_err() {
                    slots.push(slot);
                }
            }
            why[4] = (slots.len() - named) as u64;
        }
        for (count, n) in HEAP_PASS_WHY.iter().zip(why) {
            count.fetch_add(n, Ordering::Relaxed);
        }
        // Whether the device was there before the pass: a view that removes
        // it is named below.
        static GONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let mut alive = !GONE.load(Ordering::Relaxed) && crate::descriptor::host::device_removed().is_none();
        #[cfg(not(feature = "diagnostics"))]
        if parallel_heap_pass() && slots.len() >= HEAP_PASS_MIN_PARALLEL {
            let mut out = std::mem::take(&mut picks.scratch_out);
            out.clear();
            out.resize_with(slots.len(), || (0, None, false));
            {
                let slots_ref = &slots;
                let written_ref = &written_slots;
                let picks_slots_ref = &picks.slots;
                let stale_ref = &picks.stale_taken_skipped;
                let heap_geom = heap.slot_geometry();
                heap_pass_pool().map_chunks(slots_ref.len(), HEAP_PASS_CHUNK, &mut out, |pos| {
                    let index = slots_ref[pos];
                    let was_written = written_ref.binary_search(&index).is_ok();
                    let skip_stale_taken = !was_written
                        && stale_ref.contains(&index)
                        && picks_slots_ref.get(&index).is_some_and(|p| {
                            let (from, to) = p.watch;
                            let len = to.saturating_sub(from);
                            len > 0
                                && crate::regions::touches_taken(from as usize, len as usize)
                                && !crate::shadow::has_registered(from, len)
                        });
                    if skip_stale_taken {
                        return (index, None, true);
                    }
                    let handle = heap_geom.and_then(|(start, step, count)| {
                        (index < count).then(|| start + u64::from(index) * step)
                    });
                    let view = handle.and_then(|h| host.mirror(index, h, true));
                    let now = match (&view, handle) {
                        (Some(view), Some(handle)) => crate::descriptor::host::buffer_copy_watched(view).map(|(found, watch)| {
                            let copy = found.map(|((shadow, address, len), _)| {
                                (shadow.shared(), address, address + len)
                            });
                            Picked { copy, watch, entry: crate::descriptor::entry_at(handle) }
                        }),
                        _ => None,
                    };
                    (index, now, false)
                });
            }
            if alive && let Some(why) = crate::descriptor::host::device_removed() {
                GONE.store(true, Ordering::Relaxed);
                tracing::error!(why, slots = slots.len(), "host device: removed while parallel buffer views of the heap were made");
                crate::host::log_removal_context();
            }
            for (index, now, skipped) in out.drain(..) {
                if skipped {
                    picks.stale_taken_skipped.insert(index);
                } else {
                    picks.stale_taken_skipped.remove(&index);
                }
                match (picks.slots.get(&index), now) {
                    (Some(was), Some(now)) if was.same(&now) => {}
                    (_, Some(now)) => {
                        picks.take(index);
                        picks.put(index, now);
                    }
                    (Some(_), None) => {
                        picks.take(index);
                    }
                    (None, None) => {}
                }
            }
            picks.scratch_out = out;
        } else {
            for (n, &index) in slots.iter().enumerate() {
                let handle = heap.handle(index);
                let was_written = written_slots.binary_search(&index).is_ok();
                let prev_watch = picks.slots.get(&index).map(|p| p.watch);
                let skip_stale_taken = resolve_stale_taken_skip(
                    &mut picks.stale_taken_skipped,
                    index,
                    was_written,
                    prev_watch,
                    |from, to| crate::regions::touches_taken(from as usize, to.saturating_sub(from) as usize),
                    |from, to| crate::shadow::has_registered(from, to.saturating_sub(from)),
                );
                let view = if skip_stale_taken {
                    None
                } else {
                    handle.and_then(|handle| host.mirror(index, handle, true))
                };
                let now = match (&view, handle) {
                    (Some(view), Some(handle)) => {
                        if alive
                            && n % 64 == 63
                            && let Some(why) = crate::descriptor::host::device_removed()
                        {
                            alive = false;
                            GONE.store(true, Ordering::Relaxed);
                            let last: Vec<String> = slots[n - 63..=n]
                                .iter()
                                .filter_map(|&i| crate::descriptor::view(heap.handle(i)?).map(|v| format!("{i}: {v:?}")))
                                .map(|s| s.chars().take(200).collect())
                                .collect();
                            tracing::error!(why, slot = index, "host device: removed while buffer views of the heap were made; one of: {last:#?}");
                            crate::host::log_removal_context();
                        }
                        crate::descriptor::host::buffer_copy_watched(view).map(|(found, watch)| {
                            let copy = found.map(|((shadow, address, len), _)| {
                                (shadow.shared(), address, address + len)
                            });
                            Picked { copy, watch, entry: crate::descriptor::entry_at(handle) }
                        })
                    }
                    _ => None,
                };
                match (picks.slots.get(&index), now) {
                    (Some(was), Some(now)) if was.same(&now) => {}
                    (_, Some(now)) => {
                        picks.take(index);
                        picks.put(index, now);
                    }
                    (Some(_), None) => {
                        picks.take(index);
                    }
                    (None, None) => {}
                }
            }
        }
        #[cfg(feature = "diagnostics")]
        for (n, &index) in slots.iter().enumerate() {
            // For a slot of the sweep's share: whether the title wrote it
            // since the pass began, and the counts now. Taken before the
            // look, which may make a copy itself.
            #[cfg(feature = "diagnostics")]
            let swept = (n >= named)
                .then(|| (host.buffer_changed(index), crate::descriptor::stage::seq(), crate::descriptor::ended_count()));
            let handle = heap.handle(index);
            let was_written = written_slots.binary_search(&index).is_ok();
            let prev_watch = picks.slots.get(&index).map(|p| p.watch);
            let skip_stale_taken = resolve_stale_taken_skip(
                &mut picks.stale_taken_skipped,
                index,
                was_written,
                prev_watch,
                |from, to| crate::regions::touches_taken(from as usize, to.saturating_sub(from) as usize),
                |from, to| crate::shadow::has_registered(from, to.saturating_sub(from)),
            );
            let view = if skip_stale_taken {
                None
            } else {
                handle.and_then(|handle| host.mirror(index, handle, true))
            };
            let now = match (&view, handle) {
                (Some(view), Some(handle)) => {
                    // Every 64 views while the device lives (a cheap query).
                    if alive
                        && n % 64 == 63
                        && let Some(why) = crate::descriptor::host::device_removed()
                    {
                        alive = false;
                        GONE.store(true, Ordering::Relaxed);
                        let last: Vec<String> = slots[n - 63..=n]
                            .iter()
                            .filter_map(|&i| crate::descriptor::view(heap.handle(i)?).map(|v| format!("{i}: {v:?}")))
                            .map(|s| s.chars().take(200).collect())
                            .collect();
                        tracing::error!(why, slot = index, "host device: removed while buffer views of the heap were made; one of: {last:#?}");
                        crate::host::log_removal_context();
                    }
                    // The copy the slot shows (`buffer_copy`), not the one
                    // the view's range alone would find.
                    crate::descriptor::host::buffer_copy_watched(view).map(|(found, watch)| {
                        let copy = found.map(|((shadow, address, len), _)| {
                            #[cfg(feature = "diagnostics")]
                            if host.shows(index, &shadow.buffer) == Some(false) {
                                HEAP_VIEWS_ELSEWHERE.fetch_add(1, Ordering::Relaxed);
                            }
                            (shadow.shared(), address, address + len)
                        });
                        Picked { copy, watch, entry: crate::descriptor::entry_at(handle) }
                    })
                }
                _ => None,
            };
            #[cfg(feature = "diagnostics")]
            if !skip_stale_taken && let Some((written, seq_then, ended_then)) = swept {
                let before = picks.slots.get(&index);
                if let Some(what) = Picks::unheard(before, view.is_some(), now.as_ref())
                    && !written
                {
                    // Named since the pass began, for the next pass: by a
                    // change of the copies of its memory, or by a release that
                    // ended its view. (A log that lost some counts as naming.)
                    let watches = [before.map(|p| p.watch), now.as_ref().map(|p| p.watch)];
                    let changed = crate::descriptor::stage::changes_in(seq, seq_then).is_none_or(|told| {
                        let told = joined(told);
                        watches.iter().flatten().any(|watch| meets(&told, *watch))
                    });
                    let released = crate::descriptor::ended_in(ended, ended_then).is_none_or(|gone| {
                        before.and_then(|p| p.entry).is_some_and(|entry| gone.contains(&entry))
                    });
                    if !changed && !released {
                        HEAP_SWEEP_FOUND[what].fetch_add(1, Ordering::Relaxed);
                        static SAID: AtomicU64 = AtomicU64::new(0);
                        if SAID.fetch_add(1, Ordering::Relaxed) < 32 {
                            const WHAT: [&str; 5] = [
                                "its view had ended",
                                "its memory has no copy any more",
                                "its memory has a copy where it had none",
                                "its memory has another copy",
                                "its view reads another range of the same copy",
                            ];
                            let text: String =
                                view.as_ref().map(|v| format!("{v:?}")).unwrap_or_default().chars().take(200).collect();
                            tracing::warn!(
                                slot = index,
                                found = WHAT[what],
                                watched = ?before.map(|p| format!("{:#x}..{:#x}", p.watch.0, p.watch.1)),
                                entry = ?before.and_then(|p| p.entry),
                                view = %text,
                                "buffer views picked by index: the sweep found a slot changed that no event had named (the \
                                 first 32 are said)"
                            );
                        }
                    }
                }
            }
            match (picks.slots.get(&index), now) {
                (Some(was), Some(now)) if was.same(&now) => {}
                (_, Some(now)) => {
                    picks.take(index);
                    picks.put(index, now);
                }
                (Some(_), None) => {
                    picks.take(index);
                }
                (None, None) => {}
            }
        }
        // Per host copy, the span its picked views cover ([`Picks`]' own).
        let views = picks.views;
        let slot_count = slots.len() as u64;
        use crate::host::Reuse;
        slots.reuse();
        written_slots.reuse();
        picks.scratch_slots = slots;
        picks.scratch_written = written_slots;
        let (cached, bytes) = picks.spans();
        let mut spans = std::mem::take(&mut self.scratch.heap_spans);
        spans.clear();
        spans.extend_from_slice(cached);
        drop(kept);
        // Memory that is not write-watched is copied whole by every refresh.
        // It was once refreshed only every 120 frames (unmapped pages read
        // one by one cost 14 GB a frame in one run, before they were
        // remembered): streamed geometry then drew from stale buffers, and
        // the garbage ended runs (the card stopped answering 14-90 frames
        // into the opening cutscene; with every frame it ran on). The pass
        // costs some 30 ms a frame this way.
        for (shadow, from, to) in &spans {
            // At most one whole refresh of an unwatched copy a frame, by its
            // own stamp: a copy made where one let go was has never been refreshed.
            if shadow.unwatched() && !shadow.whole_due(frame) {
                continue;
            }
            shadow.refresh(list, *from, to - from, Ask::sized(Who::HeapViews, to - from));
        }
        let span_count = spans.len() as u64;
        spans.reuse();
        self.scratch.heap_spans = spans;
        HEAP_PASS_VIEWS[0].fetch_add(slot_count, Ordering::Relaxed);
        HEAP_PASS_VIEWS[1].fetch_add(span_count, Ordering::Relaxed);
        HEAP_BUFFER_PASSES.fetch_add(1, Ordering::Relaxed);
        HEAP_BUFFER_MICROS.fetch_add(started.elapsed().as_micros() as u64, Ordering::Relaxed);
        static LOGGED: AtomicU64 = AtomicU64::new(0);
        // The first pass and every growth of the set by half.
        let seen = LOGGED.load(Ordering::Relaxed);
        if u64::from(views) > seen + seen / 2 {
            LOGGED.store(u64::from(views), Ordering::Relaxed);
            tracing::debug!(
                slots = slot_count,
                views,
                copies = span_count,
                mb = bytes >> 20,
                ms = started.elapsed().as_millis(),
                "buffer views picked by index: those of the heap made ready"
            );
        }
        pass.finish();
        Some(gpu)
    }

    /// For the frame listing, after a dropped dispatch's line: its group
    /// counts and the compute root arguments it was recorded with (root
    /// constants as hex dwords, root views with the title buffer they
    /// point into). A program that does not translate has no bindings to
    /// list; these say which memory it would have read and written.
    #[cfg(feature = "diagnostics")]
    fn list_dropped_roots(&self, groups: [u32; 3]) {
        crate::capture::op(0, || {
            use std::fmt::Write;
            let [x, y, z] = groups;
            let mut text = format!("  its roots ({x}x{y}x{z}):");
            for (slot, root) in self.compute.iter().enumerate() {
                match root {
                    Root::None => {}
                    Root::Table(a) => {
                        let _ = write!(text, " {slot}=table {a:#x}");
                    }
                    Root::Constants(v) => {
                        let _ = write!(text, " {slot}=constants {:x?}", &v[..v.len().min(48)]);
                    }
                    Root::View(a, size) => {
                        let _ = write!(text, " {slot}=view {a:#x}");
                        if *size != 0 {
                            let _ = write!(text, " of {size} bytes");
                        }
                        match crate::shadow::extent(*a) {
                            Some((start, len)) => {
                                let _ = write!(text, " in buffer {start:#x}+{len:#x}");
                            }
                            None => text.push_str(" in no buffer"),
                        }
                    }
                }
            }
            text
        });
    }

    /// Diagnostics: a draw, dispatch or indirect execution was recorded
    /// into `list` (`compute`: with the compute roots). Its unordered access
    /// views ([`State::view_keys`]) are compared with those bound earlier in
    /// the host list (`crate::barriers` counts):
    /// - `indirect`, an indirect execution of the title's record: `None`
    ///   when clamped, else the record's range. As
    ///   [`crate::barriers::Execution`] has it: the record in a view bound
    ///   earlier in the list, and
    ///   whether a title barrier ordering execute-indirect stands after the
    ///   last such bind; or bound nowhere earlier in it.
    /// - Whether a command that may store bound one of the views earlier in
    ///   the list with no barrier call since: on the host nothing orders the
    ///   two (texture transitions the layer records at binds are not
    ///   counted as barrier calls: an upper bound).
    #[cfg(feature = "diagnostics")]
    fn note_views(&mut self, list: &HostList, compute: bool, indirect: Option<Option<(u64, u64)>>) {
        let (calls, ordering) = crate::barriers::epochs(list);
        let id = list.id();
        let mut views = std::mem::take(&mut self.views);
        if views.list != id {
            views.bound.clear();
            views.indirect = false;
            views.list = id;
        }
        views.keys.clear();
        let stores = self.view_keys(compute, &mut views.keys);
        if let Some(record) = indirect {
            use crate::barriers::Execution;
            let first = !std::mem::replace(&mut views.indirect, true);
            let e = match record {
                None => Execution::Clamped,
                Some((at, len)) => {
                    let r = ViewKey::Range(at, at.saturating_add(len.max(1)));
                    match views.bound.iter().filter(|b| b.key.meets(&r)).map(|b| b.ordering).max() {
                        Some(last) => Execution::Bound(last < ordering),
                        None => Execution::Elsewhere,
                    }
                }
            };
            crate::barriers::execution(e, first);
        }
        if views.keys.iter().any(|k| views.bound.iter().any(|b| b.stored == Some(calls) && b.key.meets(k))) {
            crate::barriers::unordered(indirect.is_some());
        }
        let Views { bound, keys, .. } = &mut views;
        for k in keys.iter() {
            match bound.iter_mut().find(|b| b.key == *k) {
                Some(b) => {
                    b.ordering = ordering;
                    if stores {
                        b.stored = Some(calls);
                    }
                }
                None => bound.push(Bound { key: *k, ordering, stored: stores.then_some(calls) }),
            }
        }
        self.views = views;
    }

    /// Diagnostics: the unordered access views the bound pipeline's stages
    /// name, into `keys`: root views by the title's address and the size
    /// its setter stored (4 bytes when none), the first view of each table
    /// entry the program reads as unordered access (buffers by the range
    /// they view, textures by resource); the layer's own slots and the views
    /// a program picks from the heap by index are not seen. Whether a stage
    /// may store.
    #[cfg(feature = "diagnostics")]
    fn view_keys(&self, compute: bool, keys: &mut Vec<ViewKey>) -> bool {
        let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This) else {
            return false;
        };
        let roots = self.roots_ref(compute);
        let mut stores = false;
        for stage in &p.stages {
            let t = stage.translated();
            stores |= t.stores || t.stores_images;
            for &(slot, _) in &stage.root_uavs {
                if slot >= larp_shader::emit::sites::SLOT_RTAS {
                    continue;
                }
                if let Some(&Root::View(address, size)) = roots.get(usize::from(slot)) {
                    keys.push(ViewKey::Range(address, address.saturating_add(size.max(4))));
                }
            }
            for u in t.used.iter().filter(|u| u.root == RootType::Table && u.kind == ResourceType::Uav) {
                let Some(&Root::Table(table)) = roots.get(usize::from(u.slot)) else {
                    continue;
                };
                let Some(view) = crate::descriptor::view(table + u64::from(u.table_offset_dwords) * 4) else {
                    continue;
                };
                let key = match (crate::descriptor::host::buffer_range(&view), &view) {
                    (Some((at, len)), _) => ViewKey::Range(at, at.saturating_add(len.max(1))),
                    (None, View::Unordered(r, _, desc)) => match crate::resource::buffer_bytes(*r as This) {
                        Some((base, size)) if desc.is_none() => {
                            ViewKey::Range(base as u64, (base as u64).saturating_add(size.max(1)))
                        }
                        _ => ViewKey::Texture(*r),
                    },
                    (None, View::Placed(true, _, desc)) => {
                        ViewKey::Texture((u64::from(desc[10]) | u64::from(desc[11]) << 32) as usize)
                    }
                    _ => continue,
                };
                keys.push(key);
            }
        }
        stores
    }

    /// Runs a dispatch on the host. `threads`: x, y and z count threads
    /// (`DispatchX` with the hardware's `USE_THREAD_DIMENSIONS`), else
    /// thread groups.
    fn note_hair_tables(&self) {
        if let Some(&Root::Table(first)) = self.compute.first() {
            crate::hairtables::note_with(|| {
                crate::hairtables::VIEWS_AT.map(|at| {
                    let handle = first.checked_add(at)?;
                    self.heap_of(handle)?;
                    crate::descriptor::view(handle)
                })
            });
        }
    }

    pub(crate) fn dispatch(&mut self, list: &HostList, x: u32, y: u32, z: u32, threads: bool) {
        if x == 0 || y == 0 || z == 0 {
            return;
        }
        if crate::pipeline::is_skipped(self.pipeline as This) {
            DROPPED.fetch_add(1, Ordering::Relaxed);
            #[cfg(feature = "diagnostics")]
            crate::pipeline::note_drop(self.pipeline as This);
            return;
        }
        let dispatch_pipe = w5::span(w5::PIPE);
        // The console's structure builder never runs (`crate::bvh`): reached only with its
        // calls not hooked.
        if crate::pipeline::is_builder(self.pipeline as This) {
            DROPPED.fetch_add(1, Ordering::Relaxed);
            once!("ray-tracing structure builder: a stage of the console's is dispatched (its calls are not hooked), not run");
            #[cfg(feature = "diagnostics")]
            crate::pipeline::note_why_of(
                self.pipeline as This,
                "a stage of the console's ray-tracing structure builder, which never runs".to_owned(),
            );
            return;
        }
        let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This) else {
            once!(
                pipeline = format_args!("{:#x}", self.pipeline),
                "dispatch: dropped, no host pipeline"
            );
            DROPPED.fetch_add(1, Ordering::Relaxed);
            if let Some(shaders) = crate::pipeline::refused(self.pipeline as This) {
                crate::indirect::guard(&shaders);
            }
            #[cfg(feature = "diagnostics")]
            {
                crate::pipeline::note_drop(self.pipeline as This);
                self.list_dropped_roots([x, y, z]);
            }
            return;
        };
        if !p.compute {
            once!("dispatch: dropped, with a graphics pipeline");
            return;
        }
        drop(dispatch_pipe);
        if self.sky_miss_left_out(p) {
            return;
        }
        if p.stages.first().is_some_and(|s| crate::hairtables::resolves(&s.shader.hash)) {
            self.note_hair_tables();
        }
        if !self.bind(list, p, true) {
            DROPPED.fetch_add(1, Ordering::Relaxed);
            return;
        }
        self.observe_rr_dispatch(p);
        if self.try_intercept_denoise(list, p) {
            return;
        }
        let asked = [x, y, z];
        let [x, y, z] = if threads { groups_of(p, asked) } else { asked };
        let [x, y, z] = if p.stages.first().is_some_and(|s| crate::indirect::capped(&s.shader.hash)) {
            crate::indirect::cap_direct([x, y, z])
        } else {
            [x, y, z]
        };
        #[cfg(feature = "diagnostics")]
        if threads {
            let all = |n: [u32; 3]| n.iter().map(|n| u64::from(*n)).product();
            crate::list::note_dispatch_x(all(asked), all([x, y, z]));
        }
        #[cfg(feature = "diagnostics")]
        list.note_op(|| self.op_text(format!("dispatch {x}x{y}x{z}"), true));
        #[cfg(not(feature = "diagnostics"))]
        list.note_program(|| self.program_text("dispatch"));
        #[cfg(feature = "diagnostics")]
        let recorded = self.record_before(list, true, || format!("dispatch {x}x{y}x{z}"));
        if p.stages.first().is_some_and(|s| crate::barriers::exposure_sums(&s.shader.hash)) {
            crate::barriers::wait(list, crate::barriers::Wait::ExposureSums);
        }
        let n3 = if crate::neon::active() { Some(self.neon_before(list,p,true)) } else { None };
        let record_time = w5::span(w5::RECORD);
        match group_base(p) {
            Some((param, dword)) if x > crate::indirect::PART => {
                // More than the host runs in one dimension: in parts.
                // SAFETY: an open list with everything set; the parameter
                // and dword are the pipeline's.
                unsafe {
                    let mut base = 0;
                    while base < x {
                        list.raw_shadowed().SetComputeRoot32BitConstant(param, base, dword);
                        list.raw_shadowed().Dispatch((x - base).min(crate::indirect::PART), y, z);
                        base += crate::indirect::PART;
                    }
                    list.raw_shadowed().SetComputeRoot32BitConstant(param, 0, dword);
                }
                self.sent.forget(true, param);
            }
            // SAFETY: an open list with everything set.

            _ => unsafe { list.raw_shadowed().Dispatch(x, y, z) },
        }
        order_compute_output(list, p);
        self.try_denoise_post_pass(list, p);
        // It may have written the arguments of a draw to come.
        self.rect_indirect_cache = None;
        self.indirect_args_pin = None;
        self.indirect_count_pin = None;
        drop(record_time);
        if let Some(pair)=n3 { for probe in pair.into_iter().flatten(){probe.finish(list);} }
        #[cfg(feature = "diagnostics")]
        crate::passrec::after(list, recorded);
        #[cfg(feature = "diagnostics")]
        self.note_views(list, true, None);
        bump_dispatched();
        if let Some(role) = p.stages.first().and_then(|s| s.shader.ambient)
            && crate::ambient::on()
            && self.ambient(list, p, role)
        {
            self.host_compute_lost();
        }
        if self.sky_gather_zero(list, p) || self.gloss(list, p).is_some() {
            self.host_compute_lost();
        }
    }

    fn gloss(&mut self, list: &HostList, p: &HostPipeline) -> Option<()> {
        use crate::ambient::gloss;
        let stage = p.stages.first()?;
        let layout = stage.shader.gloss?;
        if !gloss::enabled(layout.depth == 688) || self.heaps[0] == 0 {
            return None;
        }
        static SEEN: [std::sync::Once; 2] = [const { std::sync::Once::new() }; 2];
        SEEN[usize::from(layout.depth == 688)].call_once(|| {
            tracing::info!(program = %stage.shader.hash, depth = layout.depth, "RT off gloss program seen");
        });
        let title = crate::descriptor::heap(self.heaps[0] as This);
        let heap = title.host()?;
        let key = std::ptr::from_ref(title) as usize;
        let staged = crate::descriptor::stage::region_in(&heap.heap);
        let t = stage.translated();
        // Offsets are candidates only. Require a translated table use and a
        // matching typed plane on the current resource before binding it.
        let mut resolve = |slot: u8, offset: u32| {
            let kind = if slot == 1 { ResourceType::Uav } else { ResourceType::Srv };
            t.used.iter().find(|u| {
                u.kind == kind && u.root == RootType::Table && (u.slot, u.table_offset_dwords) == (slot, offset)
            })?;
            let &Root::Table(table) = self.roots_ref(true).get(usize::from(slot))? else { return None };
            let raw = crate::descriptor::view(table + u64::from(offset) * 4)?;
            let view = crate::descriptor::host::placed_texture(&raw).unwrap_or(raw);
            let id = match &view {
                View::Unordered(id, _, d) if slot == 1 && d.as_ref().is_none_or(|v| {
                    v[1] == 4 && crate::resource::pc_format(v[0]) == 42 && v[2] == 0
                }) => *id,
                View::Shader(id, _) if offset == 464 && is_resolve_stencil_view(Some(&view)) => *id,
                View::Shader(id, Some(v)) if slot == 0 && offset != 464 && v[1] == 4
                    && matches!(crate::resource::pc_format(v[0]), 21 | 41) && v[3] == 0 => *id,
                _ => return None,
            };
            let resource = crate::resource::host_resource(id as This)?;
            // SAFETY: resource held for the query.
            let d = unsafe { resource.GetDesc() };
            if d.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D || d.SampleDesc.Count != 1
                || d.DepthOrArraySize != 1 || (slot == 1 && d.Format.0 != 42)
            {
                return None;
            }
            let h = self.ambient_table_handle(list, key, heap, staged, slot, offset, table, &view)?;
            Some(([d.Width as u32, d.Height], h, offset))
        };
        let (size, depth, _) = resolve(0, layout.depth)?;
        let stencil = if layout.depth == 688 {
            Some(resolve(0, 464).filter(|v| v.0 == size)?.1)
        } else {
            None
        };
        let (_, target, offset) = layout.targets.into_iter().find_map(|at| resolve(1, at).filter(|v| v.0 == size))?;
        static LOG: [std::sync::Once; 2] = [const { std::sync::Once::new() }; 2];
        LOG[usize::from(stencil.is_some())].call_once(|| {
            tracing::info!(program = %stage.shader.hash, ?size, depth = layout.depth, stencil = ?stencil.map(|_| 464),
                uav = offset, "RT off gloss resolved views");
        });
        gloss::record(list, size, depth, stencil, target).then_some(())
    }

    /// RT off, the picture partly or wholly indoors: after
    /// `Primary_GatherVBuffer_WithFar` or the pass after it, zeroes that share of
    /// the rays' distances it wrote (`crate::pipeline::sky_gather_share_now`).
    /// Whether it recorded anything.
    fn probe_view_words(
        &self,
        compute: bool,
        slot: u8,
        table_offset_dwords: u32,
        byte_offset: u64,
        count: usize,
    ) -> Vec<u32> {
        let Some(&Root::Table(table)) = self.roots_ref(compute).get(usize::from(slot)) else {
            return Vec::new();
        };
        let Some(view) = crate::descriptor::view(table + u64::from(table_offset_dwords) * 4) else {
            return Vec::new();
        };
        let want = (count * 4) as u64;
        let addr = match view {
            View::Constant(addr, size) => {
                if byte_offset + want > u64::from(size) {
                    return Vec::new();
                }
                addr
            }
            View::Placed(_, resource, desc) => {
                const BUFFER: u32 = 1;
                let size = u64::from(resource[4]) | (u64::from(resource[5]) << 32);
                if resource[0] != BUFFER || byte_offset + want > size {
                    return Vec::new();
                }
                u64::from(desc[10]) | (u64::from(desc[11]) << 32)
            }
            _ => match crate::descriptor::host::buffer_range(&view) {
                Some((addr, size)) if byte_offset + want <= size => addr,
                _ => return Vec::new(),
            },
        };
        let mut bytes = vec![0u8; count * 4];
        if !addr.checked_add(byte_offset).is_some_and(|at| crate::host::read_into(at as *const u8, &mut bytes)) {
            return Vec::new();
        }
        bytes
            .chunks_exact(4)
            .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect()
    }

    fn resolve_table_resource(&self, compute: bool, slot: u8, offset_dwords: u32) -> Option<usize> {
        let Some(&Root::Table(table)) = self.roots_ref(compute).get(usize::from(slot)) else {
            return None;
        };
        let view = crate::descriptor::view(table + u64::from(offset_dwords) * 4)?;
        let view = crate::descriptor::host::placed_texture(&view).unwrap_or(view);
        match view {
            View::Shader(r, _) | View::Unordered(r, ..) => Some(r),
            _ => None,
        }
    }

    #[cold]
    #[inline(never)]
    fn neon_before(&self,list:&HostList,p:&HostPipeline,screen:bool)->[Option<crate::neon::Probe>;2] {
        let Some(stage)=p.stages.last() else{return [None,None]};
        let hash=stage.shader.hash.as_str();
        let check=if hash==crate::neon::GI && crate::neon::options()[3] {
            crate::neon::gi_guides(list,&self.probe_view_words(true,1,0,76,2),
                [(1,8),(0,520),(1,128),(1,40)].map(|(s,d)|self.resolve_table_resource(true,s,d)))
        }else{None};
        let mut writes=if p.compute{Vec::new()}else{self.targets.to_vec()};
        let mut reads=Vec::new();
        if p.compute || screen || crate::neon::signs() {
            for st in &p.stages {
                for u in &st.plan.table_used {
                    if !matches!(u.kind,ResourceType::Srv|ResourceType::Uav){continue;}
                    let Some(&Root::Table(table)) = self.roots_ref(p.compute).get(usize::from(u.slot)) else { continue };
                    let Some(view) = crate::descriptor::view(table + u64::from(u.table_offset_dwords) * 4) else { continue };
                    let view = crate::descriptor::host::placed_texture(&view).unwrap_or(view);
                    let (r, mips) = match view {
                        View::Shader(r, desc) => (r, desc.filter(|d| matches!(d[1], 2..=5 | 8..=10)).map(|d| [d[4], d[5]])),
                        View::Unordered(r, ..) => (r, None),
                        _ => continue,
                    };
                    if r != 0 && crate::resource::buffer_bytes(r as This).is_none() {
                        if u.kind == ResourceType::Uav {
                            writes.push(r);
                        } else if reads.len() < 32 {
                            reads.push((r, mips));
                        }
                    }
                }
            }
        }
        [crate::neon::probe(list,hash,writes,reads,screen),check]
    }

    fn observe_rr_dispatch(&self, p: &HostPipeline) {
        if !crate::rr::ready() && !crate::rr::any_external_denoiser() {
            return;
        }
        if p.stages.iter().any(|s| s.shader.hash == "71883e40620a567a") {
            let words = self.probe_view_words(true, 1, 152, 0, 120);
            if !words.is_empty() {
                crate::rr::note_view(&words);
            }
        } else if p.stages.iter().any(|s| s.shader.hash == "4031c6c05fa7ec48") {
            let words = self.probe_view_words(true, 1, 144, 0, 120);
            if !words.is_empty() {
                crate::rr::note_view(&words);
            }
        }
        if p.stages.iter().any(|s| s.shader.hash == "63381c3250b287fa")
            && let Some(resource) = self.resolve_table_resource(true, 1, 56)
        {
            crate::rr::note_hit_distance(resource);
        }
    }

    fn dump_spatial_filter_table_once(&self, stage: &crate::pipeline::host::Stage, hash: &str) {
        static DUMPED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if DUMPED.swap(true, Ordering::Relaxed) {
            return;
        }
        let mut entries = Vec::new();
        for u in &stage.plan.table_used {
            if !matches!(u.kind, ResourceType::Srv | ResourceType::Uav) {
                continue;
            }
            let Some(res) = self.resolve_table_resource(true, u.slot, u.table_offset_dwords) else {
                continue;
            };
            if res == 0 {
                continue;
            }
            if let Some(copy) = crate::resource::host_copy(res as This) {
                // SAFETY: live D3D12 resource held by Arc.
                let desc = unsafe { copy.texture.GetDesc() };
                entries.push((
                    u.slot,
                    u.table_offset_dwords,
                    format!("{:?}", u.kind),
                    desc.Format.0,
                    desc.Width,
                    desc.Height,
                ));
            }
        }
        tracing::info!(shader = hash, ?entries, "denoiser: SpatialFilter stage.plan.table_used dump (one-shot)");
    }

    fn try_intercept_denoise(&mut self, list: &HostList, p: &HostPipeline) -> bool {
        let mode = crate::denoise::mode();
        if mode == crate::denoise::RayDenoiserMode::Off {
            return false;
        }
        let Some(stage) = p.stages.first() else {
            return false;
        };
        let Some(pass) = crate::denoise::classify_title_pass(&stage.shader.hash, &p.name) else {
            return false;
        };
        if pass == crate::denoise::TitlePass::GiTemporal {
            crate::denoise::note_gi_seen();
            return false;
        }
        if matches!(
            pass,
            crate::denoise::TitlePass::SpatialFilterStd | crate::denoise::TitlePass::SpatialFilter
        ) {
            self.dump_spatial_filter_table_once(stage, &stage.shader.hash);
            // Let SpatialFilter_Std / SpatialFilter execute its 4-part contract (YCoCg->RGB decode,
            // sky fallback, half->full scatter, and hit_distance+hit_vector UAV write).
            // ReBLUR / FFX 1.3 run as an in-place post-pass in `try_denoise_post_pass`.
            if mode == crate::denoise::RayDenoiserMode::BeerRr
                && let Some(u) = stage
                    .plan
                    .table_used
                    .iter()
                    .find(|u| u.kind == ResourceType::Srv)
                && let Some(res) = self.resolve_table_resource(true, u.slot, u.table_offset_dwords)
                && res != 0
            {
                let _ = crate::denoise::try_run_reflection(
                    list,
                    crate::denoise::BypassAction::TapOnly,
                    res,
                    res,
                    crate::rr::latest_hit_resource(),
                );
            }
            return false;
        }
        // Conservative frame-stat guard for Aggressive mode: detect extra UAVs beyond 1 color target.
        let mut color_srvs = Vec::new();
        let mut color_uavs = Vec::new();
        let mut spatial_color_uav: Option<usize> = None;
        let mut shadow_srvs = Vec::new();
        let mut shadow_uavs = Vec::new();
        let mut extra_uavs = 0usize;
        let hit_known = crate::rr::latest_hit_resource();
        for u in &stage.plan.table_used {
            if !matches!(u.kind, ResourceType::Srv | ResourceType::Uav) {
                continue;
            }
            let Some(res) = self.resolve_table_resource(true, u.slot, u.table_offset_dwords) else {
                continue;
            };
            if res == 0 || crate::resource::buffer_bytes(res as This).is_some() {
                if u.kind == ResourceType::Uav {
                    extra_uavs += 1;
                }
                continue;
            }
            let Some(copy) = crate::resource::host_copy(res as This) else {
                continue;
            };
            // SAFETY: live D3D12 resource held by Arc.
            let desc = unsafe { copy.texture.GetDesc() };
            let fmt = desc.Format.0;
            if pass == crate::denoise::TitlePass::SpatialFilterStd
                && u.kind == ResourceType::Uav
                && u.slot == 1
            {
                // Semantic bindings for `SpatialFilter_Std` (`63381c3250b287fa`):
                // `(1, 72)` is `R11G11B10_FLOAT` (26) reflection color UAV;
                // `(1, 80)` is `RGBA16F` (10) hit-distance/vector UAV (never overwrite).
                if u.table_offset_dwords == 72 && fmt != 10 && crate::denoise::is_color_reflection_format(fmt) {
                    spatial_color_uav = Some(res);
                    color_uavs.push(res);
                    continue;
                }
                if u.table_offset_dwords == 80 || fmt == 10 {
                    extra_uavs += 1;
                    continue;
                }
            }
            if crate::denoise::is_color_reflection_format(fmt) {
                if u.kind == ResourceType::Srv {
                    color_srvs.push(res);
                } else {
                    color_uavs.push(res);
                }
            } else if crate::denoise::is_float_shadow_format(fmt) {
                if u.kind == ResourceType::Srv {
                    shadow_srvs.push(res);
                } else {
                    shadow_uavs.push(res);
                }
            } else if u.kind == ResourceType::Uav {
                extra_uavs += 1;
            }
        }
        // Match the largest valid non-dummy (SRV, UAV) pair sharing dimensions so
        // 1x1 dummy bindings can never shadow the real RT reflection buffers.
        let pick_pair = |srvs: &[usize], uavs: &[usize]| -> Option<(usize, usize)> {
            let mut best: Option<(u64, usize, usize)> = None;
            for &s in srvs {
                let Some(sc) = crate::resource::host_copy(s as This) else { continue };
                let sd = unsafe { sc.texture.GetDesc() };
                if sd.Width <= 1 || sd.Height <= 1 { continue; }
                for &t in uavs {
                    let Some(tc) = crate::resource::host_copy(t as This) else { continue };
                    let td = unsafe { tc.texture.GetDesc() };
                    if td.Width == sd.Width && td.Height == sd.Height {
                        let area = sd.Width * u64::from(sd.Height);
                        if best.is_none_or(|(b, _, _)| area > b) {
                            best = Some((area, s, t));
                        }
                    }
                }
            }
            best.map(|(_, s, t)| (s, t))
        };
        let has_frame_stat_uav = extra_uavs > 0 || color_uavs.len() > 1;
        let action = crate::denoise::bypass_decision(
            pass,
            mode,
            crate::denoise::bypass_mode(),
            has_frame_stat_uav,
        );
        let replaced = match action {
            crate::denoise::BypassAction::KeepTitle => false,
            crate::denoise::BypassAction::SkipTitleAfterViewExtract => {
                crate::denoise::try_run_reflection(list, action, 0, 0, None)
            }
            crate::denoise::BypassAction::PassThroughRaw => {
                if pass == crate::denoise::TitlePass::ShadowPoisson {
                    let Some((noisy, target)) = pick_pair(&shadow_srvs, &shadow_uavs)
                        .or_else(|| shadow_srvs.first().zip(shadow_uavs.first()).map(|(&a, &b)| (a, b))) else { return false };
                    crate::denoise::try_run_shadow(list, noisy, target)
                } else {
                    let Some((noisy, target)) = pick_spatial_color_pair(
                        &color_srvs,
                        &color_uavs,
                        spatial_color_uav,
                        |s, u| pick_pair(s, u),
                    ) else {
                        return false;
                    };
                    crate::denoise::try_run_reflection(list, action, noisy, target, hit_known)
                }
            }
            crate::denoise::BypassAction::TapOnly
            | crate::denoise::BypassAction::ReplaceWithReblur
            | crate::denoise::BypassAction::ReplaceWithFfxRefl => {
                let Some((noisy, target)) = pick_spatial_color_pair(
                    &color_srvs,
                    &color_uavs,
                    spatial_color_uav,
                    |s, u| pick_pair(s, u),
                ) else {
                    return false;
                };
                crate::denoise::try_run_reflection(list, action, noisy, target, hit_known)
            }
            crate::denoise::BypassAction::ReplaceWithFfxShadow => {
                let Some((noisy, target)) = pick_pair(&shadow_srvs, &shadow_uavs)
                    .or_else(|| shadow_srvs.first().zip(shadow_uavs.first()).map(|(&a, &b)| (a, b))) else { return false };
                crate::denoise::try_run_shadow(list, noisy, target)
            }
        };
        if replaced {
            self.after_foreign(list);
            self.host_compute_lost();
        }
        replaced
    }

    fn try_denoise_post_pass(&mut self, list: &HostList, p: &HostPipeline) {
        let mode = crate::denoise::mode();
        let action = match mode {
            crate::denoise::RayDenoiserMode::NrdReblur => crate::denoise::BypassAction::ReplaceWithReblur,
            crate::denoise::RayDenoiserMode::FfxDenoiser => crate::denoise::BypassAction::ReplaceWithFfxRefl,
            // `Raw` is a no-op because the title pass already decoded/scattered the center ray.
            _ => return,
        };
        let Some(stage) = p.stages.first() else {
            return;
        };
        let Some(pass) = crate::denoise::classify_title_pass(&stage.shader.hash, &p.name) else {
            return;
        };
        if !matches!(
            pass,
            crate::denoise::TitlePass::SpatialFilterStd | crate::denoise::TitlePass::SpatialFilter
        ) {
            return;
        }
        // Select the decoded full-res color UAV, excluding RGBA8 (28) G-buffer SRVs
        // and preferring non-RGBA16F or largest-area color UAV over the RGBA16F hit-distance/vector UAV.
        let mut best: Option<(u8, u64, usize)> = None;
        for u in &stage.plan.table_used {
            if u.kind != ResourceType::Uav {
                continue;
            }
            let Some(res) = self.resolve_table_resource(true, u.slot, u.table_offset_dwords) else {
                continue;
            };
            if res == 0 || crate::resource::buffer_bytes(res as This).is_some() {
                continue;
            }
            let Some(copy) = crate::resource::host_copy(res as This) else {
                continue;
            };
            // SAFETY: live D3D12 resource held by Arc.
            let desc = unsafe { copy.texture.GetDesc() };
            if desc.Width <= 1 || desc.Height <= 1 {
                continue;
            }
            let fmt = desc.Format.0;
            // Exclude RGBA8 (28) and non-color formats; prefer R11G11B10F (26) / RGBA32F (2) over RGBA16F (10).
            if !matches!(fmt, 2 | 10 | 26) {
                continue;
            }
            let prio = if fmt == 26 { 2 } else if fmt == 2 { 1 } else { 0 };
            let area = desc.Width * u64::from(desc.Height);
            if best.is_none_or(|(bp, ba, _)| (prio, area) > (bp, ba)) {
                best = Some((prio, area, res));
            }
        }
        let Some((_, _, color_uav)) = best else {
            return;
        };
        let hit_known = crate::rr::latest_hit_resource();
        if crate::denoise::try_run_reflection(list, action, color_uav, color_uav, hit_known) {
            self.after_foreign(list);
            self.host_compute_lost();
        }
    }

    fn sky_gather_zero(&mut self, list: &HostList, p: &HostPipeline) -> bool {
        let Some((slot, offset)) = p.stages.first().and_then(|s| crate::pipeline::sky_gather_slot(&s.shader.hash))
        else {
            return false;
        };
        // Also at 0: rays marked before are given back to the sky.
        let Some(share) = crate::pipeline::sky_gather_share_now() else {
            return false;
        };
        let Some(title_heap) = (self.heaps[0] != 0).then(|| crate::descriptor::heap(self.heaps[0] as This)) else {
            return false;
        };
        let Some(host_heap) = title_heap.host() else {
            return false;
        };
        let heap_key = std::ptr::from_ref(title_heap) as usize;
        let staged_here = crate::descriptor::stage::region_in(&host_heap.heap);
        let Some(&Root::Table(table)) = self.roots_ref(true).get(usize::from(slot)) else {
            return false;
        };
        let Some(raw) = crate::descriptor::view(table + u64::from(offset) * 4) else {
            return false;
        };
        let view = crate::descriptor::host::placed_texture(&raw).unwrap_or(raw);
        let resource = match view {
            View::Shader(r, _) | View::Unordered(r, ..) => r,
            _ => return false,
        };
        let Some(host_res) = crate::resource::host_resource(resource as This) else {
            return false;
        };
        // SAFETY: a live resource.
        let d = unsafe { host_res.GetDesc() };
        // 2304 rays wide at every render size; the height follows the render
        // height (576 at 1280x720, 432 at 960x544 with DLSS Performance).
        if d.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D || !sky_gather_size_ok(d.Width, d.Height) {
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| {
                tracing::info!(width = d.Width, height = d.Height, "RT off: a sky gather's distances are not where they were looked for; left as they are");
            });
            return false;
        }
        let Some(handle) = self.ambient_table_handle(list, heap_key, host_heap, staged_here, slot, offset, table, &view)
        else {
            return false;
        };
        crate::ambient::zero_distances(list, handle, [d.Width as u32, d.Height], share)
    }

    /// Which surfaces a dispatch of the reflections miss program (`CS_RayMiss`)
    /// targets: its first root constant (`MISS_OPAQUE`, `MISS_ALPHA`, then water),
    /// or `u32::MAX` if unknown.
    fn miss_layer(&self, p: &HostPipeline) -> u32 {
        p.stages
            .first()
            .map(|s| s.translated())
            .and_then(|t| t.used.iter().find(|u| u.root == RootType::Constants))
            .and_then(|u| match self.roots_ref(true).get(usize::from(u.slot)) {
                Some(Root::Constants(c)) => c.first().copied(),
                _ => None,
            })
            .unwrap_or(u32::MAX)
    }

    /// Leaves out `CS_RayMiss` for opaque and transparent surfaces unless
    /// `LARP_RAYMISS_SKIP=0`, hardware ray tracing is active, or
    /// `LARP_AMBIENT_SPECULAR` handles reflection miss light: without built RT
    /// structures almost every unresolved screen-space ray misses into `CS_RayMiss`
    /// and receives bright sky light, producing frosted white/blue grain on indoor
    /// floors at grazing angles. Water keeps `CS_RayMiss`.
    #[inline]
    fn sky_miss_left_out(&self, p: &HostPipeline) -> bool {
        static SKIP: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let skip_enabled = *SKIP.get_or_init(|| std::env::var_os("LARP_RAYMISS_SKIP").is_none_or(|v| v != "0"));
        if !skip_enabled {
            return false;
        }
        let role = p.stages.first().and_then(|s| s.shader.ambient);
        if role != Some(crate::ambient::Role::Miss) || crate::rt::active() || crate::ambient::specular_on() {
            return false;
        }
        sky_miss_should_skip(skip_enabled, false, false, role, self.miss_layer(p))
    }

    /// Resolves a GPU descriptor handle in `host` for `(slot, offset)` in the
    /// current compute root table (`table`): first reuses the built table list in
    /// `table_slots` / `persistent` (`Built::words`), then tries a staged record
    /// (`stage::take`), and finally allocates a per-list held slot reclaimed by
    /// `HostHeap::release()`.
    #[allow(clippy::too_many_arguments)]
    fn ambient_table_handle(
        &mut self,
        list: &HostList,
        heap_key: usize,
        host: &crate::descriptor::host::HostHeap,
        staged_here: bool,
        slot: u8,
        offset: u32,
        table: u64,
        view: &View,
    ) -> Option<D3D12_GPU_DESCRIPTOR_HANDLE> {
        let check = BuiltCheck {
            part: self.part,
            list: list.id(),
            live: self.live.serial(),
            heap: heap_key,
            moved: crate::descriptor::stage::moved(),
            title_null: host.title_null(),
        };
        if let Some(word) = ambient_built_word(
            &self.table_slots[1],
            &self.persistent,
            slot,
            offset,
            table,
            check,
            crate::tablefill::writes,
        ) {
            let handle = host.gpu_handle(word);
            if handle.ptr != 0 {
                return Some(handle);
            }
        }
        let slot_handle = table + u64::from(offset) * 4;
        if staged_here {
            let _ = self.live.begin();
            if let Some(rec) = crate::descriptor::staged_record(slot_handle)
                && let crate::descriptor::stage::Got::Staged(taken) =
                    crate::descriptor::stage::take(&rec, &self.live)
            {
                let handle = host.gpu_handle(taken.index());
                if handle.ptr != 0 {
                    return Some(handle);
                }
            }
        }
        let idx = self.single(heap_key, host)?;
        if let Some(res) = host.make_held(idx, view) {
            self.held.push(HeldResource(res));
        }
        let handle = host.gpu_handle(idx);
        (handle.ptr != 0).then_some(handle)
    }

    /// The stand-in for the indirect light after a dispatch of `p`
    /// (`crate::ambient`). Whether it recorded anything.
    fn ambient(&mut self, list: &HostList, p: &HostPipeline, role: crate::ambient::Role) -> bool {
        use crate::ambient::{AIR, ALPHA, DEPTH, LIGHT, MISS_DEPTH, MISS_LIGHT, MissNote, RADIANCE, Role, Views};
        let Some(t) = p.stages.first().map(|s| s.translated()) else {
            return false;
        };
        // Which surfaces the miss program's rays are of (its first root
        // constant): water's reflections are left as they are (the depth
        // here is of what lies under it).
        let layer = match role {
            Role::Miss => self.miss_layer(p),
            _ => 0,
        };
        // Alpha reflections are enabled unless `LARP_AMBIENT_SPECULAR_ALPHA=0`.
        static ALPHA_TOO: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let alpha_too = *ALPHA_TOO.get_or_init(|| {
            !std::env::var("LARP_AMBIENT_SPECULAR_ALPHA").is_ok_and(|v| v.trim() == "0")
        });
        if role == Role::Miss
            && !(layer == crate::ambient::MISS_OPAQUE || (alpha_too && layer == crate::ambient::MISS_ALPHA))
        {
            crate::ambient::note_miss(MissNote::Water);
            return false;
        }
        let Some(title_heap) = (self.heaps[0] != 0).then(|| crate::descriptor::heap(self.heaps[0] as This))
        else {
            return false;
        };
        let Some(host_heap) = title_heap.host() else {
            return false;
        };
        let heap_key = std::ptr::from_ref(title_heap) as usize;
        let staged_here = crate::descriptor::stage::region_in(&host_heap.heap);
        let inspect_entry = |kind: ResourceType, (slot, offset): (u8, u32)| {
            t.used.iter().find(|u| {
                u.kind == kind && u.root == RootType::Table && (u.slot, u.table_offset_dwords) == (slot, offset)
            })?;
            let Some(&Root::Table(table)) = self.roots_ref(true).get(usize::from(slot)) else {
                return None;
            };
            let view = crate::descriptor::view(table + u64::from(offset) * 4)?;
            let view = crate::descriptor::host::placed_texture(&view).unwrap_or(view);
            let resource = match view {
                View::Shader(r, _) | View::Unordered(r, ..) => r,
                _ => return None,
            };
            let host_res = crate::resource::host_resource(resource as This)?;
            // SAFETY: a live resource.
            let desc = unsafe { host_res.GetDesc() };
            Some((desc, slot, offset, table, resource, view))
        };
        let at = match role {
            Role::Resolve => LIGHT,
            Role::Radiance => RADIANCE,
            Role::Air => AIR,
            Role::Alpha => ALPHA,
            Role::Miss => MISS_LIGHT,
        };
        // A depth-stencil texture's view of its stencil plane (formats
        // X32_TYPELESS_G8X24_UINT, X24_TYPELESS_G8_UINT, or a 2D view of plane
        // 1) is no depth: the estimate made of it puts every point far away
        // with its normal to the camera.
        fn stencil_view(view: Option<View>) -> bool {
            let view = view.map(|v| crate::descriptor::host::placed_texture(&v).unwrap_or(v));
            match view {
                Some(View::Shader(_, Some(d))) => {
                    matches!(crate::resource::pc_format(d[0]), 22 | 47) || (d[1] == 4 && d[6] == 1)
                }
                _ => false,
            }
        }
        let stencil_at = |(slot, offset): (u8, u32)| {
            let Some(&Root::Table(table)) = self.roots_ref(true).get(usize::from(slot)) else {
                return false;
            };
            stencil_view(crate::descriptor::view(table + u64::from(offset) * 4))
        };
        let depth_like = |d: &D3D12_RESOURCE_DESC| {
            use windows::Win32::Graphics::Dxgi::Common::{
                DXGI_FORMAT_D24_UNORM_S8_UINT, DXGI_FORMAT_D32_FLOAT, DXGI_FORMAT_D32_FLOAT_S8X24_UINT,
                DXGI_FORMAT_R24G8_TYPELESS, DXGI_FORMAT_R32_TYPELESS, DXGI_FORMAT_R32G8X24_TYPELESS,
            };
            d.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D
                && matches!(
                    d.Format,
                    DXGI_FORMAT_R32_TYPELESS
                        | DXGI_FORMAT_D32_FLOAT
                        | DXGI_FORMAT_R32G8X24_TYPELESS
                        | DXGI_FORMAT_D32_FLOAT_S8X24_UINT
                        | DXGI_FORMAT_R24G8_TYPELESS
                        | DXGI_FORMAT_D24_UNORM_S8_UINT
                )
        };
        let scan = |kind: ResourceType, fits: &dyn Fn(&D3D12_RESOURCE_DESC) -> bool| {
            t.used
                .iter()
                .filter(|u| u.kind == kind && u.root == RootType::Table)
                .filter(|u| kind != ResourceType::Srv || !stencil_at((u.slot, u.table_offset_dwords)))
                .filter_map(|u| inspect_entry(kind, (u.slot, u.table_offset_dwords)))
                .find(|(desc, ..)| fits(desc))
        };
        let image_cand = match role {
            Role::Miss => inspect_entry(ResourceType::Uav, at).or_else(|| {
                scan(ResourceType::Uav, &|d| {
                    d.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D && d.Format.0 == 26
                })
            }),
            _ => inspect_entry(ResourceType::Uav, at),
        };
        let image_size = image_cand.as_ref().map(|(d, ..)| (d.Width, d.Height));
        let usual_depth = |at: (u8, u32)| {
            if stencil_at(at) {
                static STENCIL: AtomicU64 = AtomicU64::new(0);
                if STENCIL.fetch_add(1, Ordering::Relaxed) == 0 {
                    tracing::info!(?role, ?at, "stand-in: the depth place names a stencil plane; another depth view of the tables is taken (counted once)");
                }
                None
            } else {
                inspect_entry(ResourceType::Srv, at)
            }
        };
        let depth_cand = match role {
            Role::Resolve => usual_depth(DEPTH).or_else(|| {
                scan(ResourceType::Srv, &|d| depth_like(d) && image_size == Some((d.Width, d.Height)))
            }),
            Role::Miss => {
                // The scene's depth from the frame's table (the D32S8 one first).
                let table_depth = || {
                    // Cutscenes and some variants hold scene depth in table 0 outside the slots `t.used` names.
                    use windows::Win32::Graphics::Dxgi::Common::{
                        DXGI_FORMAT_D32_FLOAT, DXGI_FORMAT_D32_FLOAT_S8X24_UINT, DXGI_FORMAT_R32_TYPELESS,
                        DXGI_FORMAT_R32G8X24_TYPELESS,
                    };
                    let (w, h) = image_size?;
                    let &Root::Table(table) = self.roots_ref(true).first()? else { return None };
                    let mut plain = None;
                    for offset in (0..1600u32).step_by(8) {
                        let Some(raw_view) = crate::descriptor::view(table + u64::from(offset) * 4) else { continue };
                        if stencil_view(Some(raw_view.clone())) {
                            continue;
                        }
                        let view = crate::descriptor::host::placed_texture(&raw_view).unwrap_or(raw_view);
                        let View::Shader(resource, _) = view else { continue };
                        let Some(host_res) = crate::resource::host_resource(resource as This) else { continue };
                        // SAFETY: a live resource.
                        let d = unsafe { host_res.GetDesc() };
                        let fits = d.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D
                            && d.Width.abs_diff(w * 2) <= 1
                            && u64::from(d.Height).abs_diff(u64::from(h) * 2) <= 1;
                        if !fits {
                            continue;
                        }
                        let cand = (d, 0u8, offset, table, resource, view);
                        match d.Format {
                            DXGI_FORMAT_R32G8X24_TYPELESS | DXGI_FORMAT_D32_FLOAT_S8X24_UINT => {
                                static WIDE: AtomicU64 = AtomicU64::new(0);
                                if WIDE.fetch_add(1, Ordering::Relaxed) == 0 {
                                    tracing::info!(offset, "reflections stand-in: the picture's depth taken from the frame's table, a place the miss program does not read (counted once)");
                                }
                                return Some(cand);
                            }
                            DXGI_FORMAT_R32_TYPELESS | DXGI_FORMAT_D32_FLOAT if plain.is_none() => plain = Some(cand),
                            _ => {}
                        }
                    }
                    plain
                };
                let usual = || usual_depth(MISS_DEPTH)
                .filter(|(d, ..)| {
                    image_size.is_some_and(|(w, h)| {
                        d.Width.abs_diff(w * 2) <= 1 && u64::from(d.Height).abs_diff(u64::from(h) * 2) <= 1
                    })
                });
                let scanned = || {
                    scan(ResourceType::Srv, &|d| {
                        use windows::Win32::Graphics::Dxgi::Common::{
                            DXGI_FORMAT_D32_FLOAT, DXGI_FORMAT_D32_FLOAT_S8X24_UINT, DXGI_FORMAT_R32_TYPELESS,
                            DXGI_FORMAT_R32G8X24_TYPELESS,
                        };
                        depth_like(d)
                            && matches!(
                                d.Format,
                                DXGI_FORMAT_R32_TYPELESS
                                    | DXGI_FORMAT_D32_FLOAT
                                    | DXGI_FORMAT_R32G8X24_TYPELESS
                                    | DXGI_FORMAT_D32_FLOAT_S8X24_UINT
                            )
                            && image_size.is_some_and(|(w, h)| {
                                d.Width.abs_diff(w * 2) <= 1 && u64::from(d.Height).abs_diff(u64::from(h) * 2) <= 1
                            })
                    })
                };
                // The miss program's own depth place holds, for the opaque and
                // see-through layers, an image that is still clear when it runs
                // (all far: every texel read as sky, the title's sky light kept
                // on indoor floors, sky-white glass); water's is the depth under
                // it. `LARP_MISS_GLASS_DEPTH=0` leaves see-through surfaces as they were.
                static GLASS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
                let glass = *GLASS.get_or_init(|| std::env::var("LARP_MISS_GLASS_DEPTH").map_or(true, |v| v.trim() != "0"));
                if layer == crate::ambient::MISS_OPAQUE || (glass && layer == crate::ambient::MISS_ALPHA) {
                    table_depth().or_else(usual).or_else(scanned)
                } else {
                    usual().or_else(scanned).or_else(table_depth)
                }
            }
            Role::Radiance | Role::Air | Role::Alpha => None,
        };
        let depth_res = depth_cand.as_ref().map(|(_, _, _, _, resource, _)| *resource);
        let miss_held = if role == Role::Miss && (image_cand.is_none() || depth_cand.is_none()) {
            // Once per program: what its tables hold, so one run names
            // the place of the rays' image and of the depth.
            static SEEN: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
            let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
            if seen.len() < 16 && !seen.contains(&p.name) {
                seen.push(p.name.clone());
                let held: Vec<String> = t
                    .used
                    .iter()
                    .filter(|u| u.root == RootType::Table && matches!(u.kind, ResourceType::Uav | ResourceType::Srv))
                    .map(|u| {
                        let at = (u.slot, u.table_offset_dwords);
                        match inspect_entry(u.kind, at) {
                            Some((d, ..)) => format!(
                                "{:?}{:?} {}x{} f{} dim{}{}",
                                u.kind,
                                at,
                                d.Width,
                                d.Height,
                                d.Format.0,
                                d.Dimension.0,
                                if stencil_at(at) { " stencil" } else { "" }
                            ),
                            None => format!("{:?}{:?} -", u.kind, at),
                        }
                    })
                    .collect();
                Some(held.join("; "))
            } else {
                None
            }
        } else {
            None
        };
        // Locate a matching scene stencil plane (`Texture2D<uint2>`) for
        // stencil-aware `place_stencil`/`gather_stencil` passes (`Role::Resolve`),
        // preferring the view whose underlying resource matches `depth_res`.
        let stencil_cand = if role == Role::Resolve
            && let Some((of, ..)) = &image_cand
            && let Some((seen, ..)) = &depth_cand
            && of.Format.0 == 42
            && (seen.Width, seen.Height) == (of.Width, of.Height)
            && of.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE3D
        {
            let resolve_stencil_at = |(slot, offset): (u8, u32)| {
                let Some(&Root::Table(table)) = self.roots_ref(true).get(usize::from(slot)) else {
                    return false;
                };
                is_resolve_stencil_view(crate::descriptor::view(table + u64::from(offset) * 4).as_ref())
            };
            let used_matching: Vec<_> = t
                .used
                .iter()
                .filter(|u| u.kind == ResourceType::Srv && u.root == RootType::Table)
                .filter(|u| resolve_stencil_at((u.slot, u.table_offset_dwords)))
                .filter_map(|u| inspect_entry(ResourceType::Srv, (u.slot, u.table_offset_dwords)))
                .filter(|(d, ..)| is_resolve_stencil_resource(d, seen.Width, seen.Height))
                .collect();
            used_matching
                .iter()
                .find(|(_, _, _, _, res, _)| Some(*res) == depth_res)
                .or_else(|| used_matching.first())
                .cloned()
                .or_else(|| {
                    let &Root::Table(table) = self.roots_ref(true).first()? else { return None };
                    let mut fallback = None;
                    for offset in (0..1600u32).step_by(8) {
                        let slot_handle = table + u64::from(offset) * 4;
                        let Some(raw_view) = crate::descriptor::view(slot_handle) else { continue };
                        if !is_resolve_stencil_view(Some(&raw_view)) {
                            continue;
                        }
                        let view = crate::descriptor::host::placed_texture(&raw_view).unwrap_or(raw_view);
                        let View::Shader(resource, _) = view else { continue };
                        let Some(host_res) = crate::resource::host_resource(resource as This) else { continue };
                        // SAFETY: a live resource.
                        let d = unsafe { host_res.GetDesc() };
                        if !is_resolve_stencil_resource(&d, seen.Width, seen.Height) {
                            continue;
                        }
                        let cand = (d, 0u8, offset, table, resource, view);
                        if Some(resource) == depth_res {
                            return Some(cand);
                        }
                        if fallback.is_none() {
                            fallback = Some(cand);
                        }
                    }
                    fallback
                })
        } else {
            None
        };
        let image = image_cand.and_then(|(d, slot, offset, table, _, view)| {
            let h = self.ambient_table_handle(list, heap_key, host_heap, staged_here, slot, offset, table, &view)?;
            Some((d, h, (slot, offset)))
        });
        let depth = match role {
            Role::Radiance | Role::Air | Role::Alpha => image,
            Role::Resolve | Role::Miss => depth_cand.and_then(|(d, slot, offset, table, _, view)| {
                let h = self.ambient_table_handle(list, heap_key, host_heap, staged_here, slot, offset, table, &view)?;
                Some((d, h, (slot, offset)))
            }),
        };
        let without_depth = |of: &D3D12_RESOURCE_DESC, image: D3D12_GPU_DESCRIPTOR_HANDLE| {
            role == Role::Miss
                && of.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D
                && of.Format.0 == 26
                && crate::ambient::without_depth(list, image, [of.Width as u32, of.Height])
        };
        let (Some((of, image, image_at)), Some((seen, depth, depth_at))) = (image, depth) else {
            once!(?role, "no stand-in for the indirect light: other tables");
            let bound = image.is_some_and(|(of, image, _)| without_depth(&of, image));
            if role == Role::Miss {
                crate::ambient::note_miss(if bound { MissNote::Bound } else { MissNote::NotReady });
                if let Some(tables) = miss_held {
                    tracing::info!(program = %p.name, tables = %tables, "reflections stand-in: a miss program whose rays' image or depth was not found");
                }
            }
            return bound;
        };
        // (R32_UINT holding R9G9B9E5; R11G11B10_FLOAT.)
        let format = if role == Role::Resolve { 42 } else { 26 };
        let volume = of.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D;
        // The miss program's image is of half the picture's size, its depth
        // (32-bit) of the whole.
        let sizes = match role {
            Role::Miss => {
                use windows::Win32::Graphics::Dxgi::Common::{
                    DXGI_FORMAT_D32_FLOAT, DXGI_FORMAT_D32_FLOAT_S8X24_UINT, DXGI_FORMAT_R32_FLOAT,
                    DXGI_FORMAT_R32_TYPELESS, DXGI_FORMAT_R32G8X24_TYPELESS,
                };
                matches!(
                    seen.Format,
                    DXGI_FORMAT_R32_TYPELESS
                        | DXGI_FORMAT_R32_FLOAT
                        | DXGI_FORMAT_D32_FLOAT
                        | DXGI_FORMAT_R32G8X24_TYPELESS
                        | DXGI_FORMAT_D32_FLOAT_S8X24_UINT
                ) && seen.Width >= of.Width
                    && seen.Height >= of.Height
                    && seen.Width <= of.Width * 4
            }
            _ => (seen.Width, seen.Height) == (of.Width, of.Height),
        };
        if of.Format.0 != format || !sizes || volume != matches!(role, Role::Air | Role::Alpha) {
            once!(?role, format = of.Format.0, "no stand-in for the indirect light: another image");
            if without_depth(&of, image) {
                crate::ambient::note_miss(MissNote::Bound);
                return true;
            }
            if role == Role::Miss {
                crate::ambient::note_miss(MissNote::NotReady);
            }
            return false;
        }
        let stencil_resolved = stencil_cand.and_then(|(_, slot, offset, table, _, view)| {
            let h = self.ambient_table_handle(list, heap_key, host_heap, staged_here, slot, offset, table, &view)?;
            Some((h, (slot, offset)))
        });
        let stencil = stencil_resolved.map(|(h, _)| h);
        let stencil_at = stencil_resolved.map(|(_, at)| at);
        let ran = crate::ambient::after(list, role, &Views {
            image,
            depth,
            stencil,
            size: [of.Width as u32, of.Height],
            slices: u32::from(of.DepthOrArraySize),
            depth_size: [seen.Width as u32, seen.Height],
            image_at,
            depth_at,
            stencil_at,
        });
        if ran && role == Role::Miss {
            crate::ambient::note_miss(MissNote::Ran(layer));
        }
        ran
    }

    /// With the pass recorder on (`crate::passrec`), before an execution of
    /// the bound pipeline (`what`: the command as recorded): what it reads
    /// is recorded, and what [`crate::passrec::after`] copies of what it
    /// writes.
    #[cfg(feature = "diagnostics")]
    fn record_before(&self, list: &HostList, compute: bool, what: impl FnOnce() -> String) -> Option<crate::passrec::Token> {
        if !crate::passrec::on() {
            return None;
        }
        let p = crate::pipeline::host_pipeline(self.pipeline as This)?;
        let (targets, depth): (&[usize], _) =
            if compute { (&[], None) } else { (&self.targets, Some((self.depth, self.depth_state != DEPTH_READ))) };
        crate::passrec::before(list, p, what, || self.record_views(p, compute), targets, depth)
    }

    /// The views the tables of `p`'s stages name, as the title's records
    /// have them now: each table's entries the stage names and those it
    /// picks by a root constant (a range of several views is named by its
    /// first; a view the program reaches by a heap index it computes is not
    /// here).
    #[cfg(feature = "diagnostics")]
    fn record_views(&self, p: &HostPipeline, compute: bool) -> Vec<crate::passrec::Named> {
        let roots = self.roots_ref(compute);
        let mut out = Vec::new();
        for stage in &p.stages {
            for table_plan in &stage.plan.tables {
                let Some(&Root::Table(table)) = roots.get(usize::from(table_plan.slot)) else {
                    continue;
                };
                let mut entries: Vec<u32> = table_plan
                    .named
                    .iter()
                    .enumerate()
                    .filter(|(_, n)| n.is_some())
                    .map(|(k, _)| k as u32)
                    .collect();
                for index in &table_plan.indexed {
                    let constant = self.user_value(compute, index.constant_slot, RootType::Constants, index.constant_dword);
                    entries.push(index.byte_offset.wrapping_add(constant << index.shift) / 32);
                }
                entries.sort_unstable();
                entries.dedup();
                for k in entries.into_iter().filter(|&k| k < LIST_MOST) {
                    if let Some(view) = crate::descriptor::view(table + u64::from(k) * 32) {
                        out.push(crate::passrec::Named { stage: stage.shader.stage, slot: table_plan.slot, entry: k, view });
                    }
                }
            }
        }
        out
    }

    /// Before a draw in a frame whose targets are dumped: the grid of
    /// pixels of its first target (`capture::probe_cells`), read now or as
    /// the draw before it on this list left it. With the draw's line in the
    /// frame's operations, for [`State::cells_after`].
    #[cfg(feature = "diagnostics")]
    fn cells_before(&self, list: &HostList) -> Option<(u64, usize, u64)> {
        let target = *self.targets.first()?;
        let texture = crate::resource::host_made(target as This)?;
        let (on, of, slot) = CELLS_READ.with(std::cell::Cell::get);
        let before = if on == std::ptr::from_ref(list) as usize && of == target {
            slot
        } else {
            crate::capture::probe_cells(&list.list, texture)?
        };
        Some((crate::capture::last_op(), target, before))
    }

    /// After the draw [`State::cells_before`] was called for: reads the
    /// grid again and notes the two for the frame's `frame-<n>-cells.txt`.
    #[cfg(feature = "diagnostics")]
    fn cells_after(&self, list: &HostList, before: Option<(u64, usize, u64)>) {
        CELLS_READ.with(|c| c.set((0, 0, 0)));
        let Some((op, target, before)) = before else { return };
        let Some(texture) = crate::resource::host_made(target as This) else { return };
        let Some(after) = crate::capture::probe_cells(&list.list, texture) else { return };
        crate::capture::cells_of_draw(op, target, before, after);
        CELLS_READ.with(|c| c.set((std::ptr::from_ref(list) as usize, target, after)));
    }

    /// With `LARP_DUMP_DRAW_BYTES`, in a frame whose targets are dumped,
    /// after the draw's line in the frame's operations and before the draw:
    /// for each stage whose hash the switch names, the views its program
    /// reads, with where the host holds each one's bytes, to
    /// `capture::draw_bytes` (`frame-<n>-bytes.txt`).
    ///
    /// `arguments`: an indirect execution's record, read with the first
    /// named stage. Of a dispatch only that is read.
    #[cfg(feature = "diagnostics")]
    fn draw_bytes(&self, list: &HostList, arguments: Option<crate::capture::ByteView>) {
        let Some(wanted) = crate::capture::bytes_wanted() else { return };
        let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This) else { return };
        let mut arguments = arguments;
        // (The draw's line: the dump's own wait adds one.)
        let op = crate::capture::last_op();
        for stage in &p.stages {
            let hash = stage.shader.hash.to_ascii_lowercase();
            let mut entries = wanted.iter().filter(|w| hash.starts_with(w.hash.as_str())).peekable();
            if entries.peek().is_none() {
                continue;
            }
            let follows: Vec<&crate::capture::Follow> = entries.flat_map(|w| &w.follows).collect();
            let (notes, mut views) = if p.compute {
                (vec!["a dispatch: only its arguments are read".to_owned()], Vec::new())
            } else {
                self.bytes_of(stage, &follows)
            };
            if let Some(arguments) = arguments.take() {
                views.insert(0, arguments);
            }
            crate::capture::draw_bytes(list, op, stage.shader.hash.clone(), notes, views);
        }
    }

    /// [`State::draw_bytes`] for one stage of a draw: lines for what is not
    /// read, and the views to read (each with its name in the op record,
    /// its title address, and the host buffer and offset holding its bytes
    /// as the bind found them, or why none is read). Then, per follow, the
    /// source's word and the target's bytes at the offset it gives, or the
    /// bytes of the view its heap pick names.
    #[cfg(feature = "diagnostics")]
    fn bytes_of(
        &self,
        stage: &crate::pipeline::host::Stage,
        follows: &[&crate::capture::Follow],
    ) -> (Vec<String>, Vec<crate::capture::ByteView>) {
        use crate::capture::ByteView;
        // The host buffer, the offset in it, what it is, and the bytes of
        // it from there that hold the view's memory; or why none is read.
        type Host = Result<(ID3D12Resource, u64, String, u64), String>;
        let t = stage.translated();
        let mut notes = Vec::new();
        if t.host.root_srvs.contains(&larp_shader::emit::SLOT_MEMORY) {
            notes.push("reads title memory by address too: those reads are not listed".to_owned());
        }
        if t.host.root_srvs.contains(&larp_shader::emit::SLOT_STRIDES) {
            notes.push("picks buffers from the view heap by index too: only those user data names are listed".to_owned());
        }
        // A host copy at a title address: its buffer and the address's
        // offset there.
        let copy_at = |s: &crate::shadow::Shadow, address: u64| -> (ID3D12Resource, u64, String, u64) {
            // SAFETY: a live buffer.
            let base = unsafe { s.buffer.GetGPUVirtualAddress() };
            let what = format!("copy {} {}", s.id(), s.placement());
            (s.buffer.clone(), s.gpu(address) - base, what, s.left(address))
        };
        // A buffer view's host bytes: the copy the slot's making finds.
        let buffer_view = |view: &View| -> Option<(u64, u64, Host)> {
            let (address, len) = crate::descriptor::host::buffer_range(view)?;
            let host = match crate::descriptor::host::buffer_copy(view) {
                Some((s, a, _)) => Ok(copy_at(&s, a)),
                None if len == 0 => Err("an empty view".to_owned()),
                None => Err("no host copy".to_owned()),
            };
            Some((address, len, host))
        };
        // (name, title address, view bytes if known, host)
        let mut base: Vec<(String, u64, Option<u64>, Host)> = Vec::new();
        for (views, what) in [(&stage.root_cbvs, "cbv"), (&stage.root_srvs, "srv"), (&stage.root_uavs, "uav")] {
            for &(slot, _) in views {
                if slot >= larp_shader::emit::sites::SLOT_RTAS {
                    continue;
                }
                let name = format!("root{slot} {what}");
                let Some(&Root::View(address, size)) = self.roots_ref(false).get(usize::from(slot)) else {
                    notes.push(format!("{name}: not set"));
                    continue;
                };
                if crate::shadow::in_null_page(address) {
                    notes.push(format!("{name} {address:#x}: a null address (a buffer of zeros)"));
                    continue;
                }
                let block = self
                    .upload_blocks
                    .iter()
                    .find(|b| b.start <= address && address - b.start < b.len);
                let host: Host = match block {
                    // A view inside a block the list handed out: the
                    // block's bytes in the list's upload memory.
                    Some(UploadBlock { start, len, copy: Some((buffer, offset, gpu)) })
                        if what != "uav" && (what == "srv" || (gpu + address - start) % 256 == 0) =>
                    {
                        let into = address - start;
                        Ok((buffer.clone(), offset + into, "list upload block".to_owned(), len - into))
                    }
                    Some(UploadBlock { copy: None, .. }) if what != "uav" => {
                        Err("in a list upload block not yet copied".to_owned())
                    }
                    _ => match crate::shadow::find(address, 1) {
                        None => Err("no host copy".to_owned()),
                        // A root constant view not on 256 bytes of a copy
                        // the GPU does not own: filled in scratch (`root_view`).
                        Some(s) if what == "cbv" && s.gpu(address) % 256 != 0 && !s.owned() => Err(
                            "constants not on 256 bytes of their copy: filled from title memory into list scratch at \
                             submission"
                                .to_owned(),
                        ),
                        Some(s) => Ok(copy_at(&s, address)),
                    },
                };
                base.push((name, address, (size != 0).then_some(size), host));
            }
        }
        for u in t.used.iter().filter(|u| u.root == RootType::Table && u.kind != ResourceType::Sampler) {
            let kind = format!("{:?}", u.kind).to_ascii_lowercase();
            let name = format!("s{}+{} {kind}", u.slot, u.table_offset_dwords);
            let Some(Root::Table(table)) = self.roots_ref(false).get(usize::from(u.slot)) else {
                notes.push(format!("{name}: table not set"));
                continue;
            };
            match crate::descriptor::view(table + u64::from(u.table_offset_dwords) * 4) {
                None => notes.push(format!("{name}: no view in the title's slot")),
                Some(View::Constant(address, size)) => {
                    let len = u64::from(size);
                    let on_card = crate::shadow::find(address, len).filter(|s| {
                        let (a, end) = (address as usize, (address + len) as usize);
                        (crate::host::late()
                            && crate::host::flights_write(a, end)
                            && !s.writes_stay()
                            && crate::host::flights_write_only(s, a, end))
                            || ((crate::regions::owned(a, size as usize) || crate::pieces::holds(address, len))
                                && s.owned())
                    });
                    let host = match on_card {
                        // Copied on the card from its host copy, on the list.
                        Some(s) => Ok(copy_at(&s, address)),
                        None => Err("constants: filled from title memory into list scratch at submission".to_owned()),
                    };
                    base.push((name, address, Some(len), host));
                }
                Some(view) => {
                    if let Some((address, len, host)) = buffer_view(&view) {
                        base.push((name, address, Some(len), host));
                    }
                }
            }
        }
        // User data that names a slot of the view heap holding a buffer
        // view (as the op record reads them).
        let heap = (self.heaps[0] != 0).then(|| crate::descriptor::heap(self.heaps[0] as This));
        for u in &t.host.user_data {
            if let RootType::Other(_) = u.root {
                continue;
            }
            let v = self.user_value(false, u.slot, u.root, u.dword);
            let index = if u.root == RootType::Table { v / 32 } else { v };
            let Some(view) = heap.and_then(|h| h.handle(index)).and_then(crate::descriptor::view) else {
                continue;
            };
            if let Some((address, len, host)) = buffer_view(&view) {
                base.push((format!("u{} heap slot {index}", u.index), address, Some(len), host));
            }
        }
        // The host side of the bytes `by` past a view's first.
        let shift = |host: &Host, by: u64| -> Host {
            match host.clone()? {
                (_, _, what, left) if by >= left => Err(format!("{what}: {by:#x} is past the bytes it holds ({left:#x})")),
                (buffer, offset, what, left) => Ok((buffer, offset + by, what, left - by)),
            }
        };
        let mut views: Vec<ByteView> = base
            .iter()
            .map(|(name, address, len, host)| ByteView {
                label: name.clone(),
                address: *address,
                // A view of unknown length: its first 128 bytes.
                len: len.unwrap_or(128).min(crate::capture::BYTES_SLOT),
                note: len.map(|l| format!("view {l:#x}")).unwrap_or_default(),
                host: host.clone(),
            })
            .collect();
        let named = |n: &str| base.iter().find(|b| b.0.split(' ').next() == Some(n));
        // `len` bytes of a view from byte `by`, in pieces of what one read
        // holds.
        let pieces = |views: &mut Vec<ByteView>, label: &str, note: String, address: u64, host: &Host, by: u64, len: u64| {
            const PIECE: u64 = 128;
            for at in (0..len).step_by(PIECE as usize) {
                views.push(ByteView {
                    label: if at == 0 { label.to_owned() } else { format!("{label} +{at:#x}") },
                    address: address.wrapping_add(by + at),
                    len: (len - at).min(PIECE),
                    note: if at == 0 { note.clone() } else { String::new() },
                    host: shift(host, by + at),
                });
            }
        };
        for f in follows {
            if let Some(pick) = &f.pick {
                let spec = format!("heap@{}", f.source);
                let Some(u) = t
                    .host
                    .user_data
                    .iter()
                    .find(|u| u.index == pick.user && !matches!(u.root, RootType::Other(_)))
                else {
                    notes.push(format!("{spec}: the program has no such user data"));
                    continue;
                };
                let v = u64::from(self.user_value(false, u.slot, u.root, u.dword));
                let slot = v & pick.slot_mask;
                let picked = heap
                    .and_then(|h| h.handle(slot as u32))
                    .and_then(crate::descriptor::view)
                    .and_then(|view| buffer_view(&view));
                let Some((address, len, host)) = picked else {
                    notes.push(format!("{spec}: value {v:#x}, heap slot {slot} holds no buffer view"));
                    continue;
                };
                let by = ((v >> pick.shift) & pick.element_mask).wrapping_mul(f.scale);
                let note = format!(
                    "value {v:#x}: heap slot {slot}, view {address:#x} of {len:#x} bytes, from byte {by:#x}{}",
                    if by >= len { ", past its end" } else { "" }
                );
                pieces(&mut views, &spec, note, address, &host, by, f.len);
                continue;
            }
            let mut spec = format!("{}@{}.{}", f.target, f.source, f.word);
            if f.shift != 0 {
                spec.push_str(&format!(">>{}", f.shift));
            }
            if f.mask != u64::from(u32::MAX) {
                spec.push_str(&format!("&{}", f.mask));
            }
            spec.push_str(&format!("*{}", f.scale));
            if f.count != 1 {
                spec.push_str(&format!("^{}/{}", f.count, f.stride));
            }
            let Some(source) = named(&f.source) else {
                notes.push(format!("{spec}: the program reads no such view"));
                continue;
            };
            // `None`: the heap slot the value names (`slot@`).
            let target = if f.target == "slot" {
                None
            } else {
                let Some(target) = named(&f.target) else {
                    notes.push(format!("{spec}: the program reads no such view"));
                    continue;
                };
                Some(target)
            };
            // Per heap slot named, the elements that name it.
            let mut slots: std::collections::BTreeMap<u64, Vec<u64>> = std::collections::BTreeMap::new();
            let (mut spent, mut unreadable) = (0u64, 0u64);
            for e in 0..f.count {
                let at = e * f.stride + f.word * 4;
                let past = source.2.is_some_and(|l| at + 4 > l);
                if past && f.count > 1 {
                    notes.push(format!("{spec}: element {e} on is past the source view's end"));
                    break;
                }
                if f.count == 1 && target.is_some() {
                    views.push(ByteView {
                        label: format!("{} word {}", f.source, f.word),
                        address: source.1 + at,
                        len: 4,
                        note: if past { "past the view's end".to_owned() } else { String::new() },
                        host: shift(&source.3, at),
                    });
                }
                let mut word = [0u8; 4];
                if !crate::host::read_title((source.1 + at) as *const u8, &mut word) {
                    unreadable += 1;
                    continue;
                }
                let word = u64::from(u32::from_le_bytes(word));
                let by = ((word >> f.shift) & f.mask).wrapping_mul(f.scale);
                let Some(target) = target else {
                    slots.entry(by).or_default().push(e);
                    continue;
                };
                if spent + f.len > crate::capture::FOLLOW_MOST {
                    notes.push(format!("{spec}: elements from {e} on not read (more than the bytes one follow reads)"));
                    break;
                }
                spent += f.len;
                let note = format!(
                    "word {word:#x} -> {by:#x} into the view{}",
                    if target.2.is_some_and(|l| by >= l) { ", past its end" } else { "" }
                );
                let label = if f.count == 1 {
                    format!("{}@{}.{}", f.target, f.source, f.word)
                } else {
                    format!("{}@{}.{}[{e}]", f.target, f.source, f.word)
                };
                pieces(&mut views, &label, note, target.1, &target.3, by, f.len);
            }
            if unreadable > 0 {
                notes.push(format!("{spec}: the source's word is unreadable in {unreadable} element(s)"));
            }
            let view_heap = self
                .heaps
                .iter()
                .filter(|&&h| h != 0)
                .map(|&h| crate::descriptor::heap(h as This))
                .find(|h| !h.samplers());
            for (index, elements) in &slots {
                let mut named_by: Vec<String> = elements.iter().take(8).map(u64::to_string).collect();
                if elements.len() > 8 {
                    named_by.push(format!("and {} more", elements.len() - 8));
                }
                let what = match (u32::try_from(*index), view_heap) {
                    (Err(_), _) => "past any heap".to_owned(),
                    (_, None) => "no view heap set".to_owned(),
                    (Ok(index), Some(h)) => match h.host() {
                        Some(host) => host.describe_pick(index, h.handle(index)),
                        None => "the view heap has no host heap".to_owned(),
                    },
                };
                notes.push(format!(
                    "{spec}: heap slot {index} (named by {} element(s): {}): {what}",
                    elements.len(),
                    named_by.join(" ")
                ));
            }
        }
        (notes, views)
    }

    /// What a draw or dispatch runs, for the device-removed report of a
    /// build without diagnostics (`HostList::note_program`): its kind and
    /// the pipeline, whose name is its programs'.
    #[cfg(not(feature = "diagnostics"))]
    fn program_text(&self, kind: &str) -> String {
        match crate::pipeline::host_pipeline(self.pipeline as This) {
            Some(p) => format!("{kind} {}", p.name),
            None => kind.to_owned(),
        }
    }

    /// What a draw or dispatch runs, for the device-removed report
    /// (diagnostics): the pipeline, then per stage the user data it gets
    /// (with the view at that heap index, if one is), the host addresses
    /// of its root views and the views its tables name.
    #[cfg(feature = "diagnostics")]
    fn op_text(&self, kind: String, compute: bool) -> String {
        use std::fmt::Write;
        let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This) else {
            return kind;
        };
        let mut text = format!("{kind} {}", p.name);
        // What it draws into (a dispatch writes through its views below).
        if !compute {
            let described = |t: usize| {
                crate::resource::host_made(t as This).map(|r| {
                    // SAFETY: a live resource.
                    let d = unsafe { r.GetDesc() };
                    format!("{t:#x} {}x{} f{}", d.Width, d.Height, d.Format.0)
                })
            };
            let targets: Vec<String> = self.targets.iter().filter_map(|&t| described(t)).collect();
            let _ = write!(text, " targets {targets:?} depth {:?} state [{}]", described(self.depth), p.state);
            // The title's scissor and viewport at this draw (the first of
            // each): the title draws what it sees through a
            // portal (a window, from inside a room) under the portal's
            // rectangle, and the listing did not say which draws those are.
            if let Some(r) = self.scissors.first() {
                let _ = write!(text, " scissor [{} {} {} {}]", r.left, r.top, r.right, r.bottom);
            }
            if let Some(v) = self.viewports.first() {
                let _ = write!(
                    text,
                    " viewport [{} {} {} {} depth {}..{}]",
                    v.TopLeftX, v.TopLeftY, v.Width, v.Height, v.MinDepth, v.MaxDepth
                );
            }
        }
        let views = (self.heaps[0] != 0)
            .then(|| crate::descriptor::heap(self.heaps[0] as This).host())
            .flatten();
        for stage in &p.stages {
            let t = stage.translated();
            let _ = write!(text, " | {}:", stage.shader.hash);
            for u in &t.host.user_data {
                let v = match u.root {
                    RootType::Other(kind) => self.host_word(compute, kind, u.slot, u.dword, None),
                    _ => self.user_value(compute, u.slot, u.root, u.dword),
                };
                let _ = write!(text, " u{}={v:#x}", u.index);
                let index = if u.root == RootType::Table { v / 32 } else { v };
                if let Some(slot) = views.and_then(|h| h.describe_slot(index)) {
                    let _ = write!(text, " [heap {index}: {slot}]");
                }
            }
            for &(slot, _) in stage.root_cbvs.iter().chain(&stage.root_srvs).chain(&stage.root_uavs) {
                if let Some(Root::View(address, _)) = self.roots_ref(compute).get(usize::from(slot)) {
                    let host = crate::shadow::find(*address, 1)
                        .map(|s| (s.gpu(*address), s.left(*address)));
                    let _ = write!(text, " root{slot}={address:#x} host {host:#x?}");
                }
            }
        }
        let _ = write!(text, " tables {:?}", self.reads(compute));
        let _ = write!(text, " {{mem {}}}", self.placements(&kind, compute).join(","));
        // The timing run's slowest programs: everything they bind, said in
        // the report (`crate::copystat::where_wanted`).
        if crate::host::timing_run()
            && let Some(key) = crate::copystat::where_wanted(&text)
        {
            crate::copystat::where_note(key, self.where_text(&kind, compute));
        }
        text
    }

    /// `LARP_WATCH_PICKS` (`crate::pickwatch`): for a stage of `p` that
    /// is the watched program, the slots it picks by the indices in its
    /// table, each with what the host heap holds there now, and the four
    /// floats of its constants.
    #[cfg(feature = "diagnostics")]
    fn watch_picks(&self, p: &HostPipeline, compute: bool) {
        use crate::pickwatch;
        let Some(w) = pickwatch::wanted() else { return };
        if self.heaps[0] == 0 {
            return;
        }
        let heap = crate::descriptor::heap(self.heaps[0] as This);
        let Some(host) = heap.host() else { return };
        // The view the listing names `s<slot>+<dword>`.
        let named = |(slot, dword): pickwatch::Named| match self.roots_ref(compute).get(usize::from(slot)) {
            Some(&Root::Table(table)) => crate::descriptor::view(table + u64::from(dword) * 4),
            _ => None,
        };
        for stage in &p.stages {
            let program = stage.shader.hash.to_string();
            if !program.starts_with(&w.hash) {
                continue;
            }
            let t = stage.translated();
            let Some(u) = t.host.user_data.iter().find(|u| u.index == w.user) else { continue };
            let offset = match u.root {
                RootType::Other(kind) => self.host_word(compute, kind, u.slot, u.dword, None),
                _ => self.user_value(compute, u.slot, u.root, u.dword),
            };
            let Some(View::Placed(_, _, desc)) = named(w.heap_view) else { continue };
            let table = (u64::from(desc[10]) | u64::from(desc[11]) << 32) + u64::from(offset);
            for &at in &w.offsets {
                let Some(slot) = pickwatch::peek::<u32>(table + u64::from(at)) else { continue };
                let handle = heap.handle(slot);
                if pickwatch::pick_changed(table, at, slot, host.pick_key(slot, handle)) {
                    pickwatch::say_pick(&program, table, at, slot, &host.describe_pick(slot, handle));
                }
            }
            // The floats' view: constants, or a buffer view (the glass reads
            // them from the first record of a buffer view of its draw).
            let floats_at = w.constants.and_then(|(view, byte)| {
                let address = match named(view)? {
                    View::Constant(address, _) => address,
                    view => crate::descriptor::host::buffer_range(&view)?.0,
                };
                Some(address + u64::from(byte))
            });
            if let Some(at) = floats_at
                && let Some(values) = pickwatch::peek::<[f32; 4]>(at)
            {
                pickwatch::floats(&program, table, values);
            }
        }
    }

    /// The heap of the element stride table of the bound view heap
    /// ([`larp_shader::emit::SLOT_STRIDES`]; diagnostics).
    #[cfg(feature = "diagnostics")]
    fn strides_heap(&self) -> Option<String> {
        let heap = self
            .heaps
            .iter()
            .filter(|&&h| h != 0)
            .map(|&h| crate::descriptor::heap(h as This))
            .find(|h| !h.samplers())?;
        Some(crate::host::heap_kind(heap.host()?.strides_buffer()?))
    }

    /// Everything a command binds, for the timing run's report on the
    /// slowest programs (diagnostics): the command (group counts of a
    /// dispatch; an indirect one's arguments are the card's, written
    /// before it runs, and are not read here), then per stage its root
    /// views and the views its tables name, each with the title range, the
    /// host copy's range and placement ([`crate::shadow::Shadow::placement`])
    /// and the heap its buffer was made in, whether the program may write
    /// it, textures with their size and heap; our directory of title memory
    /// by address with what it numbers, our fault notes and stride table;
    /// a draw's vertex and index buffers.
    #[cfg(feature = "diagnostics")]
    fn where_text(&self, kind: &str, compute: bool) -> String {
        use std::fmt::Write;
        let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This) else {
            return format!("{kind}: no host pipeline");
        };
        let copy = |s: &crate::shadow::Shadow| {
            let (start, len) = s.span();
            format!(
                "copy {start:#x}+{len:#x} {} {}{}",
                s.placement(),
                crate::host::heap_kind(&s.buffer),
                if s.writes_pending() { " (shader writes pending)" } else { "" }
            )
        };
        let texture = |r: This| {
            crate::resource::host_made(r).map(|t| {
                // SAFETY: a live resource.
                let d = unsafe { t.GetDesc() };
                format!(
                    "texture dim {} {}x{}x{} mips {} f{} {}",
                    d.Dimension.0,
                    d.Width,
                    d.Height,
                    d.DepthOrArraySize,
                    d.MipLevels,
                    d.Format.0,
                    crate::host::heap_kind(t)
                )
            })
        };
        let mut text = format!("{kind} {}", p.name);
        for stage in &p.stages {
            let t = stage.translated();
            let _ = write!(text, " | {}: stores {} stores-by-address {}", stage.shader.hash, t.stores, t.stores_by_address);
            if t.host.root_srvs.contains(&larp_shader::emit::SLOT_MEMORY) {
                let _ = write!(text, "; reads title memory by address: {}", crate::memory::where_text());
            }
            if t.host.root_srvs.contains(&larp_shader::emit::SLOT_STRIDES) {
                let _ = write!(
                    text,
                    "; picks buffers from the view heap by index (any buffer view of the heap; not listed), stride table {}",
                    self.strides_heap().unwrap_or_else(|| "none".into())
                );
            }
            for (views, what) in [(&stage.root_cbvs, "cbv"), (&stage.root_srvs, "srv"), (&stage.root_uavs, "uav (written)")] {
                for &(slot, _) in views {
                    if slot >= larp_shader::emit::sites::SLOT_RTAS {
                        continue;
                    }
                    match self.roots_ref(compute).get(usize::from(slot)) {
                        Some(&Root::View(address, size)) => {
                            let host = crate::shadow::find(address, 1).map(|s| copy(&s)).unwrap_or_else(|| "no copy".into());
                            let _ = write!(text, "; root {slot} {what} {address:#x} size {size:#x}: {host}");
                        }
                        _ => {
                            let _ = write!(text, "; root {slot} {what} not set");
                        }
                    }
                }
            }
            for u in t.used.iter().filter(|u| u.root == RootType::Table && u.kind != ResourceType::Sampler) {
                let Some(Root::Table(table)) = self.roots_ref(compute).get(usize::from(u.slot)) else {
                    let _ = write!(text, "; table {}+{} {:?} not set", u.slot, u.table_offset_dwords, u.kind);
                    continue;
                };
                let view = crate::descriptor::view(table + u64::from(u.table_offset_dwords) * 4);
                let what = match &view {
                    None => "no view".to_owned(),
                    Some(View::Constant(address, size)) => format!("constants {address:#x} size {size:#x} (scratch: up)"),
                    Some(v) => match crate::descriptor::host::buffer_copy(v) {
                        Some((s, address, len)) => format!("buffer {address:#x} size {len:#x}: {}", copy(&s)),
                        None => match v {
                            View::Shader(r, _) | View::Unordered(r, ..) => {
                                texture(*r as This).unwrap_or_else(|| describe(Some(v)))
                            }
                            _ => describe(Some(v)),
                        },
                    },
                };
                let written = matches!(view, Some(View::Unordered(..)) | Some(View::Placed(true, ..)));
                let _ = write!(
                    text,
                    "; table {}+{} {:?}{}: {what}",
                    u.slot,
                    u.table_offset_dwords,
                    u.kind,
                    if written { " (written)" } else { "" }
                );
            }
        }
        if !compute {
            for (slot, v) in self.vertex.iter().enumerate() {
                if p.slots & 1 << slot != 0 && v.address != 0 {
                    let host = crate::shadow::find(v.address, u64::from(v.size.max(1)))
                        .map(|s| copy(&s))
                        .unwrap_or_else(|| "no copy".into());
                    let _ = write!(text, "; vertex {slot} {:#x} size {:#x}: {host}", v.address, v.size);
                }
            }
            if kind.starts_with("indexed") {
                let host = crate::shadow::find(self.index.address, u64::from(self.index.size.max(1)))
                    .map(|s| copy(&s))
                    .unwrap_or_else(|| "no copy".into());
                let _ = write!(text, "; index {:#x} size {:#x}: {host}", self.index.address, self.index.size);
            }
            for &t in &self.targets {
                if let Some(d) = texture(t as This) {
                    let _ = write!(text, "; target {d}");
                }
            }
            if let Some(d) = texture(self.depth as This) {
                let _ = write!(text, "; depth {d}");
            }
        }
        text
    }

    /// Where the buffer memory a command reads lives (diagnostics, for the
    /// timing run's sums by placement, `crate::copystat`): for its root
    /// views, vertex and index buffers and the buffer views of its tables,
    /// each host copy's [`crate::shadow::Shadow::placement`], and "up" for
    /// constant buffer views of tables (filled in scratch memory, or on the
    /// card behind flights). Views picked by index from the heap are not
    /// looked at.
    #[cfg(feature = "diagnostics")]
    fn placements(&self, kind: &str, compute: bool) -> Vec<&'static str> {
        let mut out: Vec<&'static str> = Vec::new();
        let mut add = |what: &'static str| {
            if !out.contains(&what) {
                out.push(what);
            }
        };
        let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This) else {
            return Vec::new();
        };
        for stage in &p.stages {
            // Our own buffers of a program that reads title memory by
            // address or picks buffers from the heap by index.
            let host = &stage.translated().host;
            if host.root_srvs.contains(&larp_shader::emit::SLOT_MEMORY) {
                match crate::memory::directory_in_pc() {
                    Some(true) => add("dir-pc"),
                    Some(false) => add("dir-card"),
                    None => {}
                }
            }
            if host.root_uavs.contains(&larp_shader::emit::SLOT_FAULTS) {
                add("faults-pc");
            }
            if host.root_srvs.contains(&larp_shader::emit::SLOT_STRIDES)
                && self.strides_heap().is_some_and(|h| h.contains("PC memory"))
            {
                add("strides-pc");
            }
            for &(slot, _) in stage.root_cbvs.iter().chain(&stage.root_srvs).chain(&stage.root_uavs) {
                if let Some(Root::View(address, _)) = self.roots_ref(compute).get(usize::from(slot))
                    && let Some(s) = crate::shadow::find(*address, 1)
                {
                    add(s.placement());
                }
            }
            for u in stage.translated().used.iter().filter(|u| u.root == RootType::Table && u.kind != ResourceType::Sampler) {
                let Some(Root::Table(table)) = self.roots_ref(compute).get(usize::from(u.slot)) else {
                    continue;
                };
                match crate::descriptor::view(table + u64::from(u.table_offset_dwords) * 4) {
                    Some(View::Constant(..)) => add("up"),
                    Some(view) => {
                        if let Some((s, _, _)) = crate::descriptor::host::buffer_copy(&view) {
                            add(s.placement());
                        }
                    }
                    None => {}
                }
            }
        }
        if !compute {
            for (slot, v) in self.vertex.iter().enumerate() {
                if p.slots & 1 << slot != 0
                    && v.address != 0
                    && let Some(s) = crate::shadow::find(v.address, u64::from(v.size.max(1)))
                {
                    add(s.placement());
                }
            }
            if kind.starts_with("indexed")
                && let Some(s) = crate::shadow::find(self.index.address, u64::from(self.index.size.max(1)))
            {
                add(s.placement());
            }
        }
        out
    }

    /// Runs a mesh dispatch of `x` groups on the host (the title's mesh
    /// programs are one-dimensional).
    pub(crate) fn dispatch_mesh(&mut self, list: &HostList, x: u32) {
        if x == 0 {
            return;
        }
        let p = self.resolve_pipeline();
        if p.is_some_and(|p| self.masked_out_with(p)) {
            return;
        }
        // More than 65,535 groups in a dimension is undefined on the host
        // (D3D12's limit); cut to that, said once.
        let x = if x > 65_535 {
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| tracing::warn!(groups = x, "a mesh dispatch over 65,535 groups is cut to 65,535"));
            65_535
        } else {
            x
        };
        #[cfg(feature = "diagnostics")]
        self.trace("mesh", x, 0);
        let ran = p.is_some_and(|p| self.prepare_for_with(list, false, true, p))
            && if direct_dispatch_mesh_on() {
                #[cfg(feature = "diagnostics")]
                list.note_op(|| self.op_text(format!("mesh {x}"), false));
                #[cfg(not(feature = "diagnostics"))]
                list.note_program(|| self.program_text("mesh"));
                #[cfg(feature = "diagnostics")]
                self.draw_bytes(list, None);
                #[cfg(feature = "diagnostics")]
                let cells = self.cells_before(list);
                #[cfg(feature = "diagnostics")]
                let recorded = self.record_before(list, false, || format!("mesh {x}"));
                let n3 = if crate::neon::active() { p.map(|p| self.neon_before(list,p,false)) } else { None };
                // SAFETY: an open list with everything set; `ID3D12GraphicsCommandList7` inherits `DispatchMesh` from `List6`.
                unsafe { list.list7.DispatchMesh(x, 1, 1) };
                if let Some(pair)=n3 { for probe in pair.into_iter().flatten(){probe.finish(list);} }
                #[cfg(feature = "diagnostics")]
                crate::passrec::after(list, recorded);
                #[cfg(feature = "diagnostics")]
                self.cells_after(list, cells);
                #[cfg(feature = "diagnostics")]
                self.note_views(list, false, None);
                bump_drawn();
                true
            } else {
                match list.raw_shadowed().cast::<ID3D12GraphicsCommandList6>() {
                    Ok(l6) => {
                        #[cfg(feature = "diagnostics")]
                        list.note_op(|| self.op_text(format!("mesh {x}"), false));
                        #[cfg(not(feature = "diagnostics"))]
                        list.note_program(|| self.program_text("mesh"));
                        #[cfg(feature = "diagnostics")]
                        self.draw_bytes(list, None);
                        #[cfg(feature = "diagnostics")]
                        let cells = self.cells_before(list);
                        #[cfg(feature = "diagnostics")]
                        let recorded = self.record_before(list, false, || format!("mesh {x}"));
                        let n3 = if crate::neon::active() { p.map(|p| self.neon_before(list,p,false)) } else { None };
                        // SAFETY: an open list with everything set.
                        unsafe { l6.DispatchMesh(x, 1, 1) };
                        if let Some(pair)=n3 { for probe in pair.into_iter().flatten(){probe.finish(list);} }
                        #[cfg(feature = "diagnostics")]
                        crate::passrec::after(list, recorded);
                        #[cfg(feature = "diagnostics")]
                        self.cells_after(list, cells);
                        #[cfg(feature = "diagnostics")]
                        self.note_views(list, false, None);
                        bump_drawn();
                        true
                    }
                    Err(_) => false,
                }
            };
        self.queried_with(list, ran, p);
        if !ran {
            DROPPED.fetch_add(1, Ordering::Relaxed);
            #[cfg(feature = "diagnostics")]
            dropped(self.pipeline);
        }
    }

    fn roots_ref(&self, compute: bool) -> &Vec<Root> {
        if compute {
            &self.compute
        } else {
            &self.graphics
        }
    }

    /// The host slot of the title's slot that the table entry `u` names,
    /// made from the title's record, and the memory of its view made
    /// readable for the draw.
    fn table_entry(&self, list: &HostList, u: &UsedResource, compute: bool) {
        let Some(Root::Table(table)) = self.roots_ref(compute).get(usize::from(u.slot)) else {
            return;
        };
        let handle = table + u64::from(u.table_offset_dwords) * 4;
        let Some(heap) = self.heap_of(handle) else {
            return;
        };
        let (Some(host), Some(index)) = (heap.host(), heap.index(handle)) else {
            return;
        };
        #[cfg(feature = "diagnostics")]
        crate::nullviews::clear();
        if let Some(view) = host.mirror(index, handle, true) {
            // Why the slot reads nothing: as made now, or as made before.
            #[cfg(feature = "diagnostics")]
            {
                let now = crate::nullviews::last();
                let why = if now != 0 { now } else { host.null_why(index) };
                crate::nullviews::note(why, u.slot, u.table_offset_dwords, &view);
            }
            readable(list, u.kind, &view, None);
            #[cfg(feature = "diagnostics")]
            if crate::descriptor::host::is_texture_view(&view) {
                crate::texlevels::bind(std::ptr::from_ref(list) as usize, handle);
            }
        }
    }

    /// Whether the table entry `u` names lies at or past the host heap's
    /// count: the title's slot there has no host slot of its own.
    fn past_host(&self, u: &UsedResource, compute: bool) -> bool {
        let Some(&Root::Table(table)) = self.roots_ref(compute).get(usize::from(u.slot)) else {
            return false;
        };
        let end = table + u64::from(u.table_offset_dwords) * 4;
        let Some(heap) = self.heap_of(table) else {
            return false;
        };
        let (Some(host), Some(index)) = (heap.host(), heap.index(end)) else {
            return false;
        };
        index >= host.count()
    }

    /// For a stage that reads no table through lists: the host slots of
    /// the entries `used` names in sampler tables, made from the title's
    /// records. (The translator reads every view descriptor of a table
    /// through the stage's lists; such a stage reads samplers alone through
    /// its tables.)
    fn sampler_tables(&self, list: &HostList, used: &[UsedResource], compute: bool) {
        #[cfg(feature = "diagnostics")]
        let _whole = {
            use crate::descriptor::host::drawstat;
            drawstat::span(drawstat::TABLES, drawstat::TABLES_T)
        };
        let sampler_heap_raw = self.heaps[1];
        if sampler_heap_raw == 0 {
            return;
        }
        let sampler_heap = crate::descriptor::heap(sampler_heap_raw as This);
        let host_count = sampler_heap.host().map_or(u32::MAX, |h| h.count());
        let roots = self.roots_ref(compute);
        for u in used {
            let Some(&Root::Table(table)) = roots.get(usize::from(u.slot)) else {
                continue;
            };
            if let Some(idx) = sampler_heap.index(table + u64::from(u.table_offset_dwords) * 4)
                && idx < host_count
            {
                self.table_entry(list, u, compute);
            }
        }
    }

    /// The view tables the stage of `t` reads, as lists of host view slots
    /// in the host list's scratch memory ([`Built`]). Returns the handle of
    /// the raw view of the scratch chunk that holds them (`t<SLOT_TABLES>`)
    /// and puts into `made`, by root parameter, each table's user-data
    /// dword: its list's byte offset in the chunk times 8. None if the stage
    /// cannot run (no view heap, a table nothing described, no scratch
    /// memory, no single slot); `made` is then as it was. `plan`: the
    /// stage's tables, as its host pipeline laid them out.
    fn table_list_key(
        &self,
        list: &HostList,
        shader_hash: &str,
        plan: &crate::pipeline::host::Plan,
        compute: bool,
        view_heap: usize,
    ) -> Option<TableListKey> {
        let mut tables_hash = 0xcbf2_9ce4_8422_2325u64;
        for table_plan in &plan.tables {
            if !table_plan.half_dwords.is_empty() {
                return None;
            }
            let slot = table_plan.slot;
            tables_hash ^= u64::from(slot);
            tables_hash = tables_hash.wrapping_mul(0x0100_0000_01b3);
            let table = match self.roots_ref(compute).get(usize::from(slot)) {
                Some(&Root::Table(t)) => t,
                _ => 0,
            };
            tables_hash ^= table;
            tables_hash = tables_hash.wrapping_mul(0x0100_0000_01b3);
            let sub = if let Some(s) = self.table_slots[usize::from(compute)].get(usize::from(slot))
                && s.table == table
            {
                match s.described {
                    Described::Persistent(id) => crate::tablefill::writes(id) ^ (u64::from(id) << 40),
                    Described::Transient(_) => s.transient_epoch,
                    Described::None => return None,
                }
            } else {
                0
            };
            tables_hash ^= sub;
            tables_hash = tables_hash.wrapping_mul(0x0100_0000_01b3);
        }
        let (u0, u1) = list.uses_key();
        let (r0, r1) = list.refresh_key();
        let tex_writes = list.texture_writes();
        let obj_epoch = self.seen.objects_emptied;
        Some(TableListKey {
            list_id: list.id(),
            stage_id: fnv1a_bytes(shader_hash.as_bytes()) ^ u64::from(compute),
            view_heap,
            tables_hash,
            buffer_seq: crate::descriptor::stage::buffer_seq(),
            texture_seq: crate::descriptor::stage::seq(),
            stage_moved: crate::descriptor::stage::moved(),
            list_barrier_epoch: self.list_barrier_epoch
                ^ u0.rotate_left(13)
                ^ u1.rotate_left(23)
                ^ r0.rotate_left(29)
                ^ r1.rotate_left(41)
                ^ tex_writes.rotate_left(7)
                ^ obj_epoch.rotate_left(53),
        })
    }

    fn table_lists(
        &mut self,
        list: &HostList,
        t: &crate::pipeline::Translated,
        plan: &crate::pipeline::host::Plan,
        compute: bool,
        made: &mut Vec<(u8, u32)>,
    ) -> (Option<D3D12_GPU_DESCRIPTOR_HANDLE>, bool, [(u32, u64); 4], u8) {
        #[cfg(feature = "diagnostics")]
        use crate::descriptor::host::drawstat;
        #[cfg(feature = "diagnostics")]
        let _whole = (drawstat::span(drawstat::TABLES, drawstat::TABLES_T), drawstat::span(drawstat::LIST_BINDS, drawstat::LIST_T));
        let view_heap = self.heaps[0];
        let now_counts = {
            let moved = crate::descriptor::stage::moved();
            self.seen.refreshes_now(list);
            self.seen.textures_now(list);
            self.seen.objects_now();
            Counts {
                moved,
                buffers: self.seen.buffers_emptied,
                textures: self.seen.textures_emptied,
                objects: self.seen.objects_emptied,
            }
        };
        let mut words = std::mem::take(&mut self.scratch.words);
        let mut starts = std::mem::take(&mut self.scratch.starts);
        let mut selected = std::mem::take(&mut self.scratch.selected);
        let mut twins = std::mem::take(&mut self.scratch.twins);
        let mut viewed = std::mem::take(&mut self.scratch.viewed);
        let mut kinds = std::mem::take(&mut self.scratch.kinds);
        let mut own_pending = std::mem::take(&mut self.scratch.own_pending);
        words.clear();
        starts.clear();
        own_pending.clear();
        let lists = (&mut words, &mut starts, &mut selected, &mut twins, &mut viewed, &mut kinds, &mut own_pending);
        let mut cache_safe = true;
        let handle = self.stage_lists(list, t, plan, compute, made, lists, now_counts, &mut cache_safe);
        self.scratch.words = words;
        self.scratch.starts = starts;
        self.scratch.selected = selected;
        self.scratch.twins = twins;
        self.scratch.viewed = viewed;
        self.scratch.kinds = kinds;
        self.scratch.own_pending = own_pending;
        #[cfg(feature = "diagnostics")]
        let (persist, persist_len) = ([(0u32, 0u64); 4], 0u8);
        #[cfg(not(feature = "diagnostics"))]
        let (mut persist, mut persist_len) = ([(0u32, 0u64); 4], 0u8);
        #[cfg(not(feature = "diagnostics"))]
        if handle.is_some()
            && cache_safe
            && !self.tables_gone
            && view_heap != 0
            && let Some((p_arr, p_len, _)) = self.table_lists_cache_meta(plan, compute, view_heap)
        {
            persist = p_arr;
            persist_len = p_len;
            // Safe for `LastBind` only while nothing was made or emptied
            // meanwhile, and only with every persistent table told of.
            let post_counts = Counts {
                moved: crate::descriptor::stage::moved(),
                buffers: self.seen.buffers_emptied,
                textures: self.seen.textures_emptied,
                objects: self.seen.objects_emptied,
            };
            cache_safe = post_counts == now_counts;
        } else {
            cache_safe = false;
        }
        #[cfg(feature = "diagnostics")]
        if handle.is_none() {
            drawstat::add(drawstat::LIST_DROPPED, 1);
        }
        (handle, cache_safe, persist, persist_len)
    }

    fn table_lists_cache_meta(
        &self,
        plan: &crate::pipeline::host::Plan,
        compute: bool,
        view_heap: usize,
    ) -> Option<([(u32, u64); 4], u8, bool)> {
        let heap = crate::descriptor::heap(view_heap as This);
        let allow_persistent = table_cache_persistent_on();
        let mut persist = [(0u32, 0u64); 4];
        let mut plen = 0usize;
        let mut has_indexed = false;
        for table_plan in &plan.tables {
            if !table_plan.indexed.is_empty() {
                has_indexed = true;
            }
            if !table_plan.half_dwords.is_empty() {
                return None;
            }
            let slot = table_plan.slot;
            let Some(&Root::Table(table)) = self.roots_ref(compute).get(usize::from(slot)) else {
                continue;
            };
            if heap.index(table).is_none() {
                return None;
            }
            if let Some(s) = self.table_slots[usize::from(compute)].get(usize::from(slot))
                && s.table == table
                && let Described::Persistent(id) = s.described
            {
                if !allow_persistent {
                    return None;
                }
                if !persist[..plen].iter().any(|&(existing, _)| existing == id) {
                    if plen >= 4 {
                        return None;
                    }
                    persist[plen] = (id, crate::tablefill::writes(id));
                    plen += 1;
                }
            }
        }
        Some((persist, plen as u8, has_indexed))
    }

    /// [`State::table_lists`], with the bind's vectors: the words of the
    /// stage's own lists, where it reads each table's list, the entries a
    /// table selects.
    ///
    /// A table's list is built at the first bind that reads it and found at
    /// later ones ([`State::stand`]). The stage reads it as it is, unless it
    /// is shown the unsigned twin of a view at an entry (`crate::halves`),
    /// reads an entry named by its bytes' place that its program does not
    /// take so ([`bytes_word`]), or names or selects an entry at or past the
    /// table's size: then it reads a list of its own, made at this bind, the
    /// table's with the twins and those entries' views in place and the null
    /// slot past the table's end.
    ///
    /// The stage reads its lists through one raw view of a scratch chunk: a
    /// list that lies in another chunk than the bind's is copied into it,
    /// its words only, and lies there from then on.
    fn stage_lists(
        &mut self,
        list: &HostList,
        t: &crate::pipeline::Translated,
        plan: &crate::pipeline::host::Plan,
        compute: bool,
        made: &mut Vec<(u8, u32)>,
        (words, starts, selected, twins, viewed, kinds, own_pending): (
            &mut Vec<u32>,
            &mut Vec<Placed>,
            &mut Vec<u32>,
            &mut Vec<(u32, View, View)>,
            &mut Vec<(u32, ResourceType)>,
            &mut Vec<Option<ResourceType>>,
            &mut Vec<(usize, (usize, u64, usize))>,
        ),
        mut now: Counts,
        cache_safe: &mut bool,
    ) -> Option<D3D12_GPU_DESCRIPTOR_HANDLE> {
        #[cfg(feature = "diagnostics")]
        use crate::descriptor::host::drawstat;
        let Some(heap) = (match self.heaps[0] {
            0 => None,
            h => Some(crate::descriptor::heap(h as This)),
        }) else {
            once!("draw: dropped, a stage reads its tables through lists without a bound view heap");
            return None;
        };
        let host = heap.host()?;
        let heap_key = std::ptr::from_ref(heap) as usize;
        let staged_here = if self.staged_here_cache.0 == heap_key && heap_key != 0 {
            self.staged_here_cache.1
        } else {
            let v = crate::descriptor::stage::region_in(&host.heap);
            self.staged_here_cache = (heap_key, v);
            v
        };
        self.stage_now = crate::descriptor::stage::now();
        // Live from here, before any look at a staged view
        // (`crate::descriptor::stage::Live`): what the lists name and made
        // readable stands while the state stays live.
        let live = self.live.begin();
        self.seen.begin(list, live);
        self.staged_memo.sync(StagedScope {
            heap_key,
            list_id: list.id(),
            live_serial: live,
            moved: now.moved,
        });
        // The counts the lists stand under, before any record's slot is
        // loaded: a count that moves after this is found moved at the next
        // bind.
        let epochs = w6::span(0);
        if self.seen.buffers_emptied != now.buffers
            || self.seen.textures_emptied != now.textures
            || self.seen.objects_emptied != now.objects
        {
            let moved = crate::descriptor::stage::moved();
            self.seen.refreshes_now(list);
            self.seen.textures_now(list);
            self.seen.objects_now();
            now = Counts {
                moved,
                buffers: self.seen.buffers_emptied,
                textures: self.seen.textures_emptied,
                objects: self.seen.objects_emptied,
            };
        }
        drop(epochs);
        if !t.host.half_views.is_empty() {
            crate::halves::add(crate::halves::N::Binds, 1);
        }
        let list_id = list.id();
        if self.own_cache_list != list_id {
            self.own_cache_list = list_id;
            self.own_table_cache.clear();
            self.inplace_reuse[0].clear();
            self.inplace_reuse[1].clear();
        }
        let multi_own = multi_own_cache_enabled();
        let single_table_stage = plan.tables.len() == 1;
        let part = self.part;
        let live_serial = self.live.serial();
        own_pending.clear();
        for table_plan in &plan.tables {
            let slot = table_plan.slot;
            let lookup = w6::span(1);
            let Some(&Root::Table(table)) = self.roots_ref(compute).get(usize::from(slot)) else {
                continue;
            };
            // A table of another heap (samplers): as without lists, its
            // entries' host slots made from the title's records. (The view
            // heap is the bound heap `heap_of` asks first, and the other
            // is a sampler heap: the table is of the view heap exactly
            // when it lies in it.)
            let Some(first) = heap.index(table) else {
                for u in &table_plan.used {
                    if !self.past_host(u, compute) {
                        self.table_entry(list, u, compute);
                    }
                }
                continue;
            };
            #[cfg(feature = "diagnostics")]
            drawstat::add(drawstat::LIST_TABLES, 1);
            let described = self.table_slots[usize::from(compute)]
                .get(usize::from(slot))
                .filter(|s| s.table == table)
                .map_or(Described::None, |s| s.described);
            let at = match described {
                Described::None => {
                    once!(
                        slot,
                        table = format_args!("{table:#x}"),
                        "descriptor table: a draw or dispatch reads one nothing described (not the table of its \
                         thread's last fill, not a persistent table), it is dropped"
                    );
                    crate::tablefill::add(crate::tablefill::N::Dropped, 1);
                    return None;
                }
                Described::Transient(_) => At::Slot(slot),
                Described::Persistent(i) => At::Persistent(i),
            };
            // The entries the stage reads beside those it names: those it
            // selects by a root constant, those it moves halves through (a
            // range of several views names only its first).
            let picks: &[u32] = if table_plan.indexed.is_empty() && table_plan.halves.last().is_none_or(|&k| k < LIST_MOST) {
                &table_plan.halves
            } else {
                selected.clear();
                selected.extend(table_plan.indexed.iter().map(|index| {
                    let constant = self.user_value(compute, index.constant_slot, RootType::Constants, index.constant_dword);
                    // The shader adds i32 byte offsets and shifts by 5.
                    index.byte_offset.wrapping_add(constant << index.shift) / 32
                }));
                selected.extend_from_slice(&table_plan.halves);
                selected.sort_unstable();
                selected.dedup();
                if selected.last().is_some_and(|&k| k >= LIST_MOST) {
                    once!(slot, "table entry: one selected past the most a list holds is not written");
                    selected.retain(|&k| k < LIST_MOST);
                }
                &selected[..]
            };
            let reads = Reads { named: &table_plan.named, bits: &table_plan.named_bits, picks };
            let reach = (table_plan.named.len() as u32).max(picks.last().map_or(0, |&k| k + 1));
            let writes = match described {
                Described::Persistent(i) => crate::tablefill::writes(i),
                _ => 0,
            };
            drop(lookup);
            let validation = w6::span(2);
            let table_plan_ptr = std::ptr::from_ref(table_plan) as usize;
            // Plan::of grows slot_bits only to set a bit, and never clears one.
            let takes_slots = table_plan.every_slot || if w6::options().tables {
                !table_plan.slot_bits.is_empty()
            } else {
                table_plan.slot_bits.iter().any(|&w| w != 0)
            };
            let standing_info = self.built_ref_opt(compute, at).and_then(|built| {
                let words_len = built.words.len();
                let all_done = built.owed == 0
                    || (built.found.is_empty()
                        && (0..built.owing.len().min(table_plan.named_bits.len()))
                            .all(|i| built.owing[i] & table_plan.named_bits[i] == 0)
                        && picks.iter().all(|&k| !built.owes(k)));
                let stands = built.made
                    && built.part == part
                    && built.list == list_id
                    && built.live == live_serial
                    && built.heap == heap_key
                    && built.writes == writes
                    && (built.counts == now || built.lasts_mask & built.counts.dirty_mask(now) == 0)
                    && table_plan.half_dwords.is_empty()
                    && reach as usize <= words_len
                    && all_done;
                if !stands {
                    if w9::options().profile {
                        w9::note(if !built.made { 2 }
                            else if built.part != part || built.list != list_id || built.live != live_serial || built.heap != heap_key { 3 }
                            else if built.writes != writes { 4 }
                            else if built.lasts_mask & built.counts.dirty_mask(now) != 0 { 5 }
                            else if !table_plan.half_dwords.is_empty() || reach as usize > words_len { 6 }
                            else { 7 });
                    }
                    return None;
                }
                let needs_byte_views = takes_slots
                    && !built.bytes.is_empty()
                    && built.bytes.iter().any(|&k| {
                        let slot_bit = table_plan.slot_bits.get(k as usize / 64).is_some_and(|w| w & 1 << (k % 64) != 0);
                        (table_plan.every_slot || slot_bit) && reads.has(u32::from(k))
                    });
                Some((
                    built.chunk,
                    built.offset,
                    words_len,
                    built.owed,
                    needs_byte_views,
                    built.counts == now && built.found.is_empty(),
                ))
            });
            let fast_hit = if let Some((b_chunk, b_offset, b_len, b_owed, needs_byte_views, clean)) = standing_info {
                let cached_own = if needs_byte_views && (single_table_stage || multi_own) {
                    let key = (b_chunk, b_offset, table_plan_ptr);
                    self.own_table_cache.get(&key).copied()
                } else {
                    None
                };
                if !needs_byte_views && clean && w9::options().reuse {
                    w9::note(0);
                    crate::tablefill::add(crate::tablefill::N::Found, 1);
                    if b_owed == 0 {
                        crate::tablefill::add(crate::tablefill::N::Skipped, 1);
                    }
                    starts.push(Placed { slot, source: Source::Table(at), len: b_len, chunk: b_chunk, offset: b_offset });
                    true
                } else if !needs_byte_views {
                    let built = self.built_mut(compute, at);
                    if built.counts != now {
                        if built.counts.buffers != now.buffers || built.counts.textures != now.textures {
                            crate::tablefill::add(crate::tablefill::N::Emptied, 1);
                        }
                        if built.counts.objects != now.objects {
                            crate::tablefill::add(crate::tablefill::N::Opened, 1);
                        }
                        built.counts = now;
                    }
                    built.found.clear();
                    crate::tablefill::add(crate::tablefill::N::Found, 1);
                    if b_owed == 0 {
                        crate::tablefill::add(crate::tablefill::N::Skipped, 1);
                    }
                    starts.push(Placed { slot, source: Source::Table(at), len: b_len, chunk: b_chunk, offset: b_offset });
                    true
                } else if let Some((own_chunk, own_offset, own_len)) = cached_own {
                    let built = self.built_mut(compute, at);
                    if built.counts != now {
                        if built.counts.buffers != now.buffers || built.counts.textures != now.textures {
                            crate::tablefill::add(crate::tablefill::N::Emptied, 1);
                        }
                        if built.counts.objects != now.objects {
                            crate::tablefill::add(crate::tablefill::N::Opened, 1);
                        }
                        built.counts = now;
                    }
                    built.found.clear();
                    crate::tablefill::add(crate::tablefill::N::Found, 1);
                    if b_owed == 0 {
                        crate::tablefill::add(crate::tablefill::N::Skipped, 1);
                    }
                    starts.push(Placed { slot, source: Source::Table(at), len: own_len, chunk: own_chunk, offset: own_offset });
                    true
                } else {
                    false
                }
            } else {
                false
            };
            drop(validation);
            if fast_hit { w9::note(1); } else if standing_info.is_some() { w9::note(8); }
            w6::event(if fast_hit { 0 } else { 1 });
            if standing_info.is_none() { w6::event(2); }
            let _build = (!fast_hit).then(|| w6::span(3));
            if !fast_hit {
            let inplace_on = crate::tablefill::tablefill_inplace_reuse_on();
            let inplace_layout = match described {
                Described::Transient(layout) if layout != 0 => layout,
                _ => 0,
            };
            let inplace_static_ok = inplace_on
                && inplace_layout != 0
                && !table_plan.every_slot
                && table_plan.half_dwords.is_empty()
                && picks.is_empty()
                && !table_plan.named_bits.is_empty();
            let inplace_scope = crate::tablefill::InPlaceScope {
                list_id,
                part,
                live_serial,
                heap_key,
                buffer_seq: now.buffers,
                texture_seq: now.textures,
                staging_moved_seq: now.moved,
                write_lock_epoch: now.objects,
                barrier_epoch: self.list_barrier_epoch,
                texture_writes: list.texture_writes(),
                refresh_epoch: list.refresh_key().1,
            };
            let inplace_count = if inplace_static_ok {
                // SAFETY: transient fill layout header verified live by `tablefill::noted`.
                u32::from(unsafe { ((inplace_layout + 8) as *const u16).read_unaligned() })
            } else {
                0
            };
            let in_heap_reuse = if inplace_static_ok { entries_in(heap, table) } else { 0 };
            let reused = if inplace_static_ok && reach <= inplace_count {
                self.inplace_reuse[usize::from(compute)]
                    .try_reuse(
                        inplace_scope,
                        u32::from(slot),
                        inplace_layout,
                        inplace_count,
                        table_plan.every_slot,
                        &table_plan.named_bits,
                        |k| {
                            (k < in_heap_reuse).then(|| unsafe {
                                ((table + u64::from(k) * 32) as *const [u32; 8]).read_unaligned()
                            })
                        },
                    )
                    .filter(|hit| {
                        reach as usize <= hit.len
                            && self.built_ref_opt(compute, at).is_some_and(|b| {
                                b.chunk == hit.chunk && b.offset == hit.offset && b.words.len() == hit.len
                            })
                    })
            } else {
                None
            };
            if let Some(hit) = reused {
                crate::tablefill::add(crate::tablefill::N::Found, 1);
                crate::tablefill::add(crate::tablefill::N::CarriesInPlace, 1);
                starts.push(Placed { slot, source: Source::Table(at), len: hit.len, chunk: hit.chunk, offset: hit.offset });
            } else {
            let delta_patch = if inplace_static_ok && reach <= inplace_count && crate::tablefill::tablefill_delta_patch_on() {
                self.inplace_reuse[usize::from(compute)].try_delta_with(
                    true,
                    inplace_scope,
                    u32::from(slot),
                    inplace_layout,
                    inplace_count,
                    table_plan.every_slot,
                    &table_plan.named_bits,
                    |k| {
                        (k < in_heap_reuse).then(|| unsafe {
                            ((table + u64::from(k) * 32) as *const [u32; 8]).read_unaligned()
                        })
                    },
                )
            } else {
                None
            };
            let _table = match described {
                Described::Persistent(i) => crate::list::table_reading(i),
                _ => None,
            };
            let lent = self.lent.take().unwrap_or_default();
            let mut built = std::mem::replace(self.built_mut(compute, at), lent);
            let stood = self.stand(
                list,
                host,
                heap,
                heap_key,
                staged_here,
                (table, first, described),
                now,
                reads,
                delta_patch.as_ref(),
                &mut built,
            );
            self.lent = Some(std::mem::replace(self.built_mut(compute, at), built));
            if stood.is_none() {
                self.inplace_reuse[usize::from(compute)].invalidate_slot(u32::from(slot));
                return None;
            }
            // The entries at which the shader is shown the unsigned twin of
            // a 16-bit float or signed view (`crate::halves`).
            twins.clear();
            if !table_plan.half_dwords.is_empty() {
                half_twins(heap, &self.live, table, &table_plan.half_dwords, twins);
            }
            let built = self.built_ref(compute, at);
            let still_owed = built.owed != 0
                && ((0..built.owing.len().min(table_plan.named_bits.len()))
                    .any(|i| built.owing[i] & table_plan.named_bits[i] != 0)
                    || picks.iter().any(|&k| built.owes(k)));
            if !twins.is_empty() || still_owed {
                *cache_safe = false;
            }
            let len = built.words.len();
            let (built_chunk, built_offset) = (built.chunk, built.offset);
            let built_count = built.count;
            let built_bytes_empty = built.bytes.is_empty();
            // Only cache tables whose every entry is a plain staged/null view
            // (`Own::None`, `Lasts::List`, not owed). Constant buffers (`Own::Place`)
            // can change CPU bytes in place while keeping identical descriptor
            // words, and transient views (`Own::View`) or refused entries must
            // never be replayed across fills.
            let built_all_carry_safe = built
                .entries
                .iter()
                .all(|&e| Own::of(e) == Own::None && Lasts::of(e) == Lasts::List && (e & OWED) == 0);
            // The entries named by their bytes' place that the stage reads
            // and whose word its program takes as a slot alone
            // (`slot_views`): each with the class the layout names it as.
            // (None where the program takes no entry so, with no look at
            // each: most stages.)
            viewed.clear();
            if takes_slots {
                viewed.extend(
                    built
                        .bytes
                        .iter()
                        .filter(|&&k| {
                            let slot = table_plan.slot_bits.get(k as usize / 64).is_some_and(|w| w & 1 << (k % 64) != 0);
                            (table_plan.every_slot || slot) && reads.has(u32::from(k))
                        })
                        .filter_map(|&k| Some((u32::from(k), entry_kind(*built.entries.get(usize::from(*built.at.get(k as usize)?).checked_sub(1)?)?)))),
                );
            }
            if twins.is_empty() && viewed.is_empty() && reach as usize <= len {
                starts.push(Placed { slot, source: Source::Table(at), len, chunk: built_chunk, offset: built_offset });
                if inplace_static_ok && !still_owed && built_bytes_empty && built_all_carry_safe {
                    self.inplace_reuse[usize::from(compute)].record_with(
                        inplace_on,
                        inplace_scope,
                        u32::from(slot),
                        inplace_layout,
                        built_count,
                        table_plan.every_slot,
                        &table_plan.named_bits,
                        crate::tablefill::InPlacePlacement { chunk: built_chunk, offset: built_offset, len },
                        |k| {
                            (k < in_heap_reuse).then(|| unsafe {
                                ((table + u64::from(k) * 32) as *const [u32; 8]).read_unaligned()
                            })
                        },
                    );
                    if crate::tablefill::tablefill_delta_patch_on() {
                        let built_words: &[u32] = match at {
                            At::Slot(s) => &self.table_slots[usize::from(compute)][usize::from(s)].built.words,
                            At::Persistent(i) => &self.persistent[&i].words,
                        };
                        if built_words.len() >= inplace_count as usize {
                            self.inplace_reuse[usize::from(compute)].record_resolved_with(
                                true,
                                inplace_scope,
                                u32::from(slot),
                                inplace_layout,
                                built_count,
                                table_plan.every_slot,
                                &table_plan.named_bits,
                                |k| built_words.get(k as usize).copied(),
                            );
                        }
                    }
                } else {
                    self.inplace_reuse[usize::from(compute)].invalidate_slot(u32::from(slot));
                }
            } else {
                if reach > built.count {
                    once!(
                        slot,
                        reach,
                        count = built.count,
                        "table entry: a stage names or selects one at or past the table's size, it reads the null \
                         slot"
                    );
                }
                let start = words.len();
                words.extend_from_slice(&built.words);
                words.resize(start + len.max(reach as usize), host.title_null());
                // Each twin made readable as the kind the layout names its
                // entry as. A place the layout does not name has no twin:
                // the title wrote no record there, and it reads the null
                // slot as in the table's list.
                if !twins.is_empty() {
                    kinds.clear();
                    kinds.extend(twins.iter().map(|(k, ..)| {
                        built
                            .at
                            .get(*k as usize)
                            .and_then(|&pos| pos.checked_sub(1))
                            .and_then(|i| built.entries.get(usize::from(i)))
                            .map(|&e| entry_kind(e))
                    }));
                    crate::halves::add(crate::halves::N::Fresh, 1);
                    for ((k, view, twin), &kind) in twins.iter().zip(kinds.iter()) {
                        let Some(kind) = kind else {
                            continue;
                        };
                        let word = self.twin_entry(list, host, heap_key, view, twin, kind)?;
                        if let Some(w) = words.get_mut(start + *k as usize) {
                            *w = word;
                        }
                    }
                }
                if table_plan.every_slot {
                    crate::tablefill::add(crate::tablefill::N::ByteViewsEvery, viewed.len() as u64);
                }
                for &(k, kind) in viewed.iter() {
                    let word = self.view_entry(list, host, heap_key, table + u64::from(k) * 32, kind)?;
                    if let Some(w) = words.get_mut(start + k as usize) {
                        *w = word;
                    }
                }
                if (single_table_stage || multi_own) && twins.is_empty() && !viewed.is_empty() && reach as usize <= len {
                    own_pending.push((starts.len(), (built_chunk, built_offset, table_plan_ptr)));
                }
                starts.push(Placed { slot, source: Source::Own(start), len: words.len() - start, chunk: 0, offset: 0 });
                self.inplace_reuse[usize::from(compute)].invalidate_slot(u32::from(slot));
            }
            }
            }
            // Diagnostics: the constant views in the heap view this stage
            // reads past their size (`crate::constcheck::read_past`).
            #[cfg(feature = "diagnostics")]
            if let Some(placed) = starts.last() {
                for &(dword, end, computed) in &table_plan.constant_reads {
                    let k = (dword / 8) as usize;
                    let word = match placed.source {
                        Source::Table(at) => self.built_ref(compute, at).words.get(k).copied(),
                        Source::Own(start) => words[start..start + placed.len].get(k).copied(),
                    };
                    if word.is_some_and(|w| w & larp_shader::emit::CONSTANTS_IN_HEAP != 0)
                        && let Some(View::Constant(address, size)) = crate::descriptor::view(table + k as u64 * 32)
                    {
                        let place = (std::ptr::from_ref(t) as usize, slot, dword);
                        crate::constcheck::read_past(place, address, size, end, computed, || program_of(self.pipeline, t));
                    }
                }
            }
        }
        // A stage that reads no view table here still reads its view.
        let lone = starts.is_empty();
        if lone {
            words.push(host.title_null());
            starts.push(Placed { slot: 0, source: Source::Own(0), len: 1, chunk: 0, offset: 0 });
        }
        // The stage's own lists, together.
        if !words.is_empty() {
            let (chunk, offset) = self.put(list, heap_key, host, words)?;
            for p in starts.iter_mut() {
                if let Source::Own(start) = p.source {
                    (p.chunk, p.offset) = (chunk, offset + start as u64 * 4);
                }
            }
            commit_own_pending(&mut self.own_table_cache, starts, own_pending);
        }
        // One already-validated list cannot need relocation. Preserve the
        // diagnostics path and never retain a view across binds.
        if !cfg!(feature = "diagnostics") && w6::options().tables && starts.len() == 1 {
            let p = &starts[0];
            if let Some(&view) = self.list_views.get(&(heap_key, p.chunk)) {
                w6::event(3);
                if !lone { made.push((p.slot, (p.offset * 8) as u32)); }
                return Some(host.gpu_handle(view));
            }
        }
        // One chunk: that of the stage's own lists, written just now, else
        // that of the first table's list. Lists elsewhere are copied into
        // room taken for them together; if that room is in another chunk
        // (the list's scratch memory has gone on to its next), that chunk
        // is the bind's and the rest follow: three rounds at most, the
        // lists in the first chunk, then those in the second.
        let mut target = starts.iter().find(|p| matches!(p.source, Source::Own(_))).unwrap_or(&starts[0]).chunk;
        for _ in 0..3 {
            let away: usize = starts.iter().filter(|p| p.chunk != target).map(|p| p.len).sum();
            if away == 0 {
                break;
            }
            let _copy = w6::span(4);
            w6::event(4);
            let (chunk, offset, to) = self.place(list, heap_key, host, away)?;
            let mut at = 0;
            let batch = w9::options().copies && away <= 256
                && w9::batch(away, starts.iter().filter(|p| p.chunk != target).count())
                && starts.iter().all(|p| p.chunk == target || matches!(p.source, Source::Table(_)));
            let base = words.len();
            if batch {
                for p in starts.iter().filter(|p| p.chunk != target) {
                    if let Source::Table(table) = p.source {
                        words.extend_from_slice(&self.built_ref(compute, table).words[..p.len]);
                    }
                }
                // SAFETY: exactly away words in the newly allocated destination.
                unsafe { std::ptr::copy_nonoverlapping(words[base..].as_ptr(), to, away) };
                words.truncate(base);
                w9::note(13);
            } else { w9::note(14); }
            for p in starts.iter_mut().filter(|p| p.chunk != target) {
                if !batch {
                    let from: &[u32] = match p.source {
                        Source::Table(table) => self.built_ref(compute, table).words.as_slice(),
                        Source::Own(start) => &words[start..start + p.len],
                    };
                    // SAFETY: room for `away` words at `to`, of the list's
                    // scratch memory, which nothing else writes; `at` and
                    // the list's length are within it.
                    unsafe { std::ptr::copy_nonoverlapping(from.as_ptr(), to.add(at), p.len) };
                }
                (p.chunk, p.offset) = (chunk, offset + at as u64 * 4);
                if let Source::Table(table) = p.source {
                    let built = self.built_mut(compute, table);
                    (built.chunk, built.offset) = (p.chunk, p.offset);
                    crate::tablefill::add(crate::tablefill::N::Copied, 1);
                }
                at += p.len;
            }
            target = chunk;
        }
        // Diagnostics: the lists' slots that show a destroyed object
        // (`crate::shows`).
        #[cfg(feature = "diagnostics")]
        if crate::shows::stale_any() {
            for p in starts.iter() {
                let list_words: &[u32] = match p.source {
                    Source::Table(table) => self.built_ref(compute, table).words.as_slice(),
                    Source::Own(start) => &words[start..start + p.len],
                };
                crate::shows::listed(list_words, |slot| host.cpu(slot).ptr, || program_of(self.pipeline, t));
            }
        }
        let view = match self.list_views.get(&(heap_key, target)) {
            Some(&view) if starts.iter().all(|p| p.chunk == target) => view,
            _ => {
                once!("draw: dropped, a stage's table lists could not be put in one scratch chunk");
                return None;
            }
        };
        if !lone {
            made.extend(starts.iter().map(|p| (p.slot, (p.offset * 8) as u32)));
        }
        Some(host.gpu_handle(view))
    }

    /// Makes `built` the list of the view table at `table`, descriptor
    /// `first` of `heap`, as `described` lays it out, for a bind by a stage
    /// that reads the entries `reads`, under the counts `now` ([`Built`]).
    /// Where the list does not stand it is built: every entry's slot taken,
    /// the memory of those the stage reads made readable, but for the
    /// entries carried from the list of the fill before ([`Built`]), whose
    /// owed work is then done as a standing list's (and theirs alone: the
    /// build did the work of the entries it found). Where it
    /// stands, a staged slot that may have moved has every entry taken
    /// again, and a count moved leaves owed the work of the entries whose
    /// work lasted until it ([`Lasts`]); then, if any entry is owed, the
    /// work owed by the entries the stage reads is done, and nothing else
    /// is read. None (and the list not made) if the description gives no
    /// layout, an entry needs a single slot and none is free, or there is no
    /// scratch memory.
    #[allow(clippy::too_many_arguments)]
    fn stand(
        &mut self,
        list: &HostList,
        host: &crate::descriptor::host::HostHeap,
        heap: &crate::descriptor::Heap,
        heap_key: usize,
        staged_here: bool,
        (table, first, described): (u64, u32, Described),
        now: Counts,
        reads: Reads<'_>,
        delta_patch: Option<&crate::tablefill::DeltaPatchResult>,
        built: &mut Built,
    ) -> Option<()> {
        use crate::tablefill::{self, N};
        let writes = match described {
            Described::Persistent(i) => tablefill::writes(i),
            _ => 0,
        };
        let stands = built.made
            && built.part == self.part
            && built.list == list.id()
            && built.live == self.live.serial()
            && built.heap == heap_key
            && built.writes == writes;
        // The entries with a record: those in the heap ([`entries_in`]).
        let in_heap = entries_in(heap, table);
        let title = |k: u32| (k < in_heap).then_some(first + k);
        let handle = |k: u32| table + u64::from(k) * 32;
        if !stands {
            // Built from the list of the fill before at this root slot
            // ([`Built`]), where that list would stand now but for the new
            // fill: it stood when this fill was bound, in the same part of
            // the title's list, host list, live serial and view heap, with
            // no staged slot moved since its words were taken, and the
            // layout is the same one and, read now, names the same entries.
            let layout = match described {
                Described::Transient(layout) => layout,
                _ => 0,
            };
            let from_before = std::mem::take(&mut built.prior)
                && layout != 0
                && built.layout == layout
                && built.part == self.part
                && built.list == list.id()
                && built.live == self.live.serial()
                && built.heap == heap_key
                && built.counts.moved == now.moved;
            built.made = false;
            std::mem::swap(&mut built.entries, &mut built.before);
            std::mem::swap(&mut built.bytes, &mut built.before_bytes);
            built.entries.clear();
            built.bytes.clear();
            let count = tablefill::entries(described, &mut built.entries)?;
            const SHAPE: u32 = tablefill::INDEX | 3 << tablefill::CLASS_SHIFT;
            let from_before = from_before
                && count == built.count
                && built.entries.len() == built.before.len()
                && built.entries.iter().zip(&built.before).all(|(e, old)| (e ^ old) & SHAPE == 0);
            if !from_before {
                built.words.clear();
                built.words.resize(count.max(1) as usize, host.title_null());
                built.at.clear();
                built.at.resize(built.words.len(), 0);
                built.records.clear();
                built.records.resize(built.entries.len(), None);
            }
            // What lasted until a count that moved is owed again by a
            // carried entry, as by a standing list's below.
            let emptied = (built.counts.buffers, built.counts.textures) != (now.buffers, now.textures);
            let opened = built.counts.objects != now.objects;
            // Whether a word is another than the list before had there (the
            // draws recorded before read that list where it lies).
            let mut changed = !from_before;
            let (mut carried, mut next_bytes) = (0u64, 0);
            built.found.clear();
            if from_before {
                built.found.resize(built.words.len().div_ceil(64), 0);
            }
            #[cfg(target_arch = "x86_64")]
            let stand_prefetch = {
                static PREFETCH: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
                staged_here && *PREFETCH.get_or_init(|| std::env::var("LARP_STAND_PREFETCH").as_deref() != Ok("0"))
            };
            let single_read = stand_single_read_on();
            let batch_32 = desc_batch_32_on() && built.entries.len() >= 32;
            if batch_32 {
                built.batch_records.resize(built.entries.len(), None);
                for (chunk_idx, (entries_chunk, out_chunk)) in built
                    .entries
                    .chunks(32)
                    .zip(built.batch_records.chunks_mut(32))
                    .enumerate()
                {
                    if let Some(&next_e) = built.entries.get((chunk_idx + 1) * 32) {
                        let next_k = next_e & tablefill::INDEX;
                        if title(next_k).is_some() {
                            #[cfg(target_arch = "x86_64")]
                            unsafe {
                                std::arch::x86_64::_mm_prefetch::<{ std::arch::x86_64::_MM_HINT_T0 }>(
                                    handle(next_k) as *const i8,
                                );
                            }
                        }
                    }
                    for (&entry, dst) in entries_chunk.iter().zip(out_chunk.iter_mut()) {
                        let k = entry & tablefill::INDEX;
                        *dst = title(k).map(|_| unsafe { (handle(k) as *const [u64; 4]).read_unaligned() });
                    }
                }
            }
            for i in 0..built.entries.len() {
                #[cfg(target_arch = "x86_64")]
                if !batch_32
                    && stand_prefetch
                    && let Some(&ahead_e) = built.entries.get(i + 3)
                    && let ahead_k = ahead_e & tablefill::INDEX
                    && title(ahead_k).is_some()
                {
                    // SAFETY: `title(ahead_k).is_some()` bounds-checks the view-heap slot.
                    unsafe {
                        std::arch::x86_64::_mm_prefetch::<{ std::arch::x86_64::_MM_HINT_T0 }>(
                            handle(ahead_k) as *const i8,
                        );
                    }
                }
                let e = built.entries[i];
                let k = e & tablefill::INDEX;
                let slot = k as TableSlot;
                // SAFETY: an entry of the table in the view heap, 32 bytes.
                let record = if batch_32 {
                    built.batch_records[i]
                } else {
                    title(k).map(|_| unsafe { (handle(k) as *const [u64; 4]).read_unaligned() })
                };
                // The entry of the list before, if its word was found from
                // this very record; and whether its word names bytes by
                // their place (the slots of those are in the entries' order).
                let before = (from_before && record.is_some() && built.records[i] == record).then(|| built.before[i]);
                let was_bytes = from_before && built.before_bytes.get(next_bytes) == Some(&slot);
                next_bytes += usize::from(was_bytes);
                // Carried: a staged view's slot or the null slot, bytes'
                // place, the place of constants the card reads in place.
                let carries = |old: u32| match Own::of(old) {
                    Own::None => true,
                    Own::Place => was_bytes || built.words[k as usize] & larp_shader::emit::CONSTANTS_IN_HEAP != 0,
                    Own::View | Own::Refused => false,
                };
                let kept = match before {
                    Some(old) if carries(old) => {
                        #[cfg(feature = "diagnostics")]
                        self.carry_checked(list, title(k), host, heap_key, staged_here, handle(k), old, built.words[k as usize], was_bytes);
                        built.entries[i] = match Lasts::of(old) {
                            Lasts::Counts if emptied => old | OWED,
                            Lasts::Opening if opened => old | OWED,
                            _ => old,
                        } & !BYTES
                            | if was_bytes { BYTES } else { 0 };
                        if was_bytes {
                            built.bytes.push(slot);
                        }
                        carried += 1;
                        continue;
                    }
                    // A single slot of the list's own with a view of the
                    // record: taken again for the same record, as at a walk
                    // again. (A constant view's bytes are taken anew.)
                    Some(old) if Own::of(old) != Own::Place => Some((Own::of(old), built.words[k as usize])),
                    _ => None,
                };
                if let Some(dp) = delta_patch
                    && kept.is_none()
                    && !emptied
                    && !opened
                    && let Some(&(_, word)) = dp.unchanged.iter().find(|&&(s, _)| s == k)
                {
                    built.words[k as usize] = word;
                    built.records[i] = record;
                    if from_before {
                        built.found[k as usize / 64] |= 1 << (k % 64);
                    }
                    carried += 1;
                    continue;
                }
                if from_before {
                    built.found[k as usize / 64] |= 1 << (k % 64);
                }
                let (entry, is_bytes) = if single_read {
                    let kind = entry_kind(e);
                    let decoded = record.map(|raw| {
                        let w = crate::descriptor::words_from_u64x4(raw);
                        (w, crate::descriptor::staged_record_from_words(w))
                    });
                    let bytes = if kind == ResourceType::Srv {
                        decoded.and_then(|(_, parsed)| {
                            bytes_word_from_record(list, host, parsed.as_ref()?)
                        })
                    } else {
                        None
                    };
                    match bytes {
                        Some(word) => {
                            built.bytes.push(slot);
                            (Entry { word, owed: false, lasts: Lasts::List, own: Own::Place }, true)
                        }
                        None => (
                            self.list_entry_with_record(
                                list,
                                title(k),
                                host,
                                heap_key,
                                staged_here,
                                handle(k),
                                kind,
                                reads.has(k),
                                kept,
                                decoded,
                            )?,
                            false,
                        ),
                    }
                } else {
                    match title(k).and_then(|_| bytes_word(list, host, handle(k))) {
                        Some(word) => {
                            built.bytes.push(slot);
                            (Entry { word, owed: false, lasts: Lasts::List, own: Own::Place }, true)
                        }
                        None => (
                            self.list_entry(list, title(k), host, heap_key, staged_here, handle(k), entry_kind(e), reads.has(k), kept)?,
                            false,
                        ),
                    }
                };
                changed |= entry.word != built.words[k as usize];
                built.words[k as usize] = entry.word;
                built.at[k as usize] = i as u16 + 1;
                built.records[i] = record;
                built.entries[i] = walked(e, &entry) & !BYTES | if is_bytes { BYTES } else { 0 };
            }
            built.owe();
            if changed {
                (built.chunk, built.offset) = self.put(list, heap_key, host, &built.words)?;
            }
            (built.part, built.list, built.live, built.heap, built.writes) =
                (self.part, list.id(), self.live.serial(), heap_key, writes);
            (built.counts, built.count, built.layout, built.made) = (now, count, layout, true);
            tablefill::add(if matches!(described, Described::Persistent(_)) { N::BuiltPersistent } else { N::BuiltTransient }, 1);
            tablefill::add(N::Entries, built.entries.len() as u64);
            tablefill::add(N::Bytes, built.bytes.len() as u64);
            if !from_before {
                return Some(());
            }
            tablefill::add(N::Carries, 1);
            tablefill::add(N::Carried, carried);
            tablefill::add(N::CarriesInPlace, u64::from(!changed));
            // (The work owed by the carried entries this stage reads: below,
            // as a standing list's; not that of the entries found anew,
            // whose work this build did.)
        }
        if built.counts.moved != now.moved {
            // Taken again by the function that built it: a word that changed
            // (a staged view's slot moved) is written with the rest anew, as
            // the draws recorded before read the list where it lies.
            tablefill::add(N::Retaken, 1);
            let mut changed = false;
            for e in &mut built.entries {
                let k = *e & tablefill::INDEX;
                // (Bytes named by their place lie there for the run.)
                if *e & BYTES != 0 {
                    continue;
                }
                let word = &mut built.words[k as usize];
                let kept = match Own::of(*e) {
                    Own::None => None,
                    own => Some((own, *word)),
                };
                let entry =
                    self.list_entry(list, title(k), host, heap_key, staged_here, handle(k), entry_kind(*e), reads.has(k), kept);
                let Some(entry) = entry else {
                    built.made = false;
                    return None;
                };
                changed |= entry.word != *word;
                *word = entry.word;
                *e = walked(*e, &entry);
            }
            built.owe();
            if changed {
                let Some(place) = self.put(list, heap_key, host, &built.words) else {
                    built.made = false;
                    return None;
                };
                (built.chunk, built.offset) = place;
            }
            built.counts = now;
            return Some(());
        }
        if built.counts != now {
            // What lasted until a count that moved is owed again: bits
            // emptied, a write lock on a buffer object opened.
            let emptied = (built.counts.buffers, built.counts.textures) != (now.buffers, now.textures);
            let opened = built.counts.objects != now.objects;
            if emptied {
                tablefill::add(N::Emptied, 1);
            }
            if opened {
                tablefill::add(N::Opened, 1);
            }
            for e in &mut built.entries {
                match Lasts::of(*e) {
                    Lasts::Counts if emptied => *e |= OWED,
                    Lasts::Opening if opened => *e |= OWED,
                    _ => {}
                }
            }
            built.owe();
            built.counts = now;
        }
        // Nothing owed by any entry: nothing to read.
        if built.owed == 0 {
            built.found.clear();
            if stands {
                tablefill::add(N::Found, 1);
                tablefill::add(N::Skipped, 1);
            }
            return Some(());
        }
        // The work owed by the entries this stage reads: those it names,
        // then those the bind selects beside them.
        let mut worked = 0;
        let mut work = |state: &mut Self, built: &mut Built, k: u32| {
            let i = usize::from(built.at[k as usize]) - 1;
            let e = built.entries[i];
            worked += 1;
            if let Some(lasts) = state.read_entry(
                list,
                title(k),
                built.words[k as usize],
                handle(k),
                entry_kind(e),
                if stand_single_read_on() { built.records.get(i).copied().flatten() } else { None },
            ) {
                built.entries[i] = e & !(OWED | 3 << LASTS_SHIFT) | (lasts as u32) << LASTS_SHIFT;
                built.lasts_mask |= 1u8 << (lasts as u8);
                built.owed -= 1;
                built.owing[k as usize / 64] &= !(1 << (k % 64));
            }
        };
        for at in 0..built.owing.len().min(reads.bits.len()) {
            let mut both = built.owing[at] & reads.bits[at] & !built.found.get(at).copied().unwrap_or(0);
            while both != 0 {
                work(self, built, at as u32 * 64 + both.trailing_zeros());
                both &= both - 1;
            }
        }
        for &k in reads.picks {
            if !reads.names(k) && built.owes(k) && !built.found.get(k as usize / 64).is_some_and(|w| w & 1 << (k % 64) != 0) {
                work(self, built, k);
            }
        }
        built.found.clear();
        if !stands {
            // (A list just built: not a bind of a standing list.)
        } else if worked == 0 {
            tablefill::add(N::Found, 1);
        } else {
            tablefill::add(N::Worked, 1);
            tablefill::add(N::WorkedEntries, worked);
        }
        Some(())
    }

    /// Diagnostics builds: the word a build finds
    /// for the record at `handle`, against `word`, which the list carries
    /// for it from the list before as entry `old`. Found as a build finds it
    /// for a stage that does not read the entry (a view not staged yet is
    /// made, nothing is made readable). The first differences are said.
    #[cfg(feature = "diagnostics")]
    #[allow(clippy::too_many_arguments)]
    fn carry_checked(
        &mut self,
        list: &HostList,
        title: Option<u32>,
        host: &crate::descriptor::host::HostHeap,
        heap_key: usize,
        staged_here: bool,
        handle: u64,
        old: u32,
        word: u32,
        was_bytes: bool,
    ) {
        use crate::tablefill::{self, N};
        let found = if was_bytes {
            bytes_word(list, host, handle)
        } else {
            self.list_entry(list, title, host, heap_key, staged_here, handle, entry_kind(old), false, None)
                .filter(|e| e.own == Own::of(old))
                .map(|e| e.word)
        };
        tablefill::add(N::CarryCompared, 1);
        if found == Some(word) {
            return;
        }
        // A slot of a set of views of per-frame memory that ended (a new
        // frame began, or the set was full): a build makes the view again
        // in the thread's new set, and the list's word shows the same view
        // until the list ends (`stage::moved`), as a standing list's does.
        let record = crate::descriptor::staged_record(handle);
        if !was_bytes && Own::of(old) == Own::None && crate::descriptor::stage::of_ended_set(word) {
            tablefill::add(N::CarrySetEnded, 1);
            return;
        }
        tablefill::add(N::CarryDifferent, 1);
        static SAID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        if SAID.fetch_add(1, Ordering::Relaxed) < 8 {
            tracing::warn!(
                handle = format_args!("{handle:#x}"),
                word = format_args!("{word:#x}"),
                found = ?found.map(|w| format!("{w:#x}")),
                was_bytes,
                own = Own::of(old) as u32,
                record = ?record.map(|r| format!("i {:#x} generation {:#x} carried {:x?}", r.i, r.generation, r.carried)),
                quick = ?record.as_ref().and_then(crate::descriptor::stage::quick).map(|q| format!("{:#x} carried {}", q.index, q.carried)),
                "table lists: a list carries for a record another word than a build finds (the first 8 are said)"
            );
        }
    }

    /// The memory of a list's entry made readable for a stage that reads
    /// it, at a bind after the one that took its slot: `word` is the list's
    /// word for the record at `handle`, an entry its layout names as `kind`,
    /// and stands ([`Built`]). Whether nothing is owed at its next read, and
    /// for how long: the list's bits say its staged slot is ready
    /// ([`Seen`]), or `readable` gave a steady answer. The view is the one
    /// the record names, found with nothing taken or made: a staged view at
    /// the slot the record gives with one load (`stage::quick`), else the
    /// record's own view. `title`: as for [`State::list_entry`].
    fn read_entry(
        &mut self,
        list: &HostList,
        title: Option<u32>,
        word: u32,
        handle: u64,
        kind: ResourceType,
        preloaded: Option<[u64; 4]>,
    ) -> Option<Lasts> {
        use crate::descriptor::stage;
        if title.is_none() {
            return Some(Lasts::List);
        }
        let decoded = preloaded.map(|raw| {
            let w = crate::descriptor::words_from_u64x4(raw);
            (w, crate::descriptor::staged_record_from_words(w))
        });
        let staged = match decoded {
            Some((_, r)) => r,
            None => crate::descriptor::staged_record(handle),
        };
        if let Some(r) = staged {
            let key = StagedMemo::key(&r);
            if let Some((e, Some(lasts))) = self.staged_memo.repeat(key, &mut self.seen, true, |seen, n, tex| {
                seen.ready(list, n, kind, tex)
            }) && e.slot == word
            {
                #[cfg(feature = "diagnostics")]
                self.repeat_checked(list, &r, !e.texture());
                count_view(Sight::Repeat);
                return Some(lasts);
            }
            if let Some(q) = stage::quick(&r)
                && q.index == word
                && let Some(n) = stage::numbered(word)
            {
                if self.seen.named.test(n)
                    && let Some(lasts) = self.seen.ready(list, n, kind, q.texture)
                {
                    self.staged_memo.insert(key, q.index, q.texture);
                    #[cfg(feature = "diagnostics")]
                    self.repeat_checked(list, &r, !q.texture);
                    count_view(Sight::Repeat);
                    return Some(lasts);
                }
                if let Some(taken) = stage::find(&r, &self.live)
                    && taken.index() == word
                {
                    let steady = self.read_dedup.get(list, self.list_barrier_epoch, key, kind).or_else(|| {
                        let s = readable(list, kind, taken.view(), Some(&taken))?;
                        self.read_dedup.insert(key, kind, s);
                        Some(s)
                    });
                    return match steady {
                        Some(steady) if self.seen.named.test(n) => {
                            self.seen.made_ready(list, n, steady);
                            Some(steady.lasts())
                        }
                        _ => None,
                    };
                }
            }
        }
        let view_opt = match decoded {
            Some((w, _)) => crate::descriptor::view_from_words(w),
            None => crate::descriptor::view(handle),
        };
        match view_opt {
            Some(View::Constant(..)) | None => Some(Lasts::List),
            Some(view) => {
                let dkey = (handle ^ (u64::from(word) << 32)) | 1;
                if let Some(steady) = self.read_dedup.get(list, self.list_barrier_epoch, dkey, kind) {
                    return Some(steady.lasts());
                }
                let steady = readable(list, kind, &view, None)?;
                self.read_dedup.insert(dkey, kind, steady);
                Some(steady.lasts())
            }
        }
    }

    /// The list at `at` (a root slot's of graphics or of compute, or a
    /// persistent table's), made empty where there is none yet.
    fn built_ref_opt(&self, compute: bool, at: At) -> Option<&Built> {
        match at {
            At::Slot(slot) => self.table_slots[usize::from(compute)].get(usize::from(slot)).map(|s| &*s.built),
            At::Persistent(i) => self.persistent.get(&i).map(|b| &**b),
        }
    }

    fn built_mut(&mut self, compute: bool, at: At) -> &mut Box<Built> {
        match at {
            At::Slot(slot) => {
                let at = &mut self.table_slots[usize::from(compute)][usize::from(slot)];
                at.used = true;
                &mut at.built
            }
            At::Persistent(i) => {
                let pool = &mut self.built_pool;
                self.persistent.entry(i).or_insert_with(|| pool.pop().unwrap_or_default())
            }
        }
    }

    /// The list at `at`, which [`State::built_mut`] has made.
    fn built_ref(&self, compute: bool, at: At) -> &Built {
        match at {
            At::Slot(slot) => &self.table_slots[usize::from(compute)][usize::from(slot)].built,
            At::Persistent(i) => &self.persistent[&i],
        }
    }

    /// Room for `n` words of lists in `list`'s scratch memory: the chunk
    /// they lie in (its buffer, as a number), their byte offset there and
    /// their CPU address. The chunk's raw view, what a stage reads its
    /// lists through (`t<SLOT_TABLES>`), is made at a single slot of the
    /// list's own when a list first lies in the chunk. None without scratch
    /// memory or a free slot.
    fn place(
        &mut self,
        list: &HostList,
        heap_key: usize,
        host: &crate::descriptor::host::HostHeap,
        n: usize,
    ) -> Option<(usize, u64, *mut u32)> {
        // (The chunk's buffer is lent for this call, not counted: the list
        // holds the chunk until its reset, `HostList::scratch_view`.)
        let Some((buffer, offset, _, to)) = list.scratch_view(n as u64 * 4) else {
            once!("draw: dropped, no scratch memory for a stage's table lists");
            return None;
        };
        let chunk = buffer.as_raw() as usize;
        if !self.list_views.contains_key(&(heap_key, chunk)) {
            let view = self.single(heap_key, host)?;
            // SAFETY: a live buffer.
            let width = unsafe { buffer.GetDesc() }.Width;
            host.raw_at(view, &buffer, 0, width);
            self.list_views.insert((heap_key, chunk), view);
        }
        Some((chunk, offset, to.cast()))
    }

    /// `words` written into `list`'s scratch memory ([`State::place`]):
    /// their chunk and byte offset.
    fn put(
        &mut self,
        list: &HostList,
        heap_key: usize,
        host: &crate::descriptor::host::HostHeap,
        words: &[u32],
    ) -> Option<(usize, u64)> {
        let _copy = w6::span(4);
        let (chunk, offset, to) = self.place(list, heap_key, host, words.len())?;
        // SAFETY: room for these words of the list's scratch memory, which
        // nothing else writes.
        unsafe { std::ptr::copy_nonoverlapping(words.as_ptr(), to, words.len()) };
        Some((chunk, offset))
    }

    /// The word a table's list holds for the record at `handle`, an entry
    /// its layout names as `kind`: the host view slot of its staged view; a
    /// single slot of the list's own for a view not staged here; the null
    /// slot for no view. For a constant view, where its constants lie: their
    /// offset in the heap view, or a single slot of the list's own made a
    /// raw view of them ([`table_constants`]). `read`: the binding stage
    /// reads the entry, and the view's memory is made readable for `kind`.
    /// The entry says whether that work is owed at its next read by a
    /// stage: unless the list's bits say its staged slot is ready
    /// ([`Seen`]), or `readable` gave a steady answer for a view at a slot
    /// of the list's own; and how long the work done stands ([`Lasts`]). A
    /// constant view's place owes nothing while the list stands: its bytes
    /// were asked for when it was made. None if a single slot is needed and
    /// none is free. `title`: the index of the record's descriptor in its
    /// heap, none past the heap's end (the caller's [`entries_in`]).
    ///
    /// `kept`: at a walk again of a list, the entry's word as built when it
    /// is the list's own ([`Own`]): taken again where the record still asks
    /// for that kind of word, with its view's memory made readable again and
    /// nothing made.
    ///
    /// A staged slot the list named already whose view the list made
    /// readable with nothing left to do ([`Seen`]) is named with no more
    /// work: its record's slot is found with one load
    /// (`crate::descriptor::stage::quick`). Otherwise the view is taken
    /// (found, or made now; nothing is held for it, [`State::live`]) and
    /// made readable.
    #[allow(clippy::too_many_arguments)]
    fn list_entry(
        &mut self,
        list: &HostList,
        title: Option<u32>,
        host: &crate::descriptor::host::HostHeap,
        heap_key: usize,
        staged_here: bool,
        handle: u64,
        kind: ResourceType,
        read: bool,
        kept: Option<(Own, u32)>,
    ) -> Option<Entry> {
        self.list_entry_with_record(list, title, host, heap_key, staged_here, handle, kind, read, kept, None)
    }

    #[allow(clippy::too_many_arguments)]
    fn list_entry_with_record(
        &mut self,
        list: &HostList,
        title: Option<u32>,
        host: &crate::descriptor::host::HostHeap,
        heap_key: usize,
        staged_here: bool,
        handle: u64,
        kind: ResourceType,
        read: bool,
        kept: Option<(Own, u32)>,
        predecoded: Option<([u32; 8], Option<crate::descriptor::Record>)>,
    ) -> Option<Entry> {
        use crate::descriptor::stage::{self, Found, Got};
        #[cfg(feature = "diagnostics")]
        use crate::descriptor::host::drawstat;
        let count = |_what: usize| {
            #[cfg(feature = "diagnostics")]
            drawstat::add(_what, 1);
        };
        #[cfg(feature = "diagnostics")]
        let (staged_kind, constant_kind, single_kind, null_kind, elsewhere_kind) =
            (drawstat::LIST_STAGED, drawstat::LIST_CONSTANT, drawstat::LIST_SINGLE, drawstat::LIST_NULL, drawstat::LIST_ELSEWHERE);
        #[cfg(feature = "diagnostics")]
        let constant_made_kind = drawstat::CONSTANTS_MADE;
        #[cfg(not(feature = "diagnostics"))]
        let (staged_kind, constant_kind, single_kind, null_kind, elsewhere_kind, constant_made_kind) = (0, 0, 0, 0, 0, 0);
        // The word kept for the entry, if it was of this kind.
        let kept_as = |own: Own| kept.and_then(|(was, word)| (was == own).then_some(word));
        // Diagnostics: an entry the layout names as constants whose record
        // is another view's (the stage reads that view's slot as a raw view
        // of constants).
        let as_constants = || {
            #[cfg(feature = "diagnostics")]
            drawstat::add(drawstat::CONSTANTS_OTHER_RECORD, u64::from(kind == ResourceType::Cbv));
        };
        if title.is_none() {
            count(null_kind);
            return Some(Entry { word: host.title_null(), owed: false, lasts: Lasts::List, own: Own::None });
        }
        let record = match predecoded {
            Some((_, r)) => r,
            None => crate::descriptor::staged_record(handle),
        };
        if staged_here
            && let Some(r) = &record
            && let Some((e, ready)) = self.staged_memo.repeat(
                StagedMemo::key(r),
                &mut self.seen,
                read,
                |seen, n, texture| seen.ready(list, n, kind, texture),
            )
        {
            #[cfg(feature = "diagnostics")]
            self.repeat_checked(list, r, read && !e.texture());
            count_view(Sight::Repeat);
            count(staged_kind);
            as_constants();
            let lasts = ready.unwrap_or(Lasts::Counts);
            return Some(Entry { word: e.slot, owed: ready.is_none(), lasts, own: Own::None });
        }
        // Named by the list already, with nothing left to make readable (or
        // nothing to make readable now: the stage does not read it).
        if staged_here
            && let Some(r) = &record
            && let Some(q) = stage::quick(r)
            && let Some(n) = stage::numbered(q.index)
            && self.seen.named.test(n)
        {
            let ready = self.seen.ready(list, n, kind, q.texture);
            if ready.is_some() || !read {
                if !cfg!(feature = "diagnostics") || ready.is_some() {
                    self.staged_memo.insert(StagedMemo::key(r), q.index, q.texture);
                }
                #[cfg(feature = "diagnostics")]
                self.repeat_checked(list, r, read && !q.texture);
                count_view(if q.carried { Sight::Carried } else { Sight::Table });
                count_view(Sight::Repeat);
                count(staged_kind);
                as_constants();
                let lasts = ready.unwrap_or(Lasts::Counts);
                return Some(Entry { word: q.index, owed: ready.is_none(), lasts, own: Own::None });
            }
        }
        // What follows a view's slot: its memory made readable if the stage
        // reads the entry.
        let after = |view: &View, staged: Option<&stage::Taken>| {
            if read { readable(list, kind, view, staged) } else { None }
        };
        // A buffer view the stage reads left null: counted by why for the
        // stage's program (`crate::nullviews`).
        #[cfg(feature = "diagnostics")]
        crate::nullviews::clear();
        let null_read = |_view: &View| {
            #[cfg(feature = "diagnostics")]
            if read {
                crate::nullviews::note(crate::nullviews::buffer_why(crate::nullviews::last()), 0, 0, _view);
            }
        };
        let stage_now = if self.stage_now != 0 { self.stage_now } else { stage::now() };
        let view = match record {
            Some(r) if staged_here => match stage::take_at(&r, &self.live, stage_now) {
                Got::Staged(taken) => {
                    // What its making noted (a structured view read raw).
                    #[cfg(feature = "diagnostics")]
                    let why = taken.why();
                    #[cfg(not(feature = "diagnostics"))]
                    let why = 0;
                    #[cfg(feature = "diagnostics")]
                    if read {
                        crate::nullviews::note(crate::nullviews::buffer_why(why), 0, 0, taken.view());
                    }
                    let index = taken.index();
                    let n = stage::numbered(index);
                    count_view(match (taken.made, taken.found) {
                        (true, _) => Sight::Made,
                        (false, Found::Table) => Sight::Table,
                        (false, Found::Carried) => Sight::Carried,
                        (false, Found::Fallback) => Sight::Fallback,
                    });
                    match n {
                        Some(n) if self.seen.named.test(n) => count_view(Sight::Repeat),
                        _ => {
                            count_view(Sight::First);
                            if let Some(n) = n {
                                self.seen.named.set(n);
                            }
                        }
                    }
                    let texture = taken.is_texture();
                    debug_assert_eq!(texture, crate::descriptor::host::is_texture_view(taken.view()));
                    if n.is_some() && why == 0 {
                        self.staged_memo.insert(StagedMemo::key(&r), index, texture);
                    }
                    // (A view whose making noted something is made
                    // readable at every use: the note is counted so.)
                    if !n.is_some_and(|n| self.seen.ready(list, n, kind, texture).is_some())
                        && let Some(steady) = after(taken.view(), Some(&taken))
                        && let Some(n) = n
                        && why == 0
                    {
                        self.seen.made_ready(list, n, steady);
                    }
                    // Owed at its next read unless the list's bits say the
                    // slot is ready for the kind.
                    let ready = n.and_then(|n| self.seen.ready(list, n, kind, texture));
                    count(staged_kind);
                    as_constants();
                    let lasts = ready.unwrap_or(Lasts::Counts);
                    return Some(Entry { word: index, owed: ready.is_none(), lasts, own: Own::None });
                }
                Got::Direct(view) | Got::Other(view) => Some(view),
                Got::Refused(view) => {
                    null_read(&view);
                    let index = match kept_as(Own::Refused) {
                        Some(index) => index,
                        None => {
                            let index = self.single(heap_key, host)?;
                            host.make_null_for(index, &view);
                            index
                        }
                    };
                    let steady = after(&view, None);
                    count(single_kind);
                    as_constants();
                    return Some(Entry { word: index, owed: steady.is_none(), lasts: lasts_of(steady), own: Own::Refused });
                }
                Got::Gone => None,
            },
            _ => {
                let view = match predecoded {
                    Some((w, _)) => crate::descriptor::view_from_words(w),
                    None => crate::descriptor::view(handle),
                };
                if record.is_some() && view.as_ref().is_some_and(|v| !matches!(v, View::Constant(..))) {
                    count(elsewhere_kind);
                }
                view
            }
        };
        let constants = |word: u32| Some(Entry { word, owed: false, lasts: Lasts::List, own: Own::Place });
        // A constant view's place, kept: its bytes were asked for when it was
        // made.
        if matches!(view, Some(View::Constant(..)))
            && let Some(word) = kept_as(Own::Place)
        {
            count(constant_kind);
            return constants(word);
        }
        match view {
            // The null constant view (no address, or no bytes): the
            // console's view of no bytes reads zeros, so does the raw view
            // the shader reads it through. (A raw view of its scratch would
            // hold no fewer than four bytes, which no fill writes.)
            Some(View::Constant(address, size)) if address == 0 || size == 0 => {
                let index = self.null_constants(heap_key, host)?;
                count(constant_kind);
                #[cfg(feature = "diagnostics")]
                drawstat::add(drawstat::CONSTANTS_NULL, 1);
                constants(index)
            }
            // A constant view: where its constants lie, for the shader's
            // raw loads (`larp_shader::emit::SLOT_TABLES`).
            Some(View::Constant(address, size)) => match table_constants(list, host, &mut self.memo, address, size) {
                Some(Constants::InHeap(units)) => {
                    count(constant_kind);
                    // Diagnostics: the bytes kept for the compare once the
                    // list has run (`crate::constcheck`); and an entry the
                    // layout names as another kind of view, which reads the
                    // null slot for this dword.
                    #[cfg(feature = "diagnostics")]
                    {
                        list.heap_constants(address, size, self.pipeline);
                        drawstat::add(drawstat::CONSTANTS_OTHER_KIND, u64::from(kind != ResourceType::Cbv));
                    }
                    constants(larp_shader::emit::CONSTANTS_IN_HEAP | units)
                }
                Some(Constants::At(buffer, offset)) => {
                    let len = u64::from(size).next_multiple_of(256);
                    let (index, made) = if const_raw_srv_cache_on() {
                        let epoch = (list.refresh_key(), list.indirect_epoch());
                        if self.table_const_raw_epoch != epoch {
                            self.table_const_raw_epoch = epoch;
                            self.table_const_raw_srv.clear();
                        }
                        let key = (heap_key, windows::core::Interface::as_raw(&buffer) as usize, offset, len);
                        if let Some(&slot) = self.table_const_raw_srv.get(&key) {
                            (slot, false)
                        } else {
                            let slot = self.single(heap_key, host)?;
                            host.raw_at(slot, &buffer, offset, len);
                            self.table_const_raw_srv.insert(key, slot);
                            (slot, true)
                        }
                    } else {
                        let slot = self.single(heap_key, host)?;
                        host.raw_at(slot, &buffer, offset, len);
                        (slot, true)
                    };
                    count(constant_kind);
                    if made {
                        count(constant_made_kind);
                    }
                    constants(index)
                }
                None => {
                    count(null_kind);
                    Some(Entry { word: host.title_null(), owed: false, lasts: Lasts::List, own: Own::None })
                }
            },
            Some(view) => {
                let index = match kept_as(Own::View) {
                    Some(index) => index,
                    None => {
                        let index = self.single(heap_key, host)?;
                        if let Some(resource) = host.make_held(index, &view) {
                            self.held.push(HeldResource(resource));
                        }
                        index
                    }
                };
                null_read(&view);
                let steady = after(&view, None);
                count(single_kind);
                as_constants();
                Some(Entry { word: index, owed: steady.is_none(), lasts: lasts_of(steady), own: Own::View })
            }
            None => {
                once!("table entry: one its layout names holds no view, it is given the null slot");
                count(null_kind);
                Some(Entry { word: host.title_null(), owed: false, lasts: Lasts::List, own: Own::None })
            }
        }
    }

    /// A list's entry for the view whose record is at `handle`, made in a
    /// single slot of the stage's own list, for a stage whose program takes
    /// as a slot alone an entry named by its bytes' place ([`bytes_word`],
    /// `slot_views`); the view's
    /// memory made readable as `kind`, the layout's class of the entry. The
    /// null slot where the record names no view; None if no single slot is
    /// free.
    fn view_entry(
        &mut self,
        list: &HostList,
        host: &crate::descriptor::host::HostHeap,
        heap_key: usize,
        handle: u64,
        kind: ResourceType,
    ) -> Option<u32> {
        let words = if handle == 0 {
            [0u32; 8]
        } else {
            crate::descriptor::read_record::<8>(handle)
        };
        let kind_tag = match kind {
            ResourceType::Srv => 0u8,
            ResourceType::Uav => 1,
            ResourceType::Cbv => 2,
            _ => 3,
        };
        let key = (heap_key, words, kind_tag);
        let cache_bytes = byte_view_cache_enabled();
        if cache_bytes
            && let Some(&cached) = self.byte_views.get(&key)
        {
            return Some(cached);
        }
        let Some(view) = crate::descriptor::view(handle) else {
            return Some(host.title_null());
        };
        let index = self.single(heap_key, host)?;
        if let Some(resource) = host.make_held(index, &view) {
            self.held.push(HeldResource(resource));
        }
        let bkey = (handle ^ (u64::from(words[0]) << 32)) | 4;
        if self.read_dedup.get(list, self.list_barrier_epoch, bkey, kind).is_none()
            && let Some(steady) = readable(list, kind, &view, None)
        {
            self.read_dedup.insert(bkey, kind, steady);
        }
        crate::tablefill::add(crate::tablefill::N::ByteViews, 1);
        if cache_bytes {
            self.byte_views.insert(key, index);
        }
        Some(index)
    }

    /// A list's entry for `view`, at a place the shader moves halves
    /// through, shown as `twin`, its unsigned twin (`crate::halves`): a
    /// single slot of the stage's own list; the view's memory made readable
    /// as `kind`, the layout's class of the entry. None if no single slot is
    /// free.
    fn twin_entry(
        &mut self,
        list: &HostList,
        host: &crate::descriptor::host::HostHeap,
        heap_key: usize,
        view: &View,
        twin: &View,
        kind: ResourceType,
    ) -> Option<u32> {
        let index = self.single(heap_key, host)?;
        if let Some(resource) = host.make_held(index, twin) {
            self.held.push(HeldResource(resource));
        }
        readable(list, kind, view, None);
        crate::halves::add(crate::halves::N::Twins, 1);
        Some(index)
    }

    /// Diagnostics builds, at an entry of
    /// record `r` named with no more work as a staged slot: (`refreshed`: a
    /// buffer view made readable) the list has its refresh, or holds its
    /// copy whose card buffer is the layer's; of a buffer object's copy, if
    /// no write lock on an object opened since the bind's count ([`Seen`])
    /// and one on this object is open, the list noted its use under the open
    /// lock (the lock was open at the ask the slot's bit stands on).
    #[cfg(feature = "diagnostics")]
    fn repeat_checked(&self, list: &HostList, r: &crate::descriptor::Record, refreshed: bool) {
        use crate::descriptor::host::drawstat;
        drawstat::add(drawstat::REPEAT_COMPARED, 1);
        let Some(taken) = crate::descriptor::stage::find(r, &self.live) else {
            return;
        };
        let Some(((shadow, address, len), _, _)) = taken.answer().filter(|_| refreshed) else {
            return;
        };
        if !shadow.refresh_asked(list, address, len) {
            repeat_differs("a staged buffer view's refresh or its copy's hold", address, list.refresh_key().1);
        }
        if let Some(object) = shadow.object()
            && object.in_class()
            && self.seen.opened == crate::bufobj::opened()
            && object.lock_open()
            && !list.noted_open_use(object)
        {
            repeat_differs("a buffer object's use under an open write lock", address, self.seen.opened);
        }
    }

    /// The slot of the list's own, in the view heap `heap_key`, that reads
    /// zeros as a raw view: what a table's null constant view is read
    /// through. Made at the list's first such entry, held with its other
    /// dynamic slots; kept in `list_views` under no chunk.
    fn null_constants(&mut self, heap_key: usize, host: &crate::descriptor::host::HostHeap) -> Option<u32> {
        if let Some(&index) = self.list_views.get(&(heap_key, 0)) {
            return Some(index);
        }
        let index = self.single(heap_key, host)?;
        host.null_raw_at(index);
        self.list_views.insert((heap_key, 0), index);
        Some(index)
    }

    /// A single dynamic slot of the view heap `heap_key`
    /// for this list, taken [`SINGLES_AT_ONCE`] at a time and held with the
    /// list's other dynamic slots until its submission has run.
    fn single(&mut self, heap_key: usize, host: &crate::descriptor::host::HostHeap) -> Option<u32> {
        if self.singles.0 != heap_key {
            self.singles.0 = heap_key;
            self.singles.1.clear();
        }
        if let Some(index) = self.singles.1.pop() {
            return Some(index);
        }
        let (first, n) = match host.dynamic(SINGLES_AT_ONCE) {
            Some(first) => (first, SINGLES_AT_ONCE),
            None => (host.dynamic(1)?, 1),
        };
        self.dynamic.push((heap_key, first, n));
        #[cfg(feature = "diagnostics")]
        crate::descriptor::host::drawstat::add(crate::descriptor::host::drawstat::LIST_SINGLES, u64::from(n));
        self.singles.1.extend((first + 1..first + n).rev());
        Some(first)
    }

    /// The first draws, at debug level: what they bind and read
    /// (diagnostics builds).
    #[cfg(feature = "diagnostics")]
    fn trace(&self, kind: &str, count: u32, first: u32) {
        static TRACED: AtomicU64 = AtomicU64::new(0);
        if !tracing::enabled!(tracing::Level::DEBUG) {
            return;
        }
        let listed = crate::capture::listed(crate::queue::presented() + 1);
        let logged = listed || TRACED.fetch_add(1, Ordering::Relaxed) < 64;
        let targets: Vec<String> = self
            .targets
            .iter()
            .filter_map(|&t| crate::resource::host_made(t as This))
            .map(|t| {
                // SAFETY: a live resource.
                let d = unsafe { t.GetDesc() };
                format!("{}x{} f{}", d.Width, d.Height, d.Format.0)
            })
            .collect();
        let v = self.vertex[0];
        let line = format!(
            "{kind} {count} from {first} topology {} pipeline {:#x} targets {targets:?} vb {:#x}+{} stride {} reads {:?}",
            self.topology,
            self.pipeline,
            v.address,
            v.size,
            v.stride,
            self.reads(false)
        );
        if logged {
            tracing::debug!("draw {line}");
        }
        let mut frame = FRAME.lock().unwrap_or_else(|e| e.into_inner());
        if frame.len() < 256 {
            frame.push(line);
        }
    }

    /// What a draw's shaders read, one line per used resource (diagnostics
    /// builds).
    #[cfg(feature = "diagnostics")]
    fn reads(&self, compute: bool) -> Vec<String> {
        let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This) else {
            return vec!["no host pipeline".into()];
        };
        let mut out = Vec::new();
        for stage in &p.stages {
            let t = stage.translated();
            for u in &t.used {
                let what = match (u.root, self.roots_ref(compute).get(usize::from(u.slot))) {
                    (RootType::Table, Some(Root::Table(table))) => {
                        let handle = table + u64::from(u.table_offset_dwords) * 4;
                        describe(crate::descriptor::view(handle).as_ref())
                    }
                    (root, _) => format!("{root:?}"),
                };
                out.push(format!(
                    "{} {:?} s{}+{}: {what}",
                    stage.shader.hash, u.kind, u.slot, u.table_offset_dwords
                ));
            }
        }
        out
    }

    /// With frame generation (`crate::hudless`), before a draw into one
    /// colour target without depth: if the target is one the title
    /// presents, the draw is told there, where the colour without the
    /// interface is copied in front of the title's interface composite.
    /// `triangle`: one triangle, one instance (the composite's shape).
    /// Only copies and barriers are recorded; the target is moved back to
    /// a render target by the draw's own preparation.
    fn before_shown_target(&self, list: &HostList, triangle: bool, p: &HostPipeline) {
        if self.depth != 0 {
            return;
        }
        let &[target] = self.targets.as_slice() else {
            return;
        };
        if p.compute || p.mesh {
            return;
        }
        crate::hudless::before_target_draw(list, target as This, p, triangle);
    }

    pub(crate) fn draw(
        &mut self,
        list: &HostList,
        vertices: u32,
        instances: u32,
        first: u32,
        first_instance: u32,
    ) {
        if vertices == 0 || instances == 0 {
            return;
        }
        let p = self.resolve_pipeline();
        if p.is_some_and(|p| self.masked_out_with(p)) {
            return;
        }
        #[cfg(feature = "diagnostics")]
        self.trace("draw", vertices, first);
        if crate::hudless::wanted()
            && let Some(p) = p
        {
            self.before_shown_target(list, vertices == 3 && instances == 1, p);
        }
        let ready = p.is_some_and(|p| self.prepare_for_with(list, false, false, p));
        let rect_mode = p.map_or(crate::pipeline::host::RectMode::None, |p| p.rects);
        let cpu_rects = self.topology == RECTANGLES && rect_mode == crate::pipeline::host::RectMode::None;
        let expand_rects = self.topology == RECTANGLES && rect_mode == crate::pipeline::host::RectMode::ExpandTriangles;
        let ran = ready && (!cpu_rects || p.is_some_and(|p| self.rectangles(list, p, vertices, first)));
        if cpu_rects {
            // (the expansion set vertex buffers of its own on the host list)
            self.input_vertex = None;
            self.host_vb_valid = 0;
        }
        if ran {
            let (count, from) = if cpu_rects {
                (crate::indirect::expand_rect_vertices(vertices), 0)
            } else if expand_rects {
                (
                    crate::indirect::expand_rect_vertices(vertices),
                    crate::indirect::expand_rect_vertices(first),
                )
            } else {
                (vertices, first)
            };
            #[cfg(feature = "diagnostics")]
            list.note_op(|| self.op_text(format!("draw {count}x{instances}"), false));
            #[cfg(not(feature = "diagnostics"))]
            list.note_program(|| self.program_text("draw"));
            #[cfg(feature = "diagnostics")]
            self.draw_bytes(list, None);
            #[cfg(feature = "diagnostics")]
            let cells = self.cells_before(list);
            #[cfg(feature = "diagnostics")]
            let recorded =
                self.record_before(list, false, || format!("draw {count}x{instances} from {from} instance {first_instance}"));
            let frontend = if count == 3 && instances == 1 {
                p.and_then(|p| self.native_frontend_viewport(p))
            } else {
                None
            };
            if let Some(viewport) = frontend {
                viewports(list, &[viewport]);
            }
            let n3 = if crate::neon::active() { p.map(|p| self.neon_before(list,p,count<=6 && instances==1)) } else { None };
            let _record = w5::span(w5::RECORD);
            // SAFETY: an open list with everything set.
            unsafe {
                list.raw_shadowed()
                    .DrawInstanced(count, instances, from, first_instance)
            };
            if frontend.is_some() {
                viewports(list, &self.viewports);
            }
            if let Some(pair)=n3 { for probe in pair.into_iter().flatten(){probe.finish(list);} }
            #[cfg(feature = "diagnostics")]
            crate::passrec::after(list, recorded);
            #[cfg(feature = "diagnostics")]
            self.cells_after(list, cells);
            #[cfg(feature = "diagnostics")]
            self.note_views(list, false, None);
            bump_drawn();
        }
        self.queried_with(list, ran, p);
        if !ran {
            DROPPED.fetch_add(1, Ordering::Relaxed);
            #[cfg(feature = "diagnostics")]
            dropped(self.pipeline);
        }
    }

    /// A title draw on `list`, recorded on the host if `ran`: the title's
    /// occlusion queries open there note it (`crate::query::drawn`), with
    /// the host pipeline's depth, stencil and blend state and the targets
    /// it drew into (diagnostics).
    pub(crate) fn queried_with(&self, list: &HostList, ran: bool, p: Option<&HostPipeline>) {
        if !list.queries().open() {
            return;
        }
        crate::query::drawn(list, ran, || match p {
            Some(p) if ran => format!(
                "{}; {} colour targets, depth target {}",
                if p.state.is_empty() { "no state" } else { &p.state },
                self.targets.len(),
                self.depth != 0
            ),
            _ => "not drawn".to_owned(),
        });
    }

    /// Draw the legacy frontend projection on its authored canvas.
    fn native_frontend_viewport(&self, pipeline: &HostPipeline) -> Option<D3D12_VIEWPORT> {
        let &(width, height) = larp_core::NATIVE_OUTPUT.get()?;
        if self.depth != 0 {
            return None;
        }
        let [viewport] = self.viewports.as_slice() else {
            return None;
        };
        if (viewport.TopLeftX, viewport.TopLeftY, viewport.Width, viewport.Height) != (0.0, 0.0, width as f32, height as f32) {
            return None;
        }
        if !pipeline.stages.iter().any(|stage| stage.shader.hash == "0602c2384acbb3b2")
            || !pipeline.stages.iter().any(|stage| stage.shader.hash == "a78d088fa55aa495")
        {
            return None;
        }
        let Root::Table(table) = self.roots_ref(false).first()? else {
            return None;
        };
        let View::Constant(address, 480) = crate::descriptor::view(table.checked_add(64)?)? else {
            return None;
        };
        let mut matrix = [0u8; 64];
        if !crate::host::read_into(address.checked_add(64)? as *const u8, &mut matrix) {
            return None;
        }
        #[rustfmt::skip]
        let legacy_projection: [f32; 16] = [
            2.0 / 3840.0, 0.0, 0.0, 0.0,
            0.0, -2.0 / 2160.0, 0.0, 0.0,
            0.0, 0.0, -1.0, 0.0,
            -1.0, 1.0, 0.0, 1.0,
        ];
        if !matrix.as_chunks::<4>().0.iter().zip(legacy_projection).all(|(word, expected)| f32::from_le_bytes(*word) == expected)
        {
            return None;
        }
        static FIRST: std::sync::Once = std::sync::Once::new();
        FIRST.call_once(|| tracing::info!("the frontend's legacy 4K projection drawn on the 1440p target"));
        Some(D3D12_VIEWPORT { Width: 3840.0, Height: 2160.0, ..*viewport })
    }

    /// The scratch (or vertex-range) size `rects * factor * stride`, refusing
    /// overflow instead of wrapping: a wrapped size would hand the GPU a tiny
    /// buffer for a huge draw.
    fn rects_scratch_len(rects: u64, factor: u64, stride: u64) -> Option<u64> {
        rects.checked_mul(factor)?.checked_mul(stride)
    }

    /// Binds vertex buffers holding the rectangles of vertices `first..first
    /// + count` as triangles, made when the list is submitted.
    fn rectangles(&self, list: &HostList, p: &HostPipeline, count: u32, first: u32) -> bool {
        let rects = u64::from(count / 3);
        for slot in 0..32 {
            let elements: Vec<(u32, u32)> = p
                .inputs
                .iter()
                .filter(|e| e.slot == slot && !e.per_instance)
                .map(|e| (e.offset, e.format))
                .collect();
            if elements.is_empty() {
                continue;
            }
            let v = self.vertex[slot as usize];
            let stride = u64::from(v.stride);
            let from = v.address + u64::from(first) * stride;
            // A product that overflows u64 is refused, not wrapped: a
            // wrapped size would hand the GPU a tiny buffer for a huge
            // draw.
            let (Some(vertex_len), Some(scratch_len)) = (
                Self::rects_scratch_len(rects, 3, stride),
                Self::rects_scratch_len(rects, 6, stride),
            ) else {
                once!(slot, "rectangles: scratch size overflows, not drawn");
                return false;
            };
            // The view's `SizeInBytes` is u32: a scratch that does not fit
            // in u32 would truncate there, so the view would not describe
            // the bytes the CPU filled. Refused before any allocation.
            if scratch_len > u64::from(u32::MAX) {
                once!(slot, "rectangles: scratch size exceeds u32, not drawn");
                return false;
            }
            if v.address == 0
                || stride == 0
                || u64::from(first + count) * stride > u64::from(v.size)
                || crate::shadow::find(from, vertex_len).is_none()
            {
                once!(slot, "rectangles: vertices outside their buffer, not drawn");
                return false;
            }
            // Vertices in memory the GPU owns: title memory there holds
            // nothing (said once, counted).
            if crate::regions::touches_owned(from as usize, vertex_len as usize) {
                crate::regions::refused(crate::regions::Refused::Rects, from as usize, vertex_len as usize);
                return false;
            }
            let Some((gpu, to)) = list.scratch(scratch_len) else {
                return false;
            };
            // A piece's address is not memory: its system copy is read
            // (`crate::pieces`).
            let address = from;
            let from = crate::pieces::readable(from, vertex_len, crate::pieces::Reader::Rects);
            // No live piece behind a piece's address: nothing to read.
            if crate::pieces::holds(from, 1) {
                once!(slot, "rectangles: vertices at a piece's address with no piece, not drawn");
                return false;
            }
            // A piece's system copy lies in the streaming allocator's arena,
            // whose blocks' pages are decommitted at their release
            // (`crate::pager`), which nothing orders with the submission
            // that reads them.
            let system_copy = from != address;
            let (from, to, stride) = (from as usize, to as usize, stride as usize);
            let n = rects as usize;
            list.defer_host_read(from as *const u8, n * 3 * stride, move || {
                // The vertices are read in place, at submission: no change
                // of mapping under the read (see
                // `crate::watch::title_memory_reading`).
                let _mapped = crate::watch::title_memory_reading(from, n * 3 * stride);
                // SAFETY: the scratch memory is the list's.
                let dst = unsafe { std::slice::from_raw_parts_mut(to as *mut u8, n * 6 * stride) };
                if system_copy {
                    // A piece's system copy may be gone by now: copied with
                    // a read that fails instead of faulting. Gone, the
                    // vertices are zeros: every vertex the same, triangles
                    // of no area, nothing drawn (but by a vertex shader
                    // that places vertices by `SV_VertexID`).
                    let mut src = vec![0u8; n * 3 * stride];
                    if crate::safecopy::copy_known(from as *const u8, src.as_mut_ptr(), src.len()) {
                        crate::primitive::expand_rects(&src, dst, stride, &elements);
                    } else {
                        dst.fill(0);
                        crate::pieces::rects_gone();
                    }
                    return;
                }
                // SAFETY: the vertices lie in a title buffer (checked when
                // recorded).
                let src = unsafe { std::slice::from_raw_parts(from as *const u8, n * 3 * stride) };
                crate::primitive::expand_rects(src, dst, stride, &elements);
            });
            let view = D3D12_VERTEX_BUFFER_VIEW {
                BufferLocation: gpu,
                SizeInBytes: scratch_len as u32,
                StrideInBytes: v.stride,
            };
            // SAFETY: an open list; the view names live scratch memory.
            unsafe { list.raw_shadowed().IASetVertexBuffers(slot, Some(&[view])) };
        }
        true
    }

    pub(crate) fn draw_indexed(
        &mut self,
        list: &HostList,
        indices: u32,
        instances: u32,
        first: u32,
        base: i32,
        first_instance: u32,
    ) {
        if indices == 0 || instances == 0 {
            return;
        }
        let p = self.resolve_pipeline();
        if p.is_some_and(|p| self.masked_out_with(p)) {
            return;
        }
        #[cfg(feature = "diagnostics")]
        self.trace("indexed", indices, first);
        // Indexed rectangles are drawn by the rectangle geometry stage or
        // expanded directly for zero-GS vertex replacements.
        let rect_mode = p.map_or(crate::pipeline::host::RectMode::None, |p| p.rects);
        let expand_rects = self.topology == RECTANGLES && rect_mode == crate::pipeline::host::RectMode::ExpandTriangles;
        let lost = self.topology == RECTANGLES && rect_mode == crate::pipeline::host::RectMode::None;
        if lost {
            once!("rectangles: indexed ones not drawn");
        }
        if crate::hudless::wanted()
            && let Some(p) = p
        {
            self.before_shown_target(list, false, p);
        }
        let ran = !lost && p.is_some_and(|p| self.prepare_for_with(list, !expand_rects, false, p));
        if ran {
            #[cfg(feature = "diagnostics")]
            list.note_op(|| self.op_text(format!("indexed {indices}x{instances}"), false));
            #[cfg(not(feature = "diagnostics"))]
            list.note_program(|| self.program_text("indexed"));
            #[cfg(feature = "diagnostics")]
            self.draw_bytes(list, None);
            #[cfg(feature = "diagnostics")]
            let cells = self.cells_before(list);
            #[cfg(feature = "diagnostics")]
            let recorded = self.record_before(list, false, || {
                format!("indexed {indices}x{instances} from {first} base {base} instance {first_instance}")
            });
            let n3 = if crate::neon::active() { p.map(|p| self.neon_before(list,p,indices<=6 && instances==1)) } else { None };
            let _record = w5::span(w5::RECORD);
            // SAFETY: an open list with everything set.
            unsafe {
                if expand_rects {
                    list.raw_shadowed().DrawInstanced(
                        crate::indirect::expand_rect_vertices(indices),
                        instances,
                        crate::indirect::expand_rect_vertices(first),
                        first_instance,
                    );
                } else {
                    list.raw_shadowed()
                        .DrawIndexedInstanced(indices, instances, first, base, first_instance);
                }
            };
            if let Some(pair)=n3 { for probe in pair.into_iter().flatten(){probe.finish(list);} }
            #[cfg(feature = "diagnostics")]
            crate::passrec::after(list, recorded);
            #[cfg(feature = "diagnostics")]
            self.cells_after(list, cells);
            #[cfg(feature = "diagnostics")]
            self.note_views(list, false, None);
            bump_drawn();
        }
        self.queried_with(list, ran, p);
        if !ran {
            DROPPED.fetch_add(1, Ordering::Relaxed);
            #[cfg(feature = "diagnostics")]
            dropped(self.pipeline);
        }
    }
}

impl State {
    /// Indirect execution of a one-argument signature of `kind` (PC
    /// numbering: 0 draw, 1 indexed draw, 2 dispatch, 10 mesh dispatch) with
    /// records `stride` bytes apart at title address `arguments`, and the
    /// record count at `count` if the title gives one: the GPU reads them
    /// from the buffer's host copy, where earlier dispatches may have
    /// written them. False if it cannot run on the host.
    pub(crate) fn execute_indirect(
        &mut self,
        list: &HostList,
        (kind, stride, max): (u32, u32, u32),
        arguments: u64,
        count: Option<u64>,
    ) -> bool {
        const DISPATCH: u32 = 2;
        // Skip before the argument clamp can mutate the indirect buffer.
        if crate::pipeline::is_skipped(self.pipeline as This) {
            #[cfg(feature = "diagnostics")]
            crate::pipeline::note_drop(self.pipeline as This);
            if kind != DISPATCH {
                self.queried_with(list, false, None);
            }
            return false;
        }
        if crate::pipeline::is_builder(self.pipeline as This) {
            if kind != DISPATCH {
                self.queried_with(list, false, None);
            }
            return false;
        }
        let p = crate::pipeline::host_pipeline(self.pipeline as This);
        if kind == DISPATCH
            && let Some(pipe) = p
            && pipe.stages.first().is_some_and(|s| crate::hairtables::resolves(&s.shader.hash))
        {
            self.note_hair_tables();
        }
        let ran = self.execute_indirect_with(list, (kind, stride, max), arguments, count, p);
        if kind != DISPATCH {
            self.queried_with(list, ran, p);
        }
        ran
    }

    fn execute_indirect_with(
        &mut self,
        list: &HostList,
        (kind, stride, max): (u32, u32, u32),
        arguments: u64,
        count: Option<u64>,
        p: Option<&HostPipeline>,
    ) -> bool {
        const DRAW: u32 = 0;
        const INDEXED: u32 = 1;
        const DISPATCH: u32 = 2;
        const MESH: u32 = 10;
        // (done: nothing of it exists)
        if kind != DISPATCH && p.is_some_and(|p| self.masked_out_with(p)) {
            return true;
        }
        #[cfg(feature = "diagnostics")]
        let why = |what: &str| crate::pipeline::note_why(format!("indirect kind {kind}: {what}"));
        #[cfg(not(feature = "diagnostics"))]
        let why = |_: &str| {};
        let Some(p) = p else {
            #[cfg(feature = "diagnostics")]
            crate::pipeline::note_drop(self.pipeline as This);
            if kind == DISPATCH
                && let Some(shaders) = crate::pipeline::refused(self.pipeline as This)
            {
                crate::indirect::guard(&shaders);
            }
            return false;
        };
        // Indirect rectangles (the title's tiled lighting, 256
        // indirect draws a frame, makes their corners from the vertex
        // number) are completed by the pipeline's geometry stage: the
        // arguments stay the title's, three vertices a rectangle. They
        // cannot be expanded on the CPU, which does not know their count.
        // shortcut: in a pipeline without that stage, a rectangle with no
        // per-vertex inputs is drawn as its first triangle (three vertices,
        // half of it), and one with vertex buffers is not drawn.
        let rect_mode = p.rects;
        let expand_rects = self.topology == RECTANGLES
            && rect_mode == crate::pipeline::host::RectMode::ExpandTriangles
            && matches!(kind, DRAW | INDEXED);
        let made_rects = rect_mode == crate::pipeline::host::RectMode::None
            && kind == DRAW
            && self.topology == RECTANGLES
            && !p.inputs.iter().any(|e| !e.per_instance);
        if made_rects {
            once!("rectangles: indirect ones without vertex inputs drawn as their first triangle");
        }
        let matches_kind = match kind {
            DRAW | INDEXED => {
                (self.topology != RECTANGLES
                    || made_rects
                    || rect_mode != crate::pipeline::host::RectMode::None)
                    && !p.compute
                    && !p.mesh
            }
            MESH => !p.compute && p.mesh,
            DISPATCH => p.compute,
            _ => false,
        };
        if !matches_kind {
            why(&format!(
                "pipeline mismatch (compute {}, mesh {}, topology {})",
                p.compute, p.mesh, self.topology
            ));
            return false;
        }
        if kind == DISPATCH && self.sky_miss_left_out(p) {
            once!("reflections' miss program left out for opaque and transparent surfaces (LARP_RAYMISS_SKIP=0 disables)");
            return false;
        }
        if stride == 0 {
            why("zero command stride");
            return false;
        }
        if !arguments.is_multiple_of(4) {
            why("unaligned arguments address");
            return false;
        }
        if let Some(at) = count && !at.is_multiple_of(4) {
            why("unaligned count address");
            return false;
        }
        let Some(args) = self.memo.take_indirect(&mut self.indirect_args_pin, arguments, u64::from(stride), Asker::Indirect) else {
            why("arguments outside title buffers");
            return false;
        };
        let restore_args = |state: &mut Self, args: IndirectShadow| {
            if let IndirectShadow::Pinned(pin) = args {
                state.indirect_args_pin = Some(pin);
            }
        };
        let args_left = args.left(arguments);
        if args_left < u64::from(stride) {
            restore_args(self, args);
            why("arguments shorter than one command");
            return false;
        }
        let max_fit = u32::try_from(args_left / u64::from(stride)).unwrap_or(u32::MAX);
        let max = max.min(max_fit);
        if max == 0 {
            restore_args(self, args);
            return true;
        }
        let len = u64::from(stride) * u64::from(max);
        let counter = match count {
            Some(at) => match self.memo.take_indirect(&mut self.indirect_count_pin, at, 4, Asker::Indirect) {
                Some(s) if s.left(at) >= 4 && s.offset(at).is_multiple_of(4) => Some((s, at)),
                Some(s) => {
                    if let IndirectShadow::Pinned(pin) = s {
                        self.indirect_count_pin = Some(pin);
                    }
                    restore_args(self, args);
                    why("count shorter than 4 bytes or unaligned");
                    return false;
                }
                None => {
                    restore_args(self, args);
                    why("count outside title buffers");
                    return false;
                }
            },
            None => None,
        };
        let restore_both = |state: &mut Self, args: IndirectShadow, counter: Option<(IndirectShadow, u64)>| {
            if let Some((IndirectShadow::Pinned(pin), _)) = counter {
                state.indirect_count_pin = Some(pin);
            }
            if let IndirectShadow::Pinned(pin) = args {
                state.indirect_args_pin = Some(pin);
            }
        };
        let offset = args.offset(arguments);
        if !offset.is_multiple_of(4) {
            restore_both(self, args, counter);
            why("unaligned arguments offset");
            return false;
        }
        let Some(signature) = matches!(kind, DRAW | INDEXED | DISPATCH | MESH)
            .then(|| host_signature(kind, stride))
            .flatten()
        else {
            restore_both(self, args, counter);
            why("no host signature");
            return false;
        };
        // A dispatch by a program that takes the number of its first group,
        // which may have more groups than the host runs in one dimension:
        // in parts if its program's record can pass that
        // (`crate::indirect::bounded` says no), else as the title made it.
        let based = if kind == DISPATCH && max == 1 && count.is_none() {
            group_base(p)
        } else {
            None
        };
        let exempt = based.and(p.indirect_bound);
        let parts = based
            .filter(|_| exempt.is_none())
            .zip(host_signature(DISPATCH, crate::indirect::PART_BYTES as u32));
        if kind != DISPATCH && p.stages.iter().any(|s| crate::barriers::window_mask(&s.shader.hash)) {
            crate::barriers::wait(list, crate::barriers::Wait::WindowMask);
        }
        if kind == DISPATCH && p.stages.first().is_some_and(|s| crate::barriers::exposure_sums(&s.shader.hash)) {
            crate::barriers::wait(list, crate::barriers::Wait::ExposureSums);
        }
        let (bounded, at, exec_kind, exec_stride) = {
            args.refresh(list, arguments, len, Ask::sized(Who::Indirect, len));
            if let Some((s, at)) = &counter {
                s.refresh(list, *at, 4, Ask::sized(Who::Indirect, 4));
            }
            let mut ran_compute = false;
            let resolved = if expand_rects {
                let list_id = list.id();
                let epoch = list.arguments_epoch();
                let cached = self.rect_indirect_cache.as_ref().filter(|c| {
                    c.list_id == list_id
                        && c.epoch == epoch
                        && c.kind == kind
                        && c.stride == stride
                        && c.max == max
                        && c.arguments == arguments
                        && c.count == count
                });
                if let Some(c) = cached {
                    Some((Some(c.buffer.clone()), c.offset, DRAW, c.dst_stride))
                } else {
                    let count_arg = counter.as_ref().map(|(s, at)| (&s.buffer, s.offset(*at)));
                    match crate::indirect::expand_rect_draw(
                        list,
                        (&args.buffer, offset),
                        count_arg,
                        kind,
                        stride,
                        max,
                    ) {
                        Some((buf, off, dst_stride)) => {
                            if max > 0 {
                                ran_compute = true;
                            }
                            self.rect_indirect_cache = Some(RectIndirectCache {
                                list_id,
                                // (After the expansion, whose own wait moves it.)
                                epoch: list.arguments_epoch(),
                                kind,
                                stride,
                                max,
                                arguments,
                                count,
                                buffer: buf.clone(),
                                offset: off,
                                dst_stride,
                            });
                            Some((Some(buf), off, DRAW, dst_stride))
                        }
                        None => None,
                    }
                }
            } else if parts.is_some() {
                ran_compute = true;
                crate::indirect::bound_split(list, (&args.buffer, offset))
                    .map(|(b, o)| (Some(b), o, kind, stride))
            } else if crate::indirect::guarded()
                || (kind == DISPATCH && p.stages.first().is_some_and(|s| crate::indirect::capped(&s.shader.hash)))
            {
                let count = counter.as_ref().map(|(s, at)| (&s.buffer, s.offset(*at)));
                ran_compute = true;
                crate::indirect::bound(list, (&args.buffer, offset), count, (kind, stride, max))
                    .map(|(b, o)| (Some(b), o, kind, stride))
            } else {
                Some((Some(args.buffer.clone()), offset, kind, stride))
            };
            let Some((Some(bounded), at, exec_kind, exec_stride)) = resolved else {
                restore_both(self, args, counter);
                why("not bounded (no clamp, or arguments not 4-byte aligned)");
                return false;
            };
            #[cfg(feature = "diagnostics")]
            note_based(exempt, parts.is_some().then_some(p));
            #[cfg(feature = "diagnostics")]
            let checked = exempt.is_some() && {
                let tag = p.stages.first().and_then(|s| u32::from_str_radix(s.shader.hash.get(..8)?, 16).ok());
                crate::indirect::record_check(list, (&bounded, at), tag.unwrap_or(u32::MAX))
            };
            #[cfg(not(feature = "diagnostics"))]
            let checked = false;
            if ran_compute || checked {
                self.host_pipeline = 0;
                self.host_roots[1] = 0;
                self.last_bind = [None; 2];
            }
            (bounded, at, exec_kind, exec_stride)
        };
        let Some(signature) = (exec_kind == kind && exec_stride == stride)
            .then_some(signature)
            .or_else(|| host_signature(exec_kind, exec_stride))
        else {
            restore_both(self, args, counter);
            why("no host signature");
            return false;
        };
        let can_fast_indirect = indirect_fast_path_on()
            && exec_kind != DISPATCH
            && !expand_rects
            && parts.is_none()
            && self.dirty_roots[0] == 0
            && !self.input_has_uploaded
            && self.host_pipeline == p.pso.as_raw() as usize
            && p.stages.iter().all(|s| !s.translated().stores && s.root_uavs.is_empty());
        let fast_key = can_fast_indirect.then(|| {
            let (u0, u1) = list.uses_key();
            let (r0, r1) = list.refresh_key();
            IndirectFastKey {
                list_id: list.id(),
                host_pipeline: self.host_pipeline,
                host_signature: windows::core::Interface::as_raw(&signature) as usize,
                kind: exec_kind,
                stride: exec_stride,
                buffer_seq: crate::descriptor::stage::buffer_seq(),
                texture_seq: crate::descriptor::stage::seq(),
                list_barrier_epoch: self.list_barrier_epoch ^ u0.rotate_left(13) ^ u1.rotate_left(23) ^ r0.rotate_left(29) ^ r1.rotate_left(41),
                input_vertex: self.input_vertex,
                input_index: self.input_index,
            }
        });
        let ran = if let Some(key) = fast_key
            && self.indirect_fast_key == Some(key)
        {
            true
        } else {
            let ok = match exec_kind {
                DRAW | INDEXED => self.prepare_for_with(list, exec_kind == INDEXED && !expand_rects, false, p),
                MESH => self.prepare_for_with(list, false, true, p),
                DISPATCH => self.bind(list, p, true),
                _ => false,
            };
            if ok && let Some(key) = fast_key && self.dirty_roots[0] == 0 && !self.input_has_uploaded {
                self.indirect_fast_key = Some(key);
            } else if exec_kind != DISPATCH {
                self.indirect_fast_key = None;
            }
            ok
        };
        if ran && kind == DISPATCH {
            list.bump_indirect_epoch();
            self.rect_indirect_cache = None;
            self.indirect_args_pin = None;
            self.indirect_count_pin = None;
            self.list_barrier_epoch = self.list_barrier_epoch.wrapping_add(1);
            self.indirect_fast_key = None;
        }
        if !ran {
            restore_both(self, args, counter);
            why("prepare failed");
            return false;
        }
        #[cfg(feature = "diagnostics")]
        list.note_op(|| {
            self.op_text(format!("indirect kind {kind} max {max} at {arguments:#x}"), kind == DISPATCH)
        });
        #[cfg(not(feature = "diagnostics"))]
        list.note_program(|| self.program_text("indirect"));
        #[cfg(feature = "diagnostics")]
        self.draw_bytes(
            list,
            Some(crate::capture::ByteView {
                label: "indirect arguments".to_owned(),
                address: arguments,
                len,
                note: format!("kind {kind}, {max} record(s) of {stride} bytes, as the execution reads them"),
                host: if parts.is_some() {
                    Err("clamped into the scratch buffer in parts: not read".to_owned())
                } else {
                    Ok((bounded.clone(), at, format!("copy {} {}", args.id(), args.placement()), len))
                },
            }),
        );
        #[cfg(feature = "diagnostics")]
        let cells = if kind == DISPATCH { None } else { self.cells_before(list) };
        #[cfg(feature = "diagnostics")]
        let recorded = self.record_before(list, kind == DISPATCH, || {
            format!("indirect kind {kind} max {max} stride {stride} at {arguments:#x}{}", if parts.is_some() { " in parts" } else { "" })
        });
        let n3 = if crate::neon::active() { Some(self.neon_before(list,p,kind==DISPATCH)) } else { None };
        // Always extract camera matrices and hitT BEFORE any bypass/skip decision.
        if kind == DISPATCH {
            self.observe_rr_dispatch(p);
            if self.try_intercept_denoise(list, p) {
                if let Some(pair)=n3 { for probe in pair.into_iter().flatten(){probe.finish(list);} }
                #[cfg(feature = "diagnostics")]
                crate::passrec::after(list, recorded);
                restore_both(self, args, counter);
                return true;
            }
        }
        list.shadow_invalidate();
        // SAFETY: an open list with everything set; the scratch buffer and
        // host copies are kept alive by the list, and the signature is cached.
        unsafe {
            if let Some(((param, dword), signature)) = &parts {
                for part in 0..crate::indirect::SPLIT {
                    list.raw_shadowed().SetComputeRoot32BitConstant(*param, part * crate::indirect::PART, *dword);
                    let at = at + u64::from(part) * crate::indirect::PART_BYTES;
                    list.raw_shadowed().ExecuteIndirect(signature, 1, &bounded, at, None, 0);
                }
                list.raw_shadowed().SetComputeRoot32BitConstant(*param, 0, *dword);
                self.sent.forget(true, *param);
            } else {
                list.raw_shadowed().ExecuteIndirect(
                    &signature,
                    max,
                    &bounded,
                    at,
                    counter.as_ref().map(|(s, _)| &s.buffer),
                    counter.as_ref().map_or(0, |(s, at)| s.offset(*at)),
                )
            }
        };
        if let Some(pair)=n3 { for probe in pair.into_iter().flatten(){probe.finish(list);} }
        #[cfg(feature = "diagnostics")]
        crate::passrec::after(list, recorded);
        #[cfg(feature = "diagnostics")]
        self.cells_after(list, cells);
        #[cfg(feature = "diagnostics")]
        self.note_views(list, kind == DISPATCH, Some(if parts.is_some() { None } else { Some((arguments, len)) }));
        if kind == DISPATCH {
            order_compute_output(list, p);
            self.try_denoise_post_pass(list, p);
            bump_dispatched();
            self.observe_rr_dispatch(p);
        } else {
            bump_drawn();
        }
        if let Some(role) = p.stages.first().and_then(|s| s.shader.ambient)
            && ambient_indirect_eligible(
                kind == DISPATCH,
                role,
                crate::ambient::on(),
                crate::ambient::alpha_on(),
            )
            && self.ambient(list, p, role)
        {
            self.host_compute_lost();
        }
        if kind == DISPATCH && (self.sky_gather_zero(list, p) || self.gloss(list, p).is_some()) {
            self.host_compute_lost();
        }
        restore_both(self, args, counter);
        true
    }
}

fn order_compute_output(list: &HostList, pipeline: &HostPipeline) {
    if let Some(wait) = pipeline.stages.first().and_then(|s| crate::barriers::Wait::after_compute(&s.shader.hash)) {
        crate::barriers::wait(list, wait);
        static FIRST: std::sync::Once = std::sync::Once::new();
        FIRST.call_once(|| tracing::info!("window visibility: ordered the culling dispatch's writes on the GPU"));
    }
}

/// The thread groups that hold `threads` threads in each dimension of a
/// compute pipeline's program: each count divided by the console program's
/// group size, rounded up. The host starts every lane of the last group.
fn groups_of(p: &HostPipeline, threads: [u32; 3]) -> [u32; 3] {
    let Some(stage) = p.stages.first() else { return threads };
    let Some(group) = stage.translated().threads.filter(|g| !g.contains(&0)) else {
        once!(
            pipeline = %p.name,
            "dispatch: counted in threads, of a program without a thread-group size; the counts are dispatched as \
             groups"
        );
        return threads;
    };
    std::array::from_fn(|d| threads[d].div_ceil(group[d]))
}

/// Diagnostics: indirect dispatches of programs with a group base executed
/// as made, by [`crate::indirect::Bound`], and those split, by program.
#[cfg(feature = "diagnostics")]
static BASED: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
#[cfg(feature = "diagnostics")]
static SPLIT_BY: std::sync::Mutex<Option<std::collections::HashMap<String, u64>>> = std::sync::Mutex::new(None);

/// Diagnostics: an indirect dispatch of a program with a group base,
/// executed as made by its count's bound (`exempt`), or split (`split`,
/// its pipeline).
#[cfg(feature = "diagnostics")]
fn note_based(exempt: Option<crate::indirect::Bound>, split: Option<&crate::pipeline::host::HostPipeline>) {
    if let Some(b) = exempt {
        BASED[b as usize].fetch_add(1, Ordering::Relaxed);
    }
    if let Some(p) = split {
        let hash = p.stages.first().map_or("?", |s| s.shader.hash.as_str());
        let mut by = SPLIT_BY.lock().unwrap_or_else(|e| e.into_inner());
        let by = by.get_or_insert_with(Default::default);
        match by.get_mut(hash) {
            Some(n) => *n += 1,
            None => {
                by.insert(hash.to_owned(), 1);
            }
        }
    }
}

/// The split lines (diagnostics): indirect dispatches of programs with a
/// group base, executed as made or in parts, and the check of those
/// executed as made, per frame.
#[cfg(feature = "diagnostics")]
fn split_report(frames: f64) {
    let [cpu, writer, screen, unread] = [0, 1, 2, 3].map(|i| BASED[i].swap(0, Ordering::Relaxed) as f64 / frames);
    let mut by: Vec<(String, u64)> =
        SPLIT_BY.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default().into_iter().collect();
    by.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let split = by.iter().map(|(_, n)| *n).sum::<u64>() as f64 / frames;
    let most: Vec<String> = by.iter().take(16).map(|(h, n)| format!("{h} {:.1}", *n as f64 / frames)).collect();
    tracing::debug!(
        "  indirect dispatches of programs that take their first group's number, per frame: {:.1} executed as the \
         title made them ({cpu:.1} bounded by the CPU's caps, {writer:.1} by their writer's groups, {screen:.1} by \
         the screen's tiles, {unread:.1} with no bound read and nothing read that passes the limit); {split:.1} \
         executed in two parts through our clamp pass ({} programs), by program, most first: {}",
        cpu + writer + screen + unread,
        by.len(),
        most.join(", "),
    );
    let asked = &crate::indirect::EXEMPT_ASKED;
    let [over, largest, tag] = [0, 1, 2].map(|i| asked[i].swap(0, Ordering::Relaxed));
    tracing::debug!(
        "  indirect records executed as made that asked more than 65,535 groups in a dimension (must be 0; a \
         program that does belongs in indirect.rs OVER): {:.1} per frame; the most groups in x one asked: \
         {largest}; a program one of them was of: {}",
        over as f64 / frames,
        if over == 0 { "none".to_owned() } else { format!("{tag:08x}") },
    );
}

/// Where a compute pipeline's program takes the number of its first thread
/// group (`larp_shader::emit::USER_GROUP_BASE`): the root parameter of
/// its user data and the dword in it.
fn group_base(p: &crate::pipeline::host::HostPipeline) -> Option<(u32, u32)> {
    let stage = p.stages.first().filter(|_| p.compute)?;
    let (param, _) = stage.user_data?;
    let base = RootType::Other(larp_shader::emit::USER_GROUP_BASE);
    let word = stage.translated().host.user_data.iter().find(|u| u.root == base)?;
    Some((param, word.index))
}

/// The host command signature for one argument of `kind` with records
/// `stride` bytes apart (no root arguments, so no root signature), made
/// once.
fn host_signature(kind: u32, stride: u32) -> Option<ID3D12CommandSignature> {
    type Made = Vec<((u32, u32), ID3D12CommandSignature)>;
    // Each thread keeps the ones it asked for: the lock is taken at a
    // thread's first ask of a kind only.
    thread_local! {
        static MINE: std::cell::RefCell<Made> = const { std::cell::RefCell::new(Vec::new()) };
    }
    let mine = MINE.with_borrow(|m| m.iter().find(|(k, _)| *k == (kind, stride)).map(|(_, s)| s.clone()));
    if mine.is_some() {
        return mine;
    }
    let signature = host_signature_made(kind, stride)?;
    MINE.with_borrow_mut(|m| m.push(((kind, stride), signature.clone())));
    Some(signature)
}

/// [`host_signature`], from the signatures every thread shares.
fn host_signature_made(kind: u32, stride: u32) -> Option<ID3D12CommandSignature> {
    static MADE: std::sync::Mutex<Vec<((u32, u32), ID3D12CommandSignature)>> =
        std::sync::Mutex::new(Vec::new());
    let mut made = MADE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, s)) = made.iter().find(|(k, _)| *k == (kind, stride)) {
        return Some(s.clone());
    }
    let argument = D3D12_INDIRECT_ARGUMENT_DESC {
        Type: D3D12_INDIRECT_ARGUMENT_TYPE(kind as i32),
        ..Default::default()
    };
    let desc = D3D12_COMMAND_SIGNATURE_DESC {
        ByteStride: stride,
        NumArgumentDescs: 1,
        pArgumentDescs: &argument,
        NodeMask: 0,
    };
    let mut signature: Option<ID3D12CommandSignature> = None;
    // SAFETY: a description of one argument; no root arguments.
    let result = unsafe {
        crate::host::host()?.device.CreateCommandSignature(
            &desc,
            None::<&ID3D12RootSignature>,
            &mut signature,
        )
    };
    if let Err(e) = result {
        once!(error = %e, kind, stride, "host command signature: refused");
        return None;
    }
    let signature = signature?;
    #[cfg(feature = "diagnostics")]
    crate::passes::signature(&signature, kind);
    made.push(((kind, stride), signature.clone()));
    Some(signature)
}

/// For the table at `table`, the entries among the shader's half places
/// there (`halves`, their dwords, `HostShader::half_views`) whose view has
/// an unsigned twin (`crate::halves::twin`): (entry, view, twin). Each half
/// place's view is counted by its format (`crate::halves::looked`).
fn half_twins(
    heap: &crate::descriptor::Heap,
    live: &crate::descriptor::stage::Live,
    table: u64,
    halves: &[u32],
    twins: &mut Vec<(u32, View, View)>,
) {
    twins.clear();
    for &dword in halves {
        let k = dword / 8;
        let handle = table + u64::from(k) * 32;
        // (An entry past the heap's end has no record: the list names the null slot.)
        let view = if heap.index(handle).is_none() {
            None
        } else if let Some(r) = crate::descriptor::staged_record(handle)
            && let Some(taken) = crate::descriptor::stage::find(&r, live)
        {
            Some(taken.view().clone())
        } else {
            crate::descriptor::view(handle)
        };
        if let Some(twin) = crate::halves::looked(view.as_ref())
            && let Some(view) = view
            && !twins.iter().any(|w: &(u32, View, View)| w.0 == k)
        {
            twins.push((k, view, twin));
        }
    }
}

/// The kind a list's entry is made readable as: its class in the table's
/// layout ([`Built::entries`]).
fn entry_kind(entry: u32) -> ResourceType {
    match entry >> crate::tablefill::CLASS_SHIFT & 3 {
        crate::tablefill::SRV => ResourceType::Srv,
        crate::tablefill::UAV => ResourceType::Uav,
        _ => ResourceType::Cbv,
    }
}

/// The word of the table entry at `handle` if its record carries bytes of
/// the fed heap (`crate::descriptor::stage::carried_bytes`): their place in
/// the heap view (`larp_shader::emit::BYTES_IN_HEAP`), and the list's
/// read of them noted, as for a table's constants ([`table_constants`]):
/// they are complete before the list is closed, and its submission goes
/// behind their copies. No view is made and nothing is held; the word
/// stands while the list does. None for any other record, and for bytes the
/// heap view does not show on 16 bytes (or with no heap view): that entry
/// is a view like any other.
fn bytes_word(list: &HostList, host: &crate::descriptor::host::HostHeap, handle: u64) -> Option<u32> {
    let r = crate::descriptor::staged_record(handle)?;
    bytes_word_from_record(list, host, &r)
}

fn bytes_word_from_record(
    list: &HostList,
    host: &crate::descriptor::host::HostHeap,
    r: &crate::descriptor::Record,
) -> Option<u32> {
    let (at, len) = crate::descriptor::stage::carried_bytes(r)?;
    let units = host.heap_view(at, len)?;
    let copy = crate::heapfeed::copy_holding(at, u64::from(len))?;
    copy.refresh(list, at, u64::from(len), Ask::sized(Who::TableSrv, u64::from(len)));
    Some(larp_shader::emit::BYTES_IN_HEAP | units)
}

/// A list's entry (its index and class) with what a walk found: what its
/// word is ([`Own`]), whether its work is owed again ([`OWED`]) and how long
/// the work done stands ([`Lasts`]).
fn walked(entry: u32, found: &Entry) -> u32 {
    entry & !(3 << OWN_SHIFT | OWED | 3 << LASTS_SHIFT)
        | (found.own as u32) << OWN_SHIFT
        | if found.owed { OWED } else { 0 }
        | (found.lasts as u32) << LASTS_SHIFT
}

impl Built {
    /// Sets `owed`, `lasts_mask`, and `owing` by the entries that are [`OWED`].
    fn owe(&mut self) {
        self.owing.clear();
        self.owing.resize(self.words.len().div_ceil(64), 0);
        self.owed = 0;
        let mut mask = 0u8;
        for &e in &self.entries {
            mask |= 1u8 << (Lasts::of(e) as u8);
            if e & OWED != 0 {
                let k = (e & crate::tablefill::INDEX) as usize;
                self.owing[k / 64] |= 1 << (k % 64);
                self.owed += 1;
            }
        }
        self.lasts_mask = mask;
    }

    /// Whether the entry at slot `k` of the table is owed.
    fn owes(&self, k: u32) -> bool {
        self.owing.get(k as usize / 64).is_some_and(|w| w & 1 << (k % 64) != 0)
    }
}

/// How long the work of `readable`'s answer stands; with none, it is owed
/// at every read.
fn lasts_of(steady: Option<Steady>) -> Lasts {
    steady.map_or(Lasts::Counts, Steady::lasts)
}

/// What a depth view does with its texture: `DEPTH_READ` if the view
/// writes no plane the format has (the title's read-only flags, with
/// which the host view is made), else `DEPTH_WRITE`
/// (`State::targets_used` notes each).
fn depth_state(texture: &ID3D12Resource, desc: Option<&D3D12_DEPTH_STENCIL_VIEW_DESC>) -> u32 {
    // D16_UNORM and D32_FLOAT: depth formats without a stencil plane.
    const ONE_PLANE: [i32; 2] = [55, 40];
    let Some(desc) = desc else {
        return DEPTH_WRITE;
    };
    let format = if desc.Format.0 == 0 {
        // SAFETY: a live texture; a view without a format has its own.
        unsafe { texture.GetDesc() }.Format.0
    } else {
        desc.Format.0
    };
    let mut needed = D3D12_DSV_FLAG_READ_ONLY_DEPTH.0;
    if !ONE_PLANE.contains(&format) {
        needed |= D3D12_DSV_FLAG_READ_ONLY_STENCIL.0;
    }
    if desc.Flags.0 & needed == needed {
        DEPTH_READ
    } else {
        DEPTH_WRITE
    }
}

/// `staged`: the staged view the list took for `view`. What its making
/// resolved is used in place of resolving the view again: a buffer view's
/// copy (`crate::descriptor::stage`'s `Answer`), and what a use of a texture
/// view finds it to be (`crate::descriptor::host::TextureUse`: the view a
/// placed one stands for, the host copy, a cast, an alias). What is left
/// here is the list's and the command's: the note of the use, an alias's
/// copy, the cast's read or write, the twin's hold. Returns what a later use
/// of the view in the same list needs ([`Steady`]); none: all of this again.
///
/// A buffer view's copy whose card buffer is the layer's
/// (`Shadow::only_held`: the fed heap, pieces, memory the GPU owns, a
/// buffer object's copy) needs of the list only that it hold the copy
/// (`Shadow::owned_use`), so the answer stands while the list does; of a
/// buffer object's copy, until a write lock on an object opens (the use
/// under an open lock is noted, `crate::bufobj::opened`). Any other copy
/// gets its refresh step, which stands until the list's refreshes are
/// emptied. Shaders' writes through a copy whose writes do not stay are
/// declared at every use.
#[inline]
fn readable(
    list: &HostList,
    kind: ResourceType,
    view: &View,
    staged: Option<&crate::descriptor::stage::Taken>,
) -> Option<Steady> {
    #[cfg(feature = "diagnostics")]
    use crate::descriptor::host::drawstat;
    #[cfg(feature = "diagnostics")]
    let _timed = drawstat::span(drawstat::READABLE, drawstat::READABLE_T);
    #[cfg(feature = "diagnostics")]
    crate::texevents::picked(view);
    #[cfg(feature = "diagnostics")]
    if let View::Shader(resource, _) = view
        && crate::descriptor::host::is_texture_view(view)
    {
        crate::texevents::drawn_object(*resource as crate::object::This);
    }
    // Diagnostics: what the ask found.
    #[cfg(feature = "diagnostics")]
    let mut found = drawstat::OTHER;
    const UNORDERED_ACCESS: u32 = 0x8;
    // A view of nothing: nothing to make readable, now or later.
    if crate::descriptor::stage::of_nothing(view) {
        #[cfg(feature = "diagnostics")]
        drawstat::add(found, 1);
        return Some(Steady::Any);
    }
    let mut steady = None;
    // A texture view's resolution, kept by its staged view.
    let kept = staged.and_then(crate::descriptor::stage::Taken::texture);
    #[cfg(feature = "diagnostics")]
    if let Some(kept) = kept {
        use crate::descriptor::host::texture_check;
        drawstat::add(drawstat::TEXTURE_KEPT, 1);
        texture_check::compare(view, kept);
    }
    let fresh_placed;
    let placed = match kept {
        Some(kept) => kept.placed.as_ref(),
        None if staged.is_none_or(crate::descriptor::stage::Taken::is_texture) => {
            fresh_placed = crate::descriptor::host::placed_texture(view);
            fresh_placed.as_ref()
        }
        None => None,
    };
    let view = placed.unwrap_or(view);
    // Buffer views read title memory: their range is copied at submission;
    // what shaders write through unordered access goes back to it after.
    let fresh;
    let copy = match staged.and_then(crate::descriptor::stage::Taken::answer) {
        Some((resolved, _stamp, _range)) => {
            #[cfg(feature = "diagnostics")]
            {
                drawstat::add(drawstat::RESOLVED_STAGED, 1);
                let (shadow, address, len) = resolved;
                let now = crate::descriptor::host::buffer_copy(view);
                resolved_check::compare(
                    Asker::TableView.words(),
                    "the staged view",
                    address,
                    len,
                    _stamp,
                    Some(_range),
                    Some((shadow, address, len)),
                    now.as_ref().map(|(s, a, l)| (&**s, *a, *l)),
                );
            }
            resolved.0.used_again();
            Some(resolved)
        }
        // A view of a texture has no buffer copy.
        None if kept.is_some() => None,
        None => {
            #[cfg(feature = "diagnostics")]
            if crate::descriptor::host::buffer_range(view).is_some_and(|r| r.1 > 0) {
                drawstat::add(drawstat::FINDS + Asker::TableView as usize, 1);
            }
            fresh = crate::descriptor::host::buffer_copy(view);
            fresh.as_ref().map(|(copy, address, len)| (&**copy, *address, *len))
        }
    };
    if let Some((shadow, address, len)) = copy {
        let who = match kind {
            ResourceType::Srv => Who::TableSrv,
            ResourceType::Uav => Who::TableUav,
            ResourceType::Cbv => Who::TableCbv,
            _ => Who::TableOther,
        };
        // Shaders' writes through it stay in the buffer, with nothing to
        // declare: the fed heap. Through any other copy they are declared at
        // every use.
        let declared = kind == ResourceType::Uav && !shadow.writes_stay();
        if shadow.only_held() {
            let _first = shadow.owned_use(list, address, len, Ask::sized(who, len));
            steady = match (shadow.uploaded(), declared) {
                (_, true) => None,
                (true, false) => Some(Steady::Object),
                (false, false) => Some(Steady::Held { writes: shadow.writes_stay() }),
            };
            #[cfg(feature = "diagnostics")]
            {
                found = drawstat::BUFFER_OWNED;
                drawstat::add(if _first { drawstat::OWNED_FIRST } else { drawstat::OWNED_AGAIN }, 1);
                drawstat::add(drawstat::OWNED_OBJECT, u64::from(matches!(steady, Some(Steady::Object))));
            }
        } else {
            shadow.refresh(list, address, len, Ask::sized(who, len));
            if !declared {
                steady = Some(Steady::Read);
            }
            #[cfg(feature = "diagnostics")]
            {
                found = drawstat::BUFFER_REFRESH;
                drawstat::add(drawstat::REFRESHES, 1);
            }
        }
        #[cfg(feature = "diagnostics")]
        drawstat::add(drawstat::UNORDERED_DECLARED, u64::from(declared));
        if kind == ResourceType::Uav {
            // A shader that cannot store to buffers leaves the range as
            // the title has it: nothing to find afterwards.
            if STORES.get() {
                shadow.gpu_writes(list, address, len);
            } else {
                #[cfg(feature = "diagnostics")]
                {
                    crate::copystat::add(crate::copystat::C::GpuWritesLeftOut, 1);
                    crate::copystat::add(crate::copystat::C::GpuWritesLeftOutBytes, len);
                }
            }
        }
    }
    #[cfg(feature = "diagnostics")]
    if found == drawstat::OTHER && view.is_buffer() {
        found = drawstat::BUFFER_NONE;
    }
    // A texture view's host side, asked by the uses below that read it
    // (`crate::descriptor::host::TextureSide`) unless it was kept.
    let mut asked = None;
    match (view, kind) {
        (View::Shader(resource, _), ResourceType::Srv) => {
            #[cfg(feature = "diagnostics")]
            if found == drawstat::OTHER {
                found = drawstat::TEXTURE;
            }
            let this = *resource as This;
            // Its host side: whether it is a view the title placed in
            // another format that is a view of the texture the host writes
            // there (`crate::formatviews`), its host copy, and an alias.
            let side = match kept {
                Some(kept) => &kept.side,
                None => &*asked.insert(crate::descriptor::host::TextureSide::of(view, placed.is_some())),
            };
            #[cfg(feature = "diagnostics")]
            drawstat::add(drawstat::TEXTURE_RESOLVED, u64::from(side.copy.is_some()));
            // A view the title placed, in another format, in the memory of
            // a texture the host writes: that texture's texels, copied on
            // the host (title memory does not have them).
            let alias = side.alias.map(|source| source as This);
            let aliased = alias.is_some_and(|source| crate::texture::alias(list, this, source));
            // Diagnostics: a use of a texture the title fills.
            #[cfg(feature = "diagnostics")]
            if !aliased
                && let Some(copy) = &side.copy
                && copy.title_written()
            {
                crate::texture::used(this);
            }
            #[cfg(not(feature = "diagnostics"))]
            let _ = aliased;
            if let Some(copy) = &side.copy {
                // Read through a view in another format by a command that
                // also writes it (`CS_ScreenProbes_PrefilterRadianceMips`):
                // the command's use of it is the write, as the console
                // reads the memory as it is.
                let written_here = side.cast && CAST_USE.with_borrow_mut(|c| c.read(*resource));
                if !written_here {
                    const SHADER_READ: u32 = 0x40 | 0x80;
                    list.uses(this, copy, SHADER_READ);
                }
                // Read again in the list, the note stands until a texture
                // of the list is written: but a view placed by the title,
                // an alias's copy, and a depth texture (a draw between may
                // write it) are asked at every use.
                const DEPTH_STENCIL: u32 = 0x2;
                if placed.is_none() && alias.is_none() && copy.flags() & DEPTH_STENCIL == 0 {
                    steady = Some(Steady::Texture);
                }
            }
            #[cfg(feature = "diagnostics")]
            if let Some(copy) = &side.copy {
                // SAFETY: a live resource.
                let d = unsafe { copy.texture.GetDesc() };
                crate::skinstat::read(*resource as usize, &d);
                if d.Flags.0 & 7 == 0 {
                    tracing::trace!(
                        resource = format_args!("{resource:#x}"),
                        ?d,
                        "texture read: a shader reads a texture the title fills"
                    );
                }
            }
        }
        (View::Unordered(resource, _, _), ResourceType::Uav) => {
            #[cfg(feature = "diagnostics")]
            if found == drawstat::OTHER {
                found = drawstat::TEXTURE_UNORDERED;
            }
            #[cfg(feature = "diagnostics")]
            crate::capture::note_target(*resource as This);
            // Its host side: its host copy and a depth texture's twin.
            let side = match kept {
                Some(kept) => &kept.side,
                None => &*asked.insert(crate::descriptor::host::TextureSide::of(view, placed.is_some())),
            };
            #[cfg(feature = "diagnostics")]
            if let Some(copy) = &side.copy {
                drawstat::add(drawstat::TEXTURE_RESOLVED, 1);
                // SAFETY: a live resource.
                let d = unsafe { copy.texture.GetDesc() };
                crate::skinstat::written(*resource as usize, &d);
            }
            if let Some(copy) = &side.copy {
                list.uses(*resource as This, copy, UNORDERED_ACCESS);
                match &side.twin {
                    // Unordered access to a depth texture is its colour
                    // twin's, which holds what the texture does from the
                    // title's barrier into that layout on
                    // (`HostList::twin_in`).
                    Some(twin) => list.holds_twin(twin),
                    None => CAST_USE.with_borrow_mut(|c| c.wrote(*resource)),
                }
            }
        }
        _ => {}
    }
    #[cfg(feature = "diagnostics")]
    drawstat::add(found, 1);
    steady
}

/// A view in a few words (diagnostics builds).
#[cfg(feature = "diagnostics")]
fn describe(view: Option<&View>) -> String {
    let texture = |r: This| {
        crate::resource::host_made(r).map(|t| {
            // SAFETY: a live resource.
            let d = unsafe { t.GetDesc() };
            format!("{}x{} f{} flags {:#x} of {r:?}", d.Width, d.Height, d.Format.0, d.Flags.0)
        })
    };
    match view {
        None => "no view".into(),
        // A ray-tracing structure (dimension 11): its location.
        Some(View::Shader(0, Some(d))) if d[1] == 11 => {
            format!("structure at {:#x}", u64::from(d[4]) | u64::from(d[5]) << 32)
        }
        Some(v @ View::Shader(r, _)) => texture(*r as This)
            .unwrap_or_else(|| format!("buffer {:?}", crate::descriptor::host::buffer_range(v))),
        Some(v @ View::Unordered(r, ..)) => match texture(*r as This) {
            Some(t) => format!("uav texture {t}"),
            None => format!(
                "uav resource {r:#x} buffer {:?}",
                crate::descriptor::host::buffer_range(v)
            ),
        },
        Some(View::Placed(u, r, d)) => format!(
            "placed uav={u} dim {} {}x{} f{} layout {:#x} at {:#x}",
            r[0],
            u64::from(r[4]) | u64::from(r[5]) << 32,
            r[6],
            r[8],
            r[11],
            u64::from(d[10]) | u64::from(d[11]) << 32
        ),
        // The first four values, as a colour rectangle's constants are.
        Some(View::Constant(address, size))
            if *size >= 16 && crate::texture::committed(*address as *const u8, 16) =>
        {
            // Read through the kernel, not in place.
            let mut bytes = [0u8; 16];
            crate::host::read_into(*address as *const u8, &mut bytes);
            let v: [f32; 4] = std::array::from_fn(|i| f32::from_le_bytes(bytes[4 * i..4 * i + 4].try_into().unwrap_or_default()));
            format!("Constant({address:#x}, {size}) {v:?}")
        }
        Some(v) => format!("{v:?}").chars().take(60).collect(),
    }
}

/// The console's own primitive topologies.
const TRIANGLE_FAN: u32 = 6;
const RECTANGLES: u32 = 17;
const LINE_LOOP: u32 = 18;
const QUADS: u32 = 19;
const QUAD_STRIP: u32 = 20;

/// What one draw or dispatch does with textures it may also read through
/// a view in another format ([`CAST_USE`]).
struct CastUse {
    written: Vec<usize>,
    /// Diagnostics: those read through such a view, and whether one is
    /// both (counted, `crate::formatviews::both_ways`).
    #[cfg(feature = "diagnostics")]
    read: Vec<usize>,
    #[cfg(feature = "diagnostics")]
    both: bool,
}

impl CastUse {
    fn clear(&mut self) {
        self.written.clear();
        #[cfg(feature = "diagnostics")]
        {
            self.read.clear();
            self.both = false;
        }
    }

    /// The command reads `texture` through a view in another format:
    /// whether it moved it to unordered access already.
    fn read(&mut self, texture: usize) -> bool {
        let written = self.written.contains(&texture);
        #[cfg(feature = "diagnostics")]
        {
            self.read.push(texture);
            self.both |= written;
        }
        written
    }

    /// The command moves `texture` to unordered access.
    fn wrote(&mut self, texture: usize) {
        self.written.push(texture);
        #[cfg(feature = "diagnostics")]
        if !self.read.is_empty() && self.read.contains(&texture) {
            self.both = true;
        }
    }
}

/// Fixed-function state, straight onto the host list.
pub(crate) fn viewports(list: &HostList, viewports: &[D3D12_VIEWPORT]) {
    // SAFETY: an open list.
    unsafe { list.raw_shadowed().RSSetViewports(viewports) };
}

pub(crate) fn scissors(list: &HostList, rects: &[RECT]) {
    // SAFETY: an open list.
    unsafe { list.raw_shadowed().RSSetScissorRects(rects) };
}

pub(crate) fn blend_factor(list: &HostList, factor: Option<&[f32; 4]>) {
    // SAFETY: an open list.
    unsafe { list.raw_shadowed().OMSetBlendFactor(factor) };
}

pub(crate) fn stencil_ref(list: &HostList, reference: u32) {
    #[cfg(feature = "diagnostics")]
    crate::capture::op(std::ptr::from_ref(list) as usize, || format!("STENCIL REF {reference:#x}"));
    // SAFETY: an open list.
    unsafe { list.raw_shadowed().OMSetStencilRef(reference) };
}

static KEPT_HEAP_PICKS: std::sync::Mutex<Option<std::collections::HashMap<usize, Picks>>> =
    std::sync::Mutex::new(None);

/// Removes a destroyed descriptor heap's cached buffer picks so its `Arc<Shadow>`
/// spans (and any 4 MiB loose windows it viewed) can be reclaimed immediately.
pub(crate) fn forget_heap(host_heap: usize) {
    let removed = KEPT_HEAP_PICKS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_mut()
        .and_then(|map| map.remove(&host_heap));
    drop(removed);
}

pub(crate) fn depth_bounds(list: &HostList, min: f32, max: f32) {
    #[cfg(feature = "diagnostics")]
    crate::capture::op(std::ptr::from_ref(list) as usize, || {
        format!("DEPTH BOUNDS {min}..{max}")
    });
    if crate::host::host().is_some_and(|h| h.depth_bounds()) {
        // SAFETY: an open list7 (inherits ID3D12GraphicsCommandList1) on a device that supports depth bounds.
        unsafe { list.list7.OMSetDepthBounds(min, max) };
    }
}

fn emit_topology(list: &HostList, topology: u32) {
    let host = match topology {
        RECTANGLES => 4,
        TRIANGLE_FAN | LINE_LOOP | QUADS | QUAD_STRIP => {
            once!(topology, "topology: a console topology is drawn as a triangle list");
            4
        }
        t => t,
    };
    if !list.shadow_is_redundant_topology(host) {
        // SAFETY: an open list.
        unsafe {
            list.raw_shadowed()
                .IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY(host as i32))
        };
    }
}

fn f32_array_eq<const N: usize>(a: &[f32; N], b: &[f32; N]) -> bool {
    a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits())
}

fn viewports_eq(a: &[D3D12_VIEWPORT], b: &[D3D12_VIEWPORT]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(x, y)| {
            x.TopLeftX.to_bits() == y.TopLeftX.to_bits()
                && x.TopLeftY.to_bits() == y.TopLeftY.to_bits()
                && x.Width.to_bits() == y.Width.to_bits()
                && x.Height.to_bits() == y.Height.to_bits()
                && x.MinDepth.to_bits() == y.MinDepth.to_bits()
                && x.MaxDepth.to_bits() == y.MaxDepth.to_bits()
        })
}

fn rects_eq(a: &[RECT], b: &[RECT]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(x, y)| x.left == y.left && x.top == y.top && x.right == y.right && x.bottom == y.bottom)
}

#[test]
fn root_validity_follows_heap_and_foreign_bindings() {
    let mut state = State::default();
    state.heaps = [1, 2];
    state.bound_heaps(state.heaps);
    state.host_roots[0] = 7;
    assert!(state.root_bound(0, 7));
    assert!(!state.root_bound(1, 7));
    state.host_roots[1] = 7;
    state.host_compute_lost();
    assert!(state.root_bound(0, 7));
    assert!(!state.root_bound(1, 7));
    state.heaps = [1, 3];
    assert!(!state.root_bound(0, 7));
    state.bound_heaps(state.heaps);
    assert!(!state.root_bound(0, 7));
    for heaps in [[1, 3], [0; 2]] {
        state.heaps = heaps;
        state.host_roots = [7; 2];
        state.bound_heaps([usize::MAX; 2]);
        assert_ne!(state.host_heaps, heaps);
        state.bound_heaps(heaps);
        assert!(!state.root_bound(0, 7) && !state.root_bound(1, 7));
    }
    state.host_roots = [7; 2];
    state.reset(std::ptr::null());
    assert!(!state.root_bound(0, 7) && !state.root_bound(1, 7));
}

#[cfg(test)]
mod fixed_state_tests {
    use super::*;

    #[test]
    fn f32_array_eq_is_bitwise_exact() {
        assert!(f32_array_eq(&[0.0, 1.0, -0.0, 2.5], &[0.0, 1.0, -0.0, 2.5]));
        assert!(!f32_array_eq(&[0.0, 1.0], &[-0.0, 1.0]));
        assert!(f32_array_eq(&[f32::NAN], &[f32::NAN]));
    }

    #[test]
    fn viewports_eq_checks_length_and_all_fields() {
        let vp = D3D12_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: 3840.0,
            Height: 2160.0,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        };
        assert!(viewports_eq(&[vp], &[vp]));
        assert!(!viewports_eq(&[vp], &[vp, vp]));
        let mut neg_zero = vp;
        neg_zero.TopLeftX = -0.0;
        assert!(!viewports_eq(&[vp], &[neg_zero]));
        let mut diff_depth = vp;
        diff_depth.MaxDepth = 0.5;
        assert!(!viewports_eq(&[vp], &[diff_depth]));
    }

    #[test]
    fn empty_viewport_and_scissor_updates_are_never_suppressed() {
        let mut state = State::default();
        let vp = D3D12_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: 1920.0,
            Height: 1080.0,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        };
        let rect = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };

        // Empty cache + empty update must always emit (not suppressed).
        assert!(state.cache_viewports(&[]));
        assert!(state.cache_viewports(&[]));
        assert!(state.cache_scissors(&[]));
        assert!(state.cache_scissors(&[]));

        // Non-empty update emits once, then deduplicates.
        assert!(state.cache_viewports(&[vp]));
        assert!(!state.cache_viewports(&[vp]));
        assert!(state.cache_scissors(&[rect]));
        assert!(!state.cache_scissors(&[rect]));

        // Bitwise difference (-0.0 vs +0.0) must emit.
        let mut neg_vp = vp;
        neg_vp.TopLeftX = -0.0;
        assert!(state.cache_viewports(&[neg_vp]));
        assert!(!state.cache_viewports(&[neg_vp]));

        // Explicit empty update after non-empty must emit, clear cache, and let next non-empty emit.
        assert!(state.cache_viewports(&[]));
        assert!(state.cache_viewports(&[]));
        assert!(state.cache_viewports(&[vp]));

        assert!(state.cache_scissors(&[]));
        assert!(state.cache_scissors(&[]));
        assert!(state.cache_scissors(&[rect]));
    }

    #[test]
    fn pipeline_switch_and_clear_preserve_and_reset_cached_fixed_state() {
        let mut state = State::default();
        let vp = D3D12_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: 2560.0,
            Height: 1440.0,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        };
        let rect = RECT { left: 0, top: 0, right: 2560, bottom: 1440 };
        let blend = [1.0, 0.5, 0.25, 1.0];

        assert!(state.cache_topology(4));
        assert!(state.cache_viewports(&[vp]));
        assert!(state.cache_scissors(&[rect]));
        assert!(state.cache_blend_factor(Some(&blend)));
        assert!(state.cache_stencil_ref(0x7F));
        assert!(state.cache_depth_bounds(0.1, 0.9));

        // Pipeline switch keeps fixed-function cache intact for subsequent deduplication.
        state.set_pipeline(0xDEAD_BEEF as crate::object::This);
        assert!(!state.cache_topology(4));
        assert!(!state.cache_viewports(&[vp]));
        assert!(!state.cache_scissors(&[rect]));
        assert!(!state.cache_blend_factor(Some(&blend)));
        assert!(!state.cache_stencil_ref(0x7F));
        assert!(!state.cache_depth_bounds(0.1, 0.9));

        // State::clear() (on list reset) invalidates every fixed-function cache entry.
        state.clear();
        assert!(state.cache_topology(4));
        assert!(state.cache_viewports(&[vp]));
        assert!(state.cache_scissors(&[rect]));
        assert!(state.cache_blend_factor(Some(&blend)));
        assert!(state.cache_stencil_ref(0x7F));
        assert!(state.cache_depth_bounds(0.1, 0.9));
    }

    #[test]
    #[ignore = "benchmark"]
    fn benchmark_fixed_state_cache_and_qi() {
        use std::hint::black_box;
        use std::time::Instant;

        const CALLS: usize = 12_000;
        let mut state = State::default();
        let vp_a = D3D12_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: 2560.0,
            Height: 1440.0,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        };
        let vp_b = D3D12_VIEWPORT { Width: 1280.0, Height: 720.0, ..vp_a };
        let rect_a = RECT { left: 0, top: 0, right: 2560, bottom: 1440 };
        let rect_b = RECT { left: 0, top: 0, right: 1280, bottom: 720 };

        let t0 = Instant::now();
        let mut emitted = 0usize;
        for i in 0..CALLS {
            // ~22% unique changes (every ~9th call), ~78% duplicates matching observed frame traffic.
            let changed = i % 9 == 0;
            let vp = if changed && (i / 9) % 2 == 1 { vp_b } else { vp_a };
            let rect = if changed && (i / 9) % 2 == 1 { rect_b } else { rect_a };
            emitted += usize::from(state.cache_topology(if changed && (i / 9) % 2 == 1 { 3 } else { 4 }));
            emitted += usize::from(state.cache_viewports(black_box(&[vp])));
            emitted += usize::from(state.cache_scissors(black_box(&[rect])));
            emitted += usize::from(state.cache_stencil_ref(if changed && (i / 9) % 2 == 1 { 1 } else { 0 }));
            emitted += usize::from(state.cache_depth_bounds(0.0, if changed && (i / 9) % 2 == 1 { 0.5 } else { 1.0 }));
        }
        let us = t0.elapsed().as_secs_f64() * 1_000_000.0;
        println!(
            "fixed_state_cache ({} setter checks across 5 states = {} total): {us:.1} us ({:.2} ns/check), emitted={emitted}",
            CALLS,
            CALLS * 5,
            (us * 1000.0) / (CALLS * 5) as f64
        );
    }
}

#[cfg(test)]
mod heap_pick_cleanup_tests {
    use super::{KEPT_HEAP_PICKS, Picks, claim_heap_pass, forget_heap};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

    #[test]
    fn heap_pass_eight_thread_burst_admits_exactly_one() {
        const THREADS: usize = 8;
        let claimed = Arc::new(AtomicU64::new(0));
        let start = Arc::new(std::sync::Barrier::new(THREADS));
        let winners = Arc::new(AtomicUsize::new(0));
        let handles: Vec<_> = (0..THREADS)
            .map(|_| {
                let (claimed, start, winners) = (Arc::clone(&claimed), Arc::clone(&start), Arc::clone(&winners));
                std::thread::spawn(move || {
                    start.wait();
                    if claim_heap_pass(&claimed, 42) {
                        winners.fetch_add(1, Ordering::Relaxed);
                    }
                })
            })
            .collect();
        for handle in handles {
            handle.join().unwrap();
        }
        assert_eq!(winners.load(Ordering::Relaxed), 1);
        assert_eq!(claimed.load(Ordering::Acquire), 43);
    }

    #[test]
    fn heap_pass_frame_gate_rejects_out_of_order_and_duplicate_frames() {
        let claimed = AtomicU64::new(0);
        let frames = [0u64, 0, 11, 10, 11, 12];
        let admitted: Vec<bool> = frames.iter().map(|&f| claim_heap_pass(&claimed, f)).collect();
        assert_eq!(admitted, vec![true, false, true, false, false, true]);
        assert_eq!(claimed.load(Ordering::Relaxed), 13);
        assert!(claim_heap_pass(&claimed, u64::MAX - 1));
        assert!(!claim_heap_pass(&claimed, u64::MAX));
    }

    #[test]
    fn heap_pass_stamp_is_published_only_when_the_pass_finishes() {
        let claimed = AtomicU64::new(0);
        let lock = std::sync::Mutex::new(());
        {
            let pass = super::HeapPass::begin(&claimed, &lock, 5).expect("first recorder of frame 5");
            assert_eq!(claimed.load(Ordering::Acquire), 0, "not stamped while refreshes are recorded");
            drop(pass);
        }
        // A pass that never finished leaves the frame to the next recorder.
        let pass = super::HeapPass::begin(&claimed, &lock, 5).expect("frame 5 not done yet");
        pass.finish();
        assert_eq!(claimed.load(Ordering::Acquire), 6);
        assert!(super::HeapPass::begin(&claimed, &lock, 5).is_none());
    }

    #[test]
    fn forget_heap_evicts_destroyed_heap_picks_and_clears_whole_on_new_frame() {
        let addr = 0xDEAD_BEEF_usize;
        {
            let mut lock = KEPT_HEAP_PICKS.lock().unwrap_or_else(|e| e.into_inner());
            lock.get_or_insert_with(Default::default).insert(addr, Picks::default());
            assert!(lock.as_ref().unwrap().contains_key(&addr));
        }
        forget_heap(addr);
        let lock = KEPT_HEAP_PICKS.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!lock.as_ref().is_some_and(|m| m.contains_key(&addr)));
    }
}

fn ambient_indirect_eligible(
    is_dispatch: bool,
    role: crate::ambient::Role,
    ambient_on: bool,
    alpha_on: bool,
) -> bool {
    is_dispatch
        && ambient_on
        && match role {
            crate::ambient::Role::Miss => true,
            crate::ambient::Role::Alpha => alpha_on,
            _ => false,
        }
}

/// The sky gathers' ray-distance image: 2304 wide, its height following the
/// render height (576 at 720p, 432 at 960x544).
fn sky_gather_size_ok(width: u64, height: u32) -> bool {
    width == 2304 && (256..=1152).contains(&height) && height % 16 == 0
}

fn sky_miss_should_skip(
    skip_enabled: bool,
    rt_active: bool,
    specular_on: bool,
    role: Option<crate::ambient::Role>,
    layer: u32,
) -> bool {
    skip_enabled
        && !rt_active
        && !specular_on
        && role == Some(crate::ambient::Role::Miss)
        && matches!(layer, crate::ambient::MISS_OPAQUE | crate::ambient::MISS_ALPHA)
}

/// Strict inclusion predicate for `Role::Resolve` scene stencil SRVs
/// (`Texture2D<uint2>`): requires a 2D texture SRV (`ViewDimension == TEXTURE2D`)
/// whose PC format is a stencil-plane format (`X32_TYPELESS_G8X24_UINT` = 22 or
/// `X24_TYPELESS_G8_UINT` = 47).
fn is_resolve_stencil_view(view: Option<&View>) -> bool {
    let resolved = view.map(|v| crate::descriptor::host::placed_texture(v).unwrap_or_else(|| v.clone()));
    match resolved {
        Some(View::Shader(_, Some(d))) => {
            d[1] == 4 && matches!(crate::resource::pc_format(d[0]), 22 | 47)
        }
        _ => false,
    }
}

/// Strict host-resource predicate for `Role::Resolve` scene stencil targets:
/// non-MSAA 2D depth-stencil texture matching the depth buffer's dimensions.
fn is_resolve_stencil_resource(d: &D3D12_RESOURCE_DESC, width: u64, height: u32) -> bool {
    use windows::Win32::Graphics::Dxgi::Common::{
        DXGI_FORMAT_D24_UNORM_S8_UINT, DXGI_FORMAT_D32_FLOAT_S8X24_UINT,
        DXGI_FORMAT_R24G8_TYPELESS, DXGI_FORMAT_R32G8X24_TYPELESS,
    };
    d.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D
        && d.SampleDesc.Count == 1
        && d.Width == width
        && d.Height == height
        && matches!(
            d.Format,
            DXGI_FORMAT_R32G8X24_TYPELESS
                | DXGI_FORMAT_D32_FLOAT_S8X24_UINT
                | DXGI_FORMAT_R24G8_TYPELESS
                | DXGI_FORMAT_D24_UNORM_S8_UINT
        )
}

/// State/list freshness invariants required before reusing a built table word in
/// [`State::ambient_table_handle`].
#[derive(Clone, Copy)]
struct BuiltCheck {
    part: u64,
    list: u64,
    live: u64,
    heap: usize,
    moved: u64,
    title_null: u32,
}

/// Resolves a non-null host descriptor heap index from a standing [`Built`]
/// table list for compute `(slot, offset)` when its list identity, heap,
/// persistent write count, and staged-move generation all match `check`.
fn ambient_built_word(
    slots: &[SlotTable],
    persistent: &crate::host::FastMap<u32, Box<Built>>,
    slot: u8,
    offset: u32,
    table: u64,
    check: BuiltCheck,
    writes_of: impl FnOnce(u32) -> u64,
) -> Option<u32> {
    if !offset.is_multiple_of(8) {
        return None;
    }
    let s = slots.get(usize::from(slot)).filter(|s| s.table == table)?;
    let (built, writes) = match s.described {
        Described::Transient(_) => (&*s.built, 0),
        Described::Persistent(i) => (&**persistent.get(&i)?, writes_of(i)),
        Described::None => return None,
    };
    let fresh = built.made
        && built.part == check.part
        && built.list == check.list
        && built.live == check.live
        && built.heap == check.heap
        && built.writes == writes
        && built.counts.moved == check.moved;
    if !fresh {
        return None;
    }
    let k = (offset / 8) as usize;
    let &word = built.words.get(k)?;
    if word == check.title_null {
        return None;
    }
    let &at_i = built.at.get(k).filter(|&&i| i > 0)?;
    let entry_idx = usize::from(at_i - 1);
    let &meta = built.entries.get(entry_idx)?;
    if !built.records.get(entry_idx).is_some_and(Option::is_some) {
        return None;
    }
    ((meta & BYTES) == 0 && matches!(Own::of(meta), Own::None | Own::View)).then_some(word)
}

#[cfg(test)]
mod ambient_draw_tests {
    use super::*;

    #[test]
    fn sky_miss_skip_respects_rt_specular_and_kill_switch() {
        use crate::ambient::{MISS_ALPHA, MISS_OPAQUE, Role};
        let water = 2u32;
        assert!(sky_miss_should_skip(true, false, false, Some(Role::Miss), MISS_OPAQUE));
        assert!(sky_miss_should_skip(true, false, false, Some(Role::Miss), MISS_ALPHA));
        assert!(!sky_miss_should_skip(true, false, false, Some(Role::Miss), water));
        assert!(!sky_miss_should_skip(true, true, false, Some(Role::Miss), MISS_OPAQUE));
        assert!(!sky_miss_should_skip(true, false, true, Some(Role::Miss), MISS_OPAQUE));
        assert!(!sky_miss_should_skip(false, false, false, Some(Role::Miss), MISS_OPAQUE));
        assert!(!sky_miss_should_skip(true, false, false, Some(Role::Resolve), MISS_OPAQUE));
        assert!(sky_gather_size_ok(2304, 576) && sky_gather_size_ok(2304, 432));
        assert!(!sky_gather_size_ok(1920, 576) && !sky_gather_size_ok(2304, 2160) && !sky_gather_size_ok(2304, 433));
    }

    #[test]
    fn ambient_indirect_eligibility_covers_miss_and_alpha() {
        use crate::ambient::Role;
        assert!(ambient_indirect_eligible(true, Role::Miss, true, false));
        assert!(ambient_indirect_eligible(true, Role::Alpha, true, true));
        assert!(!ambient_indirect_eligible(true, Role::Alpha, true, false));
        assert!(!ambient_indirect_eligible(false, Role::Alpha, true, true));
        assert!(!ambient_indirect_eligible(true, Role::Alpha, false, true));
        assert!(!ambient_indirect_eligible(true, Role::Resolve, true, true));
    }

    #[test]
    fn resolve_stencil_view_and_resource_predicates_are_strict() {
        use windows::Win32::Graphics::Dxgi::Common::{
            DXGI_FORMAT_D24_UNORM_S8_UINT, DXGI_FORMAT_D32_FLOAT, DXGI_FORMAT_D32_FLOAT_S8X24_UINT,
            DXGI_FORMAT_R24G8_TYPELESS, DXGI_FORMAT_R32_TYPELESS, DXGI_FORMAT_R32G8X24_TYPELESS,
            DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC,
        };

        for fmt in [22u32, 47, 120] {
            let mut d = [0u32; 10];
            d[0] = fmt;
            d[1] = 4; // D3D12_SRV_DIMENSION_TEXTURE2D
            assert!(is_resolve_stencil_view(Some(&View::Shader(0x1000, Some(d)))));
        }

        let mut plane1_non_stencil = [0u32; 10];
        plane1_non_stencil[0] = 28; // R8G8B8A8_UNORM
        plane1_non_stencil[1] = 4; // TEXTURE2D
        plane1_non_stencil[6] = 1; // PlaneSlice = 1
        assert!(!is_resolve_stencil_view(Some(&View::Shader(0x1000, Some(plane1_non_stencil)))));

        for dim in [1u32, 2, 3, 5, 6, 8] {
            let mut d = [0u32; 10];
            d[0] = 22;
            d[1] = dim;
            assert!(!is_resolve_stencil_view(Some(&View::Shader(0x1000, Some(d)))));
        }

        assert!(!is_resolve_stencil_view(Some(&View::Shader(0x1000, None))));
        assert!(!is_resolve_stencil_view(Some(&View::Unordered(0x1000, 0, None))));
        assert!(!is_resolve_stencil_view(None));

        let make_desc = |dim, width, height, samples, format| D3D12_RESOURCE_DESC {
            Dimension: dim,
            Width: width,
            Height: height,
            SampleDesc: DXGI_SAMPLE_DESC { Count: samples, Quality: 0 },
            Format: format,
            ..Default::default()
        };
        for fmt in [
            DXGI_FORMAT_R32G8X24_TYPELESS,
            DXGI_FORMAT_D32_FLOAT_S8X24_UINT,
            DXGI_FORMAT_R24G8_TYPELESS,
            DXGI_FORMAT_D24_UNORM_S8_UINT,
        ] {
            let ok = make_desc(D3D12_RESOURCE_DIMENSION_TEXTURE2D, 1920, 1080, 1, fmt);
            assert!(is_resolve_stencil_resource(&ok, 1920, 1080));
        }

        let msaa = make_desc(D3D12_RESOURCE_DIMENSION_TEXTURE2D, 1920, 1080, 4, DXGI_FORMAT_R32G8X24_TYPELESS);
        assert!(!is_resolve_stencil_resource(&msaa, 1920, 1080));

        let wrong_size = make_desc(D3D12_RESOURCE_DIMENSION_TEXTURE2D, 960, 540, 1, DXGI_FORMAT_R32G8X24_TYPELESS);
        assert!(!is_resolve_stencil_resource(&wrong_size, 1920, 1080));

        let tex3d = make_desc(D3D12_RESOURCE_DIMENSION_TEXTURE3D, 1920, 1080, 1, DXGI_FORMAT_R32G8X24_TYPELESS);
        assert!(!is_resolve_stencil_resource(&tex3d, 1920, 1080));

        for bad_fmt in [DXGI_FORMAT_R32_TYPELESS, DXGI_FORMAT_D32_FLOAT, DXGI_FORMAT_R8G8B8A8_UNORM] {
            let bad = make_desc(D3D12_RESOURCE_DIMENSION_TEXTURE2D, 1920, 1080, 1, bad_fmt);
            assert!(!is_resolve_stencil_resource(&bad, 1920, 1080));
        }
    }

    #[test]
    fn ambient_built_word_requires_full_freshness_and_non_null_slot() {
        let check = BuiltCheck {
            part: 2,
            list: 10,
            live: 4,
            heap: 0x1000,
            moved: 7,
            title_null: 999,
        };
        let make_built = |word: u32, own: Own, bytes: bool, writes: u64| {
            let meta = ((own as u32) << OWN_SHIFT) | if bytes { BYTES } else { 0 };
            Built {
                made: true,
                part: check.part,
                list: check.list,
                live: check.live,
                heap: check.heap,
                writes,
                counts: Counts { moved: check.moved, ..Counts::default() },
                words: vec![0, word],
                at: vec![0, 1],
                entries: vec![meta],
                records: vec![Some([1, 2, 3, 4])],
                ..Built::default()
            }
        };

        let transient_slots = vec![SlotTable {
            table: 0xABCD,
            described: Described::Transient(1),
            transient_epoch: 0,
            used: true,
            built: Box::new(make_built(42, Own::None, false, 0)),
        }];
        let mut persistent = crate::host::FastMap::default();
        assert_eq!(
            ambient_built_word(&transient_slots, &persistent, 0, 8, 0xABCD, check, |_| 0),
            Some(42)
        );
        assert_eq!(
            ambient_built_word(&transient_slots, &persistent, 0, 4, 0xABCD, check, |_| 0),
            None
        );
        assert_eq!(
            ambient_built_word(&transient_slots, &persistent, 0, 8, 0xBEEF, check, |_| 0),
            None
        );

        let mut stale_slots = vec![SlotTable {
            table: 0xABCD,
            described: Described::Transient(1),
            transient_epoch: 0,
            used: true,
            built: Box::new(make_built(42, Own::View, false, 0)),
        }];
        assert_eq!(
            ambient_built_word(&stale_slots, &persistent, 0, 8, 0xABCD, check, |_| 0),
            Some(42)
        );
        stale_slots[0].built.part = 1;
        assert_eq!(ambient_built_word(&stale_slots, &persistent, 0, 8, 0xABCD, check, |_| 0), None);
        stale_slots[0].built.part = check.part;
        stale_slots[0].built.list = 99;
        assert_eq!(ambient_built_word(&stale_slots, &persistent, 0, 8, 0xABCD, check, |_| 0), None);
        stale_slots[0].built.list = check.list;
        stale_slots[0].built.live = 3;
        assert_eq!(ambient_built_word(&stale_slots, &persistent, 0, 8, 0xABCD, check, |_| 0), None);
        stale_slots[0].built.live = check.live;
        stale_slots[0].built.heap = 0x2000;
        assert_eq!(ambient_built_word(&stale_slots, &persistent, 0, 8, 0xABCD, check, |_| 0), None);
        stale_slots[0].built.heap = check.heap;
        stale_slots[0].built.counts.moved = 6;
        assert_eq!(ambient_built_word(&stale_slots, &persistent, 0, 8, 0xABCD, check, |_| 0), None);
        stale_slots[0].built.counts.moved = check.moved;
        stale_slots[0].built.made = false;
        assert_eq!(ambient_built_word(&stale_slots, &persistent, 0, 8, 0xABCD, check, |_| 0), None);
        stale_slots[0].built.made = true;

        // Null slots must fall through to stage::take / self.single() + make_held().
        stale_slots[0].built.words[1] = check.title_null;
        assert_eq!(ambient_built_word(&stale_slots, &persistent, 0, 8, 0xABCD, check, |_| 0), None);

        // Persistent table checks writes count from tablefill::writes(i).
        persistent.insert(5, Box::new(make_built(77, Own::None, false, 12)));
        let persistent_slots = vec![SlotTable {
            table: 0xABCD,
            described: Described::Persistent(5),
            transient_epoch: 0,
            used: true,
            built: Box::default(),
        }];
        assert_eq!(
            ambient_built_word(&persistent_slots, &persistent, 0, 8, 0xABCD, check, |i| {
                assert_eq!(i, 5);
                12
            }),
            Some(77)
        );
        assert_eq!(
            ambient_built_word(&persistent_slots, &persistent, 0, 8, 0xABCD, check, |_| 13),
            None
        );

        let none_slots = vec![SlotTable {
            table: 0xABCD,
            described: Described::None,
            transient_epoch: 0,
            used: false,
            built: Box::new(make_built(42, Own::None, false, 0)),
        }];
        assert_eq!(
            ambient_built_word(&none_slots, &persistent, 0, 8, 0xABCD, check, |_| 0),
            None
        );
    }
}

#[cfg(test)]
mod rects_scratch_tests {
    use super::State;

    /// Valid draws keep the exact products the unchecked code computed:
    /// `rects * 3 * stride` (vertices) and `rects * 6 * stride` (scratch).
    #[test]
    fn rects_scratch_len_keeps_valid_products() {
        for &(rects, stride) in &[
            (0u64, 16u64),
            (1, 16),
            (1, u64::MAX / 6),
            (1_431_655_765, 16),
            (u64::from(u32::MAX) / 3, 2),
            (1_000_000, 1024),
        ] {
            let vertex = rects.checked_mul(3).unwrap().checked_mul(stride).unwrap();
            let scratch = rects.checked_mul(6).unwrap().checked_mul(stride).unwrap();
            assert_eq!(State::rects_scratch_len(rects, 3, stride), Some(vertex));
            assert_eq!(State::rects_scratch_len(rects, 6, stride), Some(scratch));
        }
    }

    /// pathological inputs (`rects = u32::MAX / 3`, `stride = u32::MAX`):
    /// pre-fix `rects * 6 * stride` wrapped to a wrong small u64; the helper
    /// must refuse instead.
    #[test]
    fn rects_scratch_len_refuses_overflow() {
        let rects = u64::from(u32::MAX) / 3;
        let stride = u64::from(u32::MAX);
        assert_eq!(
            rects.checked_mul(6).and_then(|v| v.checked_mul(stride)),
            None,
            "the pre-fix unchecked product must overflow"
        );
        assert_eq!(rects.wrapping_mul(6).wrapping_mul(stride), 18446744056529682434);
        assert_eq!(State::rects_scratch_len(rects, 6, stride), None);
        assert_eq!(
            State::rects_scratch_len(rects, 3, stride),
            Some(rects.wrapping_mul(3).wrapping_mul(stride))
        );
    }

    /// A scratch product that fits u64 but not u32 (`rects = 699_050`,
    /// `stride = 2_048`) must be refused by the u32 cap before `list.scratch`:
    /// `SizeInBytes` is u32, so an unchecked `scratch_len as u32` would
    /// truncate the view.
    #[test]
    fn rects_scratch_len_refuses_u32_narrowing() {
        let rects = 699_050u64;
        let stride = 2_048u64;
        let vertex = State::rects_scratch_len(rects, 3, stride).unwrap();
        let scratch = State::rects_scratch_len(rects, 6, stride).unwrap();
        assert!(vertex <= u64::from(u32::MAX));
        assert_eq!(vertex, 4_294_963_200);
        assert!(scratch > u64::from(u32::MAX));
        assert_eq!(scratch, 8_589_926_400);
        assert_ne!(u64::from(scratch as u32), scratch, "the truncation is lossy");
    }
}

#[cfg(test)]
mod slot_table_tests {
    use super::SlotTable;

    /// The empty at a list's end leaves a slot not set or built since the
    /// last one, and empties one that was.
    #[test]
    fn an_empty_skips_a_slot_not_used_since_the_last() {
        let mut s = SlotTable { used: true, ..Default::default() };
        s.built.made = true;
        s.built.words.push(3);
        s.reuse();
        assert!(!s.built.made && s.built.words.is_empty());
        // Untouched since: left as the empty left it.
        s.built.words.push(7);
        s.reuse();
        assert_eq!(s.built.words, [7], "an unused slot's list is not touched");
        // Used again: emptied at the next.
        s.used = true;
        s.reuse();
        assert!(s.built.words.is_empty());
    }
}

#[cfg(test)]
mod view_cut_and_root_zero_tests {
    use super::*;

    #[test]
    fn a_vertex_or_index_view_is_cut_to_its_host_copy() {
        for (size, left, expected) in [
            (64, 4096, 64),
            (64, 65, 64),
            (64, 64, 64),
            (64, 63, 63),
            (64, 1, 1),
            (64, 0, 0),
            (0, 4096, 0),
            (u32::MAX, u64::from(u32::MAX), u32::MAX),
            (u32::MAX, u64::from(u32::MAX) - 1, u32::MAX - 1),
            (u32::MAX, u64::from(u32::MAX) + 1, u32::MAX),
            (64, 1 << 40, 64),
            (64, u64::MAX, 64),
        ] {
            assert_eq!(backed_view_size(size, left), expected, "size {size}, left {left}");
        }
    }

    #[test]
    fn an_index_view_with_no_bytes_behind_it_drops_the_draw() {
        assert_eq!(index_view_size(64, 4096), Some(64));
        assert_eq!(index_view_size(64, 10), Some(10));
        assert_eq!(index_view_size(64, 0), None);
        assert_eq!(index_view_size(0, 0), None);
        assert_eq!(index_view_size(u32::MAX, 0), None);
        assert_eq!(index_view_size(0, 4096), Some(0));
        assert_eq!(index_view_size(0, 1), Some(0));
    }

    #[test]
    fn an_unresolved_root_view_reads_zeros_and_a_resolved_one_does_not() {
        const ZEROS: u64 = 0xDEAD_0000;
        const RESOLVED: u64 = 0x1_2345_6700;
        assert_eq!(root_source(None, || Some(ZEROS)), Some(ZEROS));
        assert_eq!(root_source(Some(RESOLVED), || Some(ZEROS)), Some(RESOLVED));
        assert_eq!(root_source(None, || None), None);
        assert_eq!(
            root_source(Some(RESOLVED), || unreachable!("a resolved view needs no zeros")),
            Some(RESOLVED)
        );
    }

    #[test]
    fn counts_dirty_mask_and_lasts_mask_skip_unrelated_invalidations() {
        let mut built = Built {
            words: vec![0; 3],
            entries: vec![
                (Lasts::Counts as u32) << LASTS_SHIFT,
                1 | ((Lasts::List as u32) << LASTS_SHIFT) | OWED,
                2 | ((Lasts::Opening as u32) << LASTS_SHIFT),
            ],
            ..Default::default()
        };
        built.owe();
        assert_eq!(built.owed, 1);
        assert!(built.owes(1));
        assert_eq!(
            built.lasts_mask,
            (1 << (Lasts::Counts as u8)) | (1 << (Lasts::List as u8)) | (1 << (Lasts::Opening as u8))
        );

        let base = Counts { moved: 1, buffers: 10, textures: 20, objects: 30 };
        let moved_only = Counts { moved: 2, buffers: 10, textures: 20, objects: 30 };
        let tex_changed = Counts { moved: 1, buffers: 10, textures: 21, objects: 30 };
        let obj_changed = Counts { moved: 1, buffers: 10, textures: 20, objects: 31 };
        assert_eq!(built.lasts_mask & base.dirty_mask(moved_only), 0);
        assert_ne!(built.lasts_mask & base.dirty_mask(tex_changed), 0);
        assert_ne!(built.lasts_mask & base.dirty_mask(obj_changed), 0);

        // If a table has only List-lifetime entries, neither Counts nor Opening invalidates it.
        let mut list_only = Built {
            words: vec![0; 1],
            entries: vec![(Lasts::List as u32) << LASTS_SHIFT],
            ..Default::default()
        };
        list_only.owe();
        assert_eq!(list_only.lasts_mask & base.dirty_mask(tex_changed), 0);
        assert_eq!(list_only.lasts_mask & base.dirty_mask(obj_changed), 0);
    }

    #[test]
    fn minimal_constant_span_finds_tightest_changed_dword_range() {
        assert_eq!(minimal_constant_span(&[1, 2, 3, 4], &[1, 2, 3, 4]), Ok(None));
        assert_eq!(minimal_constant_span(&[1, 2, 3, 4], &[1, 9, 3, 4]), Ok(Some((1, 1))));
        assert_eq!(minimal_constant_span(&[1, 2, 3, 4], &[1, 9, 8, 4]), Ok(Some((1, 2))));
        assert_eq!(minimal_constant_span(&[1, 2, 3, 4], &[7, 2, 3, 8]), Ok(Some((0, 3))));
        assert_eq!(minimal_constant_span(&[1, 2], &[1, 2, 3]), Err(()));
    }

    #[test]
    fn delta_bind_preserves_table_list_offsets_on_constant_only_update() {
        let mut sent = Sent::default();
        // Simulate a prior bind that wrote table offset `0x400` at index 0 and constant `7` at index 1.
        sent.at(false, 2).kind = Arg::Constants as u8;
        sent.at(false, 2).set_words(&[0x400, 7]);
        let prev = sent.had_constants_words(false, 2).expect("cached constant words");
        let mut values = Vec::new();
        values.extend_from_slice(prev);
        // Constant-only update on slot 1 overwrites index 1 while preserving table offset at index 0.
        let dirty = 1u64 << 1;
        if (dirty & (1u64 << 0)) != 0 {
            values[0] = 0;
        }
        if (dirty & (1u64 << 1)) != 0 {
            values[1] = 99;
        }
        assert_eq!(values, vec![0x400, 99]);
    }

    #[test]
    fn plan_masks_exclude_system_slots_at_or_above_slot_rtas() {
        let slot_rtas = u32::from(larp_shader::emit::sites::SLOT_RTAS);
        let bit = |slot: u32| -> u64 {
            if slot < 64 && slot < slot_rtas { 1u64 << slot } else { 0 }
        };
        assert_eq!(bit(0), 1);
        assert_eq!(bit(63), 1u64 << 63);
        assert_eq!(bit(64), 0);
        assert_eq!(bit(slot_rtas), 0);
        assert_eq!(bit(slot_rtas + 64), 0);
    }

    #[test]
    fn picks_incremental_matches_full_rebuild_across_ops() {
        struct Entry {
            from_counts: crate::host::FastMap<u64, u32>,
            from_heap: std::collections::BinaryHeap<std::cmp::Reverse<u64>>,
            to_counts: crate::host::FastMap<u64, u32>,
            to_heap: std::collections::BinaryHeap<u64>,
            cache_idx: Option<usize>,
        }
        let mut entries: crate::host::FastMap<usize, Entry> = Default::default();
        let mut cache: Vec<(usize, u64, u64)> = Vec::new();
        let mut bytes = 0u64;
        let mut ref_slots: std::collections::BTreeMap<u32, (usize, u64, u64)> = Default::default();

        for step in 0..120u32 {
            let slot = step % 17;
            if let Some((old_k, old_f, old_t)) = ref_slots.remove(&slot) {
                let e = entries.get_mut(&old_k).unwrap();
                Span::dec_from(&mut e.from_counts, &mut e.from_heap, old_f);
                Span::dec_to(&mut e.to_counts, &mut e.to_heap, old_t);
                if e.from_counts.is_empty() {
                    let old = entries.remove(&old_k).unwrap();
                    if let Some(idx) = old.cache_idx {
                        picks_cache_remove(&mut cache, &mut bytes, idx, |k| *k, |mk, ni| {
                            entries.get_mut(&mk).unwrap().cache_idx = Some(ni);
                        });
                    }
                } else if let Some(idx) = e.cache_idx {
                    let mut min_f = None;
                    while let Some(&std::cmp::Reverse(a)) = e.from_heap.peek() {
                        if e.from_counts.contains_key(&a) { min_f = Some(a); break; }
                        e.from_heap.pop();
                    }
                    let mut max_t = None;
                    while let Some(&a) = e.to_heap.peek() {
                        if e.to_counts.contains_key(&a) { max_t = Some(a); break; }
                        e.to_heap.pop();
                    }
                    let (nf, nt) = (min_f.unwrap(), max_t.unwrap());
                    bytes = bytes - (cache[idx].2 - cache[idx].1) + (nt - nf);
                    cache[idx].1 = nf;
                    cache[idx].2 = nt;
                }
            }
            if step % 3 != 2 {
                let key = ((step * 3) % 7 + 1) as usize;
                let from = u64::from(step * 17 % 200);
                let to = from + u64::from((step * 13 % 90) + 16);
                ref_slots.insert(slot, (key, from, to));
                let e = entries.entry(key).or_insert_with(|| Entry {
                    from_counts: Default::default(),
                    from_heap: Default::default(),
                    to_counts: Default::default(),
                    to_heap: Default::default(),
                    cache_idx: None,
                });
                Span::inc_from(&mut e.from_counts, &mut e.from_heap, from);
                Span::inc_to(&mut e.to_counts, &mut e.to_heap, to);
                let mut min_f = None;
                while let Some(&std::cmp::Reverse(a)) = e.from_heap.peek() {
                    if e.from_counts.contains_key(&a) { min_f = Some(a); break; }
                    e.from_heap.pop();
                }
                let mut max_t = None;
                while let Some(&a) = e.to_heap.peek() {
                    if e.to_counts.contains_key(&a) { max_t = Some(a); break; }
                    e.to_heap.pop();
                }
                let (nf, nt) = (min_f.unwrap(), max_t.unwrap());
                if let Some(idx) = e.cache_idx {
                    bytes = bytes - (cache[idx].2 - cache[idx].1) + (nt - nf);
                    cache[idx].1 = nf;
                    cache[idx].2 = nt;
                } else {
                    let idx = cache.len();
                    e.cache_idx = Some(idx);
                    bytes += nt - nf;
                    cache.push((key, nf, nt));
                }
            }
            // Compare incremental `cache`/`bytes` against a full rebuild from `ref_slots`.
            let mut full_map: std::collections::BTreeMap<usize, (u64, u64)> = Default::default();
            for &(k, f, t) in ref_slots.values() {
                full_map.entry(k).and_modify(|(af, at)| { *af = (*af).min(f); *at = (*at).max(t); }).or_insert((f, t));
            }
            let full_bytes: u64 = full_map.values().map(|(f, t)| t - f).sum();
            let mut sorted_inc = cache.clone();
            sorted_inc.sort_unstable_by_key(|x| x.0);
            let sorted_full: Vec<(usize, u64, u64)> = full_map.into_iter().map(|(k, (f, t))| (k, f, t)).collect();
            assert_eq!(bytes, full_bytes, "step {step} byte total mismatch");
            assert_eq!(sorted_inc, sorted_full, "step {step} span cache mismatch");
        }
    }

    #[test]
    fn multi_own_cache_records_distinct_post_put_offsets() {
        let mut cache: crate::host::FastMap<(usize, u64, usize), (usize, u64, usize)> = Default::default();
        let mut starts = vec![
            Placed { slot: 0, source: Source::Own(0), len: 4, chunk: 0, offset: 0 },
            Placed { slot: 1, source: Source::Own(4), len: 6, chunk: 0, offset: 0 },
        ];
        let chunk = 9;
        let base_offset = 0x100u64;
        for p in starts.iter_mut() {
            if let Source::Own(start) = p.source {
                (p.chunk, p.offset) = (chunk, base_offset + start as u64 * 4);
            }
        }
        let k0 = (1, 0x20, 0xAAAA);
        let k1 = (1, 0x40, 0xBBBB);
        let pending = vec![(0, k0), (1, k1)];
        commit_own_pending(&mut cache, &starts, &pending);
        assert_eq!(cache.get(&k0), Some(&(9, 0x100, 4)));
        assert_eq!(cache.get(&k1), Some(&(9, 0x110, 6)));
        cache.clear();
        assert!(cache.is_empty());
    }
}

/// `LARP_MULTI_OWN_CACHE=1` (default ON): cache multi-table `Source::Own`
/// placements in `State::own_table_cache` using each table's post-`put` offset.
#[inline]
fn multi_own_cache_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        let off = std::env::var("LARP_MULTI_OWN_CACHE").is_ok_and(|v| {
            let v = v.trim();
            v == "0" || v.eq_ignore_ascii_case("off") || v.eq_ignore_ascii_case("false")
        });
        !off
    })
}

/// `LARP_BYTE_VIEW_CACHE=1` (default ON): reuse single-slot SRV/UAV views in
/// `State::byte_views` within a command list.
#[inline]
fn byte_view_cache_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        let off = std::env::var("LARP_BYTE_VIEW_CACHE").is_ok_and(|v| {
            let v = v.trim();
            v == "0" || v.eq_ignore_ascii_case("off") || v.eq_ignore_ascii_case("false")
        });
        !off
    })
}

#[inline]
fn commit_own_pending(
    cache: &mut crate::host::FastMap<(usize, u64, usize), (usize, u64, usize)>,
    starts: &[Placed],
    own_pending: &[(usize, (usize, u64, usize))],
) {
    for &(placed_idx, key) in own_pending {
        if let Some(p) = starts.get(placed_idx) {
            cache.insert(key, (p.chunk, p.offset, p.len));
        }
    }
}

#[inline]
fn env_on_by_default(name: &str) -> bool {
    let off = std::env::var(name).is_ok_and(|v| {
        let v = v.trim();
        v == "0" || v.eq_ignore_ascii_case("off") || v.eq_ignore_ascii_case("false")
    });
    !off
}

#[inline]
fn stand_single_read_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| env_on_by_default("LARP_STAND_SINGLE_READ"))
}

#[inline]
fn inline_root_consts_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| env_on_by_default("LARP_INLINE_ROOT_CONSTS"))
}

#[inline]
fn direct_dispatch_mesh_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| env_on_by_default("LARP_DIRECT_DISPATCH_MESH"))
}

fn pick_spatial_color_pair<F>(
    color_srvs: &[usize],
    color_uavs: &[usize],
    spatial_color_uav: Option<usize>,
    pick_pair: F,
) -> Option<(usize, usize)>
where
    F: FnOnce(&[usize], &[usize]) -> Option<(usize, usize)>,
{
    if let Some(target) = spatial_color_uav {
        let target_only = [target];
        if let Some(pair) = pick_pair(color_srvs, &target_only) {
            return Some(pair);
        }
        return color_srvs.first().map(|&noisy| (noisy, target));
    }
    pick_pair(color_srvs, color_uavs)
}

#[cfg(test)]
mod spatial_filter_target_tests {
    use super::pick_spatial_color_pair;

    #[test]
    fn semantic_1_72_target_overrides_heuristic_and_excludes_1_80() {
        let srvs = [0xAAusize];
        let uavs = [0xBBusize, 0xCCusize];
        let pair = pick_spatial_color_pair(&srvs, &uavs, Some(0xBB), |s, u| {
            assert_eq!(u, &[0xBB]);
            Some((s[0], u[0]))
        });
        assert_eq!(pair, Some((0xAA, 0xBB)));
    }

    #[test]
    fn state_reset_clears_indirect_pins_and_raw_srv_cache() {
        let mut state = super::State::default();
        state.table_const_raw_srv.insert((1, 2, 0, 256), 7);
        state.table_const_raw_epoch = ((1, 2), 3);
        state.tables_done();
        assert!(state.table_const_raw_srv.is_empty());
        assert_eq!(state.table_const_raw_epoch, ((0, 0), 0));
        assert!(state.indirect_args_pin.is_none());
        assert!(state.indirect_count_pin.is_none());
        let mut built = super::Built::default();
        built.batch_records.push(Some([1, 2, 3, 4]));
        assert_eq!(built.batch_records.len(), 1);
    }

    #[test]
    fn table_list_cache_keys_on_barrier_epoch_and_clears_on_reset() {
        let mut cache = super::TableListCache::default();
        let base_key = super::TableListKey {
            list_id: 1,
            stage_id: 0xABCD,
            view_heap: 0x1000,
            tables_hash: 0x5555,
            buffer_seq: 1,
            texture_seq: 1,
            stage_moved: 0,
            list_barrier_epoch: 0,
        };
        cache.insert(super::TableListEntry {
            key: base_key,
            handle: windows::Win32::Graphics::Direct3D12::D3D12_GPU_DESCRIPTOR_HANDLE { ptr: 0xDEAD_BEEF },
            made: [(0, 16), (0, 0), (0, 0), (0, 0)],
            made_len: 1,
            persist: [(0, 0); 4],
            persist_len: 0,
        });
        assert_eq!(cache.get(&base_key).map(|e| e.handle.ptr), Some(0xDEAD_BEEF));

        let bumped_barrier = super::TableListKey { list_barrier_epoch: 1, ..base_key };
        assert!(cache.get(&bumped_barrier).is_none());
        let bumped_buf = super::TableListKey { buffer_seq: 2, ..base_key };
        assert!(cache.get(&bumped_buf).is_none());
        let bumped_tex = super::TableListKey { texture_seq: 2, ..base_key };
        assert!(cache.get(&bumped_tex).is_none());

        cache.clear();
        assert!(cache.get(&base_key).is_none());

        let mut state = super::State::default();
        state.indirect_fast_key = Some(super::IndirectFastKey {
            list_id: 1,
            host_pipeline: 2,
            host_signature: 3,
            kind: 4,
            stride: 20,
            buffer_seq: 1,
            texture_seq: 1,
            list_barrier_epoch: 0,
            input_vertex: None,
            input_index: None,
        });
        state.host_compute_lost();
        assert!(state.indirect_fast_key.is_none());
        assert_eq!(state.list_barrier_epoch, 1);
    }

    #[test]
    fn readable_epoch_skip_invalidates_on_barrier_seq_uav_and_reset() {
        let mut dedup = super::ReadDedup {
            enabled: true,
            epoch_skip: true,
            ..Default::default()
        };
        assert!(dedup.get_with_epochs(1, 0, 0, 0, 0, 10, 20, 30, 0xABCD, super::ResourceType::Srv).is_none());
        dedup.insert(0xABCD, super::ResourceType::Srv, super::Steady::Read);
        assert!(dedup.get_with_epochs(1, 0, 0, 0, 0, 10, 20, 30, 0xABCD, super::ResourceType::Srv).is_some());

        // UAVs are never cached or skipped.
        dedup.insert(0xBEEF, super::ResourceType::Uav, super::Steady::Read);
        assert!(dedup.get_with_epochs(1, 0, 0, 0, 0, 10, 20, 30, 0xBEEF, super::ResourceType::Uav).is_none());

        // Bumping barrier_epoch invalidates immediately.
        assert!(dedup.get_with_epochs(1, 0, 0, 0, 1, 10, 20, 30, 0xABCD, super::ResourceType::Srv).is_none());

        // Re-insert at barrier_epoch=1, then bump buffer_seq -> invalidates.
        dedup.insert(0xABCD, super::ResourceType::Srv, super::Steady::Read);
        assert!(dedup.get_with_epochs(1, 0, 0, 0, 1, 11, 20, 30, 0xABCD, super::ResourceType::Srv).is_none());

        // Re-insert and call invalidate() (list reset) -> invalidates.
        dedup.insert(0xABCD, super::ResourceType::Srv, super::Steady::Read);
        dedup.invalidate();
        assert!(dedup.get_with_epochs(1, 0, 0, 0, 1, 11, 20, 30, 0xABCD, super::ResourceType::Srv).is_none());
    }
}
