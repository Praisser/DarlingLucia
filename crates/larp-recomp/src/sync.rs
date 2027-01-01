//! Clean-room native Rust hot-function detours for `CriticalSectionLock`,
//! `CriticalSectionLockFast`, `MarkStreamingBit`, and `MarkStreamingBitRaw`.

use std::sync::atomic::{
    AtomicU32, AtomicU64, AtomicUsize,
    Ordering::{AcqRel, Acquire, Relaxed, Release},
};

use super::FunctionTarget;
#[cfg(windows)]
use super::RecompStatus;

pub const CRIT_SECTION_LOCK_RVA: usize = 0x000_4b40;
pub const CRIT_SECTION_LOCK_FAST_RVA: usize = 0x001_9ba0;
pub const NODE_SPIN_LOCK_RVA: usize = 0x4f4_b5f0;
pub const NODE_SPIN_TRY_LOCK_RVA: usize = 0x4f4_b630;
pub const MPMC_PRIORITY_POP_RVA: usize = 0x4d9_d9f0;
pub const MPMC_DRAIN_QUEUE_RVA: usize = 0x4d9_d900;
pub const MARK_STREAMING_BIT_RVA: usize = 0x4d9_ed60;
pub const MARK_STREAMING_RAW_RVA: usize = 0x4d9_edf0;

const INIT_TLS_TID_RVA: usize = 0x10d_65a0;
const CRIT_SECTION_WAIT_RVA: usize = 0x0a7_c330;
const CRIT_SECTION_WAKE_RVA: usize = 0x001_9c50;
const STREAMING_MGR_PTR_RVA: usize = 0x764_b240;
const MPMC_DRAIN_ITEM_RVA: usize = 0x000_4330;

const TLS_TID_OFFSET: usize = 0x1454;
const UNLOCKED_STATE: u64 = 0xffff_ffff_0000_0000;

pub(crate) const CRIT_SECTION_LOCK_PROLOGUE: &[u8] = &[
    0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x28,
    0x8b, 0x69, 0x1c, 0x48, 0x8b, 0x19,
];

#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) const CRIT_SECTION_LOCK_TLS_LOAD_RVA: usize =
    CRIT_SECTION_LOCK_RVA + CRIT_SECTION_LOCK_PROLOGUE.len();

pub(crate) const CRIT_SECTION_LOCK_FAST_PROLOGUE: &[u8] = &[
    0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x28, 0x48, 0x8b, 0x01,
    0x48, 0x85, 0xc0, 0x74, 0x6c,
];

pub(crate) const MARK_STREAMING_BIT_PROLOGUE: &[u8] = &[
    0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x30, 0x89, 0xd6, 0x89, 0xcf, 0xe8,
    0x30, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x54, 0x24, 0x2c, 0x89, 0xf9, 0x41,
];

pub(crate) const MARK_STREAMING_RAW_PROLOGUE: &[u8] = &[
    0x81, 0xe2, 0xff, 0xff, 0xff, 0x0f, 0x81, 0xfa, 0xff, 0xff, 0xff, 0x0f,
    0x74, 0x3c, 0x89, 0xd0, 0x48, 0x69, 0xc0, 0xcd, 0x49, 0x49, 0x10, 0x49,
];

pub(crate) const NODE_SPIN_LOCK_PROLOGUE: &[u8] = &[
    0x56, 0x57, 0x48, 0x83, 0xec, 0x28, 0x89, 0xd6, 0x48, 0x89, 0xcf, 0xe8,
    0x30, 0x00, 0x00, 0x00,
];

pub(crate) const NODE_SPIN_TRY_LOCK_PROLOGUE: &[u8] = &[
    0x48, 0x8b, 0x41, 0x40, 0x89, 0xd2, 0x4c, 0x8b, 0x04, 0xd0, 0x41, 0x80,
    0xb8, 0xe0, 0x00, 0x00, 0x00, 0x03, 0x75, 0x2c,
];

pub(crate) const MPMC_PRIORITY_POP_PROLOGUE: &[u8] = &[
    0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x20, 0x48, 0x63, 0x79, 0x18, 0x48,
    0x85, 0xff, 0x78, 0x44, 0x48, 0x69, 0xdf, 0x08, 0x60, 0x00, 0x00, 0x48,
];

pub(crate) const MPMC_DRAIN_QUEUE_PROLOGUE: &[u8] = &[
    0x56, 0x48, 0x83, 0xec, 0x20, 0xc6, 0x41, 0x11, 0x01, 0x48, 0x89, 0xce,
    0x8b, 0x41, 0x2c, 0x8b, 0x49, 0x30, 0xeb, 0x12, 0x66, 0x66, 0x66, 0x2e,
];

static IMAGE_BASE: AtomicUsize = AtomicUsize::new(0);
static INIT_TLS_TID_ADDR: AtomicUsize = AtomicUsize::new(0);
static CRIT_SECTION_WAIT_ADDR: AtomicUsize = AtomicUsize::new(0);
static STREAMING_MGR_SLOT: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn targets() -> [FunctionTarget; 8] {
    [
        FunctionTarget {
            name: "CriticalSectionLock",
            offset: CRIT_SECTION_LOCK_RVA,
            prologue: CRIT_SECTION_LOCK_PROLOGUE,
            replacement: recomp_critical_section_lock as *const () as usize,
        },
        FunctionTarget {
            name: "CriticalSectionLockFast",
            offset: CRIT_SECTION_LOCK_FAST_RVA,
            prologue: CRIT_SECTION_LOCK_FAST_PROLOGUE,
            replacement: recomp_critical_section_lock_fast as *const () as usize,
        },
        FunctionTarget {
            name: "NodeSpinLock",
            offset: NODE_SPIN_LOCK_RVA,
            prologue: NODE_SPIN_LOCK_PROLOGUE,
            replacement: recomp_node_spin_lock as *const () as usize,
        },
        FunctionTarget {
            name: "NodeSpinTryLock",
            offset: NODE_SPIN_TRY_LOCK_RVA,
            prologue: NODE_SPIN_TRY_LOCK_PROLOGUE,
            replacement: recomp_node_spin_try_lock as *const () as usize,
        },
        FunctionTarget {
            name: "MpmcPriorityPop",
            offset: MPMC_PRIORITY_POP_RVA,
            prologue: MPMC_PRIORITY_POP_PROLOGUE,
            replacement: recomp_mpmc_priority_pop as *const () as usize,
        },
        FunctionTarget {
            name: "MpmcDrainQueue",
            offset: MPMC_DRAIN_QUEUE_RVA,
            prologue: MPMC_DRAIN_QUEUE_PROLOGUE,
            replacement: recomp_mpmc_drain_queue as *const () as usize,
        },
        FunctionTarget {
            name: "MarkStreamingBit",
            offset: MARK_STREAMING_BIT_RVA,
            prologue: MARK_STREAMING_BIT_PROLOGUE,
            replacement: recomp_mark_streaming_bit as *const () as usize,
        },
        FunctionTarget {
            name: "MarkStreamingBitRaw",
            offset: MARK_STREAMING_RAW_RVA,
            prologue: MARK_STREAMING_RAW_PROLOGUE,
            replacement: recomp_mark_streaming_bit_raw as *const () as usize,
        },
    ]
}

type InitTlsTidFn = unsafe extern "win64" fn() -> u32;
type CritSectionWaitFn = unsafe extern "win64" fn(*mut u8, u32, u64) -> u8;

#[inline(always)]
pub(crate) unsafe fn try_current_title_tls_block() -> Option<*mut u8> {
    let index = super::title_tls_index()? as usize;
    #[cfg(all(windows, target_arch = "x86_64"))]
    {
        let tls_array: *const *mut u8;
        unsafe {
            core::arch::asm!(
                "mov {}, gs:[0x58]",
                out(reg) tls_array,
                options(nostack, readonly, preserves_flags),
            );
            if tls_array.is_null() {
                return None;
            }
            let block = *tls_array.add(index);
            (!block.is_null()).then_some(block)
        }
    }
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    {
        let _ = index;
        None
    }
}

#[inline(always)]
pub(crate) unsafe fn current_title_tls_block() -> *mut u8 {
    let index = super::resolved_tls_index_unchecked();
    #[cfg(all(windows, target_arch = "x86_64"))]
    {
        let tls_array: *const *mut u8;
        // SAFETY: Windows x64 TEB `gs:[0x58]` holds `ThreadLocalStoragePointer`.
        unsafe {
            core::arch::asm!(
                "mov {}, gs:[0x58]",
                out(reg) tls_array,
                options(nostack, readonly, preserves_flags),
            );
            *tls_array.add(index)
        }
    }
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    {
        let _ = index;
        std::ptr::null_mut()
    }
}

#[inline(always)]
unsafe fn critical_section_lock_inner(
    lock: *mut u8,
    tid_slot: *mut u32,
    init_tid: InitTlsTidFn,
    slow_wait: CritSectionWaitFn,
) {
    // SAFETY: caller ensures `lock` and `tid_slot` are valid for the title.
    let mut spin_budget = unsafe { (lock.add(0x1c) as *const u32).read() }.min(1024);
    let state_atomic = unsafe { &*(lock as *const AtomicU64) };
    let mut state = state_atomic.load(Relaxed);

    let mut tid = unsafe { tid_slot.read() };
    if tid == u32::MAX {
        tid = unsafe { init_tid() };
        unsafe { tid_slot.write(tid) };
    }

    if (state >> 32) as u32 == tid {
        let depth = unsafe { lock.add(0x10) as *mut u32 };
        unsafe { depth.write(depth.read().wrapping_add(1)) };
        return;
    }

    let desired = ((tid as u64) << 32) | 1;

    if spin_budget != 0 {
        loop {
            if state == UNLOCKED_STATE
                && state_atomic
                    .compare_exchange_weak(UNLOCKED_STATE, desired, Acquire, Relaxed)
                    .is_ok()
            {
                unsafe { (lock.add(0x10) as *mut u32).write(1) };
                return;
            }
            core::hint::spin_loop();
            spin_budget -= 1;
            if spin_budget == 0 {
                break;
            }
            state = state_atomic.load(Relaxed);
        }
        state = state_atomic.load(Relaxed);
    }

    loop {
        if state == UNLOCKED_STATE {
            match state_atomic.compare_exchange(UNLOCKED_STATE, desired, Acquire, Relaxed) {
                Ok(_) => {
                    unsafe { (lock.add(0x10) as *mut u32).write(1) };
                    return;
                }
                Err(actual) => {
                    state = actual;
                    continue;
                }
            }
        }
        if unsafe { slow_wait(lock, tid, state) } != 0 {
            return;
        }
        state = state_atomic.load(Relaxed);
    }
}

pub extern "win64" fn recomp_critical_section_lock(lock: *mut u8) {
    // SAFETY: globals and `title_tls_index` initialized once at install before any title thread runs.
    unsafe {
        let tls = current_title_tls_block();
        let tid_slot = tls.add(TLS_TID_OFFSET) as *mut u32;
        let init_tid: InitTlsTidFn = std::mem::transmute(INIT_TLS_TID_ADDR.load(Relaxed));
        let slow_wait: CritSectionWaitFn = std::mem::transmute(CRIT_SECTION_WAIT_ADDR.load(Relaxed));
        critical_section_lock_inner(lock, tid_slot, init_tid, slow_wait);
    }
}

#[inline(always)]
unsafe fn critical_section_lock_fast_inner(
    lock: *mut u8,
    tid_slot: *mut u32,
    init_tid: InitTlsTidFn,
    slow_wait: CritSectionWaitFn,
) {
    let state_atomic = unsafe { &*(lock as *const AtomicU64) };
    let mut state = state_atomic.load(Relaxed);
    if state == 0 {
        return;
    }

    let mut tid = unsafe { tid_slot.read() };
    if tid == u32::MAX {
        tid = unsafe { init_tid() };
        unsafe { tid_slot.write(tid) };
    }

    if (state >> 32) as u32 == tid {
        let depth = unsafe { lock.add(0x10) as *mut u32 };
        unsafe { depth.write(depth.read().wrapping_add(1)) };
        return;
    }

    let desired = ((tid as u64) << 32) | 1;
    for _ in 0..16 {
        if state == UNLOCKED_STATE
            && state_atomic
                .compare_exchange_weak(UNLOCKED_STATE, desired, Acquire, Relaxed)
                .is_ok()
        {
            unsafe { (lock.add(0x10) as *mut u32).write(1) };
            return;
        }
        core::hint::spin_loop();
        state = state_atomic.load(Relaxed);
    }

    loop {
        if state == UNLOCKED_STATE {
            match state_atomic.compare_exchange(UNLOCKED_STATE, desired, Acquire, Relaxed) {
                Ok(_) => {
                    unsafe { (lock.add(0x10) as *mut u32).write(1) };
                    return;
                }
                Err(actual) => {
                    state = actual;
                    continue;
                }
            }
        }
        if unsafe { slow_wait(lock, tid, state) } != 0 {
            return;
        }
        state = state_atomic.load(Relaxed);
    }
}

pub extern "win64" fn recomp_critical_section_lock_fast(lock: *mut u8) {
    // SAFETY: globals and `title_tls_index` initialized once at install before any title thread runs.
    unsafe {
        let tls = current_title_tls_block();
        let tid_slot = tls.add(TLS_TID_OFFSET) as *mut u32;
        let init_tid: InitTlsTidFn = std::mem::transmute(INIT_TLS_TID_ADDR.load(Relaxed));
        let slow_wait: CritSectionWaitFn = std::mem::transmute(CRIT_SECTION_WAIT_ADDR.load(Relaxed));
        critical_section_lock_fast_inner(lock, tid_slot, init_tid, slow_wait);
    }
}

#[inline(always)]
unsafe fn mark_streaming_bit_raw_inner(mgr: *const u8, id: u32) {
    let idx = id & 0x0fff_ffff;
    // SAFETY: `mgr` points to the title's initialized streaming residency table.
    unsafe {
        if idx == 0x0fff_ffff {
            let base = (mgr.add(0x7678) as *const *const u8).read();
            let slot = &*(base.add(0x10_4948) as *const AtomicU32);
            if (slot.load(Relaxed) & 0x4000) == 0 {
                slot.fetch_or(0x4000, Relaxed);
            }
            return;
        }

        let prod = (idx as u64).wrapping_mul(0x1049_49cd);
        let q = (prod >> 37) as u32;
        let word_idx = (prod >> 42) as usize;
        let rem = idx.wrapping_sub(q.wrapping_mul(503)) as usize;
        let bit_mask = 1u32 << (q & 31);

        let table_ptr = (mgr.add(rem * 160 + 0x58) as *const *const AtomicU32).read();
        let slot = &*table_ptr.add(word_idx);
        if (slot.load(Relaxed) & bit_mask) == 0 {
            slot.fetch_or(bit_mask, Relaxed);
        }
    }
}

pub extern "win64" fn recomp_mark_streaming_bit(base_id: u32, packed: u32) {
    // SAFETY: `STREAMING_MGR_SLOT` points to `[image_base + 0x764b240]`.
    unsafe {
        let mgr_slot = STREAMING_MGR_SLOT.load(Relaxed) as *const *const u8;
        let mgr = mgr_slot.read();
        let low = packed & 0x003f_ffff;
        let delta = if low == 0x003f_ffff { u32::MAX } else { low };
        let id = delta.wrapping_add(base_id);
        mark_streaming_bit_raw_inner(mgr, id);
    }
}

pub extern "win64" fn recomp_mark_streaming_bit_raw(mgr: *const u8, id: u32) {
    unsafe { mark_streaming_bit_raw_inner(mgr, id) };
}

pub extern "win64" fn recomp_node_spin_try_lock(mgr: *mut u8, idx: u32) -> u8 {
    unsafe {
        let table = (mgr.add(0x40) as *const *const *mut u8).read();
        let node = *table.add(idx as usize);
        if node.add(0xe0).read() != 3 {
            return 0;
        }
        let lock_word = &*(node.add(0xf0) as *const AtomicU32);
        if lock_word.load(Relaxed) != 0 {
            return 0;
        }
        if lock_word.compare_exchange(0, 1, Acquire, Relaxed).is_err() {
            return 0;
        }
        let ref_word = &*(mgr.add(0xb0) as *const AtomicU32);
        let old = ref_word.fetch_add(1, AcqRel);
        if old.wrapping_sub(1) >= 0xffff_fffe {
            ref_word.fetch_sub(1, AcqRel);
            let _ = lock_word.compare_exchange(1, 0, Release, Relaxed);
            return 0;
        }
        1
    }
}

pub extern "win64" fn recomp_node_spin_lock(mgr: *mut u8, idx: u32) {
    while recomp_node_spin_try_lock(mgr, idx) == 0 {
        core::hint::spin_loop();
    }
}

const MPMC_RING_STRIDE: usize = 0x6008;
const MPMC_RING_MASK: u32 = 0x7ff;
const MPMC_RING_CAP: u32 = 0x800;

pub extern "win64" fn recomp_mpmc_priority_pop(pool: *const u8) -> usize {
    unsafe {
        let top_prio = (pool.add(0x18) as *const i32).read();
        if top_prio < 0 {
            return 0;
        }
        let mut prio = top_prio as isize;
        let base = (pool.add(0x08) as *const *mut u8).read();
        while prio >= 0 {
            let ring = base.add((prio as usize) * MPMC_RING_STRIDE);
            let head = (&*(ring as *const AtomicU32)).load(Relaxed);
            let tail_atomic = &*(ring.add(0x04) as *const AtomicU32);
            let mut tail = tail_atomic.load(Relaxed);
            if head != tail {
                loop {
                    let slot_idx = (tail & MPMC_RING_MASK) as usize;
                    let seq_atomic = &*(ring.add(0x08 + slot_idx * 4) as *const AtomicU32);
                    let seq = seq_atomic.load(Acquire);
                    let diff = seq.wrapping_sub(tail.wrapping_add(1)) as i32;
                    if diff == 0 {
                        match tail_atomic.compare_exchange_weak(
                            tail,
                            tail.wrapping_add(1),
                            Relaxed,
                            Relaxed,
                        ) {
                            Ok(_) => {
                                let val = (ring.add(0x2008 + slot_idx * 8) as *const usize).read();
                                seq_atomic.store(tail.wrapping_add(MPMC_RING_CAP), Release);
                                if val != 0 {
                                    return val;
                                }
                                break;
                            }
                            Err(actual) => {
                                core::hint::spin_loop();
                                tail = actual;
                            }
                        }
                    } else if diff > 0 {
                        core::hint::spin_loop();
                        tail = tail_atomic.load(Relaxed);
                    } else {
                        break;
                    }
                }
            }
            prio -= 1;
        }
        0
    }
}

type DrainItemFn = unsafe extern "win64" fn(*mut u8);

#[inline(always)]
unsafe fn mpmc_drain_queue_inner(q: *mut u8, handle_item: DrainItemFn) {
    unsafe {
        *q.add(0x11) = 1;
        let tail_atomic = &*(q.add(0x2c) as *const AtomicU32);
        let head_atomic = &*(q.add(0x30) as *const AtomicU32);
        if tail_atomic.load(Relaxed) == head_atomic.load(Relaxed) {
            return;
        }
        let cap = (q.add(0x28) as *const u32).read();
        let mask = cap.wrapping_sub(1);
        let seq_base = *(q.add(0x38) as *const *const AtomicU32);
        let val_base = *(q.add(0x40) as *const *const *mut u8);
        while tail_atomic.load(Relaxed) != head_atomic.load(Relaxed) {
            loop {
                let tail = tail_atomic.load(Relaxed);
                let slot = (tail & mask) as usize;
                let seq_atomic = &*seq_base.add(slot);
                let seq = seq_atomic.load(Acquire);
                let next = tail.wrapping_add(1);
                if seq == next {
                    if tail_atomic
                        .compare_exchange_weak(tail, next, Relaxed, Relaxed)
                        .is_ok()
                    {
                        let item = *val_base.add(slot);
                        seq_atomic.store(tail.wrapping_add(cap), Release);
                        if (*item.add(0x1c6)).wrapping_sub(1) <= 2 {
                            handle_item(item);
                        }
                        break;
                    }
                } else if next > seq {
                    break;
                }
            }
        }
    }
}

pub extern "win64" fn recomp_mpmc_drain_queue(q: *mut u8) {
    let base = IMAGE_BASE.load(Relaxed);
    unsafe {
        let handle_item: DrainItemFn = std::mem::transmute(base + MPMC_DRAIN_ITEM_RVA);
        mpmc_drain_queue_inner(q, handle_item);
    }
}

#[inline]
pub(crate) unsafe fn title_critical_section_lock(base: usize, lock: *mut u8) {
    let acquire: unsafe extern "win64" fn(*mut u8) = unsafe { std::mem::transmute(base + CRIT_SECTION_LOCK_RVA) };
    unsafe { acquire(lock) }
}

pub extern "win64" fn recomp_critical_section_unlock(lock: *mut u8) {
    let base = IMAGE_BASE.load(Relaxed);
    type CritSectionWakeFn = unsafe extern "win64" fn(*mut u8);
    unsafe {
        let depth_ptr = lock.add(0x10) as *mut u32;
        let next_depth = depth_ptr.read().wrapping_sub(1);
        depth_ptr.write(next_depth);
        if next_depth != 0 {
            return;
        }
        let state_atomic = &*(lock as *const AtomicU64);
        let mut state = state_atomic.load(Relaxed);
        loop {
            let desired = UNLOCKED_STATE | u64::from((state as u32).wrapping_sub(1));
            match state_atomic.compare_exchange_weak(state, desired, Release, Relaxed) {
                Ok(_) => break,
                Err(actual) => {
                    state = actual;
                    core::hint::spin_loop();
                }
            }
        }
        if (state as u32) & 0xffff_fffe != 0 {
            let wake: CritSectionWakeFn = std::mem::transmute(base + CRIT_SECTION_WAKE_RVA);
            wake(lock);
        }
    }
}

#[cfg(windows)]
pub(crate) unsafe fn apply(
    base: usize,
    size: usize,
    tls_verified: bool,
    pool: &mut super::DetourPool,
) -> usize {
    IMAGE_BASE.store(base, Relaxed);
    INIT_TLS_TID_ADDR.store(base + INIT_TLS_TID_RVA, Relaxed);
    CRIT_SECTION_WAIT_ADDR.store(base + CRIT_SECTION_WAIT_RVA, Relaxed);
    STREAMING_MGR_SLOT.store(base + STREAMING_MGR_PTR_RVA, Relaxed);

    let mut replaced = 0usize;
    for t in &targets() {
        if matches!(t.offset, CRIT_SECTION_LOCK_RVA | CRIT_SECTION_LOCK_FAST_RVA) && !tls_verified {
            tracing::warn!(func = t.name, offset = format_args!("{:#x}", t.offset), "larp-recomp [sync]: title TLS slot index not verified, skipped");
            continue;
        }
        // SAFETY: delegated to caller of `apply`.
        match unsafe { super::install_detour(base, size, pool, t) } {
            RecompStatus::Done => replaced += 1,
            RecompStatus::Differs => {
                tracing::warn!(func = t.name, offset = format_args!("{:#x}", t.offset), "larp-recomp [sync]: prologue differs, skipped");
            }
            RecompStatus::Failed(why) => {
                tracing::warn!(func = t.name, offset = format_args!("{:#x}", t.offset), why, "larp-recomp [sync]: detour install failed");
            }
        }
    }
    replaced
}
