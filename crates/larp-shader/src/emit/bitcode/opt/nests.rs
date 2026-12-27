use std::collections::{HashMap, HashSet};

use super::{Module, Op, Term, Tree, Ty, V, pred, successors};

#[cfg(any())]
#[path = "nests_tests.rs"]
mod tests;

const NONE: usize = usize::MAX;

struct Region {
    joins: Vec<usize>,
    end: usize,
    parts: Vec<Vec<usize>>,
    number: Vec<usize>,
}

struct Way {
    from: usize,
    on: Option<V>,
    arms: Vec<(usize, Vec<V>)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Carried {
    Known(V),
    Slot(usize),
}

struct Shape {
    tree: Tree,
    number: Vec<usize>,
    inner: Vec<usize>,
    inside: HashMap<usize, Vec<bool>>,
}

struct Course {
    stays: Vec<bool>,
    after: Vec<usize>,
}

impl Module {
    pub(crate) fn nest_joins(&mut self, wide: usize) -> usize {
        let mut m = self.clone();
        m.single_latches();
        if m.shape_of_joins().is_none_or(|shape| m.widest_side_join(&shape) < wide) {
            return 0;
        }
        let nested = m.nest_all();
        if nested > 0 {
            *self = m;
        }
        nested
    }

    fn nest_all(&mut self) -> usize {
        self.pass_plain_joins();
        let mut nested = 0;
        while let Some(region) = self.unnested() {
            self.nest(&region);
            nested += 1;
        }
        nested
    }

    fn shape_of_joins(&self) -> Option<Shape> {
        let n = self.blocks.len();
        if n == 0 {
            return None;
        }
        let tree = self.dominator_tree();
        let mut number = vec![NONE; n];
        for (k, &b) in tree.order.iter().enumerate() {
            number[b] = k;
        }
        for &b in &tree.order {
            let to = successors(self.blocks[b].term);
            let twice = matches!(*to, [t, f] if t == f);
            if twice || to.iter().any(|&s| number[s] <= number[b] && !Self::dominates(&tree.idom, s, b)) {
                return None;
            }
        }
        let mut inner = vec![NONE; n];
        let mut inside = HashMap::new();
        for lp in self.natural_loops(&tree).into_iter().rev() {
            for (b, _) in lp.inside.iter().enumerate().filter(|(_, inside)| **inside) {
                inner[b] = lp.header;
            }
            inside.insert(lp.header, lp.inside);
        }
        Some(Shape { tree, number, inner, inside })
    }

    fn course(&self, shape: &Shape, around: usize) -> Option<Course> {
        let Shape { tree, inside, .. } = shape;
        let held = |b: usize| inside.get(&around).is_none_or(|held| held[b]);
        let ends = |b: usize| match self.blocks[b].term {
            Some(Term::Ret) => around == NONE,
            term => successors(term).contains(&around),
        };
        let leads = |last: usize| {
            let mut stays = vec![false; self.blocks.len()];
            stays[last] = true;
            let mut work = vec![last];
            while let Some(b) = work.pop() {
                for &p in tree.preds[b].iter().filter(|&&p| held(p)) {
                    if b != around && !stays[p] {
                        stays[p] = true;
                        work.push(p);
                    }
                }
            }
            stays
        };
        let ways = tree.order.iter().copied().filter(|&b| held(b) && ends(b)).map(|b| (b, leads(b)));
        let (_, stays) = ways.max_by_key(|(b, stays)| (stays.iter().filter(|&&s| s).count(), tree.preds[*b].len()))?;
        let mut cut = HashSet::new();
        for &b in tree.order.iter().filter(|&&b| stays[b]) {
            for &s in successors(self.blocks[b].term).iter() {
                if !stays[s] || s == around {
                    cut.insert((b, s));
                }
            }
        }
        Some(Course { stays, after: self.post_dominators_without(tree, &cut) })
    }

    fn widest_side_join(&self, shape: &Shape) -> usize {
        let Shape { tree, number, inner, .. } = shape;
        let mut courses: HashMap<usize, Option<Course>> = HashMap::new();
        let mut widest = 0;
        for &b in &tree.order[1..] {
            let ways = tree.preds[b].iter().filter(|&&p| number[p] < number[b]).count();
            let above = tree.idom[b];
            if ways < 2 || ways <= widest {
                continue;
            }
            let course = courses.entry(inner[above]).or_insert_with(|| self.course(shape, inner[above]));
            if course.as_ref().is_some_and(|c| c.stays[b] && c.stays[above] && c.after[above] != b) {
                widest = ways;
            }
        }
        widest
    }

    fn pass_plain_joins(&mut self) -> usize {
        let Tree { order, mut preds, idom, .. } = self.dominator_tree();
        let header: Vec<bool> =
            (0..self.blocks.len()).map(|b| preds[b].iter().any(|&p| Self::dominates(&idom, b, p))).collect();
        let mut passed = 0;
        for &e in order[1..].iter().rev() {
            let blk = &self.blocks[e];
            let Some(Term::Br(to)) = blk.term else { continue };
            if preds[e].len() < 2 || header[e] || header[to] || !blk.phis.is_empty() || !blk.body.is_empty() {
                continue;
            }
            let (straight, kept): (Vec<usize>, Vec<usize>) =
                preds[e].iter().partition(|&&p| !successors(self.blocks[p].term).contains(&to));
            if straight.is_empty() {
                continue;
            }
            for &p in &straight {
                self.turn(p, e, to);
            }
            for k in 0..self.blocks[to].phis.len() {
                let phi = self.blocks[to].phis[k] as usize;
                if let Op::Phi(incoming) = &mut self.insts[phi].op
                    && let Some(at) = incoming.iter().position(|x| x.1 == e)
                {
                    let v = incoming[at].0;
                    if kept.is_empty() {
                        incoming.swap_remove(at);
                    }
                    incoming.extend(straight.iter().map(|&p| (v, p)));
                }
            }
            if kept.is_empty() {
                preds[to].retain(|&p| p != e);
            }
            preds[to].extend(&straight);
            passed += straight.len();
            preds[e] = kept;
        }
        passed
    }

    fn turn(&mut self, at: usize, from: usize, to: usize) {
        let via = |b: usize| if b == from { to } else { b };
        self.blocks[at].term = match self.blocks[at].term {
            Some(Term::Br(b)) => Some(Term::Br(via(b))),
            Some(Term::CondBr(c, t, f)) => Some(Term::CondBr(c, via(t), via(f))),
            other => other,
        };
    }

    fn unnested(&self) -> Option<Region> {
        let shape = self.shape_of_joins()?;
        let Shape { tree, number, inner, .. } = &shape;
        let mut courses: HashMap<usize, Option<Course>> = HashMap::new();
        let mut part = vec![NONE; self.blocks.len()];
        for &d in &tree.order {
            let ways = |j: usize| tree.preds[j].iter().filter(|&&p| number[p] < number[j]).count();
            if tree.children[d].len() < 2 || !tree.children[d].iter().any(|&j| ways(j) > 1) {
                continue;
            }
            let around = inner[d];
            let course = courses.entry(around).or_insert_with(|| self.course(&shape, around));
            let Some(Course { stays, after }) = course else { continue };
            let end = after[d];
            if !stays[d] || end >= self.blocks.len() {
                continue;
            }
            let mut joins: Vec<usize> =
                tree.children[d].iter().copied().filter(|&j| j != end && stays[j] && number[j] < number[end] && ways(j) > 1).collect();
            if joins.is_empty() {
                continue;
            }
            joins.sort_unstable_by_key(|&j| number[j]);
            part[d] = 0;
            let mut held = vec![d];
            let mut work = vec![d];
            let mut whole = true;
            while let Some(b) = work.pop() {
                for &s in successors(self.blocks[b].term).iter().filter(|&&s| s != end && s != around && stays[s]) {
                    if number[s] <= number[b] {
                        whole &= s != d && part[s] != NONE;
                    } else if part[s] == NONE {
                        whole &= Self::dominates(&tree.idom, d, s);
                        part[s] = 0;
                        held.push(s);
                        work.push(s);
                    }
                }
            }
            if whole {
                held.sort_unstable_by_key(|&b| number[b]);
                for &b in &held[1..] {
                    part[b] = joins.iter().position(|&j| j == b).map_or(part[tree.idom[b]], |k| k + 1);
                }
                let mut parts = vec![Vec::new(); joins.len() + 1];
                for &b in &held {
                    parts[part[b]].push(b);
                }
                return Some(Region { joins, end, parts, number: shape.number });
            }
            for &b in &held {
                part[b] = NONE;
            }
        }
        None
    }

    fn nest(&mut self, region: &Region) {
        let last = region.joins.len();
        let targets: Vec<usize> = region.joins.iter().copied().chain([region.end]).collect();
        let meets: Vec<usize> = (0..last).map(|_| self.new_block()).collect();
        let ways = self.ways_out(region, &targets, &meets);
        let (carried, slots) = self.carried(region, &targets, &ways);
        for (to, &t) in targets.iter().enumerate() {
            let gone: HashSet<usize> =
                ways.iter().flatten().filter(|w| w.arms.iter().any(|a| a.0 == to)).map(|w| w.from).collect();
            for k in 0..self.blocks[t].phis.len() {
                let phi = self.blocks[t].phis[k] as usize;
                if let Op::Phi(incoming) = &mut self.insts[phi].op {
                    incoming.retain(|x| !gone.contains(&x.1));
                }
            }
        }
        let mut needed = vec![vec![false; slots.len()]; last];
        for (to, how) in carried.iter().enumerate() {
            let goes = |out: &Vec<Way>| out.iter().flat_map(|w| &w.arms).any(|a| a.0 == to);
            let Some(first) = ways.iter().position(goes) else { continue };
            for how in how {
                if let Carried::Slot(slot) = *how {
                    needed[first..=to.min(last - 1)].iter_mut().for_each(|n| n[slot] = true);
                }
            }
        }
        let i32t = self.int(32);
        let mut before: Option<(V, Vec<V>)> = None;
        for (k, &meet) in meets.iter().enumerate() {
            let which = self.phi(meet, i32t);
            let mut incoming: Vec<(V, usize)> = before.iter().map(|b| (b.0, meets[k - 1])).collect();
            for w in &ways[k] {
                let to: Vec<Option<V>> = w.arms.iter().map(|a| Some(self.i32(a.0 as u32))).collect();
                incoming.push((self.either(w, &to, i32t), w.from));
            }
            self.set_phi(which, incoming);
            let mut held: Vec<V> = slots.iter().map(|&ty| self.undef(ty)).collect();
            for slot in (0..slots.len()).filter(|&s| needed[k][s]) {
                let value = self.phi(meet, slots[slot]);
                let mut incoming: Vec<(V, usize)> = before.iter().map(|b| (b.1[slot], meets[k - 1])).collect();
                for w in &ways[k] {
                    let place = |to: usize| carried[to].iter().position(|how| *how == Carried::Slot(slot));
                    let values: Vec<Option<V>> = w.arms.iter().map(|a| place(a.0).map(|q| a.1[q])).collect();
                    incoming.push((self.either(w, &values, slots[slot]), w.from));
                }
                self.set_phi(value, incoming);
                held[slot] = value;
            }
            let number = self.i32(k as u32);
            let here = self.cmp(meet, pred::EQ, which, number);
            self.blocks[meet].term = Some(Term::CondBr(here, targets[k], meets.get(k + 1).copied().unwrap_or(region.end)));
            self.arrive(targets[k], meet, &carried[k], &held);
            if k + 1 == last {
                self.arrive(region.end, meet, &carried[last], &held);
            }
            before = Some((which, held));
        }
    }

    fn either(&mut self, way: &Way, values: &[Option<V>], ty: Ty) -> V {
        let nothing = self.undef(ty);
        let mut made = values.iter().copied().flatten().filter(|&v| v != nothing);
        match (way.on, made.next(), made.next()) {
            (Some(on), Some(t), Some(f)) if t != f => self.select(way.from, on, t, f),
            (_, one, _) => one.unwrap_or(nothing),
        }
    }

    fn ways_out(&mut self, region: &Region, targets: &[usize], meets: &[usize]) -> Vec<Vec<Way>> {
        let mut ways = Vec::with_capacity(meets.len());
        for (part, &meet) in region.parts.iter().zip(meets) {
            let mut out: Vec<Way> = Vec::new();
            for &b in part {
                let mut arms = Vec::new();
                for &t in successors(self.blocks[b].term).iter().filter(|&&t| region.number[t] > region.number[b]) {
                    if let Some(to) = targets.iter().position(|&x| x == t) {
                        arms.push((to, self.blocks[t].phis.iter().map(|&p| self.arriving(p, b)).collect()));
                    }
                }
                let on = match self.blocks[b].term {
                    Some(Term::CondBr(c, ..)) if arms.len() == 2 => Some(c),
                    _ => None,
                };
                match arms.first() {
                    None => continue,
                    Some(_) if on.is_some() => self.blocks[b].term = Some(Term::Br(meet)),
                    Some(&(to, _)) => self.turn(b, targets[to], meet),
                }
                out.push(Way { from: b, on, arms });
            }
            ways.push(out);
        }
        ways
    }

    fn arriving(&self, phi: u32, from: usize) -> V {
        match &self.insts[phi as usize].op {
            Op::Phi(incoming) => incoming.iter().find(|x| x.1 == from).map(|x| x.0),
            _ => None,
        }
        .expect("a value for every way into a join")
    }

    fn carried(&self, region: &Region, targets: &[usize], ways: &[Vec<Way>]) -> (Vec<Vec<Carried>>, Vec<Ty>) {
        let within: HashSet<u32> = region
            .parts
            .iter()
            .flatten()
            .skip(1)
            .flat_map(|&b| self.blocks[b].phis.iter().chain(&self.blocks[b].body).copied())
            .collect();
        let mut slots: Vec<Ty> = Vec::new();
        let mut carried = Vec::with_capacity(targets.len());
        for (to, &t) in targets.iter().enumerate() {
            let mut taken = vec![false; slots.len()];
            let mut held = Vec::with_capacity(self.blocks[t].phis.len());
            for (q, &phi) in self.blocks[t].phis.iter().enumerate() {
                let arms = ways.iter().flatten().flat_map(|w| &w.arms);
                let mut values = arms.filter(|a| a.0 == to).map(|a| a.1[q]);
                let first = values.next().filter(|v| !matches!(v, V::Inst(i) if within.contains(i)));
                if let Some(v) = first.filter(|&v| values.all(|x| x == v)) {
                    held.push(Carried::Known(v));
                    continue;
                }
                let ty = self.insts[phi as usize].ty;
                let slot = (0..slots.len()).find(|&s| slots[s] == ty && !taken[s]).unwrap_or_else(|| {
                    slots.push(ty);
                    taken.push(false);
                    slots.len() - 1
                });
                taken[slot] = true;
                held.push(Carried::Slot(slot));
            }
            carried.push(held);
        }
        (carried, slots)
    }

    fn arrive(&mut self, at: usize, meet: usize, carried: &[Carried], held: &[V]) {
        for (k, how) in carried.iter().enumerate() {
            let phi = self.blocks[at].phis[k] as usize;
            let value = match *how {
                Carried::Known(v) => v,
                Carried::Slot(slot) => held[slot],
            };
            if let Op::Phi(incoming) = &mut self.insts[phi].op {
                incoming.push((value, meet));
            }
        }
    }
}
