//! Consolidated per-list recording buffers split from `host.rs` to reduce
//! per-list `Mutex` count and `HostList::clear()` lock acquisitions.

use std::collections::BTreeSet;
use std::sync::Arc;

use crate::barriers::DepthWriteKind;
use crate::resource::HostTexture;
use crate::host::Reuse;

/// Subresource-aware per-list write/sync state for one depth texture's twin
/// (`LARP_OPT_DEPTH_TWIN_DIRTY`, default ON). Kept strictly per `HostList`
/// (cleared in `RecordBuf::clear()`), so multi-threaded recording across
/// separate lists can never race or skip a required sync.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct TwinSyncState {
    pub(crate) depth_write_epoch: u64,
    pub(crate) synced_epoch: Option<u64>,
    pub(crate) synced_sub: Option<[u32; 6]>,
    pub(crate) in_uav: bool,
    pub(crate) last_write: Option<DepthWriteKind>,
}

#[inline]
fn sub_covers(held: [u32; 6], needed: [u32; 6]) -> bool {
    held == crate::barriers::WHOLE || held == needed
}

#[derive(Default)]
pub(crate) struct DepthTwinTracker {
    entries: Vec<(usize, TwinSyncState)>,
}

impl DepthTwinTracker {
    fn entry_mut(&mut self, key: usize) -> &mut TwinSyncState {
        if let Some(pos) = self.entries.iter().position(|(k, _)| *k == key) {
            return &mut self.entries[pos].1;
        }
        self.entries.push((key, TwinSyncState::default()));
        &mut self.entries.last_mut().expect("just pushed").1
    }

    pub(crate) fn note_write(&mut self, key: usize, kind: DepthWriteKind) {
        let s = self.entry_mut(key);
        s.depth_write_epoch = s.depth_write_epoch.wrapping_add(1);
        s.synced_epoch = None;
        s.synced_sub = None;
        s.last_write = Some(kind);
    }

    pub(crate) fn should_skip_twin_in(&self, key: usize, sub: [u32; 6], enabled: bool) -> bool {
        if !enabled {
            return false;
        }
        let Some((_, s)) = self.entries.iter().find(|(k, _)| *k == key) else {
            return false;
        };
        !s.in_uav
            && s.synced_epoch == Some(s.depth_write_epoch)
            && s.synced_sub.is_some_and(|held| sub_covers(held, sub))
    }

    pub(crate) fn record_twin_in(&mut self, key: usize, sub: [u32; 6]) {
        let s = self.entry_mut(key);
        s.synced_epoch = Some(s.depth_write_epoch);
        s.synced_sub = Some(sub);
        s.in_uav = true;
    }

    pub(crate) fn record_twin_out(&mut self, key: usize, sub: [u32; 6]) {
        let s = self.entry_mut(key);
        s.in_uav = false;
        // Only preserve the clean epoch if `twin_out` copied back a range
        // covering what `twin_in` synced; otherwise force the next `twin_in`.
        if s.synced_epoch == Some(s.depth_write_epoch)
            && s.synced_sub.is_some_and(|held| sub_covers(sub, held))
        {
            s.synced_sub = Some(sub);
        } else {
            s.synced_epoch = None;
            s.synced_sub = None;
        }
    }

    #[inline]
    pub(super) fn clear(&mut self) {
        self.entries.clear();
    }
}

pub(super) struct RecordBuf {
    pub(super) entries: Vec<(Arc<HostTexture>, [u32; 6], u32)>,
    pub(super) away: Vec<(Arc<HostTexture>, u32)>,
    pub(super) used_pipeline_ptrs: Vec<usize>,
    pub(super) pipelines: BTreeSet<String>,
    pub(super) twin_sync: DepthTwinTracker,
}

impl Default for RecordBuf {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            away: Vec::new(),
            used_pipeline_ptrs: Vec::with_capacity(64),
            pipelines: BTreeSet::new(),
            twin_sync: DepthTwinTracker::default(),
        }
    }
}

impl RecordBuf {
    #[inline]
    pub(super) fn clear(&mut self) {
        self.entries.reuse();
        self.away.reuse();
        self.used_pipeline_ptrs.clear();
        self.pipelines.clear();
        self.twin_sync.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::DepthTwinTracker;
    use crate::barriers::{DepthWriteKind, WHOLE};

    #[test]
    fn clean_twin_in_skips_only_after_matching_sync_and_invalidates_on_every_write_kind() {
        let key = 0x1000;
        let sub_mip0 = [0, 1, 0, 1, 0, 1];
        let mut t = DepthTwinTracker::default();

        // First twin_in on a list must never skip.
        assert!(!t.should_skip_twin_in(key, WHOLE, true));
        t.record_twin_in(key, WHOLE);
        // While still in_uav, never skip.
        assert!(!t.should_skip_twin_in(key, WHOLE, true));
        // After twin_out covers WHOLE with no intervening writes, twin_in may skip.
        t.record_twin_out(key, WHOLE);
        assert!(t.should_skip_twin_in(key, WHOLE, true));
        assert!(t.should_skip_twin_in(key, sub_mip0, true));
        // Disabled switch never skips.
        assert!(!t.should_skip_twin_in(key, WHOLE, false));

        // Every audited write kind must immediately invalidate the clean epoch.
        for kind in [
            DepthWriteKind::Dsv,
            DepthWriteKind::Rtv,
            DepthWriteKind::ClearOrDiscard,
            DepthWriteKind::CopyDest,
            DepthWriteKind::ResolveDest,
            DepthWriteKind::Uav,
            DepthWriteKind::Common,
        ] {
            t.note_write(key, kind);
            assert!(!t.should_skip_twin_in(key, WHOLE, true), "{kind:?} must invalidate twin sync");
            t.record_twin_in(key, WHOLE);
            t.record_twin_out(key, WHOLE);
            assert!(t.should_skip_twin_in(key, WHOLE, true), "{kind:?} re-sync must restore clean state");
        }
    }

    #[test]
    fn partial_subresource_mismatch_and_clear_force_resync() {
        let key = 0x2000;
        let mip0 = [0, 1, 0, 1, 0, 1];
        let mip1 = [1, 1, 0, 1, 0, 1];
        let mut t = DepthTwinTracker::default();

        t.record_twin_in(key, mip0);
        t.record_twin_out(key, mip0);
        assert!(t.should_skip_twin_in(key, mip0, true));
        assert!(!t.should_skip_twin_in(key, mip1, true));
        assert!(!t.should_skip_twin_in(key, WHOLE, true));

        // Partial twin_out that doesn't cover synced WHOLE must invalidate.
        t.record_twin_in(key, WHOLE);
        t.record_twin_out(key, mip0);
        assert!(!t.should_skip_twin_in(key, WHOLE, true));
        assert!(!t.should_skip_twin_in(key, mip0, true));

        // Reset/clear must drop all tracked epochs.
        t.record_twin_in(key, WHOLE);
        t.record_twin_out(key, WHOLE);
        assert!(t.should_skip_twin_in(key, WHOLE, true));
        t.clear();
        assert!(!t.should_skip_twin_in(key, WHOLE, true));
    }
}
