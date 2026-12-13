use super::*;

#[test]
fn a_fault_cut_to_48_bits_reads_as_the_sign_extended_address() {
    // The B580 report in #2246: DRED lists the allocation at the full
    // address and gives the fault without its top 16 bits.
    assert_eq!(
        sign_extended_fault(0xb802_1004_0000),
        Some(0xffff_b802_1004_0000)
    );
    assert_eq!(
        sign_extended_fault(0x8000_0000_0000),
        Some(0xffff_8000_0000_0000)
    );
    assert_eq!(sign_extended_fault(0xffff_ffff_ffff), Some(u64::MAX));
}

#[test]
fn other_faults_are_taken_as_they_are() {
    // Below bit 47 (NVIDIA, AMD), already sign-extended, or past
    // 48 bits without the extension: nothing to undo.
    for va in [
        0x1_2345_6000,
        0x7fff_ffff_ffff,
        0xffff_b802_1004_0000,
        0x1_8000_0000_0000,
    ] {
        assert_eq!(sign_extended_fault(va), None, "{va:#x}");
    }
}

#[test]
fn the_extended_fault_lands_inside_the_source_it_was_cut_from() {
    let source = (0xffff_b802_1000_0000, 0x10_0000);
    let raw = 0xb802_1004_0000;
    assert!(fault_in(raw, source).ends_with("below its source)"));
    let va = sign_extended_fault(raw).unwrap_or(raw);
    assert_eq!(fault_in(va, source), " (fault at source +0x40000)");
}
