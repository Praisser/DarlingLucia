use crate::emit::bitcode::{Attr, Bin, Cast, Rmw, Term, TypeDef};
use crate::emit::shader::Shader;

fn compute(dwords: u32) -> Shader {
    let mut s = Shader::new(false);
    s.threads = Some([64, 1, 1]);
    s.lds_dwords = dwords;
    s
}

#[test]
fn group_memory_only_written_leaves_with_its_stores() {
    let mut s = compute(512);
    let e = s.entry;
    let lds = s.lds();
    let idx = s.m.i32(17);
    let val = s.m.i32(0xffff_ffff);
    let ptr = s.m.element(e, lds, idx);
    s.m.store(e, ptr, val);
    s.m.terminate(e, Term::Ret);
    assert_eq!(s.m.strip_write_only_lds(s.lds_dwords), 0);
    assert!(s.m.globals.is_empty());
    assert!(s.m.blocks[e].body.is_empty());
    s.m.write();
}

#[test]
fn group_memory_read_or_changed_by_an_atomic_stays_as_it_is() {
    let mut s = compute(1155);
    let e = s.entry;
    let lds = s.lds();
    let (c1024, c1154, c5, dead_k) = (s.m.i32(1024), s.m.i32(1154), s.m.i32(5), s.m.i32(7));
    let val = s.m.i32(0xffff_ffff);
    let p_dead = s.m.element(e, lds, dead_k);
    s.m.store(e, p_dead, val);
    let p1024 = s.m.element(e, lds, c1024);
    s.m.store(e, p1024, c5);
    let r1024 = s.m.load(e, p1024);
    let p1154 = s.m.element(e, lds, c1154);
    let r1154 = s.m.atomic(e, Rmw::Add, p1154, r1024);
    let uav = s.root_uav_handle(0);
    let (z, u, m1) = (s.m.i32(0), s.m.undef(s.t.i32), s.m.i8(1));
    let rf = s.m.cast(e, Cast::Bitcast, r1154, s.t.f32);
    s.op(
        e,
        "bufferStore.f32",
        Attr::NoUnwind,
        s.t.void,
        69,
        &[uav, z, u, rf, rf, rf, rf, m1],
    );
    s.m.terminate(e, Term::Ret);
    let whole = s.m.write();
    assert_eq!(s.m.strip_write_only_lds(s.lds_dwords), 1155);
    assert_eq!(s.m.write(), whole);
}

#[test]
fn group_memory_whose_element_escapes_stays() {
    let mut s = compute(64);
    let e = s.entry;
    let lds = s.lds();
    let lane = s.op(e, "waveGetLaneIndex", Attr::ReadOnly, s.t.i32, 111, &[]);
    let (one, two) = (s.m.i32(1), s.m.i32(2));
    let other = s.m.bin(e, Bin::Xor, lane, one);
    let p = s.m.element(e, lds, lane);
    let q = s.m.element(e, lds, other);
    let odd = s.m.bin(e, Bin::And, lane, one);
    let zero = s.m.i32(0);
    let pick = s.m.cmp(e, crate::emit::bitcode::pred::NE, odd, zero);
    let at = s.m.select(e, pick, p, q);
    s.m.store(e, at, two);
    s.m.terminate(e, Term::Ret);
    assert_eq!(s.m.strip_write_only_lds(s.lds_dwords), 64);
    assert!(matches!(
        s.m.types[s.m.globals[0].ty.0 as usize],
        TypeDef::Array(64, _)
    ));
}

#[test]
fn a_finished_compute_program_without_lds_reads_declares_no_group_memory() {
    let make = || {
        let mut s = compute(256);
        let e = s.entry;
        let lds = s.lds();
        let lane = s.op(e, "waveGetLaneIndex", Attr::ReadOnly, s.t.i32, 111, &[]);
        let p = s.m.element(e, lds, lane);
        s.m.store(e, p, lane);
        s.m.terminate(e, Term::Ret);
        s
    };
    super::lds_strip::TEST_WRITE_ONLY_LDS_STRIP.set(Some(false));
    let kept = make().finish();
    super::lds_strip::TEST_WRITE_ONLY_LDS_STRIP.set(Some(true));
    let stripped = make().finish();
    super::lds_strip::TEST_WRITE_ONLY_LDS_STRIP.set(None);
    assert_ne!(kept, stripped);
    assert!(stripped.len() < kept.len());
}
