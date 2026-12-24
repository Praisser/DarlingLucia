//! The host's command allocators, shared by the lists a thread records one
//! after another in a frame.
//!
//! D3D12's rules: an allocator backs any number of lists, but only one of
//! them may be recording at a time; it may be reset only once the card
//! runs no list recorded from it; a list may be reset onto any allocator of
//! its type once it is closed, its earlier submission still running or
//! not. Its memory grows with what is recorded and is reused, not given
//! back, at its reset.
//!
//! So an allocator is taken by a thread for the frame (`crate::queue`'s
//! presents) it is taken in, and every list that thread opens in that frame
//! records from it while no other list is recording from it (a second list
//! the thread has open at the same time takes a second allocator). Each
//! list opened on it holds a [`Lease`] until its recording is done with:
//! the list is opened again (its submission has finished by then), given
//! back once its flight has landed, or dropped. When the frame has moved on
//! and every lease is back, the allocator is reset and kept for the next
//! thread that needs one. The lists the card may still run hold their
//! leases, and only those: that is what keeps an allocator from being reset
//! under them, whichever thread recorded, submitted or landed them.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::{AcqRel, Acquire, Relaxed}};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;

/// The kinds of allocator: direct lists, copy queue lists, and compute queue lists.
pub(crate) const DIRECT: usize = 0;
pub(crate) const COPY: usize = 1;
pub(crate) const COMPUTE: usize = 2;
const KINDS: [D3D12_COMMAND_LIST_TYPE; 3] = [
    D3D12_COMMAND_LIST_TYPE_DIRECT,
    D3D12_COMMAND_LIST_TYPE_COPY,
    D3D12_COMMAND_LIST_TYPE_COMPUTE,
];

const RECORDING_BIT: u32 = 1 << 0;
const TAKEN_BIT: u32 = 1 << 1;
const LEASE_SHIFT: u32 = 2;
const LEASE_ONE: u32 = 1 << LEASE_SHIFT;
const LEASE_MASK: u32 = !0u32 << LEASE_SHIFT;

/// One allocator and what it is used for.
struct Pooled {
    allocator: ID3D12CommandAllocator,
    kind: usize,
    /// Bit 0: `recording`, Bit 1: `taken`, Bits 2..32: `leases` count.
    state: AtomicU32,
    /// The last frame a list was opened on it, for the counts.
    frame: AtomicU64,
}

// SAFETY: D3D12 allocators may be used from any thread; every use of this
// one (a list opened on it, its reset) is claimed atomically via `state` first,
// so two threads never use it at once.
unsafe impl Send for Pooled {}
// SAFETY: as above.
unsafe impl Sync for Pooled {}

impl Drop for Pooled {
    fn drop(&mut self) {
        COUNTS[ALIVE].fetch_sub(1, Relaxed);
    }
}

/// What a list holds of the allocator it was opened on, until its recording
/// is done with: dropped, it gives the allocator back.
pub(crate) struct Lease {
    pooled: Arc<Pooled>,
    /// The list is recording (opened and not closed yet).
    recording: AtomicBool,
}

impl Lease {
    /// The list was closed: the allocator may take another list.
    pub(crate) fn closed(&self) {
        if self.recording.swap(false, Relaxed) {
            self.pooled.state.fetch_and(!RECORDING_BIT, AcqRel);
        }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let clear = if *self.recording.get_mut() { RECORDING_BIT } else { 0 };
        let mut cur = self.pooled.state.load(Acquire);
        loop {
            debug_assert!(cur & LEASE_MASK >= LEASE_ONE, "lease underflow");
            let next = (cur & !clear).wrapping_sub(LEASE_ONE);
            match self.pooled.state.compare_exchange_weak(cur, next, AcqRel, Acquire) {
                Ok(_) => {
                    if next == 0 {
                        free(self.pooled.clone());
                    }
                    break;
                }
                Err(actual) => cur = actual,
            }
        }
    }
}

/// Allocators reset, with no list recorded from them, by kind.
static FREE: Mutex<[Vec<Arc<Pooled>>; KINDS.len()]> = Mutex::new([const { Vec::new() }; KINDS.len()]);

/// Maximum reset command allocators kept warm per kind (DIRECT / COPY) so bursts
/// do not retain hundreds of heavyweight native command heaps in RAM forever.
const MAX_FREE_ALLOCATORS: usize = 32;

/// Keeps `pool` bounded to `max` entries, draining older excess entries into
/// the returned vector for lock-free dropping outside the mutex.
fn trim_pool_to<T>(pool: &mut Vec<T>, max: usize) -> Vec<T> {
    if pool.len() <= max {
        return Vec::new();
    }
    let excess = pool.len() - max;
    let drained: Vec<T> = pool.drain(..excess).collect();
    if pool.capacity() > max.saturating_mul(4).max(32) {
        pool.shrink_to(max);
    }
    drained
}

/// Background `allocator.Reset()` queue so recording threads never block on
/// D3D12 command-allocator resets. Only allocators with `state == 0`
/// (all GPU leases dropped & no thread holding them) are enqueued here.
static PENDING_RESET: OnceLock<(Mutex<Vec<Arc<Pooled>>>, Condvar)> = OnceLock::new();

fn reset_queue() -> &'static (Mutex<Vec<Arc<Pooled>>>, Condvar) {
    PENDING_RESET.get_or_init(|| {
        let pair = (Mutex::new(Vec::new()), Condvar::new());
        let _ = std::thread::Builder::new().name("larp-alloc-reset".into()).spawn(|| {
            let (lock, cv) = reset_queue();
            loop {
                let batch = {
                    let mut q = lock.lock().unwrap_or_else(|e| e.into_inner());
                    while q.is_empty() {
                        q = cv.wait(q).unwrap_or_else(|e| e.into_inner());
                    }
                    std::mem::take(&mut *q)
                };
                for pooled in batch {
                    reset_and_store(pooled);
                }
            }
        });
        pair
    })
}

fn reset_and_store(pooled: Arc<Pooled>) {
    debug_assert_eq!(pooled.state.load(Acquire), 0);
    // SAFETY: every list recorded from it since its reset gave its lease
    // back (`state == 0`): none is recording, and none the card may still run.
    if let Err(e) = unsafe { pooled.allocator.Reset() } {
        crate::host::fail(format_args!("a command allocator did not reset ({e})"));
    }
    COUNTS[RESET].fetch_add(1, Relaxed);
    let kind = pooled.kind;
    let excess = {
        let mut free = FREE.lock().unwrap_or_else(|e| e.into_inner());
        free[kind].push(pooled);
        trim_pool_to(&mut free[kind], MAX_FREE_ALLOCATORS)
    };
    drop(excess);
}

/// Enqueues an allocator with `state == 0` (no lease and no thread holds it)
/// for background `Reset()` and reuse up to [`MAX_FREE_ALLOCATORS`] per kind.
fn free(pooled: Arc<Pooled>) {
    let (lock, cv) = reset_queue();
    {
        let mut q = lock.lock().unwrap_or_else(|e| e.into_inner());
        q.push(pooled);
    }
    cv.notify_one();
}

/// Trims pooled reset command allocators down to `keep` per kind under RAM pressure.
pub(crate) fn trim_free(keep: usize) {
    let keep = keep.min(MAX_FREE_ALLOCATORS);
    let excess: Vec<Arc<Pooled>> = {
        let mut free = FREE.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = trim_pool_to(&mut free[DIRECT], keep);
        out.extend(trim_pool_to(&mut free[COPY], keep));
        out.extend(trim_pool_to(&mut free[COMPUTE], keep));
        out
    };
    drop(excess);
}

/// The fewest free allocators of each kind since [`release_unneeded`] last
/// looked.
static LEAST: [AtomicU64; KINDS.len()] = [const { AtomicU64::new(0) }; KINDS.len()];
static UNNEEDED: Mutex<[crate::idlepool::Unneeded; KINDS.len()]> =
    Mutex::new([const { crate::idlepool::Unneeded::new() }; KINDS.len()]);

/// Takes out the allocators that stayed free for the last seconds
/// ([`crate::idlepool`]), for the caller to drop. The oldest go: the last
/// one freed is the next one taken.
pub(crate) fn release_unneeded() -> Vec<impl Send + 'static> {
    let mut unneeded = UNNEEDED.lock().unwrap_or_else(|e| e.into_inner());
    let mut free = FREE.lock().unwrap_or_else(|e| e.into_inner());
    let mut out: Vec<Arc<Pooled>> = Vec::new();
    for (kind, pool) in free.iter_mut().enumerate() {
        let len = pool.len();
        let least = LEAST[kind].swap(len as u64, Relaxed).min(len as u64);
        let excess = unneeded[kind].look(least) as usize;
        out.extend(trim_pool_to(pool, len - excess));
    }
    out
}

/// A thread's allocators for the frame, by kind.
struct Taken {
    frame: u64,
    by_kind: [Vec<Arc<Pooled>>; KINDS.len()],
}

impl Taken {
    /// The frame moved on (or the thread ends): its allocators take no
    /// more lists, and those with no lease out are reset.
    fn let_go(&mut self) {
        for pooled in self.by_kind.iter_mut().flat_map(std::mem::take) {
            let prev = pooled.state.fetch_and(!TAKEN_BIT, AcqRel);
            if (prev & !TAKEN_BIT) == 0 {
                free(pooled);
            }
        }
    }
}

impl Drop for Taken {
    fn drop(&mut self) {
        self.let_go();
    }
}

thread_local! {
    static TAKEN: RefCell<Taken> = const {
        RefCell::new(Taken { frame: 0, by_kind: [const { Vec::new() }; KINDS.len()] })
    };
}

/// Opens a list on an allocator of `kind` of this thread's (`with` resets a
/// list onto it, or makes one on it): the lease it holds, and what `with`
/// gave.
fn open_with<T>(
    kind: usize,
    with: impl FnOnce(&ID3D12CommandAllocator) -> windows::core::Result<T>,
) -> windows::core::Result<(Lease, T)> {
    let frame = crate::queue::presented();
    let pooled = TAKEN
        .try_with(|taken| -> windows::core::Result<Arc<Pooled>> {
            let mut taken = taken.borrow_mut();
            if taken.frame != frame {
                taken.let_go();
                taken.frame = frame;
            }
            let found = taken.by_kind[kind].iter().find(|p| claim(p, frame)).cloned();
            match found {
                Some(p) => Ok(p),
                None => {
                    let p = take(kind, true)?;
                    claim(&p, frame);
                    taken.by_kind[kind].push(p.clone());
                    Ok(p)
                }
            }
        })
        .unwrap_or_else(|_| {
            // The thread is ending: one allocator for this list alone.
            let p = take(kind, false)?;
            claim(&p, frame);
            Ok(p)
        })?;
    let lease = Lease { pooled, recording: AtomicBool::new(true) };
    COUNTS[LISTS].fetch_add(1, Relaxed);
    let made = with(&lease.pooled.allocator)?;
    Ok((lease, made))
}

/// Claims `pooled` for a list to record on, if none is recording on it.
fn claim(pooled: &Pooled, frame: u64) -> bool {
    let mut cur = pooled.state.load(Acquire);
    loop {
        if cur & RECORDING_BIT != 0 {
            return false;
        }
        let next = (cur | RECORDING_BIT).checked_add(LEASE_ONE).expect("allocator lease overflow");
        match pooled.state.compare_exchange_weak(cur, next, AcqRel, Acquire) {
            Ok(_) => {
                if pooled.frame.swap(frame, Relaxed) != frame {
                    COUNTS[USED].fetch_add(1, Relaxed);
                }
                return true;
            }
            Err(actual) => cur = actual,
        }
    }
}

/// A reset allocator of `kind`, kept or made, taken by a thread (`taken`)
/// or by one list alone.
fn take(kind: usize, taken: bool) -> windows::core::Result<Arc<Pooled>> {
    let kept = {
        let mut free = FREE.lock().unwrap_or_else(|e| e.into_inner());
        let kept = free[kind].pop();
        LEAST[kind].fetch_min(free[kind].len() as u64, Relaxed);
        kept
    };
    let pooled = match kept {
        Some(p) => p,
        None => {
            let Some(host) = crate::host::host() else {
                return Err(windows::core::Error::empty());
            };
            crate::made::at(if kind == COPY { "copy command allocator" } else { "command allocator" }, 0);
            // SAFETY: plain object creation.
            let allocator: ID3D12CommandAllocator = unsafe { host.device.CreateCommandAllocator(KINDS[kind]) }?;
            COUNTS[ALIVE].fetch_add(1, Relaxed);
            Arc::new(Pooled { allocator, kind, state: AtomicU32::new(0), frame: AtomicU64::new(0) })
        }
    };
    if taken {
        pooled.state.fetch_or(TAKEN_BIT, AcqRel);
    }
    Ok(pooled)
}

/// Opens the closed list `list`, of `kind`, for recording on one of this
/// thread's allocators: the lease it holds until its recording is done
/// with. The list's earlier submission need not have finished.
pub(crate) fn open(kind: usize, list: &ID3D12GraphicsCommandList) -> windows::core::Result<Lease> {
    // SAFETY: a closed list of ours, onto an allocator of its type no other
    // list is recording on.
    open_with(kind, |allocator| unsafe { list.Reset(allocator, None) }).map(|(lease, ())| lease)
}

/// A new list of `kind`, open for recording on one of this thread's
/// allocators, and its lease.
pub(crate) fn create(kind: usize, device: &ID3D12Device) -> windows::core::Result<(Lease, ID3D12GraphicsCommandList)> {
    // SAFETY: plain object creation, on an allocator of its type no other
    // list is recording on.
    open_with(kind, |allocator| unsafe { device.CreateCommandList(0, KINDS[kind], allocator, None) })
}

/// A new list of `kind`, closed, on no allocator ([`open`] opens it).
pub(crate) fn closed_list(kind: usize, device: &ID3D12Device) -> windows::core::Result<ID3D12GraphicsCommandList> {
    use windows::core::Interface;
    // SAFETY: plain object creation.
    unsafe { device.cast::<ID3D12Device4>()?.CreateCommandList1(0, KINDS[kind], D3D12_COMMAND_LIST_FLAG_NONE) }
}

const USED: usize = 0;
const RESET: usize = 1;
const LISTS: usize = 2;
const SKIPPED: usize = 3;
const ALIVE: usize = 4;
/// Since the last report: allocators a list was opened on in a frame
/// (counted once a frame each), allocator resets, lists opened on them,
/// host lists a submission did not send as they held nothing
/// ([`skipped`]); and allocators alive.
static COUNTS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

/// A submission did not send a host list: it was given back with nothing
/// recorded since (a title list submitted again with no reset).
pub(crate) fn skipped() {
    COUNTS[SKIPPED].fetch_add(1, Relaxed);
}

/// Since the last report (diagnostics): untouched host lists skipped without
/// submission (`crate::host::HostList::untouched`: no draw, dispatch, copy,
/// clear, texture state, barrier, or bottom-of-pipe write).
#[cfg(feature = "diagnostics")]
static UNTOUCHED: AtomicU64 = AtomicU64::new(0);

/// An untouched host list with no work was skipped without submission (diagnostics).
#[cfg(feature = "diagnostics")]
pub(crate) fn skipped_untouched() {
    UNTOUCHED.fetch_add(1, Relaxed);
}

/// The report's line, per frame (every build, beside the host objects
/// made).
pub(crate) fn log(frames: f64) {
    let [used, reset, lists, skipped] = [USED, RESET, LISTS, SKIPPED].map(|i| COUNTS[i].swap(0, Relaxed));
    let free = FREE.lock().unwrap_or_else(|e| e.into_inner()).iter().map(Vec::len).sum::<usize>();
    #[cfg(feature = "diagnostics")]
    let untouched = format!(
        "; host lists skipped as untouched (no work or barriers) {:.1}",
        UNTOUCHED.swap(0, Relaxed) as f64 / frames
    );
    #[cfg(not(feature = "diagnostics"))]
    let untouched = "";
    tracing::debug!(
        "command allocators a frame: {:.1} recorded into, {:.1} lists opened on them ({:.1} an allocator), {:.1} reset; \
         {} alive, {free} of them reset and free; host lists not sent as they held nothing {:.1}{untouched}",
        used as f64 / frames,
        lists as f64 / frames,
        lists as f64 / used.max(1) as f64,
        reset as f64 / frames,
        COUNTS[ALIVE].load(Relaxed),
        skipped as f64 / frames,
    );
}

#[cfg(test)]
mod tests {
    use super::{MAX_FREE_ALLOCATORS, trim_pool_to};

    #[test]
    fn allocator_pool_trim_caps_free_entries_and_shrinks_capacity() {
        let mut pool: Vec<u32> = Vec::with_capacity(256);
        for i in 0..80 {
            pool.push(i);
        }
        let excess = trim_pool_to(&mut pool, MAX_FREE_ALLOCATORS);
        assert_eq!(pool.len(), MAX_FREE_ALLOCATORS);
        assert_eq!(excess.len(), 80 - MAX_FREE_ALLOCATORS);
        assert!(pool.capacity() <= MAX_FREE_ALLOCATORS * 4);
    }

    #[test]
    fn pooled_state_pack_unpack_and_overflow_guard() {
        let mut state = super::TAKEN_BIT;
        state = (state | super::RECORDING_BIT).checked_add(super::LEASE_ONE).unwrap();
        assert_ne!(state & super::RECORDING_BIT, 0);
        assert_ne!(state & super::TAKEN_BIT, 0);
        assert_eq!(state >> super::LEASE_SHIFT, 1);
        state &= !super::RECORDING_BIT;
        assert_eq!(state & super::RECORDING_BIT, 0);
        assert_eq!(state >> super::LEASE_SHIFT, 1);
        state = state.wrapping_sub(super::LEASE_ONE);
        assert_eq!(state, super::TAKEN_BIT);
        state &= !super::TAKEN_BIT;
        assert_eq!(state, 0);
        assert!(super::LEASE_MASK.checked_add(super::LEASE_ONE).is_none());
    }
}
