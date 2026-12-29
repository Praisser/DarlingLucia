//! Full-resolution water reflection resolve dispatch correction.
//!
//! When full-resolution water reflections are active, the title still passes
//! the half-size indirect dispatch record even though only the full-size
//! record (64 bytes earlier in the same buffer) has been populated. When the
//! traced SRV and written UAV extents match, this helper redirects the
//! dispatch to the populated full-size record and flags split execution when
//! the tile grid can exceed the host's 65,535-group X dimension limit.

use super::*;

const WATER_RESOLVE_HASH: &str = "9a33a94e28209a2f";
const RECORD_DISTANCE: u64 = 64;

type Extent = (u64, u32);

pub(super) struct FullRecord {
    pub(super) address: u64,
    pub(super) needs_split: bool,
}

/// The full-size record counts four 8x8 groups per active 16x16 tile.
/// Route a redirected record through split execution only when the grid can
/// exceed D3D12's 65,535-group per-dimension limit.
fn needs_split((width, height): Extent) -> bool {
    let tiles = width.div_ceil(16).saturating_mul(u64::from(height.div_ceil(16)));
    tiles > u64::from(crate::indirect::PART / 4)
}

type Layout = (Extent, Extent, bool);

fn first_layout(seen: &[std::sync::OnceLock<Layout>], layout: Layout) -> bool {
    for slot in seen {
        let mut first = false;
        let saved = slot.get_or_init(|| {
            first = true;
            layout
        });
        if *saved == layout {
            return first;
        }
    }
    false
}

fn full_record(
    arguments: u64,
    record_bytes: u64,
    (start, shadow_bytes): (u64, u64),
    traced: Extent,
    written: Extent,
) -> Option<u64> {
    if traced != written || traced.0 == 0 || traced.1 == 0 || record_bytes < 12 {
        return None;
    }
    let offset = arguments.checked_sub(start)?;
    if !offset.is_multiple_of(4) || offset.checked_add(record_bytes)? > shadow_bytes {
        return None;
    }
    let at = arguments.checked_sub(RECORD_DISTANCE)?;
    (at >= start).then_some(at)
}

fn view_handle(heap: &crate::descriptor::Heap, table: u64, offset_dwords: u32) -> Option<u64> {
    let handle = table.checked_add(u64::from(offset_dwords) * 4)?;
    (heap.handle(heap.index(handle)?)? == handle).then_some(handle)
}

impl State {
    pub(super) fn water_arguments(
        &self,
        pipeline: &HostPipeline,
        arguments: u64,
        record_bytes: u64,
        span: (u64, u64),
    ) -> Option<FullRecord> {
        let stage = pipeline.stages.first()?;
        if stage.shader.hash != WATER_RESOLVE_HASH {
            return None;
        }
        let &Root::Table(table) = self.roots_ref(true).get(1)? else {
            return None;
        };
        let heap = self.heap_of(table)?;
        if heap.samplers() {
            return None;
        }
        let extent = |offset: u32, kind| -> Option<Extent> {
            if !stage.translated().used.iter().any(|u| {
                u.root == RootType::Table
                    && u.slot == 1
                    && u.kind == kind
                    && u.table_offset_dwords == offset
            }) {
                return None;
            }
            let handle = view_handle(heap, table, offset)?;
            let view = crate::descriptor::view(handle)?;
            let view = crate::descriptor::host::placed_texture(&view).unwrap_or(view);
            let (resource, mip) = match (kind, view) {
                (ResourceType::Srv, View::Shader(r, None))
                | (ResourceType::Uav, View::Unordered(r, _, None)) => (r, 0),
                (ResourceType::Srv, View::Shader(r, Some(d)))
                    if d[1] == D3D12_SRV_DIMENSION_TEXTURE2D.0 as u32 =>
                {
                    (r, d[4])
                }
                (ResourceType::Uav, View::Unordered(r, _, Some(d)))
                    if d[1] == D3D12_UAV_DIMENSION_TEXTURE2D.0 as u32 =>
                {
                    (r, d[2])
                }
                _ => return None,
            };
            let copy = crate::resource::host_copy(resource as This)?;
            // SAFETY: the shared host copy retains the texture for this call.
            let desc = unsafe { copy.texture.GetDesc() };
            if desc.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D
                || mip >= u32::from(desc.MipLevels)
            {
                return None;
            }
            Some((
                desc.Width.checked_shr(mip)?.max(1),
                desc.Height.checked_shr(mip)?.max(1),
            ))
        };
        let traced = extent(104, ResourceType::Srv)?;
        let written = extent(128, ResourceType::Uav)?;
        let record = full_record(arguments, record_bytes, span, traced, written);
        static SEEN: [std::sync::OnceLock<Layout>; 16] = [const { std::sync::OnceLock::new() }; 16];
        if first_layout(&SEEN, (traced, written, record.is_some())) {
            let ray_ids = extent(48, ResourceType::Srv);
            let packed_output = extent(144, ResourceType::Uav);
            tracing::info!(
                ?traced,
                ?written,
                full_record = record.is_some(),
                split_grid = record.is_some() && needs_split(written),
                ?ray_ids,
                ?packed_output,
                "water reflections: temporal resolve"
            );
        }
        record.map(|address| FullRecord { address, needs_split: needs_split(written) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_resolve_preserves_tile_quarters_across_the_group_limit() {
        let part = crate::indirect::PART;
        assert!(!needs_split((127 * 16, 129 * 16)));
        assert!(needs_split((2048, 2048)));
        assert!(!needs_split((1920, 1080)));
        assert!(needs_split((3840, 2160)));
        for tiles in [16_383, 16_384, 240 * 135, 240 * 136] {
            let groups = tiles * 4;
            assert!(groups <= crate::indirect::SPLIT * part);
        }
    }

    #[test]
    fn water_reports_distinct_layouts_and_record_changes_with_a_limit() {
        let seen = [const { std::sync::OnceLock::new() }; 3];
        let full = (1280, 720);
        let half = (640, 360);
        assert!(first_layout(&seen, (half, full, false)));
        assert!(!first_layout(&seen, (half, full, false)));
        assert!(first_layout(&seen, (full, full, false)));
        assert!(first_layout(&seen, (full, full, true)));
        assert!(!first_layout(&seen, (half, full, false)));
        assert!(!first_layout(&seen, ((960, 540), (1920, 1080), false)));
    }

    #[test]
    fn water_record_requires_equal_nonzero_extents_and_in_bounds_offset() {
        let full = (1920, 1080);
        assert_eq!(full_record(4096 + 64, 12, (4096, 96), full, full), Some(4096));
        assert_eq!(full_record(4096 + 84, 12, (4096, 96), full, full), Some(4116));
        for offset in [0u64, 60, 65, 88] {
            assert_eq!(full_record(4096 + offset, 12, (4096, 96), full, full), None);
        }
        for traced in [(960, 540), (960, 1080), (1920, 540)] {
            assert_eq!(full_record(4096 + 64, 12, (4096, 96), traced, full), None);
        }
        assert_eq!(full_record(64, 12, (0, 96), (0, 0), (0, 0)), None);
        assert_eq!(full_record(64, 8, (0, 96), full, full), None);
    }
}
