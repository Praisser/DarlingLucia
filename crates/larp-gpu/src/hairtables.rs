//! Snapshot hair colour and strand width uploads when recording the copy.
//!
//! The title fills three small textures from a buffer every frame: two of colours,
//! which the hair resolve reads, and one of widths, which the program that makes
//! the strands reads. Each character references rows whose positions can change
//! as characters come and go. At 30 fps the title can reuse the buffer before
//! submission, so a deferred copy can pair this frame's row indices with next
//! frame's colours or widths.
//!
//! The programs' descriptor table identifies the textures ([`note_with`]).
//! Subsequent uploads to any of them are read at recording in `crate::list`.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::{Acquire, Relaxed, Release}};

use crate::descriptor::View;

/// The hair resolve's programs (`CS_ResolveToGBufferTiled_0` to `_7`).
const RESOLVE: [&str; 8] = [
    "1c8165626a581de4",
    "0ccc14877cbec21e",
    "a83a0864ccef9b67",
    "738350c1a01b713a",
    "d240837d597ce9d1",
    "f7fecc64e2b98ed5",
    "0c0380d9ec648626",
    "54bcc8478432ba15",
];
/// The program that makes the strands (`CSGenerateHairVB`).
const STRANDS: &str = "72f552f4553fb5f9";

/// Where the first table (root slot 0) of the program `hash` holds the views of the
/// three textures, in bytes: the two of colours, then the widths. `None` for a program
/// that reads none of them.
pub(crate) fn views_at(hash: &str) -> Option<[Option<u64>; 3]> {
    if hash == STRANDS {
        return Some([None, None, Some(30 * 32)]);
    }
    RESOLVE.contains(&hash).then_some([Some(31 * 32), Some(32 * 32), None])
}

/// The three textures, as the last program that reads them named them (0: none yet).
struct Tables {
    slots: [AtomicUsize; 3],
    forgets: AtomicU64,
    lock: Mutex<()>,
}

static TABLES: Tables = Tables::new();

impl Tables {
    const fn new() -> Tables {
        Tables {
            slots: [const { AtomicUsize::new(0) }; 3],
            forgets: AtomicU64::new(0),
            lock: Mutex::new(()),
        }
    }

    #[cfg(test)]
    fn note(&self, views: [Option<View>; 3]) {
        self.note_with(|| views.clone());
    }

    fn note_with(&self, mut read_views: impl FnMut() -> [Option<View>; 3]) {
        for _ in 0..2 {
            let before = self.forgets.load(Acquire);
            let views = read_views();
            let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
            if self.forgets.load(Acquire) != before {
                continue;
            }
            for (table, view) in self.slots.iter().zip(views) {
                if let Some(View::Shader(resource, _)) = view {
                    table.store(resource, Release);
                }
            }
            return;
        }
    }

    fn holds(&self, resource: usize) -> bool {
        resource != 0 && self.slots.iter().any(|t| t.load(Relaxed) == resource)
    }

    fn forget(&self, resource: usize) {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        self.forgets.fetch_add(1, Release);
        for table in &self.slots {
            if table.load(Relaxed) == resource {
                table.store(0, Release);
            }
        }
    }
}

/// A program that reads the textures runs with the views `read_views` reads at [`views_at`].
pub(crate) fn note_with(read_views: impl FnMut() -> [Option<View>; 3]) {
    TABLES.note_with(read_views);
}

/// The title released the object `resource` (`crate::resource`).
pub(crate) fn forget(resource: usize) {
    if resource != 0 {
        TABLES.forget(resource);
    }
}

/// Only uploads to a known table texture need a snapshot. A destination
/// described by a placed footprint is a buffer.
pub(crate) fn read_at_recording(footprint: bool, resource: usize) -> bool {
    let read = !footprint && TABLES.holds(resource);
    if read {
        static LOGGED: std::sync::Once = std::sync::Once::new();
        LOGGED.call_once(|| tracing::info!("hair tables: snapshotting colour and width uploads at recording (#4932)"));
    }
    read
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_textures_the_last_resolve_named_are_tables() {
        let tables = Tables::new();
        assert!(!tables.holds(0) && !tables.holds(0x10));
        tables.note([Some(View::Shader(0x10, None)), Some(View::Shader(0x20, None)), None]);
        assert!(tables.holds(0x10) && tables.holds(0x20) && !tables.holds(0x30));
        tables.note([None, Some(View::Constant(0x30, 256)), None]);
        assert!(tables.holds(0x10) && tables.holds(0x20) && !tables.holds(0x30));
        tables.note([Some(View::Shader(0x40, None)), None, None]);
        assert!(tables.holds(0x40) && !tables.holds(0x10));
        // The strands' program names the widths and leaves the colours.
        tables.note([None, None, Some(View::Shader(0x50, None))]);
        assert!(tables.holds(0x50) && tables.holds(0x40) && tables.holds(0x20));
    }

    #[test]
    fn a_released_table_is_forgotten_and_only_it() {
        let tables = Tables::new();
        tables.note([Some(View::Shader(0x10, None)), Some(View::Shader(0x20, None)), None]);
        tables.forget(0x10);
        assert!(!tables.holds(0x10) && tables.holds(0x20));
        tables.forget(0x30);
        assert!(tables.holds(0x20));
        tables.note([Some(View::Shader(0x10, None)), None, None]);
        assert!(tables.holds(0x10) && tables.holds(0x20));
    }

    #[test]
    fn only_a_copy_into_a_table_texture_is_read_at_recording() {
        TABLES.note([Some(View::Shader(0x7a10, None)), Some(View::Shader(0x7a20, None)), None]);
        assert!(read_at_recording(false, 0x7a10) && read_at_recording(false, 0x7a20));
        assert!(!read_at_recording(true, 0x7a10));
        assert!(!read_at_recording(false, 0x7a30) && !read_at_recording(false, 0));
        forget(0x7a10);
        assert!(!read_at_recording(false, 0x7a10) && read_at_recording(false, 0x7a20));
        forget(0x7a20);
    }

    #[test]
    fn forget_between_lookup_and_publish_does_not_store_released_resource() {
        let tables = Tables::new();
        let mut live = true;
        let mut calls = 0;
        tables.note_with(|| {
            calls += 1;
            if live {
                live = false;
                tables.forget(0x90);
                [Some(View::Shader(0x90, None)), Some(View::Shader(0xa0, None)), None]
            } else {
                [None, Some(View::Shader(0xa0, None)), None]
            }
        });
        assert_eq!(calls, 2);
        assert!(!tables.holds(0x90), "released resource must not be re-published");
        assert!(tables.holds(0xa0), "surviving sibling should still be published");
    }
}
