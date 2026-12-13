use super::*;

#[test]
fn the_ram_floor_scales_with_installed_memory_and_can_be_overridden() {
    assert_eq!(host_ram_floor_from(None, None), 768);
    assert_eq!(host_ram_floor_from(None, Some(4 << 30)), 768);
    assert_eq!(host_ram_floor_from(None, Some(8 << 30)), 1_024);
    assert_eq!(host_ram_floor_from(None, Some(16 << 30)), 2_048);
    assert_eq!(host_ram_floor_from(None, Some(32 << 30)), 4_096);
    assert_eq!(host_ram_floor_from(None, Some(64 << 30)), 4_096);
    assert_eq!(host_ram_floor_from(Some("512"), Some(32 << 30)), 512);
    assert_eq!(host_ram_floor_from(Some(" 0 "), Some(32 << 30)), 0);
    assert_eq!(host_ram_floor_from(Some("soon"), Some(16 << 30)), 2_048);
}

#[test]
fn the_measured_death_state_is_not_room() {
    // 147 MiB resident free with a 768 MiB floor: no new host copies.
    assert!(!host_ram_ok_for(Some(147 << 20), 768));
    assert!(host_ram_ok_for(Some(768 << 20), 768));
    assert!(!host_ram_ok_for(Some((768 << 20) - (1 << 20)), 768));
}

#[test]
fn unknown_ram_and_a_zero_floor_count_as_room() {
    assert!(host_ram_ok_for(None, 768));
    assert!(host_ram_ok_for(Some(0), 0));
    assert!(host_ram_ok_for(None, 0));
}
