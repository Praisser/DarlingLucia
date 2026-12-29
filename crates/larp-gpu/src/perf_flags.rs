//! Feature flags for post-`v1.1.2` GPU CPU-overhead fast paths.
//!
//! Verified-safe CPU fast paths default to **ON** (`0`/`off`/`false`/`no` to
//! disable), while flags pending further validation remain opt-in (**OFF** by
//! default; set `1`/`on`/`true`/`yes` to enable):
//! - `LARP_FAST_HEAP_TABLES` (default **ON**): early `(list.id(), heaps)`
//!   cache check in `draw::State::heap_buffers` and `view_shifts`.
//! - `LARP_OPT_COPY_BATCH` (default **ON**): unified `small_and_heap_send` +
//!   sorted/coalesced copy runs + `COPY_DEST` global enhanced barrier.
//! - `LARP_OPT_VIEW_MIRROR` (default **OFF**): descriptor `null_kind` skip,
//!   `strides_held` shadowing, and lock-free `is_buffer` bitset.
//! - `LARP_OPT_LIST_REUSE` (default **ON**): skip `HostList::clear()` on clean
//!   reset, guard empty `own_back()`, and batch `SPARE_STATES`/`IDLE` locks.
//! - `LARP_OPT_RELEASE_HELD` (default **ON**): non-blocking `try_lock` +
//!   `RECHECK` handoff in `queue::release_held` and bounded `larp-reaper` COM
//!   drop thread.
//! - `LARP_OPT_SKIP_UNTOUCHED_LISTS` (default **ON**): skip submitting
//!   untouched empty title command lists to `ExecuteCommandLists`.

use std::sync::OnceLock;

#[inline]
fn parse_opt_in_flag(value: Option<&std::ffi::OsStr>) -> bool {
    let Some(raw) = value.and_then(|v| v.to_str()) else {
        return false;
    };
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "1" | "on" | "true" | "yes"
    )
}

#[inline]
pub(crate) fn parse_default_on_flag(value: Option<&std::ffi::OsStr>) -> bool {
    let Some(raw) = value.and_then(|v| v.to_str()) else {
        return true;
    };
    !matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "0" | "off" | "false" | "no"
    )
}

#[inline]
pub(crate) fn env_bool(cell: &OnceLock<bool>, var: &str, label: &str) -> bool {
    *cell.get_or_init(|| {
        let on = parse_opt_in_flag(std::env::var_os(var).as_deref());
        tracing::info!(on, "perf: {label} ({var})");
        on
    })
}

#[inline]
fn env_bool_default_on(cell: &OnceLock<bool>, var: &str, label: &str) -> bool {
    *cell.get_or_init(|| {
        let on = parse_default_on_flag(std::env::var_os(var).as_deref());
        tracing::info!(on, "perf: {label} ({var})");
        on
    })
}

/// Default ON (`LARP_FAST_HEAP_TABLES=0|off|false` to disable): early
/// `(list.id(), heaps)` cache check in `draw::State::heap_buffers` and
/// `view_shifts`. Default: ON.
#[inline]
pub(crate) fn fast_heap_tables() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool_default_on(&ON, "LARP_FAST_HEAP_TABLES", "fast heap table cache")
}

/// Default ON (`LARP_OPT_COPY_BATCH=0|off|false` to disable): unified
/// copy-upload batching and coalescing with `COPY_DEST` enhanced barrier.
/// Default: ON.
#[inline]
pub(crate) fn opt_copy_batch() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool_default_on(&ON, "LARP_OPT_COPY_BATCH", "copy-upload batching & coalescing")
}

/// Opt-in (`LARP_OPT_VIEW_MIRROR=1`): descriptor `null_kind` skip, WC
/// `strides_held` shadowing, and `is_buffer` bitset. Default: OFF.
#[inline]
pub(crate) fn opt_view_mirror() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_OPT_VIEW_MIRROR", "descriptor view mirror fast path")
}

/// Default ON (`LARP_OPT_LIST_REUSE=0|off|false` to disable): command-list
/// reset/recycle fast path. Default: ON.
#[inline]
pub(crate) fn opt_list_reuse() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool_default_on(&ON, "LARP_OPT_LIST_REUSE", "command-list reset/recycle fast path")
}

/// Default ON (`LARP_OPT_RELEASE_HELD=0|off|false` to disable): non-blocking
/// `release_held` + bounded `larp-reaper` COM drop thread. Default: ON.
#[inline]
pub(crate) fn opt_release_held() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool_default_on(
        &ON,
        "LARP_OPT_RELEASE_HELD",
        "non-blocking release_held + bounded COM reaper",
    )
}

/// Default ON (`LARP_OPT_SWEEP_IDLE=0|off|false` to disable): the
/// once-a-second sweep lets go only of pooled objects nothing needed for
/// seconds (`crate::idlepool`), instead of all that are free at that moment
/// when physical RAM is low. Default: ON.
#[inline]
pub(crate) fn opt_sweep_idle() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool_default_on(&ON, "LARP_OPT_SWEEP_IDLE", "sweep keeps pooled objects in use")
}

/// Default ON (`LARP_OPT_POOL_BURST=0|off|false` to disable): raise the
/// lowered stream pool budget for a short time when it is full and the card
/// has room, instead of refusing the title's loads. Default: ON.
#[inline]
pub(crate) fn opt_pool_burst() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool_default_on(&ON, "LARP_OPT_POOL_BURST", "short raise of a full stream pool")
}

/// Whether to install the title's native fence wait detour on supported builds
/// (default on; `LARP_OPT_FENCE_WAIT=0|off|false` skips it).
pub fn opt_fence_wait() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool_default_on(&ON, "LARP_OPT_FENCE_WAIT", "title fence wait")
}

/// Default ON (`LARP_OPT_SKIP_UNTOUCHED_LISTS=0|off|false` to disable):
/// skip submitting untouched empty title command lists to
/// `ExecuteCommandLists`. Default: ON.
#[inline]
pub(crate) fn opt_skip_untouched_lists() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool_default_on(
        &ON,
        "LARP_OPT_SKIP_UNTOUCHED_LISTS",
        "skip submitting untouched title command lists",
    )
}

/// Default ON (`LARP_PIPELINE_READY_FAST=0|off|false` to disable): lock-free
/// ready fast-path check in `pipeline::make::ready`. Default: ON.
#[inline]
pub(crate) fn pipeline_ready_fast() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool_default_on(
        &ON,
        "LARP_PIPELINE_READY_FAST",
        "lock-free pipeline ready fast path",
    )
}

#[cfg(test)]
mod tests {
    use super::{parse_default_on_flag, parse_opt_in_flag};
    use std::ffi::OsStr;

    #[test]
    fn experimental_fast_paths_default_off_unless_explicitly_opted_in() {
        assert!(!parse_opt_in_flag(None));
        assert!(!parse_opt_in_flag(Some(OsStr::new(""))));
        assert!(!parse_opt_in_flag(Some(OsStr::new("0"))));
        assert!(!parse_opt_in_flag(Some(OsStr::new("off"))));
        assert!(!parse_opt_in_flag(Some(OsStr::new("false"))));
        assert!(parse_opt_in_flag(Some(OsStr::new("1"))));
        assert!(parse_opt_in_flag(Some(OsStr::new("on"))));
        assert!(parse_opt_in_flag(Some(OsStr::new("TRUE"))));
        assert!(parse_opt_in_flag(Some(OsStr::new(" yes "))));
    }

    #[test]
    fn default_on_flags_respect_zero_and_false_kill_switches() {
        assert!(parse_default_on_flag(None));
        assert!(parse_default_on_flag(Some(OsStr::new(""))));
        assert!(parse_default_on_flag(Some(OsStr::new("1"))));
        assert!(parse_default_on_flag(Some(OsStr::new("on"))));
        assert!(parse_default_on_flag(Some(OsStr::new("true"))));
        assert!(!parse_default_on_flag(Some(OsStr::new("0"))));
        assert!(!parse_default_on_flag(Some(OsStr::new(" 0 "))));
        assert!(!parse_default_on_flag(Some(OsStr::new("off"))));
        assert!(!parse_default_on_flag(Some(OsStr::new("OFF"))));
        assert!(!parse_default_on_flag(Some(OsStr::new("false"))));
        assert!(!parse_default_on_flag(Some(OsStr::new("False"))));
        assert!(!parse_default_on_flag(Some(OsStr::new("no"))));
    }

    #[test]
    fn verified_safe_flags_default_on_while_cautious_flags_default_off() {
        // Only check unset defaults when not overridden in the test process environment.
        if std::env::var_os("LARP_FAST_HEAP_TABLES").is_none() {
            assert!(super::fast_heap_tables());
        }
        if std::env::var_os("LARP_OPT_LIST_REUSE").is_none() {
            assert!(super::opt_list_reuse());
        }
        if std::env::var_os("LARP_OPT_RELEASE_HELD").is_none() {
            assert!(super::opt_release_held());
        }
        if std::env::var_os("LARP_OPT_COPY_BATCH").is_none() {
            assert!(super::opt_copy_batch());
        }
        if std::env::var_os("LARP_OPT_VIEW_MIRROR").is_none() {
            assert!(!super::opt_view_mirror());
        }
    }
}
