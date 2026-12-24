//! Opt-in `ExecuteIndirect` draw coalescing (`LARP_EI_COALESCE=1`, default OFF).
//! Packs consecutive identical-state draws that differ only in root `user_data`
//! constants into an indirect argument buffer when `pending_count >= 4`.

use std::sync::OnceLock;
use windows::Win32::Graphics::Direct3D12::ID3D12CommandSignature;

#[allow(dead_code)]
#[inline]
pub(crate) fn ei_coalesce_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_EI_COALESCE").as_deref() == Ok("1"))
}

#[allow(dead_code)]
pub(crate) const COALESCE_THRESHOLD: usize = 4;

#[allow(dead_code)]
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum EiDrawKind {
    DrawIndexed,
    Draw,
    DispatchMesh,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) struct CommandSigKey {
    pub(crate) root_sig_raw: usize,
    pub(crate) user_data_param: u32,
    pub(crate) user_data_dwords: u32,
    pub(crate) kind: EiDrawKind,
}

#[derive(Default)]
pub(crate) struct CommandSignatureCache {
    entries: crate::host::FastMap<CommandSigKey, ID3D12CommandSignature>,
}

impl CommandSignatureCache {
    #[allow(dead_code)]
    pub(crate) fn get(&self, key: &CommandSigKey) -> Option<&ID3D12CommandSignature> {
        self.entries.get(key)
    }

    #[allow(dead_code)]
    pub(crate) fn insert(&mut self, key: CommandSigKey, sig: ID3D12CommandSignature) {
        self.entries.insert(key, sig);
    }
}

#[allow(dead_code)]
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct PendingEiDraw {
    pub(crate) constants: Vec<u32>,
    pub(crate) args: [u32; 5],
}

#[allow(dead_code)]
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum FlushAction {
    Empty,
    EmitDirect(usize),
    EmitExecuteIndirect { count: usize, forget_param: u32 },
}

#[allow(dead_code)]
#[derive(Default)]
pub(crate) struct PendingEiBatch {
    pub(crate) key: Option<CommandSigKey>,
    pub(crate) draws: Vec<PendingEiDraw>,
}

#[allow(dead_code)]
impl PendingEiBatch {
    pub(crate) fn push_or_flush(
        &mut self,
        key: CommandSigKey,
        draw: PendingEiDraw,
    ) -> Option<FlushAction> {
        if self.key.is_some_and(|k| k != key) {
            let action = self.flush();
            self.key = Some(key);
            self.draws.push(draw);
            return Some(action);
        }
        self.key = Some(key);
        self.draws.push(draw);
        None
    }

    pub(crate) fn flush(&mut self) -> FlushAction {
        let count = self.draws.len();
        let key = self.key.take();
        self.draws.clear();
        if count == 0 {
            return FlushAction::Empty;
        }
        if count < COALESCE_THRESHOLD {
            return FlushAction::EmitDirect(count);
        }
        let forget_param = key.map_or(0, |k| k.user_data_param);
        FlushAction::EmitExecuteIndirect { count, forget_param }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ei_coalesce_falls_back_below_threshold_and_forgets_param_on_flush() {
        let key = CommandSigKey {
            root_sig_raw: 0x1000,
            user_data_param: 3,
            user_data_dwords: 4,
            kind: EiDrawKind::DrawIndexed,
        };
        let mut batch = PendingEiBatch::default();
        for i in 0..3 {
            assert_eq!(
                batch.push_or_flush(key, PendingEiDraw { constants: vec![i], args: [36, 1, 0, 0, 0] }),
                None
            );
        }
        // < 4 draws -> direct fallback.
        assert_eq!(batch.flush(), FlushAction::EmitDirect(3));
        assert_eq!(batch.flush(), FlushAction::Empty);

        // >= 4 draws -> ExecuteIndirect + forget(false, user_data_param).
        for i in 0..4 {
            assert_eq!(
                batch.push_or_flush(key, PendingEiDraw { constants: vec![i], args: [36, 1, 0, 0, 0] }),
                None
            );
        }
        let alt_key = CommandSigKey { root_sig_raw: 0x2000, ..key };
        let action = batch.push_or_flush(
            alt_key,
            PendingEiDraw { constants: vec![9], args: [36, 1, 0, 0, 0] },
        );
        assert_eq!(action, Some(FlushAction::EmitExecuteIndirect { count: 4, forget_param: 3 }));
        // The newly pushed draw under `alt_key` remains buffered and flushes direct.
        assert_eq!(batch.flush(), FlushAction::EmitDirect(1));
    }
}
