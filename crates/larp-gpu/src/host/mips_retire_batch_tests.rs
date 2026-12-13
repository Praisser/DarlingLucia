use super::dedup_buffers_by_key;

#[test]
fn deduplicates_upload_buffers_and_counts_unique_bytes_once() {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct Buf {
        ptr: usize,
        bytes: usize,
    }

    let arena_a = Buf { ptr: 0x1000, bytes: 32 << 20 };
    let own_b = Buf { ptr: 0x2000, bytes: 12 << 20 };
    let arena_c = Buf { ptr: 0x3000, bytes: 32 << 20 };

    let input = [arena_a, arena_a, own_b, arena_a, arena_c, own_b];
    let (unique, total_bytes) = dedup_buffers_by_key(input, |b| b.ptr, |b| b.bytes);

    assert_eq!(unique, vec![arena_a, own_b, arena_c]);
    assert_eq!(total_bytes, (32 + 12 + 32) << 20);

    let (empty, empty_bytes) = dedup_buffers_by_key(Vec::<Buf>::new(), |b| b.ptr, |b| b.bytes);
    assert!(empty.is_empty());
    assert_eq!(empty_bytes, 0);
}

#[test]
fn merge_ask_spans_coalesces_overlapping_and_adjacent_ranges() {
    let mut ranges = vec![(0x3000, 0x4000), (0x1000, 0x2000), (0x1800, 0x3000), (0x6000, 0x7000)];
    super::merge_ask_spans(&mut ranges);
    assert_eq!(ranges, vec![(0x1000, 0x4000), (0x6000, 0x7000)]);

    let mut single = vec![(0x1000, 0x2000)];
    super::merge_ask_spans(&mut single);
    assert_eq!(single, vec![(0x1000, 0x2000)]);
}

#[test]
fn compute_list_resource_states_strip_graphics_only_bits() {
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_GENERIC_READ,
        D3D12_RESOURCE_STATE_INDEX_BUFFER, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
        D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE, D3D12_RESOURCE_STATE_RENDER_TARGET,
        D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_VERTEX_AND_CONSTANT_BUFFER,
    };

    assert_eq!(super::prelude_read_state(false), D3D12_RESOURCE_STATE_GENERIC_READ);
    let compute_read = super::prelude_read_state(true);
    assert_eq!(compute_read.0 & D3D12_RESOURCE_STATE_INDEX_BUFFER.0, 0);
    assert_eq!(compute_read.0 & D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE.0, 0);
    assert_ne!(compute_read.0 & D3D12_RESOURCE_STATE_VERTEX_AND_CONSTANT_BUFFER.0, 0);
    assert_ne!(compute_read.0 & D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE.0, 0);
    assert_ne!(compute_read.0 & D3D12_RESOURCE_STATE_COPY_SOURCE.0, 0);

    let direct_const = super::card_constants_state(false);
    assert_ne!(direct_const.0 & D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE.0, 0);
    let compute_const = super::card_constants_state(true);
    assert_eq!(compute_const.0 & D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE.0, 0);
    assert_eq!(
        compute_const,
        D3D12_RESOURCE_STATE_VERTEX_AND_CONSTANT_BUFFER | D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE
    );

    assert_eq!(
        super::mask_compute_states(
            true,
            D3D12_RESOURCE_STATE_COMMON.0 as u32,
            D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE.0 as u32,
        ),
        None
    );
    assert_eq!(
        super::mask_compute_states(
            true,
            D3D12_RESOURCE_STATE_RENDER_TARGET.0 as u32,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS.0 as u32,
        ),
        Some((0, D3D12_RESOURCE_STATE_UNORDERED_ACCESS.0 as u32))
    );
    assert_eq!(
        super::mask_compute_states(
            false,
            D3D12_RESOURCE_STATE_COMMON.0 as u32,
            D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE.0 as u32,
        ),
        Some((
            D3D12_RESOURCE_STATE_COMMON.0 as u32,
            D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE.0 as u32,
        ))
    );
}
