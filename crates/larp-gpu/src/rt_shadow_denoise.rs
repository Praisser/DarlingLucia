//! RT local shadow denoiser `/9` divisor fix (`LARP_RT_SHADOW_FIX`, default `1`).
//!
//!
//! `CS_DenoiseShadowMaskPoissonDisc` (`0x75e7_806f`) and its `Packed` twin
//! (`0xc2ba_2d31`) sum a stride-2 3x3 neighbourhood of linear shadow values in
//! gated tiles (tile class > 10, no penumbra) without dividing by 9 before
//! packing `round(sqrt(v) * 63)` into the 6-bit shadow field. Lit sums overflow
//! into the 2-bit penumbra field and cause banded local light shadows.
//!
//! Each patch redirects the last `v_add_f32` of the 3x3 sum into unused
//! `s_code_end` padding after `s_endpgm`, executes the add, multiplies by `1/9`
//! (`0x3DE3_8E39`), and branches back. Every patch verifies the exact code length
//! and all five original instruction words before mutating anything.

use std::sync::OnceLock;

/// `1.0 / 9.0` as IEEE-754 f32 bits.
pub(crate) const NINTH: u32 = 0x3DE3_8E39;
/// `s_code_end`: padding behind `s_endpgm`.
const CODE_END: u32 = 0xBF9F_0000;

/// `s_branch` from byte offset `at` to byte offset `to`.
const fn branch(at: usize, to: usize) -> u32 {
    0xBF82_0000 | (((to as i32 - (at as i32 + 4)) / 4) as u16 as u32)
}

/// Five `(byte_offset, shipped_word, patched_word)` replacements.
type Words = [(usize, u32, u32); 5];

/// Redirects `add` at `at` to `tail`, appends `mul` (`v_mul_f32 vN, 1/9, vN`)
/// with literal `NINTH`, and branches back to `at + 4`.
const fn words(at: usize, add: u32, tail: usize, mul: u32) -> Words {
    [
        (at, add, branch(at, tail)),
        (tail, CODE_END, add),
        (tail + 4, CODE_END, mul),
        (tail + 8, CODE_END, NINTH),
        (tail + 12, CODE_END, branch(tail + 12, at + 4)),
    ]
}

pub(crate) struct Fix {
    pub program: u32,
    pub name: &'static str,
    pub len: usize,
    pub words: Words,
}

pub(crate) const FIXES: &[Fix] = &[
    Fix {
        program: 0x75e7_806f,
        name: "CS_DenoiseShadowMaskPoissonDisc_e4fc30f2_Wrapped",
        len: 10496,
        words: words(0x27a0, 0x0618_2B16, 0x2808, 0x1018_18FF),
    },
    Fix {
        program: 0xc2ba_2d31,
        name: "CS_DenoiseShadowMaskPoissonDiscPacked_e4fc30f2_Wrapped",
        len: 10624,
        words: words(0x2820, 0x060C_2D18, 0x2888, 0x100C_0CFF),
    },
];

/// Returns whether `LARP_RT_SHADOW_FIX` is enabled (default `true`).
pub(crate) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| parse_flag(std::env::var_os("LARP_RT_SHADOW_FIX").as_deref()))
}

pub(crate) fn is_poisson_shadow_name(name: &str) -> bool {
    name.contains("CS_DenoiseShadowMaskPoissonDisc") && !name.contains("Packed")
}

pub(crate) fn is_poisson_packed_name(name: &str) -> bool {
    name.contains("CS_DenoiseShadowMaskPoissonDiscPacked")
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

#[inline]
fn word_at(code: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(code[at..at + 4].try_into().expect("four bytes"))
}

/// Attempts to patch `code` in place if it matches one of [`FIXES`] by exact
/// byte length and all five original instruction words.
/// Returns `Some(name)` when patched, `None` otherwise.
pub(crate) fn patch_in_place(code: &mut [u8], enable: bool) -> Option<&'static str> {
    if !enable {
        return None;
    }
    for f in FIXES {
        if code.len() != f.len {
            continue;
        }
        if f.words.iter().all(|&(at, old, _)| at + 4 <= code.len() && word_at(code, at) == old) {
            for &(at, _, new) in &f.words {
                code[at..at + 4].copy_from_slice(&new.to_le_bytes());
            }
            tracing::info!(
                program = format_args!("{:08x}", f.program),
                name = f.name,
                "RT local shadows: patched denoiser 3x3 sum with * (1/9)"
            );
            return Some(f.name);
        }
    }
    None
}

/// Fast read-only check whether `code` matches one of [`FIXES`].
#[allow(dead_code)]
pub(crate) fn matches(code: &[u8]) -> bool {
    FIXES.iter().any(|f| {
        code.len() == f.len
            && f.words.iter().all(|&(at, old, _)| at + 4 <= code.len() && word_at(code, at) == old)
    })
}

/// Convenience wrapper honoring `LARP_RT_SHADOW_FIX`.
#[allow(dead_code)]
pub(crate) fn apply(code: &mut [u8]) -> Option<&'static str> {
    patch_in_place(code, enabled())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic(fix: &Fix) -> Vec<u8> {
        let mut code = vec![0u8; fix.len];
        for &(at, old, _) in &fix.words {
            code[at..at + 4].copy_from_slice(&old.to_le_bytes());
        }
        code
    }

    #[test]
    fn flag_defaults_on_and_honors_zero_kill_switch() {
        assert!(parse_flag(None));
        assert!(parse_flag(Some("1".as_ref())));
        assert!(parse_flag(Some("true".as_ref())));
        assert!(!parse_flag(Some("0".as_ref())));
        assert!(!parse_flag(Some("off".as_ref())));
        assert!(!parse_flag(Some("false".as_ref())));
    }

    #[test]
    fn patches_both_denoisers_with_one_ninth_and_noop_when_disabled() {
        for fix in FIXES {
            // Disabled: 100% no-op.
            let mut off = synthetic(fix);
            let orig = off.clone();
            assert_eq!(patch_in_place(&mut off, false), None);
            assert_eq!(off, orig);

            // Enabled: injects branch, add, mul, 1/9 (0x3DE3_8E39), return branch.
            let mut on = synthetic(fix);
            assert_eq!(patch_in_place(&mut on, true), Some(fix.name));
            for &(at, _, new) in &fix.words {
                assert_eq!(word_at(&on, at), new, "mismatch at {at:#x} for {}", fix.name);
            }
            assert_eq!(word_at(&on, fix.words[3].0), NINTH);

            // Second apply must be a no-op (original words no longer match).
            assert_eq!(patch_in_place(&mut on, true), None);
        }
    }

    #[test]
    fn refuses_length_and_word_mismatches() {
        let fix = &FIXES[0];
        let mut wrong_len = synthetic(fix);
        wrong_len.extend_from_slice(&[0u8; 4]);
        assert_eq!(patch_in_place(&mut wrong_len, true), None);

        let mut wrong_word = synthetic(fix);
        let at = fix.words[0].0;
        wrong_word[at] ^= 1;
        assert_eq!(patch_in_place(&mut wrong_word, true), None);
    }

    #[test]
    fn denoiser_ids_do_not_collide_with_other_or_wave32_replacements() {
        let replaced = [
            0x02737aba304c298au64,
            0x306e8053bb5c7b83,
            0x3592426e3e9142d8,
            0x36f04a4ed0ad1d9b,
            0x3adb6fc86da11a5b,
            0x3d121c93c7f9a057,
            0x926c46bab3b86bd6,
            0x9ac4b1d124bf5473,
            0xa1b20bc47e3c9597,
            0xa74a0746279f960d,
            0xaeb93e0888250bd3,
            0xb58eb3ca6ee46427,
            0xbe59cd593738e557,
            0xf22a76fcb967ee59,
            0x07c93bfb77fecebb,
            0x4e816e1ef600ddcf,
        ];
        for fix in FIXES {
            for r in replaced {
                assert_ne!(u64::from(fix.program), r & 0xFFFF_FFFF);
                assert_ne!(u64::from(fix.program), r >> 32);
            }
        }
    }
}
