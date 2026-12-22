//! Bounded local captures around the same DLSS SR dispatch. No GPU waits.
use crate::{barriers, host::HostList, object::This, shader_replace::neon};
use std::{
    path::PathBuf,
    sync::{
        OnceLock,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
};
use windows::Win32::Graphics::Direct3D12::*;

fn directory() -> Option<&'static PathBuf> {
    static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();
    DIR.get_or_init(|| {
        std::env::var_os("LARP_NEON_DIR")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute() && p.is_dir())
    })
    .as_ref()
}

fn dimensions_ok(sizes: [[u64; 2]; 4], render: [u32; 2], upscale: [u32; 2], full_mv: bool) -> bool {
    let required = [
        render,
        render,
        if full_mv { upscale } else { render },
        upscale,
    ];
    sizes
        .iter()
        .zip(required)
        .all(|(s, r)| (0..2).all(|i| r[i] > 0 && s[i] >= u64::from(r[i])))
}

pub(crate) fn inspect(
    id: u64,
    resources: [This; 4],
    render: [u32; 2],
    upscale: [u32; 2],
    full_mv: bool,
    repaired: bool,
) -> Option<u64> {
    let flags = neon();
    static BAD: AtomicU64 = AtomicU64::new(0);
    let requested = window(id, resources, render, upscale, full_mv);
    if flags[8] && (id == 1 || requested || repaired || id.is_multiple_of(120)) {
        let mut formats = [0; 4];
        let mut sizes = [[0u64; 2]; 4];
        for (i, r) in resources.into_iter().enumerate() {
            if let Some(tex) = crate::resource::host_resource(r) {
                // SAFETY: the dispatch holds the title resources through the call.
                let d = unsafe { tex.GetDesc() };
                sizes[i] = [d.Width, u64::from(d.Height)];
                formats[i] = d.Format.0;
            }
        }
        let ok = dimensions_ok(sizes, render, upscale, full_mv);
        let bad = if ok && !repaired {
            BAD.load(Relaxed)
        } else {
            BAD.fetch_add(1, Relaxed) + 1
        };
        if id == 1
            || requested
            || id.is_multiple_of(600)
            || (!ok || repaired) && bad.is_power_of_two()
        {
            tracing::info!(
                id,
                ?sizes,
                ?formats,
                ?render,
                ?upscale,
                full_mv,
                ok,
                repaired,
                bad,
                "neon2: DLSS validation"
            );
        }
    }
    requested.then_some(id)
}

pub(crate) struct Frame {
    path: PathBuf,
    buffer: ID3D12Resource,
    width: usize,
    height: usize,
    pitch: usize,
    bpp: usize,
}

fn bytes_per_pixel(f: i32) -> Option<usize> {
    match f {
        1..=2 => Some(16),
        9..=11 => Some(8),
        23..=29 | 87 | 90 | 91 => Some(4),
        _ => None,
    }
}

pub(crate) fn record(list: &HostList, title: This, id: u64, post: bool, extent: [u32; 2]) {
    if try_record(list, title, id, post, extent).is_none() {
        tracing::warn!(id, post, "neon2: skipped unavailable readback");
    }
}

fn try_record(list: &HostList, title: This, id: u64, post: bool, extent: [u32; 2]) -> Option<()> {
    let copy = crate::resource::host_copy(title)?;
    let tex = &copy.texture;
    let host = crate::host::host()?;
    let layout = list.layout_of_now(&copy, 0)?;
    // SAFETY: the Arc holds this texture through command recording.
    let desc = unsafe { tex.GetDesc() };
    let [w, h] = extent;
    let fmt = desc.Format.0;
    tracing::info!(id, post, layout, fmt, w, h, "neon2: capture resource");
    if desc.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D
        || desc.SampleDesc.Count != 1
        || w == 0
        || h == 0
        || desc.Width > 4096
        || desc.Height > 4096
        || desc.Width < u64::from(w)
        || desc.Height < h
        || layout == barriers::LAYOUT_UNDEFINED
    {
        return None;
    }
    let bpp = bytes_per_pixel(fmt)?;
    let stage = if post { "post" } else { "pre" };
    let path = directory()?.join(format!("{id}-{stage}-{w}x{h}-fmt{fmt}.bin"));
    let [there, back] = barriers::around(tex, [0; 6], layout, barriers::ACCESS_COPY_SOURCE);
    barriers::record_textures(&list.raw(), &[there]);
    let read = crate::capture::read_back_screenshot(&host.device, &list.raw(), tex);
    barriers::record_textures(&list.raw(), &[back]);
    let (buffer, fp) = read?;
    list.hold(Box::new(copy));
    list.defer_neon(Frame {
        path,
        buffer,
        width: w as usize,
        height: h as usize,
        pitch: fp.Footprint.RowPitch as usize,
        bpp,
    });
    Some(())
}

// Only the completed submission path passes frames here. A reset without
// submission just drops the pending buffers, without mapping them.
pub(crate) fn landed(frames: Vec<Frame>) {
    if frames.is_empty() {
        return;
    }
    if let Err(e) = std::thread::Builder::new()
        .name("neon-readback".into())
        .spawn(move || {
            for f in frames {
                match f.save() {
                    Ok(()) => tracing::info!(path=?f.path,"neon2: saved"),
                    Err(e) => tracing::warn!(?e,path=?f.path,"neon2: save failed"),
                }
            }
        })
    {
        tracing::warn!(?e, "neon2: no writer");
    }
}

impl Frame {
    fn save(&self) -> std::io::Result<()> {
        use std::io::{Error, Write};
        let row = self.width * self.bpp;
        let end = (self.height - 1) * self.pitch + row;
        // SAFETY: buffer is owned by this worker after GPU completion.
        if row > self.pitch || end as u64 > unsafe { self.buffer.GetDesc() }.Width {
            return Err(Error::other("invalid span"));
        }
        let mut bytes = Vec::with_capacity(row * self.height);
        let mut data = std::ptr::null_mut();
        // SAFETY: the range is checked against the allocation. Copy only the active texels.
        unsafe {
            self.buffer
                .Map(
                    0,
                    Some(&D3D12_RANGE { Begin: 0, End: end }),
                    Some(&mut data),
                )
                .map_err(|_| Error::other("map"))?;
            if !data.is_null() {
                for y in 0..self.height {
                    bytes.extend_from_slice(std::slice::from_raw_parts(
                        data.cast::<u8>().add(y * self.pitch),
                        row,
                    ));
                }
            }
            self.buffer
                .Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }));
        }
        if bytes.is_empty() {
            return Err(Error::other("empty mapping"));
        }
        std::fs::File::create_new(&self.path)?.write_all(&bytes)
    }
}

#[test]
fn validates_render_and_output_extents() {
    let sizes = [[1120, 624], [1120, 624], [1120, 624], [1920, 1080]];
    assert!(dimensions_ok(sizes, [1120, 624], [1920, 1080], false));
    assert!(!dimensions_ok(sizes, [1120, 624], [1920, 1080], true));
    assert!(!dimensions_ok(sizes, [1120, 625], [1920, 1080], false));
    assert!(!dimensions_ok(sizes, [0, 624], [1920, 1080], false));
    assert_eq!(bytes_per_pixel(10), Some(8));
    assert_eq!(bytes_per_pixel(26), Some(4));
}

// Only enabled during the interval between two SR evaluations. Each token is
// owned by the recording thread and contains only references held by the list.
use crate::resource::HostTexture;
use std::sync::{
    Arc, Mutex,
    atomic::Ordering::{Acquire, Release},
};
pub(crate) const GI: &str = "34fb51b8a0312e82";
pub(crate) fn options() -> [bool; 6] {
    static FLAGS: OnceLock<[bool; 6]> = OnceLock::new();
    *FLAGS.get_or_init(|| {
        [
            "WRITERS", "STAGES", "BOUNDARY", "REFLECT", "ORIGINAL", "FIRST",
        ]
        .map(|s| std::env::var(format!("LARP_NEON_{s}")).as_deref() == Ok("1"))
    })
}

static ACTIVE: AtomicU64 = AtomicU64::new(0);
static MARKER: AtomicU64 = AtomicU64::new(0);
static PENDING: AtomicU64 = AtomicU64::new(0);
static COUNT: AtomicU64 = AtomicU64::new(0);
static SCENE: AtomicU64 = AtomicU64::new(0);
static TRACE: Mutex<Option<Budget>> = Mutex::new(None);
struct Budget {
    id: u64,
    seq: u32,
    scene: u8,
    other: u8,
    special: u8,
    seen: std::collections::HashSet<(usize, u64)>,
}

#[inline(always)]
pub(crate) fn active() -> bool {
    ACTIVE.load(Relaxed) != 0
}

fn start_monitor() {
    static START: std::sync::Once = std::sync::Once::new();
    START.call_once(|| {
        let [writers, stages, boundary, reflect, original, first] = options();
        tracing::info!(
            writers,
            stages,
            boundary,
            reflect,
            original,
            first,
            "neon3: switches"
        );
        let Some(dir) = directory() else { return };
        let path = dir.join("marker.txt");
        if std::thread::Builder::new()
            .name("neon-marker".into())
            .spawn(move || {
                let mut last = 0;
                while COUNT.load(Relaxed) < 4 {
                    std::thread::sleep(std::time::Duration::from_millis(200));
                    if let Ok(meta) = path.metadata()
                        && meta.len() > last
                    {
                        last = meta.len();
                        MARKER.store(1, Release);
                    }
                }
            })
            .is_err()
        {
            tracing::warn!("neon3: automatic captures only");
        }
    });
}

fn window(
    id: u64,
    resources: [This; 4],
    render: [u32; 2],
    upscale: [u32; 2],
    full_mv: bool,
) -> bool {
    let [writers, stages, boundary, reflect, _, first] = options();
    if !neon()[9] && !writers && !stages && !boundary && !reflect && !first {
        return false;
    }
    start_monitor();
    let pending = PENDING.swap(0, Acquire);
    if pending != 0 {
        ACTIVE.store(0, Release);
        let scene =
            crate::resource::host_copy_made(resources[0]).map_or(0, |c| Arc::as_ptr(&c) as usize);
        tracing::info!(id, pending, scene, "neon3: SR input");
        if pending != id {
            return false;
        }
        return true;
    }
    if COUNT.load(Relaxed) >= 4 || directory().is_none() {
        return false;
    }
    let marker = MARKER.swap(0, Acquire) != 0;
    if !marker && id != 849 {
        return false;
    }
    COUNT.fetch_add(1, Relaxed);
    let next = id + 1;
    if let Some(c) = crate::resource::host_copy_made(resources[0]) {
        SCENE.store(Arc::as_ptr(&c) as u64, Relaxed);
    }
    tracing::info!(next, marker, ?render, ?upscale, full_mv, "neon3: armed");
    PENDING.store(next, Release);
    if writers || stages || reflect || first {
        *TRACE.lock().unwrap_or_else(|p| p.into_inner()) = Some(Budget {
            id: next,
            seq: 0,
            scene: 0,
            other: 0,
            special: 0,
            seen: Default::default(),
        });
        ACTIVE.store(next, Release);
    }
    false
}

fn key(c: &Arc<HostTexture>) -> usize {
    Arc::as_ptr(c) as usize
}

pub(crate) fn guides(list: &HostList, id: u64, depth: This, vectors: This) {
    let flags = options();
    if flags[2]
        && let Some(c) = crate::resource::host_copy_made(depth)
    {
        snapshot(list, &c, id, "depth", 0);
        if c.shape() == [1, 1, 2] {
            snapshot(list, &c, id, "stencil", 1);
        }
    }
    if flags[3]
        && let Some(c) = crate::resource::host_copy_made(vectors)
    {
        snapshot(list, &c, id, "vectors", 0);
    }
}

fn snapshot(list: &HostList, c: &Arc<HostTexture>, id: u64, label: &str, sub: u32) {
    let Some(dir) = directory() else { return };
    let Some(host) = crate::host::host() else {
        return;
    };
    let Some(layout) = list.layout_of_now(c, sub) else {
        return;
    };
    let tex = &c.texture;
    // SAFETY: live resource held by the Arc.
    let d = unsafe { tex.GetDesc() };
    if d.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D
        || d.SampleDesc.Count != 1
        || d.Width > 1920
        || d.Height > 1080
        || d.MipLevels != 1
        || d.DepthOrArraySize != 1
        || layout == barriers::LAYOUT_UNDEFINED
    {
        return;
    }
    let fmt = d.Format.0;
    let bpp = match fmt {
        19..=22 if sub == 1 => 1,
        19..=22 | 33..=43 => 4,
        53..=59 => 2,
        60..=65 => 1,
        _ => match bytes_per_pixel(fmt) {
            Some(n) => n,
            _ => return,
        },
    };
    let [there, back] = barriers::around(
        tex,
        [sub, 0, 0, 0, 0, 0],
        layout,
        barriers::ACCESS_COPY_SOURCE,
    );
    barriers::record_textures(&list.raw(), &[there]);
    let read = crate::capture::read_back_of(&host.device, &list.raw(), tex, sub);
    barriers::record_textures(&list.raw(), &[back]);
    if let Some((buffer, fp)) = read {
        let pitch = fp.Footprint.RowPitch as usize;
        let width = d.Width as usize;
        let height = d.Height as usize;
        let path = dir.join(format!("{id}-{label}-{width}x{height}-fmt{fmt}.bin"));
        list.hold(Box::new(c.clone()));
        list.defer_neon(Frame {
            path,
            buffer,
            width,
            height,
            pitch,
            bpp,
        });
    }
}

pub(crate) struct Probe {
    id: u64,
    seq: u32,
    targets: Vec<(Arc<HostTexture>, String)>,
}
impl Probe {
    pub(crate) fn finish(self, list: &HostList) {
        for (c, label) in self.targets {
            snapshot(
                list,
                &c,
                self.id,
                &format!("{}-{}-after", self.seq, label),
                0,
            );
        }
    }
}

fn scene_fmt(w: u64, h: u32, fmt: i32) -> bool {
    matches!((w, h), (1120, 624) | (560, 312)) && matches!(fmt, 9 | 10 | 26)
}
pub(crate) fn probe(
    list: &HostList,
    hash: &str,
    writes: Vec<usize>,
    reads: Vec<usize>,
    screen: bool,
) -> Option<Probe> {
    let id = ACTIVE.load(Acquire);
    if id == 0 {
        return None;
    }
    let flags = options();
    let mut targets = Vec::new();
    let mut outputs = Vec::new();
    let mut samples = Vec::new();
    let h = u64::from_str_radix(hash, 16).ok()?;
    let mut lock = TRACE.lock().unwrap_or_else(|p| p.into_inner());
    let b = lock.as_mut()?;
    if b.id != id || b.seq >= 16384 {
        return None;
    }
    b.seq += 1;
    let seq = b.seq;
    for r in writes.into_iter().filter(|r| *r != 0) {
        let Some(c) = crate::resource::host_copy_made(r as This) else {
            continue;
        };
        // SAFETY: the output belongs to this bound draw or dispatch.
        let d = unsafe { c.texture.GetDesc() };
        if d.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D || d.Width < 256 || d.Height < 128 {
            continue;
        }
        let addr = key(&c);
        let direct = addr as u64 == SCENE.load(Relaxed);
        let wet = matches!(
            hash,
            "6871d6e4b3ac9a10" | "34fb51b8a0312e82" | "41d9434155880e8a" | "d3c330847c597f3c"
        );
        let fmt = d.Format.0;
        let unique = b.seen.insert((addr, h));
        if flags[0] && (unique || direct && screen) {
            outputs.push(format!("{addr}:{}x{}:{fmt}", d.Width, d.Height));
        }
        if !(flags[1] || flags[5]) || !unique || !scene_fmt(d.Width, d.Height, fmt) {
            continue;
        }
        // Prefer the previous SR input and known lighting passes. Cap memory
        // independently so earlier generic targets cannot exhaust those slots.
        let quota = if direct {
            &mut b.scene
        } else if wet {
            &mut b.special
        } else if screen {
            &mut b.other
        } else {
            continue;
        };
        let limit = if direct {
            4
        } else if wet {
            2
        } else {
            3
        };
        if *quota >= limit {
            continue;
        }
        *quota += 1;
        let label = format!("{hash}-{addr}");
        samples.push((c, label));
    }
    drop(lock);
    if !outputs.is_empty() {
        let inputs: Vec<_> = reads
            .into_iter()
            .filter_map(|r| crate::resource::host_copy_made(r as This).map(|c| key(&c)))
            .collect();
        tracing::info!(
            id,
            seq,
            hash,
            ?outputs,
            ?inputs,
            list = list.id(),
            "neon3: bindings"
        );
    }
    for (c, label) in samples {
        if flags[1] {
            snapshot(list, &c, id, &format!("{seq}-{label}-before"), 0);
        }
        targets.push((c, label));
    }
    if targets.is_empty() {
        return None;
    }
    Some(Probe { id, seq, targets })
}

pub(crate) fn gi_guides(
    list: &HostList,
    scale: &[u32],
    slots: [Option<usize>; 4],
) -> Option<Probe> {
    let id = ACTIVE.load(Acquire);
    if id == 0 || !options()[3] {
        return None;
    }
    static LAST: AtomicU64 = AtomicU64::new(0);
    if LAST.swap(id, Relaxed) == id {
        return None;
    }
    let mut targets = Vec::new();
    tracing::info!(id, ?scale, "neon3: GI scale bits");
    for (i, r) in slots.into_iter().enumerate() {
        let Some(c) = r.and_then(|r| crate::resource::host_copy_made(r as This)) else {
            continue;
        };
        match i {
            0 => snapshot(list, &c, id, "prevz", 0),
            1 => snapshot(list, &c, id, "gimotion", 0),
            2 => targets.push((c, String::from("currentz"))),
            _ => snapshot(list, &c, id, "prevspec", 0),
        }
    }
    Some(Probe {
        id,
        seq: 0,
        targets,
    })
}

#[test]
fn candidate_formats_are_bounded() {
    assert!(scene_fmt(1120, 624, 10));
    assert!(scene_fmt(560, 312, 26));
    assert!(!scene_fmt(1120, 624, 19));
    assert!(!scene_fmt(3840, 2160, 10));
}
pub(crate) fn pool_flags() -> [bool; 2] {
    static ENABLED: OnceLock<[bool; 2]> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        let [zero, fast] = ["ZERO", "FAST"].map(|s| std::env::var(format!("LARP_NEON_{s}")).as_deref() == Ok("1"));
        tracing::info!(zero, fast, "neon3: pool switches");
        [zero, zero && fast]
    })
}
