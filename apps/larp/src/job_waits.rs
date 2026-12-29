//! `SysDependency` futex wake/wait replacement (`LARP_JOB_FUTEX`, default ON).
//!
//! Replaces the title's kernel-event worker sleep/wake on retail build
//! `b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93` with
//! short spin + `WaitOnAddress` / `WakeByAddressSingle`.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

use windows_sys::Win32::System::Threading::{WaitOnAddress, WakeByAddressSingle};

const RETAIL_BUILD_HASH: &str =
    "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";

const SYSDEP_WAKE_RVA: usize = 0x4DA_4240;
const SYSDEP_WAKE_ENTRY: &[u8] = &[
    0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x20, 0x8B, 0x71, 0x14, 0x48, 0x85, 0xF6,
];
const SYSDEP_SLEEP_RVA: usize = 0x221_C3B9;
const SYSDEP_SLEEP_BYTES: &[u8] = &[0x48, 0x8B, 0x4E, 0x18, 0xE8, 0x0E, 0xC1, 0xF5, 0xFD];
const EVENT_WAIT_RVA: usize = 0x17_84D0;

const SYSDEP_SPIN_ITERS: u32 = 16;
const SYSDEP_WAIT_TIMEOUT_MS: u32 = 50;

static EVENT_WAIT: AtomicUsize = AtomicUsize::new(0);
static ORIG_SYSDEP_WAKE: AtomicUsize = AtomicUsize::new(0);
static SYSDEP_FUTEX_READY: AtomicBool = AtomicBool::new(false);

#[inline]
pub(crate) fn job_futex_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        !matches!(
            std::env::var("LARP_JOB_FUTEX").ok().as_deref().map(str::trim),
            Some("0" | "false" | "off" | "no")
        )
    })
}

extern "system" fn sysdep_wake_workers(pool: usize, count: i32) {
    if !job_futex_enabled() || !SYSDEP_FUTEX_READY.load(Ordering::Acquire) || pool == 0 {
        let orig: extern "system" fn(usize, i32) =
            unsafe { std::mem::transmute(ORIG_SYSDEP_WAKE.load(Ordering::Acquire)) };
        orig(pool, count);
        return;
    }
    // SAFETY: `pool` is a live title `SysDependency` pool.
    unsafe {
        let n = ((pool + 0x14) as *const u32).read() as usize;
        if n == 0 {
            return;
        }
        let slots = (pool as *const usize).read();
        if slots == 0 {
            return;
        }
        let mut need = i64::from(count).min(n as i64);
        std::sync::atomic::fence(Ordering::SeqCst);
        for i in 0..n {
            let awake = &*((slots + i * 0x40 + 0x10) as *const AtomicU32);
            need -= i64::from(awake.load(Ordering::Acquire));
        }
        for i in 0..n {
            if need <= 0 {
                break;
            }
            let awake = &*((slots + i * 0x40 + 0x10) as *const AtomicU32);
            if awake.load(Ordering::Relaxed) == 0
                && awake
                    .compare_exchange(0, 1, Ordering::SeqCst, Ordering::Relaxed)
                    .is_ok()
            {
                WakeByAddressSingle((awake as *const AtomicU32).cast());
                need -= 1;
            }
        }
    }
}

extern "system" fn sysdep_worker_wait(slot: usize) {
    if !job_futex_enabled() {
        // SAFETY: fallback to the original kernel event wait saved at install.
        unsafe {
            let ev = ((slot + 0x18) as *const usize).read();
            let wait_fn: extern "system" fn(usize) =
                std::mem::transmute(EVENT_WAIT.load(Ordering::Relaxed));
            wait_fn(ev);
        }
        return;
    }
    // SAFETY: `slot + 0x10` is the worker's `u32` awake word.
    unsafe {
        let awake = &*((slot + 0x10) as *const AtomicU32);
        for _ in 0..SYSDEP_SPIN_ITERS {
            if awake.load(Ordering::Acquire) != 0 {
                return;
            }
            std::hint::spin_loop();
        }
        let zero: u32 = 0;
        let _ = WaitOnAddress(
            (awake as *const AtomicU32).cast(),
            (&zero as *const u32).cast(),
            4,
            SYSDEP_WAIT_TIMEOUT_MS,
        );
    }
}

fn jump_stub(prefix: &[u8], to: *const ()) -> Vec<u8> {
    let mut stub = prefix.to_vec();
    stub.extend([0xFF, 0x25, 0, 0, 0, 0]);
    stub.extend((to as u64).to_le_bytes());
    stub
}

pub(crate) fn install(hash: &str, base: usize) {
    if hash != RETAIL_BUILD_HASH || !job_futex_enabled() {
        return;
    }
    EVENT_WAIT.store(base + EVENT_WAIT_RVA, Ordering::Release);
    let stub = jump_stub(&[0x48, 0x89, 0xF1], sysdep_worker_wait as *const ());
    unsafe {
        if let Err(e) = larp_loader::detour(
            base + SYSDEP_WAKE_RVA,
            SYSDEP_WAKE_ENTRY,
            &[],
            sysdep_wake_workers as *const () as usize,
            &ORIG_SYSDEP_WAKE,
        ) {
            tracing::warn!("SysDependency futex: wake detour not placed: {e}");
            return;
        }
        if let Err(e) = larp_loader::call_stub(base + SYSDEP_SLEEP_RVA, SYSDEP_SLEEP_BYTES, &stub) {
            tracing::warn!("SysDependency futex: wait stub not placed: {e}");
            return;
        }
    }
    SYSDEP_FUTEX_READY.store(true, Ordering::Release);
    tracing::info!("SysDependency futex: installed (LARP_JOB_FUTEX=1)");
}
