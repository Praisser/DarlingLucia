//! Batched priority job-packet publisher (`LARP_RECOMP_JOB_PACKETS`).

use std::arch::x86_64::{_MM_HINT_T0, _mm_prefetch};
use std::sync::atomic::{AtomicPtr, AtomicU32, AtomicUsize, Ordering};

fn check_title_code(base: usize, size: usize, rva: usize, len: usize, blake3_hex: &str) -> Result<(), String> {
    if rva.checked_add(len).is_none_or(|end| end > size) {
        return Err(format!("the image has no code at {rva:#x}"));
    }
    let Some(va) = base.checked_add(rva) else {
        return Err(format!("address overflow at {rva:#x}"));
    };
    let code = unsafe { std::slice::from_raw_parts(va as *const u8, len) };
    if blake3::hash(code).to_hex().as_str() != blake3_hex {
        return Err(format!("the title's code at {rva:#x} differs"));
    }
    Ok(())
}

const PLACES: usize = 2048;
const BETWEEN_WAKES: u32 = 1024;
const PACKET: usize = 16;

#[repr(C)]
#[allow(dead_code)]
struct Ring {
    tail: AtomicU32,
    head: AtomicU32,
    turns: [AtomicU32; PLACES],
    jobs: [AtomicPtr<Job>; PLACES],
}

#[repr(C)]
#[allow(dead_code)]
struct Job {
    run: usize,
    pending: u16,
    successors: u8,
    queue: u8,
    priority: u8,
    weight: u8,
}

#[repr(C)]
#[allow(dead_code)]
struct Queue {
    workers: usize,
    rings: *const Ring,
    index: u32,
    count: u32,
    highest: i32,
    weight: AtomicU32,
}

const _: () = {
    assert!(size_of::<Ring>() == 0x6008);
    assert!(std::mem::offset_of!(Ring, turns) == 0x8);
    assert!(std::mem::offset_of!(Ring, jobs) == 0x2008);
    assert!(std::mem::offset_of!(Job, priority) == 0xc);
    assert!(std::mem::offset_of!(Job, weight) == 0xd);
    assert!(std::mem::offset_of!(Queue, rings) == 0x8);
    assert!(std::mem::offset_of!(Queue, weight) == 0x1c);
};

type Wake = unsafe extern "win64" fn(*const Queue, u32);

struct Function {
    rva: usize,
    len: usize,
    blake3: &'static str,
}

const PUBLISH_JOBS: Function = Function {
    rva: 0x04da_4110,
    len: 0xe9,
    blake3: "e5883a63a0fd4845f3dd28a05b1f746bd765c6758c0e0547a20dcd6436f8cf04",
};

const PUBLISH_ROWS: Function = Function {
    rva: 0x0527_18e0,
    len: 0x92,
    blake3: "86d190d9a2aa8cc76db3748494a1e5b9787a3a38c6fede6d0d6c298afa5cc6b8",
};

const WAKE: Function = Function {
    rva: 0x04da_4200,
    len: 0x3c,
    blake3: "e9660bca5f9e9e7ab289c68e861abfabd7d504dcd11bbc2bd44599bacf9294cc",
};

const ENTRY: [u8; 16] = [
    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x28,
];

static TITLE_WAKE: AtomicUsize = AtomicUsize::new(0);

impl Ring {
    unsafe fn push(&self, mut jobs: &[*mut Job]) {
        while !jobs.is_empty() {
            let at = self.tail.load(Ordering::Relaxed);
            let place = at as usize % PLACES;
            let free = jobs
                .iter()
                .zip(&self.turns[place..])
                .zip(0..)
                .take_while(|((_, turn), i)| turn.load(Ordering::Acquire) == at.wrapping_add(*i))
                .count();
            if free == 0 {
                std::hint::spin_loop();
                continue;
            }
            let next = at.wrapping_add(free as u32);
            if self
                .tail
                .compare_exchange_weak(at, next, Ordering::SeqCst, Ordering::Relaxed)
                .is_err()
            {
                continue;
            }
            for (i, &job) in jobs[..free].iter().enumerate() {
                self.jobs[place + i].store(job, Ordering::Relaxed);
                self.turns[place + i].store(at.wrapping_add(i as u32 + 1), Ordering::Release);
            }
            jobs = &jobs[free..];
        }
    }
}

#[inline(always)]
unsafe fn publish(queue: *const Queue, count: u32, wake: Wake, job: impl Fn(u32) -> *mut Job) {
    unsafe {
        let mut first = 0u32;
        loop {
            let end = first.saturating_add(BETWEEN_WAKES).min(count);
            let mut weight = 0u32;
            let mut next = (first < end).then(|| job(first));
            while let Some(one) = next {
                let priority = (*one).priority;
                let mut packet = [one; PACKET];
                let mut n = 0;
                while let Some(more) = next.filter(|&more| n < PACKET && (*more).priority == priority)
                {
                    packet[n] = more;
                    weight = weight.wrapping_add(u32::from((*more).weight));
                    n += 1;
                    first += 1;
                    next = (first < end).then(|| job(first));
                }
                (*(*queue).rings.add(usize::from(priority))).push(&packet[..n]);
            }
            let before = (*queue).weight.fetch_add(weight, Ordering::SeqCst);
            wake(queue, before.wrapping_add(weight));
            if first >= count {
                return;
            }
        }
    }
}

unsafe fn title_wake() -> Wake {
    unsafe { std::mem::transmute::<usize, Wake>(TITLE_WAKE.load(Ordering::Relaxed)) }
}

unsafe fn publish_array(queue: *const Queue, jobs: *const *mut Job, count: u32, wake: Wake) {
    unsafe {
        publish(queue, count, wake, |i| {
            let ahead = i.saturating_add(4);
            if ahead < count {
                _mm_prefetch::<_MM_HINT_T0>(jobs.add(ahead as usize).read().cast());
            }
            jobs.add(i as usize).read()
        });
    }
}

unsafe fn publish_table(queue: *const Queue, rows: *mut u8, count: u32, stride: u32, wake: Wake) {
    unsafe {
        publish(queue, count, wake, |i| {
            rows.add(i.wrapping_mul(stride) as usize).cast()
        })
    };
}

unsafe extern "win64" fn publish_jobs(queue: *const Queue, jobs: *const *mut Job, count: u32) {
    unsafe { publish_array(queue, jobs, count, title_wake()) };
}

unsafe extern "win64" fn publish_rows(
    queue: *const Queue,
    rows: *mut u8,
    count: u32,
    stride: u32,
) {
    unsafe { publish_table(queue, rows, count, stride, title_wake()) };
}

#[cfg(windows)]
pub(crate) unsafe fn apply(base: usize, size: usize) -> usize {
    for f in [&PUBLISH_JOBS, &PUBLISH_ROWS, &WAKE] {
        if let Err(e) = check_title_code(base, size, f.rva, f.len, f.blake3) {
            tracing::warn!("larp-recomp [job_packets]: skipped ({e})");
            return 0;
        }
    }
    TITLE_WAKE.store(base + WAKE.rva, Ordering::Relaxed);
    let jump = |to: usize| {
        let mut code = [0x90; ENTRY.len()];
        code[..6].copy_from_slice(&[0xff, 0x25, 0, 0, 0, 0]);
        code[6..14].copy_from_slice(&(to as u64).to_le_bytes());
        code
    };
    let jobs = jump(publish_jobs as *const () as usize);
    let rows = jump(publish_rows as *const () as usize);
    if unsafe { larp_loader::patch(base + PUBLISH_JOBS.rva, &ENTRY, &jobs) }.is_err() {
        return 0;
    }
    if unsafe { larp_loader::patch(base + PUBLISH_ROWS.rva, &ENTRY, &rows) }.is_err() {
        let _ = unsafe { larp_loader::patch(base + PUBLISH_JOBS.rva, &jobs, &ENTRY) };
        return 0;
    }
    tracing::info!("larp-recomp [job_packets]: batched {PACKET}-job publisher active");
    2
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    const PRIORITIES: usize = 7;

    struct Random(u64);

    impl Random {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn below(&mut self, most: u64) -> u64 {
            (self.next() >> 11) % most
        }
    }

    fn rings(starts: [u32; PRIORITIES]) -> Vec<Ring> {
        starts
            .into_iter()
            .map(|start| {
                let turns = std::array::from_fn(|place| {
                    let ahead = (place as u32).wrapping_sub(start) % PLACES as u32;
                    AtomicU32::new(start.wrapping_add(ahead))
                });
                let jobs = [const { AtomicPtr::new(std::ptr::null_mut()) }; PLACES];
                Ring {
                    tail: AtomicU32::new(start),
                    head: AtomicU32::new(start),
                    turns,
                    jobs,
                }
            })
            .collect()
    }

    fn queue(rings: &[Ring], weight: u32) -> Queue {
        Queue {
            workers: 0,
            rings: rings.as_ptr(),
            index: 0,
            count: 0,
            highest: rings.len() as i32 - 1,
            weight: AtomicU32::new(weight),
        }
    }

    unsafe fn pop(ring: &Ring) -> Option<*mut Job> {
        loop {
            let at = ring.head.load(Ordering::Relaxed);
            let place = at as usize % PLACES;
            let ahead = ring.turns[place]
                .load(Ordering::Acquire)
                .wrapping_sub(at.wrapping_add(1)) as i32;
            if ahead < 0 {
                return None;
            }
            if ahead == 0
                && ring
                    .head
                    .compare_exchange(at, at.wrapping_add(1), Ordering::SeqCst, Ordering::Relaxed)
                    .is_ok()
            {
                let job = ring.jobs[place].load(Ordering::Relaxed);
                ring.turns[place].store(at.wrapping_add(PLACES as u32), Ordering::Release);
                return Some(job);
            }
        }
    }

    #[derive(Debug, Default, PartialEq)]
    struct Woken {
        weight: u32,
        jobs: [Vec<usize>; PRIORITIES],
        turns: Vec<u32>,
    }

    thread_local! {
        static WOKEN: RefCell<Vec<Woken>> = const { RefCell::new(Vec::new()) };
        static DRAINS: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
    }

    unsafe extern "win64" fn note_wake(queue: *const Queue, weight: u32) {
        let queue = unsafe { &*queue };
        let rings = unsafe { std::slice::from_raw_parts(queue.rings, PRIORITIES) };
        assert_eq!(queue.weight.load(Ordering::Relaxed), weight);
        let left = DRAINS.with_borrow_mut(Vec::pop).unwrap_or(0);
        let mut woken = Woken {
            weight,
            ..Woken::default()
        };
        for (ring, jobs) in rings.iter().zip(&mut woken.jobs) {
            let held = u64::from(
                ring.tail
                    .load(Ordering::Relaxed)
                    .wrapping_sub(ring.head.load(Ordering::Relaxed)),
            );
            for _ in 0..held.saturating_sub(left) {
                jobs.push(unsafe { pop(ring) }.expect("a job published") as usize);
            }
            woken
                .turns
                .extend([ring.tail.load(Ordering::Relaxed), ring.head.load(Ordering::Relaxed)]);
            woken
                .turns
                .extend(ring.turns.iter().map(|t| t.load(Ordering::Relaxed)));
        }
        WOKEN.with_borrow_mut(|all| all.push(woken));
    }

    unsafe extern "win64" fn one_at_a_time(
        queue: *const Queue,
        jobs: *const *mut Job,
        count: u32,
    ) {
        unsafe {
            let mut first = 0;
            loop {
                let end = (first + BETWEEN_WAKES).min(count);
                let mut weight = 0;
                for i in first..end {
                    let job = jobs.add(i as usize).read();
                    weight += u32::from((*job).weight);
                    let ring = &*(*queue).rings.add(usize::from((*job).priority));
                    let at = ring.tail.load(Ordering::Relaxed);
                    let place = at as usize % PLACES;
                    assert_eq!(ring.turns[place].load(Ordering::Relaxed), at);
                    ring.tail.store(at.wrapping_add(1), Ordering::Relaxed);
                    ring.jobs[place].store(job, Ordering::Relaxed);
                    ring.turns[place].store(at.wrapping_add(1), Ordering::Relaxed);
                }
                let before = (*queue).weight.fetch_add(weight, Ordering::Relaxed);
                note_wake(queue, before.wrapping_add(weight));
                first = end;
                if first >= count {
                    return;
                }
            }
        }
    }

    unsafe extern "win64" fn packets(queue: *const Queue, jobs: *const *mut Job, count: u32) {
        unsafe { publish_array(queue, jobs, count, note_wake) };
    }

    struct Case {
        stride: usize,
        table: Vec<u64>,
        starts: [u32; PRIORITIES],
        weight: u32,
        drains: Vec<u64>,
        calls: Vec<Vec<u32>>,
    }

    impl Case {
        fn new(random: &mut Random) -> Case {
            let count = match random.below(6) {
                0 => random.below(4),
                1 => 14 + random.below(6),
                2 => 1020 + random.below(8),
                3 => 2040 + random.below(12),
                _ => 1 + random.below(3000),
            } as usize;
            let stride = 16 + 8 * random.below(12) as usize;
            let mut table = vec![0u64; (count * stride).div_ceil(8).max(2)];
            let run = 1 + random.below(24);
            let mut priority = 0;
            for i in 0..count {
                if random.below(run) == 0 {
                    priority = random.below(PRIORITIES as u64);
                }
                table[i * stride / 8 + 1] =
                    priority << 32 | random.below(256) << 40 | random.below(1 << 32);
            }
            let starts = std::array::from_fn(|_| match random.below(4) {
                0 => 0,
                1 => u32::MAX - random.below(1500) as u32,
                2 => 2048 * random.below(1000) as u32 + 2047 - random.below(20) as u32,
                _ => random.next() as u32,
            });
            let rows = |from: usize, to: usize| (from..to).map(|i| i as u32).collect::<Vec<_>>();
            let cut = random.below(count as u64 + 1) as usize;
            let mut calls = vec![rows(0, cut), rows(cut, count)];
            if random.below(2) == 0 {
                calls.push(Vec::new());
            }
            Case {
                stride,
                table,
                starts,
                weight: random.next() as u32,
                drains: (0..8)
                    .map(|_| if random.below(2) == 0 { 0 } else { random.below(200) })
                    .collect(),
                calls,
            }
        }

        fn play(&self, mut call: impl FnMut(*const Queue, *mut u8, &[u32])) -> (Vec<Woken>, u32) {
            let rings = rings(self.starts);
            let queue = queue(&rings, self.weight);
            DRAINS.set(self.drains.clone());
            WOKEN.take();
            for rows in &self.calls {
                call(&queue, self.table.as_ptr().cast_mut().cast(), rows);
            }
            DRAINS.set(Vec::new());
            unsafe { note_wake(&queue, queue.weight.load(Ordering::Relaxed)) };
            (WOKEN.take(), queue.weight.load(Ordering::Relaxed))
        }

        fn play_array(
            &self,
            call: unsafe extern "win64" fn(*const Queue, *const *mut Job, u32),
        ) -> (Vec<Woken>, u32) {
            self.play(|queue, table, rows| {
                let jobs: Vec<*mut Job> = rows
                    .iter()
                    .map(|&i| unsafe { table.add(i as usize * self.stride) }.cast())
                    .collect();
                unsafe { call(queue, jobs.as_ptr(), jobs.len() as u32) };
            })
        }

        fn play_table(&self, call: impl Fn(*const Queue, *mut u8, u32, u32)) -> (Vec<Woken>, u32) {
            self.play(|queue, table, rows| {
                let first = rows.first().map_or(0, |&i| i as usize);
                let table = unsafe { table.add(first * self.stride) };
                call(queue, table, rows.len() as u32, self.stride as u32);
            })
        }
    }

    #[test]
    fn packets_leave_the_rings_and_wake_as_one_job_at_a_time_does() {
        let mut random = Random(0x9e37_79b9_7f4a_7c15);
        for case in 0..200 {
            let given = Case::new(&mut random);
            let plain = given.play_array(one_at_a_time);
            assert!(plain == given.play_array(packets), "case {case}");
            let table = given.play_table(|queue, rows, count, stride| unsafe {
                publish_table(queue, rows, count, stride, note_wake);
            });
            assert!(plain == table, "case {case}, as a table");
        }
    }
}
