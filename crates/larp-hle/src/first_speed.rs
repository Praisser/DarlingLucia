//! No speed for an object that had no place the frame before, on the supported build.
//!
//! When the title takes an entity's state over into its drawable it stores how
//! far the drawable moved: the new position less the one the drawable still
//! has, packed into the 32 bits at `drawable+0xf4`. The ray-traced passes read
//! that word as the speed of what a ray hit, and the sun's shadows give up
//! their smoothing over time where the caster moves.
//!
//! A drawable just made, as when an object changes to its next level of
//! detail, has no place yet: its first "speed" is its whole position on the
//! map. A thing that stands still is not taken over again, so the word stays,
//! and the shadow of a still fence shows as dots.
//!
//! This stores 0 where the old position is 0, 0, 0 and for a move of 64 m or
//! more in one frame. Any other speed is stored as it was. Off with
//! `LARP_FIRST_SPEED=0`. The image's BLAKE3 hash is checked, and the bytes of
//! the site before anything is written.

/// The first 16 hex digits of the supported build's BLAKE3 hash.
const KNOWN_BUILD: &str = "b99f876b74d4a77f";

/// `mov [rdi+0xf4], eax`: the packed move goes into the drawable. `rsi` points
/// at the drawable's old matrix on the stack, its position in floats at
/// `+0x30`. The title jumps on to `+0x8fbe5` from here, where it sets `rcx`,
/// calls a function and takes `rax` from it, and reads no flags before its
/// next compare: `eax`, `ecx` and the flags are free.
const STORE: usize = 0x0008_fbd8;
const STORE_OLD: [u8; 6] = [0x89, 0x87, 0xf4, 0x00, 0x00, 0x00];
/// Stand-in. The word is three signed parts of nine bits below their shared
/// exponent (bias 16) in the top five: from 22 on the largest part is 64 or
/// more.
///
/// ```text
/// mov ecx, [rsi+0x30]; or ecx, [rsi+0x34]; or ecx, [rsi+0x38]; jz none
/// cmp eax, 22 << 27; jb keep
/// none: xor eax, eax
/// keep: mov [rdi+0xf4], eax; ret
/// ```
const STORE_STUB: [u8; 27] = [
    0x8b, 0x4e, 0x30, 0x0b, 0x4e, 0x34, 0x0b, 0x4e, 0x38, 0x74, 0x07, 0x3d, 0x00, 0x00, 0x00, 0xb0,
    0x72, 0x02, 0x31, 0xc0, 0x89, 0x87, 0xf4, 0x00, 0x00, 0x00, 0xc3,
];

fn enabled(raw: Option<&str>) -> bool {
    !raw.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
}

/// # Safety
/// `base` is the mapped title image and no title thread runs yet.
pub unsafe fn install(blake3_hex: &str, base: usize) {
    if !enabled(std::env::var("LARP_FIRST_SPEED").ok().as_deref()) {
        tracing::info!("first speed: off (LARP_FIRST_SPEED)");
        return;
    }
    if !blake3_hex.to_ascii_lowercase().starts_with(KNOWN_BUILD) {
        return;
    }
    // SAFETY: the caller's promise; `call_stub` checks the site's bytes before
    // it writes anything, and no branch enters the instruction but at its start.
    match unsafe { larp_loader::call_stub(base + STORE, &STORE_OLD, &STORE_STUB) } {
        Ok(()) => tracing::info!(
            "first speed: an object with no place the frame before stands still (LARP_FIRST_SPEED=0 turns it off)"
        ),
        Err(e) => tracing::warn!(error = ?e, "first speed: not installed"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn on_unless_turned_off() {
        for on in [None, Some(""), Some("1"), Some("on")] {
            assert!(enabled(on), "{on:?}");
        }
        for off in ["0", " 0 ", "off", "OFF", "false", "no"] {
            assert!(!enabled(Some(off)), "{off:?}");
        }
    }

    #[test]
    fn the_stand_in_ends_with_the_titles_store() {
        assert_eq!(STORE_STUB[20..26], STORE_OLD);
        assert_eq!(STORE_STUB[26], 0xc3);
        // Both short jumps land on whole instructions: none, then keep.
        assert_eq!(11 + usize::from(STORE_STUB[10]), 18);
        assert_eq!(18 + usize::from(STORE_STUB[17]), 20);
    }

    #[test]
    fn the_limit_is_64_metres_a_frame() {
        let limit = u32::from_le_bytes(STORE_STUB[12..16].try_into().unwrap());
        assert_eq!(2f32.powi((limit >> 27) as i32 - 16), 64.0);
        assert_eq!(limit << 5, 0);
    }
}
