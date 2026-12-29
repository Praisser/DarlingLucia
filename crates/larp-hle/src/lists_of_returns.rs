//! Expands the title's two end-of-frame return lists (`LARP_LISTS_OF_RETURNS`, default ON).
//!
//! At the end of a frame, records that are no longer drawn are pushed into two fixed-size
//! lists (40,000 entries/frame each, drained two frames later) without a bounds check.
//! Large streaming unloads or teleports can release more than 40,000 entries in a single
//! frame and overflow into adjacent state.
//!
//! This patch relocates both lists into near-image memory with capacity for 262,144 entries
//! per frame by byte-verifying and updating the eight RIP-relative `lea` and `imul`
//! instructions together (rolling back atomically on any mismatch).
//!
//! Set `LARP_LISTS_OF_RETURNS=0` (or `off`) to keep the title's original 40,000-entry lists.

const KNOWN_BUILD: &str = "b99f876b74d4a77f";
const SWITCH: &str = "LARP_LISTS_OF_RETURNS";

const BUILT: usize = 40_000;
const ROOM: usize = 1 << 18; // 262,144 entries per frame

/// Bytes per frame slice: 8-byte header + 4 bytes per entry.
const fn part(room: usize) -> usize {
    8 + 4 * room
}

const LIST: usize = 2 * part(ROOM);
const LONG: usize = 7;

type Site = (usize, [u8; 3]);

struct ReturnList {
    first: usize,
    /// `lea r64, [rip+list]` sites for writers and drainers.
    leads: [Site; 2],
    /// `imul r64, r64, part` sites computing the frame slice offset.
    parts: [Site; 2],
}

const LISTS: [ReturnList; 2] = [
    ReturnList {
        first: 0x8F2_3D30,
        leads: [(0xB_44B5, [0x4C, 0x8D, 0x0D]), (0x524_4DC6, [0x48, 0x8D, 0x3D])],
        parts: [(0xB_44D3, [0x4D, 0x69, 0xC0]), (0x524_4DE6, [0x48, 0x69, 0xC0])],
    },
    ReturnList {
        first: 0x8F7_1F50,
        leads: [(0xB_4485, [0x4C, 0x8D, 0x05]), (0x524_4EA3, [0x48, 0x8D, 0x35])],
        parts: [(0xB_449A, [0x48, 0x69, 0xD2]), (0x524_4EBD, [0x48, 0x69, 0xC0])],
    },
];

struct Patch {
    at: usize,
    old: [u8; LONG],
    new: [u8; LONG],
}

fn enabled() -> bool {
    std::env::var(SWITCH)
        .ok()
        .is_none_or(|v| !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
}

fn encode([a, b, c]: [u8; 3], imm: i32) -> [u8; LONG] {
    let [d, e, f, g] = imm.to_le_bytes();
    [a, b, c, d, e, f, g]
}

fn plan(base: usize, ours: usize) -> Option<Vec<Patch>> {
    let lead = |at: usize, op, target: usize| {
        i32::try_from(target as i64 - (at + LONG) as i64)
            .ok()
            .map(|disp| encode(op, disp))
    };
    let mut patches = Vec::with_capacity(8);
    for (list, dest) in LISTS.iter().zip([ours, ours + LIST]) {
        for (rva, op) in list.leads {
            let at = base + rva;
            patches.push(Patch {
                at,
                old: lead(at, op, base + list.first)?,
                new: lead(at, op, dest)?,
            });
        }
        for (rva, op) in list.parts {
            let at = base + rva;
            patches.push(Patch {
                at,
                old: encode(op, part(BUILT) as i32),
                new: encode(op, part(ROOM) as i32),
            });
        }
    }
    Some(patches)
}

/// # Safety
/// `base` must be the mapped title image of [`KNOWN_BUILD`], and no title threads may be running yet.
unsafe fn apply(base: usize) -> Result<(), String> {
    let ours = larp_loader::near_data(base + LISTS[0].first, 2 * LIST).map_err(|e| e.to_string())?;
    let patches = plan(base, ours).ok_or_else(|| "allocated return-list buffer out of RIP-relative range".to_owned())?;
    for p in &patches {
        // SAFETY: caller guarantees `base` is the mapped title image.
        if unsafe { std::slice::from_raw_parts(p.at as *const u8, LONG) } != p.old {
            return Err(format!("title+{:#x} bytes did not match expected instruction", p.at - base));
        }
    }
    for (idx, p) in patches.iter().enumerate() {
        // SAFETY: verified instruction bytes before title execution.
        if let Err(e) = unsafe { larp_loader::patch(p.at, &p.old, &p.new) } {
            for prev in &patches[..idx] {
                // SAFETY: roll back already-patched instructions cleanly.
                let _ = unsafe { larp_loader::patch(prev.at, &prev.new, &prev.old) };
            }
            return Err(e.to_string());
        }
    }
    Ok(())
}

/// Expands the title's end-of-frame return lists before title execution begins.
///
/// # Safety
/// `base` must be the mapped title image and no title threads may be running yet.
pub unsafe fn install(blake3_hex: &str, base: usize) {
    if !enabled() {
        tracing::info!("lists of returns: disabled ({SWITCH}=0); keeping title 40k lists");
        return;
    }
    if !blake3_hex.starts_with(KNOWN_BUILD) {
        return;
    }
    // SAFETY: build hash verified; caller guarantees pre-execution image state.
    match unsafe { apply(base) } {
        Ok(()) => tracing::info!(room = ROOM, built = BUILT, "lists of returns: expanded end-of-frame return lists ({SWITCH}=0 disables)"),
        Err(e) => tracing::warn!(error = %e, "lists of returns: skipped, keeping title lists"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn return_lists_layout_and_plan_math_match() {
        assert_eq!(LISTS[0].first + 2 * part(BUILT) + 0x10, LISTS[1].first);
        assert_eq!(LIST, 2 * (8 + 4 * 262_144));
        assert!(part(ROOM) <= i32::MAX as usize);
        let patches = plan(0x1_4000_0000, 0x1_5000_0000).expect("within RIP range");
        assert_eq!(patches.len(), 8);
        assert!(plan(0, 1 << 40).is_none(), "out of RIP-relative range must fail");
    }
}
