#![allow(clippy::precedence)]
// Copyright (C) 2026 the Coroq contributors.
// SPDX-License-Identifier: GPL-3.0-or-later

use std::sync::atomic::AtomicBool;

use super::*;

type Entries = BTreeMap<(u64, usize), (u64, RadixHandle, Option<Arc<TestPayload>>, bool)>;

fn payload(id: u64, start: u64, len: u64) -> Arc<TestPayload> {
    Arc::new(TestPayload { id, start, end: start + len })
}

fn copy_at(entries: &Entries, address: u64, end: u64) -> Option<Option<u64>> {
    let below = entries.range(..=(address, usize::MAX)).rev();
    below.map(|(_, entry)| entry).find(|(till, ..)| *till >= end).map(|(_, _, copy, _)| copy.as_ref().map(|c| c.id))
}

fn extent_at(entries: &Entries, base: u64, end: u64) -> FastViewExtent {
    if copy_at(entries, base, end).is_some() {
        return FastViewExtent::Held;
    }
    let beginning = entries.range((base, 0)..=(base, usize::MAX)).map(|(_, entry)| entry.0);
    FastViewExtent::Past(beginning.filter(|&till| till > base).max())
}

fn id_of(found: &FastLookup<TestPayload>) -> Option<Option<u64>> {
    match found {
        FastLookup::Hit { copy, .. } => Some(Some(copy.id)),
        FastLookup::Kept(copy) => Some(Some(copy.id)),
        FastLookup::Miss { .. } => None,
        FastLookup::SlowPath => panic!("asked of the table's lock"),
    }
}

fn random(seed: &mut u64) -> u64 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    *seed
}

#[test]
fn a_buffer_elsewhere_is_found_while_another_is_changed() {
    let h = Harness::new();
    let (still, moving) = (0x2000_0000u64, 0x2040_0000u64);
    h.insert(1, still, 4 * GRANULE_SIZE, Some(payload(1, still, 4 * GRANULE_SIZE)), false);
    h.insert(2, moving, 8 * GRANULE_SIZE, Some(payload(2, moving, 8 * GRANULE_SIZE)), false);
    h.insert(3, moving, GRANULE_SIZE, Some(payload(3, moving, GRANULE_SIZE)), false);
    let mut tls = TlsCache::new();

    let mut state = h.state.write().unwrap();
    h.radix.begin_write();
    let (map, writer) = &mut *state;
    for address in [still, moving] {
        assert!(matches!(h.radix.find(&mut tls, address, address + 64), FastLookup::Hit { .. }), "nothing changed yet");
    }
    let (_, handle, ..) = map.remove(&(moving, 3)).unwrap();
    writer.remove(&h.radix, handle);

    assert_eq!(id_of(&h.radix.find(&mut tls, still, still + 64)), Some(Some(1)));
    assert_eq!(h.radix.holds(&mut tls, still, still + 64), FastViewExtent::Held);
    assert!(matches!(h.radix.find(&mut tls, moving, moving + 64), FastLookup::SlowPath), "half a change is never told");
    assert_eq!(h.radix.holds(&mut tls, moving, moving + 64), FastViewExtent::SlowPath);
    let epoch = h.radix.epoch();
    assert!(matches!(h.radix.lookup_with_tls(&mut tls, epoch, still, still + 64), FastLookup::SlowPath));

    let copy = payload(4, moving, 2 * GRANULE_SIZE);
    let handle = writer.insert(&h.radix, moving, copy.end, 3, false, Some(copy.clone()), false);
    map.insert((moving, 3), (copy.end, handle, Some(copy), false));
    assert!(matches!(h.radix.find(&mut tls, moving, moving + 64), FastLookup::SlowPath));
    h.radix.end_write();
    drop(state);
    assert_eq!(id_of(&h.radix.find(&mut tls, moving, moving + 64)), Some(Some(4)));
}

#[test]
fn a_giant_keeps_every_reader_at_the_lock_from_its_first_change() {
    let h = Harness::new();
    let (still, giant) = (0x2000_0000u64, 0x1_0000_0000u64);
    let len = (MAX_RADIX_SPAN_GRANULES + 16) * GRANULE_SIZE;
    h.insert(1, still, GRANULE_SIZE, Some(payload(1, still, GRANULE_SIZE)), false);
    let mut tls = TlsCache::new();
    h.insert(2, giant, len, Some(payload(2, giant, len)), false);
    assert!(matches!(h.radix.find(&mut tls, still, still + 64), FastLookup::SlowPath));

    let mut state = h.state.write().unwrap();
    h.radix.begin_write();
    let (map, writer) = &mut *state;
    let (_, handle, ..) = map.remove(&(giant, 2)).unwrap();
    writer.remove(&h.radix, handle);
    assert!(matches!(h.radix.find(&mut tls, giant, giant + 64), FastLookup::SlowPath), "its change is not over");
    h.radix.end_write();
    drop(state);
    assert_eq!(id_of(&h.radix.find(&mut tls, still, still + 64)), Some(Some(1)));
    assert_eq!(id_of(&h.radix.find(&mut tls, giant, giant + 64)), None);
}

#[test]
fn each_thread_counts_the_graphics_heap_s_copy_once_and_lets_it_go_with_it() {
    let h = Harness::new();
    let base = 0x4000_0000u64;
    let heap = payload(7, base, 64 * GRANULE_SIZE);
    h.insert(1, base, 64 * GRANULE_SIZE, Some(heap.clone()), true);
    let inner = base + 3 * GRANULE_SIZE + 0x100;
    h.insert(2, inner, 0x100, Some(payload(8, inner, 0x100)), false);
    let counted = Arc::strong_count(&heap);

    let mut tls = TlsCache::new();
    let mut first = None;
    for granule in [0, 1, 3, 40, 63] {
        let at = base + granule * GRANULE_SIZE + 0x400;
        assert_eq!(h.radix.holds(&mut tls, at, at + 64), FastViewExtent::Held);
        let FastLookup::Kept(copy) = h.radix.find(&mut tls, at, at + 64) else { panic!("not the thread's own answer") };
        assert!(Arc::ptr_eq(&copy, &heap) && Rc::ptr_eq(first.get_or_insert_with(|| copy.clone()), &copy));
        assert_eq!(Arc::strong_count(&heap), counted + 1);
    }
    assert_eq!(id_of(&h.radix.find(&mut tls, inner, inner + 0x100)), Some(Some(8)));
    assert_eq!(id_of(&h.radix.find(&mut tls, base + 63 * GRANULE_SIZE, base + 65 * GRANULE_SIZE)), None, "past its end");

    h.insert(3, base + 80 * GRANULE_SIZE, GRANULE_SIZE, None, false);
    let FastLookup::Kept(copy) = h.radix.find(&mut tls, base, base + 64) else { panic!("a change elsewhere took it away") };
    assert!(Rc::ptr_eq(first.as_ref().unwrap(), &copy));
    drop((first, copy));

    h.remove(1, base);
    assert_eq!(Arc::strong_count(&heap), 2, "the thread has not asked since");
    assert_eq!(id_of(&h.radix.find(&mut tls, inner, inner + 0x100)), Some(Some(8)));
    assert_eq!(Arc::strong_count(&heap), 1);
    assert_eq!(id_of(&h.radix.find(&mut tls, base, base + 64)), None);
}

#[test]
fn every_answer_is_the_table_s_before_a_change_or_after_it() {
    let h = Harness::new();
    let mut tls = TlsCache::new();
    let base = 0x8000_0000u64;
    let mut seed = 0x51CE_7A11_0DDB_A11Du64;
    let mut held = Vec::<(usize, u64)>::new();
    let (mut told, mut locked) = (0u32, 0u32);
    let mut compare = |tls: &mut TlsCache<TestPayload>, seed: &mut u64, before: &Entries, changing: bool| {
        for _ in 0..12 {
            let address = base + (random(seed) % (12 * GRANULE_SIZE) & !0xF);
            let address = before.keys().nth(random(seed) as usize % 64).filter(|_| random(seed) % 3 == 0).map_or(address, |k| k.0);
            let end = address + 1 + random(seed) % 0x1_8000;
            match h.radix.find(tls, address, end) {
                FastLookup::SlowPath if changing => locked += 1,
                FastLookup::SlowPath => assert_eq!(copy_at(before, address, end), Some(None), "{address:#x}..{end:#x}"),
                found => {
                    told += 1;
                    assert_eq!(id_of(&found), copy_at(before, address, end), "{address:#x}..{end:#x}, changing: {changing}");
                }
            }
            match h.radix.holds(tls, address, end) {
                FastViewExtent::SlowPath => assert!(changing),
                FastViewExtent::EmptyGranule => {
                    assert_eq!(extent_at(before, address, end), FastViewExtent::Past(None), "{address:#x}..{end:#x}");
                }
                extent => assert_eq!(extent, extent_at(before, address, end), "{address:#x}..{end:#x}, changing: {changing}"),
            }
        }
    };
    for step in 0..1500u64 {
        let mut state = h.state.write().unwrap();
        let before = state.0.clone();
        h.radix.begin_write();
        let (map, writer) = &mut *state;
        let gone = if held.is_empty() { 0 } else { random(&mut seed) as usize % 3 };
        for _ in 0..gone.min(held.len()) {
            let (resource, start) = held.swap_remove(random(&mut seed) as usize % held.len());
            let (_, handle, ..) = map.remove(&(start, resource)).unwrap();
            writer.remove(&h.radix, handle);
            compare(&mut tls, &mut seed, &before, true);
        }
        if held.len() < 40 && random(&mut seed) % 4 != 0 {
            let resource = 1 + step as usize;
            let start = base + (random(&mut seed) % (9 * GRANULE_SIZE) & !0xFF);
            let len = if random(&mut seed) % 4 == 0 { 1 + random(&mut seed) % (4 * GRANULE_SIZE) } else { 1 + random(&mut seed) % 0x4000 };
            let copy = (random(&mut seed) % 4 != 0).then(|| payload(step, start, len));
            let kept = copy.is_some() && random(&mut seed) % 3 == 0;
            let handle = writer.insert(&h.radix, start, start + len, resource, false, copy.clone(), kept);
            map.insert((start, resource), (start + len, handle, copy, kept));
            held.push((resource, start));
        } else if let Some(&(resource, start)) = held.first() {
            let (end, handle, copy, kept) = map.get_mut(&(start, resource)).unwrap();
            if random(&mut seed) % 2 == 0 {
                let new = payload(100_000 + step, start, *end - start);
                *kept = random(&mut seed) % 2 == 0;
                writer.set_shadow(&h.radix, handle, new.clone(), *kept);
                *copy = Some(new);
            } else {
                writer.clear_shadow(&h.radix, handle);
                (*copy, *kept) = (None, false);
            }
        }
        compare(&mut tls, &mut seed, &before, true);
        h.radix.end_write();
        drop(state);
        let after = h.state.read().unwrap();
        compare(&mut tls, &mut seed, &after.0, false);
    }
    assert!(told > 10_000 && locked > 1_000, "{told} answers told, {locked} asks sent to the lock in the middle of a change");
}

#[test]
fn readers_see_each_change_whole_and_no_buffer_given_back() {
    const READERS: usize = 6;
    const CHANGES: u64 = 4_000;
    let h = Harness::new();
    let still = [0x1000_0000u64, 0x3_0000_0000];
    for (k, start) in still.into_iter().enumerate() {
        h.insert(900 + k, start, 3 * GRANULE_SIZE, Some(payload(900 + k as u64, start, 3 * GRANULE_SIZE)), k == 0);
    }
    let places = [0x2000_0000u64, 0x2000_8000, 0x2_1000_0000, 0x2_1003_0000];
    let below = places[0] - GRANULE_SIZE;
    h.insert(800, below, 33 * GRANULE_SIZE, Some(payload(u64::MAX, below, 33 * GRANULE_SIZE)), false);
    let length = |place: usize, version: u64| 0x1000 + (version * 0x1700 + place as u64 * 0x300) % (3 * GRANULE_SIZE);
    let kept = |place: usize, version: u64| (version + place as u64) % 3 == 0;
    for (place, start) in places.into_iter().enumerate() {
        let len = length(place, 0);
        h.insert(1 + place, start, len, Some(payload(0, start, len)), kept(place, 0));
    }
    let [begun, over] = [const { AtomicU64::new(0) }; 2];
    let ended = AtomicBool::new(false);
    let start = Barrier::new(READERS + 1);

    std::thread::scope(|scope| {
        for reader in 0..READERS {
            let (h, begun, over, ended, start) = (&h, &begun, &over, &ended, &start);
            scope.spawn(move || {
                let mut tls = TlsCache::new();
                let mut seed = 0x9E37_79B9_7F4A_7C15u64 ^ (reader as u64 + 1).wrapping_mul(0xBF58_476D_1CE4_E5B9);
                let (mut seen, mut asks) = (0u64, 0u64);
                start.wait();
                while !ended.load(Ordering::Acquire) || asks < 5_000 {
                    asks += 1;
                    let k = random(&mut seed) as usize % still.len();
                    let at = still[k] + random(&mut seed) % (3 * GRANULE_SIZE - 64);
                    assert_eq!(id_of(&h.radix.find(&mut tls, at, at + 64)), Some(Some(900 + k as u64)));
                    assert_eq!(h.radix.holds(&mut tls, at, at + 64), FastViewExtent::Held);

                    let address = places[random(&mut seed) as usize % places.len()] + random(&mut seed) % 0xF00;
                    let least = over.load(Ordering::SeqCst);
                    let copy = match h.radix.find(&mut tls, address, address + 0x100) {
                        FastLookup::Hit { copy, .. } => copy,
                        FastLookup::Kept(copy) => Arc::clone(&copy),
                        FastLookup::Miss { .. } => panic!("{address:#x} is always held"),
                        FastLookup::SlowPath => h.reference_lookup(address, address + 0x100).flatten().expect("always a copy"),
                    };
                    let most = begun.load(Ordering::SeqCst);
                    assert!(copy.start <= address && address + 0x100 <= copy.end, "{copy:?} for {address:#x}");
                    assert!(copy.id >= least, "{copy:?} was given back before change {least} ended");
                    assert!(copy.id <= most && copy.id >= seen, "{copy:?} after {seen}, change {most} begun");
                    seen = copy.id;
                }
            });
        }
        start.wait();
        for version in 1..=CHANGES {
            let mut gone = Vec::new();
            {
                let mut state = h.state.write().unwrap();
                begun.store(version, Ordering::SeqCst);
                h.radix.begin_write();
                let (map, writer) = &mut *state;
                for (place, start) in places.into_iter().enumerate() {
                    let (_, handle, copy, _) = map.remove(&(start, 1 + place)).unwrap();
                    gone.extend(writer.remove(&h.radix, handle));
                    gone.extend(copy);
                }
                for (place, start) in places.into_iter().enumerate() {
                    let copy = payload(version, start, length(place, version));
                    let kept = kept(place, version);
                    let handle = writer.insert(&h.radix, start, copy.end, 1 + place, false, Some(copy.clone()), kept);
                    map.insert((start, 1 + place), (copy.end, handle, Some(copy), kept));
                }
                h.radix.end_write();
            }
            over.store(version, Ordering::SeqCst);
            drop(gone);
            for _ in 0..400 {
                std::hint::spin_loop();
            }
        }
        ended.store(true, Ordering::Release);
    });
}
