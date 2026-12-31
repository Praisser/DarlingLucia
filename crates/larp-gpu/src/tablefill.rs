//! Descriptor tables as the title describes them: what a table bound by
//! address holds, told where the title makes it.
//!
//! The title's unit is the fill. A flush that needs a table allocates it in
//! the context's transient page, fills it whole in one call
//! (`descriptor_table_fill`, `cctx_descriptor_table_fill_impl`: the table's
//! address and its layout) and binds it in the same call, on the same
//! thread. Nothing writes the table after the fill, and a table bound again
//! with no fill is the same table: the title forgets its cached tables at
//! every list begin and kick.
//! The front end detours both fill functions; after the
//! title's own fill each leaves a note for its thread ([`filled`]), which
//! the bind call of that very address takes ([`noted`]).
//!
//! The persistent tables of the title's global blocks are bound by address
//! with no fill before the bind. Each is a table object made once at the
//! title's init with its address and its layout (the same layout type), and
//! the objects stand in one array of the title's, read here once the title
//! has made them ([`persistent`]). Their entries are written only through
//! the device's `CopyDescriptorsSimple` (`crate::descriptor::copy_simple`),
//! which tells each write here ([`written`]): a table's count of writes is
//! what a list built from it stands under.
//!
//! A bind call's address is so described in one of two ways or not at all
//! ([`Described`]); the lists made from a description are `crate::draw`'s
//! (`State::table_lists`), which drops a draw that reads a table nothing
//! described: there is no derivation from title memory to fall back on.

use std::cell::Cell;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

/// What describes a table bound by address.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Described {
    /// Nothing: not the table of the thread's last fill, not a persistent
    /// table.
    #[default]
    None,
    /// The table of a fill, with the layout the fill was given (title data,
    /// `rage_desc_table_layout`).
    Transient(u64),
    /// Persistent table `i` of the title's array.
    Persistent(u32),
}

/// An entry's class in a layout: its run of words (shader resource views,
/// unordered access views, constant buffer views), in the order the title
/// lays them out. An entry of [`entries`] is its index in the table with
/// the class at [`CLASS_SHIFT`].
pub(crate) const SRV: u32 = 0;
pub(crate) const UAV: u32 = 1;
pub(crate) const CBV: u32 = 2;
pub(crate) const CLASS_SHIFT: u32 = 16;
/// The entry's index in the table.
pub(crate) const INDEX: u32 = 0xFFFF;

thread_local! {
    /// The thread's last fill no bind has taken: the table's address and
    /// its layout (0: none).
    static NOTE: Cell<(u64, u64)> = const { Cell::new((0, 0)) };
}

/// The title has filled the table at `table` (its CPU address, which is the
/// address its bind passes: the layer's heaps have one address for the CPU
/// and the GPU) whole, as `layout` lays it out. Called by the front end's
/// detour of each fill function after the function returned, on the thread
/// that filled; a fill with no bind after it (a table of no slots on a
/// compute flush) leaves a note the next fill replaces.
///
/// The transient fill reads the shader resource views' words by the count
/// at +11 and the unordered access views' by +13; the persistent tables'
/// writer adds +10 and +12 to those runs. A transient layout with either
/// set would be read in the wrong words by the title's own fill: counted,
/// and the first said.
#[inline]
fn tablefill_cache_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("LARP_TABLEFILL_CACHE")
            .ok()
            .is_none_or(|v| !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
    })
}

/// `LARP_TABLEFILL_INPLACE_REUSE` (default `1`): allows reusing the prior
/// transient descriptor table at the same root slot ONLY when the active stage
/// uses a statically known slot bitmask (`every_slot == false`), every word of
/// every masked slot matches identically, and the command list / buffer /
/// texture / staging-move / write-lock epochs are unchanged. Unconditionally
/// bypassed for unbounded/bindless (`every_slot == true`) tables.
#[inline]
pub(crate) fn tablefill_inplace_reuse_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("LARP_TABLEFILL_INPLACE_REUSE")
            .ok()
            .is_none_or(|v| !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
    })
}

/// `LARP_TABLEFILL_DELTA_PATCH=0|off|false|no` disables static-mask dirty-slot
/// delta patching for transient descriptor tables (default ON).
#[inline]
pub(crate) fn tablefill_delta_patch_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("LARP_TABLEFILL_DELTA_PATCH")
            .ok()
            .is_none_or(|v| !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
    })
}

/// Result of a static-mask dirty-slot delta comparison against a prior fill.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DeltaPatchResult {
    /// `(slot, resolved_host_word)` pairs for unchanged masked slots.
    pub unchanged: Vec<(u32, u32)>,
    /// Masked slot indices whose 32-byte guest descriptor words changed.
    pub dirty_slots: Vec<u32>,
}

/// Scope and epoch guard for transient table in-place reuse. Zero cross-list
/// or cross-frame reuse is possible: any field change invalidates the slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct InPlaceScope {
    pub list_id: u64,
    pub part: u64,
    pub live_serial: u64,
    pub heap_key: usize,
    pub buffer_seq: u64,
    pub texture_seq: u64,
    pub staging_moved_seq: u64,
    pub write_lock_epoch: u64,
    pub barrier_epoch: u64,
    pub texture_writes: u64,
    pub refresh_epoch: u64,
}

/// Existing GPU descriptor-list placement returned on an in-place reuse hit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct InPlacePlacement {
    pub chunk: usize,
    pub offset: u64,
    pub len: usize,
}

#[derive(Clone, Debug)]
struct InPlaceEntry {
    scope: InPlaceScope,
    root_slot: u32,
    layout: u64,
    count: u32,
    slot_mask: Vec<u64>,
    /// Raw 8-dword (32 B) descriptor record for each set bit of `slot_mask`,
    /// stored in ascending slot-index order.
    masked_words: Vec<[u32; 8]>,
    /// Resolved host descriptor words for each set bit of `slot_mask`,
    /// stored in ascending slot-index order (used by `LARP_TABLEFILL_DELTA_PATCH`).
    resolved_words: Vec<u32>,
    placement: InPlacePlacement,
}

/// Per-command-list transient table reuse cache indexed by root slot.
///
/// Strictly rejects unbounded/bindless (`every_slot == true`) stages, empty
/// slot masks, cross-list/epoch mismatches, layout/count/mask changes, and any
/// single differing dword inside the active stage's read-slot bitmask.
#[derive(Default)]
pub(crate) struct InPlaceReuse {
    entries: Vec<Option<InPlaceEntry>>,
}

impl InPlaceReuse {
    pub(crate) fn clear(&mut self) {
        self.entries.clear();
    }

    pub(crate) fn invalidate_slot(&mut self, root_slot: u32) {
        if let Some(slot) = self.entries.get_mut(root_slot as usize) {
            *slot = None;
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn record_with(
        &mut self,
        enabled: bool,
        scope: InPlaceScope,
        root_slot: u32,
        layout: u64,
        count: u32,
        every_slot: bool,
        slot_mask: &[u64],
        placement: InPlacePlacement,
        mut read_slot: impl FnMut(u32) -> Option<[u32; 8]>,
    ) -> bool {
        if !enabled || every_slot || layout == 0 || !slot_mask.iter().any(|&w| w != 0) {
            self.invalidate_slot(root_slot);
            return false;
        }
        let mut masked_words = Vec::new();
        for (word_idx, &bits) in slot_mask.iter().enumerate() {
            let mut rem = bits;
            while rem != 0 {
                let bit = rem.trailing_zeros();
                rem &= rem - 1;
                let slot = (word_idx as u32) * 64 + bit;
                if slot >= count {
                    self.invalidate_slot(root_slot);
                    return false;
                }
                let Some(raw) = read_slot(slot) else {
                    self.invalidate_slot(root_slot);
                    return false;
                };
                masked_words.push(raw);
            }
        }
        let idx = root_slot as usize;
        if self.entries.len() <= idx {
            self.entries.resize(idx + 1, None);
        }
        self.entries[idx] = Some(InPlaceEntry {
            scope,
            root_slot,
            layout,
            count,
            slot_mask: slot_mask.to_vec(),
            masked_words,
            resolved_words: Vec::new(),
            placement,
        });
        true
    }

    /// Stores the resolved host descriptor words for each set bit of `slot_mask`
    /// on the most recently recorded entry for `root_slot` (matching `scope` and `layout`).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn record_resolved_with(
        &mut self,
        enabled: bool,
        scope: InPlaceScope,
        root_slot: u32,
        layout: u64,
        count: u32,
        every_slot: bool,
        slot_mask: &[u64],
        mut read_resolved: impl FnMut(u32) -> Option<u32>,
    ) -> bool {
        if !enabled || every_slot || layout == 0 {
            return false;
        }
        let Some(entry) = self.entries.get_mut(root_slot as usize).and_then(Option::as_mut) else {
            return false;
        };
        if entry.scope != scope
            || entry.root_slot != root_slot
            || entry.layout != layout
            || entry.count != count
            || entry.slot_mask.as_slice() != slot_mask
        {
            return false;
        }
        let mut resolved_words = Vec::with_capacity(entry.masked_words.len());
        for (word_idx, &bits) in slot_mask.iter().enumerate() {
            let mut rem = bits;
            while rem != 0 {
                let bit = rem.trailing_zeros();
                rem &= rem - 1;
                let slot = (word_idx as u32) * 64 + bit;
                let Some(word) = read_resolved(slot) else {
                    entry.resolved_words.clear();
                    return false;
                };
                resolved_words.push(word);
            }
        }
        if resolved_words.len() != entry.masked_words.len() {
            entry.resolved_words.clear();
            return false;
        }
        entry.resolved_words = resolved_words;
        true
    }

    /// Compares masked guest descriptor words against the prior fill at `root_slot`.
    /// Returns `Some(DeltaPatchResult)` only when `scope`, `layout`, `count`,
    /// `slot_mask` match identically, `!every_slot`, and resolved host words are present.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn try_delta_with(
        &self,
        enabled: bool,
        scope: InPlaceScope,
        root_slot: u32,
        layout: u64,
        count: u32,
        every_slot: bool,
        slot_mask: &[u64],
        mut read_slot: impl FnMut(u32) -> Option<[u32; 8]>,
    ) -> Option<DeltaPatchResult> {
        if !enabled || every_slot || layout == 0 || !slot_mask.iter().any(|&w| w != 0) {
            return None;
        }
        let entry = self.entries.get(root_slot as usize)?.as_ref()?;
        if entry.scope != scope
            || entry.root_slot != root_slot
            || entry.layout != layout
            || entry.count != count
            || entry.slot_mask.as_slice() != slot_mask
            || entry.resolved_words.len() != entry.masked_words.len()
        {
            return None;
        }
        let mut unchanged = Vec::with_capacity(entry.masked_words.len());
        let mut dirty_slots = Vec::new();
        let mut idx = 0usize;
        for (word_idx, &bits) in slot_mask.iter().enumerate() {
            let mut rem = bits;
            while rem != 0 {
                let bit = rem.trailing_zeros();
                rem &= rem - 1;
                let slot = (word_idx as u32) * 64 + bit;
                if slot >= count {
                    return None;
                }
                let cur = read_slot(slot)?;
                if entry.masked_words.get(idx)? == &cur {
                    unchanged.push((slot, *entry.resolved_words.get(idx)?));
                } else {
                    dirty_slots.push(slot);
                }
                idx += 1;
            }
        }
        (idx == entry.masked_words.len()).then_some(DeltaPatchResult { unchanged, dirty_slots })
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn try_reuse_with(
        &self,
        enabled: bool,
        scope: InPlaceScope,
        root_slot: u32,
        layout: u64,
        count: u32,
        every_slot: bool,
        slot_mask: &[u64],
        mut read_slot: impl FnMut(u32) -> Option<[u32; 8]>,
    ) -> Option<InPlacePlacement> {
        if !enabled || every_slot || layout == 0 || !slot_mask.iter().any(|&w| w != 0) {
            return None;
        }
        let entry = self.entries.get(root_slot as usize)?.as_ref()?;
        if entry.scope != scope
            || entry.root_slot != root_slot
            || entry.layout != layout
            || entry.count != count
            || entry.slot_mask.as_slice() != slot_mask
        {
            return None;
        }
        let mut idx = 0usize;
        for (word_idx, &bits) in slot_mask.iter().enumerate() {
            let mut rem = bits;
            while rem != 0 {
                let bit = rem.trailing_zeros();
                rem &= rem - 1;
                let slot = (word_idx as u32) * 64 + bit;
                if slot >= count {
                    return None;
                }
                let cur = read_slot(slot)?;
                if entry.masked_words.get(idx)? != &cur {
                    return None;
                }
                idx += 1;
            }
        }
        (idx == entry.masked_words.len()).then_some(entry.placement)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn try_reuse(
        &self,
        scope: InPlaceScope,
        root_slot: u32,
        layout: u64,
        count: u32,
        every_slot: bool,
        slot_mask: &[u64],
        read_slot: impl FnMut(u32) -> Option<[u32; 8]>,
    ) -> Option<InPlacePlacement> {
        self.try_reuse_with(
            tablefill_inplace_reuse_on(),
            scope,
            root_slot,
            layout,
            count,
            every_slot,
            slot_mask,
            read_slot,
        )
    }
}

#[derive(Clone, Default)]
struct TableCacheSlot {
    layout: u64,
    persistent: bool,
    sig: u64,
    count: u32,
    entries: Vec<u32>,
}

std::thread_local! {
    static TABLEFILL_CACHE: std::cell::RefCell<Vec<TableCacheSlot>> =
        std::cell::RefCell::new(vec![TableCacheSlot::default(); 64]);
}

#[inline]
unsafe fn layout_header_sig(layout: u64, persistent: bool) -> (u64, u32) {
    // SAFETY: caller guarantees `layout` points to a valid title layout header.
    let hdr = unsafe { ((layout + 8) as *const u64).read_unaligned() };
    let count = (hdr & 0xFFFF) as u32;
    let b10 = ((hdr >> 16) & 0xFF) as u32;
    let b11 = ((hdr >> 24) & 0xFF) as u32;
    let b12 = ((hdr >> 32) & 0xFF) as u32;
    let b13 = ((hdr >> 40) & 0xFF) as u32;
    let b15 = ((hdr >> 56) & 0xFF) as u32;
    let total = if persistent { b10 + b11 + b12 + b13 + b15 } else { b11 + b13 + b15 };
    let (first, last) = if total == 0 {
        (0u32, 0u32)
    } else {
        let first = unsafe { ((layout + 24) as *const u32).read_unaligned() };
        let last = unsafe { ((layout + 24 + u64::from(total - 1) * 4) as *const u32).read_unaligned() };
        (first, last)
    };
    let sig = hdr.rotate_left(17) ^ ((u64::from(first) << 32) | u64::from(last));
    (sig, count)
}

pub fn filled(table: u64, layout: u64) {
    add(N::Fills, 1);
    if layout != 0 {
        // SAFETY: the layout the title's fill has just read, title data.
        let [a, b] = unsafe { [((layout + 10) as *const u8).read(), ((layout + 12) as *const u8).read()] };
        if a | b != 0 {
            add(N::OddLayouts, 1);
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| {
                tracing::warn!(
                    layout = format_args!("{layout:#x}"),
                    "descriptor tables: a transient table's layout has bytes +10 or +12 set, which its fill does not read \
                     (said once; counted)"
                )
            });
        }
    }
    NOTE.set((table, layout));
}

/// The layout of the calling thread's last fill, if it filled the table at
/// `table`, which the thread binds now: the note is taken. A table with a
/// note is a table just filled, whatever was bound at its address before.
pub(crate) fn noted(table: u64) -> Option<u64> {
    let (at, layout) = NOTE.get();
    (at == table && layout != 0).then(|| {
        NOTE.set((0, 0));
        layout
    })
}

/// What describes `table`, bound with no fill of the calling thread's
/// before it: the persistent table at that address, else nothing.
pub(crate) fn unfilled(table: u64) -> Described {
    persistent().and_then(|p| p.at(table)).map_or(Described::None, Described::Persistent)
}

/// The size in slots of the table `described` describes, with its entries
/// put into `out` (each its index in the table, its class at
/// [`CLASS_SHIFT`]), read from its layout now. None for no description or
/// no layout. An entry at or past the table's size is left out (said once).
pub(crate) fn entries(described: Described, out: &mut Vec<u32>) -> Option<u32> {
    let (layout, persistent) = match described {
        Described::None => return None,
        Described::Transient(layout) => (layout, false),
        Described::Persistent(i) => (*persistent()?.layouts.get(i as usize)?, true),
    };
    if layout == 0 {
        return None;
    }
    if tablefill_cache_on() {
        // SAFETY: `layout` is a live title layout header.
        let (sig, _) = unsafe { layout_header_sig(layout, persistent) };
        let idx = (((layout >> 4) as usize) ^ usize::from(persistent)) & 63;
        if let Some(count) = TABLEFILL_CACHE.with_borrow(|cache| {
            let slot = &cache[idx];
            (slot.layout == layout && slot.persistent == persistent && slot.sig == sig).then(|| {
                out.extend_from_slice(&slot.entries);
                slot.count
            })
        }) {
            return Some(count);
        }
        let start = out.len();
        let count = entries_uncached(layout, persistent, out)?;
        let added = &out[start..];
        TABLEFILL_CACHE.with_borrow_mut(|cache| {
            let slot = &mut cache[idx];
            slot.layout = layout;
            slot.persistent = persistent;
            slot.sig = sig;
            slot.count = count;
            slot.entries.clear();
            slot.entries.extend_from_slice(added);
        });
        return Some(count);
    }
    entries_uncached(layout, persistent, out)
}

fn entries_uncached(layout: u64, persistent: bool, out: &mut Vec<u32>) -> Option<u32> {
    let byte = |at: u64| -> u32 {
        // SAFETY: a layout the title's fill or table object names, title
        // data that lives as long as the program or the object using it.
        u32::from(unsafe { ((layout + at) as *const u8).read() })
    };
    // SAFETY: as above, its slot count.
    let count = u32::from(unsafe { ((layout + 8) as *const u16).read_unaligned() });
    // The runs as the title's code that fills such a table reads them.
    let runs = if persistent {
        [(SRV, byte(10) + byte(11)), (UAV, byte(12) + byte(13)), (CBV, byte(15))]
    } else {
        [(SRV, byte(11)), (UAV, byte(13)), (CBV, byte(15))]
    };
    let mut at = layout + 24;
    out.reserve(runs.iter().map(|r| r.1 as usize).sum());
    for (class, n) in runs {
        for _ in 0..n {
            // SAFETY: as above, the layout's words.
            let word = unsafe { (at as *const u32).read_unaligned() };
            at += 4;
            let k = word >> 16 & 0x3FF;
            if k >= count {
                static ONCE: std::sync::Once = std::sync::Once::new();
                ONCE.call_once(|| {
                    tracing::warn!(
                        layout = format_args!("{layout:#x}"),
                        k,
                        count,
                        "descriptor tables: a layout names an entry past the table's size; left out (said once)"
                    )
                });
                continue;
            }
            out.push(k | class << CLASS_SHIFT);
        }
    }
    Some(count)
}

/// The front end's place of the title's array of persistent table objects
/// ([`persistent_tables`]): the array's address, its count, the address of
/// the byte that says they are made, and in an object the offsets of the
/// layout pointer and of the table's address.
static OBJECTS: [AtomicUsize; 5] = [const { AtomicUsize::new(0) }; 5];

/// Where the title keeps its persistent tables: `count` pointers from
/// `array` to table objects, each with its layout pointer at `layout_at`
/// (the low two bits the table's root index) and its table's address at
/// `table_at`; an object is null for a block that has no layout. The title
/// makes them all in one call at its init and then sets the byte at `made`:
/// the array is read once that byte is set. Called by the front end before
/// the title runs.
pub fn persistent_tables(array: usize, count: usize, made: usize, layout_at: usize, table_at: usize) {
    for (slot, value) in OBJECTS.iter().zip([array, count, made, layout_at, table_at]) {
        slot.store(value, Relaxed);
    }
}

/// One persistent table.
struct Table {
    start: u64,
    end: u64,
    index: u32,
}

/// The persistent tables, by address, and by its index in the title's
/// array each one's layout (0: no table there) and count of writes.
struct Persistent {
    tables: Vec<Table>,
    layouts: Box<[u64]>,
    writes: Box<[AtomicU64]>,
    /// The first table's start and the last one's end.
    low: u64,
    high: u64,
}

impl Persistent {
    /// The index of the table that begins at `table`.
    fn at(&self, table: u64) -> Option<u32> {
        let i = self.tables.partition_point(|t| t.start < table);
        self.tables.get(i).filter(|t| t.start == table).map(|t| t.index)
    }
}

static PERSISTENT: OnceLock<Persistent> = OnceLock::new();

/// The persistent tables, read from the title's array once the title has
/// made its objects; none before (or without the front end's place of it).
fn persistent() -> Option<&'static Persistent> {
    if let Some(p) = PERSISTENT.get() {
        return Some(p);
    }
    let [array, count, made, layout_at, table_at] = OBJECTS.each_ref().map(|a| a.load(Relaxed));
    // SAFETY: a byte of the title's image, which the front end placed.
    if array == 0 || count == 0 || made == 0 || unsafe { (made as *const u8).read_volatile() } == 0 {
        return None;
    }
    let mut tables = Vec::with_capacity(count);
    let mut layouts = vec![0u64; count].into_boxed_slice();
    for i in 0..count {
        // SAFETY: the title's array of `count` pointers, in its image.
        let object = unsafe { ((array + 8 * i) as *const usize).read_volatile() };
        if object == 0 {
            continue;
        }
        // SAFETY: a table object the title made, which lives until its
        // shutdown.
        let (layout, start) = unsafe {
            (((object + layout_at) as *const u64).read() & !3, ((object + table_at) as *const u64).read())
        };
        if layout == 0 || start == 0 {
            continue;
        }
        // SAFETY: the object's layout, title data.
        let slots = u64::from(unsafe { ((layout + 8) as *const u16).read_unaligned() });
        layouts[i] = layout;
        tables.push(Table { start, end: start + 32 * slots, index: i as u32 });
    }
    tables.sort_by_key(|t| t.start);
    let (low, high) = (tables.first().map_or(0, |t| t.start), tables.iter().map(|t| t.end).max().unwrap_or(0));
    let writes = (0..count).map(|_| AtomicU64::new(0)).collect();
    let p = PERSISTENT.get_or_init(|| Persistent { tables, layouts, writes, low, high });
    tracing::debug!(
        tables = p.tables.len(),
        "descriptor tables: the persistent ones read from the title's table objects, {:#x} to {:#x}",
        p.low,
        p.high
    );
    Some(p)
}

/// The count of writes into persistent table `i` so far.
pub(crate) fn writes(i: u32) -> u64 {
    PERSISTENT.get().and_then(|p| p.writes.get(i as usize)).map_or(0, |w| w.load(Relaxed))
}

/// The device is about to write the view descriptors `[dst, dst + len)`
/// (bytes): in a rewrite of a global table, each persistent table they meet is
/// kept from draws until the rewrite ends.
pub(crate) fn will_write(dst: u64, len: u64) {
    if !crate::list::tables_rewriting() {
        return;
    }
    let Some(p) = persistent() else {
        return;
    };
    let end = dst + len;
    if end <= p.low || dst >= p.high {
        return;
    }
    let from = p.tables.partition_point(|t| t.start <= dst).saturating_sub(1);
    for t in p.tables[from..].iter().take_while(|t| t.start < end) {
        if t.end > dst {
            crate::list::table_writing(t.index);
        }
    }
}

/// The device wrote the view descriptors `[dst, dst + len)` (bytes): each
/// persistent table it meets has its count of writes moved.
pub(crate) fn written(dst: u64, len: u64) {
    let Some(p) = PERSISTENT.get() else {
        return;
    };
    let end = dst + len;
    if end <= p.low || dst >= p.high {
        return;
    }
    // Tables are disjoint: from the last that begins at or before `dst`.
    let from = p.tables.partition_point(|t| t.start <= dst).saturating_sub(1);
    for t in p.tables[from..].iter().take_while(|t| t.start < end) {
        if t.end > dst {
            p.writes[t.index as usize].fetch_add(1, Relaxed);
        }
    }
}

/// What is counted of tables' lists, since the start.
#[derive(Clone, Copy)]
#[repr(usize)]
pub(crate) enum N {
    /// Fills noted ([`filled`]).
    Fills,
    /// Lists built, of transient and of persistent tables, and the entries
    /// in them.
    BuiltTransient,
    BuiltPersistent,
    Entries,
    /// Of those entries, the ones named by their bytes' place in the heap
    /// view (`crate::draw`'s `bytes_word`); and the views made of such
    /// bytes at a bind, for a stage whose program takes the entry's word as
    /// a slot alone, and those of them for a program that takes every entry
    /// of the table so (a replacement shader, a table reached at a place
    /// the code computes).
    Bytes,
    ByteViews,
    ByteViewsEvery,
    /// Binds that found their table's list standing with nothing owed by
    /// the entries their stage reads, and of them those with no entry of
    /// the list owed (no entry read).
    Found,
    Skipped,
    /// Binds that made entries their stage reads readable, and those
    /// entries.
    Worked,
    WorkedEntries,
    /// Standing lists whose entries were taken again (a record's staged
    /// slot may have moved), whose entries' work became owed again (the
    /// host list's bits of buffer views or of texture views emptied), and
    /// whose entries of buffer objects' copies' work did (a write lock on
    /// an object opened).
    Retaken,
    Emptied,
    Opened,
    /// Lists copied forward into the scratch chunk a bind reads.
    Copied,
    /// Transient lists built from the list of the fill before at their
    /// root slot (`crate::draw`'s `State::stand`): those lists, the entries
    /// they carried from it, and the lists that kept its place (no word
    /// changed).
    Carries,
    Carried,
    CarriesInPlace,
    /// Diagnostics builds' check: carried entries
    /// whose word was found again as a build finds it, and those found
    /// another.
    #[cfg(feature = "diagnostics")]
    CarryCompared,
    #[cfg(feature = "diagnostics")]
    CarryDifferent,
    /// Of the carried words a build finds another for, not counted
    /// different: a slot of a set of views of per-frame memory that ended
    /// (the list's word shows the same view until the list ends).
    #[cfg(feature = "diagnostics")]
    CarrySetEnded,
    /// Root arguments at a bind (`crate::draw`'s `Sent`): tables, views and
    /// blocks of constants sent to the host list, and those not sent as the
    /// list had them.
    RootTables,
    RootTablesSame,
    RootViews,
    RootViewsSame,
    RootConstants,
    RootConstantsSame,
    /// Draws and dispatches dropped for a table nothing described.
    Dropped,
    /// Fills whose layout has +10 or +12 set.
    OddLayouts,
}

const COUNTS: usize = N::OddLayouts as usize + 1;

static TOTAL: [AtomicU64; COUNTS] = [const { AtomicU64::new(0) }; COUNTS];

/// A thread's counts not yet in [`TOTAL`], and how many were added since
/// they last went there.
struct Local {
    counts: [Cell<u64>; COUNTS],
    adds: Cell<u32>,
}

thread_local! {
    static LOCAL: Local = const { Local { counts: [const { Cell::new(0) }; COUNTS], adds: Cell::new(0) } };
}

/// A thread's counts go to the total after this many additions.
const TOGETHER: u32 = 256;

/// Counts `by` of `n`. The recording threads count at every bind of every
/// table, so each counts for itself and adds to the total [`TOGETHER`] at a
/// time (a report is short of what its threads still hold: under that many
/// additions each); and only where a report is printed (a diagnostics
/// build, or with the card's time). What is rare and says a premise is
/// wrong is counted at once, always.
pub(crate) fn add(n: N, by: u64) {
    if matches!(n, N::Dropped | N::OddLayouts) {
        TOTAL[n as usize].fetch_add(by, Relaxed);
        return;
    }
    if !(cfg!(feature = "diagnostics") || crate::cardzones::times()) {
        return;
    }
    LOCAL.with(|l| {
        let c = &l.counts[n as usize];
        c.set(c.get() + by);
        l.adds.set(l.adds.get() + 1);
        if l.adds.get() == TOGETHER {
            l.adds.set(0);
            for (total, mine) in TOTAL.iter().zip(&l.counts) {
                match mine.replace(0) {
                    0 => {}
                    v => {
                        total.fetch_add(v, Relaxed);
                    }
                }
            }
        }
    });
}

/// The counts since the last call with `seen`, per frame.
fn since(seen: &Mutex<[u64; COUNTS]>, frames: f64) -> [f64; COUNTS] {
    let mut seen = seen.lock().unwrap_or_else(|e| e.into_inner());
    std::array::from_fn(|i| {
        let now = TOTAL[i].load(Relaxed);
        let n = now.wrapping_sub(seen[i]);
        seen[i] = now;
        n as f64 / frames
    })
}

/// The counts as a report's text.
fn text(v: &[f64; COUNTS]) -> String {
    let at = |n: N| v[n as usize];
    format!(
        "{:.0} fills noted; lists built {:.0} of transient tables, {:.0} of persistent ones ({:.0} entries, {:.0} of \
         them views named by their bytes' place in the heap view; {:.1} views made of such bytes for a stage whose program \
         takes the entry as a slot alone, {:.1} of them for a program that takes every entry of the table so); binds of a standing list: {:.0} with nothing owed by the entries their stage reads ({:.0} of them with no entry of the \
         list owed: none read), {:.0} that made {:.0} entries readable; {:.0} standing lists taken again (a staged slot \
         may have moved), {:.0} with their entries' work owed again (bits emptied), {:.0} with their buffer objects' \
         entries' work owed again (a write lock on an object opened); {:.1} lists copied forward into a bind's scratch \
         chunk; {:.1} draws or dispatches dropped for a table nothing described; {:.1} fills whose layout has +10 or +12 \
         set; {:.0} transient lists built from the list of the fill before at their root slot, {:.0} entries carried \
         from it, {:.0} of those lists in its place (no word changed); root arguments at a bind, sent and not sent as \
         the host list had them: tables {:.0} and {:.0}, views {:.0} and {:.0}, blocks of constants {:.0} and {:.0}{}",
        at(N::Fills),
        at(N::BuiltTransient),
        at(N::BuiltPersistent),
        at(N::Entries),
        at(N::Bytes),
        at(N::ByteViews),
        at(N::ByteViewsEvery),
        at(N::Found),
        at(N::Skipped),
        at(N::Worked),
        at(N::WorkedEntries),
        at(N::Retaken),
        at(N::Emptied),
        at(N::Opened),
        at(N::Copied),
        at(N::Dropped),
        at(N::OddLayouts),
        at(N::Carries),
        at(N::Carried),
        at(N::CarriesInPlace),
        at(N::RootTables),
        at(N::RootTablesSame),
        at(N::RootViews),
        at(N::RootViewsSame),
        at(N::RootConstants),
        at(N::RootConstantsSame),
        carry_check_text(v),
    )
}

/// The check's counts, for [`text`].
fn carry_check_text(_v: &[f64; COUNTS]) -> String {
    #[cfg(feature = "diagnostics")]
    return format!(
        "; check: {:.0} carried words compared with the word a build finds, {:.3} different, {:.3} more a slot of \
         an ended set of views of per-frame memory",
        _v[N::CarryCompared as usize],
        _v[N::CarryDifferent as usize],
        _v[N::CarrySetEnded as usize],
    );
    #[cfg(not(feature = "diagnostics"))]
    String::new()
}

/// The diagnostics report's line (`crate::descriptor::host::drawstat`).
#[cfg(feature = "diagnostics")]
pub(crate) fn line(frames: f64) {
    static SEEN: Mutex<[u64; COUNTS]> = Mutex::new([0; COUNTS]);
    tracing::debug!("  descriptor tables from the title's fills per frame: {}", text(&since(&SEEN, frames)));
}

/// Behind the report of the card's time (`LARP_CARD_TIMES`): the counts
/// since the last report, `frames` being the frames of that time.
pub(crate) fn report(frames: f64) {
    static SEEN: Mutex<[u64; COUNTS]> = Mutex::new([0; COUNTS]);
    tracing::info!(
        "descriptor tables from the title's fills (LARP_CARD_TIMES), per frame over {frames:.0} frames: {}",
        text(&since(&SEEN, frames))
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tablefill_cache_hits_and_invalidates_on_header_mutation() {
        let mut buf = [0u32; 16];
        let base = buf.as_mut_ptr() as u64;
        // Write count=16 at +8, SRV count=2 at +11, entries at +24 (indices 3, 5).
        unsafe {
            ((base + 8) as *mut u16).write_unaligned(16);
            ((base + 11) as *mut u8).write(2);
            ((base + 24) as *mut u32).write_unaligned(3 << 16);
            ((base + 28) as *mut u32).write_unaligned(5 << 16);
        }
        let mut out1 = Vec::new();
        assert_eq!(entries(Described::Transient(base), &mut out1), Some(16));
        assert_eq!(out1, vec![3 | (SRV << CLASS_SHIFT), 5 | (SRV << CLASS_SHIFT)]);

        // Second read hits cache with identical result.
        let mut out2 = Vec::new();
        assert_eq!(entries(Described::Transient(base), &mut out2), Some(16));
        assert_eq!(out2, out1);

        // Mutate dynamic header entry -> sig changes -> cache invalidates and returns new entry.
        unsafe {
            ((base + 28) as *mut u32).write_unaligned(9 << 16);
        }
        let mut out3 = Vec::new();
        assert_eq!(entries(Described::Transient(base), &mut out3), Some(16));
        assert_eq!(out3, vec![3 | (SRV << CLASS_SHIFT), 9 | (SRV << CLASS_SHIFT)]);
    }

    #[test]
    fn inplace_reuse_hits_static_mask_invalidates_on_change_and_bypasses_bindless() {
        let base_scope = InPlaceScope {
            list_id: 11,
            part: 2,
            live_serial: 7,
            heap_key: 0xABCD,
            buffer_seq: 100,
            texture_seq: 200,
            staging_moved_seq: 300,
            write_lock_epoch: 400,
            barrier_epoch: 500,
            texture_writes: 600,
            refresh_epoch: 700,
        };
        let placement = InPlacePlacement { chunk: 3, offset: 0x400, len: 16 };
        let mask = [0b1010u64]; // static slots 1 and 3 only
        let mut table = [[0u32; 8]; 8];
        table[1] = [10, 11, 12, 13, 14, 15, 16, 17];
        table[3] = [30, 31, 32, 33, 34, 35, 36, 37];

        let mut cache = InPlaceReuse::default();
        assert!(cache.record_with(
            true,
            base_scope,
            2,
            0x5000,
            8,
            false,
            &mask,
            placement,
            |s| table.get(s as usize).copied(),
        ));

        // Exact hit with identical masked slots & scope.
        assert_eq!(
            cache.try_reuse_with(true, base_scope, 2, 0x5000, 8, false, &mask, |s| table.get(s as usize).copied()),
            Some(placement)
        );

        // Mutating an UNMASKED slot (slot 2) still hits because the stage does not read it.
        table[2][0] = 0xDEAD_BEEF;
        assert_eq!(
            cache.try_reuse_with(true, base_scope, 2, 0x5000, 8, false, &mask, |s| table.get(s as usize).copied()),
            Some(placement)
        );

        // Disabled switch (`LARP_TABLEFILL_INPLACE_REUSE=0`) always misses.
        assert_eq!(
            cache.try_reuse_with(false, base_scope, 2, 0x5000, 8, false, &mask, |s| table.get(s as usize).copied()),
            None
        );

        // Unbounded/bindless (`every_slot == true`) unconditionally bypasses both record and reuse.
        assert_eq!(
            cache.try_reuse_with(true, base_scope, 2, 0x5000, 8, true, &mask, |s| table.get(s as usize).copied()),
            None
        );
        let mut bindless = InPlaceReuse::default();
        assert!(!bindless.record_with(
            true,
            base_scope,
            2,
            0x5000,
            8,
            true,
            &mask,
            placement,
            |s| table.get(s as usize).copied(),
        ));

        // Empty slot mask bypasses unconditionally.
        assert_eq!(
            cache.try_reuse_with(true, base_scope, 2, 0x5000, 8, false, &[0], |s| table.get(s as usize).copied()),
            None
        );

        // Any single scope/epoch mismatch invalidates reuse (no cross-list/cross-frame reuse).
        for changed in [
            InPlaceScope { list_id: 12, ..base_scope },
            InPlaceScope { part: 3, ..base_scope },
            InPlaceScope { live_serial: 8, ..base_scope },
            InPlaceScope { heap_key: 0xABCE, ..base_scope },
            InPlaceScope { buffer_seq: 101, ..base_scope },
            InPlaceScope { texture_seq: 201, ..base_scope },
            InPlaceScope { staging_moved_seq: 301, ..base_scope },
            InPlaceScope { write_lock_epoch: 401, ..base_scope },
            InPlaceScope { barrier_epoch: 501, ..base_scope },
            InPlaceScope { texture_writes: 601, ..base_scope },
            InPlaceScope { refresh_epoch: 701, ..base_scope },
        ] {
            assert_eq!(
                cache.try_reuse_with(true, changed, 2, 0x5000, 8, false, &mask, |s| table.get(s as usize).copied()),
                None
            );
        }

        // Mutating ANY single word in ANY read-slot bitmask position immediately invalidates.
        table[3][7] ^= 1;
        assert_eq!(
            cache.try_reuse_with(true, base_scope, 2, 0x5000, 8, false, &mask, |s| table.get(s as usize).copied()),
            None
        );

        // Delta patch hits on unchanged masked slots while isolating the single dirty slot.
        table[3][7] ^= 1;
        assert!(cache.record_resolved_with(
            true,
            base_scope,
            2,
            0x5000,
            8,
            false,
            &mask,
            |s| Some(1000 + s),
        ));
        table[3][7] ^= 1;
        let delta = cache
            .try_delta_with(true, base_scope, 2, 0x5000, 8, false, &mask, |s| table.get(s as usize).copied())
            .expect("delta patch hits with single dirty slot");
        assert!(delta.dirty_slots.contains(&3));
        assert!(!delta.unchanged.is_empty());
        assert!(delta.unchanged.iter().all(|&(s, w)| s != 3 && w == 1000 + s));
        // Unconditional bypass for bindless (`every_slot == true`), epoch bump, and disabled switch.
        assert!(cache
            .try_delta_with(true, base_scope, 2, 0x5000, 8, true, &mask, |s| table.get(s as usize).copied())
            .is_none());
        let bumped = InPlaceScope { buffer_seq: base_scope.buffer_seq + 1, ..base_scope };
        assert!(cache
            .try_delta_with(true, bumped, 2, 0x5000, 8, false, &mask, |s| table.get(s as usize).copied())
            .is_none());
        assert!(cache
            .try_delta_with(false, base_scope, 2, 0x5000, 8, false, &mask, |s| table.get(s as usize).copied())
            .is_none());
    }
}
