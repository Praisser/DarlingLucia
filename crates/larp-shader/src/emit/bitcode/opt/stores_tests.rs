use crate::emit::bitcode::{Attr, Bin, Module, Op, Term, pred};

fn base_module() -> (Module, usize) {
    let mut m = Module::default();
    let void = m.void();
    let main_ty = m.func_ty(void, vec![]);
    m.ptr(main_ty);
    m.function("main", main_ty, None, true);
    let b = m.new_block();
    (m, b)
}

fn two_guarded_stores(same_test: bool, read_between: bool) -> (Module, [usize; 4]) {
    let (mut m, b) = base_module();
    let i32t = m.int(32);
    let arr = m.array(8, i32t);
    let lds = m.global("lds", arr, 3);
    let gid_ty = m.func_ty(i32t, vec![i32t, i32t]);
    m.ptr(gid_ty);
    let gid_fn = m.function("dx.op.groupId.i32", gid_ty, Some(Attr::ReadNone), false);
    let (op, zero, one, two) = (m.i32(94), m.i32(0), m.i32(1), m.i32(2));
    let gid = m.call(b, gid_fn, vec![op, zero]);
    let first = m.cmp(b, pred::IULT, gid, one);
    let other = m.cmp(b, pred::IULT, gid, two);
    let (arm, join, next_arm, end) = (m.new_block(), m.new_block(), m.new_block(), m.new_block());
    m.terminate(b, Term::CondBr(first, arm, join));
    let p = m.element(arm, lds, one);
    m.store(arm, p, zero);
    m.terminate(arm, Term::Br(join));
    let q = m.element(join, lds, two);
    let x = if read_between {
        let r = m.element(join, lds, one);
        m.load(join, r)
    } else {
        m.bin(join, Bin::Add, gid, two)
    };
    m.terminate(
        join,
        Term::CondBr(if same_test { first } else { other }, next_arm, end),
    );
    m.store(next_arm, q, x);
    m.terminate(next_arm, Term::Br(end));
    m.terminate(end, Term::Ret);
    (m, [b, arm, join, next_arm])
}

fn stores_in(m: &Module, block: usize) -> usize {
    m.blocks[block]
        .body
        .iter()
        .filter(|&&i| matches!(m.insts[i as usize].op, Op::Store(..)))
        .count()
}

#[test]
fn stores_under_one_test_gather_in_the_last_arm_when_nothing_between_them_reads_memory() {
    let (mut m, [b, arm, join, next_arm]) = two_guarded_stores(true, false);
    assert!(m.gather_guarded_stores());
    assert!(matches!(m.blocks[b].term, Some(Term::Br(to)) if to == join));
    assert_eq!((stores_in(&m, arm), stores_in(&m, next_arm)), (0, 2));
    let Op::Store(_, first_stored) = m.insts[m.blocks[next_arm].body[1] as usize].op else {
        unreachable!()
    };
    assert_eq!(m.int_k(first_stored).map(|(_, k)| k), Some(0));
    m.write();
    for (same_test, read_between) in [(false, false), (true, true)] {
        let (mut m, [b, arm, _, next_arm]) = two_guarded_stores(same_test, read_between);
        assert!(!m.gather_guarded_stores());
        assert!(matches!(m.blocks[b].term, Some(Term::CondBr(..))));
        assert_eq!((stores_in(&m, arm), stores_in(&m, next_arm)), (1, 1));
    }
}

#[test]
fn a_value_set_under_a_test_is_fixed_where_that_test_holds_and_nowhere_else() {
    let (mut m, b) = base_module();
    let i32t = m.int(32);
    let gid_ty = m.func_ty(i32t, vec![i32t, i32t]);
    m.ptr(gid_ty);
    let gid_fn = m.function("dx.op.groupId.i32", gid_ty, Some(Attr::ReadNone), false);
    let (op, zero, one, base, step) = (m.i32(94), m.i32(0), m.i32(1), m.i32(2048), m.i32(64));
    let gid = m.call(b, gid_fn, vec![op, zero]);
    let (p, q) = (
        m.cmp(b, pred::IULT, gid, one),
        m.cmp(b, pred::IULT, gid, base),
    );
    let set_under = m.bin(b, Bin::And, p, q);
    let asked_under = m.bin(b, Bin::And, p, q);
    let elsewhere = m.bin(b, Bin::And, q, q);
    let at = m.select(b, set_under, base, gid);
    let by = m.select(b, set_under, step, gid);
    let sum = m.bin(b, Bin::Add, at, by);
    let moved = m.select(b, asked_under, sum, gid);
    assert_eq!(m.fixed_when(asked_under, at), Some(2048));
    assert_eq!(m.fixed_when(asked_under, moved), Some(2112));
    assert_eq!(m.fixed_when(elsewhere, at), None);
    assert_eq!(m.fixed_when(asked_under, gid), None);
    let loose = m.bin(b, Bin::Add, at, gid);
    assert_eq!(m.fixed_when(asked_under, loose), None);
}
