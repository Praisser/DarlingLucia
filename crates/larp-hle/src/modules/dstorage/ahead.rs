//! Win32 startup load-manifest pre-reader (`LARP_DSTORAGE_AHEAD`).
//!
//! Sorts recorded startup read spans by `(file_id, byte_offset)` (C-SCAN
//! sequential order), coalesces adjacent ranges, and enforces a host-RAM
//! watermark so pre-reading never pushes 16-24 GB systems into pagefile thrash.
//! Uses Win32 `FileExt::seek_read` (no `posix_fadvise`).

use std::sync::OnceLock;

/// Maximum pre-read budget on systems with `>= 22 GiB` RAM (1.5 GiB).
pub const BUDGET_24G_BYTES: u64 = 1536 * 1024 * 1024;
/// Maximum pre-read budget on `16 GiB`-class systems (512 MiB).
pub const BUDGET_16G_BYTES: u64 = 512 * 1024 * 1024;
/// Minimum pre-read gap to coalesce two consecutive spans in the same file.
pub const COALESCE_GAP_BYTES: u64 = 64 * 1024;

/// One recorded startup read range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadSpan {
    pub file_id: u32,
    pub offset: u64,
    pub len: u64,
}

/// Returns whether startup load-manifest pre-reading is enabled (`LARP_DSTORAGE_AHEAD`, default ON).
pub fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("LARP_DSTORAGE_AHEAD")
            .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
    })
}

/// Computes the safe pre-read byte cap for the host's installed RAM (in GiB).
#[inline]
pub fn ram_watermark_bytes(total_ram_gib: Option<u64>) -> u64 {
    match total_ram_gib {
        Some(gb) if gb >= 22 => BUDGET_24G_BYTES,
        Some(gb) if gb >= 14 => BUDGET_16G_BYTES,
        _ => 256 * 1024 * 1024,
    }
}

/// Sorts `spans` in C-SCAN `(file_id, offset)` order, coalesces adjacent/overlapping
/// ranges within [`COALESCE_GAP_BYTES`], and truncates the plan at `budget_bytes`.
pub fn plan_cscan(mut spans: Vec<ReadSpan>, budget_bytes: u64) -> Vec<ReadSpan> {
    if budget_bytes == 0 || spans.is_empty() {
        return Vec::new();
    }
    spans.retain(|s| s.len > 0);
    spans.sort_unstable_by_key(|s| (s.file_id, s.offset));

    let mut merged: Vec<ReadSpan> = Vec::with_capacity(spans.len());
    for span in spans {
        if let Some(last) = merged.last_mut()
            && last.file_id == span.file_id
        {
            let last_end = last.offset.saturating_add(last.len);
            if span.offset <= last_end.saturating_add(COALESCE_GAP_BYTES) {
                let new_end = last_end.max(span.offset.saturating_add(span.len));
                last.len = new_end.saturating_sub(last.offset);
                continue;
            }
        }
        merged.push(span);
    }

    let mut out = Vec::new();
    let mut used = 0u64;
    for mut span in merged {
        if used >= budget_bytes {
            break;
        }
        let room = budget_bytes - used;
        if span.len > room {
            span.len = room;
        }
        used += span.len;
        out.push(span);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cscan_sorts_coalesces_and_respects_watermark() {
        let spans = vec![
            ReadSpan { file_id: 2, offset: 4096, len: 1024 },
            ReadSpan { file_id: 1, offset: 128 * 1024, len: 4096 },
            ReadSpan { file_id: 1, offset: 0, len: 8192 },
            ReadSpan { file_id: 1, offset: 16 * 1024, len: 4096 },
            ReadSpan { file_id: 1, offset: 512 * 1024, len: 0 },
        ];
        let plan = plan_cscan(spans, 25_000);
        assert_eq!(plan.len(), 3);
        assert_eq!(plan[0], ReadSpan { file_id: 1, offset: 0, len: 20480 });
        assert_eq!(plan[1], ReadSpan { file_id: 1, offset: 128 * 1024, len: 4096 });
        assert_eq!(plan[2], ReadSpan { file_id: 2, offset: 4096, len: 424 });
        assert_eq!(ram_watermark_bytes(Some(24)), BUDGET_24G_BYTES);
        assert_eq!(ram_watermark_bytes(Some(16)), BUDGET_16G_BYTES);
        assert_eq!(ram_watermark_bytes(Some(8)), 256 * 1024 * 1024);
    }
}
