//! Diagnostics: what the title passes when it makes views of placed memory,
//! written out whole for looking at it byte by byte outside the run
//! (`mi-pc/formas.py`). `VICTORY_SHAPE_LOG=<folder>` turns it on.
//!
//! The table of shapes ([`super::Views`]) grew by 2,100 to 3,600 shapes a
//! second in the world (run 84), where it was thought to hold as many as the
//! title has kinds of textures and buffers. To say which words of a shape
//! differ, who in the title makes them and what it leaves in them, the folder
//! gets:
//!
//! - `shapes.bin`: a record for every placed view whose description was not
//!   seen before, in the order they came (with the table as it was: one for
//!   every shape, in the order of their numbers).
//! - `calls.bin`: a record for every placed view made in the windows asked
//!   for with `VICTORY_SHAPE_LOG_CALLS=<every>,<for>` (seconds; 60 and 1 if
//!   not given, `0` for none), whatever its shape.
//! - `sites.txt`: for every place in the title a record names as its caller,
//!   the image it lies in and the function around it (from the function
//!   table the title's image is registered with), and `code-<address>.bin`:
//!   that function's bytes, or the 4 KiB before the address and 512 bytes
//!   after it where no function is known.
//!
//! Both record files begin with a header of 64 bytes ([`HEADER`]), then
//! records of [`RECORD`] bytes, little-endian:
//!
//! | at | what |
//! |---|---|
//! | 0 | flags: bit 0 unordered access, bit 1 the description was new, bit 2 it got a shape number |
//! | 4 | the shape number (`u32::MAX`: none) |
//! | 8 | the resource description, 14 words |
//! | 64 | the view's description, 16 words (10 and 11 are the address) |
//! | 128 | the descriptor's handle |
//! | 136 | three callers: the title's return address, and the two frames above it |
//! | 160 | the thread |
//! | 164 | the frame |
//! | 168 | microseconds since the log began |

use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

/// Bytes of a file's header: `VSHAPES1`, the record's size, the header's
/// size, when the log began (microseconds of the Unix epoch), and zeros.
const HEADER: usize = 64;
/// Bytes of a record.
const RECORD: usize = 176;

struct Log {
    folder: std::path::PathBuf,
    began: std::time::Instant,
    /// Seconds between the windows of `calls.bin` and of each (0: none).
    windows: (f64, f64),
    shapes: Mutex<std::io::BufWriter<std::fs::File>>,
    calls: Mutex<std::io::BufWriter<std::fs::File>>,
    /// Callers whose code was written out already, and `sites.txt`.
    sites: Mutex<(std::collections::BTreeSet<u64>, std::fs::File)>,
    /// Our own image: frames inside it are not the title's.
    image: (u64, u64),
}

/// Records written to each file so far.
static WRITTEN: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
/// Whether a window of `calls.bin` is open (looked at by every call).
static WINDOW: AtomicBool = AtomicBool::new(false);

fn log() -> Option<&'static Log> {
    static LOG: OnceLock<Option<Log>> = OnceLock::new();
    LOG.get_or_init(|| {
        let folder = std::path::PathBuf::from(std::env::var_os("VICTORY_SHAPE_LOG").filter(|v| !v.is_empty())?);
        match open(&folder) {
            Ok(log) => {
                tracing::info!(folder = %folder.display(), "shape log: on");
                // The files are flushed, and the windows opened and closed,
                // beside the threads that make the views.
                let _ = std::thread::Builder::new().name("victory-shape-log".into()).spawn(keep);
                Some(log)
            }
            Err(error) => {
                tracing::warn!(folder = %folder.display(), %error, "shape log: could not be opened");
                None
            }
        }
    })
    .as_ref()
}

fn open(folder: &std::path::Path) -> std::io::Result<Log> {
    std::fs::create_dir_all(folder)?;
    let epoch = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_micros() as u64);
    let file = |name: &str| -> std::io::Result<_> {
        let mut file = std::io::BufWriter::with_capacity(1 << 20, std::fs::File::create(folder.join(name))?);
        let mut header = [0u8; HEADER];
        header[..8].copy_from_slice(b"VSHAPES1");
        header[8..12].copy_from_slice(&(RECORD as u32).to_le_bytes());
        header[12..16].copy_from_slice(&(HEADER as u32).to_le_bytes());
        header[16..24].copy_from_slice(&epoch.to_le_bytes());
        file.write_all(&header)?;
        Ok(Mutex::new(file))
    };
    let windows = match std::env::var("VICTORY_SHAPE_LOG_CALLS") {
        Ok(text) => {
            let mut parts = text.split(',').map(|p| p.trim().parse::<f64>().unwrap_or(0.0));
            let every = parts.next().unwrap_or(0.0);
            (every, parts.next().unwrap_or(1.0))
        }
        Err(_) => (60.0, 1.0),
    };
    Ok(Log {
        folder: folder.to_path_buf(),
        began: std::time::Instant::now(),
        windows,
        shapes: file("shapes.bin")?,
        calls: file("calls.bin")?,
        sites: Mutex::new((Default::default(), std::fs::File::create(folder.join("sites.txt"))?)),
        image: own_image(),
    })
}

/// The thread of the log: opens and closes the windows, and writes out what
/// the files hold every second, so that a run that ends without warning
/// leaves them whole but for its last second.
fn keep() {
    // (The log is being made by the thread that started this one.)
    let log = loop {
        match log() {
            Some(log) => break log,
            None => std::thread::sleep(std::time::Duration::from_millis(5)),
        }
    };
    let mut ticks = 0u64;
    loop {
        std::thread::sleep(std::time::Duration::from_millis(20));
        let now = log.began.elapsed().as_secs_f64();
        let (every, long) = log.windows;
        let open = every > 0.0 && long > 0.0 && now >= every && now % every < long;
        let was = WINDOW.swap(open, Relaxed);
        if was && !open {
            tracing::info!(
                seconds = format_args!("{now:.1}"),
                calls = WRITTEN[1].load(Relaxed),
                shapes = WRITTEN[0].load(Relaxed),
                "shape log: a window of calls closed"
            );
        }
        ticks += 1;
        if ticks.is_multiple_of(50) || (was && !open) {
            for file in [&log.shapes, &log.calls] {
                let _ = file.lock().unwrap_or_else(|e| e.into_inner()).flush();
            }
        }
    }
}

/// Where our own image lies (start, end): the frames of a stack that are in
/// it are ours, the first one outside is the title's.
fn own_image() -> (u64, u64) {
    use windows_sys::Win32::System::Memory::{MEMORY_BASIC_INFORMATION, VirtualQuery};
    let here = own_image as *const () as usize;
    let mut info = MEMORY_BASIC_INFORMATION::default();
    let size = size_of::<MEMORY_BASIC_INFORMATION>();
    // SAFETY: plain queries of this process's address space.
    unsafe {
        if VirtualQuery(here as *const _, &mut info, size) == 0 {
            return (0, 0);
        }
        let base = info.AllocationBase as usize;
        // Every region of the image has the image's start as its
        // allocation base.
        let mut end = base;
        while VirtualQuery(end as *const _, &mut info, size) != 0
            && info.AllocationBase as usize == base
            && info.RegionSize != 0
        {
            end = info.BaseAddress as usize + info.RegionSize;
        }
        (base as u64, end as u64)
    }
}

/// The first three frames of this thread's stack that are not ours: who in
/// the title called the device method, and the two frames above (0 where
/// the stack cannot be walked further: a title frame is walked by the
/// function table its image is registered with).
fn callers(log: &Log) -> [u64; 3] {
    use windows_sys::Win32::System::Diagnostics::Debug::RtlCaptureStackBackTrace;
    let mut frames = [std::ptr::null_mut::<core::ffi::c_void>(); 24];
    // SAFETY: room for 24 frames.
    let n = unsafe { RtlCaptureStackBackTrace(0, frames.len() as u32, frames.as_mut_ptr(), std::ptr::null_mut()) };
    let mut out = [0u64; 3];
    let ours = |at: u64| (log.image.0..log.image.1).contains(&at);
    let title = frames[..n as usize].iter().map(|&f| f as u64).skip_while(|&at| ours(at));
    for (to, from) in out.iter_mut().zip(title) {
        *to = from;
    }
    out
}

/// Whether the log is on.
pub(super) fn on() -> bool {
    log().is_some()
}

thread_local! {
    /// Whether this thread added a shape to the table since it last asked.
    static NEW: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// This thread added a shape to the table.
pub(super) fn new_shape() {
    NEW.set(true);
}

/// Whether this thread added a shape since the last call.
pub(super) fn take_new() -> bool {
    NEW.replace(false)
}

/// A view of placed memory was made at `handle`: `shape` is its shape's
/// number if it got one, `new` whether its description was not there before.
pub(super) fn made(unordered: bool, resource: &[u32; 14], desc: &[u32; 16], handle: u64, shape: Option<u32>, new: bool) {
    let Some(log) = log() else { return };
    let window = WINDOW.load(Relaxed);
    if !new && !window {
        return;
    }
    let callers = callers(log);
    let mut record = [0u8; RECORD];
    let flags = u32::from(unordered) | u32::from(new) << 1 | u32::from(shape.is_some()) << 2;
    record[..4].copy_from_slice(&flags.to_le_bytes());
    record[4..8].copy_from_slice(&shape.unwrap_or(u32::MAX).to_le_bytes());
    for (k, word) in resource.iter().chain(desc).enumerate() {
        record[8 + 4 * k..12 + 4 * k].copy_from_slice(&word.to_le_bytes());
    }
    record[128..136].copy_from_slice(&handle.to_le_bytes());
    for (k, caller) in callers.iter().enumerate() {
        record[136 + 8 * k..144 + 8 * k].copy_from_slice(&caller.to_le_bytes());
    }
    // SAFETY: a plain query.
    let thread = unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() };
    record[160..164].copy_from_slice(&thread.to_le_bytes());
    record[164..168].copy_from_slice(&(crate::frame::current() as u32).to_le_bytes());
    record[168..176].copy_from_slice(&(log.began.elapsed().as_micros() as u64).to_le_bytes());
    if new {
        let _ = log.shapes.lock().unwrap_or_else(|e| e.into_inner()).write_all(&record);
        WRITTEN[0].fetch_add(1, Relaxed);
    }
    if window {
        let _ = log.calls.lock().unwrap_or_else(|e| e.into_inner()).write_all(&record);
        WRITTEN[1].fetch_add(1, Relaxed);
    }
    for caller in callers {
        site(log, caller);
    }
}

/// Writes out the title's code around `caller`, once for each.
fn site(log: &Log, caller: u64) {
    /// Callers written out at most: each is a file.
    const MOST: usize = 2048;
    if caller == 0 {
        return;
    }
    let mut sites = log.sites.lock().unwrap_or_else(|e| e.into_inner());
    if sites.0.contains(&caller) || sites.0.len() >= MOST {
        return;
    }
    sites.0.insert(caller);
    // The function the address lies in, if its image has a function table
    // the system knows of: its bytes whole. Else what lies around it.
    let (image, function) = function_at(caller);
    let (from, to) = function.unwrap_or((caller.saturating_sub(0x1000), caller + 0x200));
    let (base, region) = region_of(caller);
    let mut bytes = vec![0u8; (to - from).min(1 << 20) as usize];
    let read = read_pages(from, &mut bytes);
    let name = format!("code-{caller:x}.bin");
    let wrote = std::fs::write(log.folder.join(&name), &bytes).is_ok();
    let _ = writeln!(
        sites.1,
        "caller {caller:#x} image {image:#x} allocation {base:#x} region {:#x}..{:#x} function {} code {:#x}..{:#x} read {read} file {}",
        region.0,
        region.1,
        function.map_or("unknown".to_owned(), |(a, b)| format!("{a:#x}..{b:#x}")),
        from,
        from + bytes.len() as u64,
        if wrote { &name } else { "none" },
    );
    let _ = sites.1.flush();
}

/// The allocation `at` lies in, and its region (start, end).
fn region_of(at: u64) -> (u64, (u64, u64)) {
    use windows_sys::Win32::System::Memory::{MEMORY_BASIC_INFORMATION, VirtualQuery};
    let mut info = MEMORY_BASIC_INFORMATION::default();
    // SAFETY: a plain query of this process's address space.
    if unsafe { VirtualQuery(at as *const _, &mut info, size_of::<MEMORY_BASIC_INFORMATION>()) } == 0 {
        return (0, (0, 0));
    }
    let start = info.BaseAddress as u64;
    (info.AllocationBase as u64, (start, start + info.RegionSize as u64))
}

/// The image `at` lies in and the function around it (start, end), by the
/// function tables the system knows of (0 and `None`: none).
fn function_at(at: u64) -> (u64, Option<(u64, u64)>) {
    use windows_sys::Win32::System::Diagnostics::Debug::RtlLookupFunctionEntry;
    let mut image = 0u64;
    // SAFETY: a lookup in the function tables; `image` is written.
    let entry = unsafe { RtlLookupFunctionEntry(at, &mut image, std::ptr::null_mut()) };
    if entry.is_null() {
        return (image, None);
    }
    // SAFETY: an entry of a registered function table: the function's
    // first and last address from the image's start, as two dwords.
    let [begin, end] = unsafe { entry.cast::<[u32; 2]>().read_unaligned() };
    let (from, to) = (image + u64::from(begin), image + u64::from(end));
    (image, (from <= at && at <= to && to - from <= 1 << 20).then_some((from, to)))
}

/// Reads title memory from `from` on, page by page (a page that cannot be
/// read stays zeros); the bytes read.
fn read_pages(from: u64, bytes: &mut [u8]) -> usize {
    let mut read = 0;
    let mut at = 0usize;
    while at < bytes.len() {
        let address = from as usize + at;
        let n = (0x1000 - (address & 0xfff)).min(bytes.len() - at);
        if crate::host::read_into(address as *const u8, &mut bytes[at..at + n]) {
            read += n;
        }
        at += n;
    }
    read
}
