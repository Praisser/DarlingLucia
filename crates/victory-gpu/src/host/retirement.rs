//! Deferred host ownership, in publication order across all shards.

use std::cell::Cell;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::Instant;

const MAX_SHARDS: usize = 32;
const INSERT_SAMPLE_INTERVAL: u32 = 64;

static NEXT_SHARD: AtomicUsize = AtomicUsize::new(0);
thread_local! {
    // Assign once per thread, independent of Windows thread ID alignment.
    static SHARD: usize = NEXT_SHARD.fetch_add(1, Ordering::Relaxed);
    static INSERT_SAMPLE: Cell<u32> = const { Cell::new(0) };
}

pub(super) fn deferred_epoch(
    queued: u64,
    started: &AtomicU64,
    finished: &AtomicU64,
    lag: impl FnOnce() -> u64,
) -> Option<u64> {
    // Queued work gets the next submission numbers. Preserve the order of
    // the queued/started/finished reads as jobs move from the queue to host.
    let epoch = started.load(Ordering::Acquire) + queued;
    (lag() != 0 || epoch > finished.load(Ordering::Acquire)).then_some(epoch)
}

struct Entry<T> {
    epoch: u64,
    order: u64,
    object: T,
}

#[derive(Clone, Copy, Default)]
struct Stats {
    inserts: u64,
    high_water: usize,
    insert_samples: u64,
    insert_wait_ns: u64,
    insert_hold_ns: u64,
    drain_visits: u64,
    drained: u64,
    drain_wait_ns: u64,
    drain_hold_ns: u64,
    drain_work_ns: u64,
}

struct Pending<T> {
    entries: VecDeque<Entry<T>>,
    stats: Stats,
}

#[repr(align(128))]
struct Shard<T>(Mutex<Pending<T>>);

impl<T> Shard<T> {
    fn lock(&self) -> MutexGuard<'_, Pending<T>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

struct DrainLock<'a, T> {
    pending: MutexGuard<'a, Pending<T>>,
    acquired: Option<Instant>,
    ready: usize,
}

impl<T> Drop for DrainLock<'_, T> {
    fn drop(&mut self) {
        if let Some(acquired) = self.acquired {
            self.pending.stats.drain_hold_ns += elapsed_ns(acquired);
        }
    }
}

pub(super) struct Queue<T> {
    shards: Box<[Shard<T>]>,
    diagnostics: bool,
    last_report_ms: AtomicU64,
}

impl<T> Queue<T> {
    #[allow(dead_code)]
    pub(super) fn try_len(&self) -> usize {
        self.shards
            .iter()
            .map(|s| s.0.try_lock().map_or(0, |b| b.entries.len()))
            .sum()
    }

    pub(super) fn configured() -> Self {
        let shards = shard_count(std::env::var("VICTORY_RETIRE_SHARDS").ok().as_deref());
        let diagnostics = std::env::var_os("VICTORY_RETIRE_DIAGNOSTICS").is_some_and(|v| v == "1");
        if shards > 1 {
            tracing::info!(shards, "sharded deferred host retirement enabled (VICTORY_RETIRE_SHARDS)");
        }
        Self::new(shards, diagnostics)
    }

    fn new(shards: usize, diagnostics: bool) -> Self {
        Self {
            shards: (0..shards)
                .map(|_| {
                    Shard(Mutex::new(Pending {
                        entries: VecDeque::new(),
                        stats: Stats::default(),
                    }))
                })
                .collect(),
            diagnostics,
            last_report_ms: AtomicU64::new(0),
        }
    }

    pub(super) fn push(&self, epoch: u64, object: T, deferred: &AtomicU64) {
        let shard = if self.shards.len() == 1 {
            0
        } else {
            SHARD.with(|id| *id & (self.shards.len() - 1))
        };
        self.push_to(shard, epoch, object, deferred);
    }

    fn push_to(&self, shard: usize, epoch: u64, object: T, deferred: &AtomicU64) {
        let sample = self.diagnostics
            && INSERT_SAMPLE.with(|sample| {
                let n = sample.get();
                sample.set(n.wrapping_add(1));
                n % INSERT_SAMPLE_INTERVAL == 0
            });
        let waiting = sample.then(Instant::now);
        let mut pending = self.shards[shard].lock();
        let acquired = waiting.map(|waiting| {
            let now = Instant::now();
            pending.stats.insert_samples += 1;
            pending.stats.insert_wait_ns += (now - waiting).as_nanos() as u64;
            now
        });
        let order = deferred.fetch_add(1, Ordering::Relaxed);
        pending.entries.push_back(Entry {
            epoch,
            order,
            object,
        });
        if self.diagnostics {
            pending.stats.inserts += 1;
            pending.stats.high_water = pending.stats.high_water.max(pending.entries.len());
            if let Some(acquired) = acquired {
                pending.stats.insert_hold_ns += elapsed_ns(acquired);
            }
        }
    }

    pub(super) fn take_buried(&self, finished: u64, lag: u64) -> Vec<T> {
        let mut done = self.take_ready(finished.saturating_sub(lag));
        if self.shards.len() > 1 {
            done.sort_unstable_by_key(|entry| entry.order);
        }
        done.into_iter().map(|entry| entry.object).collect()
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) fn bury(&self, finished: u64, lag: u64) {
        for object in self.take_buried(finished, lag) {
            drop(object);
        }
    }

    fn take_ready(&self, through: u64) -> Vec<Entry<T>> {
        let mut locks = [const { None }; MAX_SHARDS];
        let mut blocked = None;
        for (slot, shard) in locks.iter_mut().zip(&self.shards) {
            let waiting = self.diagnostics.then(Instant::now);
            let mut pending = shard.lock();
            let acquired = waiting.map(|waiting| {
                let now = Instant::now();
                pending.stats.drain_visits += 1;
                pending.stats.drain_wait_ns += (now - waiting).as_nanos() as u64;
                now
            });
            let ready = pending
                .entries
                .iter()
                .take_while(|entry| entry.epoch <= through)
                .count();
            if let Some(entry) = pending.entries.get(ready) {
                blocked = Some(blocked.map_or(entry.order, |order: u64| order.min(entry.order)));
            }
            if let Some(acquired) = acquired {
                pending.stats.drain_work_ns += elapsed_ns(acquired);
            }
            *slot = Some(DrainLock {
                pending,
                acquired,
                ready,
            });
        }

        let locks = &mut locks[..self.shards.len()];
        let mut done = Vec::new();
        for slot in locks {
            let mut lock = slot.take().unwrap();
            let extracting = self.diagnostics.then(Instant::now);
            let mut n = lock.ready;
            if self.shards.len() > 1
                && let Some(order) = blocked
            {
                n = n.min(
                    lock.pending
                        .entries
                        .partition_point(|entry| entry.order < order),
                );
            }
            done.extend(lock.pending.entries.drain(..n));
            if let Some(extracting) = extracting {
                lock.pending.stats.drained += n as u64;
                lock.pending.stats.drain_work_ns += elapsed_ns(extracting);
            }
        }
        done
    }

    pub(super) fn report(&self, finished: u64) {
        if !self.diagnostics {
            return;
        }
        let now = super::now_ms();
        let last = self.last_report_ms.load(Ordering::Relaxed);
        if now.saturating_sub(last) < 5_000
            || self
                .last_report_ms
                .compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed)
                .is_err()
        {
            return;
        }
        for (index, shard) in self.shards.iter().enumerate() {
            let (depth, oldest, stats) = {
                let pending = shard.lock();
                (
                    pending.entries.len(),
                    pending.entries.front().map(|e| e.epoch),
                    pending.stats,
                )
            };
            tracing::info!(
                target: "victory_gpu::retirement",
                shard = index,
                shards = self.shards.len(),
                finished,
                pending = depth,
                oldest_epoch = ?oldest,
                oldest_age_submissions = ?oldest.map(|epoch| finished.saturating_sub(epoch)),
                inserts = stats.inserts,
                high_water = stats.high_water,
                insert_samples = stats.insert_samples,
                insert_wait_ns = stats.insert_wait_ns,
                insert_hold_ns = stats.insert_hold_ns,
                drain_visits = stats.drain_visits,
                drained = stats.drained,
                drain_wait_ns = stats.drain_wait_ns,
                drain_hold_ns = stats.drain_hold_ns,
                drain_work_ns = stats.drain_work_ns,
                "deferred retirement queue"
            );
        }
    }
}

fn elapsed_ns(since: Instant) -> u64 {
    since.elapsed().as_nanos() as u64
}

fn shard_count(value: Option<&str>) -> usize {
    match value.and_then(|s| s.parse::<usize>().ok()) {
        Some(n @ (4 | 8 | 16 | 32)) => n,
        _ => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::{Rc, Weak};
    use std::sync::Barrier;

    #[test]
    fn retired_d3d12_resource_survives_in_flight_copy() {
        use windows::Win32::Graphics::Direct3D12::*;
        use windows::core::Interface;

        let host = super::super::host().expect("D3D12 device");
        let (source, source_data) = host.shared_buffer(65536).expect("source buffer");
        let (dest, dest_data) = host.shared_buffer(65536).expect("destination buffer");
        let observer = source.clone();
        let retired = Queue::new(16, false);
        let deferred = AtomicU64::new(0);
        // SAFETY: both mappings and command objects stay live across the copy.
        unsafe {
            source_data.write(0x5a);
            let queue: ID3D12CommandQueue = host.device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC::default()).unwrap();
            let allocator: ID3D12CommandAllocator = host.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
            let list: ID3D12GraphicsCommandList = host.device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).unwrap();
            let gate: ID3D12Fence = host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            let finished: ID3D12Fence = host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            list.CopyBufferRegion(&dest, 0, &source, 0, 1);
            list.Close().unwrap();
            queue.Wait(&gate, 1).unwrap();
            queue.ExecuteCommandLists(&[Some(list.cast().unwrap())]);
            queue.Signal(&finished, 1).unwrap();
            retired.push(1, source, &deferred);
            let before = finished.GetCompletedValue();
            retired.bury(before, 0);
            let in_flight_refs = super::super::references(&observer);
            gate.Signal(1).unwrap();
            assert_eq!(before, 0);
            assert_eq!(in_flight_refs, 2);
            let start = std::time::Instant::now();
            while finished.GetCompletedValue() == 0 {
                assert!(start.elapsed() < std::time::Duration::from_secs(5), "GPU copy timed out");
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            assert_eq!(finished.GetCompletedValue(), 1);
            drop(list);
            retired.bury(1, 0);
            assert_eq!(super::super::references(&observer), 1);
            assert_eq!(dest_data.read(), 0x5a);
        }
    }

    #[test]
    fn configured_shard_counts() {
        for n in [1, 4, 8, 16, 32] {
            assert_eq!(shard_count(Some(&n.to_string())), n);
        }
        for value in [
            None,
            Some(""),
            Some("0"),
            Some("2"),
            Some("3"),
            Some("64"),
            Some("x"),
        ] {
            assert_eq!(shard_count(value), 1);
        }
    }

    #[test]
    fn queued_submissions_and_lag() {
        let started = AtomicU64::new(10);
        let finished = AtomicU64::new(9);
        assert_eq!(deferred_epoch(0, &started, &finished, || 0), Some(10));
        finished.store(10, Ordering::Release);
        assert_eq!(deferred_epoch(0, &started, &finished, || 0), None);
        assert_eq!(deferred_epoch(3, &started, &finished, || 0), Some(13));
        assert_eq!(deferred_epoch(0, &started, &finished, || 16), Some(10));
        started.store(11, Ordering::Release);
        assert_eq!(deferred_epoch(3, &started, &finished, || 16), Some(14));

        let calls = Mutex::new(Vec::new());
        let queue = Queue::new(4, false);
        let deferred = AtomicU64::new(0);
        queue.push(0, DropLog(&calls, 0), &deferred);
        queue.push(1, DropLog(&calls, 1), &deferred);
        queue.push(13, DropLog(&calls, 13), &deferred);
        queue.bury(1, 16);
        assert_eq!(*calls.lock().unwrap(), [0]);
        queue.bury(17, 16);
        assert_eq!(*calls.lock().unwrap(), [0, 1]);
        queue.bury(28, 16);
        assert_eq!(*calls.lock().unwrap(), [0, 1]);
        queue.bury(29, 16);
        assert_eq!(*calls.lock().unwrap(), [0, 1, 13]);
    }

    struct DropLog<'a>(&'a Mutex<Vec<usize>>, usize);

    impl Drop for DropLog<'_> {
        fn drop(&mut self) {
            self.0.lock().unwrap().push(self.1);
        }
    }

    #[allow(dead_code)]
    enum Ownership<'a> {
        Wrapper(Box<DropLog<'a>>),
        Resource(DropLog<'a>),
    }

    #[test]
    fn all_shard_counts_match_one_fifo_including_cross_type_order() {
        for shards in [1, 4, 8, 16, 32] {
            let calls = Mutex::new(Vec::new());
            let queue = Queue::new(shards, false);
            let deferred = AtomicU64::new(0);
            let mut old = VecDeque::new();
            let mut expected = Vec::new();
            for (group, (epochs, finished)) in [
                (&[1, 8, 0, 2][..], 2),
                (&[4, 11, 6][..], 8),
                (&[10, 7][..], 10),
                (&[][..], 11),
            ]
            .into_iter()
            .enumerate()
            {
                for (offset, &epoch) in epochs.iter().enumerate() {
                    let id = group * 4 + offset;
                    let object = DropLog(&calls, id);
                    let object = if offset % 2 == 0 {
                        Ownership::Wrapper(Box::new(object))
                    } else {
                        Ownership::Resource(object)
                    };
                    queue.push_to((id + 1) % shards, epoch, object, &deferred);
                    old.push_back((epoch, id));
                }
                let ready = old
                    .iter()
                    .take_while(|(epoch, _)| *epoch <= finished)
                    .count();
                expected.extend(old.drain(..ready).map(|(_, id)| id));
                queue.bury(finished, 0);
                assert_eq!(
                    *calls.lock().unwrap(),
                    expected,
                    "{shards} shards after {finished}"
                );
            }
            assert_eq!(deferred.load(Ordering::Relaxed), 9);
            assert!(
                queue
                    .shards
                    .iter()
                    .all(|shard| shard.lock().entries.is_empty())
            );
        }
    }

    #[test]
    fn concurrent_producers_and_drainers_drop_each_entry_once() {
        const PRODUCERS: usize = 4;
        const ROUNDS: usize = 64;
        let calls = Mutex::new(Vec::new());
        let queue = Queue::new(4, false);
        let deferred = AtomicU64::new(0);
        let barrier = Barrier::new(PRODUCERS + 2);
        std::thread::scope(|scope| {
            for producer in 0..PRODUCERS {
                let (barrier, queue, calls, deferred) = (&barrier, &queue, &calls, &deferred);
                scope.spawn(move || {
                    for round in 0..ROUNDS {
                        barrier.wait();
                        queue.push_to(
                            producer,
                            (round % 5) as u64,
                            DropLog(calls, producer * ROUNDS + round),
                            deferred,
                        );
                        barrier.wait();
                    }
                });
            }
            for _ in 0..2 {
                scope.spawn(|| {
                    for _ in 0..ROUNDS {
                        barrier.wait();
                        queue.bury(4, 3);
                        barrier.wait();
                    }
                });
            }
        });
        {
            let calls = calls.lock().unwrap();
            assert_eq!(calls.len(), PRODUCERS * 2);
            assert!(calls.iter().all(|id| id % ROUNDS < 2));
        }
        queue.bury(7, 3);
        assert_eq!(
            deferred.load(Ordering::Relaxed),
            (PRODUCERS * ROUNDS) as u64
        );
        let mut calls = calls.lock().unwrap();
        calls.sort_unstable();
        assert!(calls.iter().copied().eq(0..PRODUCERS * ROUNDS));
    }

    struct Reenter {
        queue: Weak<Queue<Reenter>>,
        deferred: Rc<AtomicU64>,
        calls: Rc<Cell<u32>>,
        retire_another: bool,
    }

    impl Drop for Reenter {
        fn drop(&mut self) {
            let Some(queue) = self.queue.upgrade() else {
                return;
            };
            assert!(queue.shards.iter().all(|shard| shard.0.try_lock().is_ok()));
            self.calls.set(self.calls.get() + 1);
            if self.retire_another {
                queue.push_to(
                    3,
                    1,
                    Self {
                        queue: self.queue.clone(),
                        deferred: self.deferred.clone(),
                        calls: self.calls.clone(),
                        retire_another: false,
                    },
                    &self.deferred,
                );
            }
        }
    }

    #[test]
    fn destruction_can_retire_again_after_all_locks_are_released() {
        let deferred = Rc::new(AtomicU64::new(0));
        let calls = Rc::new(Cell::new(0));
        let queue = Rc::new(Queue::new(4, true));
        queue.push_to(
            0,
            1,
            Reenter {
                queue: Rc::downgrade(&queue),
                deferred: deferred.clone(),
                calls: calls.clone(),
                retire_another: true,
            },
            &deferred,
        );
        queue.bury(1, 0);
        assert_eq!(calls.get(), 1);
        let pending = queue.shards[3].lock();
        assert_eq!(pending.stats.inserts, 1);
        assert_eq!(pending.stats.high_water, 1);
        assert_eq!(pending.stats.drained, 0);
        assert_eq!(pending.entries.len(), 1);
        drop(pending);
        queue.bury(1, 0);
        assert_eq!(calls.get(), 2);
        let pending = queue.shards[3].lock();
        assert_eq!(pending.stats.drain_visits, 2);
        assert_eq!(pending.stats.drained, 1);
        assert!(pending.entries.is_empty());
    }
}
