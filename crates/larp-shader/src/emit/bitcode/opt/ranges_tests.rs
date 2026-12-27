use super::ranges::{URange, eval_ucmp_range, known_zeros_from_hi};
use super::{DEAD, FACTS, FOLD, LOADS, RANGES, REUSE};
use crate::emit::bitcode::{Attr, Bin, Module, Op, Term, V, pred};

const BASE: u32 = DEAD | FOLD | REUSE | FACTS | LOADS;

fn base_module() -> (Module, usize) {
    let mut m = Module::default();
    let void = m.void();
    let main_ty = m.func_ty(void, vec![]);
    m.ptr(main_ty);
    m.function("main", main_ty, None, true);
    let b = m.new_block();
    (m, b)
}

fn flat_id(m: &mut Module) -> V {
    let i32t = m.int(32);
    let fty = m.func_ty(i32t, vec![i32t]);
    m.ptr(fty);
    m.function(
        "dx.op.flattenedThreadIdInGroup.i32",
        fty,
        Some(Attr::ReadNone),
        false,
    )
}

fn count(m: &Module, b: usize, f: impl Fn(&Op) -> bool) -> usize {
    m.blocks[b]
        .body
        .iter()
        .filter(|&&i| f(&m.insts[i as usize].op))
        .count()
}

#[test]
fn a_proven_lds_bound_goes_and_a_dynamic_one_stays() {
    let (mut m, b) = base_module();
    let i32t = m.int(32);
    let arr = m.array(64, i32t);
    let lds = m.global("lds", arr, 3);
    let flat = flat_id(&mut m);
    let rty = m.func_ty(i32t, vec![i32t, i32t]);
    m.ptr(rty);
    let dyn_load = m.function("dx.op.bufferLoad.i32", rty, Some(Attr::ReadOnly), false);

    let op96 = m.i32(96);
    let tid = m.call(b, flat, vec![op96]);
    let two = m.i32(2);
    let byte_off = m.bin(b, Bin::Shl, tid, two);
    let idx = m.bin(b, Bin::LShr, byte_off, two);
    let limit = m.i32(64);
    let last = m.i32(63);
    let inside = m.cmp(b, pred::IULT, idx, limit);
    let clamped = m.select(b, inside, idx, last);
    let p = m.element(b, lds, clamped);
    let loaded = m.load(b, p);
    let zero = m.i32(0);
    let guarded_read = m.select(b, inside, loaded, zero);

    let dyn_idx = m.call(b, dyn_load, vec![zero, zero]);
    let dyn_in = m.cmp(b, pred::IULT, dyn_idx, limit);
    let dyn_clamped = m.select(b, dyn_in, dyn_idx, last);
    let p2 = m.element(b, lds, dyn_clamped);
    m.store(b, p2, guarded_read);
    m.terminate(b, Term::Ret);

    m.set_group(Some([64, 1, 1]), Some(32));
    m.optimise(BASE | RANGES);
    assert_eq!(count(&m, b, |op| matches!(op, Op::Cmp(..))), 1);
    assert_eq!(count(&m, b, |op| matches!(op, Op::Select(..))), 1);
    m.write();
}

#[test]
fn without_the_group_size_the_bound_stays() {
    let (mut m, b) = base_module();
    let i32t = m.int(32);
    let arr = m.array(64, i32t);
    let lds = m.global("lds", arr, 3);
    let flat = flat_id(&mut m);
    let op96 = m.i32(96);
    let tid = m.call(b, flat, vec![op96]);
    let (limit, last) = (m.i32(64), m.i32(63));
    let inside = m.cmp(b, pred::IULT, tid, limit);
    let clamped = m.select(b, inside, tid, last);
    let p = m.element(b, lds, clamped);
    m.store(b, p, tid);
    m.terminate(b, Term::Ret);
    m.optimise(BASE | RANGES);
    assert_eq!(count(&m, b, |op| matches!(op, Op::Cmp(..))), 1);
}

#[test]
fn a_store_guarded_by_a_proven_bound_is_made_unconditionally() {
    let (mut m, b) = base_module();
    let i32t = m.int(32);
    let arr = m.array(256, i32t);
    let lds = m.global("lds", arr, 3);
    let flat = flat_id(&mut m);
    let op96 = m.i32(96);
    let tid = m.call(b, flat, vec![op96]);
    let (four, two) = (m.i32(4), m.i32(2));
    let byte = m.bin(b, Bin::Mul, tid, four);
    let at = m.bin(b, Bin::Add, byte, four);
    let index = m.bin(b, Bin::LShr, at, two);
    let (limit, last) = (m.i32(256), m.i32(255));
    let ok = m.cmp(b, pred::IULT, index, limit);
    let index = m.select(b, ok, index, last);
    let p = m.element(b, lds, index);
    let (write, join) = (m.new_block(), m.new_block());
    m.terminate(b, Term::CondBr(ok, write, join));
    m.store(write, p, tid);
    m.terminate(write, Term::Br(join));
    m.terminate(join, Term::Ret);
    m.set_group(Some([128, 1, 1]), None);
    m.optimise(BASE | RANGES);
    assert!(matches!(m.blocks[b].term, Some(Term::Br(to)) if to == write));
    assert_eq!(
        count(&m, b, |op| matches!(op, Op::Cmp(..) | Op::Select(..))),
        0
    );
    m.write();
}

fn clamps_left_in_a_counted_loop(end: u32) -> usize {
    let (mut m, pre) = base_module();
    let i32t = m.int(32);
    let arr = m.array(64, i32t);
    let lds = m.global("lds", arr, 3);
    let flat = flat_id(&mut m);
    let op96 = m.i32(96);
    let tid = m.call(pre, flat, vec![op96]);
    let seven = m.i32(7);
    let low = m.bin(pre, Bin::And, tid, seven);
    let head = m.new_block();
    let exit = m.new_block();
    m.terminate(pre, Term::Br(head));
    let iv = m.phi(head, i32t);
    let (zero, two, three) = (m.i32(0), m.i32(2), m.i32(3));
    let row = m.bin(head, Bin::Shl, iv, three);
    let idx = m.bin(head, Bin::Add, row, low);
    let limit = m.i32(64);
    let inside = m.cmp(head, pred::IULT, idx, limit);
    let clamped = m.select(head, inside, idx, zero);
    let p = m.element(head, lds, clamped);
    m.store(head, p, zero);
    let next = m.bin(head, Bin::Add, iv, two);
    m.set_phi(iv, vec![(zero, pre), (next, head)]);
    let end = m.i32(end);
    let done = m.cmp(head, pred::EQ, next, end);
    m.terminate(head, Term::CondBr(done, exit, head));
    m.terminate(exit, Term::Ret);
    m.set_group(Some([64, 1, 1]), Some(32));
    m.optimise(BASE | RANGES);
    m.write();
    m.insts
        .iter()
        .enumerate()
        .filter(|(i, inst)| {
            matches!(inst.op, Op::Select(..))
                && m.blocks.iter().any(|b| b.body.contains(&(*i as u32)))
        })
        .count()
}

#[test]
fn a_clamp_whose_index_a_counted_loop_keeps_inside_goes() {
    assert_eq!(clamps_left_in_a_counted_loop(8), 0);
}

#[test]
fn a_clamp_stays_when_the_loop_count_can_pass_its_end_or_the_array() {
    assert_eq!(clamps_left_in_a_counted_loop(7), 1);
    assert_eq!(clamps_left_in_a_counted_loop(10), 1);
}

#[test]
fn ranges_combine_as_the_arithmetic_does() {
    let a = URange::interval(32, 4, 12);
    let b = URange::interval(32, 10, 20);
    assert_eq!(a.union(b), URange::interval(32, 4, 20));
    assert_eq!(
        a.intersect(b).map(|r| (
            r.union(r) == r,
            eval_ucmp_range(pred::IULT, r, URange::constant(32, 13))
        )),
        Some((true, Some(true)))
    );
    assert_eq!(a.intersect(URange::interval(32, 13, 15)), None);
    assert_eq!(known_zeros_from_hi(32, 0), 0xffff_ffff);
    assert_eq!(known_zeros_from_hi(32, 0xff), 0xffff_ff00);
    assert_eq!(known_zeros_from_hi(8, 0x80), 0);
    let k = URange::constant(32, 63);
    assert_eq!(
        eval_ucmp_range(
            pred::IULT,
            URange::interval(32, 0, 62),
            URange::constant(32, 63)
        ),
        Some(true)
    );
    assert_eq!(
        eval_ucmp_range(pred::IULT, URange::interval(32, 0, 63), k),
        None
    );
    assert_eq!(
        eval_ucmp_range(pred::IUGE, URange::interval(32, 63, 70), k),
        Some(true)
    );
    assert_eq!(
        eval_ucmp_range(pred::EQ, URange::interval(32, 64, 70), k),
        Some(false)
    );
    assert_eq!(
        eval_ucmp_range(pred::NE, URange::interval(32, 64, 70), k),
        Some(true)
    );
    assert_eq!(eval_ucmp_range(pred::EQ, k, k), Some(true));
    assert_eq!(eval_ucmp_range(pred::SLT, k, k), None);
}

fn compares_and_minimums(m: &Module) -> usize {
    m.blocks
        .iter()
        .flat_map(|b| &b.body)
        .filter(|&&i| match &m.insts[i as usize].op {
            Op::Cmp(p, ..) => (pred::EQ..=pred::IULE).contains(p),
            Op::Call(f, args) => m.umin(*f, args),
            _ => false,
        })
        .count()
}

#[test]
fn ranges_leave_what_random_programs_store() {
    use super::pass_tests::{inputs_of, random_bounds_program, random_program, run};
    let mut gone = 0usize;
    for seed in 1..=600u64 {
        let inputs = inputs_of(seed);
        for make in [random_program as fn(u64) -> Module, random_bounds_program] {
            let plain = make(seed);
            let expected: Vec<_> = inputs.iter().map(|i| run(&plain, i)).collect();
            for passes in [RANGES, RANGES | DEAD, FOLD | RANGES | DEAD, BASE | RANGES] {
                let mut m = make(seed);
                m.set_group(Some([64, 1, 1]), Some(32));
                m.optimise(passes);
                for (i, want) in inputs.iter().zip(&expected) {
                    assert_eq!(&run(&m, i), want, "seed {seed}, passes {passes}");
                }
                if passes == BASE | RANGES {
                    let mut without = make(seed);
                    without.optimise(BASE);
                    gone +=
                        compares_and_minimums(&without).saturating_sub(compares_and_minimums(&m));
                }
                m.write();
            }
        }
    }
    assert!(gone > 0, "the pass answered nothing");
    eprintln!("RANGES-FUZZ {gone} compares and minimums answered over 600 seeds x 2 programs");
}
