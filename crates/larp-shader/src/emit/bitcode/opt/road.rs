//! Steady light on wet and mirrored roads.
//!
//! Road materials read the normals of two or four layers, each in a branch of its own, at one of
//! two coordinate pairs. Neighbouring pixels can leave out different layers, so an implicit
//! gradient there can take a pixel that never made the coordinates, and the sampler then takes a
//! level far off: bright and dark specks that flash under headlights and street lamps. The
//! gradients are taken where the pairs join, above the branches.
//!
//! Adapted from another GPL-3.0-or-later build.

use std::collections::HashMap;

use crate::emit::bitcode::{Attr, Cast, Module, Op, V};

/// `LARP_ROAD_GRADIENTS=0` leaves the layers' reads as they are.
pub(super) fn road_gradients_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("LARP_ROAD_GRADIENTS")
            .map_or(true, |v| !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
    })
}

impl Module {
    /// `x`, or the value it is only the bits of.
    fn bits_of(&self, x: V) -> V {
        match self.op_of(x) {
            Some(&Op::Cast(Cast::Bitcast, bits)) => bits,
            _ => x,
        }
    }

    /// Reads the layers of a road (the module's head says which) with the gradients of their
    /// join; false where the module has not that shape.
    pub(super) fn road_normal_gradients(&mut self) -> bool {
        let Some(&sample) = self.func_ids.get("dx.op.sample.f32") else {
            return false;
        };
        let reached = self.reached();
        let mut joins = HashMap::new();
        let mut channels = HashMap::<u32, u32>::new();
        for (block, b) in self.blocks.iter().enumerate().filter(|(b, _)| reached[*b]) {
            joins.extend(b.phis.iter().map(|&id| (V::Inst(id), block)));
            for &id in &b.body {
                if let Op::Extract(V::Inst(read), channel) = self.insts[id as usize].op {
                    *channels.entry(read).or_default() |= 1 << channel;
                }
            }
        }

        let mut sites = Vec::new();
        for (block, b) in self.blocks.iter().enumerate().filter(|(b, _)| reached[*b]) {
            for (at, &id) in b.body.iter().enumerate() {
                let Op::Call(f, args) = &self.insts[id as usize].op else {
                    continue;
                };
                if *f != sample || args.len() != 11 || channels.get(&id) != Some(&3) {
                    continue;
                }
                let chosen = [args[3], args[4]].map(|x| self.op_of(self.bits_of(x)));
                let [Some(&Op::Select(cond, u, s)), Some(&Op::Select(other, v, t))] = chosen else {
                    continue;
                };
                let uv = [u, v, s, t].map(|x| self.bits_of(x));
                let Some(&join) = joins.get(&uv[0]) else {
                    continue;
                };
                if cond == other && uv.iter().all(|x| joins.get(x) == Some(&join)) {
                    sites.push((block, at, id, cond, join, uv));
                }
            }
        }
        let Some(&(.., join, uv)) = sites.first() else {
            return false;
        };
        let tree = self.dominator_tree();
        if !sites.iter().all(|&(block, .., j, pairs)| {
            j == join && pairs == uv && block != join && Self::dominates(&tree.idom, join, block)
        }) {
            return false;
        }

        let float = self.float();
        let uv = uv.map(|x| if self.type_of(x) == float { x } else { self.cast(join, Cast::Bitcast, x, float) });
        let gradients =
            [85, 86].map(|fine| uv.map(|x| self.emit_dx_op(join, "unary.f32", Attr::ReadNone, float, fine, &[x])));
        let undef = self.undef(float);
        for &(block, at, id, cond, ..) in sites.iter().rev() {
            let rest = self.blocks[block].body.split_off(at);
            let axes = gradients.map(|[u, v, s, t]| {
                let x = self.select(block, cond, u, s);
                [x, self.select(block, cond, v, t), undef]
            });
            let Op::Call(_, args) = &self.insts[id as usize].op else {
                unreachable!()
            };
            let mut args = args[1..].to_vec();
            args.splice(9..9, axes.into_iter().flatten());
            let ret = self.insts[id as usize].ty;
            let V::Inst(read) = self.emit_dx_op(block, "sampleGrad.f32", Attr::ReadOnly, ret, 63, &args) else {
                unreachable!()
            };
            self.blocks[block].body.pop();
            self.insts[id as usize].op = self.insts[read as usize].op.clone();
            self.blocks[block].body.extend(rest);
        }
        self.drop_unused_functions();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::emit::bitcode::{Term, pred};

    struct Road {
        m: Module,
        join: usize,
        layers: Vec<usize>,
    }

    fn road(layers: usize, integers: bool) -> Road {
        let mut m = Module::default();
        let [entry, near, far, join] = [(); 4].map(|_| m.new_block());
        let (float, int) = (m.float(), m.int(32));
        let varying = m.global("varying", float, 3);
        let depth = m.load(entry, varying);
        let half = m.f32(0.5f32.to_bits());
        let close = m.cmp(entry, pred::OGT, depth, half);
        m.terminate(entry, Term::CondBr(close, near, far));
        m.terminate(near, Term::Br(join));
        m.terminate(far, Term::Br(join));
        let (part, there) = if integers {
            (m.cast(entry, Cast::Bitcast, depth, int), m.i32(0.5f32.to_bits()))
        } else {
            (depth, half)
        };
        let [u, v, s, t] = [(); 4].map(|_| {
            let joined = m.phi(join, m.type_of(part));
            m.set_phi(joined, vec![(part, near), (there, far)]);
            joined
        });
        let ret = m.named_struct("dx.types.ResRet.f32", vec![float, float, float, float, int]);
        let (zero, none, unread) = (m.i32(0), m.undef(float), m.undef(int));
        let mut from = join;
        let layers = (0..layers)
            .map(|_| {
                let [layer, next] = [(); 2].map(|_| m.new_block());
                let shown = m.cmp(from, pred::OGT, depth, half);
                m.terminate(from, Term::CondBr(shown, layer, next));
                let [x, y] = [(u, s), (v, t)].map(|(a, b)| {
                    let chosen = m.select(layer, close, a, b);
                    if integers { m.cast(layer, Cast::Bitcast, chosen, float) } else { chosen }
                });
                let args = [zero, zero, x, y, none, none, unread, unread, unread, none];
                let read = m.emit_dx_op(layer, "sample.f32", Attr::ReadOnly, ret, 60, &args);
                for channel in 0..2 {
                    let value = m.extract(layer, read, channel);
                    m.store(layer, varying, value);
                }
                m.terminate(layer, Term::Br(next));
                from = next;
                layer
            })
            .collect();
        m.terminate(from, Term::Ret);
        Road { m, join, layers }
    }

    fn calls(m: &Module, block: usize, name: &str) -> Vec<Vec<V>> {
        let Some(&f) = m.func_ids.get(name) else {
            return Vec::new();
        };
        m.blocks[block]
            .body
            .iter()
            .filter_map(|&id| match &m.insts[id as usize].op {
                Op::Call(g, args) if *g == f => Some(args.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn every_road_shape_reads_its_layers_with_the_gradients_of_their_join() {
        for (count, integers) in [(2, false), (4, false), (2, true), (4, true)] {
            let Road { mut m, join, layers } = road(count, integers);
            assert!(m.road_normal_gradients());
            // The gradients stand in the join, which every layer's block comes after.
            let tree = m.dominator_tree();
            assert!(layers.iter().all(|&layer| Module::dominates(&tree.idom, join, layer)));
            assert_eq!(calls(&m, join, "dx.op.unary.f32").len(), 8);
            for &layer in &layers {
                assert!(calls(&m, layer, "dx.op.sample.f32").is_empty());
                assert_eq!(calls(&m, layer, "dx.op.sampleGrad.f32").iter().map(Vec::len).collect::<Vec<_>>(), [17]);
            }
            assert!(!m.func_ids.contains_key("dx.op.sample.f32"));
            assert!(!m.road_normal_gradients(), "a second pass");
        }
    }

    #[test]
    fn a_layer_read_before_the_branches_keeps_every_read_as_it_is() {
        let Road { mut m, join, layers } = road(4, true);
        let moved = std::mem::take(&mut m.blocks[layers[0]].body);
        m.blocks[join].body.splice(0..0, moved);
        assert!(!m.road_normal_gradients());
        assert!(calls(&m, join, "dx.op.unary.f32").is_empty());
        assert_eq!(calls(&m, join, "dx.op.sample.f32").len(), 1);
    }
}
