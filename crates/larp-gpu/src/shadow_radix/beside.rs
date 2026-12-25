#![allow(dead_code)]
// Copyright (C) 2026 the Coroq contributors.
// SPDX-License-Identifier: GPL-3.0-or-later

use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use super::{
    APERTURE_END, BufferRadix, DIRECT_FED_KEPT_BIT, EMPTY_CELL, FastLookup, FastViewExtent, GRANULE_LOG2, LEAF_LEN,
    LEAF_LOG2, NUM_SHARDS, RadixHeader, SHARD_BITS, SLOT_ID_MASK, SlotRecord, SplitGranule, TAG_DIRECT, TAG_SHIFT,
    TAG_SPLIT, TLS_SLOT_CAP, TlsCache,
};

const TRIES: usize = 8;
const SWEPT_EVERY: u64 = 256;
const KEPT: usize = 4;

struct KeptCopy<T> {
    word: u64,
    start: u64,
    end: u64,
    copy: Rc<Arc<T>>,
}

impl<T> KeptCopy<T> {
    fn answer(&self, address: u64, end: u64) -> FastLookup<T> {
        if self.start <= address && end <= self.end {
            FastLookup::Kept(Rc::clone(&self.copy))
        } else {
            FastLookup::Miss { empty_granule: false }
        }
    }
}

pub(crate) struct Kept<T> {
    copies: Vec<KeptCopy<T>>,
    next: usize,
    seen: u64,
}

impl<T> Kept<T> {
    pub(crate) const fn new() -> Self {
        Self { copies: Vec::new(), next: 0, seen: 0 }
    }

    fn of(&self, word: u64) -> Option<&KeptCopy<T>> {
        self.copies.iter().find(|kept| kept.word == word)
    }

    fn keep(&mut self, kept: KeptCopy<T>) {
        if self.copies.len() < KEPT {
            self.copies.push(kept);
        } else {
            self.copies[self.next % KEPT] = kept;
            self.next = (self.next + 1) % KEPT;
        }
    }
}

impl RadixHeader {
    pub(crate) fn change_none(&self) {
        self.changing_from.store(u64::MAX, Ordering::Release);
        self.changing_to.store(0, Ordering::Release);
    }

    pub(crate) fn change(&self, first: u64, last: u64) {
        if first < self.changing_from.load(Ordering::Relaxed) {
            self.changing_from.store(first, Ordering::Release);
        }
        if last > self.changing_to.load(Ordering::Relaxed) {
            self.changing_to.store(last, Ordering::Release);
        }
    }

    pub(crate) fn change_all(&self) {
        self.change(0, u64::MAX);
    }

    pub(crate) fn let_go(&self, word: u64) {
        if word & DIRECT_FED_KEPT_BIT != 0 {
            self.kept_changed.fetch_add(1, Ordering::Release);
        }
    }

    fn changes(&self, granule: u64) -> bool {
        self.changing_from.load(Ordering::Acquire) <= granule && granule <= self.changing_to.load(Ordering::Acquire)
    }
}

impl<T> TlsCache<T> {
    #[inline]
    fn follow(&mut self, header: &RadixHeader, epoch: u64) {
        let changed = header.kept_changed.load(Ordering::Acquire);
        if self.kept.seen != changed {
            self.kept.copies.clear();
            self.kept.seen = changed;
        }
        if epoch & 1 == 0 && epoch.wrapping_sub(self.epoch) >= SWEPT_EVERY {
            self.sweep_dead(epoch);
        }
    }

    fn bounds(&self, word: u64) -> Option<(u64, u64)> {
        if let Some(kept) = self.kept.of(word) {
            return Some((kept.start, kept.end));
        }
        let slot = &self.slots.as_ref()?[(word & SLOT_ID_MASK) as usize & (TLS_SLOT_CAP - 1)];
        (slot.word == word).then_some((slot.start, slot.end))
    }
}

impl<T> BufferRadix<T> {
    pub(crate) fn find(&self, tls: &mut TlsCache<T>, address: u64, end: u64) -> FastLookup<T> {
        self.settled(tls, address, |tls, word| self.answer(tls, word, address, end)).unwrap_or(FastLookup::SlowPath)
    }

    pub(crate) fn holds(&self, tls: &mut TlsCache<T>, base: u64, end: u64) -> FastViewExtent {
        self.settled(tls, base, |tls, word| self.extent(tls, word, base, end)).unwrap_or(FastViewExtent::SlowPath)
    }

    #[inline]
    fn settled<R>(
        &self,
        tls: &mut TlsCache<T>,
        address: u64,
        mut read: impl FnMut(&mut TlsCache<T>, u64) -> Option<R>,
    ) -> Option<R> {
        if address >= APERTURE_END {
            return None;
        }
        let granule = address >> GRANULE_LOG2;
        for _ in 0..TRIES {
            let epoch = self.epoch();
            if self.header.overflow_entries.load(Ordering::Acquire) != 0 {
                return None;
            }
            tls.follow(&self.header, epoch);
            let word = self.top[(granule >> LEAF_LOG2) as usize]
                .get()
                .map_or(EMPTY_CELL, |leaf| leaf[granule as usize & (LEAF_LEN - 1)].load(Ordering::Acquire));
            let found = read(tls, word);
            let changing = epoch & 1 != 0 && self.header.changes(granule);
            if self.epoch() == epoch {
                return found.filter(|_| !changing);
            }
        }
        None
    }

    #[inline]
    fn answer(&self, tls: &mut TlsCache<T>, word: u64, address: u64, end: u64) -> Option<FastLookup<T>> {
        let word = match word >> TAG_SHIFT {
            _ if word == EMPTY_CELL => return Some(FastLookup::Miss { empty_granule: true }),
            TAG_DIRECT => word,
            TAG_SPLIT => match self.split(tls, word, |split| split.find_holder(address, end))? {
                Some(run) => run.slot_word,
                None => return Some(FastLookup::Miss { empty_granule: false }),
            },
            _ => return None,
        };
        if word & DIRECT_FED_KEPT_BIT == 0 {
            return self.resolve_direct(tls, word, address, end);
        }
        if let Some(kept) = tls.kept.of(word) {
            return Some(kept.answer(address, end));
        }
        let (start, till, copy) = self.record(word, |slot| (slot.start, slot.end, slot.shadow.clone()))?;
        let kept = KeptCopy { word, start, end: till, copy: Rc::new(copy?) };
        let answer = kept.answer(address, end);
        tls.kept.keep(kept);
        Some(answer)
    }

    fn extent(&self, tls: &mut TlsCache<T>, word: u64, base: u64, end: u64) -> Option<FastViewExtent> {
        match word >> TAG_SHIFT {
            _ if word == EMPTY_CELL => Some(FastViewExtent::EmptyGranule),
            TAG_DIRECT => {
                let (start, till) = tls.bounds(word).or_else(|| self.record(word, |slot| (slot.start, slot.end)))?;
                Some(if start <= base && end <= till {
                    FastViewExtent::Held
                } else {
                    FastViewExtent::Past((start == base).then_some(till))
                })
            }
            TAG_SPLIT => self.split(tls, word, |split| {
                if split.find_holder(base, end).is_some() {
                    return FastViewExtent::Held;
                }
                let beginning = split.runs.as_slice().iter().filter(|run| run.start == base);
                FastViewExtent::Past(beginning.map(|run| run.end).max())
            }),
            _ => None,
        }
    }

    fn record<R>(&self, word: u64, read: impl FnOnce(&SlotRecord<T>) -> R) -> Option<R> {
        let slot = (word & SLOT_ID_MASK) as usize;
        let records = self.slot_shards[slot & (NUM_SHARDS - 1)].entries.read().unwrap_or_else(|e| e.into_inner());
        records.get(slot >> SHARD_BITS).filter(|record| record.word == word).map(read)
    }

    fn split<R>(&self, tls: &mut TlsCache<T>, word: u64, read: impl FnOnce(&SplitGranule) -> R) -> Option<R> {
        let id = (word & SLOT_ID_MASK) as u32;
        if let Some(split) = tls.probe_split_ref(id, word) {
            return Some(read(split));
        }
        let split = {
            let splits = self.split_shards[id as usize & (NUM_SHARDS - 1)].entries.read().unwrap_or_else(|e| e.into_inner());
            splits.get(id as usize >> SHARD_BITS)?.as_ref().filter(|split| split.word == word).map(Arc::clone)?
        };
        let found = read(&split);
        tls.insert_split(id, word, split);
        Some(found)
    }
}
