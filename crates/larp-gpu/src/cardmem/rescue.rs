//! Synchronous reclaim-and-retry rescue for D3D12 out-of-memory errors.
//!
//! D3D12 reports memory and commit exhaustion as `E_OUTOFMEMORY`
//! (`0x8007000E`), `ERROR_NOT_ENOUGH_MEMORY` (`0x80070008`), or
//! `ERROR_COMMITMENT_LIMIT` (`0x800705AF`). When an allocation fails with one
//! of those codes, [`retry_oom`] synchronously drops unused empty heaps and
//! retries the operation once. [`patiently`] adds short `10/50/200 ms`
//! backoff retries for command-list creation that cannot afford to drop work.
//!
//! Controlled by `LARP_OOM_RESCUE=1|0` (default ON on native Windows, OFF
//! under Wine).

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Once, OnceLock};
use std::time::Duration;

use windows::core::HRESULT;

/// `E_OUTOFMEMORY`, `ERROR_NOT_ENOUGH_MEMORY` (8), and
/// `ERROR_COMMITMENT_LIMIT` (1455).
const OUT_OF_MEMORY: [i32; 3] = [
    crate::object::E_OUTOFMEMORY,
    0x8007_0008_u32 as i32,
    0x8007_05AF_u32 as i32,
];

/// Returns whether `code` indicates host memory or commit exhaustion.
pub(crate) fn out_of_memory(code: HRESULT) -> bool {
    OUT_OF_MEMORY.contains(&code.0)
}

fn switch_on(asked: Option<&str>) -> bool {
    !asked.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
}

fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = switch_on(std::env::var("LARP_OOM_RESCUE").ok().as_deref()) && !crate::host::on_wine();
        tracing::info!(
            on,
            "out-of-memory rescue: drop unused empty heaps and retry once (LARP_OOM_RESCUE)"
        );
        on
    })
}

/// Synchronously drops unused empty buffer/slab heaps and returns freed bytes.
fn free_now() -> u64 {
    let mut freed = crate::heaps::let_go_of_empty();
    freed = freed.saturating_add(crate::ownedslab::let_go_of_empty());
    crate::drivercache::trim_now();
    freed
}

/// `[rescued, still_failed]` counters.
static COUNT: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Runs `op`; if it fails with an OOM/commit HRESULT, drops unused empty heaps
/// and retries `op` once. Callers must not hold `crate::heaps` or
/// `crate::ownedslab` locks.
pub(crate) fn retry_oom<T, F: FnMut() -> windows::core::Result<T>>(
    op: F,
) -> windows::core::Result<T> {
    let (made, freed) = try_twice(
        enabled(),
        |e: &windows::core::Error| out_of_memory(e.code()),
        free_now,
        op,
    );
    if let Some(freed) = freed {
        let failed = made.is_err();
        let n = COUNT[usize::from(failed)].fetch_add(1, Relaxed) + 1;
        static SAID: [Once; 2] = [const { Once::new() }; 2];
        SAID[usize::from(failed)].call_once(|| {
            tracing::warn!(
                freed_mb = freed >> 20,
                recovered = !failed,
                "out-of-memory rescue: dropped unused empty heaps and retried once (logged once per outcome)"
            );
        });
        tracing::debug!(
            freed_mb = freed >> 20,
            recovered = !failed,
            n,
            "out-of-memory rescue attempt"
        );
    }
    made
}

/// Retries `op` with `10 / 50 / 200 ms` backoff while it fails with an OOM
/// HRESULT, releasing empty heaps before sleeping.
#[allow(dead_code)]
pub(crate) fn patiently<T, F: FnMut() -> windows::core::Result<T>>(
    op: F,
) -> windows::core::Result<T> {
    ask_over(
        |e: &windows::core::Error| out_of_memory(e.code()),
        |d| {
            if enabled() {
                let _ = free_now();
            }
            std::thread::sleep(d);
        },
        op,
    )
}

fn ask_over<T, E>(
    short: impl Fn(&E) -> bool,
    mut sleep: impl FnMut(Duration),
    mut op: impl FnMut() -> Result<T, E>,
) -> Result<T, E> {
    let mut made = op();
    for ms in [10, 50, 200] {
        if !made.as_ref().is_err_and(&short) {
            break;
        }
        sleep(Duration::from_millis(ms));
        made = op();
    }
    made
}

fn try_twice<T, E>(
    on: bool,
    short: impl Fn(&E) -> bool,
    free: impl FnOnce() -> u64,
    mut op: impl FnMut() -> Result<T, E>,
) -> (Result<T, E>, Option<u64>) {
    match op() {
        Err(e) if on && short(&e) => {
            let freed = free();
            (op(), Some(freed))
        }
        made => (made, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn maker(
        answers: Vec<Result<u32, i32>>,
    ) -> (impl FnMut() -> Result<u32, i32>, std::rc::Rc<std::cell::Cell<u32>>) {
        let calls = std::rc::Rc::new(std::cell::Cell::new(0));
        let seen = calls.clone();
        let mut answers = answers.into_iter();
        (
            move || {
                seen.set(seen.get() + 1);
                answers.next().expect("called more times than expected")
            },
            calls,
        )
    }

    const SHORT: i32 = 1;
    const OTHER: i32 = 2;
    fn short(e: &i32) -> bool {
        *e == SHORT
    }

    #[test]
    fn oom_refusal_frees_and_retries_once() {
        let freed = std::cell::Cell::new(0);
        let (op, calls) = maker(vec![Err(SHORT), Ok(7)]);
        let made = try_twice(
            true,
            short,
            || {
                freed.set(freed.get() + 1);
                64 << 20
            },
            op,
        );
        assert_eq!(made, (Ok(7), Some(64 << 20)));
        assert_eq!((calls.get(), freed.get()), (2, 1));

        let (op, calls) = maker(vec![Err(SHORT), Err(SHORT)]);
        assert_eq!(try_twice(true, short, || 0, op), (Err(SHORT), Some(0)));
        assert_eq!(calls.get(), 2);
    }

    #[test]
    fn non_oom_and_disabled_skip_retry() {
        let free = || -> u64 { panic!("must not reclaim") };
        let (op, calls) = maker(vec![Ok(1)]);
        assert_eq!(try_twice(true, short, free, op), (Ok(1), None));
        assert_eq!(calls.get(), 1);

        let (op, calls) = maker(vec![Err(OTHER)]);
        assert_eq!(try_twice(true, short, free, op), (Err(OTHER), None));
        assert_eq!(calls.get(), 1);

        let (op, calls) = maker(vec![Err(SHORT)]);
        assert_eq!(try_twice(false, short, free, op), (Err(SHORT), None));
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn patient_retry_uses_10_50_200_backoff() {
        let ask = |answers| {
            let (op, calls) = maker(answers);
            let mut slept = Vec::new();
            let made = ask_over(short, |d| slept.push(d.as_millis()), op);
            (made, calls.get(), slept)
        };
        assert_eq!(ask(vec![Ok(1)]), (Ok(1), 1, vec![]));
        assert_eq!(ask(vec![Err(SHORT), Err(SHORT), Ok(3)]), (Ok(3), 3, vec![10, 50]));
        assert_eq!(ask(vec![Err(SHORT); 4]), (Err(SHORT), 4, vec![10, 50, 200]));
        assert_eq!(ask(vec![Err(SHORT), Err(OTHER)]), (Err(OTHER), 2, vec![10]));
    }

    #[test]
    fn recognizes_all_three_oom_hresults() {
        for code in [0x8007_000E_u32, 0x8007_0008, 0x8007_05AF] {
            assert!(out_of_memory(HRESULT(code as i32)), "{code:#x}");
        }
        for code in [0x8007_0057_u32, 0x887A_0005, 0x887A_0006] {
            assert!(!out_of_memory(HRESULT(code as i32)), "{code:#x}");
        }
    }

    #[test]
    fn switch_defaults_on_unless_disabled() {
        assert!(switch_on(None));
        assert!(switch_on(Some("1")));
        assert!(!switch_on(Some("0")));
        assert!(!switch_on(Some("off")));
    }
}
