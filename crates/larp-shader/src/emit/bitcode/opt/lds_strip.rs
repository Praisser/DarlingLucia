use std::collections::HashMap;

use super::map_operands;
use crate::emit::bitcode::{MdDef, Module, Op, TypeDef, V, for_each_operand};

pub(crate) fn write_only_lds_strip() -> bool {
    #[cfg(test)]
    if let Some(on) = TEST_WRITE_ONLY_LDS_STRIP.get() {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var_os("LARP_WRITE_ONLY_LDS_STRIP")
            .is_none_or(|v| v.to_str().map(str::trim) != Some("0"))
    })
}

#[cfg(test)]
thread_local! {
    pub(crate) static TEST_WRITE_ONLY_LDS_STRIP: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

impl Module {
    pub(crate) fn strip_write_only_lds(&mut self, current_lds_dwords: u32) -> u32 {
        let lds_globals: Vec<usize> = self
            .globals
            .iter()
            .enumerate()
            .filter_map(|(i, g)| (g.space == 3 && g.init.is_none()).then_some(i))
            .collect();
        let &[g_idx] = lds_globals.as_slice() else {
            return current_lds_dwords;
        };
        let arr_ty = self.globals[g_idx].ty;
        let TypeDef::Array(len, elem_ty) = self.types[arr_ty.0 as usize] else {
            return current_lds_dwords;
        };
        if len == 0 || self.types[elem_ty.0 as usize] != TypeDef::Int(32) {
            return current_lds_dwords;
        }

        let reached = self.reached();
        let g_val = V::Global(g_idx as u32);
        for md in &self.mds {
            if matches!(md, MdDef::Value(_, v) if *v == g_val) {
                return current_lds_dwords;
            }
        }

        let mut gep_indices: HashMap<u32, V> = HashMap::new();
        for (b, blk) in self.blocks.iter().enumerate() {
            if !reached[b] {
                continue;
            }
            for &i in blk.phis.iter().chain(&blk.body) {
                let mut mentions_g = false;
                for_each_operand(&self.insts[i as usize].op, |v| {
                    mentions_g |= v == g_val;
                });
                if !mentions_g {
                    continue;
                }
                match &self.insts[i as usize].op {
                    Op::Gep(ty, base, idxs)
                        if *ty == arr_ty
                            && *base == g_val
                            && idxs.len() == 2
                            && self.int_value(idxs[0]) == Some(0) =>
                    {
                        gep_indices.insert(i, idxs[1]);
                    }
                    _ => return current_lds_dwords,
                }
            }
        }

        let mut reads = 0usize;
        let mut atomics = 0usize;
        for (b, blk) in self.blocks.iter().enumerate() {
            if !reached[b] {
                continue;
            }
            for &i in blk.phis.iter().chain(&blk.body) {
                let op = &self.insts[i as usize].op;
                let mut gep_operands = Vec::new();
                for_each_operand(op, |v| {
                    if let V::Inst(u) = v
                        && gep_indices.contains_key(&u)
                    {
                        gep_operands.push(u);
                    }
                });
                if gep_operands.is_empty() {
                    continue;
                }
                match op {
                    Op::Load(V::Inst(u)) if gep_operands.as_slice() == [*u] => reads += 1,
                    Op::Store(V::Inst(u), val)
                        if gep_operands.as_slice() == [*u]
                            && !matches!(val, V::Inst(vu) if gep_indices.contains_key(vu)) => {}
                    Op::AtomicRmw(_, V::Inst(u), val)
                        if gep_operands.as_slice() == [*u]
                            && !matches!(val, V::Inst(vu) if gep_indices.contains_key(vu)) =>
                    {
                        atomics += 1;
                    }
                    Op::CmpXchg(V::Inst(u), cmp_v, new_v)
                        if gep_operands.as_slice() == [*u]
                            && !matches!(cmp_v, V::Inst(vu) if gep_indices.contains_key(vu))
                            && !matches!(new_v, V::Inst(vu) if gep_indices.contains_key(vu)) =>
                    {
                        atomics += 1;
                    }
                    _ => return current_lds_dwords,
                }
            }
        }
        if reads != 0 || atomics != 0 {
            return current_lds_dwords;
        }

        for (b, blk) in self.blocks.iter_mut().enumerate() {
            if reached[b] {
                blk.body.retain(|&i| {
                    !matches!(self.insts[i as usize].op, Op::Store(V::Inst(u), _) if gep_indices.contains_key(&u))
                });
            }
        }
        self.drop_dead();
        self.drop_unused_globals_all();
        crate::emit::fired("WRITE-ONLY-LDS");
        0
    }

    fn drop_unused_globals_all(&mut self) {
        let mut used = vec![false; self.globals.len()];
        for blk in &self.blocks {
            for &i in blk.phis.iter().chain(&blk.body) {
                for_each_operand(&self.insts[i as usize].op, |v| {
                    if let V::Global(g) = v {
                        used[g as usize] = true;
                    }
                });
            }
        }
        for md in &self.mds {
            if let MdDef::Value(_, V::Global(g)) = md {
                used[*g as usize] = true;
            }
        }
        if used.iter().all(|&u| u) {
            return;
        }
        let mut new = vec![u32::MAX; used.len()];
        for (next, (old, _)) in used.iter().enumerate().filter(|u| *u.1).enumerate() {
            new[old] = next as u32;
        }
        let mut old = 0;
        self.globals.retain(|_| {
            old += 1;
            used[old - 1]
        });
        let renumber = |v: V| match v {
            V::Global(g) if used.get(g as usize) == Some(&true) => V::Global(new[g as usize]),
            v => v,
        };
        for inst in &mut self.insts {
            map_operands(&mut inst.op, renumber);
        }
        for md in &mut self.mds {
            if let MdDef::Value(_, v) = md {
                *v = renumber(*v);
            }
        }
    }
}
