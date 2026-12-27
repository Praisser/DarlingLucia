#![allow(dead_code)]

use super::Effect;
use crate::emit::bitcode::{Bin, Module, Op, Term, V, successors};

pub(crate) fn fixed_lds_stores() -> bool {
    #[cfg(test)]
    if let Some(on) = TEST_FIXED_LDS_STORES.get() {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var_os("LARP_FIXED_LDS_STORES")
            .is_none_or(|v| v.to_str().map(str::trim) != Some("0"))
    })
}

#[cfg(test)]
thread_local! {
    pub(crate) static TEST_FIXED_LDS_STORES: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

impl Module {
    fn same_test(&self, a: V, b: V) -> bool {
        match (a, b) {
            _ if a == b => true,
            (V::Inst(x), V::Inst(y)) => {
                match (&self.insts[x as usize].op, &self.insts[y as usize].op) {
                    (Op::Bin(Bin::And, p, q), Op::Bin(Bin::And, r, s)) => p == r && q == s,
                    _ => false,
                }
            }
            _ => false,
        }
    }

    pub(crate) fn fixed_when(&self, guard: V, v: V) -> Option<u32> {
        self.fixed_when_within(guard, v, 8)
    }

    fn fixed_when_within(&self, guard: V, v: V, depth: u32) -> Option<u32> {
        if let Some((_, k)) = self.int_k(v) {
            return u32::try_from(k).ok();
        }
        let (V::Inst(i), true) = (v, depth > 0) else {
            return None;
        };
        match self.insts[i as usize].op {
            Op::Select(when, held, _) if self.same_test(guard, when) => {
                self.fixed_when_within(guard, held, depth - 1)
            }
            Op::Bin(Bin::Add, a, b) => self
                .fixed_when_within(guard, a, depth - 1)?
                .checked_add(self.fixed_when_within(guard, b, depth - 1)?),
            _ => None,
        }
    }

    pub(super) fn gather_guarded_stores(&mut self) -> bool {
        let n = self.blocks.len();
        let reached = self.reached();
        let effects = self.effects();
        let mut preds = vec![0usize; n];
        for b in (0..n).filter(|&b| reached[b]) {
            for &s in successors(self.blocks[b].term).iter() {
                preds[s] += 1;
            }
        }
        let mut changed = false;
        for a in (0..n).filter(|&a| reached[a]) {
            let Some(Term::CondBr(test, arm, join)) = self.blocks[a].term else {
                continue;
            };
            let Some(Term::CondBr(again, next_arm, next_join)) = self.blocks[join].term else {
                continue;
            };
            let apart = [a, arm, join, next_arm, next_join];
            if (0..4).any(|i| apart[i + 1..].contains(&apart[i])) || arm == 0 || next_arm == 0 {
                continue;
            }
            let alone =
                |m: &Self, b: usize, from: usize| preds[b] == from && m.blocks[b].phis.is_empty();
            if again != test
                || !alone(self, arm, 1)
                || !alone(self, join, 2)
                || !alone(self, next_arm, 1)
                || !matches!(self.blocks[arm].term, Some(Term::Br(to)) if to == join)
                || self.blocks[arm].body.is_empty()
                || !self.blocks[arm]
                    .body
                    .iter()
                    .all(|&i| matches!(self.insts[i as usize].op, Op::Store(..) | Op::Gep(..)))
            {
                continue;
            }
            let computes =
                self.blocks[join]
                    .body
                    .iter()
                    .all(|&i| match &self.insts[i as usize].op {
                        Op::Bin(..)
                        | Op::Cast(..)
                        | Op::Cmp(..)
                        | Op::Select(..)
                        | Op::Extract(..)
                        | Op::Gep(..) => true,
                        Op::Call(f, _) => effects[*f as usize] == Effect::Pure,
                        _ => false,
                    });
            if !computes {
                continue;
            }
            let mut moved = std::mem::take(&mut self.blocks[arm].body);
            moved.append(&mut self.blocks[next_arm].body);
            self.blocks[next_arm].body = moved;
            self.blocks[a].term = Some(Term::Br(join));
            preds[arm] = 0;
            preds[join] = 1;
            changed = true;
        }
        if changed {
            crate::emit::fired("FIXED-LDS-STORES");
        }
        changed
    }
}
