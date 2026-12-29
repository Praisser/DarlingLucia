//! As many group waits on both ways of a branch.
//!
//! A console wave of 64 lanes on a host of 32 is two host waves, which trade what the other half
//! holds through group memory, with a wait of the whole group before and after. In a group of
//! several console waves one of them may jump over a block with such trades: it waits less often
//! than the others from then on. The trades come out right all the same, since both halves of a
//! console wave jump together, but the program's own wait behind the block does not: the wave that
//! jumped passes it while the others still stand at a trade's, and reads what they have not
//! written.
//!
//! [`Module::even_waits`] gives the way with fewer waits the ones it lacks. A wait more changes no
//! value. A way whose number of waits is not known (a loop with waits in it) stays as it is, and
//! so does a branch behind which nobody waits.

use super::{Module, Op, Term, V, successors};

/// A wait of the whole group, with a fence of its memory.
const WAIT: u32 = 1 | 8;

impl Module {
    /// Evens the waits behind each branch, inner branches first; how many waits it added.
    pub(crate) fn even_waits(&mut self) -> usize {
        let (order, meets) = self.meeting_blocks();
        let mut added = 0;
        for &b in order.iter().rev() {
            let (Some(Term::CondBr(_, x, y)), Some(meet)) = (self.blocks[b].term, meets[b]) else { continue };
            if x == y || !self.waits_from(meet) {
                continue;
            }
            let (Some(one), Some(other)) = (self.waits_between(x, meet), self.waits_between(y, meet)) else { continue };
            if one == other {
                continue;
            }
            let Some((wait, args)) = self.group_wait() else { break };
            let to = if one < other { x } else { y };
            let way = self.new_block();
            for _ in 0..one.abs_diff(other) {
                self.call(way, V::Func(wait), args.clone());
                added += 1;
            }
            self.terminate(way, Term::Br(to));
            self.blocks[b].term = match self.blocks[b].term {
                Some(Term::CondBr(c, _, y)) if to == x => Some(Term::CondBr(c, way, y)),
                Some(Term::CondBr(c, x, _)) => Some(Term::CondBr(c, x, way)),
                term => term,
            };
            for p in self.blocks[to].phis.clone() {
                if let Op::Phi(from) = &mut self.insts[p as usize].op {
                    from.iter_mut().filter(|f| f.1 == b).for_each(|f| f.1 = way);
                }
            }
        }
        added
    }

    /// A call that waits as [`WAIT`] says, if the module has one.
    fn group_wait(&self) -> Option<(u32, Vec<V>)> {
        let calls = self.blocks.iter().flat_map(|b| &b.body);
        calls.copied().filter(|&i| self.barrier_mode(i) == Some(WAIT)).find_map(|i| match &self.insts[i as usize].op {
            Op::Call(f, args) => Some((*f, args.to_vec())),
            _ => None,
        })
    }

    /// Waits of the group in block `b`.
    fn waits_in(&self, b: usize) -> usize {
        self.blocks[b].body.iter().filter(|&&i| self.barrier_mode(i).is_some_and(|mode| mode & 1 != 0)).count()
    }

    /// The blocks on the ways from `from` up to `stop`, both left out where they are the same.
    fn ways(&self, from: usize, stop: Option<usize>) -> Vec<usize> {
        let mut seen = vec![false; self.blocks.len()];
        let mut found = Vec::new();
        let mut work = vec![from];
        while let Some(b) = work.pop() {
            if Some(b) != stop && !std::mem::replace(&mut seen[b], true) {
                found.push(b);
                work.extend(successors(self.blocks[b].term).iter());
            }
        }
        found
    }

    /// Whether the group waits in `from` or on a way behind it.
    fn waits_from(&self, from: usize) -> bool {
        self.ways(from, None).into_iter().any(|b| self.waits_in(b) != 0)
    }

    /// The waits from the start of `from` up to `stop`, which every way out of `from` leads to;
    /// none where two ways differ.
    fn waits_between(&self, from: usize, stop: usize) -> Option<usize> {
        let ways = self.ways(from, Some(stop));
        let own: Vec<usize> = ways.iter().map(|&b| self.waits_in(b)).collect();
        // the fewest and the most from each block's start
        let mut range: Vec<Option<(usize, usize)>> = vec![None; self.blocks.len()];
        range[stop] = Some((0, 0));
        // (a way through every block once at most: a loop with waits never settles)
        for _ in 0..=ways.len() {
            let mut settled = true;
            for (&b, own) in ways.iter().zip(&own) {
                let next = successors(self.blocks[b].term);
                let behind = next.iter().filter_map(|&s| range[s]);
                let Some((least, most)) = behind.reduce(|a, b| (a.0.min(b.0), a.1.max(b.1))) else { continue };
                let new = Some((least + own, most + own));
                if range[b] != new {
                    range[b] = new;
                    settled = false;
                }
            }
            if settled {
                return range[from].filter(|r| r.0 == r.1).map(|r| r.0);
            }
        }
        None
    }

    /// The blocks in reverse postorder, and for each the first block all its ways lead to.
    fn meeting_blocks(&self) -> (Vec<usize>, Vec<Option<usize>>) {
        let order = self.analyze().0;
        let n = self.blocks.len();
        let words = n.div_ceil(64);
        // per block, the blocks every way out of it passes, itself among them
        let mut pass = vec![vec![u64::MAX; words]; n];
        let has = |set: &[u64], b: usize| set[b / 64] >> (b % 64) & 1 != 0;
        let mut changed = true;
        while changed {
            changed = false;
            for &b in order.iter().rev() {
                let next = successors(self.blocks[b].term);
                let mut set = vec![if next.is_empty() { 0 } else { u64::MAX }; words];
                for &s in next.iter() {
                    set.iter_mut().zip(&pass[s]).for_each(|(a, b)| *a &= b);
                }
                set[b / 64] |= 1 << (b % 64);
                if set != pass[b] {
                    pass[b] = set;
                    changed = true;
                }
            }
        }
        let count = |b: usize| pass[b].iter().map(|w| w.count_ones()).sum::<u32>();
        let mut meets = vec![None; n];
        for &b in &order {
            // the nearest is the one with the most still behind it
            meets[b] = order.iter().copied().filter(|&m| m != b && has(&pass[b], m)).max_by_key(|&m| count(m));
        }
        (order, meets)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Attr, Module, Term, V};

    /// Blocks with their group waits and where each goes (none: the end).
    fn module(blocks: &[(usize, &[usize])]) -> Module {
        let mut m = Module::default();
        let (void, int) = (m.void(), m.int(32));
        let ty = m.func_ty(void, vec![int, int]);
        let wait = m.function("dx.op.barrier", ty, Some(Attr::NoDuplicate), false);
        let args = vec![m.i32(80), m.i32(9)];
        while m.block_count() < blocks.len() {
            m.new_block();
        }
        let cond: V = m.bool(true);
        for (b, &(waits, to)) in blocks.iter().enumerate() {
            for _ in 0..waits {
                m.call(b, wait, args.clone());
            }
            m.terminate(b, match *to {
                [] => Term::Ret,
                [t] => Term::Br(t),
                [x, y, ..] => Term::CondBr(cond, x, y),
            });
        }
        m
    }

    #[test]
    fn a_way_past_waits_gets_as_many() {
        // 0 jumps over 1 (two waits) to 2, which waits
        let mut m = module(&[(0, &[1, 2]), (2, &[2]), (1, &[])]);
        assert_eq!(m.even_waits(), 2);
        assert_eq!(m.even_waits(), 0);
        // an inner branch first, then the outer one with all it has now
        let mut m = module(&[(0, &[1, 4]), (2, &[2, 3]), (4, &[3]), (0, &[4]), (1, &[])]);
        assert_eq!(m.even_waits(), 4 + 6);
        assert_eq!(m.even_waits(), 0);
    }

    #[test]
    fn nothing_changes_where_no_wait_follows_or_a_loop_waits() {
        assert_eq!(module(&[(0, &[1, 2]), (2, &[2]), (0, &[])]).even_waits(), 0);
        assert_eq!(module(&[(0, &[1, 2]), (1, &[1, 2]), (1, &[])]).even_waits(), 0);
        // a loop with no wait in it is no way with waits
        assert_eq!(module(&[(0, &[1, 2]), (0, &[1, 2]), (1, &[])]).even_waits(), 0);
    }
}
