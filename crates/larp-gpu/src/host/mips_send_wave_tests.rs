use super::*;

type RecordedWave = (Vec<(usize, D3D12_RESOURCE_STATES, D3D12_RESOURCE_STATES)>, Vec<usize>);

/// Calls the production [`emit_mips_waves`] scheduler directly, returning
/// every wave's `(barriers, step_indices)` along with the final resource states.
fn collect_waves(
    initial: &[D3D12_RESOURCE_STATES],
    steps: &[MipsStep],
) -> (Vec<RecordedWave>, Vec<D3D12_RESOURCE_STATES>) {
    let mut states = initial.to_vec();
    let mut waves = Vec::new();
    emit_mips_waves(&mut states, steps, |barriers, step_indices| {
        waves.push((barriers.to_vec(), step_indices.to_vec()));
    });
    (waves, states)
}

#[test]
fn disjoint_copies_and_uploads_batch_into_one_barrier_wave() {
    let srv = D3D12_RESOURCE_STATE_ALL_SHADER_RESOURCE;
    let dst = D3D12_RESOURCE_STATE_COPY_DEST;
    let src = D3D12_RESOURCE_STATE_COPY_SOURCE;
    let initial = [srv, dst, srv, dst, srv, dst, srv];
    let (waves, final_states) = collect_waves(
        &initial,
        &[
            MipsStep::Copy { from: 0, into: 1 },
            MipsStep::Copy { from: 2, into: 3 },
            MipsStep::Copy { from: 4, into: 5 },
            MipsStep::Upload(6),
        ],
    );
    assert_eq!(waves.len(), 1, "disjoint ops must coalesce into 1 wave");
    assert_eq!(waves[0].0, vec![(0, srv, src), (2, srv, src), (4, srv, src), (6, srv, dst)]);
    assert_eq!(waves[0].1, vec![0, 1, 2, 3]);
    assert_eq!(final_states, vec![src, dst, src, dst, src, dst, dst]);
}

#[test]
fn chained_upload_then_copy_splits_into_two_ordered_waves() {
    let dst = D3D12_RESOURCE_STATE_COPY_DEST;
    let src = D3D12_RESOURCE_STATE_COPY_SOURCE;
    let (waves, final_states) =
        collect_waves(&[dst, dst], &[MipsStep::Upload(0), MipsStep::Copy { from: 0, into: 1 }]);
    assert_eq!(waves.len(), 2, "COPY_DEST -> COPY_SOURCE hazard must split waves");
    assert_eq!(waves[0], (vec![], vec![0]));
    assert_eq!(waves[1], (vec![(0, dst, src)], vec![1]));
    assert_eq!(final_states, vec![src, dst]);
}

#[test]
fn chained_copy_then_upload_into_source_splits_waves() {
    let srv = D3D12_RESOURCE_STATE_ALL_SHADER_RESOURCE;
    let dst = D3D12_RESOURCE_STATE_COPY_DEST;
    let src = D3D12_RESOURCE_STATE_COPY_SOURCE;
    let (waves, final_states) =
        collect_waves(&[srv, dst], &[MipsStep::Copy { from: 0, into: 1 }, MipsStep::Upload(0)]);
    assert_eq!(waves.len(), 2, "COPY_SOURCE -> COPY_DEST hazard must split waves");
    assert_eq!(waves[0], (vec![(0, srv, src)], vec![0]));
    assert_eq!(waves[1], (vec![(0, src, dst)], vec![1]));
    assert_eq!(final_states, vec![dst, dst]);
}

#[test]
fn repeated_reads_of_same_source_and_uploads_to_same_dest_stay_in_one_wave() {
    let srv = D3D12_RESOURCE_STATE_ALL_SHADER_RESOURCE;
    let dst = D3D12_RESOURCE_STATE_COPY_DEST;
    let src = D3D12_RESOURCE_STATE_COPY_SOURCE;
    let (waves, final_states) = collect_waves(
        &[srv, dst, dst],
        &[
            MipsStep::Copy { from: 0, into: 1 },
            MipsStep::Copy { from: 0, into: 2 },
            MipsStep::Upload(1),
            MipsStep::Upload(1),
        ],
    );
    assert_eq!(waves.len(), 1);
    assert_eq!(waves[0], (vec![(0, srv, src)], vec![0, 1, 2, 3]));
    assert_eq!(final_states, vec![src, dst, dst]);
}

#[test]
fn aliased_same_resource_copy_is_skipped_without_self_transition() {
    let srv = D3D12_RESOURCE_STATE_ALL_SHADER_RESOURCE;
    let dst = D3D12_RESOURCE_STATE_COPY_DEST;
    let src = D3D12_RESOURCE_STATE_COPY_SOURCE;
    let (waves, final_states) = collect_waves(
        &[srv, dst],
        &[
            MipsStep::Upload(1),
            MipsStep::Copy { from: 0, into: 0 },
            MipsStep::Copy { from: 1, into: 0 },
        ],
    );
    // Step 1 (`from == into`) must never emit a self-copy or COPY_SOURCE->COPY_DEST
    // sequence on resource 0; step 0 (Upload 1) and step 2 (Copy 1 -> 0) still run
    // across two ordered waves with valid transitions.
    assert_eq!(waves.len(), 2);
    assert_eq!(waves[0], (vec![], vec![0]));
    assert_eq!(waves[1], (vec![(1, dst, src), (0, srv, dst)], vec![2]));
    assert_eq!(final_states, vec![dst, src]);
}
