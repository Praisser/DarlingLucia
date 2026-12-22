//! Strictly capped FP16 export variant tracker (`LARP_FP16_CLAMP=1`).
//!
//! Adapted from Kelvaroq's `pipeline/host/fp16_exports.rs` (GPL-3.0-or-later)
//! with a hard cap of `MAX_FP16_VARIANTS_PER_SHADER = 4` derived variants per
//! pixel shader hash to prevent unbounded PSO / Commit memory bloat.

use std::collections::HashMap;
use std::sync::Mutex;

/// Maximum number of derived FP16-clamped variants permitted per pixel shader hash.
#[allow(dead_code)]
pub(crate) const MAX_FP16_VARIANTS_PER_SHADER: usize = 4;

/// Returns whether `LARP_FP16_CLAMP` is enabled (default `true`).
#[allow(dead_code)]
pub(crate) fn enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| parse_flag(std::env::var_os("LARP_FP16_CLAMP").as_deref()))
}

fn parse_flag(value: Option<&std::ffi::OsStr>) -> bool {
    let Some(raw) = value.and_then(|v| v.to_str()) else {
        return true;
    };
    !matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "0" | "off" | "false" | "no"
    )
}

#[allow(dead_code)]
#[derive(Default)]
pub(crate) struct VariantCap {
    variants: HashMap<(u64, u32), Vec<u8>>,
}

impl VariantCap {
    /// Looks up or inserts a derived FP16-clamped variant for `(hash, mask)`.
    /// Returns `None` without allocating if `hash` already has
    /// [`MAX_FP16_VARIANTS_PER_SHADER`] distinct masks.
    #[allow(dead_code)]
    pub(crate) fn get_or_insert_with(
        &mut self,
        hash: u64,
        mask: u32,
        make: impl FnOnce() -> Option<Vec<u8>>,
    ) -> Option<&[u8]> {
        if self.variants.contains_key(&(hash, mask)) {
            return self.variants.get(&(hash, mask)).map(Vec::as_slice);
        }
        let existing_for_hash = self.variants.keys().filter(|(h, _)| *h == hash).count();
        if existing_for_hash >= MAX_FP16_VARIANTS_PER_SHADER {
            return None;
        }
        let made = make()?;
        self.variants.insert((hash, mask), made);
        self.variants.get(&(hash, mask)).map(Vec::as_slice)
    }

    #[cfg(test)]
    fn count_for_hash(&self, hash: u64) -> usize {
        self.variants.keys().filter(|(h, _)| *h == hash).count()
    }
}

#[allow(dead_code)]
pub(crate) fn global_cap() -> &'static Mutex<VariantCap> {
    static CAP: std::sync::OnceLock<Mutex<VariantCap>> = std::sync::OnceLock::new();
    CAP.get_or_init(|| Mutex::new(VariantCap::default()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flag_defaults_on_and_honors_zero_kill_switch() {
        assert!(parse_flag(None));
        assert!(parse_flag(Some("1".as_ref())));
        assert!(!parse_flag(Some("0".as_ref())));
        assert!(!parse_flag(Some("off".as_ref())));
    }

    #[test]
    fn hard_cap_blocks_fifth_distinct_mask_without_allocating() {
        let mut cap = VariantCap::default();
        let hash = 0xdead_beef_cafe_babe;
        for mask in 1..=MAX_FP16_VARIANTS_PER_SHADER as u32 {
            let v = cap.get_or_insert_with(hash, mask, || Some(vec![mask as u8]));
            assert_eq!(v, Some(&[mask as u8][..]));
        }
        assert_eq!(cap.count_for_hash(hash), MAX_FP16_VARIANTS_PER_SHADER);

        // Existing mask still hits cache.
        assert_eq!(cap.get_or_insert_with(hash, 2, || panic!("must hit cache")), Some(&[2u8][..]));

        // 5th distinct mask must fall back cleanly without calling `make` or allocating.
        let mut called = false;
        let fifth = cap.get_or_insert_with(hash, 5, || {
            called = true;
            Some(vec![5])
        });
        assert!(!called, "5th mask must not invoke make()");
        assert_eq!(fifth, None);
        assert_eq!(cap.count_for_hash(hash), MAX_FP16_VARIANTS_PER_SHADER);

        // A different shader hash gets its own budget of 4.
        assert!(cap.get_or_insert_with(hash ^ 1, 1, || Some(vec![9])).is_some());
    }
}
