//! The first `SetPipelineState` of a pipeline, one thread at a time.
//!
//! The title records its lists on several threads, and two of them can bind a
//! new pipeline for the first time at the same moment. D3D12 allows it, but
//! NVIDIA's driver has been seen to end the process on it: two threads at the
//! same instruction, on the same object of the driver, reading through a null
//! pointer. A first bind is made under a lock; whoever binds the same
//! pipeline meanwhile waits for it, and every later bind costs one load.
//! `LARP_FIRST_BIND_LOCK=0` turns it off.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

/// Whether a first bind of the pipeline has returned.
#[derive(Default)]
pub(crate) struct FirstBind(AtomicBool);

/// Shared by the pipelines, by address: first binds of different ones mostly
/// still run side by side.
static LOCKS: [Mutex<()>; 64] = [const { Mutex::new(()) }; 64];

fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::switch_on("LARP_FIRST_BIND_LOCK"))
}

/// Which lock the pipeline at `address` takes; its low bits are alignment.
fn lock_of(address: usize) -> usize {
    ((address as u64 >> 4).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 58) as usize
}

impl FirstBind {
    /// Runs `bind` for the pipeline whose host object lies at `address`.
    #[inline]
    pub(crate) fn run(&self, address: usize, bind: impl FnOnce()) {
        if self.0.load(Ordering::Acquire) {
            return bind();
        }
        self.first(address, bind);
    }

    #[cold]
    #[inline(never)]
    fn first(&self, address: usize, bind: impl FnOnce()) {
        let _one = on().then(|| LOCKS[lock_of(address)].lock().unwrap_or_else(|e| e.into_inner()));
        bind();
        self.0.store(true, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_bind_runs_and_only_the_first_is_marked() {
        let (one, mut binds) = (FirstBind::default(), 0);
        for _ in 0..3 {
            one.run(0x1000, || binds += 1);
            assert!(one.0.load(Ordering::Acquire));
        }
        assert_eq!(binds, 3);
    }

    #[test]
    fn neighbouring_pipelines_take_different_locks() {
        let used: std::collections::HashSet<_> = (0..256).map(|n| lock_of(0x1_2340_0000 + n * 0x100)).collect();
        assert!(used.len() > LOCKS.len() / 2 && used.iter().all(|&n| n < LOCKS.len()));
    }
}
