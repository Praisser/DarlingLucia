use super::is_amd_rdna2_adapter;

#[test]
fn detects_rdna2_by_pci_id() {
    // Navi 21 / 22 / 23 / 24 (RX 6900 XT, RX 6700 XT, RX 6600, RX 6500 XT).
    assert!(is_amd_rdna2_adapter(0x1002, 0x73bf));
    assert!(is_amd_rdna2_adapter(0x1002, 0x73df));
    assert!(is_amd_rdna2_adapter(0x1002, 0x73ff));
    assert!(is_amd_rdna2_adapter(0x1002, 0x743f));
    // RDNA 1, RDNA 3, RDNA 4 and older AMD GPUs do not match.
    assert!(!is_amd_rdna2_adapter(0x1002, 0x731f)); // RX 5700 XT
    assert!(!is_amd_rdna2_adapter(0x1002, 0x73f0)); // RX 7600M XT (Navi 33 / RDNA 3)
    assert!(!is_amd_rdna2_adapter(0x1002, 0x744c)); // RX 7900 XTX
    assert!(!is_amd_rdna2_adapter(0x1002, 0x7550)); // RX 9070 XT
    assert!(!is_amd_rdna2_adapter(0x1002, 0x67df)); // RX 580
    // Non-AMD vendors never match.
    assert!(!is_amd_rdna2_adapter(0x10de, 0x73ff));
}
