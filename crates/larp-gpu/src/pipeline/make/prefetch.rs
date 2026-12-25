//! Retry released graphics PSOs on existing workers. Neither a hint nor a
//! retry counts as a draw, modifies disk history, or changes the wait policy.
use super::*;

// One background job leaves the other worker available on a two-worker cap.
const MAX_PENDING: u64 = 8;
const PRESSURE_RECHECK: Duration = Duration::from_secs(2);
pub(super) const NORMAL: u8 = 0;
pub(super) const HISTORY_HIT: u8 = 1;
pub(super) const BIND: u8 = 2;
const RECOVERY: u8 = 3;

pub(super) fn source(origin: u8) -> &'static str {
    match origin {
        HISTORY_HIT => "history",
        BIND => "bind",
        RECOVERY => "recovery",
        _ => "normal",
    }
}

static ADMITTED: AtomicU64 = AtomicU64::new(0);
static DEFERRED: AtomicU64 = AtomicU64::new(0);
static PRESSURE: AtomicU64 = AtomicU64::new(0);
static READY: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
static PENDING: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

pub(super) fn first_ask(p: &Pending) {
    let origin = p.origin.load(Ordering::Relaxed);
    if origin != NORMAL {
        let counts = if matches!(p.made.get(), Some(Some(_))) { &READY } else { &PENDING };
        counts[origin as usize].fetch_add(1, Ordering::Relaxed);
    }
}

pub(super) fn pressure_skip() {
    PRESSURE.fetch_add(1, Ordering::Relaxed);
}

/// The progress thread reports deltas, never per-bind messages on the list thread.
pub(super) fn report() {
    if crate::host::hitches::threshold_us() == 0 { return; }
    let take = |c: &AtomicU64| c.swap(0, Ordering::Relaxed);
    let admitted = take(&ADMITTED);
    let deferred = take(&DEFERRED);
    let pressure = take(&PRESSURE);
    let [_, history_ready, bind_ready, recovery_ready] = READY.each_ref().map(take);
    let [_, history_pending, bind_pending, recovery_pending] = PENDING.each_ref().map(take);
    if admitted | deferred | pressure | history_ready | bind_ready | recovery_ready
        | history_pending | bind_pending | recovery_pending != 0
    {
        tracing::info!(admitted, deferred, pressure, history_ready, history_pending,
            bind_ready, bind_pending, recovery_ready, recovery_pending, "larp_prefetch_v1");
    }
}

static HISTORY: Mutex<VecDeque<Arc<Pending>>> = Mutex::new(VecDeque::new());

/// Preserve the catalog's demand and seed ranking without scanning the shared
/// pipeline map or copying descriptors. Only the listed thread adds entries.
pub(super) fn remember(batch: &[Arc<Pending>]) {
    let limit = used_resident_cap().min(USED_RESIDENT_CAP) as usize;
    let mut history = HISTORY.lock().unwrap_or_else(|e| e.into_inner());
    remember_into(&mut history, batch, limit);
}

fn remember_into(history: &mut VecDeque<Arc<Pending>>, batch: &[Arc<Pending>], limit: usize) {
    let room = limit.saturating_sub(history.len());
    history.extend(batch.iter().filter(|p| {
        p.used.load(Ordering::Relaxed) && p.base.is_none() && !p.computes()
    }).take(room).cloned());
}

pub(super) fn commit_ok() -> bool {
    enough_commit(crate::host::commit_headroom())
}

fn enough_commit(headroom: Option<u64>) -> bool {
    headroom.is_some_and(|v| v >= QUAD_MIN_COMMIT_HEADROOM)
}

fn available() -> bool {
    in_world() && !shutting_down() && WORKERS.load(Ordering::Acquire) != 0
}

fn eligible(p: &Pending) -> bool {
    p.warmed.load(Ordering::Relaxed) && p.base.is_none() && !p.computes()
        && p.asked.load(Ordering::Relaxed) == u64::MAX && p.made.get().is_none()
        && p.queue_state.load(Ordering::Relaxed) == NOT_QUEUED
}

/// Promote queued work without charging WAITING twice. Never invent an
/// unlisted job for an empty, skipped, or otherwise unscheduled pipeline.
fn bind_candidate(p: &Pending) -> bool {
    let state = p.queue_state.load(Ordering::Relaxed);
    (state == QUEUED || (state == NOT_QUEUED && p.warmed.load(Ordering::Relaxed)))
        && p.base.is_none() && !p.computes()
        && p.asked.load(Ordering::Relaxed) == u64::MAX && p.made.get().is_none()
}

fn hint(queue: &mut Queue, p: &Arc<Pending>) -> Option<bool> {
    if !bind_candidate(p) { return None; }
    queue.push_hint(p, BIND)
}

/// True lets the next bind retry a transient rejection. No driver or OS
/// memory probes, worker startup, or blocking locks on a list thread.
pub(in crate::pipeline) fn on_bind(p: &Arc<Pending>) -> bool {
    if p.made.get().is_some() || p.asked.load(Ordering::Relaxed) != u64::MAX
        || p.base.is_some() || p.computes() || shutting_down()
        || KEPT_USED_RESIDENT.load(Ordering::Relaxed) >= used_resident_cap()
    {
        return false;
    }
    let defer = || {
        DEFERRED.fetch_add(1, Ordering::Relaxed);
        true
    };
    if !available() || DRAWN_VRAM_LOW.load(Ordering::Relaxed) {
        return defer();
    }
    let Ok(mut queue) = QUEUE.try_lock() else { return defer() };
    let state = p.queue_state.load(Ordering::Relaxed);
    if !available() || state == MAKING || queue.hinted.len() >= MAX_PENDING as usize
        || (state == NOT_QUEUED && waiting() >= MAX_PENDING)
    {
        return defer();
    }
    if let Some(new) = hint(&mut queue, p) {
        if new { account_queued(1); }
        ADMITTED.fetch_add(1, Ordering::Relaxed);
        AVAILABLE.notify_one();
    }
    false
}

pub(super) struct Recovery {
    remaining: VecDeque<Arc<Pending>>,
    next_probe: Instant,
    queued: usize,
}

impl Recovery {
    pub(super) fn begin() -> Self {
        let mut remaining = std::mem::take(&mut *HISTORY.lock().unwrap_or_else(|e| e.into_inner()));
        // Discard already-resident entries off the queue lock.
        remaining.retain(|p| eligible(p));
        Self { remaining, next_probe: Instant::now(), queued: 0 }
    }

    /// Called only on the progress thread after the startup hold was released.
    /// Pause under pressure, yield to real work, and visit each candidate once.
    pub(super) fn finished(&mut self, now: Instant) -> bool {
        let held = KEPT_USED_RESIDENT.load(Ordering::Relaxed);
        let cap = used_resident_cap();
        if self.remaining.is_empty() || held >= cap || shutting_down() {
            tracing::info!(queued = self.queued, remaining = self.remaining.len(),
                resident = held, "pipelines: post-warmup residency retry finished");
            return true;
        }
        if now < self.next_probe || !available() || waiting() != 0 {
            return false;
        }
        // Keep the bounded history alive across pressure spikes. There is no
        // benefit to discarding it after a fixed number of seconds at the menu.
        self.next_probe = now + PRESSURE_RECHECK;
        let commit = crate::host::commit_headroom();
        if !enough_commit(commit)
            || crate::host::available_physical_ram().is_none_or(|v| v < used_ram_floor(commit))
        {
            return false;
        }
        refresh_drawn_vram_guard();
        if DRAWN_VRAM_LOW.load(Ordering::Relaxed) {
            return false;
        }
        self.next_probe = now;
        let Ok(mut queue) = QUEUE.try_lock() else { return false };
        if !available() || waiting() != 0 {
            return false;
        }
        let added = self.enqueue_batch(&mut queue, 1);
        if added > 0 {
            self.queued += added;
            account_queued(added as u64);
            AVAILABLE.notify_one();
        }
        false
    }

    fn enqueue_batch(&mut self, queue: &mut Queue, limit: usize) -> usize {
        let count = self.remaining.len().min(limit);
        self.remaining.drain(..count).filter(|p| {
            if !eligible(p) || queue.push(p, QUEUED) != Some(true) { return false; }
            p.origin.store(RECOVERY, Ordering::Relaxed);
            true
        }).count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::tests::pending;

    fn released(name: &str) -> Arc<Pending> {
        let p = pending("vertex", name);
        p.warmed.store(true, Ordering::Relaxed);
        p
    }

    #[test]
    fn retry_preserves_rank_and_excludes_unused_compute_and_quad() {
        let high = released("high");
        let low = released("low");
        let compute = pending("compute", "compute");
        let quad = Arc::new(Pending::quad_of(&high));
        for p in [&high, &low, &compute, &quad] {
            p.used.store(true, Ordering::Relaxed);
        }
        let mut history = VecDeque::new();
        remember_into(&mut history, &[compute, released("unused"), quad, high.clone(), low], 1);
        assert_eq!(history.len(), 1);
        assert!(Arc::ptr_eq(&history[0], &high));
    }

    #[test]
    fn retry_is_bounded_and_skips_demand_that_arrived_during_recovery() {
        let requested = released("requested");
        let mut recovery = Recovery {
            remaining: VecDeque::from([requested.clone(), released("second"), released("third")]),
            next_probe: Instant::now() + PRESSURE_RECHECK,
            queued: 0,
        };
        requested.asked.store(5, Ordering::Relaxed);
        let mut queue = Queue::new();
        assert_eq!(recovery.enqueue_batch(&mut queue, 2), 1);
        assert_eq!(recovery.remaining.len(), 1);
        assert_eq!(queue.queued.len(), 1);
        assert!(!recovery.finished(Instant::now()));
        assert_eq!(recovery.remaining.len(), 1);
        assert_eq!(recovery.enqueue_batch(&mut queue, 1), 1);
        assert!(recovery.remaining.is_empty());
        assert_eq!(requested.queue_state.load(Ordering::Relaxed), NOT_QUEUED);
    }

    #[test]
    fn bind_hint_promotes_once_and_preserves_demand_priority() {
        let mut queue = Queue::new();
        let first = released("first");
        let bound = released("bound");
        assert_eq!(queue.push(&first, QUEUED), Some(true));
        assert_eq!(hint(&mut queue, &bound), Some(true));
        assert!(Arc::ptr_eq(&queue.hinted[0], &bound));
        assert_eq!(hint(&mut queue, &bound), None);
        assert_eq!(bound.asked.load(Ordering::Relaxed), u64::MAX);
        assert!(!bound.used.load(Ordering::Relaxed));
        assert_eq!(queue.push(&first, REQUESTED), Some(false));
        assert!(Arc::ptr_eq(&queue.pop(0).unwrap(), &first));
        assert!(Arc::ptr_eq(&queue.pop(0).unwrap(), &bound));
        assert!(queue.pop(0).is_none());
    }

    #[test]
    fn real_requests_precede_binds_and_history_without_replaying_stale_entries() {
        let mut queue = Queue::new();
        let bulk = released("bulk");
        let history = released("history");
        let bound = released("bound");
        let demand = released("draw");
        for p in [&bulk, &history, &bound, &demand] {
            assert_eq!(queue.push(p, QUEUED), Some(true));
        }
        assert_eq!(queue.push_hint(&history, HISTORY_HIT), Some(false));
        assert_eq!(hint(&mut queue, &bound), Some(false));
        assert_eq!(hint(&mut queue, &demand), Some(false));
        assert_eq!(queue.push(&demand, REQUESTED), Some(false));
        assert_eq!(hint(&mut queue, &demand), None);
        for expected in [&demand, &bound, &history, &bulk] {
            assert!(Arc::ptr_eq(&queue.pop(0).unwrap(), expected));
            assert_eq!(hint(&mut queue, expected), None);
        }
        assert!(queue.pop(0).is_none());
        assert_eq!(history.origin.load(Ordering::Relaxed), HISTORY_HIT);
        assert_eq!(bound.origin.load(Ordering::Relaxed), BIND);
    }

    #[test]
    fn bind_promotes_cold_catalog_work_but_cannot_schedule_skipped_or_compute_work() {
        let mut queue = Queue::new();
        let p = pending("vertex", "cold");
        assert_eq!(hint(&mut queue, &p), None);
        assert_eq!(queue.push(&p, QUEUED), Some(true));
        assert_eq!(hint(&mut queue, &p), Some(false));
        let c = pending("compute", "dispatch");
        assert_eq!(queue.push(&c, QUEUED), Some(true));
        assert_eq!(hint(&mut queue, &c), None);
        assert_eq!(c.queue_state.load(Ordering::Relaxed), QUEUED);
    }

    #[test]
    fn queued_recovery_promotes_to_first_bind_without_marking_as_drawn() {
        let bound = released("recover");
        let mut queue = Queue::new();
        let mut batch = Recovery {
            remaining: VecDeque::from([bound.clone()]),
            next_probe: Instant::now(),
            queued: 0,
        };
        assert_eq!(batch.enqueue_batch(&mut queue, 1), 1);
        assert_eq!(bound.origin.load(Ordering::Relaxed), RECOVERY);
        assert_eq!(hint(&mut queue, &bound), Some(false));
        assert_eq!(bound.asked.load(Ordering::Relaxed), u64::MAX);
        assert!(Arc::ptr_eq(&queue.pop(0).unwrap(), &bound));
        assert!(queue.pop(0).is_none());
    }

    #[test]
    fn retry_requires_commit_headroom_and_a_released_graphics_pipeline() {
        assert!(!enough_commit(None));
        assert!(!enough_commit(Some(QUAD_MIN_COMMIT_HEADROOM - 1)));
        assert!(enough_commit(Some(QUAD_MIN_COMMIT_HEADROOM)));
        assert!(!eligible(&pending("vertex", "fresh")));
        let p = released("done");
        assert!(eligible(&p));
        assert!(p.made.set(None).is_ok());
        assert!(!eligible(&p));
    }

    #[test]
    fn pressure_release_cannot_discard_a_concurrent_ask() {
        let p = released("pressured");
        p.queue_state.store(MAKING, Ordering::Relaxed);
        assert!(p.release_if_unasked(false));
        assert!(eligible(&p));
        p.queue_state.store(MAKING, Ordering::Relaxed);
        p.asked.store(1, Ordering::Relaxed);
        assert!(!p.release_if_unasked(false));
        assert_eq!(p.queue_state.load(Ordering::Relaxed), MAKING);
    }
}
