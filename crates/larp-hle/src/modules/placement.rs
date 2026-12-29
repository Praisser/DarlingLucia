//! Which of the host's processors the title runs on.
//!
//! The console is uniform: eight cores of one kind with two hardware
//! threads each, seven of them the title's, which are the fourteen
//! processors its masks count. The title places its threads by those
//! numbers with `SetThreadGroupAffinity`, its only placement call (the five
//! recording threads share 8 to 12). On the console that only keeps groups
//! of threads apart; it says nothing about which of a host's cores are the
//! better ones, and a host has kinds: cores with a larger shared cache, or
//! cores of a faster class.
//!
//! `LARP_CORES` says what is done:
//! - `fast`, the default: the threads that run the title are bound to the
//!   host's better cores ([`better`]), with the layer's threads that do a
//!   frame's work beside them, and the title's masks are not passed on: the
//!   host's scheduler spreads those threads over those cores. Every other
//!   thread runs on all the processors the process was started with, so
//!   that compiles and writes do not take processors from the title's
//!   threads while the others idle: the layer's pipeline workers, its
//!   writers and watchers, the emulated console units (storage, XMA), and
//!   the host libraries' threads (the host D3D12's, the card driver's, the
//!   host's thread pool). The process itself is not bound: a thread's mask
//!   must lie inside its process's. A new thread starts with its process's
//!   mask, not its creator's (on Windows; Wine's server does the same), so
//!   each thread is bound by itself, before it runs anything of its own:
//!   - the title's main thread first thing (`spawn_main`'s start, [`title_thread`]);
//!   - every thread a title image creates: the title's `CreateThread` is
//!     this module's, which creates it suspended and binds it ([`CreateThread`]);
//!   - the layer's threads that run title code (the task queues' workers,
//!     delayed deliveries and completions, input callbacks, suspend
//!     routines) as each starts ([`title_thread`]);
//!   - the layer's frame threads as each starts (`larp_gpu::on_frame_thread`).
//!
//!   A mask a title image gives a thread with `SetThreadAffinityMask` (the
//!   video library's, for its own threads: one console processor) is not
//!   passed on either ([`SetThreadAffinityMask`]): it would take the thread
//!   off those cores, or put it on one processor of them.
//!
//!   A thread the card driver starts from the host's own side under Proton
//!   is not a Windows thread: it takes its creator's mask (Linux), which is
//!   all of the process's processors unless a bound thread created it. A host
//!   whose cores are all alike to the process binds nothing.
//! - `title`: the process is not bound, and a mask of console processors is
//!   translated: each console processor is one host core, taken in the
//!   host's order, and the thread may run on every hardware thread of the
//!   cores its mask names. (The call as it was put the five recording
//!   threads on two cores and a half on Windows, which numbers a core's two
//!   hardware threads next to each other: the other hardware thread of a
//!   recording thread's core busy for 76 to 84% of its running time, kernel
//!   traces.) A host that cannot give each console processor
//!   a core of its own gets no placement.
//! - `free`: nothing is bound and no mask is passed on.
#![allow(non_snake_case)]
// Title code calls this through its import table, passing pointers the real
// API would trust.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::ffi::c_void;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Mutex, OnceLock};

use crate::modules::files::host;
use crate::{HleModule, hle_export};

/// `GROUP_AFFINITY`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct GroupAffinity {
    mask: usize,
    group: u16,
    reserved: [u16; 3],
}

/// Processors the console gives a title, numbered from 0.
const CONSOLE_PROCESSORS: usize = 14;

/// Why the host has no core for each console processor.
#[derive(Clone, Copy, Debug)]
enum NoCores {
    /// The host would not describe its cores.
    NotTold,
    /// Its processors are in more than one group: a thread's mask names
    /// processors of one group only.
    Groups,
    /// It has this many cores of its fastest kind, fewer than the console
    /// has processors.
    Few(usize),
}

/// The host's cores of its fastest kind in the host's order, as the mask of
/// each core's processors: the first [`CONSOLE_PROCESSORS`] of them, one
/// for each console processor.
fn cores() -> &'static Result<[u64; CONSOLE_PROCESSORS], NoCores> {
    static CORES: OnceLock<Result<[u64; CONSOLE_PROCESSORS], NoCores>> = OnceLock::new();
    CORES.get_or_init(|| {
        let cores = host_cores();
        match &cores {
            Ok(cores) => tracing::info!(
                "thread placement: a console processor is a host core; console processors 0 to {} are the host's \
                 processors {}",
                CONSOLE_PROCESSORS - 1,
                cores.iter().map(|&core| listed(core)).collect::<Vec<_>>().join(", ")
            ),
            Err(why) => tracing::info!(
                "thread placement: the host has no core for each of the console's {CONSOLE_PROCESSORS} processors \
                 ({}); the title's placement of its threads is not passed on",
                match why {
                    NoCores::NotTold => "it would not describe its cores".to_owned(),
                    NoCores::Groups => "its processors are in more than one group".to_owned(),
                    NoCores::Few(cores) => format!("it has {cores} cores of its fastest kind"),
                }
            ),
        }
        cores
    })
}

/// `RelationProcessorCore`.
const CORE: u32 = 0;
/// `RelationCache`.
const CACHE: u32 = 2;

/// The host's description of itself by `relation`
/// (`GetLogicalProcessorInformationEx`): of each entry, its bytes.
fn described(relation: u32) -> Option<Vec<Vec<u8>>> {
    let describe = host!("kernel32.dll", "GetLogicalProcessorInformationEx": extern "system" fn(u32, *mut u8, *mut u32) -> i32);
    let mut len = 0u32;
    describe(relation, std::ptr::null_mut(), &mut len);
    // (In 8-byte words: the entries hold 8-byte masks.)
    let mut words = vec![0u64; (len as usize).div_ceil(8)];
    if len == 0 || describe(relation, words.as_mut_ptr().cast(), &mut len) == 0 {
        return None;
    }
    let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).take(len as usize).collect();
    let mut entries = Vec::new();
    let mut at = 0;
    while at + 8 <= bytes.len() {
        let size = word(&bytes, at + 4, 4) as usize;
        if size < 8 || at + size > bytes.len() {
            return None;
        }
        if word(&bytes, at, 4) as u32 == relation {
            entries.push(bytes[at..at + size].to_vec());
        }
        at += size;
    }
    Some(entries)
}

/// The `n` bytes of `bytes` at `at` as a number.
fn word(bytes: &[u8], at: usize, n: usize) -> u64 {
    bytes[at..at + n].iter().rev().fold(0u64, |v, &b| v << 8 | u64::from(b))
}

/// The host's cores: of each, its efficiency class and its processors.
fn classed_cores() -> Result<Vec<(u8, u64)>, NoCores> {
    /// A `SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX` of a core with one group:
    /// relationship and size, flags, efficiency class, 20 reserved bytes,
    /// the group count at 30, the group's mask at 32 and its number at 40.
    const ENTRY: usize = 48;
    let mut found = Vec::new();
    for entry in described(CORE).ok_or(NoCores::NotTold)? {
        if entry.len() < ENTRY {
            return Err(NoCores::NotTold);
        }
        if word(&entry, 30, 2) != 1 || word(&entry, 40, 2) != 0 {
            return Err(NoCores::Groups);
        }
        found.push((entry[9], word(&entry, 32, 8)));
    }
    Ok(found)
}

/// The host's better cores, as a mask of their processors: of its cores of
/// the fastest class, those under the largest third-level cache where the
/// sizes of those caches differ (a processor with the stacked cache on one
/// half of its cores), else all of that class. `None` where the host does
/// not describe its cores or has several processor groups.
fn l3_caches() -> Vec<(u64, u64)> {
    const ENTRY: usize = 56;
    described(CACHE)
        .unwrap_or_default()
        .iter()
        .filter(|entry| entry.len() >= ENTRY && entry[8] == 3 && word(entry, 48, 2) == 0)
        .map(|entry| (word(entry, 12, 4), word(entry, 40, 8)))
        .collect()
}

fn select_zones(cores: &[(u8, u64)], caches: &[(u64, u64)], allowed: u64) -> Option<(usize, usize, usize)> {
    let fastest = cores.iter().map(|c| c.0).max()?;
    let mut fast_cores: Vec<u64> = cores
        .iter()
        .filter(|&&(class, mask)| class == fastest && mask != 0)
        .map(|&(_, mask)| mask)
        .collect();
    if fast_cores.is_empty() {
        return None;
    }
    fast_cores.sort_unstable_by_key(|m| m.trailing_zeros());
    let fast = fast_cores.iter().fold(0u64, |all, &m| all | m);

    let mut l3: Vec<(u64, u64)> = caches.iter().copied().filter(|&(_, m)| m & fast != 0).collect();
    l3.sort_unstable_by_key(|&(_, m)| (m & fast).trailing_zeros());

    let largest = l3.iter().map(|&(s, _)| s).max();
    let under = l3
        .iter()
        .filter(|&&(s, _)| Some(s) == largest)
        .fold(0u64, |all, &(_, m)| all | m);
    let better_mask = if under & fast != 0 { under & fast } else { fast };
    let wanted = better_mask & allowed;
    if wanted != 0 && wanted != allowed {
        let bg = allowed & !wanted;
        return Some((wanted as usize, wanted as usize, bg as usize));
    }

    let allowed_cores: Vec<u64> = fast_cores
        .into_iter()
        .map(|m| m & allowed)
        .filter(|&m| m != 0)
        .collect();
    if l3.len() >= 2 && l3[0].0 >= (16 << 20) && allowed_cores.len() <= 16 {
        let ccd0_mask = l3[0].1 & fast & allowed;
        let other_mask = allowed & !ccd0_mask;
        let ccd0_cores = allowed_cores.iter().filter(|&&c| c & ccd0_mask != 0).count();
        let other_cores: Vec<u64> = allowed_cores.iter().copied().filter(|&c| c & ccd0_mask == 0).collect();
        if ccd0_mask != 0 && other_mask != 0 && ccd0_cores >= 6 {
            let ccd1_cores: Vec<u64> = other_cores.iter().copied().filter(|&c| c & l3[1].1 != 0).collect();
            let (submit_mask, bg_mask) = if other_cores.len() >= 4 && ccd1_cores.len() >= 2 {
                let submit = ccd1_cores[..2].iter().fold(0u64, |all, &c| all | c);
                (submit, other_mask & !submit)
            } else {
                (ccd0_mask, other_mask)
            };
            return Some((ccd0_mask as usize, submit_mask as usize, bg_mask as usize));
        }
    }

    if allowed_cores.len() >= 16 {
        let title_mask = allowed_cores[..CONSOLE_PROCESSORS].iter().fold(0u64, |a, &m| a | m);
        let extra = allowed_cores.len() - CONSOLE_PROCESSORS;
        let frame_cores = if extra >= 4 { 2 } else { 1 };
        let submit_mask = allowed_cores[CONSOLE_PROCESSORS..CONSOLE_PROCESSORS + frame_cores]
            .iter()
            .fold(0u64, |a, &m| a | m);
        let bg_mask = allowed & !(title_mask | submit_mask);
        if title_mask != 0 && submit_mask != 0 && title_mask != allowed {
            return Some((title_mask as usize, submit_mask as usize, bg_mask as usize));
        }
    }
    None
}

/// Temporarily boosts a Zone 3 background worker's Win32 priority when a
/// Zone 1/2 frame or submit thread blocks on it (priority inheritance).
#[allow(dead_code)]
pub(crate) struct PriorityInheritGuard {
    thread: *mut c_void,
    prev: i32,
}

#[allow(dead_code)]
impl PriorityInheritGuard {
    pub(crate) fn boost_worker(thread: *mut c_void) -> Self {
        if thread.is_null() {
            return Self { thread: std::ptr::null_mut(), prev: 0 };
        }
        let get = host!("kernel32.dll", "GetThreadPriority": extern "system" fn(*mut c_void) -> i32);
        let set = host!("kernel32.dll", "SetThreadPriority": extern "system" fn(*mut c_void, i32) -> i32);
        let prev = get(thread);
        if prev < 1 {
            let _ = set(thread, 1);
        }
        Self { thread, prev }
    }
}

impl Drop for PriorityInheritGuard {
    fn drop(&mut self) {
        if !self.thread.is_null() && self.prev < 1 {
            let set = host!("kernel32.dll", "SetThreadPriority": extern "system" fn(*mut c_void, i32) -> i32);
            let _ = set(self.thread, self.prev);
        }
    }
}

fn resolve_better(
    cores: Result<&[(u8, u64)], NoCores>,
    caches: &[(u64, u64)],
    allowed: u64,
) -> Result<(u64, usize), NoCores> {
    let cores = cores?;
    if cores.is_empty() {
        return Err(NoCores::NotTold);
    }
    if let Some((title, _submit, bg)) = select_zones(cores, caches, allowed) {
        Ok((title as u64, bg))
    } else {
        // Single-group uniform cores (e.g., 6C/12T): all cores are alike.
        Ok((allowed, 0))
    }
}

fn better(allowed: u64) -> Result<u64, NoCores> {
    let cores = classed_cores()?;
    let caches = l3_caches();
    let (title, bg) = resolve_better(Ok(&cores), &caches, allowed)?;
    if bg != 0 {
        larp_gpu::set_bg_mask(bg);
    }
    Ok(title)
}

/// What `LARP_CORES` asks for (the module's text).
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Fast,
    Title,
    Free,
}

/// The mode, read when first asked ([`start`]).
fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| {
        let mode = match std::env::var("LARP_CORES").as_deref().map(str::trim) {
            Ok("title") => Mode::Title,
            Ok("free") => Mode::Free,
            Ok("fast") | Err(_) => Mode::Fast,
            Ok(other) => {
                tracing::warn!("thread placement: LARP_CORES={other} is none of fast, title and free; fast is used");
                Mode::Fast
            }
        };
        if mode == Mode::Free {
            tracing::info!("thread placement: LARP_CORES=free; nothing is bound");
        }
        mode
    })
}

/// Reads the mode and, in [`Mode::Fast`], which processors threads are
/// bound to, and has the layer's frame threads bound as they start. Called
/// once, before any title code runs.
pub fn start() {
    if bound_to().is_some() {
        larp_gpu::on_frame_thread(frame_thread);
        #[cfg(feature = "diagnostics")]
        larp_gpu::on_report(report);
    }
}

/// The processors the title's threads and the layer's frame threads are
/// bound to (the module's text): in [`Mode::Fast`] the host's better cores
/// within the process's processors, where they are fewer than those;
/// otherwise none, and nothing is bound.
fn bound_to() -> Option<usize> {
    static BOUND: OnceLock<Option<usize>> = OnceLock::new();
    *BOUND.get_or_init(|| if mode() == Mode::Fast { chosen() } else { None })
}

fn chosen() -> Option<usize> {
    let process = host!("kernel32.dll", "GetCurrentProcess": extern "system" fn() -> *mut c_void)();
    let get = host!("kernel32.dll", "GetProcessAffinityMask": extern "system" fn(*mut c_void, *mut usize, *mut usize) -> i32);
    let (mut allowed, mut system) = (0usize, 0usize);
    if get(process, &mut allowed, &mut system) == 0 {
        tracing::warn!("thread placement: the host would not say the process's processors; nothing is bound");
        return None;
    }
    let Ok(better) = better(allowed as u64) else {
        tracing::info!("thread placement: the host does not describe its cores in one group; nothing is bound");
        return None;
    };
    // (Inside what the process was started with.)
    let wanted = better & allowed as u64;
    if wanted == 0 || wanted == allowed as u64 {
        tracing::info!(
            processors = listed(allowed as u64),
            "thread placement: the host's cores are all alike to the process; nothing is bound"
        );
        return None;
    }
    tracing::info!(
        bound = listed(wanted),
        free = listed(allowed as u64),
        "thread placement: the title's threads and the layer's frame threads are bound to the host's better cores \
         as each starts; every other thread (pipeline compiles, the layer's writers, storage and XMA, the host \
         libraries' threads) runs on all of the process's processors"
    );
    Some(wanted as usize)
}

/// Whose a bound thread is.
#[derive(Clone, Copy)]
enum Side {
    Title,
    Layer,
}

/// Threads bound so far: the title's, the layer's frame threads; and binds
/// the host refused.
static BOUND_THREADS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// Binds `thread` to [`bound_to`]'s processors, if any.
fn bind(thread: *mut c_void, side: Side) {
    let Some(mask) = bound_to() else { return };
    let set = host!("kernel32.dll", "SetThreadAffinityMask": extern "system" fn(*mut c_void, usize) -> usize);
    if set(thread, mask) == 0 {
        if BOUND_THREADS[2].fetch_add(1, Relaxed) == 0 {
            tracing::warn!(
                error = %std::io::Error::last_os_error(),
                "thread placement: the host refused to bind a thread; it runs on all of the process's processors"
            );
        }
        return;
    }
    BOUND_THREADS[side as usize].fetch_add(1, Relaxed);
}

/// Selects the highest allowed logical processor (secondary SMT sibling when
/// SMT is active) on the last `1..=3` physical cores for soft background hints.
/// Returns an empty list on CPUs with fewer than 4 physical cores.
fn background_ideal_cpus(cores: &[(u8, u64)], allowed: u64) -> Vec<u32> {
    if cores.len() < 4 || allowed == 0 {
        return Vec::new();
    }
    let tail = (cores.len() / 2).clamp(1, 3);
    let mut cpus = Vec::with_capacity(tail);
    for &(_, siblings) in cores.iter().rev().take(tail) {
        let usable = siblings & allowed;
        if usable != 0 {
            cpus.push(63u32 - usable.leading_zeros());
        }
    }
    cpus
}

pub(crate) fn parse_audio_tail_smt(cpus: usize, raw: Option<&str>) -> bool {
    match raw.map(str::trim).filter(|v| !v.is_empty()) {
        Some(v) if matches!(v.to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no") => false,
        Some(v) if matches!(v.to_ascii_lowercase().as_str(), "1" | "on" | "true" | "yes") => true,
        _ => cpus <= 12,
    }
}

fn background_targets(reason: &'static str) -> &'static [u32] {
    static TARGETS: OnceLock<Vec<u32>> = OnceLock::new();
    let targets = TARGETS.get_or_init(|| {
        let Ok(cores) = classed_cores() else {
            return Vec::new();
        };
        let process = host!("kernel32.dll", "GetCurrentProcess": extern "system" fn() -> *mut c_void)();
        let get = host!("kernel32.dll", "GetProcessAffinityMask": extern "system" fn(*mut c_void, *mut usize, *mut usize) -> i32);
        let (mut allowed, mut system) = (0usize, 0usize);
        if get(process, &mut allowed, &mut system) == 0 {
            return Vec::new();
        }
        background_ideal_cpus(&cores, allowed as u64)
    });
    static LOGGED: OnceLock<()> = OnceLock::new();
    if !targets.is_empty() {
        let _ = LOGGED.get_or_init(|| {
            let mask = targets.iter().fold(0u64, |acc, &cpu| acc | (1u64 << cpu));
            tracing::info!(cpus = listed(mask), "{reason}");
        });
    }
    targets
}

pub(crate) fn background_ideal_cpu_count() -> usize {
    background_targets(
        "thread placement: background workers prefer tail SMT siblings (SetThreadIdealProcessor)",
    )
    .len()
}

/// Applies a soft `SetThreadIdealProcessor` hint for background DirectStorage
/// workers on uniform SMT CPUs (e.g. 6C/12T or 8C/16T where [`bound_to`] is `None`).
pub(crate) fn prefer_background_ideal_core(worker_idx: usize) {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    let enabled = *ENABLED.get_or_init(|| {
        !std::env::var("LARP_DSTORAGE_TAIL_SMT")
            .ok()
            .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
    });
    if !enabled || mode() == Mode::Free || bound_to().is_some() {
        return;
    }
    let targets = background_targets(
        "thread placement: background DirectStorage workers prefer tail SMT siblings (SetThreadIdealProcessor)",
    );
    if targets.is_empty() {
        return;
    }
    let cpu = targets[worker_idx % targets.len()];
    let set_ideal = host!("kernel32.dll", "SetThreadIdealProcessor": extern "system" fn(*mut c_void, u32) -> u32);
    let _ = set_ideal(current_thread(), cpu);
}

/// Applies a soft `SetThreadIdealProcessor` hint (`LARP_AUDIO_TAIL_SMT`, default ON on `<= 12`
/// logical CPUs) so audio threads prefer tail SMT siblings while leaving primary cores for render/thin threads.
pub(crate) fn prefer_audio_ideal_core(worker_idx: usize) {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    let enabled = *ENABLED.get_or_init(|| {
        let cpus = std::thread::available_parallelism().map(usize::from).unwrap_or(12);
        let on = parse_audio_tail_smt(cpus, std::env::var("LARP_AUDIO_TAIL_SMT").ok().as_deref());
        if on {
            tracing::info!(cpus, "thread placement: audio tail-SMT ideal-processor hints enabled (LARP_AUDIO_TAIL_SMT)");
        }
        on
    });
    if !enabled || mode() == Mode::Free || bound_to().is_some() {
        return;
    }
    let targets = background_targets(
        "thread placement: audio workers prefer tail SMT siblings (SetThreadIdealProcessor)",
    );
    if targets.is_empty() {
        return;
    }
    let cpu = targets[worker_idx % targets.len()];
    let set_ideal = host!("kernel32.dll", "SetThreadIdealProcessor": extern "system" fn(*mut c_void, u32) -> u32);
    let _ = set_ideal(current_thread(), cpu);
}

fn current_thread() -> *mut c_void {
    host!("kernel32.dll", "GetCurrentThread": extern "system" fn() -> *mut c_void)()
}

/// Binds the calling thread, one that runs title code, where the title's
/// threads run (the module's text), and gives it the console's floating
/// point mode ([`console_float_mode`]). Called first by such a thread.
pub fn title_thread() {
    console_float_mode();
    bind(current_thread(), Side::Title);
}

/// MXCSR's flush-to-zero (results) and denormals-are-zero (inputs) bits.
const FTZ_DAZ: u32 = 0x8000 | 0x0040;

/// Whether title threads get [`FTZ_DAZ`]: on unless `LARP_DENORMALS=keep`.
fn flush_denormals() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let keep = std::env::var("LARP_DENORMALS").is_ok_and(|v| v.trim().eq_ignore_ascii_case("keep"));
        tracing::info!(
            flush = !keep,
            "title threads: denormal floats flushed to zero as on the console (LARP_DENORMALS=keep turns it off)"
        );
        !keep
    })
}

/// Sets flush-to-zero and denormals-are-zero on the calling thread, as the
/// console runs title code. Avoids 10-100x x86 denormal microcode assists
/// in audio filters/reverb tails, physics, and animation.
pub fn console_float_mode() {
    if !flush_denormals() {
        return;
    }
    #[cfg(target_arch = "x86_64")]
    {
        let mut csr = 0u32;
        // SAFETY: reads and writes this thread's SSE control word; only FTZ/DAZ bits change.
        unsafe {
            std::arch::asm!("stmxcsr [{}]", in(reg) &raw mut csr, options(nostack));
            csr |= FTZ_DAZ;
            std::arch::asm!("ldmxcsr [{}]", in(reg) &raw const csr, options(nostack));
        }
    }
}

/// Sets flush-to-zero and denormals-are-zero on a suspended thread's
/// floating-point context (`SetThreadContext`) before it resumes, keeping
/// the original Win32 start routine intact.
#[cfg(target_arch = "x86_64")]
fn set_thread_float_mode(thread: *mut c_void) {
    use windows_sys::Win32::System::Diagnostics::Debug::{
        CONTEXT, CONTEXT_FLOATING_POINT_AMD64, GetThreadContext, SetThreadContext,
    };

    #[repr(C, align(16))]
    struct AlignedContext(CONTEXT);

    // SAFETY: `CONTEXT` is plain data; 16-byte alignment is required by `GetThreadContext`.
    let mut ctx = AlignedContext(unsafe { std::mem::zeroed() });
    ctx.0.ContextFlags = CONTEXT_FLOATING_POINT_AMD64;
    // SAFETY: `thread` is a suspended thread handle and `ctx` is 16-byte aligned.
    if unsafe { GetThreadContext(thread, &raw mut ctx.0) } == 0 {
        tracing::debug!(
            error = %std::io::Error::last_os_error(),
            "thread float mode: GetThreadContext failed"
        );
        return;
    }
    ctx.0.MxCsr |= FTZ_DAZ;
    // SAFETY: `FltSave` is the active union member when `CONTEXT_FLOATING_POINT_AMD64` is set.
    unsafe { ctx.0.Anonymous.FltSave.MxCsr |= FTZ_DAZ };
    // SAFETY: `ctx` came from `GetThreadContext` and remains 16-byte aligned.
    if unsafe { SetThreadContext(thread, &raw const ctx.0) } == 0 {
        tracing::debug!(
            error = %std::io::Error::last_os_error(),
            "thread float mode: SetThreadContext failed"
        );
    }
}

#[cfg(not(target_arch = "x86_64"))]
fn set_thread_float_mode(_thread: *mut c_void) {}

/// [`title_thread`] for a thread of the layer's that does a frame's work
/// (`larp_gpu::on_frame_thread`).
fn frame_thread() {
    bind(current_thread(), Side::Layer);
}

/// The report's line, when threads were bound since the last one.
#[cfg(feature = "diagnostics")]
fn report() {
    static SAID: Mutex<[u64; 3]> = Mutex::new([0; 3]);
    let now: [u64; 3] = std::array::from_fn(|i| BOUND_THREADS[i].load(Relaxed));
    let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    if *said == now {
        return;
    }
    *said = now;
    tracing::debug!(
        "thread placement: bound to the better cores so far: {} title threads, {} of the layer's frame threads; \
         {} binds refused",
        now[0],
        now[1],
        now[2]
    );
}

/// `CREATE_SUSPENDED`.
const CREATE_SUSPENDED: u32 = 4;

/// A title image's new thread, bound where the title's threads run (the
/// module's text) before it runs: created suspended, bound, then let go
/// unless the title asked for it suspended.
pub extern "system" fn CreateThread(
    attributes: *const c_void,
    stack: usize,
    start: *const c_void,
    parameter: *mut c_void,
    flags: u32,
    id: *mut u32,
) -> *mut c_void {
    let create = host!("kernel32.dll", "CreateThread": extern "system" fn(*const c_void, usize, *const c_void, *mut c_void, u32, *mut u32) -> *mut c_void);
    let need_bind = bound_to().is_some();
    let need_float = !start.is_null() && flush_denormals();
    if !need_bind && !need_float {
        return create(attributes, stack, start, parameter, flags, id);
    }
    let thread = create(attributes, stack, start, parameter, flags | CREATE_SUSPENDED, id);
    if thread.is_null() {
        return thread;
    }
    if need_bind {
        bind(thread, Side::Title);
    }
    if need_float {
        set_thread_float_mode(thread);
    }
    if flags & CREATE_SUSPENDED == 0 {
        host!("kernel32.dll", "ResumeThread": extern "system" fn(*mut c_void) -> u32)(thread);
    }
    thread
}

/// A title image's mask for a thread: in [`Mode::Fast`] not passed on (the
/// module's text; the answer is the mask the thread is taken to have, the
/// better cores); in the other modes the host's call as it is.
pub extern "system" fn SetThreadAffinityMask(thread: *mut c_void, mask: usize) -> usize {
    static SAID: std::sync::Once = std::sync::Once::new();
    match bound_to() {
        Some(bound) => {
            SAID.call_once(|| {
                tracing::debug!(
                    asked = listed(mask as u64),
                    "thread placement: a title image places a thread with SetThreadAffinityMask; not passed on"
                )
            });
            bound
        }
        None => host!("kernel32.dll", "SetThreadAffinityMask": extern "system" fn(*mut c_void, usize) -> usize)(thread, mask),
    }
}

fn host_cores() -> Result<[u64; CONSOLE_PROCESSORS], NoCores> {
    // (efficiency class, the core's processors)
    let found = classed_cores()?;
    // On a host with two kinds of core, the faster kind (the higher class).
    let fastest = found.iter().map(|core| core.0).max().ok_or(NoCores::NotTold)?;
    let mut masks: Vec<u64> = found.iter().filter(|core| core.0 == fastest && core.1 != 0).map(|core| core.1).collect();
    masks.sort_unstable_by_key(|mask| mask.trailing_zeros());
    if masks.len() < CONSOLE_PROCESSORS {
        return Err(NoCores::Few(masks.len()));
    }
    Ok(std::array::from_fn(|k| masks[k]))
}

/// The processors of `mask` as text: "8-12", "0-7, 13".
fn listed(mask: u64) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut n = 0;
    while n < 64 {
        if mask >> n & 1 == 0 {
            n += 1;
            continue;
        }
        let first = n;
        while n < 64 && mask >> n & 1 == 1 {
            n += 1;
        }
        out.push(if n - 1 == first { format!("{first}") } else { format!("{first}-{}", n - 1) });
    }
    out.join(", ")
}

/// What the layer does with a mask the title places a thread with, in
/// [`Mode::Title`].
enum Placed {
    /// A mask of console processors: these host processors.
    Host(u64),
    /// A mask of console processors on a host with no core for each: the
    /// thread is not placed.
    Dropped,
    /// Not console processors (no processor, or one past the console's:
    /// the title's mask of "all", which it makes from the host's own
    /// count): to the host as it is.
    AsItIs,
}

fn placed(mask: u64) -> Placed {
    if mask == 0 || mask >> CONSOLE_PROCESSORS != 0 {
        return Placed::AsItIs;
    }
    match cores() {
        Ok(cores) => Placed::Host(
            (0..CONSOLE_PROCESSORS).filter(|k| mask >> k & 1 == 1).fold(0, |host, k| host | cores[k]),
        ),
        Err(_) => Placed::Dropped,
    }
}

/// Says each mask of console processors the title places threads with once,
/// with what became of it.
fn said(mask: u64, host: Option<u64>, done: bool) {
    static SAID: Mutex<Vec<u64>> = Mutex::new(Vec::new());
    let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    if said.contains(&mask) {
        return;
    }
    said.push(mask);
    match host {
        Some(host) => tracing::debug!(
            console = listed(mask),
            host = listed(host),
            accepted = done,
            "thread placement: the title places a thread on console processors; it runs on the host's"
        ),
        None => tracing::debug!(console = listed(mask), "thread placement: the title places a thread on console processors; not passed on"),
    }
}

/// The title's placement of a thread: not passed on, or translated from the
/// console's processors to the host's, by the mode (the module's text).
pub extern "system" fn SetThreadGroupAffinity(
    thread: *mut c_void,
    affinity: *const GroupAffinity,
    previous: *mut GroupAffinity,
) -> i32 {
    let set = host!("kernel32.dll", "SetThreadGroupAffinity": extern "system" fn(*mut c_void, *const GroupAffinity, *mut GroupAffinity) -> i32);
    if affinity.is_null() {
        return set(thread, affinity, previous);
    }
    // SAFETY: the title passes a `GROUP_AFFINITY`.
    let asked = unsafe { affinity.read_unaligned() };
    let placed = if mode() == Mode::Title { placed(asked.mask as u64) } else { Placed::Dropped };
    match placed {
        Placed::AsItIs => set(thread, affinity, previous),
        Placed::Host(mask) => {
            // (The group as the title has it: it reads the thread's own
            // first, and the cores are all of group 0.)
            let host = GroupAffinity { mask: mask as usize, ..asked };
            let done = set(thread, &host, previous);
            said(asked.mask as u64, Some(mask), done != 0);
            done
        }
        Placed::Dropped => {
            said(asked.mask as u64, None, true);
            if previous.is_null() {
                return 1;
            }
            // What the thread has, as the call would have told it.
            let get = host!("kernel32.dll", "GetThreadGroupAffinity": extern "system" fn(*mut c_void, *mut GroupAffinity) -> i32);
            get(thread, previous)
        }
    }
}

pub(crate) fn module() -> HleModule {
    HleModule {
        name: "placement",
        dlls: &[
            "kernel32.dll",
            "kernelbase.dll",
            "api-ms-win-core-processtopology-*",
            "api-ms-win-core-processthreads-*",
        ],
        exports: vec![hle_export!(SetThreadGroupAffinity), hle_export!(SetThreadAffinityMask), hle_export!(CreateThread)],
    }
}

#[cfg(all(test, target_arch = "x86_64"))]
mod ftz_daz_tests {
    use super::*;

    fn mxcsr() -> u32 {
        let mut csr = 0u32;
        // SAFETY: reads this thread's SSE control word.
        unsafe { std::arch::asm!("stmxcsr [{}]", in(reg) &raw mut csr, options(nostack)) };
        csr
    }

    extern "system" fn report(out: *mut c_void) -> u32 {
        let tiny = std::hint::black_box(f32::from_bits(1));
        // SAFETY: the test passes a `[u32; 2]` that outlives the thread.
        unsafe { out.cast::<[u32; 2]>().write([mxcsr(), (tiny * std::hint::black_box(1.0f32)).to_bits()]) };
        7
    }

    #[test]
    fn title_threads_flush_denormals_without_wrapping_start() {
        const THREAD_QUERY_SET_WIN32_START_ADDRESS: u32 = 9;
        let query = host!(
            "ntdll.dll",
            "NtQueryInformationThread": extern "system" fn(*mut c_void, u32, *mut usize, u32, *mut u32) -> i32
        );
        let wait = host!("kernel32.dll", "WaitForSingleObject": extern "system" fn(*mut c_void, u32) -> u32);
        let resume = host!("kernel32.dll", "ResumeThread": extern "system" fn(*mut c_void) -> u32);
        let code = host!("kernel32.dll", "GetExitCodeThread": extern "system" fn(*mut c_void, *mut u32) -> i32);
        let close = host!("kernel32.dll", "CloseHandle": extern "system" fn(*mut c_void) -> i32);

        let mut seen = [0u32; 2];
        let thread = CreateThread(
            std::ptr::null(),
            0,
            report as *const c_void,
            (&raw mut seen).cast(),
            CREATE_SUSPENDED,
            std::ptr::null_mut(),
        );
        assert!(!thread.is_null());

        let mut win32_start = 0usize;
        let status = query(
            thread,
            THREAD_QUERY_SET_WIN32_START_ADDRESS,
            &raw mut win32_start,
            size_of::<usize>() as u32,
            std::ptr::null_mut(),
        );
        assert_eq!(status, 0);
        assert_eq!(win32_start, report as *const () as usize);

        assert_ne!(resume(thread), u32::MAX);
        assert_eq!(wait(thread, 10_000), 0);
        let mut exit = 0;
        assert!(code(thread, &mut exit) != 0);
        assert_eq!(exit, 7);
        if flush_denormals() {
            assert_eq!(seen[0] & FTZ_DAZ, FTZ_DAZ, "mxcsr {:#x}", seen[0]);
            assert_eq!(seen[1], 0, "denormal was not flushed");
        }
        close(thread);
    }

    #[test]
    fn background_ideal_cpus_picks_tail_smt_siblings_within_allowed_mask() {
        let six_core: Vec<(u8, u64)> = (0..6).map(|c| (0, 0b11u64 << (c * 2))).collect();
        assert_eq!(background_ideal_cpus(&six_core, (1u64 << 12) - 1), vec![11, 9, 7]);

        let four_core: Vec<(u8, u64)> = (0..4).map(|c| (0, 0b11u64 << (c * 2))).collect();
        assert_eq!(background_ideal_cpus(&four_core, (1u64 << 8) - 1), vec![7, 5]);

        let eight_core: Vec<(u8, u64)> = (0..8).map(|c| (0, 0b11u64 << (c * 2))).collect();
        assert_eq!(background_ideal_cpus(&eight_core, (1u64 << 16) - 1), vec![15, 13, 11]);

        let primary_only = 0b01_01_01_01_01_01u64;
        assert_eq!(background_ideal_cpus(&six_core, primary_only), vec![10, 8, 6]);
        let core5_disabled = ((1u64 << 12) - 1) & !(0b11u64 << 10);
        assert_eq!(background_ideal_cpus(&six_core, core5_disabled), vec![9, 7]);

        let two_core = vec![(0, 0b11u64), (0, 0b1100u64)];
        assert!(background_ideal_cpus(&two_core, 0b1111).is_empty());
        assert!(background_ideal_cpus(&six_core, 0).is_empty());
    }

    #[test]
    fn dual_ccd_3zone_and_uniform_6c12t_zones() {
        let uniform_6c: Vec<(u8, u64)> = (0..6).map(|c| (0, 0b11u64 << (c * 2))).collect();
        let uniform_l3 = vec![(18 << 20, (1u64 << 12) - 1)];
        assert_eq!(select_zones(&uniform_6c, &uniform_l3, (1u64 << 12) - 1), None);

        let dual_ccd: Vec<(u8, u64)> = (0..12).map(|c| (0, 0b11u64 << (c * 2))).collect();
        let ccd0_mask = (1u64 << 12) - 1;
        let ccd1_mask = ((1u64 << 12) - 1) << 12;
        let dual_l3 = vec![(32 << 20, ccd0_mask), (32 << 20, ccd1_mask)];
        let all_24 = (1u64 << 24) - 1;
        let (title, submit, bg) = select_zones(&dual_ccd, &dual_l3, all_24).unwrap();
        assert_eq!(title as u64, ccd0_mask);
        assert_eq!(submit as u64, 0b1111 << 12);
        assert_eq!(bg as u64, ccd1_mask & !(0b1111 << 12));
        assert_eq!(title & submit, 0);
        assert_eq!(submit & bg, 0);

        // Uniform 1-group 6C/12T (12 logical processors): resolves to `allowed` (all alike), never Err(Groups).
        let all_12 = (1u64 << 12) - 1;
        assert_eq!(resolve_better(Ok(&uniform_6c), &uniform_l3, all_12).ok(), Some((all_12, 0)));

        // Hybrid (P-cores class 1 on LPs 0..11 + E-cores class 0 on LPs 12..15): binds to P-cores.
        let mut hybrid: Vec<(u8, u64)> = (0..6).map(|c| (1, 0b11u64 << (c * 2))).collect();
        hybrid.extend((12..16).map(|lp| (0, 1u64 << lp)));
        let all_16 = (1u64 << 16) - 1;
        let (hyb_title, hyb_bg) = resolve_better(Ok(&hybrid), &[(24 << 20, all_16)], all_16).unwrap();
        assert_eq!(hyb_title, all_12);
        assert_eq!(hyb_bg as u64, all_16 & !all_12);

        assert!(parse_audio_tail_smt(12, None));
        assert!(parse_audio_tail_smt(8, Some("")));
        assert!(!parse_audio_tail_smt(16, None));
        assert!(!parse_audio_tail_smt(12, Some("0")));
        assert!(parse_audio_tail_smt(16, Some("1")));
    }
}
