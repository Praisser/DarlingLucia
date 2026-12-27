use super::super::pass_tests::{Kit, inputs_of, kit_with, run};
use super::{Module, Op, Term, Tree, V, pred, successors};
use crate::emit::bitcode::{Attr, Bin};

struct Tangle {
    k: Kit,
    rng: u64,
    input: V,
    table: V,
    ways_out: bool,
    turns: Vec<Turn>,
}

struct Turn {
    head: usize,
    exit: usize,
    count: V,
    times: V,
    out: Vec<(usize, Vec<V>)>,
    back: Vec<(usize, Vec<V>, V)>,
}

impl Tangle {
    fn next(&mut self, below: u64) -> u64 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        self.rng % below
    }

    fn work(&mut self, b: usize, regs: &mut [V]) {
        for _ in 0..self.next(3) {
            let (x, y) = (regs[self.next(4) as usize], regs[self.next(4) as usize]);
            let op = [Bin::Add, Bin::Xor, Bin::Mul][self.next(3) as usize];
            let to = self.next(4) as usize;
            regs[to] = self.k.m.bin(b, op, x, y);
        }
        if self.next(3) == 0 {
            let (at, v) = (self.k.m.i32(b as u32), regs[self.next(4) as usize]);
            let writes = self.k.writes;
            self.k.m.call(b, writes, vec![at, v]);
        }
    }

    fn choice(&mut self, b: usize, regs: &[V], same: bool) -> V {
        let (row, bit) = (self.next(6) as u32, 1 << self.next(4));
        let [zero, row, bit] = [0, row, bit].map(|v| self.k.m.i32(v));
        let x = if same {
            let table = self.table;
            self.k.m.call(b, table, vec![zero, row])
        } else {
            regs[self.next(4) as usize]
        };
        let x = self.k.m.bin(b, Bin::And, x, bit);
        self.k.m.cmp(b, pred::EQ, x, zero)
    }

    fn web(&mut self, from: usize, regs: Vec<V>, blocks: usize, alike: u64, depth: u32) -> (usize, Vec<V>) {
        let all: Vec<usize> = (0..blocks).map(|_| self.k.m.new_block()).collect();
        let i32t = self.k.m.int(32);
        let phis: Vec<Vec<V>> = all.iter().map(|&b| (0..4).map(|_| self.k.m.phi(b, i32t)).collect()).collect();
        let mut into: Vec<Vec<(usize, Vec<V>)>> = vec![Vec::new(); blocks];
        self.k.m.terminate(from, Term::Br(all[0]));
        into[0].push((from, regs));
        for n in 0..blocks {
            let mut regs: Vec<V> = phis[n].clone();
            let mut at = all[n];
            if into[n].is_empty() {
                self.k.m.terminate(at, Term::Br(all[blocks - 1]));
                continue;
            }
            if self.next(3) != 0 {
                self.work(at, &mut regs);
            }
            if n + 1 == blocks {
                self.join(&phis, &into);
                return (at, regs);
            }
            if depth > 0 && self.next(6) == 0 {
                (at, regs) = self.around(at, regs, alike, depth - 1);
            }
            let near = |s: &mut Self| n + 1 + s.next((blocks - n - 1).min(6) as u64) as usize;
            let far = blocks - 1 - self.next((blocks - n - 1).min(3) as u64) as usize;
            let (t, f) = (near(self), if self.next(2) == 0 { far } else { near(self) });
            if self.ways_out && self.next(6) == 0 {
                let same = self.next(alike) != 0;
                let c = self.choice(at, &regs, same);
                let out = self.way_out(at, &regs);
                self.k.m.terminate(at, Term::CondBr(c, out, all[t]));
            } else if t == f {
                self.k.m.terminate(at, Term::Br(all[t]));
            } else {
                let same = self.next(alike) != 0;
                let c = self.choice(at, &regs, same);
                self.k.m.terminate(at, Term::CondBr(c, all[t], all[f]));
                into[f].push((at, regs.clone()));
            }
            into[t].push((at, regs));
        }
        unreachable!()
    }

    fn way_out(&mut self, at: usize, regs: &[V]) -> usize {
        let kind = self.next(3);
        let out = if kind == 0 { None } else { self.turns.pop() };
        let Some(mut turn) = out else {
            let out = self.k.m.new_block();
            let writes = self.k.writes;
            for (r, &v) in regs.iter().enumerate() {
                let place = self.k.m.i32(2000 + r as u32);
                self.k.m.call(out, writes, vec![place, v]);
            }
            self.k.m.terminate(out, Term::Ret);
            return out;
        };
        let to = if kind == 1 {
            turn.out.push((at, regs.to_vec()));
            turn.exit
        } else {
            let again = self.k.m.new_block();
            let count = self.count_on(again, &turn);
            turn.out.push((again, regs.to_vec()));
            turn.back.push((again, regs.to_vec(), count));
            again
        };
        self.turns.push(turn);
        to
    }

    fn count_on(&mut self, latch: usize, turn: &Turn) -> V {
        let one = self.k.m.i32(1);
        let count = self.k.m.bin(latch, Bin::Add, turn.count, one);
        let again = self.k.m.cmp(latch, pred::IULT, count, turn.times);
        self.k.m.terminate(latch, Term::CondBr(again, turn.head, turn.exit));
        count
    }

    fn join(&mut self, phis: &[Vec<V>], into: &[Vec<(usize, Vec<V>)>]) {
        for (phis, into) in phis.iter().zip(into) {
            for (r, &p) in phis.iter().enumerate() {
                self.k.m.set_phi(p, into.iter().map(|(b, regs)| (regs[r], *b)).collect());
            }
        }
    }

    fn around(&mut self, from: usize, regs: Vec<V>, alike: u64, depth: u32) -> (usize, Vec<V>) {
        let (head, exit) = (self.k.m.new_block(), self.k.m.new_block());
        let i32t = self.k.m.int(32);
        self.k.m.terminate(from, Term::Br(head));
        let joins: Vec<V> = (0..5).map(|_| self.k.m.phi(head, i32t)).collect();
        let blocks = 3 + self.next(8) as usize;
        let times = 1 + self.next(3) as u32;
        let [zero, times] = [0, times].map(|v| self.k.m.i32(v));
        self.turns.push(Turn { head, exit, count: joins[4], times, out: Vec::new(), back: Vec::new() });
        let (latch, end) = self.web(head, joins[..4].to_vec(), blocks, alike, depth);
        let mut turn = self.turns.pop().expect("this loop");
        let count = self.count_on(latch, &turn);
        turn.out.push((latch, end.clone()));
        turn.back.push((latch, end, count));
        for (r, &p) in joins[..4].iter().enumerate() {
            let round = turn.back.iter().map(|(b, regs, _)| (regs[r], *b));
            self.k.m.set_phi(p, std::iter::once((regs[r], from)).chain(round).collect());
        }
        let round = turn.back.iter().map(|x| (x.2, x.0));
        self.k.m.set_phi(joins[4], std::iter::once((zero, from)).chain(round).collect());
        let kept: Vec<V> = (0..4).map(|_| self.k.m.phi(exit, i32t)).collect();
        self.join(std::slice::from_ref(&kept), &[turn.out]);
        (exit, kept)
    }
}

fn tangled(seed: u64, blocks: usize, alike: u64, ways_out: bool) -> Module {
    let mut k = kit_with(true);
    let i32t = k.m.int(32);
    let fty = k.m.func_ty(i32t, vec![i32t, i32t]);
    let input = k.m.function("dx.op.loadInput.i32", fty, Some(Attr::ReadNone), false);
    let table = k.m.function("dx.op.waveReadLaneFirst.i32", fty, Some(Attr::NoUnwind), false);
    let first = k.b;
    let rng = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut t = Tangle { k, rng, input, table, ways_out, turns: Vec::new() };
    let zero = t.k.m.i32(0);
    let regs: Vec<V> = (0..4)
        .map(|r| {
            let r = t.k.m.i32(r);
            t.k.m.call(first, t.input, vec![zero, r])
        })
        .collect();
    let (last, regs) = t.web(first, regs, blocks, alike, 2);
    for (r, v) in regs.into_iter().enumerate() {
        let at = t.k.m.i32(1000 + r as u32);
        t.k.m.call(last, t.k.writes, vec![at, v]);
    }
    t.k.m.terminate(last, Term::Ret);
    t.k.m
}

fn sound(m: &Module) {
    let Tree { order, preds, idom, .. } = m.dominator_tree();
    let mut made = vec![usize::MAX; m.insts.len()];
    for &b in &order {
        for &i in m.blocks[b].phis.iter().chain(&m.blocks[b].body) {
            made[i as usize] = b;
        }
    }
    let known = |v: V, at: usize| match v {
        V::Inst(i) => made[i as usize] != usize::MAX && Module::dominates(&idom, made[i as usize], at),
        _ => true,
    };
    for &b in &order {
        for &p in &m.blocks[b].phis {
            let Op::Phi(incoming) = &m.insts[p as usize].op else { panic!("a join") };
            let mut from: Vec<usize> = incoming.iter().map(|x| x.1).filter(|&x| idom[x] != usize::MAX).collect();
            let mut want = preds[b].clone();
            from.sort_unstable();
            want.sort_unstable();
            assert_eq!(from, want, "one value for every way into block {b}");
            assert!(incoming.iter().all(|&(v, from)| idom[from] == usize::MAX || known(v, from)), "block {b}");
        }
        if let Some(Term::CondBr(c, t, f)) = m.blocks[b].term {
            assert!(known(c, b) && t != f, "block {b}");
        }
    }
}

#[test]
fn nested_joins_leave_what_tangled_programs_store() {
    let mut nested = 0;
    for seed in 1..=1200u64 {
        let blocks = 4 + (seed % 40) as usize;
        let inputs = inputs_of(seed);
        let mut m = tangled(seed, blocks, 1 + seed % 9, seed % 3 == 0);
        sound(&m);
        let expected: Vec<_> = inputs.iter().map(|i| run(&m, i)).collect();
        nested += m.nest_joins(2);
        sound(&m);
        let left = m.shape_of_joins().map(|shape| m.widest_side_join(&shape));
        assert_eq!(left, Some(0), "seed {seed}: a join from the side");
        for (i, want) in inputs.iter().zip(&expected) {
            assert_eq!(&run(&m, i), want, "seed {seed}");
        }
        assert_eq!(m.nest_joins(2), 0, "seed {seed}: a second time");
        m.single_latches();
        sound(&m);
        for (i, want) in inputs.iter().zip(&expected) {
            assert_eq!(&run(&m, i), want, "seed {seed}, one latch a loop");
        }
        m.write();
    }
    assert!(nested > 800, "{nested} regions nested");
}

#[test]
fn a_join_from_the_side_is_met_by_every_way_out_of_its_tree() {
    let mut k = kit_with(true);
    let i32t = k.m.int(32);
    let fty = k.m.func_ty(i32t, vec![i32t, i32t]);
    let table = k.m.function("dx.op.waveReadLaneFirst.i32", fty, Some(Attr::NoUnwind), false);
    let first = k.b;
    let zero = k.m.i32(0);
    let [a, b, c, side, end] = std::array::from_fn(|_| k.m.new_block());
    let test = |k: &mut Kit, at: usize, row: u32| {
        let row = k.m.i32(row);
        let v = k.m.call(at, table, vec![zero, row]);
        k.m.cmp(at, pred::EQ, v, zero)
    };
    let on = test(&mut k, first, 1);
    k.m.terminate(first, Term::CondBr(on, a, b));
    let on = test(&mut k, a, 2);
    k.m.terminate(a, Term::CondBr(on, side, c));
    let on = test(&mut k, b, 3);
    k.m.terminate(b, Term::CondBr(on, side, end));
    k.m.terminate(c, Term::Br(end));
    let from = k.m.phi(side, i32t);
    let (one, two, five) = (k.m.i32(1), k.m.i32(2), k.m.i32(5));
    k.m.set_phi(from, vec![(one, a), (two, b)]);
    let more = k.m.bin(side, Bin::Add, from, five);
    k.m.terminate(side, Term::Br(end));
    let out = k.m.phi(end, i32t);
    k.m.set_phi(out, vec![(more, side), (one, c), (five, b)]);
    k.m.call(end, k.writes, vec![zero, out]);
    k.m.terminate(end, Term::Ret);
    let mut m = k.m;
    sound(&m);
    let inputs = inputs_of(3);
    let expected: Vec<_> = inputs.iter().map(|i| run(&m, i)).collect();

    assert_eq!(m.nest_joins(3), 0, "two ways are not wide");
    assert_eq!(m.nest_joins(2), 1);
    sound(&m);
    assert!(inputs.iter().zip(&expected).all(|(i, want)| &run(&m, i) == want));
    let shape = m.shape_of_joins().unwrap();
    assert_eq!(m.widest_side_join(&shape), 0);
    let meet = shape.tree.idom[side];
    assert!(successors(m.blocks[meet].term).contains(&end));
    assert_eq!(shape.tree.preds[meet].len(), 3, "a branch whose two arms leave comes as one way");
    assert!(m.blocks[b].body.iter().any(|&i| matches!(m.insts[i as usize].op, Op::Select(..))));
}

#[test]
fn a_way_out_of_the_program_does_not_hide_the_end_of_a_nest() {
    let mut k = kit_with(true);
    let i32t = k.m.int(32);
    let fty = k.m.func_ty(i32t, vec![i32t, i32t]);
    let input = k.m.function("dx.op.loadInput.i32", fty, Some(Attr::ReadNone), false);
    let table = k.m.function("dx.op.waveReadLaneFirst.i32", fty, Some(Attr::NoUnwind), false);
    let first = k.b;
    let zero = k.m.i32(0);
    let [a, b, side, end, out] = std::array::from_fn(|_| k.m.new_block());
    let lane = k.m.call(first, input, vec![zero, zero]);
    let [on, on_a, on_b] = [1, 2, 3].map(|row| {
        let row = k.m.i32(row);
        let v = k.m.call(first, table, vec![zero, row]);
        k.m.cmp(first, pred::EQ, v, zero)
    });
    k.m.terminate(first, Term::CondBr(on, a, b));
    k.m.terminate(a, Term::CondBr(on_a, side, end));
    k.m.terminate(b, Term::CondBr(on_b, side, end));
    let gone = k.m.cmp(side, pred::EQ, lane, zero);
    k.m.terminate(side, Term::CondBr(gone, out, end));
    k.m.terminate(out, Term::Ret);
    k.m.call(end, k.writes, vec![zero, lane]);
    k.m.terminate(end, Term::Ret);
    let mut m = k.m;
    sound(&m);
    let inputs = inputs_of(5);
    let expected: Vec<_> = inputs.iter().map(|i| run(&m, i)).collect();
    assert_eq!(m.nest_joins(2), 1);
    sound(&m);
    assert!(inputs.iter().zip(&expected).all(|(i, want)| &run(&m, i) == want));
    assert_eq!(m.widest_side_join(&m.shape_of_joins().unwrap()), 0);
}

#[test]
fn a_join_with_nothing_in_it_is_passed() {
    let mut k = kit_with(true);
    let i32t = k.m.int(32);
    let first = k.b;
    let [a, b, plain, other, end] = std::array::from_fn(|_| k.m.new_block());
    let [zero, one, two] = [0, 1, 2].map(|v| k.m.i32(v));
    let v = k.m.call(first, k.reads, vec![zero, one]);
    let on = k.m.cmp(first, pred::EQ, v, zero);
    k.m.terminate(first, Term::CondBr(on, a, b));
    let on = k.m.cmp(a, pred::EQ, v, one);
    k.m.terminate(a, Term::CondBr(on, plain, end));
    let on = k.m.cmp(b, pred::EQ, v, two);
    k.m.terminate(b, Term::CondBr(on, plain, other));
    k.m.terminate(plain, Term::Br(end));
    k.m.terminate(other, Term::Br(end));
    let out = k.m.phi(end, i32t);
    k.m.set_phi(out, vec![(one, plain), (two, a), (zero, other)]);
    k.m.call(end, k.writes, vec![zero, out]);
    k.m.terminate(end, Term::Ret);
    let mut m = k.m;
    sound(&m);
    let inputs = inputs_of(9);
    let expected: Vec<_> = inputs.iter().map(|i| run(&m, i)).collect();
    assert_eq!(m.pass_plain_joins(), 1, "the way that has the end beside it keeps the block");
    sound(&m);
    assert!(inputs.iter().zip(&expected).all(|(i, want)| &run(&m, i) == want));
    assert_eq!(m.widest_side_join(&m.shape_of_joins().unwrap()), 0);
}
