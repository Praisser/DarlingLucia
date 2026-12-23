//! Consolidated per-list recording buffers split from `host.rs` to reduce
//! per-list `Mutex` count and `HostList::clear()` lock acquisitions.

use std::collections::BTreeSet;
use std::sync::Arc;

use crate::resource::HostTexture;
use crate::host::Reuse;

pub(super) struct RecordBuf {
    pub(super) entries: Vec<(Arc<HostTexture>, [u32; 6], u32)>,
    pub(super) away: Vec<(Arc<HostTexture>, u32)>,
    pub(super) used_pipeline_ptrs: Vec<usize>,
    pub(super) pipelines: BTreeSet<String>,
}

impl Default for RecordBuf {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            away: Vec::new(),
            used_pipeline_ptrs: Vec::with_capacity(64),
            pipelines: BTreeSet::new(),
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
    }
}
