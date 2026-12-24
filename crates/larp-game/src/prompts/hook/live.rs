//! Live real-time Scaleform icon swapping for already-loaded UI movies (supported build).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};
use std::time::{Duration, Instant};

use larp_loader::LoadedImage;

use super::super::{BoundKeys, CapPart, Glyph, HookOffsets, Style, active_style, cap_parts, cap_shape, controls, label_glyphs, shown_state, watch_parts};
use super::Refused;

const SUPPORTED_BUILDER: u32 = 0x62f_3388;
const DEFINE_SHAPE_SLOTS: [u32; 4] = [0x6d3_2b10, 0x6d3_2bb0, 0x6d3_2c00, 0x6d3_2d98];
const HAL_BEGIN_SLOTS: [u32; 3] = [0x656_8e48, 0x659_0068, 0x663_1618];
/// Where the title keeps its two HALs. `0x41e930` begins the frame of both, the
/// first and then the second, with nothing in between.
const HALS: [u32; 2] = [0x74d_b0d8, 0x74d_b0e0];
const PROVIDER_DTOR_SLOT: u32 = 0x663_21a0;
const PROVIDER_DTOR_THUNK_SLOT: u32 = 0x663_21b0;
/// The vtable slots of `TreeShape::NodeData`'s `updateCache` and the
/// destructors of `TreeCacheShape` and `TreeCacheShapeLayer`.
const SHAPE_UPDATE_SLOT: u32 = DATA_RVAS[1] + 0x28;
const SHAPE_NODE_DTOR_SLOT: u32 = DATA_RVAS[2];
const LAYER_NODE_DTOR_SLOT: u32 = DATA_RVAS[3];

// Supported build Scaleform code & vtable RVAs (validated at install time):
// 0..8: ConstShape::Read, ShapeDef ctor, AddResource, Resource::Release, AddRef, Release, Stream::Populate, Stream(mem) ctor, Stream dtor
// 9..16: Provider::ReleaseCache, AttachShape, GetRenderData, updateCache, AddToUpdate, ChainUpdates, UpdateTreeData, forceUpdateImages
const CODE_RVAS: [u32; 17] = [
    0x07d_6180, 0x077_3170, 0x07d_4e40, 0x0d0_7710, 0x503_e5b0, 0x503_e5c0, 0x07d_6ce0, 0x087_f030,
    0x1ae_95f0, 0x0dd_cbd0, 0x456_b500, 0x503_e0d0, 0x018_29c0, 0x503_d720, 0x503_d750, 0x503_d800,
    0x456_a6c0,
];
// 0..3: ConstShapeWithStyles, TreeShape::NodeData, TreeCacheShape, TreeCacheShapeLayer vtables
const DATA_RVAS: [u32; 4] = [0x663_6ef0, 0x663_fb60, 0x663_2990, 0x663_2a00];

#[derive(Clone, PartialEq, Eq)]
struct RawShapeTag {
    tag_code: u16,
    body: Vec<u8>,
}

/// One shape of the icon movie as each [`Style`] has it, and the part of a key
/// cap it becomes, with its icon's number.
#[derive(Clone)]
struct IndexedShape {
    styles: [Option<RawShapeTag>; 3],
    part: Option<(u32, CapPart)>,
}

type DiffShapeMap = HashMap<u16, IndexedShape>;
type DtorFn = unsafe extern "system" fn(*mut c_void, i32) -> *mut c_void;
type UpdateCacheFn =
    unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void, *mut c_void, *mut c_void, u16) -> *mut c_void;
type PtrVoidFn = unsafe extern "system" fn(*mut c_void);
type PtrPtrFn = unsafe extern "system" fn(*mut c_void, *mut c_void) -> *mut c_void;

struct LiveTitle {
    base: usize,
    orig_define: unsafe extern "system" fn(*mut c_void, *const i32) -> i64,
    orig_hal_begin: unsafe extern "system" fn(*mut c_void) -> u8,
    orig_dtor: DtorFn,
    orig_dtor_thunk: DtorFn,
    orig_shape_update: UpdateCacheFn,
    orig_shape_node_dtor: DtorFn,
    orig_layer_node_dtor: DtorFn,
}

impl LiveTitle {
    fn data(&self, i: usize) -> usize {
        self.base + DATA_RVAS[i] as usize
    }
    fn code(&self, i: usize) -> usize {
        self.base + CODE_RVAS[i] as usize
    }
    unsafe fn fn_at<F: Copy>(&self, i: usize) -> F {
        let addr = self.code(i);
        unsafe { std::mem::transmute_copy(&addr) }
    }
}

/// The key cap shapes of one movie, read into its heap once and shared by its
/// icons: every key's label, so a newly bound key shows at once. The last of
/// its icons to go releases them.
struct CapShapes {
    cap: usize,
    nothing: usize,
    labels: HashMap<Vec<&'static str>, usize>,
}

impl Drop for CapShapes {
    fn drop(&mut self) {
        let Some(t) = LIVE.get() else { return };
        for ptr in self.labels.values().copied().chain([self.cap, self.nothing]).filter(|&p| p != 0) {
            // SAFETY: each is a shape this holds one reference to, in a heap
            // that lives as long as the icons of its movie.
            unsafe { (t.fn_at::<PtrVoidFn>(5))(ptr as *mut c_void) };
        }
    }
}

struct TrackedIcon {
    provider: usize,
    /// Its movie's heap.
    heap: usize,
    /// The icon's number ([`super::super::ICONS`]) and this shape's part of a
    /// key cap, when it can be one.
    part: Option<(u32, CapPart)>,
    /// The shape of each [`Style`], 0 when there is none. Key caps are
    /// `caps`'; here is only the one the movie came with.
    shapes: [usize; 3],
    caps: Option<Arc<CapShapes>>,
    /// The shape it shows, or the one of `caps` that looks the same.
    applied: usize,
}

impl TrackedIcon {
    /// The shape `style` shows for `keys`, 0 when there is none.
    fn wanted(&self, style: Style, keys: &BoundKeys) -> usize {
        if matches!(self.part, Some((_, CapPart::WatchOnly))) {
            return 0;
        }
        if style != Style::KeyCaps {
            return self.shapes[style as usize];
        }
        let labelled = || {
            let (number, part) = self.part?;
            let caps = self.caps.as_ref()?;
            let labels = keys.labels(controls(number)?)?;
            if labels.is_empty() {
                return Some(caps.nothing);
            }
            let label = *caps.labels.get(&labels)?;
            Some(match part {
                CapPart::Cap => caps.cap,
                CapPart::Label => label,
                CapPart::Nothing => caps.nothing,
                CapPart::WatchOnly => return None,
            })
        };
        labelled().filter(|&shape| shape != 0).unwrap_or(self.shapes[Style::Xbox as usize])
    }
}

/// The glyphs the key cap labels are drawn with.
static GLYPHS: OnceLock<HashMap<char, Glyph>> = OnceLock::new();
/// The key cap shapes of the movies that are loaded, by their heaps.
static CAPS: Mutex<Vec<(usize, Weak<CapShapes>)>> = Mutex::new(Vec::new());
/// A shape of no more bytes does not tell which movie it is from.
const SMALL_SHAPE: usize = 32;
/// How often the icons on screen are looked for ([`look_for_icons`]).
const LOOK_EVERY_MS: u128 = 33;

static LIVE: OnceLock<LiveTitle> = OnceLock::new();
static INDEXED: Mutex<Vec<Arc<DiffShapeMap>>> = Mutex::new(Vec::new());
static ICONS: Mutex<Vec<TrackedIcon>> = Mutex::new(Vec::new());
/// The [`shown_state`] the icons were last brought to.
static APPLIED_STATE: AtomicU64 = AtomicU64::new(u64::MAX);
static ICONS_GEN: AtomicU64 = AtomicU64::new(0);
static LOGGED_TRACK: AtomicBool = AtomicBool::new(false);
/// The cache nodes of shapes that are alive, each with its provider. The title
/// keeps those of a hidden part of the interface, outside every root's tree.
static SHAPE_NODES: Mutex<BTreeMap<usize, usize>> = Mutex::new(BTreeMap::new());

fn shape_tags(movie: &[u8]) -> Option<HashMap<u16, RawShapeTag>> {
    if movie.len() < 13 || !matches!(&movie[..3], b"GFX" | b"FWS") {
        return None;
    }
    let mut pos = 8 + (5 + 4 * usize::from(movie[8] >> 3)).div_ceil(8) + 4;
    let mut out = HashMap::new();
    while pos + 2 <= movie.len() {
        let hdr = u16::from_le_bytes([movie[pos], movie[pos + 1]]);
        pos += 2;
        let (code, short) = (hdr >> 6, usize::from(hdr & 0x3F));
        let len = if short == 0x3F {
            let b: [u8; 4] = movie.get(pos..pos + 4)?.try_into().ok()?;
            pos += 4;
            u32::from_le_bytes(b) as usize
        } else {
            short
        };
        let body = movie.get(pos..pos.checked_add(len)?)?;
        pos += len;
        if code == 0 {
            break;
        }
        if matches!(code, 2 | 22 | 32 | 83) && body.len() >= 2 {
            out.insert(
                u16::from_le_bytes([body[0], body[1]]),
                RawShapeTag {
                    tag_code: code,
                    body: body[2..].to_vec(),
                },
            );
        }
    }
    Some(out)
}

pub(super) fn index_shapes(
    original: &[u8],
    key_caps: Option<&[u8]>,
    playstation: Option<&[u8]>,
    glyph: &dyn Fn(char) -> Option<Glyph>,
) {
    let (Some(_), Some(xb_map)) = (LIVE.get(), shape_tags(original)) else {
        return;
    };
    GLYPHS.get_or_init(|| label_glyphs(glyph));
    let (kc_map, ps_map) = (
        key_caps.and_then(shape_tags),
        playstation.and_then(shape_tags),
    );
    let mut parts: HashMap<u16, (u32, CapPart)> =
        cap_parts(original).into_iter().map(|(shape, number, part)| (shape, (number, part))).collect();
    for (shape, number) in watch_parts(original) {
        parts.entry(shape).or_insert((number, CapPart::WatchOnly));
    }
    let diff: DiffShapeMap = xb_map
        .into_iter()
        .filter_map(|(id, xb)| {
            let part = parts.get(&id).copied();
            if matches!(part, Some((_, CapPart::WatchOnly))) {
                return Some((id, IndexedShape { styles: [Some(xb), None, None], part }));
            }
            let (kc, ps) = (
                kc_map.as_ref().and_then(|m| m.get(&id).cloned()),
                ps_map.as_ref().and_then(|m| m.get(&id).cloned()),
            );
            (part.is_some() || kc.as_ref().is_some_and(|t| t != &xb) || ps.as_ref().is_some_and(|t| t != &xb))
                .then_some((id, IndexedShape { styles: [Some(xb), kc, ps], part }))
        })
        .collect();
    if diff.is_empty() {
        return;
    }
    tracing::info!(shapes = diff.len(), "prompts: indexed live-swappable icon shapes");
    let mut indexed = INDEXED.lock().unwrap_or_else(PoisonError::into_inner);
    if indexed.len() >= 8 {
        indexed.remove(0);
    }
    indexed.push(Arc::new(diff));
    ICONS_GEN.fetch_add(1, Ordering::SeqCst);
    APPLIED_STATE.store(u64::MAX, Ordering::Release);
}

fn match_shape(id: u16, remaining: usize, peek: &[u8]) -> Option<(Style, IndexedShape)> {
    for map in INDEXED.lock().unwrap_or_else(PoisonError::into_inner).iter().rev() {
        let Some(indexed) = map.get(&id) else {
            continue;
        };
        for (idx, raw) in indexed.styles.iter().enumerate() {
            if let Some(r) = raw
                && r.body.len() == remaining
                && r.body.starts_with(peek)
            {
                return Some((Style::from_u8(idx as u8), indexed.clone()));
            }
        }
    }
    None
}

fn check_slots(image: &LoadedImage, slots: &[u32]) -> Result<usize, Refused> {
    let check = |rva: u32| -> Result<usize, Refused> {
        let ptr = unsafe { image.read_pointer(rva) }?;
        let off = ptr
            .checked_sub(image.base())
            .and_then(|o| u32::try_from(o).ok())
            .ok_or(Refused::NotATitlePointer)?;
        image.code_address(off).map_err(|_| Refused::NotATitlePointer)?;
        Ok(ptr)
    };
    let first = check(slots[0])?;
    slots[1..]
        .iter()
        .try_fold(true, |ok, &s| Ok::<_, Refused>(ok && check(s)? == first))?
        .then_some(first)
        .ok_or(Refused::NotATitlePointer)
}

pub(super) unsafe fn install(image: &LoadedImage, offsets: HookOffsets) -> Result<(), Refused> {
    if offsets.movie_address_builder.0 != SUPPORTED_BUILDER {
        return Ok(());
    }
    let orig_define = check_slots(image, &DEFINE_SHAPE_SLOTS)?;
    let orig_hal = check_slots(image, &HAL_BEGIN_SLOTS)?;
    let orig_dtor = check_slots(image, &[PROVIDER_DTOR_SLOT])?;
    let orig_dtor_thunk = check_slots(image, &[PROVIDER_DTOR_THUNK_SLOT])?;
    let orig_shape_update = check_slots(image, &[SHAPE_UPDATE_SLOT])?;
    if orig_shape_update != image.base() + CODE_RVAS[12] as usize {
        return Err(Refused::NotATitlePointer);
    }
    let orig_shape_node_dtor = check_slots(image, &[SHAPE_NODE_DTOR_SLOT])?;
    let orig_layer_node_dtor = check_slots(image, &[LAYER_NODE_DTOR_SLOT])?;
    for rva in CODE_RVAS {
        image.code_address(rva)?;
    }
    for rva in DATA_RVAS.into_iter().chain(HALS) {
        let _ = unsafe { image.read_pointer(rva) }?;
    }
    let title = unsafe {
        LiveTitle {
            base: image.base(),
            orig_define: std::mem::transmute_copy(&orig_define),
            orig_hal_begin: std::mem::transmute_copy(&orig_hal),
            orig_dtor: std::mem::transmute_copy(&orig_dtor),
            orig_dtor_thunk: std::mem::transmute_copy(&orig_dtor_thunk),
            orig_shape_update: std::mem::transmute_copy(&orig_shape_update),
            orig_shape_node_dtor: std::mem::transmute_copy(&orig_shape_node_dtor),
            orig_layer_node_dtor: std::mem::transmute_copy(&orig_layer_node_dtor),
        }
    };
    LIVE.set(title).map_err(|_| Refused::AlreadyPlaced)?;
    unsafe {
        for s in DEFINE_SHAPE_SLOTS {
            image.write_pointer(s, define_shape_loader_hook as *const () as usize)?;
        }
        for s in HAL_BEGIN_SLOTS {
            image.write_pointer(s, hal_begin_frame_hook as *const () as usize)?;
        }
        image.write_pointer(PROVIDER_DTOR_SLOT, provider_dtor_hook as *const () as usize)?;
        image.write_pointer(
            PROVIDER_DTOR_THUNK_SLOT,
            provider_dtor_thunk_hook as *const () as usize,
        )?;
        image.write_pointer(SHAPE_UPDATE_SLOT, shape_update_hook as *const () as usize)?;
        image.write_pointer(SHAPE_NODE_DTOR_SLOT, shape_node_dtor_hook as *const () as usize)?;
        image.write_pointer(LAYER_NODE_DTOR_SLOT, layer_node_dtor_hook as *const () as usize)?;
    }
    tracing::info!("prompts: installed live Scaleform keycap switching hooks");
    Ok(())
}

#[repr(C, align(16))]
struct AlignedRect([f32; 4]);
#[repr(C, align(16))]
struct AlignedStream([u64; 128]);

unsafe fn heap_alloc(p_heap: *mut c_void, size: usize) -> *mut c_void {
    if p_heap.is_null() {
        return std::ptr::null_mut();
    }
    unsafe {
        let vt = *(p_heap as *const *const usize);
        if vt.is_null() {
            return std::ptr::null_mut();
        }
        let alloc: unsafe extern "system" fn(*mut c_void, usize, usize) -> *mut c_void =
            std::mem::transmute(*vt.byte_add(80));
        alloc(p_heap, size, 0)
    }
}

unsafe fn alloc_const_shape(t: &LiveTitle, p_heap: *mut c_void) -> *mut c_void {
    unsafe {
        let cs = heap_alloc(p_heap, 80).cast::<u8>();
        if !cs.is_null() {
            cs.write_bytes(0, 80);
            *(cs as *mut usize) = t.data(0);
            *(cs.add(8) as *mut i32) = 1;
        }
        cs.cast()
    }
}

/// Reads `raw` into a new shape in `p_heap`; null when it cannot.
///
/// # Safety
/// `load_process` is the title's, in its shape loader, and `p_heap` its movie's heap.
unsafe fn read_raw(t: &LiveTitle, load_process: *mut c_void, p_heap: *mut c_void, raw: &RawShapeTag) -> *mut c_void {
    let Ok(len) = i32::try_from(raw.body.len()) else {
        return std::ptr::null_mut();
    };
    unsafe {
        let cs = alloc_const_shape(t, p_heap);
        if cs.is_null() {
            return cs;
        }
        let read_shape: unsafe extern "system" fn(*mut c_void, *mut c_void, i32, i32, u8) -> u8 = t.fn_at(0);
        let mem_ctor: unsafe extern "system" fn(
            *mut c_void,
            *const u8,
            i32,
            *mut c_void,
            *mut c_void,
            *mut c_void,
        ) -> *mut c_void = t.fn_at(7);
        let stream_dtor: PtrVoidFn = t.fn_at(8);
        let (log, parse_ctrl) = (
            *(load_process.byte_add(88) as *const *mut c_void),
            *(load_process.byte_add(96) as *const *mut c_void),
        );
        let mut alt_s = AlignedStream([0u64; 128]);
        let alt_ptr = alt_s.0.as_mut_ptr().cast::<c_void>();
        mem_ctor(alt_ptr, raw.body.as_ptr(), len, p_heap, log, parse_ctrl);
        let old_alt = *(load_process.byte_add(1048) as *const *mut c_void);
        *(load_process.byte_add(1048) as *mut *mut c_void) = alt_ptr;
        read_shape(cs, load_process, i32::from(raw.tag_code), len, 1);
        *(load_process.byte_add(1048) as *mut *mut c_void) = old_alt;
        stream_dtor(alt_ptr);
        cs
    }
}

/// A part of a key cap as the movie would have it.
fn cap_tag(part: CapPart, keys: &[&str]) -> Option<RawShapeTag> {
    /// `DefineShape3`, which [`cap_shape`] writes.
    const DEFINE_SHAPE_3: u16 = 32;
    let body = cap_shape(part, keys, GLYPHS.get()?)?;
    Some(RawShapeTag { tag_code: DEFINE_SHAPE_3, body: body.after_id().to_vec() })
}

/// The key cap shapes of the movie loading into `p_heap`, read with its first icon.
///
/// # Safety
/// As for [`read_raw`].
unsafe fn caps_for(t: &LiveTitle, load_process: *mut c_void, p_heap: *mut c_void) -> Arc<CapShapes> {
    // Only this movie's are held on to: another's must go with its last icon.
    let find = |all: &mut Vec<(usize, Weak<CapShapes>)>| {
        all.retain(|(_, caps)| caps.strong_count() != 0);
        all.iter().filter(|&&(heap, _)| heap == p_heap as usize).find_map(|(_, caps)| caps.upgrade())
    };
    if let Some(caps) = find(&mut CAPS.lock().unwrap_or_else(PoisonError::into_inner)) {
        return caps;
    }
    let read = |part: CapPart, keys: &[&str]| {
        // SAFETY: the caller's.
        cap_tag(part, keys).map_or(0, |raw| unsafe { read_raw(t, load_process, p_heap, &raw) } as usize)
    };
    let caps = Arc::new(CapShapes {
        cap: read(CapPart::Cap, &[]),
        nothing: read(CapPart::Nothing, &[]),
        labels: BoundKeys::now()
            .all_labels()
            .into_iter()
            .map(|keys| {
                let shape = read(CapPart::Label, &keys);
                (keys, shape)
            })
            .filter(|&(_, shape)| shape != 0)
            .collect(),
    });
    tracing::debug!(labels = caps.labels.len(), "prompts: key cap labels read into a movie");
    CAPS.lock().unwrap_or_else(PoisonError::into_inner).push((p_heap as usize, Arc::downgrade(&caps)));
    caps
}

extern "system" fn define_shape_loader_hook(load_process: *mut c_void, tag_info: *const i32) -> i64 {
    let Some(t) = LIVE.get() else {
        return 0;
    };
    if load_process.is_null()
        || tag_info.is_null()
        || INDEXED
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_empty()
    {
        return unsafe { (t.orig_define)(load_process, tag_info) };
    }
    unsafe {
        let alt = *(load_process.byte_add(1048) as *const *mut u8);
        let stream = if alt.is_null() {
            load_process.byte_add(80) as *mut u8
        } else {
            alt
        };
        let f = stream as *const i32;
        let populate: unsafe extern "system" fn(*mut c_void, i32) = t.fn_at(6);
        *stream.add(41) = 0;
        if (*f.add(20)).wrapping_sub(*f.add(19)) <= 1 {
            populate(stream.cast(), 2);
        }
        let tag_end = (*tag_info.add(3)).wrapping_add(*tag_info.add(2));
        let abs = (*f.add(21)).wrapping_sub(*f.add(20)).wrapping_add(*f.add(19));
        let remaining = tag_end.wrapping_sub(abs).wrapping_sub(2);
        let Ok(rem_len) = usize::try_from(remaining) else {
            return (t.orig_define)(load_process, tag_info);
        };
        let wanted = 2 + rem_len.min(32);
        if usize::try_from((*f.add(20)).wrapping_sub(*f.add(19))).unwrap_or(0) < wanted {
            populate(stream.cast(), wanted as i32);
        }
        let (Ok(pos), Ok(data_size)) = (usize::try_from(*f.add(19)), usize::try_from(*f.add(20)))
        else {
            return (t.orig_define)(load_process, tag_info);
        };
        let buf = *(stream.add(96) as *const *const u8);
        let Some(end2) = pos.checked_add(2).filter(|&e| e <= data_size && !buf.is_null()) else {
            return (t.orig_define)(load_process, tag_info);
        };
        let shape_id = u16::from_le_bytes([*buf.add(pos), *buf.add(pos + 1)]);
        let peek = std::slice::from_raw_parts(
            buf.add(end2),
            (data_size - end2).min(rem_len).min(32),
        );
        let Some((loaded_style, indexed)) = match_shape(shape_id, rem_len, peek) else {
            return (t.orig_define)(load_process, tag_info);
        };
        let load_task = *(load_process.byte_add(56) as *const *mut c_void);
        if load_task.is_null() {
            return (t.orig_define)(load_process, tag_info);
        }
        let p_heap = *(load_task.byte_add(56) as *const *mut c_void);
        if p_heap.is_null() {
            return (t.orig_define)(load_process, tag_info);
        }
        // So small a shape, such as one that shows nothing, may be any movie's.
        // It is taken for an icon's after another of the same movie, and stays
        // as it is loaded before.
        let in_icon_movie = || ICONS.lock().unwrap_or_else(PoisonError::into_inner).iter().any(|icon| icon.heap == p_heap as usize);
        if rem_len <= SMALL_SHAPE && !in_icon_movie() {
            return (t.orig_define)(load_process, tag_info);
        }
        let Ok(next_pos) = u32::try_from(end2) else {
            return (t.orig_define)(load_process, tag_info);
        };
        *(stream.add(76) as *mut u32) = next_pos;
        let read_shape: unsafe extern "system" fn(*mut c_void, *mut c_void, i32, i32, u8) -> u8 =
            t.fn_at(0);
        let loaded_cs = alloc_const_shape(t, p_heap);
        if loaded_cs.is_null() {
            return 0;
        }
        read_shape(loaded_cs, load_process, *tag_info, remaining, 1);

        let def = heap_alloc(p_heap, 48);
        if def.is_null() {
            (t.fn_at::<PtrVoidFn>(5))(loaded_cs);
            return 0;
        }
        (t.fn_at::<PtrPtrFn>(1))(def, loaded_cs);
        let get_bounds: unsafe extern "system" fn(*mut c_void, *mut [f32; 4], f32) =
            std::mem::transmute(*(*(def as *const *const usize)).byte_add(56));
        let mut rect = AlignedRect([0.0; 4]);
        get_bounds(def, &raw mut rect.0, 0.0);
        let (res_release, add_ref, rel): (PtrVoidFn, PtrVoidFn, PtrVoidFn) =
            (t.fn_at(3), t.fn_at(4), t.fn_at(5));
        let added = *(load_process.byte_add(952) as *const u32) == 0;
        if !added {
            res_release(def);
            rel(loaded_cs);
            return 0;
        }
        let char_id = u32::from(shape_id);
        let add_res: unsafe extern "system" fn(*mut c_void, *const u32, *mut c_void) -> i64 =
            t.fn_at(2);
        add_res(load_task, &raw const char_id, def);
        let provider = *(def.byte_add(32) as *const *mut c_void);
        if !provider.is_null() {
            add_ref(provider);
        }
        res_release(def);
        if provider.is_null() {
            rel(loaded_cs);
            return 0;
        }
        if (*(provider.byte_add(8) as *const AtomicI32)).load(Ordering::Acquire) <= 1 {
            rel(loaded_cs);
            rel(provider);
            return 0;
        }

        let mut cs_ptrs = [0usize; 3];
        cs_ptrs[loaded_style as usize] = loaded_cs as usize;
        for style in [Style::Xbox, Style::PlayStation] {
            if style != loaded_style
                && let Some(raw) = &indexed.styles[style as usize]
            {
                cs_ptrs[style as usize] = read_raw(t, load_process, p_heap, raw) as usize;
            }
        }
        let caps = indexed
            .part
            .filter(|&(_, p)| p != CapPart::WatchOnly && super::shows_key_caps())
            .map(|_| caps_for(t, load_process, p_heap));
        // A movie that came with key caps shows those of play on foot.
        let mut applied = loaded_cs as usize;
        if loaded_style == Style::KeyCaps
            && let (Some((number, part)), Some(caps)) = (indexed.part, &caps)
        {
            let loaded = indexed.styles[Style::KeyCaps as usize].as_ref();
            let same = |keys: &[&'static str]| cap_tag(part, keys).as_ref() == loaded;
            applied = match part {
                CapPart::Cap if same(&[]) => caps.cap,
                CapPart::Nothing if same(&[]) => caps.nothing,
                CapPart::Label => controls(number)
                    .and_then(super::super::input_labels)
                    .filter(|keys| same(keys))
                    .and_then(|keys| caps.labels.get(&keys).copied())
                    .unwrap_or(applied),
                _ => applied,
            };
        }
        let (tracked, old_icon) = {
            let mut icons = ICONS.lock().unwrap_or_else(PoisonError::into_inner);
            let old = icons
                .iter()
                .position(|i| i.provider == provider as usize)
                .map(|p| icons.swap_remove(p));
            icons.push(TrackedIcon {
                provider: provider as usize,
                heap: p_heap as usize,
                part: indexed.part,
                shapes: cs_ptrs,
                caps,
                applied,
            });
            (icons.len(), old)
        };
        if let Some(old) = old_icon {
            for ptr in old.shapes.into_iter().filter(|&p| p != 0) {
                rel(ptr as *mut c_void);
            }
        }
        rel(provider);
        ICONS_GEN.fetch_add(1, Ordering::SeqCst);
        APPLIED_STATE.store(u64::MAX, Ordering::SeqCst);
        if !LOGGED_TRACK.swap(true, Ordering::Relaxed) {
            tracing::info!(
                shape_id,
                ?loaded_style,
                tracked,
                "prompts: tracking live-swappable icon shapes"
            );
        }
    }
    0
}

fn untrack(t: &LiveTitle, provider: usize) {
    let removed = {
        let mut icons = ICONS.lock().unwrap_or_else(PoisonError::into_inner);
        icons
            .iter()
            .position(|i| i.provider == provider)
            .map(|p| icons.swap_remove(p))
    };
    if let Some(icon) = removed {
        let release: PtrVoidFn = unsafe { t.fn_at(5) };
        for ptr in icon.shapes.into_iter().filter(|&p| p != 0) {
            unsafe { release(ptr as *mut c_void) };
        }
    }
}

extern "system" fn provider_dtor_hook(provider: *mut c_void, flags: i32) -> *mut c_void {
    let Some(t) = LIVE.get() else {
        return provider;
    };
    untrack(t, provider as usize);
    unsafe { (t.orig_dtor)(provider, flags) }
}

extern "system" fn provider_dtor_thunk_hook(subobj: *mut c_void, flags: i32) -> *mut c_void {
    let Some(t) = LIVE.get() else {
        return subobj;
    };
    untrack(t, (subobj as usize).wrapping_sub(16));
    unsafe { (t.orig_dtor_thunk)(subobj, flags) }
}

extern "system" fn shape_update_hook(
    nd: *mut c_void,
    hal: *mut c_void,
    cont: *mut c_void,
    prev: *mut c_void,
    entry: *mut c_void,
    depth: u16,
) -> *mut c_void {
    let Some(t) = LIVE.get() else {
        return std::ptr::null_mut();
    };
    unsafe {
        let node = (t.orig_shape_update)(nd, hal, cont, prev, entry, depth);
        if !node.is_null() {
            let vt = *(node as *const usize);
            if vt == t.data(2) || vt == t.data(3) {
                let provider = *(nd.byte_add(144) as *const usize);
                SHAPE_NODES.lock().unwrap_or_else(PoisonError::into_inner).insert(node as usize, provider);
            }
        }
        node
    }
}

fn forget_node(node: *mut c_void) {
    SHAPE_NODES.lock().unwrap_or_else(PoisonError::into_inner).remove(&(node as usize));
}

extern "system" fn shape_node_dtor_hook(node: *mut c_void, flags: i32) -> *mut c_void {
    let Some(t) = LIVE.get() else {
        return node;
    };
    forget_node(node);
    unsafe { (t.orig_shape_node_dtor)(node, flags) }
}

extern "system" fn layer_node_dtor_hook(node: *mut c_void, flags: i32) -> *mut c_void {
    let Some(t) = LIVE.get() else {
        return node;
    };
    forget_node(node);
    unsafe { (t.orig_layer_node_dtor)(node, flags) }
}

#[derive(Clone, Copy)]
enum PrevRef {
    Raw(usize),
    Rebuilt(usize),
}

struct PendingRebuild {
    hal: usize,
    root: usize,
    cont: usize,
    entry: usize,
    nd: usize,
    depth: u16,
    prev: PrevRef,
}

// Offsets read from supported build Scaleform TreeCacheNode/Container/Root
// (gated at install() by SUPPORTED_BUILDER + vtable/code RVA validation):
// +16 prev, +24 next, +32 root (0 outside every tree), +40 entry/pRenderer, +64 pMaskNode (TreeCacheNode*),
// +72 depth, +96 Children sentinel, +120 Children.pFirst, +144 ShapeMeshProvider,
// +176/+200 pending updates.
//
// Phase 1 destroys matching `TreeCacheShape` / `TreeCacheShapeLayer` nodes
// BEFORE `ShapeMeshProvider::ReleaseCache` tears down their `MeshKeySet`, so
// `TreeCacheShapeLayer::~TreeCacheShapeLayer -> MeshKey::Release` never
// touches a freed `MeshKeySet`.
//
// A part of the interface the title hides leaves its root's tree but keeps its
// nodes and their `MeshKey`s, so those are destroyed as well
// (`destroy_hidden_nodes`). Shown again, its containers' `UpdateSubtree` makes
// new ones.
unsafe fn detach_swapped_nodes(
    t: &LiveTitle,
    (hal, root): (usize, usize),
    swapped: &HashSet<usize>,
    cont: usize,
    out: &mut Vec<PendingRebuild>,
) {
    debug_assert!(root != 0 && cont != 0);
    let mut visit = |node: usize, prev: PrevRef| -> Option<usize> {
        if node == 0 {
            return None;
        }
        unsafe {
            let vt = *(node as *const usize);
            debug_assert!(vt != 0);
            if vt == t.data(2) || vt == t.data(3) {
                let entry = *((node + 40) as *const usize);
                if entry == 0 {
                    return None;
                }
                let get_rd: unsafe extern "system" fn(*mut c_void) -> *mut c_void = t.fn_at(11);
                let nd = get_rd(entry as *mut c_void) as usize;
                if nd == 0
                    || *(nd as *const usize) != t.data(1)
                    || !swapped.contains(&*((nd + 144) as *const usize))
                {
                    return None;
                }
                let depth = *((node + 72) as *const u16);
                destroy_node(node, entry);
                let idx = out.len();
                out.push(PendingRebuild {
                    hal,
                    root,
                    cont,
                    entry,
                    nd,
                    depth,
                    prev,
                });
                Some(idx)
            } else if vt != 0 && *((vt + 0x60) as *const usize) == t.code(16) {
                detach_swapped_nodes(t, (hal, root), swapped, node, out);
                None
            } else {
                None
            }
        }
    };
    unsafe {
        let _ = visit(*((cont + 64) as *const usize), PrevRef::Raw(0));
        let sentinel = cont + 96;
        let mut child = *((cont + 120) as *const usize);
        let mut last_rebuilt = None;
        while child != 0 && child != sentinel {
            let next = *((child + 24) as *const usize);
            let prev = match last_rebuilt {
                Some(idx) => PrevRef::Rebuilt(idx),
                None => PrevRef::Raw(*((child + 16) as *const usize)),
            };
            last_rebuilt = visit(child, prev);
            child = next;
        }
    }
}

/// # Safety
/// `node` is a live shape cache node of `entry`, and no root has an update waiting.
unsafe fn destroy_node(node: usize, entry: usize) {
    unsafe {
        // SAFETY: `entry` (`TreeNode`) owns its `TreeCacheNode` (`node`) via `+40`
        // (`pRenderer`) and outlives `~TreeCacheNode()`. One it has since in
        // the place of `node` stays its own.
        let renderer = (entry + 40) as *mut usize;
        if *renderer == node {
            *renderer = 0;
        }
        let dtor: DtorFn = std::mem::transmute(*(*(node as *const usize) as *const usize));
        dtor(node as *mut c_void, 1);
    }
}

/// Destroys the nodes of `swapped` that are in no tree, and returns how many.
///
/// # Safety
/// On the title's render thread, with no root having an update waiting.
unsafe fn destroy_hidden_nodes(swapped: &HashSet<usize>) -> usize {
    let nodes: Vec<usize> = SHAPE_NODES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .filter(|(_, provider)| swapped.contains(provider))
        .map(|(&node, _)| node)
        .collect();
    let mut destroyed = 0;
    for node in nodes {
        unsafe {
            let (root, entry) = (*((node + 32) as *const usize), *((node + 40) as *const usize));
            if root == 0 && entry != 0 {
                destroy_node(node, entry);
                destroyed += 1;
            }
        }
    }
    destroyed
}

/// The providers of `swapped` that a node in a tree draws, other than the
/// nodes `reached`. Their meshes go on being drawn, so they cannot be freed.
///
/// # Safety
/// As for [`destroy_hidden_nodes`].
unsafe fn drawn_besides(swapped: &HashSet<usize>, reached: &HashSet<usize>) -> HashSet<usize> {
    let nodes = SHAPE_NODES.lock().unwrap_or_else(PoisonError::into_inner);
    nodes
        .iter()
        .filter(|&(&node, provider)| {
            swapped.contains(provider) && !reached.contains(&node) && unsafe { *((node + 32) as *const usize) } != 0
        })
        .map(|(_, &provider)| provider)
        .collect()
}

/// Adds the shape nodes under `cont` that [`detach_swapped_nodes`] goes over.
///
/// # Safety
/// As for [`detach_swapped_nodes`]; only reads.
unsafe fn reach(t: &LiveTitle, cont: usize, reached: &mut HashSet<usize>) {
    let mut visit = |node: usize| unsafe {
        let vt = *(node as *const usize);
        if vt == t.data(2) || vt == t.data(3) {
            reached.insert(node);
        } else if vt != 0 && *((vt + 0x60) as *const usize) == t.code(16) {
            reach(t, node, reached);
        }
    };
    unsafe {
        let mask = *((cont + 64) as *const usize);
        if mask != 0 {
            visit(mask);
        }
        let sentinel = cont + 96;
        let mut child = *((cont + 120) as *const usize);
        while child != 0 && child != sentinel {
            visit(child);
            child = *((child + 24) as *const usize);
        }
    }
}

/// The roots of `hals`, each with its HAL.
///
/// # Safety
/// `hals` are the title's, on its render thread, after their begin-frames.
unsafe fn roots_of(hals: &[usize]) -> Vec<(usize, usize)> {
    let mut roots = Vec::new();
    for &hal in hals {
        unsafe {
            let sentinel = hal + 304;
            let mut root = *((hal + 328) as *const usize);
            while root != 0 && root != sentinel {
                roots.push((hal, root));
                root = *((root + 24) as *const usize);
            }
        }
    }
    roots
}

/// Whether the title has changed `root` without updating its tree yet.
unsafe fn update_waits(root: usize) -> bool {
    unsafe { *((root + 176) as *const usize) != 0 || *((root + 200) as *const u32) != 0 }
}

/// Notes that the HAL `hal`, one of the title's `all`, began a frame or could
/// not (`ok`): true with the last of them, when each has begun this one.
fn all_begun(all: [usize; 2], hal: usize, ok: bool) -> bool {
    static BEGUN: AtomicU32 = AtomicU32::new(0);
    let Some(i) = all.iter().position(|&h| h == hal && h != 0) else { return false };
    let bit = 1 << i;
    let begun = if ok { BEGUN.fetch_or(bit, Ordering::AcqRel) | bit } else { BEGUN.fetch_and(!bit, Ordering::AcqRel) & !bit };
    if all[i + 1..].iter().any(|&h| h != 0) {
        return false;
    }
    BEGUN.store(0, Ordering::Release);
    all.iter().enumerate().all(|(i, &h)| h == 0 || begun & 1 << i != 0)
}

/// Adds the icons drawn under `cont` to `seen`, a bit for each number.
///
/// # Safety
/// As for [`detach_swapped_nodes`], on a root with no update waiting; only reads.
unsafe fn icons_under(t: &LiveTitle, cont: usize, icons: &HashMap<usize, u32>, seen: &mut u64) {
    let mut visit = |node: usize| {
        if node == 0 {
            return;
        }
        unsafe {
            let vt = *(node as *const usize);
            if vt == t.data(2) || vt == t.data(3) {
                let entry = *((node + 40) as *const usize);
                if entry == 0 {
                    return;
                }
                let get_rd: unsafe extern "system" fn(*mut c_void) -> *mut c_void = t.fn_at(11);
                let nd = get_rd(entry as *mut c_void) as usize;
                if nd != 0
                    && *(nd as *const usize) == t.data(1)
                    && let Some(number) = icons.get(&*((nd + 144) as *const usize))
                {
                    *seen |= 1u64.checked_shl(*number).unwrap_or(0);
                }
            } else if vt != 0 && *((vt + 0x60) as *const usize) == t.code(16) {
                icons_under(t, node, icons, seen);
            }
        }
    };
    unsafe {
        let sentinel = cont + 96;
        let mut child = *((cont + 120) as *const usize);
        while child != 0 && child != sentinel {
            let next = *((child + 24) as *const usize);
            visit(child);
            child = next;
        }
    }
}

/// Notes which button icons the title's interface shows now
/// ([`super::super::shown_controls`]), every [`LOOK_EVERY_MS`]. A root with an
/// update waiting keeps what it showed last.
///
/// # Safety
/// As for [`roots_of`], with every HAL of the title.
unsafe fn look_for_icons(t: &LiveTitle, hals: &[usize]) {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    static ROOTS: Mutex<Vec<(usize, u64)>> = Mutex::new(Vec::new());
    {
        let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
        if last.is_some_and(|at| at.elapsed().as_millis() < LOOK_EVERY_MS) {
            return;
        }
        *last = Some(Instant::now());
    }
    let icons: HashMap<usize, u32> = ICONS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .filter_map(|i| Some((i.provider, i.part?.0)))
        .collect();
    let mut roots = ROOTS.lock().unwrap_or_else(PoisonError::into_inner);
    let mut now = Vec::new();
    for (_, root) in unsafe { roots_of(hals) } {
        let mut seen = 0;
        if unsafe { update_waits(root) } {
            seen = roots.iter().find(|&&(r, _)| r == root).map_or(0, |&(_, s)| s);
        } else {
            unsafe { icons_under(t, root, &icons, &mut seen) };
        }
        now.push((root, seen));
    }
    super::super::SHOWN_ICONS.store(now.iter().fold(0, |all, &(_, s)| all | s), Ordering::Release);
    *roots = now;
}

/// When to try again to swap the icons that were held back.
static AGAIN: Mutex<Option<Instant>> = Mutex::new(None);
const AGAIN_AFTER: Duration = Duration::from_millis(500);

extern "system" fn hal_begin_frame_hook(hal: *mut c_void) -> u8 {
    let Some(t) = LIVE.get() else {
        return 0;
    };
    let ok = unsafe { (t.orig_hal_begin)(hal) };
    // An icon's shape is drawn by the trees of both HALs, so a swap waits for
    // both and goes over all of them: what one misses is drawn this frame with
    // the meshes the swap let go of.
    let all = HALS.map(|rva| unsafe { *((t.base + rva as usize) as *const usize) });
    if !all_begun(all, hal as usize, ok != 0) {
        return ok;
    }
    let hals: Vec<usize> = all.into_iter().filter(|&hal| hal != 0).collect();
    let state = shown_state();
    if super::super::WATCH_ICONS.load(Ordering::Acquire) {
        unsafe { look_for_icons(t, &hals) };
    }
    let again = AGAIN.lock().unwrap_or_else(PoisonError::into_inner).is_some_and(|at| Instant::now() >= at);
    if APPLIED_STATE.load(Ordering::Acquire) == state && !again {
        return ok;
    }
    *AGAIN.lock().unwrap_or_else(PoisonError::into_inner) = None;
    let (want, keys) = (active_style(), BoundKeys::now());
    let epoch = ICONS_GEN.load(Ordering::Acquire);
    let mut to_swap = Vec::new();
    unsafe {
        let (add_ref, rel, rel_cache, attach): (PtrVoidFn, PtrVoidFn, PtrVoidFn, PtrPtrFn) =
            (t.fn_at(4), t.fn_at(5), t.fn_at(9), t.fn_at(10));
        // Snapshot under `ICONS` with owned RefCountBase refs (`[provider+8]` > 0
        // and `new_cs`), then drop the lock before calling into Scaleform.
        {
            let mut icons = ICONS.lock().unwrap_or_else(PoisonError::into_inner);
            if icons.is_empty() {
                return ok;
            }
            for icon in icons.iter_mut() {
                let new_cs = icon.wanted(want, &keys);
                if new_cs == 0 || new_cs == icon.applied {
                    continue;
                }
                let rc = &*((icon.provider + 8) as *const AtomicI32);
                if rc
                    .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                        (n > 0).then(|| n.checked_add(1)).flatten()
                    })
                    .is_err()
                {
                    continue;
                }
                add_ref(new_cs as *mut c_void);
                icon.applied = new_cs;
                to_swap.push((icon.provider, new_cs));
            }
        }
        let mut swapped: HashSet<usize> = to_swap.iter().map(|&(p, _)| p).collect();
        let (chain, upd_tree): (PtrVoidFn, unsafe extern "system" fn(*mut c_void, *mut c_void)) =
            (t.fn_at(14), t.fn_at(15));
        let mut pending = Vec::new();
        let mut hidden = 0;
        let mut held_back = HashSet::new();
        if !swapped.is_empty() {
            // Phase 1: drain pending tree updates and destroy old shape cache nodes
            // while each provider's `MeshKeySet` is still alive.
            let roots = roots_of(&hals);
            for &(hal, root) in &roots {
                if update_waits(root) {
                    chain(root as *mut c_void);
                    upd_tree(root as *mut c_void, hal as *mut c_void);
                }
            }
            // What the walk below cannot reach, as a mask of a leaf, is left
            // whole instead of being taken apart and put together again.
            let mut reached = HashSet::new();
            for &(_, root) in &roots {
                reach(t, root, &mut reached);
            }
            held_back = drawn_besides(&swapped, &reached);
            swapped.retain(|provider| !held_back.contains(provider));
            for &(hal, root) in &roots {
                detach_swapped_nodes(t, (hal, root), &swapped, root, &mut pending);
            }
            hidden = destroy_hidden_nodes(&swapped);
            // None is left in a tree now. One that is keeps its meshes all the same.
            held_back.extend(drawn_besides(&swapped, &HashSet::new()));
        }
        if !held_back.is_empty() {
            static TOLD: AtomicBool = AtomicBool::new(false);
            if !TOLD.swap(true, Ordering::Relaxed) {
                tracing::warn!(icons = held_back.len(), "prompts: icons drawn out of reach keep their shapes for now");
            }
            *AGAIN.lock().unwrap_or_else(PoisonError::into_inner) = Some(Instant::now() + AGAIN_AFTER);
        }
        // Phase 2: release old `MeshKeySet` caches and attach the new shapes.
        let mut held_providers = Vec::with_capacity(to_swap.len());
        for (provider, new_cs) in to_swap {
            if held_back.contains(&provider) {
                let mut icons = ICONS.lock().unwrap_or_else(PoisonError::into_inner);
                if let Some(icon) = icons.iter_mut().find(|icon| icon.provider == provider) {
                    icon.applied = 0;
                }
                drop(icons);
            } else {
                rel_cache((provider + 0x18) as *mut c_void);
                attach(provider as *mut c_void, new_cs as *mut c_void);
            }
            rel(new_cs as *mut c_void);
            held_providers.push(provider);
        }
        // Phase 3: rebuild the detached shape cache nodes against the new shapes.
        let mut dirty_roots = HashSet::new();
        if !pending.is_empty() {
            let add: unsafe extern "system" fn(*mut c_void, *mut c_void, u32) -> u32 = t.fn_at(13);
            let mut rebuilt = vec![0usize; pending.len()];
            for (i, item) in pending.iter().enumerate() {
                let prev = match item.prev {
                    PrevRef::Raw(p) => p,
                    PrevRef::Rebuilt(idx) => rebuilt[idx],
                };
                let child = shape_update_hook(
                    item.nd as *mut c_void,
                    item.hal as *mut c_void,
                    item.cont as *mut c_void,
                    prev as *mut c_void,
                    item.entry as *mut c_void,
                    item.depth,
                );
                if !child.is_null() {
                    rebuilt[i] = child as usize;
                    add(item.root as *mut c_void, child, 1 | 0x100_0000);
                } else {
                    rebuilt[i] = prev;
                }
                // The container's batches have the destroyed node's meshes.
                add(item.root as *mut c_void, item.cont as *mut c_void, 0x100_0000);
                dirty_roots.insert((item.hal, item.root));
            }
            for &(hal, root) in &dirty_roots {
                chain(root as *mut c_void);
                upd_tree(root as *mut c_void, hal as *mut c_void);
            }
        }
        if !swapped.is_empty() {
            tracing::debug!(
                ?want,
                icons = swapped.len(),
                hidden,
                rebuilt_roots = dirty_roots.len(),
                "prompts: live-switched icon shapes"
            );
        }
        for provider in held_providers {
            rel(provider as *mut c_void);
        }
        // An icon that came meanwhile is swapped next time. It counts up before
        // it resets the state, so one that came before this store is seen after it.
        APPLIED_STATE.store(state, Ordering::SeqCst);
        if ICONS_GEN.load(Ordering::SeqCst) != epoch {
            APPLIED_STATE.store(u64::MAX, Ordering::Release);
        }
    }
    ok
}

#[cfg(test)]
mod tests {
    use super::*;

    extern "system" fn note_destroyed(node: *mut c_void, _: i32) -> *mut c_void {
        unsafe { *(node.byte_add(48) as *mut usize) = 1 };
        node
    }

    #[test]
    fn a_swap_waits_for_the_last_hal_to_begin() {
        let both = [0x1000, 0x2000];
        let turn = |hal, ok| all_begun(both, hal, ok);
        assert_eq!([turn(0x1000, true), turn(0x2000, true)], [false, true]);
        assert_eq!([turn(0x1000, false), turn(0x2000, true)], [false, false], "the first could not begin");
        assert_eq!([turn(0x1000, true), turn(0x2000, false)], [false, false]);
        assert!(!turn(0x2000, true), "the second alone");
        assert_eq!([turn(0x3000, true), turn(0x1000, true), turn(0x2000, true)], [false, false, true], "not one of the two");
        assert!(all_begun([0x1000, 0], 0x1000, true), "the only one");
    }

    #[test]
    fn a_swap_destroys_the_nodes_of_hidden_icons_only() {
        const PROVIDER: usize = 0x9000;
        let vtable = [note_destroyed as *const () as usize];
        let mut entries = [[0usize; 6]; 3];
        let mut nodes = [[0usize; 7]; 3];
        for (i, (root, provider)) in [(0, PROVIDER), (0x8000, PROVIDER), (0, PROVIDER + 1)].into_iter().enumerate() {
            nodes[i][0] = vtable.as_ptr() as usize;
            nodes[i][4] = root;
            nodes[i][5] = entries[i].as_ptr() as usize;
            entries[i][5] = nodes[i].as_ptr() as usize;
            SHAPE_NODES.lock().unwrap().insert(nodes[i].as_ptr() as usize, provider);
        }
        let drawn = |reached: &[usize]| unsafe { drawn_besides(&HashSet::from([PROVIDER]), &reached.iter().copied().collect()) };
        assert_eq!((drawn(&[nodes[1].as_ptr() as usize]).len(), drawn(&[])), (0, HashSet::from([PROVIDER])));
        assert_eq!(unsafe { destroy_hidden_nodes(&HashSet::from([PROVIDER])) }, 1);
        let state = |i: usize| unsafe {
            (std::ptr::read_volatile(&raw const nodes[i][6]), std::ptr::read_volatile(&raw const entries[i][5]) != 0)
        };
        assert_eq!([state(0), state(1), state(2)], [(1, false), (0, true), (0, true)]);
        for node in &nodes {
            forget_node(node.as_ptr() as *mut c_void);
        }
    }

    #[test]
    fn watch_only_shape_matches_after_indexing() {
        let shape_id = 0x7777u16;
        let body = vec![0x11, 0x22, 0x33, 0x44, 0x55, 0x66];
        let raw = RawShapeTag { tag_code: 32, body: body.clone() };
        let indexed = IndexedShape { styles: [Some(raw), None, None], part: Some((29, CapPart::WatchOnly)) };
        let mut map = HashMap::new();
        map.insert(shape_id, indexed);
        INDEXED.lock().unwrap().push(Arc::new(map));
        let matched = match_shape(shape_id, body.len(), &body);
        INDEXED.lock().unwrap().retain(|m| !m.contains_key(&shape_id));
        let (style, shape) = matched.expect("WatchOnly shape should match its original bytes");
        assert_eq!(style, Style::Xbox);
        assert_eq!(shape.part, Some((29, CapPart::WatchOnly)));
    }
}
