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
    order: u64,
    queue: usize,
    fmt: i32,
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
        order: 0, queue: 0, fmt, path,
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
        std::fs::File::create_new(&self.path)?.write_all(&bytes)?;
        if signs() && self.order != 0 {
            self.measure(&bytes)?;
        }
        Ok(())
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
    render: [u32; 2],
    bands: [u64; 4],
    bytes: u64,
    world: u8,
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
    if !signs() && !neon()[9] && !writers && !stages && !boundary && !reflect && !first {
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
    if !marker && (signs() || id != 849) {
        return false;
    }
    COUNT.fetch_add(1, Relaxed);
    let next = id + 1;
    if let Some(c) = crate::resource::host_copy_made(resources[0]) {
        SCENE.store(Arc::as_ptr(&c) as u64, Relaxed);
    }
    tracing::info!(next, marker, ?render, ?upscale, full_mv, "neon3: armed");
    PENDING.store(next, Release);
    if signs() || writers || stages || reflect || first {
        *TRACE.lock().unwrap_or_else(|p| p.into_inner()) = Some(Budget {
            id: next, render, bands: crate::cardmem::band_counts(), bytes: 0, world: 0,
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
        || d.Width > 4096
        || d.Height > 4096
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
            order: 0, queue: 0, fmt, path,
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

fn scene_fmt(w: u64, h: u32, fmt: i32, [rw, rh]: [u32; 2]) -> bool {
    let dims = (w, h);
    (dims == (u64::from(rw), rh) || dims == (u64::from(rw.div_ceil(2)), rh.div_ceil(2)))
        && w <= 4096 && h <= 4096 && matches!(fmt, 2 | 9 | 10 | 26 | 28 | 87)
}
pub(crate) fn probe(
    list: &HostList,
    hash: &str,
    writes: Vec<usize>,
    reads: Vec<(usize, Option<[u32; 2]>)>,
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
    let counts = crate::cardmem::band_counts();
    let bands: [u64; 4] = std::array::from_fn(|i| counts[i].saturating_sub(b.bands[i]));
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
        // A matched replay can focus the material quota on one shader.
        // Other world draws remain in the bindings log for discovery.
        static MATERIAL: OnceLock<Option<u64>> = OnceLock::new();
        let material = MATERIAL.get_or_init(|| std::env::var("LARP_NEON_MATERIAL").ok()
            .and_then(|v| u64::from_str_radix(v.trim().trim_start_matches("0x"), 16).ok()));
        let focus = signs() && !screen && !wet && *material == Some(h);
        let unique = b.seen.insert((addr, h));
        if (flags[0] || signs()) && (unique || focus || direct && screen) {
            outputs.push(format!("{addr}:{}x{}:{fmt}", d.Width, d.Height));
        }
        if !(signs() || flags[1] || flags[5]) || !(unique || focus)
            || !scene_fmt(d.Width, d.Height, fmt, b.render)
            || (signs() && !screen && !wet && material.is_some() && !focus)
        {
            continue;
        }
        let bytes = d.Width * u64::from(d.Height) * bytes_per_pixel(fmt)? as u64 * 2;
        if b.bytes + bytes > 192 << 20 {
            continue;
        }
        // Prefer the previous SR input and known lighting passes. Cap memory
        // independently so earlier generic targets cannot exhaust those slots.
        let world = !screen && !wet;
        let quota = if signs() && world {
            &mut b.world
        } else if direct {
            &mut b.scene
        } else if wet {
            &mut b.special
        } else if screen {
            &mut b.other
        } else {
            continue;
        };
        let limit = if signs() && world {
            3
        } else if direct {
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
        b.bytes += bytes;
        let stage = if wet { "reflection" } else if world { "material" } else { "screen" };
        let label = format!("{stage}-{hash}-{addr}");
        samples.push((c, label));
    }
    drop(lock);
    if !outputs.is_empty() {
        let inputs: Vec<_> = reads
            .into_iter()
            .filter_map(|(r, mips)| {
                let c = crate::resource::host_copy_made(r as This)?;
                // SAFETY: the bound resource is retained while inspecting its description.
                let d = unsafe { c.texture.GetDesc() };
                Some((key(&c), d.Width, d.Height, d.Format.0, d.MipLevels, mips))
            })
            .collect();
        tracing::info!(
            id,
            seq,
            hash,
            ?outputs, ?inputs, ?bands, lod = crate::cardmem::world_lod(), drop = crate::cardmem::texture_drop(),
            list = list.id(),
            "neon3: bindings"
        );
    }
    for (c, label) in samples {
        if flags[1] || signs() {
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
    assert!(scene_fmt(1280, 720, 10, [2560, 1440]));
    assert!(scene_fmt(1120, 624, 10, [1120, 624]));
    assert!(scene_fmt(560, 312, 26, [1120, 624]));
    assert!(!scene_fmt(1120, 624, 19, [1120, 624]));
    assert!(!scene_fmt(3840, 2160, 10, [1120, 624]));
}
pub(crate) fn pool_flags() -> [bool; 2] {
    static ENABLED: OnceLock<[bool; 2]> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        let [zero, fast] = ["ZERO", "FAST"].map(|s| std::env::var(format!("LARP_NEON_{s}")).as_deref() == Ok("1"));
        tracing::info!(zero, fast, "neon3: pool switches");
        [zero, zero && fast]
    })
}


/// Independent of shader replacement flags and therefore of the cache key.
pub(crate) fn signs() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var("LARP_NEON_SIGNS").as_deref() == Ok("1") && directory().is_some())
}

fn region() -> [f32; 4] {
    static ROI: OnceLock<[f32; 4]> = OnceLock::new();
    *ROI.get_or_init(|| {
        let raw = std::env::var("LARP_NEON_ROI").unwrap_or_default();
        let values: Result<Vec<f32>, _> = raw.split(',').map(|v| v.trim().parse()).collect();
        if let Ok(v) = values
            && let [x, y, right, bottom] = v[..]
            && x >= 0.0 && x < right && right <= 1.0 && y >= 0.0 && y < bottom && bottom <= 1.0
        {
            return [x, y, right, bottom];
        }
        [0., 0., 1., 1.]
    })
}

// Linear Rec.709 luminance in the source texture's units. Typeless RGBA16
// scene targets use the float view. Skip unrelated guide formats.
fn luminance(fmt: i32, p: &[u8]) -> Option<f32> {
    use crate::primitive::half_to_f32;
    let [r, g, b] = match fmt {
        2 => [0, 4, 8].map(|i| f32::from_le_bytes([p[i], p[i+1], p[i+2], p[i+3]])),
        9 | 10 => [0, 2, 4].map(|i| half_to_f32(u16::from_le_bytes([p[i], p[i+1]]))),
        26 => {
            let bits = u32::from_le_bytes(p.try_into().ok()?);
            // R11G11B10_FLOAT shares the half exponent and omits the sign.
            [((bits & 2047) << 4), (((bits >> 11) & 2047) << 4), ((bits >> 22) << 5)]
                .map(|v| half_to_f32(v as u16))
        }
        28 => [0, 1, 2].map(|i| f32::from(p[i]) / 255.0),
        87 => [2, 1, 0].map(|i| f32::from(p[i]) / 255.0),
        _ => return None,
    };
    let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    y.is_finite().then_some(y)
}

impl Frame {
    pub(crate) fn submitted(&mut self, queue: usize) {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        self.queue = queue;
        self.order = NEXT.fetch_add(1, Relaxed);
    }

    fn measure(&self, bytes: &[u8]) -> std::io::Result<()> {
        let [x, y, right, bottom] = region();
        let threshold = std::env::var("LARP_NEON_THRESHOLD").ok()
            .and_then(|v| v.parse::<f32>().ok()).filter(|v| v.is_finite() && *v > 0.).unwrap_or(4.);
        let mut peak = f32::NEG_INFINITY;
        let mut pixel = [0, 0];
        let mut bright = 0u64;
        for row in (y * self.height as f32) as usize..(bottom * self.height as f32).ceil() as usize {
            for col in (x * self.width as f32) as usize..(right * self.width as f32).ceil() as usize {
                let i = (row * self.width + col) * self.bpp;
                if let Some(luma) = luminance(self.fmt, &bytes[i..i+self.bpp]) {
                    bright += u64::from(luma >= threshold);
                    if luma > peak {
                        peak = luma;
                        pixel = [col, row];
                    }
                }
            }
        }
        if !peak.is_finite() { return Ok(()); }
        let name = self.path.file_stem().unwrap_or_default().to_string_lossy();
        let Some((id, stage)) = name.split_once('-') else { return Ok(()) };
        let Some(dir) = self.path.parent() else { return Ok(()) };
        // Rewrite the small, bounded index in submission order, not readback
        // completion order. A before/after pair distinguishes a new crossing
        // from light already present at the beginning of the pass.
        static RESULTS: Mutex<Vec<SignSample>> = Mutex::new(Vec::new());
        let mut rows = RESULTS.lock().unwrap_or_else(|e| e.into_inner());
        let line = format!("{},{},{stage},{peak},{},{},{bright},{threshold}", self.order, self.queue, pixel[0], pixel[1]);
        rows.push(SignSample { id: id.to_owned(), order: self.order, stage: stage.to_owned(), line, bright });
        rows.sort_by_key(|r| r.order);
        let mut csv = std::fs::File::create(dir.join(format!("{id}-signs.csv")))?;
        write_samples(&mut csv, rows.iter().filter(|r| r.id == id))
    }
}

struct SignSample {
    id: String,
    order: u64,
    stage: String,
    line: String,
    bright: u64,
}

fn write_samples<'a>(out: &mut impl std::io::Write, rows: impl Iterator<Item = &'a SignSample>) -> std::io::Result<()> {
    writeln!(out, "submission,queue,stage,peak,x,y,bright_pixels,threshold,first_bright_sample,first_crossing")?;
    let mut before = std::collections::HashMap::new();
    let (mut seen, mut crossed) = (false, false);
    for row in rows {
        let lit = row.bright > 0;
        let mut rise = false;
        if let Some((key, _)) = row.stage.split_once("-before-") {
            before.insert(key, lit);
        } else if let Some((key, _)) = row.stage.split_once("-after-") {
            rise = lit && before.get(key) == Some(&false);
        } else if row.stage.starts_with("pre-") {
            before.insert("sr", lit);
        } else if row.stage.starts_with("post-") {
            rise = lit && before.get("sr") == Some(&false);
        }
        writeln!(out, "{},{},{}", row.line, !seen && lit, !crossed && rise)?;
        seen |= lit;
        crossed |= rise;
    }
    Ok(())
}

#[test]
fn sign_index_requires_a_matched_dark_input_for_a_crossing() {
    let samples = [("1-after-a", 1), ("2-before-b", 0), ("2-after-b", 1), ("pre-c", 0), ("post-d", 1)]
        .map(|(stage, bright)| SignSample {
            id: "1".into(), order: 0, stage: stage.into(), line: stage.into(), bright,
        });
    let mut csv = Vec::new();
    write_samples(&mut csv, samples.iter()).unwrap();
    let csv = String::from_utf8(csv).unwrap();
    assert!(csv.contains("1-after-a,true,false"));
    assert!(csv.contains("2-after-b,false,true"));
    assert!(csv.contains("post-d,false,false"));
}

#[test]
fn sign_peak_decodes_hdr_and_rejects_nonfinite_values() {
    assert_eq!(luminance(10, &[0, 68, 0, 68, 0, 68, 0, 0]), Some(4.));
    let packed = (15u32 << 6) | (15 << 17) | (15 << 27);
    assert_eq!(luminance(26, &packed.to_le_bytes()), Some(1.));
    assert_eq!(luminance(10, &[0, 124, 0, 0, 0, 0, 0, 0]), None);
    assert_eq!(luminance(19, &[0; 4]), None);
}
