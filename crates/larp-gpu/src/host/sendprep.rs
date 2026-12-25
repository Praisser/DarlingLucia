//! Split a large immediate title submission at dependency-closed list
//! boundaries so the GPU can run one group while the CPU prepares the next.
//! Each group uses the normal late flight path. The title queue and host
//! submission locks keep the groups ordered across concurrent calls.
//!
//! A cut must keep unknown title writes and setup syncs in the first group.
//! Later preparations must neither change what an earlier preparation
//! reads nor consume writes produced by an earlier group's flight. Duplicate
//! title lists use the original batch so they share their detached recording.
//!
//! Splitting is enabled by default. LARP_SEND_AS_PREPARED=0 or off
//! disables it, and report times proposed cuts in a single submission.
//! LARP_SEND_AS_PREPARED_PARTS sets two or three groups. The three-way
//! targets are a quarter, a quarter and a half of the preparation weight.

use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use crate::object::This;

const OFF: u8 = 0;
const REPORT: u8 = 1;
const LIVE: u8 = 2;

/// Default minimum batch weight for splitting by logical CPU count: 24 on
/// `<= 12T` CPUs (lets normal gameplay submissions split early) and 256 on wider CPUs.
const fn default_min_weight_for_threads(logical: usize) -> u64 {
    if logical <= 12 {
        24
    } else if logical <= 16 {
        128
    } else {
        256
    }
}

/// A call below this weight (steps and 64 KiB units of bytes) is not split.
/// Defaults to 24 on <=12T CPUs and 256 on larger CPUs
/// (`LARP_SEND_AS_PREPARED_MIN_WEIGHT`).
fn min_weight() -> u64 {
    static MIN: OnceLock<u64> = OnceLock::new();
    *MIN.get_or_init(|| {
        std::env::var("LARP_SEND_AS_PREPARED_MIN_WEIGHT")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or_else(|| {
                let logical = std::thread::available_parallelism().map_or(8, |n| n.get());
                default_min_weight_for_threads(logical)
            })
    })
}

/// Boundaries looked at and found not closed, at most, in one call.
const MAX_TRIES: usize = 4;

/// The switch's value, read once.
fn split_max_inflight() -> u64 {
    static MAX: OnceLock<u64> = OnceLock::new();
    *MAX.get_or_init(|| {
        std::env::var("LARP_SEND_AS_PREPARED_MAX_INFLIGHT")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(2)
    })
}

fn should_split(sent: u64, max_inflight: u64, completed: impl FnOnce() -> u64) -> bool {
    max_inflight == 0 || sent < max_inflight || sent.saturating_sub(completed()) < max_inflight
}

fn mode_from_env_and_threads(raw: Option<&str>, threads: usize) -> u8 {
    match raw.unwrap_or_default().trim().to_ascii_lowercase().as_str() {
        "0" | "off" => OFF,
        "report" => REPORT,
        "" => {
            if threads <= 12 {
                OFF
            } else {
                LIVE
            }
        }
        _ => LIVE,
    }
}

fn mode() -> u8 {
    static MODE: OnceLock<u8> = OnceLock::new();
    *MODE.get_or_init(|| {
        let threads = std::thread::available_parallelism().map_or(12, |n| n.get());
        let env_val = std::env::var("LARP_SEND_AS_PREPARED").ok();
        let m = mode_from_env_and_threads(env_val.as_deref(), threads);
        if m != OFF {
            tracing::info!(
                mode = name(m),
                parts = parts(),
                min_weight = min_weight(),
                "send as prepared: {}",
                if m == REPORT {
                    "groups planned and timed, behaviour unchanged"
                } else {
                    "each group of a submission goes to the queue once prepared"
                }
            );
        }
        m
    })
}

fn name(m: u8) -> &'static str {
    match m {
        REPORT => "report",
        LIVE => "1",
        _ => "off",
    }
}

/// `LARP_SEND_AS_PREPARED_PARTS`: the most groups a call is split into.
/// Defaults to 2 on <=12T CPUs (cuts extra ExecuteCommandLists overhead while
/// still overlapping GPU work) and 3 on >12T CPUs.
fn parts() -> usize {
    static PARTS: OnceLock<usize> = OnceLock::new();
    *PARTS.get_or_init(|| {
        std::env::var("LARP_SEND_AS_PREPARED_PARTS")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(GROUPS)
            .clamp(2, 3)
    })
}

// The counters, since the start.
const CALLS: usize = 0;
const SMALL: usize = 1;
const SPLIT: usize = 2;
const GROUPS: usize = 3;
const EARLY: usize = 4;
const ADVANCE_US: usize = 5;
const SUBMITS: usize = 6;
const OUTSIDE_US: usize = 7;
const PLAN_US: usize = 8;
// Cut-offs: a boundary where a cut was due and could not be made, by the
// first reason found (in this order).
const CUT_TWICE: usize = 9;
const CUT_RUN: usize = 10;
const CUT_TITLE_WRITE: usize = 11;
const CUT_READ_REFRESH: usize = 12;
const CUT_READ_FILL: usize = 13;
const CUT_READ_HOST: usize = 14;
const CUT_READ_COPY: usize = 15;
const MISSED: usize = 16;
const LATER_BLOCKED: usize = 17;
const UNMATCHED: usize = 18;
const ORDER_BAD: usize = 19;
const DEP_UNSENT: usize = 20;
const ATTEMPTS: usize = 21;
const FALLBACK: usize = 22;
const RESCUED: usize = 23;
const UNSPLIT: usize = 24;
const N: usize = 25;

static TOTAL: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];

fn add(i: usize, n: u64) {
    TOTAL[i].fetch_add(n, Relaxed);
}

/// Says a must-be-zero event, the first few times.
fn said(counter: &str, what: std::fmt::Arguments) {
    static SAID: AtomicU64 = AtomicU64::new(0);
    if SAID.fetch_add(1, Relaxed) < 40 {
        tracing::warn!("send as prepared (LARP_SEND_AS_PREPARED={}): {counter}: {what}", name(mode()));
    }
}

#[cfg(feature = "diagnostics")]
fn reason_name(r: usize) -> &'static str {
    match r {
        CUT_TWICE => "a list named twice",
        CUT_RUN => "a later list may write unknown title memory or order the submission across queues",
        CUT_TITLE_WRITE => "a later preparation writes what an earlier list reads",
        CUT_READ_REFRESH => "a later refresh of another copy over what an earlier list's shaders write",
        CUT_READ_FILL => "a later fill reads what an earlier list writes",
        CUT_READ_HOST => "a later read on the CPU of what an earlier list writes",
        CUT_READ_COPY => "a later title buffer copy touches what an earlier list writes",
        _ => "?",
    }
}

// Read kinds of a list's steps.
const K_REFRESH: u8 = 0;
const K_FILL: u8 = 1;
const K_HOST: u8 = 2;
const K_COPY: u8 = 3;

/// What a title list's host lists do at submission, as the checks need it.
#[derive(Default)]
struct Summary {
    weight: u64,
    /// A step that may write title memory anywhere.
    run: bool,
    /// What its steps read: (copy for a refresh, else 0; from; to; kind).
    reads: Vec<(usize, usize, usize, u8)>,
    /// What it writes for later preparation to see: shaders' declared
    /// writes, read-backs, card copies (owner, from, to; owner 0 matches
    /// every copy).
    writes: Vec<(usize, usize, usize)>,
    /// Title memory its buffer copies write (from, to).
    title_writes: Vec<(usize, usize)>,
}

/// The summary of `hosts` (one title list's host lists). With `line` (the
/// flights' writes in the air, joined, and by copy), what planning may take
/// to the card is counted among the writes: copies that meet the flights'
/// writes, and the bytes other copies' flights write under a refresh (a
/// refresh followed by card copies closes them as that copy's writes).
fn summary(hosts: &[&super::HostList], line: Option<(&[(usize, usize)], &[(usize, usize, usize)])>) -> Summary {
    use super::Step;
    let mut s = Summary::default();
    for h in hosts {
        let d = h.deferred();
        s.weight += 1;
        for step in &d.copies {
            s.weight += 1;
            match step {
                &Step::Copy(dst, src, len, _) => {
                    s.weight += (len >> 16) as u64;
                    s.reads.push((0, src, src + len, K_COPY));
                    s.reads.push((0, dst, dst + len, K_COPY));
                    s.title_writes.push((dst, dst + len));
                    // A copy may move to the card when it meets a flight.
                    s.writes.push((0, dst, dst + len));
                }
                &Step::Fill(_, src, len, _) => {
                    s.weight += (len >> 16) as u64;
                    s.reads.push((0, src, src + len, K_FILL));
                }
                &Step::HostRead(src, len, _) => s.reads.push((0, src, src + len, K_HOST)),
                Step::Refresh(copy, address, len, _) | Step::Exact(copy, address, len, _) => {
                    let (from, to) = (*address, *address + *len);
                    let mine = std::sync::Arc::as_ptr(copy) as usize;
                    s.reads.push((mine, from, to, K_REFRESH));
                    if matches!(step, Step::Refresh(..))
                        && let Some((w, by)) = line
                        && super::touches_other(w, by, mine, from, to)
                    {
                        // This may update a GPU-visible copy during
                        // preparation, ahead of every list in the group.
                        s.title_writes.push((from, to));
                        for &(o, a, b) in by.iter().filter(|&&(o, a, b)| o != mine && a < to && from < b) {
                            s.writes.push((o, a.max(from), b.min(to)));
                        }
                    }
                }
                Step::GpuWrite(copy, address, len) => {
                    s.writes.push((std::sync::Arc::as_ptr(copy) as usize, *address, *address + *len));
                }
                Step::Run(_) => s.run = true,
                Step::Host(_) => {}
            }
        }
        s.writes.extend(d.writes.iter().map(|&(at, _, len)| (0, at, at.saturating_add(len))));
        for &(_, at, [row, rows, pitch]) in d.backs.iter() {
            if row > 0 && rows > 0 {
                let span = rows.saturating_sub(1).saturating_mul(pitch).saturating_add(row);
                s.writes.push((0, at, at.saturating_add(span)));
            }
        }
    }
    s
}

/// The prefix's writes and reads, joined, for the checks of what follows.
#[derive(Default)]
struct Prefix {
    written: Vec<(usize, usize)>,
    by_copy: Vec<(usize, usize, usize)>,
    read: Vec<(usize, usize)>,
}

impl Prefix {
    fn take(&mut self, summaries: &[Summary]) {
        let writes = || summaries.iter().flat_map(|s| s.writes.iter().copied());
        super::join_ranges(&mut self.written, writes().map(|(_, a, b)| (a, b)));
        super::join_copy_ranges(&mut self.by_copy, writes());
        super::join_ranges(
            &mut self.read,
            summaries.iter().flat_map(|s| s.reads.iter().map(|&(_, a, b, _)| (a, b))),
        );
    }
}

/// Whether `copy`'s refresh of `[from, to)` meets a write of another copy
/// (owner 0, a read-back or a card copy of unknown copy, is another to every
/// copy: a copy is never at address 0).
fn meets_other(p: &Prefix, copy: usize, from: usize, to: usize) -> bool {
    super::touches_other(&p.written, &p.by_copy, copy, from, to)
}

/// Why `rest` is not closed against the prefix `p`, if it is not.
fn rest_reason(p: &Prefix, rest: &[Summary]) -> Option<usize> {
    if rest.iter().any(|s| s.run) {
        return Some(CUT_RUN);
    }
    if rest.iter().flat_map(|s| s.title_writes.iter()).any(|&(a, b)| super::touches(&p.read, a, b)) {
        return Some(CUT_TITLE_WRITE);
    }
    if p.written.is_empty() {
        return None;
    }
    for s in rest {
        for &(copy, a, b, kind) in &s.reads {
            let hit = match kind {
                K_REFRESH => meets_other(p, copy, a, b),
                _ => super::touches(&p.written, a, b),
            };
            if hit {
                return Some(match kind {
                    K_REFRESH => CUT_READ_REFRESH,
                    K_FILL => CUT_READ_FILL,
                    K_HOST => CUT_READ_HOST,
                    _ => CUT_READ_COPY,
                });
            }
        }
    }
    None
}

/// Whether the lists `next` may be prepared together with `first`, which run
/// before them and are not sent yet (`crate::queue`'s parts): the check of a
/// cut ([`rest_reason`]), and no step in `first` that may write title memory
/// anywhere, which the one write-watch asking would come too early for.
pub(crate) fn independent(first: &[&super::HostList], next: &[&super::HostList]) -> bool {
    let (written, by_copy) = {
        let line = super::line();
        (line.written.clone(), line.by_copy.clone())
    };
    let before = summary(first, Some((&written, &by_copy)));
    let mut rest = summary(next, Some((&written, &by_copy)));
    rest.run |= next.iter().any(|h| h.repeat().syncs);
    closed(before, rest)
}

fn closed(before: Summary, rest: Summary) -> bool {
    if before.run {
        return false;
    }
    let mut prefix = Prefix::default();
    prefix.take(&[before]);
    rest_reason(&prefix, &[rest]).is_none()
}

/// The groups of a call: title-list boundaries `[0, .., n]`, and per title
/// list its host lists' count.
struct Plan {
    bounds: Vec<usize>,
    hosts: Vec<usize>,
    #[cfg(feature = "diagnostics")]
    summaries: Vec<Summary>,
}

#[derive(Default)]
struct PlanScratch {
    seen: super::FastSet<This>,
    written: Vec<(usize, usize)>,
    by_copy: Vec<(usize, usize, usize)>,
}

impl PlanScratch {
    fn clear(&mut self) {
        use super::Reuse;
        self.seen.reuse();
        self.written.reuse();
        self.by_copy.reuse();
    }
}

/// Fast zero-allocation lower-bound weight estimate for `lists` so small
/// submissions (~85%+ of calls) skip `FastSet`, `line()` locking/cloning,
/// and per-list `Summary` heap allocations completely.
fn quick_weight(lists: &[This], threshold: u64) -> u64 {
    use super::Step;
    let mut total = 0u64;
    for &l in lists {
        for h in crate::list::host_lists_of(l) {
            let d = h.deferred();
            total += 1 + d.copies.len() as u64;
            if total >= threshold {
                return total;
            }
            for step in &d.copies {
                match step {
                    &Step::Copy(_, _, len, _) | &Step::Fill(_, _, len, _) => {
                        total += (len >> 16) as u64;
                        if total >= threshold {
                            return total;
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    total
}

/// Plans the cuts of `lists` (the call's lists that run at once).
#[cfg(test)]
fn plan(lists: &[This]) -> Plan {
    plan_with(lists, min_weight())
}

fn gather_parts<T>(parts: impl ExactSizeIterator<Item = impl IntoIterator<Item = T>>) -> (Vec<T>, Vec<usize>) {
    let mut flat = Vec::with_capacity(parts.len());
    let mut counts = Vec::with_capacity(parts.len());
    for group in parts {
        let start = flat.len();
        flat.extend(group);
        counts.push(flat.len() - start);
    }
    (flat, counts)
}

fn plan_with(lists: &[This], threshold: u64) -> Plan {
    thread_local! {
        static SCRATCH: RefCell<PlanScratch> = RefCell::new(PlanScratch::default());
    }
    let mut scratch = SCRATCH.take();
    let plan = plan_in(lists, threshold, &mut scratch);
    scratch.clear();
    SCRATCH.set(scratch);
    plan
}

fn plan_in(lists: &[This], threshold: u64, scratch: &mut PlanScratch) -> Plan {
    let n = lists.len();
    let PlanScratch { seen, written, by_copy } = scratch;
    if lists.iter().copied().filter(|list| !list.is_null()).any(|list| !seen.insert(list)) {
        add(CUT_TWICE, 1);
        return Plan {
            bounds: vec![0, n],
            hosts: Vec::new(),
            #[cfg(feature = "diagnostics")]
            summaries: Vec::new(),
        };
    }
    // One flat scratch buffer per batch. Gather parts before taking the line lock.
    let (hosts, counts) = gather_parts(lists.iter().copied().map(crate::list::host_lists_of));
    {
        let line = super::line();
        written.extend_from_slice(&line.written);
        by_copy.extend_from_slice(&line.by_copy);
    }
    let sums: Vec<Summary> = {
        let mut remaining = hosts.as_slice();
        lists
            .iter()
            .zip(&counts)
            .map(|(&list, &count)| {
                let (hosts, rest) = remaining.split_at(count);
                remaining = rest;
                let mut summary = summary(hosts, Some((written, by_copy)));
                // Keep setup syncs in the first group because they order the whole
                // submission behind earlier work on the other queue.
                summary.run |= crate::list::has_setup_sync(list);
                summary
            })
            .collect()
    };
    let bounds = cut_bounds_with(&sums, parts(), threshold);
    Plan {
        bounds,
        hosts: counts,
        #[cfg(feature = "diagnostics")]
        summaries: sums,
    }
}

#[cfg(test)]
fn cut_bounds(sums: &[Summary], groups: usize) -> Vec<usize> {
    cut_bounds_with(sums, groups, 256)
}

fn cut_bounds_try(sums: &[Summary], groups: usize, total: u64) -> (Vec<usize>, usize) {
    let n = sums.len();
    let targets: Vec<u64> = (1..groups).map(|k| total >> (groups - k)).collect();
    let mut bounds = vec![0];
    let mut t = 0;
    let mut weight = 0u64;
    let mut prefix = Prefix::default();
    let mut covered = 0;
    let mut tries = 0;
    for j in 1..n {
        weight += sums[j - 1].weight;
        if t >= targets.len() {
            break;
        }
        if weight < targets[t] {
            continue;
        }
        prefix.take(&sums[covered..j]);
        covered = j;
        match rest_reason(&prefix, &sums[j..]) {
            None => {
                bounds.push(j);
                while t < targets.len() && weight >= targets[t] {
                    t += 1;
                }
            }
            Some(why) => {
                add(why, 1);
                // Each look scans what follows: a few, then the rest goes
                // as one group.
                tries += 1;
                if tries >= MAX_TRIES {
                    break;
                }
            }
        }
    }
    let missed = targets.len() - t;
    bounds.push(n);
    (bounds, missed)
}

fn cut_bounds_with(sums: &[Summary], groups: usize, threshold: u64) -> Vec<usize> {
    let n = sums.len();
    let total: u64 = sums.iter().map(|s| s.weight).sum();
    if total < threshold {
        add(SMALL, 1);
        return vec![0, n];
    }
    let (bounds, outcome) = split_outcome(sums, groups, total);
    for (counter, value) in outcome {
        if value != 0 { add(counter, value); }
    }
    bounds
}

fn split_outcome(sums: &[Summary], groups: usize, total: u64) -> (Vec<usize>, [(usize, u64); 5]) {
    let (mut bounds, missed) = cut_bounds_try(sums, groups, total);
    let attempted = groups > 2 && bounds.len() == 2;
    if attempted {
        bounds = cut_bounds_try(sums, 2, total).0;
    }
    let unsplit = bounds.len() == 2;
    (bounds, [
        (ATTEMPTS, 1), (MISSED, missed as u64), (FALLBACK, attempted.into()),
        (RESCUED, (attempted && !unsplit).into()), (UNSPLIT, unsplit.into()),
    ])
}

/// The call this thread is sending, for the hooks in `Host::submit`.
struct Call {
    mode: u8,
    #[cfg(feature = "diagnostics")]
    bounds: Vec<usize>,
    #[cfg(feature = "diagnostics")]
    summaries: Vec<Summary>,
    /// Report: where each group's runs end in the one submission.
    run_ends: Vec<usize>,
    /// Live: the group being submitted.
    group: usize,
    /// The last group sent, and the fence value behind it.
    last_sent: Option<(usize, u64)>,
    /// Live: when each group was sent.
    sends: Vec<Instant>,
    /// The submission under way: its start, and each run's preparation's end.
    begun: Option<Instant>,
    prepared: Vec<Instant>,
}

thread_local! {
    static CALL: RefCell<Option<Call>> = const { RefCell::new(None) };
}

/// Clears this thread's call when the send is over, however it ends.
struct Clear;
impl Drop for Clear {
    fn drop(&mut self) {
        CALL.with(|c| *c.borrow_mut() = None);
    }
}

/// From `crate::queue`'s `submit_cut`, for the lists of a call that run at
/// once, sent ahead ([`super::late`]): `false` with the switch off (the
/// caller sends them as before), else they are sent here.
/// Consecutive un-splittable `groups == 1` plans before engaging cooldown.
const MISS_STREAK_LIMIT: u32 = 4;
/// Number of calls skipped after `MISS_STREAK_LIMIT` consecutive misses.
const MISS_COOLDOWN_CALLS: u32 = 4;

thread_local! {
    static MISS_COOLDOWN: std::cell::Cell<(u32, u32)> = const { std::cell::Cell::new((0, 0)) };
}

fn should_skip_cooldown() -> bool {
    MISS_COOLDOWN.with(|c| {
        let (streak, skip) = c.get();
        if skip > 0 {
            c.set((streak, skip - 1));
            true
        } else {
            false
        }
    })
}

fn record_plan_outcome(split: bool) {
    MISS_COOLDOWN.with(|c| {
        if split {
            c.set((0, 0));
        } else {
            let (streak, _) = c.get();
            let next = streak.saturating_add(1);
            if next >= MISS_STREAK_LIMIT {
                c.set((0, MISS_COOLDOWN_CALLS));
            } else {
                c.set((next, 0));
            }
        }
    });
}

pub(crate) fn execute(host: &super::Host, lists: &[This], queue: usize, spares: &mut crate::list::Reservations) -> bool {
    let m = mode();
    if m == OFF {
        return false;
    }
    add(CALLS, 1);
    if lists.len() < 2 {
        add(SMALL, 1);
        return false;
    }
    let threshold = min_weight();
    if crate::prep_meter::measure(crate::prep_meter::WEIGHT, || quick_weight(lists, threshold)) < threshold {
        add(SMALL, 1);
        return false;
    }
    if should_skip_cooldown() || !should_split(crate::host::started(), split_max_inflight(), crate::host::finished) {
        add(SMALL, 1);
        return false;
    }
    let planning = Instant::now();
    let plan = crate::prep_meter::measure(crate::prep_meter::PLAN, || plan_with(lists, threshold));
    add(PLAN_US, planning.elapsed().as_micros() as u64);
    let groups = plan.bounds.len() - 1;
    if groups == 1 {
        record_plan_outcome(false);
        return false;
    }
    record_plan_outcome(true);
    let mut submitted = Some(host.submitted.lock().unwrap_or_else(|e| e.into_inner()));
    let _clear = Clear;
    if m == REPORT {
        let (taken, order) = crate::list::detach(lists, spares);
        let mut run_ends = Vec::with_capacity(groups);
        let mut at = 0;
        for g in 0..groups {
            at += plan.hosts[plan.bounds[g]..plan.bounds[g + 1]].iter().sum::<usize>();
            run_ends.push(at);
        }
        if at == order.len() && order.iter().enumerate().all(|(i, &o)| i == o) {
            CALL.with(|c| {
                *c.borrow_mut() = Some(Call {
                    mode: m,
                    #[cfg(feature = "diagnostics")]
                    bounds: plan.bounds,
                    #[cfg(feature = "diagnostics")]
                    summaries: Vec::new(),
                    run_ends,
                    group: 0,
                    last_sent: None,
                    sends: Vec::new(),
                    begun: None,
                    prepared: Vec::new(),
                })
            });
        } else {
            add(UNMATCHED, 1);
        }
        drop(host.execute_late_group(taken, order, queue, [0; 2], submitted));
        return true;
    }
    CALL.with(|c| {
        *c.borrow_mut() = Some(Call {
            mode: m,
            #[cfg(feature = "diagnostics")]
            bounds: plan.bounds.clone(),
            #[cfg(feature = "diagnostics")]
            summaries: plan.summaries,
            run_ends: Vec::new(),
            group: 0,
            last_sent: None,
            sends: Vec::new(),
            begun: None,
            prepared: Vec::new(),
        })
    });
    for g in 0..groups {
        CALL.with(|c| {
            if let Some(call) = c.borrow_mut().as_mut() {
                call.group = g;
            }
        });
        let (taken, order) = crate::list::detach(&lists[plan.bounds[g]..plan.bounds[g + 1]], spares);
        submitted = host.execute_late_group(taken, order, queue, [0; 2], submitted);
    }
    drop(submitted);
    let sends = CALL.with(|c| c.borrow_mut().as_mut().map(|call| std::mem::take(&mut call.sends))).unwrap_or_default();
    add(GROUPS, sends.len() as u64);
    if sends.len() > 1 {
        add(SPLIT, 1);
        add(EARLY, (sends.len() - 1) as u64);
        let last = sends[sends.len() - 1];
        let advance: u64 = sends[..sends.len() - 1].iter().map(|&t| last.duration_since(t).as_micros() as u64).sum();
        add(ADVANCE_US, advance);
    }
    true
}

/// `Host::submit`, on entry.
pub(super) fn begin() {
    if mode() == OFF {
        return;
    }
    CALL.with(|c| {
        if let Some(call) = c.borrow_mut().as_mut() {
            call.begun = Some(Instant::now());
            call.prepared.clear();
        }
    });
}

/// `Host::submit`: a run's steps have run.
pub(super) fn prepared() {
    if mode() == OFF {
        return;
    }
    CALL.with(|c| {
        if let Some(call) = c.borrow_mut().as_mut() {
            call.prepared.push(Instant::now());
        }
    });
}

/// `Host::submit`: the submission's preparing waits for flights or settles
/// them (a read of what they write, a step that may write title memory, a
/// stale refresh under their writes, a fill's wait, the card's compare
/// results low). Counted for the later groups of a split call: the cost the
/// checks did not foresee.
pub(super) fn blocked() {
    if mode() != LIVE {
        return;
    }
    CALL.with(|c| {
        if let Some(call) = c.borrow().as_ref()
            && call.group > 0
        {
            add(LATER_BLOCKED, 1);
        }
    });
}

/// `Host::submit`: the group was sent with its fence signalled behind it.
pub(super) fn sent(sent: &super::Sent, runs: usize) {
    if mode() == OFF {
        return;
    }
    let super::Sent { queue, fence, .. } = sent;
    CALL.with(|c| {
        let mut c = c.borrow_mut();
        let Some(call) = c.as_mut() else { return };
        let now = Instant::now();
        if let Some(begun) = call.begun.take() {
            let outside = match (call.prepared.first(), call.prepared.last()) {
                (Some(&first), Some(&last)) => first.duration_since(begun) + now.duration_since(last),
                _ => now.duration_since(begun),
            };
            add(SUBMITS, 1);
            add(OUTSIDE_US, outside.as_micros() as u64);
        }
        if call.mode == REPORT {
            let groups = call.run_ends.len();
            add(GROUPS, groups as u64);
            if groups > 1 {
                add(SPLIT, 1);
                add(EARLY, (groups - 1) as u64);
            }
            if call.prepared.len() != runs || call.run_ends.last() != Some(&runs) {
                add(UNMATCHED, 1);
                return;
            }
            let advance: u64 = call.run_ends[..groups - 1]
                .iter()
                .filter(|&&end| end > 0)
                .map(|&end| now.duration_since(call.prepared[end - 1]).as_micros() as u64)
                .sum();
            add(ADVANCE_US, advance);
            return;
        }
        // Live: in order, above the group before.
        let g = call.group;
        if let Some((before, value)) = call.last_sent
            && (g <= before || *fence <= value)
        {
            add(ORDER_BAD, 1);
            said(
                "order_violations",
                format_args!("group {g} sent after group {before} (fence {fence} after {value}) on host queue {queue}"),
            );
        }
        call.last_sent = Some((g, *fence));
        call.sends.push(now);
        #[cfg(feature = "diagnostics")]
        check_sent(call, sent, now);
    });
}

/// Check the cut against actual writes, including card copies added during preparation.
#[cfg(feature = "diagnostics")]
fn check_sent(call: &Call, sent: &super::Sent, now: Instant) {
    let g = call.group;
    let end = call.bounds[g + 1];
    let rest = &call.summaries[end..];
    if rest.is_empty() {
        return;
    }
    let mut p = Prefix::default();
    p.take(&call.summaries[call.bounds[g]..end]);
    let more: Vec<(usize, usize, usize)> = sent.back
        .iter()
        .flat_map(|(s, r)| {
            let o = std::sync::Arc::as_ptr(s) as usize;
            r.iter().map(move |&(a, b)| (o, a, b))
        })
        .chain(sent.backs.iter().map(|&(a, b)| (0, a, b)))
        .chain(super::closed_in_line(&sent.closed))
        .collect();
    super::join_ranges(&mut p.written, more.iter().map(|&(_, a, b)| (a, b)));
    super::join_copy_ranges(&mut p.by_copy, more);
    if let Some(why) = rest_reason(&p, rest) {
        add(DEP_UNSENT, 1);
        said("sent_with_unsent_dependency", format_args!("group {g} of {}: {}", call.bounds.len() - 1, reason_name(why)));
    }
    add(PLAN_US, now.elapsed().as_micros() as u64);
}

/// Logs one summary line per interval from `Host::meter`.
pub(super) fn line(frames: f64) -> String {
    if mode() == OFF {
        return "split_mode=off".into();
    }
    static SHOWN: Mutex<[u64; N]> = Mutex::new([0; N]);
    let total: [u64; N] = std::array::from_fn(|i| TOTAL[i].load(Relaxed));
    let d: [u64; N] = {
        let mut shown = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
        let d = std::array::from_fn(|i| total[i].saturating_sub(shown[i]));
        *shown = total;
        d
    };
    say(&d, frames.max(1.0), "report interval");
    let checked = cfg!(feature = "diagnostics") && mode() != REPORT;
    format!(
        "split_mode={} calls={} split_attempts={} split_calls={} original_misses={} fallback_attempts={} \
         split_fallbacks={} unsplit_plans={} unsplit_calls={} submissions={} queue_lead_us={} \
         order_violations={} dependency_violations={}",
        name(mode()), d[CALLS], d[ATTEMPTS], d[SPLIT], d[MISSED], d[FALLBACK], d[RESCUED],
        d[UNSPLIT], d[CALLS].saturating_sub(d[SPLIT]), d[SUBMITS], d[ADVANCE_US],
        if mode() == REPORT { "-".into() } else { d[ORDER_BAD].to_string() },
        if checked { d[DEP_UNSENT].to_string() } else { "-".into() },
    )
}

fn say(d: &[u64; N], frames: f64, when: &str) {
    let per = |n: u64| n as f64 / frames;
    let ms = |us: u64| us as f64 / 1e3 / frames;
    let outside = if d[SUBMITS] == 0 { 0.0 } else { d[OUTSIDE_US] as f64 / 1e3 / d[SUBMITS] as f64 };
    tracing::info!(
        "send as prepared (LARP_SEND_AS_PREPARED={}) {when}: frames={frames:.0} calls={} split_calls={} small_calls={} \
         groups_per_frame={:.2} sent_early_per_frame={:.2} aggregate_queue_lead_ms_per_frame={:.2} ({}) \
         outside_steps_ms_per_submission={outside:.3} submissions={} plan_check_ms_per_frame={:.3} \
         later_groups_waited_for_flights={} unmatched={}; cut-offs: named_twice={} run={} title_write={} read_refresh={} \
         read_fill={} read_host={} read_copy={} targets_missed={}; must be zero: order_violations={} \
         sent_with_unsent_dependency={} fallback_attempts={} fallback_successes={} unsplit_plans={}",
        name(mode()),
        d[CALLS],
        d[SPLIT],
        d[SMALL],
        per(d[GROUPS]),
        per(d[EARLY]),
        ms(d[ADVANCE_US]),
        if mode() == REPORT {
            "upper bound: planned groups' last list prepared to the send"
        } else {
            "early groups on the queue ahead of their call's last"
        },
        d[SUBMITS],
        ms(d[PLAN_US]),
        d[LATER_BLOCKED],
        d[UNMATCHED],
        d[CUT_TWICE],
        d[CUT_RUN],
        d[CUT_TITLE_WRITE],
        d[CUT_READ_REFRESH],
        d[CUT_READ_FILL],
        d[CUT_READ_HOST],
        d[CUT_READ_COPY],
        d[MISSED],
        if mode() == REPORT { "-".into() } else { d[ORDER_BAD].to_string() },
        if cfg!(feature = "diagnostics") && mode() != REPORT { d[DEP_UNSENT].to_string() } else { "-".into() },
        d[FALLBACK], d[RESCUED], d[UNSPLIT],
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_join_only_when_the_later_does_not_need_the_earlier() {
        let part = |reads: &[(usize, usize, usize, u8)], writes: &[(usize, usize, usize)]| Summary {
            reads: reads.to_vec(),
            writes: writes.to_vec(),
            ..Summary::default()
        };
        let writer = || part(&[], &[(7, 0x100, 0x200)]);
        assert!(closed(writer(), part(&[(0, 0x200, 0x300, K_FILL)], &[])));
        assert!(!closed(writer(), part(&[(0, 0x1f0, 0x300, K_FILL)], &[])));
        // A refresh of the same copy leaves its shaders' bytes alone.
        assert!(closed(writer(), part(&[(7, 0x100, 0x200, K_REFRESH)], &[])));
        assert!(!closed(writer(), part(&[(8, 0x100, 0x200, K_REFRESH)], &[])));
        // The later part's copy writes what the earlier one reads.
        let copies = Summary { title_writes: vec![(0x400, 0x500)], ..Summary::default() };
        assert!(!closed(part(&[(0, 0x480, 0x490, K_FILL)], &[]), copies));
        let anywhere = || Summary { run: true, ..Summary::default() };
        assert!(!closed(anywhere(), Summary::default()));
        assert!(!closed(Summary::default(), anywhere()));
    }

    #[test]
    fn flat_parts_preserve_empty_and_split_lists() {
        let groups: [&[u32]; 5] = [&[], &[1, 2, 3], &[], &[4], &[]];
        let (flat, counts) = gather_parts(groups.into_iter().map(|g| g.iter().copied()));
        assert_eq!(flat, [1, 2, 3, 4]);
        assert_eq!(counts, [0, 3, 0, 1, 0]);
        assert_eq!(crate::list::host_lists_of(std::ptr::null()).count(), 0);
    }

    #[test]
    fn only_heavy_batches_are_split_at_title_list_boundaries() {
        let mut lists = [63, 64, 128].map(|weight| Summary { weight, ..Summary::default() });
        assert_eq!(cut_bounds(&lists, 3), [0, 3]);
        lists[0].weight += 1;
        assert_eq!(cut_bounds(&lists, 3), [0, 1, 2, 3]);
        assert_eq!(cut_bounds(&lists, 2), [0, 2, 3]);
    }

    #[test]
    fn mid_frame_batches_split_under_12t_default_threshold() {
        let threshold_12t = default_min_weight_for_threads(12);
        assert_eq!(threshold_12t, 24);
        assert_eq!(default_min_weight_for_threads(16), 128);
        assert_eq!(default_min_weight_for_threads(24), 256);

        let mid = [24, 24, 24, 20].map(|weight| Summary { weight, ..Summary::default() });
        assert_eq!(cut_bounds_with(&mid, 2, threshold_12t), [0, 2, 4]);

        let tiny = [5, 5, 5].map(|weight| Summary { weight, ..Summary::default() });
        assert_eq!(cut_bounds_with(&tiny, 2, threshold_12t), [0, 3]);
    }

    #[test]
    fn parts_three_targets_missed_falls_back_to_two_way_split() {
        // List 0 writes a copy read by lists 1..7; parts=3 exhausts MAX_TRIES=4 starting at the
        // 25% target (j=3..=6) and aborts with [0, 8], whereas parts=2 waits for the 50% midpoint
        // and splits cleanly at j=7 -> [0, 7, 8].
        let mut sums: Vec<Summary> = (0..7)
            .map(|i| Summary {
                weight: 10,
                writes: if i == 0 { vec![(1, 0, 16)] } else { Vec::new() },
                reads: if i > 0 { vec![(1, 0, 16, K_COPY)] } else { Vec::new() },
                ..Summary::default()
            })
            .collect();
        sums.push(Summary {
            weight: 40,
            ..Summary::default()
        });
        assert_eq!(cut_bounds_with(&sums, 3, 24), [0, 7, 8]);
    }

    #[test]
    fn duplicate_title_lists_keep_their_single_submission() {
        // The duplicate guard returns before the title lists are inspected.
        let list: This = std::ptr::dangling();
        assert_eq!(plan(&[list, list]).bounds, [0, 2]);
    }

    #[test]
    fn rejects_a_cut_with_a_dependency_in_either_direction() {
        let mut prefix = Prefix::default();
        prefix.take(&[Summary {
            reads: vec![(1, 10, 20, K_REFRESH)],
            writes: vec![(1, 30, 40)],
            ..Summary::default()
        }]);
        assert_eq!(rest_reason(&prefix, &[Summary { run: true, ..Summary::default() }]), Some(CUT_RUN));
        let write = Summary { title_writes: vec![(19, 22)], ..Summary::default() };
        assert_eq!(rest_reason(&prefix, &[write]), Some(CUT_TITLE_WRITE));
        for (kind, reason) in [(K_REFRESH, CUT_READ_REFRESH), (K_FILL, CUT_READ_FILL), (K_HOST, CUT_READ_HOST), (K_COPY, CUT_READ_COPY)] {
            let read = Summary { reads: vec![(2, 35, 45, kind)], ..Summary::default() };
            assert_eq!(rest_reason(&prefix, &[read]), Some(reason));
        }
        let read = Summary { reads: vec![(1, 35, 45, K_REFRESH), (0, 40, 50, K_HOST)], ..Summary::default() };
        assert_eq!(rest_reason(&prefix, &[read]), None);
    }

    #[test]
    fn deferred_12t_batch_hits_split_calls_above_160() {
        let threshold_12t = default_min_weight_for_threads(12);
        assert_eq!(threshold_12t, 24);
        // Simulate 4 independent deferred lists totaling weight 96 (>= 2 * 24).
        let deferred_batch: Vec<Summary> = (0..4)
            .map(|i| Summary {
                weight: 24,
                reads: vec![(1, i * 100, i * 100 + 50, K_HOST)],
                ..Summary::default()
            })
            .collect();
        let bounds = cut_bounds_with(&deferred_batch, 2, threshold_12t);
        assert_eq!(bounds.len(), 3, "12T deferred batch of weight 96 must split into 2 groups");
        assert_eq!(bounds, [0, 2, 4]);
    }

    #[test]
    fn miss_cooldown_skips_unsplit_streaks_and_resets_on_split() {
        record_plan_outcome(true);
        for _ in 0..MISS_STREAK_LIMIT {
            assert!(!should_skip_cooldown());
            record_plan_outcome(false);
        }
        for _ in 0..MISS_COOLDOWN_CALLS {
            assert!(should_skip_cooldown());
        }
        assert!(!should_skip_cooldown(), "must re-probe after cooldown expires");
        record_plan_outcome(true);
        assert!(!should_skip_cooldown());
    }

    #[test]
    fn planner_reuses_storage_without_carrying_lists_or_flight_ranges() {
        let mut scratch = PlanScratch::default();
        let list: This = std::ptr::dangling();
        assert_eq!(plan_in(&[list, list], 512, &mut scratch).bounds, vec![0, 2]);
        scratch.written.push((10, 20));
        scratch.by_copy.push((1, 10, 20));
        let capacities = (scratch.seen.capacity(), scratch.written.capacity(), scratch.by_copy.capacity());
        scratch.clear();
        assert!(scratch.seen.is_empty() && scratch.written.is_empty() && scratch.by_copy.is_empty());
        assert_eq!(capacities, (scratch.seen.capacity(), scratch.written.capacity(), scratch.by_copy.capacity()));
        assert!(scratch.seen.insert(list));
    }

    #[test]
    fn lifecycle_split_groups_cover_every_list_once_in_order() {
        for n in 2..=8 {
            for mask in 0..(1 << n) {
                let sums: Vec<_> = (0..n).map(|i| Summary {
                    weight: 64, run: mask & (1 << i) != 0, ..Default::default()
                }).collect();
                for groups in [2, 3] {
                    let (cuts, _) = split_outcome(&sums, groups, n as u64 * 64);
                    let mut order = Vec::new();
                    for pair in cuts.windows(2) {
                        assert!(pair[0] < pair[1]);
                        order.extend(pair[0]..pair[1]);
                    }
                    assert_eq!(order, (0..n).collect::<Vec<_>>());
                }
            }
        }
    }

    #[test]
    fn three_way_miss_falls_back_to_two_way_split() {
        // total=400: 3-way target[0]=100 fails at j=1,2,3,4 (4 = MAX_TRIES) because list 4
        // has `run = true`, aborting before j=5. Falling back to 2-way (target=200) starts
        // checking at j=5 where rest [5..] is clean and splits into [0, 5, 7].
        let seven = [
            Summary { weight: 100, ..Summary::default() },
            Summary { weight: 10, ..Summary::default() },
            Summary { weight: 10, ..Summary::default() },
            Summary { weight: 10, ..Summary::default() },
            Summary { weight: 70, run: true, ..Summary::default() },
            Summary { weight: 100, ..Summary::default() },
            Summary { weight: 100, ..Summary::default() },
        ];
        let (bounds, counters) = split_outcome(&seven, 3, 400);
        assert_eq!(bounds, [0, 5, 7]);
        assert_eq!(counters, [(ATTEMPTS, 1), (MISSED, 2), (FALLBACK, 1), (RESCUED, 1), (UNSPLIT, 0)]);
        assert_eq!(
            cut_bounds_with(&seven, 3, 128),
            [0, 5, 7],
            "3-way miss must fall back to a clean 2-way split"
        );
    }

    #[test]
    fn send_as_prepared_defaults_off_on_12_or_fewer_threads() {
        assert_eq!(mode_from_env_and_threads(None, 8), OFF);
        assert_eq!(mode_from_env_and_threads(None, 12), OFF);
        assert_eq!(mode_from_env_and_threads(Some(""), 12), OFF);
        assert_eq!(mode_from_env_and_threads(None, 16), LIVE);
        assert_eq!(mode_from_env_and_threads(Some("1"), 12), LIVE);
        assert_eq!(mode_from_env_and_threads(Some("0"), 16), OFF);
        assert_eq!(mode_from_env_and_threads(Some("report"), 12), REPORT);
    }
}

