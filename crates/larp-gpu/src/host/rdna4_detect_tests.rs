use super::is_amd_rdna4_adapter;

#[test]
fn detects_rdna4_by_pci_id_and_name_without_capping_rdna2_or_rdna3() {
    // RDNA 4 PCI IDs (0x75xx) and RX 9000 / AI PRO R9000 names match.
    assert!(is_amd_rdna4_adapter(0x1002, 0x7550, "AMD Radeon RX 9070 XT"));
    assert!(is_amd_rdna4_adapter(0x1002, 0x7590, "AMD Radeon RX 9060 XT"));
    assert!(is_amd_rdna4_adapter(0x1002, 0, "Radeon RX9070"));
    assert!(is_amd_rdna4_adapter(0x1002, 0, "AMD Radeon AI PRO R9700"));
    // RDNA 2 / RDNA 3 / older AMD GPUs do not match.
    assert!(!is_amd_rdna4_adapter(0x1002, 0x73bf, "AMD Radeon RX 6900 XT"));
    assert!(!is_amd_rdna4_adapter(0x1002, 0x744c, "AMD Radeon RX 7900 XTX"));
    assert!(!is_amd_rdna4_adapter(0x1002, 0x67df, "AMD Radeon RX 580"));
    assert!(!is_amd_rdna4_adapter(0x1002, 0x164e, "AMD Radeon(TM) Graphics"));
    // Non-AMD vendors never match.
    assert!(!is_amd_rdna4_adapter(0x10de, 0x7550, "NVIDIA GeForce RTX 4090"));
}
