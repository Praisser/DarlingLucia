//! Guards nearest-vehicle search against unloaded/null vehicle models (`LARP_VEHICLE_SEARCH`, default ON).
//!
//! At `+0x4BE_BB60` (`mov rax, [rax+0x650]`), the title's nearest-vehicle search reads the
//! vehicle's model info immediately after looking it up. If that model was just streamed out
//! (e.g. leaving a busy road at speed or during script/mod queries), `rax` is null and the
//! title crashes at offset `0x650`.
//!
//! This guard installs a tiny null-check stub via `call_stub` that skips any vehicle whose
//! model info pointer (or its `+0x650` field) is null, jumping to the search loop's existing
//! reject label (`+0x4BE_BBB1`).
//!
//! Set `LARP_VEHICLE_SEARCH=0` (or `off`) to disable.

const KNOWN_BUILD: &str = "b99f876b74d4a77f";
const SWITCH: &str = "LARP_VEHICLE_SEARCH";

/// `mov rax, [rax+0x650]` right after the model-info lookup call.
const READ_RVA: usize = 0x4BE_BB60;
const READ_OLD: [u8; 7] = [0x48, 0x8B, 0x80, 0x50, 0x06, 0x00, 0x00];
/// Reject target inside the same search loop.
const REJECT_RVA: usize = 0x4BE_BBB1;

const SKIP_DELTA: u8 = (REJECT_RVA - READ_RVA - 5) as u8;

const GUARD_STUB: [u8; 24] = [
    0x48, 0x85, 0xC0, // test rax, rax
    0x74, 0x0D, // jz reject
    0x48, 0x8B, 0x80, 0x50, 0x06, 0x00, 0x00, // mov rax, [rax+0x650]
    0x48, 0x85, 0xC0, // test rax, rax
    0x74, 0x01, // jz reject
    0xC3, // ret
    0x48, 0x83, 0x04, 0x24, SKIP_DELTA, // reject: add qword ptr [rsp], SKIP_DELTA
    0xC3, // ret
];

fn enabled() -> bool {
    std::env::var(SWITCH)
        .ok()
        .is_none_or(|v| !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
}

/// Installs the null-model vehicle search guard before title execution begins.
///
/// # Safety
/// `base` must be the mapped title image and no title threads may be running yet.
pub unsafe fn install(blake3_hex: &str, base: usize) {
    if !enabled() {
        tracing::info!("vehicle search guard: disabled ({SWITCH}=0)");
        return;
    }
    if !blake3_hex.starts_with(KNOWN_BUILD) {
        return;
    }
    // SAFETY: build hash verified; `call_stub` checks exact instruction bytes before patching.
    match unsafe { larp_loader::call_stub(base + READ_RVA, &READ_OLD, &GUARD_STUB) } {
        Ok(()) => tracing::info!("vehicle search guard: installed ({SWITCH}=0 disables)"),
        Err(e) => tracing::warn!(error = %e, "vehicle search guard: skipped"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guard_stub_skip_offset_and_instruction_bytes_match() {
        assert_eq!(REJECT_RVA - (READ_RVA + 5), 0x4C);
        assert_eq!(SKIP_DELTA, 0x4C);
        assert_eq!(&GUARD_STUB[5..12], &READ_OLD);
        assert_eq!(GUARD_STUB[17], 0xC3);
        assert_eq!(GUARD_STUB[23], 0xC3);
    }
}
