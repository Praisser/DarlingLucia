//! 64 KiB page-bucketed watch index for `HeapPass` (`LARP_HEAP_WATCH_INDEX`, default ON).
//!
//! Ported from Korok `submission/draw/heap/watch.rs`. Avoids linear scanning of
//! `Picks::by_watch` (~80k watched descriptor ranges) on every `HeapPass` when
//! only a few memory pages changed.

use std::ops::RangeInclusive;
use std::sync::OnceLock;

use crate::host::{FastMap, FastSet};

pub(crate) type Watch = (u64, u64);
pub(crate) const PAGE: u64 = 4096;

const ALWAYS: u64 = u64::MAX;
const MAX_PAGES: u64 = 16;
const REFS_MOST: usize = 1 << 19;
const CANDIDATES_MOST: usize = 1 << 16;
const MAX_PROBES: u64 = 4096;
const MAX_CAPACITY_BYTES: usize = 64 << 20;

#[inline]
pub(crate) fn heap_watch_index_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        !matches!(
            std::env::var("LARP_HEAP_WATCH_INDEX").ok().as_deref().map(str::trim),
            Some("0" | "false" | "off" | "no" | "FALSE" | "OFF" | "NO")
        )
    })
}

fn pages((start, end): Watch) -> Option<RangeInclusive<u64>> {
    (start < end).then(|| start / PAGE..=(end - 1) / PAGE)
}

fn buckets(watch: Watch) -> RangeInclusive<u64> {
    match pages(watch) {
        Some(range) if range.end() - range.start() < MAX_PAGES => range,
        _ => ALWAYS..=ALWAYS,
    }
}

fn refs_most() -> usize {
    static MOST: OnceLock<usize> = OnceLock::new();
    *MOST.get_or_init(|| refs_asked(std::env::var("LARP_HEAP_WATCH_REFS").ok().as_deref()))
}

fn refs_asked(value: Option<&str>) -> usize {
    value
        .and_then(|v| v.trim().parse().ok())
        .filter(|&refs| refs > 0)
        .unwrap_or(REFS_MOST)
}

pub(crate) struct WatchIndex {
    by_page: FastMap<u64, FastSet<Watch>>,
    scratch: Vec<Watch>,
    ranges: usize,
    refs: usize,
    capacity: usize,
    limit: usize,
}

impl WatchIndex {
    pub(crate) fn new() -> Self {
        Self {
            by_page: FastMap::default(),
            scratch: Vec::new(),
            ranges: 0,
            refs: 0,
            capacity: 0,
            limit: refs_most(),
        }
    }

    fn capacity_bytes(&self) -> usize {
        self.by_page.capacity() * size_of::<(u64, FastSet<Watch>)>()
            + (self.capacity + self.scratch.capacity()) * size_of::<Watch>()
    }

    fn insert(&mut self, watch: Watch) -> Option<()> {
        let range = buckets(watch);
        let count = (range.end() - range.start() + 1) as usize;
        if count > self.limit.saturating_sub(self.refs) {
            return None;
        }
        for page in range {
            self.by_page.try_reserve(1).ok()?;
            let at = self.by_page.entry(page).or_default();
            let before = at.capacity();
            at.try_reserve(1).ok()?;
            if !at.insert(watch) {
                return None;
            }
            self.refs += 1;
            self.capacity = self.capacity - before + at.capacity();
            if self.capacity_bytes() > MAX_CAPACITY_BYTES {
                return None;
            }
        }
        self.ranges += 1;
        Some(())
    }

    fn remove(&mut self, watch: Watch) -> Option<()> {
        for page in buckets(watch) {
            let at = self.by_page.get_mut(&page)?;
            let before = at.capacity();
            if !at.remove(&watch) {
                return None;
            }
            self.capacity -= before;
            if at.is_empty() {
                self.by_page.remove(&page);
            } else {
                self.capacity += at.capacity();
            }
            self.refs -= 1;
        }
        self.ranges -= 1;
        Some(())
    }

    #[inline]
    pub(crate) fn maintain(index: &mut Option<Self>, watch: Watch, add: bool) {
        let Some(active) = index.as_mut() else { return };
        let ok = if add {
            active.insert(watch)
        } else {
            active.remove(watch)
        };
        if ok.is_none() {
            tracing::warn!(
                refs = active.refs,
                bytes = active.capacity_bytes(),
                most = active.limit,
                "heap watch index: capacity reached; falling back to full scan"
            );
            *index = None;
        }
    }

    pub(crate) fn candidates(&mut self, joined: &[Watch], distinct: usize) -> Option<&[Watch]> {
        if self.ranges != distinct {
            return None;
        }
        let budget = (distinct / 4).clamp(64, CANDIDATES_MOST);
        let table_bytes = self.capacity_bytes() - self.scratch.capacity() * size_of::<Watch>();
        self.scratch.clear();
        let mut gather = |page| {
            if let Some(at) = self.by_page.get(&page) {
                if self.scratch.len() + at.len() > budget {
                    return None;
                }
                self.scratch.try_reserve(at.len()).ok()?;
                if table_bytes + self.scratch.capacity() * size_of::<Watch>() > MAX_CAPACITY_BYTES {
                    self.scratch = Vec::new();
                    return None;
                }
                self.scratch.extend(at.iter().copied());
            }
            Some(())
        };
        gather(ALWAYS)?;
        let mut next = 0;
        let mut left = MAX_PROBES.min(budget as u64);
        for &change in joined {
            let range = pages(change)?;
            let first = next.max(*range.start());
            let last = *range.end();
            if first > last {
                continue;
            }
            left = left.checked_sub(last - first + 1)?;
            for page in first..=last {
                gather(page)?;
            }
            next = last + 1;
        }
        self.scratch.sort_unstable();
        self.scratch.dedup();
        Some(&self.scratch)
    }
}

#[cfg(test)]
mod room_tests {
    use super::*;

    fn views_until_it_is_let_go(limit: usize, views: u64) -> Option<u64> {
        let mut index = Some(WatchIndex {
            limit,
            ..WatchIndex::new()
        });
        (0..views).find(|n| {
            WatchIndex::maintain(&mut index, (n * PAGE + 16, n * PAGE + 80), true);
            index.is_none()
        })
    }

    const THE_MOST_SEEN: u64 = 157_297;

    #[test]
    fn three_times_the_views_of_the_sessions_measured_do_not_end_the_index() {
        assert_eq!(views_until_it_is_let_go(refs_asked(None), 3 * THE_MOST_SEEN), None);
        assert_eq!(
            views_until_it_is_let_go(refs_asked(Some("262144")), 3 * THE_MOST_SEEN),
            Some(262_144)
        );
        assert_eq!(
            [Some(""), Some("0"), Some(" 9 ")].map(refs_asked),
            [REFS_MOST, REFS_MOST, 9]
        );
    }

    #[test]
    fn a_full_index_still_finds_the_views_of_a_page() {
        let mut index = WatchIndex::new();
        let views = 3 * THE_MOST_SEEN;
        for n in 0..views {
            index.insert((n * PAGE + 16, n * PAGE + 80)).expect("room");
        }
        let found = index
            .candidates(&[(7 * PAGE, 9 * PAGE)], views as usize)
            .expect("the index answers");
        assert_eq!(
            found,
            [(7 * PAGE + 16, 7 * PAGE + 80), (8 * PAGE + 16, 8 * PAGE + 80)]
        );
        assert!(
            index.capacity_bytes() <= MAX_CAPACITY_BYTES,
            "{}",
            index.capacity_bytes()
        );
    }
}
