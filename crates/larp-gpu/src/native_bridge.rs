//! Hybrid Native D3D12 renderer bridge contract and Option-2 batch dispatch.
//!
//! Houses runtime feature gating, per-batch decipher bitmask dispatch
//! (`LARP_NATIVE_DECIPHER_MASK`), memory-governor mode selection
//! (`LARP_MEMORY_GOVERNOR=watch|active|off`), and lightweight bridge-vs-native
//! telemetry counters without growing `host.rs`.
//!
//! When the native backend is disabled or cannot initialize (missing SM 6.6 /
//! ReBAR / `render.pack`), callers fall back automatically to the Classic
//! translation path.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Memory governor operating mode (`LARP_MEMORY_GOVERNOR`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GovernorMode {
    /// Read VRAM/WDDM residency counters for logs/advice without trimming.
    Watch,
    /// Actively trim burst/cache budgets under pressure.
    Active,
    /// Disable governor sampling completely.
    Off,
}

impl GovernorMode {
    /// Parses `LARP_MEMORY_GOVERNOR`, defaulting to [`GovernorMode::Watch`]
    /// to avoid premature aggressive VRAM trims and staging queue stalls.
    pub fn parse(raw: Option<&str>) -> Self {
        match raw.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
            Some("0" | "off" | "false" | "no") => Self::Off,
            Some("1" | "on" | "active" | "trim") => Self::Active,
            _ => Self::Watch,
        }
    }
}

/// Cadence mode for bounced-light probe updates (`LARP_BOUNCED_LIGHT_UPDATES`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BouncedLightCadence {
    Full,
    InTurns,
    BesideFrame,
}

impl BouncedLightCadence {
    pub fn parse(raw: Option<&str>) -> Self {
        match raw.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
            Some("in_turns" | "turns" | "alternating") => Self::InTurns,
            Some("beside_frame" | "async") => Self::BesideFrame,
            _ => Self::Full,
        }
    }
}

/// Option-2 decipher batch bits for `LARP_NATIVE_DECIPHER_MASK`.
pub mod batch {
    /// Batch 1A: hottest draw, constant-bind, and descriptor-bind entries.
    pub const DRAW_BIND_1A: u64 = 1 << 0;
    /// Batch 1B: render-state, viewport, and RT/DSV binding entries.
    pub const STATE_RT_1B: u64 = 1 << 1;
    /// Batch 2A: copy, resolve, clear, and barrier/fence entries.
    pub const COPY_BARRIER_2A: u64 = 1 << 2;
    /// Batch 2B: geometry/BVH/RT and compute dispatch entries.
    pub const RT_COMPUTE_2B: u64 = 1 << 3;
}

fn env_default_off(name: &str) -> bool {
    matches!(
        std::env::var(name)
            .ok()
            .map(|v| v.trim().to_ascii_lowercase())
            .as_deref(),
        Some("1" | "on" | "true" | "yes")
    )
}

fn env_default_on(name: &str) -> bool {
    !matches!(
        std::env::var(name)
            .ok()
            .map(|v| v.trim().to_ascii_lowercase())
            .as_deref(),
        Some("0" | "off" | "false" | "no")
    )
}

/// Returns whether the experimental Native PC renderer is requested (`LARP_NATIVE_RENDERER`, default OFF).
pub fn native_requested() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| env_default_off("LARP_NATIVE_RENDERER"))
}

/// Parses `LARP_NATIVE_DECIPHER_MASK` as hex (`0x...`) or decimal bitmask.
pub fn parse_decipher_mask(raw: Option<&str>) -> u64 {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return 0;
    };
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).unwrap_or(0)
    } else {
        s.parse::<u64>().unwrap_or(0)
    }
}

/// Returns the active Option-2 decipher bitmask (`LARP_NATIVE_DECIPHER_MASK`, default `0`).
pub fn decipher_mask() -> u64 {
    static MASK: OnceLock<u64> = OnceLock::new();
    *MASK.get_or_init(|| parse_decipher_mask(std::env::var("LARP_NATIVE_DECIPHER_MASK").ok().as_deref()))
}

/// Returns whether a specific Option-2 decipher batch bit is enabled.
#[inline]
pub fn batch_enabled(bit: u64) -> bool {
    decipher_mask() & bit != 0
}

/// Returns the configured memory governor mode (`LARP_MEMORY_GOVERNOR`, default `watch`).
pub fn governor_mode() -> GovernorMode {
    static MODE: OnceLock<GovernorMode> = OnceLock::new();
    *MODE.get_or_init(|| GovernorMode::parse(std::env::var("LARP_MEMORY_GOVERNOR").ok().as_deref()))
}

/// Returns whether opt-in `LARP_LEAN_POST` is enabled (default OFF).
pub fn lean_post() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| env_default_off("LARP_LEAN_POST"))
}

/// Returns whether opt-in `LARP_LEAN_WATER` is enabled (default OFF).
pub fn lean_water() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| env_default_off("LARP_LEAN_WATER"))
}

/// Returns the bounced-light update cadence (`LARP_BOUNCED_LIGHT_UPDATES`, default `full`).
pub fn bounced_light_cadence() -> BouncedLightCadence {
    static MODE: OnceLock<BouncedLightCadence> = OnceLock::new();
    *MODE.get_or_init(|| {
        BouncedLightCadence::parse(std::env::var("LARP_BOUNCED_LIGHT_UPDATES").ok().as_deref())
    })
}

/// Returns whether Agility 1.620 batched async copies are allowed (`LARP_BATCHED_ASYNC_COPY`, default ON).
pub fn batched_async_copy() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| env_default_on("LARP_BATCHED_ASYNC_COPY"))
}

/// Returns whether transient RT/UAV discard-zero pruning is allowed (`LARP_DISCARD_ZERO`, default ON).
pub fn discard_zero() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| env_default_on("LARP_DISCARD_ZERO"))
}

/// Lightweight per-frame counters comparing native vs bridged fallback calls.
#[derive(Default)]
pub struct BridgeTelemetry {
    native_calls: AtomicU64,
    bridge_calls: AtomicU64,
}

impl BridgeTelemetry {
    pub const fn new() -> Self {
        Self {
            native_calls: AtomicU64::new(0),
            bridge_calls: AtomicU64::new(0),
        }
    }

    #[inline]
    pub fn record_native(&self) {
        self.native_calls.fetch_add(1, Relaxed);
    }

    #[inline]
    pub fn record_bridge(&self) {
        self.bridge_calls.fetch_add(1, Relaxed);
    }

    pub fn take(&self) -> (u64, u64) {
        (
            self.native_calls.swap(0, Relaxed),
            self.bridge_calls.swap(0, Relaxed),
        )
    }
}

/// Shared runtime telemetry instance for optional diagnostics reporting.
pub static TELEMETRY: BridgeTelemetry = BridgeTelemetry::new();

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn governor_mode_defaults_to_watch() {
        assert_eq!(GovernorMode::parse(None), GovernorMode::Watch);
        assert_eq!(GovernorMode::parse(Some("watch")), GovernorMode::Watch);
        assert_eq!(GovernorMode::parse(Some("active")), GovernorMode::Active);
        assert_eq!(GovernorMode::parse(Some("1")), GovernorMode::Active);
        assert_eq!(GovernorMode::parse(Some("off")), GovernorMode::Off);
        assert_eq!(GovernorMode::parse(Some("0")), GovernorMode::Off);
    }

    #[test]
    fn decipher_mask_parses_hex_and_decimal() {
        assert_eq!(parse_decipher_mask(None), 0);
        assert_eq!(parse_decipher_mask(Some("")), 0);
        assert_eq!(parse_decipher_mask(Some("0x0f")), 0x0f);
        assert_eq!(parse_decipher_mask(Some("0X3")), 3);
        assert_eq!(parse_decipher_mask(Some("5")), 5);
        assert_eq!(parse_decipher_mask(Some("bad")), 0);
    }

    #[test]
    fn bounced_light_cadence_parses_modes() {
        assert_eq!(BouncedLightCadence::parse(None), BouncedLightCadence::Full);
        assert_eq!(BouncedLightCadence::parse(Some("in_turns")), BouncedLightCadence::InTurns);
        assert_eq!(BouncedLightCadence::parse(Some("beside_frame")), BouncedLightCadence::BesideFrame);
    }

    #[test]
    fn bridge_telemetry_counts_and_resets() {
        let t = BridgeTelemetry::new();
        t.record_native();
        t.record_native();
        t.record_bridge();
        assert_eq!(t.take(), (2, 1));
        assert_eq!(t.take(), (0, 0));
    }
}
