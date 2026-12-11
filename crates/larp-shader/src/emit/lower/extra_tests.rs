use super::*;
mod page_split_tests {
    use crate::emit::{bitcode::pred, shader::Shader};
    use super::{lower, lower_shader, Parts};
    use crate::native::{ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource};
    use crate::{io, ir, resource, structure};

    const S_ENDPGM: u32 = 0xBF81_0000;

    fn translate_smem(pre: &[u32], width_words: u8) -> (Shader, Vec<u8>) {
        let mut words = vec![
            0xBE80_0380 | (5u32 << 16), // s_mov_b32 s5, 0x80
            0x3D << 26 | 0x02 << 18 | (8 << 6) | (4 >> 1), // s_load_dwordx4 s[8:11], s[4:5], 0
            125 << 25,
        ];
        words.extend_from_slice(pre);
        // s_load_dwordxN s[16:...], s[0:1], 0
        words.extend([0xF400_0000 | (width_words.ilog2() << 18) | (16 << 6), 125 << 25]);
        // v_mov_b32 v0, s16
        words.push(0x7E00_0000 | (0x01 << 9) | 16);
        // buffer_store_dword v0, off, s[8:11], 0
        words.extend([0x38 << 26 | 0x1C << 18, 0x80 << 24 | ((8 >> 2) << 16)]);
        words.push(S_ENDPGM);

        let native = NativeProgram {
            stage: HwStage::Cs,
            wave64: false,
            vgprs: 8,
            layout: vec![
                RootParam {
                    root: RootType::Constants,
                    table_offset_dwords: 0,
                    sgprs: 2,
                    base_register: 0,
                    user_data: 0,
                    slot: 0,
                },
                RootParam {
                    root: RootType::Table,
                    table_offset_dwords: 0,
                    sgprs: 1,
                    base_register: 0,
                    user_data: 4,
                    slot: 1,
                },
            ],
            used: vec![UsedResource {
                kind: ResourceType::Uav,
                root: RootType::Table,
                table_offset_dwords: 0,
                lower_bound: 0,
                stride: 0,
                dwords: 4,
                user_data: 4,
                slot: 1,
            }],
            io: StageIo::Cs(ComputeIo {
                rsrc2: 5 << 1,
                threads: [1, 1, 1],
            }),
            code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
        };
        let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
        let st = structure::structure(&p).expect("structure");
        let res = resource::track(&p, &native.layout, native.stage, Some(&st)).expect("resource::track");
        let io = io::raise(&p, &native).expect("io::raise");
        let parts = Parts {
            native: &native,
            p: &p,
            st: &st,
            io: &io,
            res: &res,
            inputs: Vec::new(),
            outputs: Vec::new(),
            prims: Vec::new(),
            mesh_stride: 0,
        };
        let shader = lower_shader(&parts).expect("lower_shader");
        let lowered = lower(&parts).expect("lower");
        (shader, lowered.dxil)
    }

    #[test]
    fn scalar_load_x8_and_x16_use_single_check_and_compact_split() {
        for (words, expected_last) in [(8u8, 65536 - 32), (16u8, 65536 - 64)] {
            let (s, dxil) = translate_smem(&[], words);
            assert!(dxil.starts_with(b"DXBC"));
            // Single shared within <= 65536 - 4*count check + 0xFFFC mask.
            assert_eq!(s.m.cond_br_cmp_rhs(pred::IULE), vec![i64::from(expected_last)]);
            assert!(s.m.has_and_mask(0xFFFC), "missing 0xFFFC alignment mask");
            // No 36-BB / 28-load / 8-dir-lookup / 16-PHI unrolled bloat.
            assert!(s.m.block_count() <= 14, "x{words}: too many blocks: {}", s.m.block_count());
            let loads = s.m.raw_load_summary();
            let dir_lookups = loads.iter().filter(|l| l.3 == Some(3)).count();
            let x4_chunks = loads.iter().filter(|l| l.3 == Some(15)).count();
            assert_eq!(dir_lookups, 2, "x{words}: expected 2 directory lookups (vs 8 unrolled), got {dir_lookups}");
            assert_eq!(x4_chunks, usize::from(words) / 4, "x{words}: expected fast-path x4 chunks");
            assert!(
                s.m.phi_count() <= usize::from(words) * 2 + 4,
                "x{words}: too many phis: {}",
                s.m.phi_count()
            );
            assert!(s.m.cond_br_count() <= 5, "x{words}: cond_brs {} > 5", s.m.cond_br_count());
            // 2 dir lookups + x4 fast chunks + 2 cold split scalar loads + 3 UAV descriptor metadata reads
            let expected_total = 2 + (usize::from(words) / 4) + 2 + 3;
            assert_eq!(loads.len(), expected_total, "x{words}: {loads:?}");
        }
    }

    #[test]
    fn static_alignment_elides_cross_page_split_and_preserves_mask() {
        // s_lshl_b32 s0, s0, 6 -> 64-byte aligned (elides x16 split & range check)
        let (aligned16, _) = translate_smem(&[0x8000_0000 | (0x1E << 23) | ((128 + 6) << 8)], 16);
        assert!(aligned16.m.cond_br_cmp_rhs(pred::IULE).is_empty(), "aligned x16 should elide range check");
        assert!(!aligned16.m.has_and_mask(0xFFFC));
        let loads16 = aligned16.m.raw_load_summary();
        assert_eq!(loads16.iter().filter(|l| l.3 == Some(3)).count(), 1);
        assert_eq!(loads16.iter().filter(|l| l.3 == Some(15)).count(), 4);

        // s_lshl_b32 s0, s0, 5 -> 32-byte aligned (elides x8 split & range check)
        let (aligned8, _) = translate_smem(&[0x8000_0000 | (0x1E << 23) | ((128 + 5) << 8)], 8);
        assert!(aligned8.m.cond_br_cmp_rhs(pred::IULE).is_empty(), "aligned x8 should elide range check");
        let loads8 = aligned8.m.raw_load_summary();
        assert_eq!(loads8.iter().filter(|l| l.3 == Some(3)).count(), 1);
        assert_eq!(loads8.iter().filter(|l| l.3 == Some(15)).count(), 2);

        // s_lshl_b32 s0, s0, 2 -> only 4-byte aligned (< 6 bits for x16): must keep 0xFFFC + range check
        let (align4, _) = translate_smem(&[0x8000_0000 | (0x1E << 23) | ((128 + 2) << 8)], 16);
        assert_eq!(align4.m.cond_br_cmp_rhs(pred::IULE), vec![65536 - 64]);
        assert!(align4.m.has_and_mask(0xFFFC));
    }
}

#[cfg(test)]
mod ping_pong_tests {
    use crate::emit::shader::Shader;
    use super::{lower, lower_shader, Parts, TEST_WAVE_MAX};
    use crate::native::{ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource};
    use crate::{io, ir, resource, structure};

    const S_ENDPGM: u32 = 0xBF81_0000;

    fn translate_wave64_cs(body: &[u32], threads_x: u32, lds_rsrc2_units: u32) -> (Shader, Vec<u8>) {
        TEST_WAVE_MAX.with(|t| {
            let prev = t.replace(Some(32));
            let mut words = vec![
                0xBE80_0380 | (5u32 << 16),                      // s_mov_b32 s5, 0x80
                0x3D << 26 | 0x02 << 18 | (8 << 6) | (4 >> 1),   // s_load_dwordx4 s[8:11], s[4:5], 0
                125 << 25,
                0x4A00_0081,                                     // v_add_nc_u32 v0, 1, v0 (real lane value, not parked scalar)
            ];
            words.extend_from_slice(body);
            words.push(0x7E02_0210); // v_mov_b32 v1, s16
            words.extend([0x38 << 26 | 0x1C << 18, 0x80 << 24 | ((8 >> 2) << 16) | (1 << 8)]); // buffer_store_dword v1, off, s[8:11], 0
            words.push(S_ENDPGM);

            let native = NativeProgram {
                stage: HwStage::Cs,
                wave64: true,
                vgprs: 8,
                layout: vec![
                    RootParam {
                        root: RootType::Constants,
                        table_offset_dwords: 0,
                        sgprs: 4,
                        base_register: 0,
                        user_data: 0,
                        slot: 0,
                    },
                    RootParam {
                        root: RootType::Table,
                        table_offset_dwords: 0,
                        sgprs: 1,
                        base_register: 0,
                        user_data: 4,
                        slot: 1,
                    },
                ],
                used: vec![UsedResource {
                    kind: ResourceType::Uav,
                    root: RootType::Table,
                    table_offset_dwords: 0,
                    lower_bound: 0,
                    stride: 0,
                    dwords: 4,
                    user_data: 4,
                    slot: 1,
                }],
                io: StageIo::Cs(ComputeIo {
                    rsrc2: (5 << 1) | ((lds_rsrc2_units & 0x1FF) << 15),
                    threads: [threads_x, 1, 1],
                }),
                code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
            };
            let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
            let st = structure::structure(&p).expect("structure");
            let res = resource::track(&p, &native.layout, native.stage, Some(&st)).expect("resource::track");
            let io = io::raise(&p, &native).expect("io::raise");
            let parts = Parts {
                native: &native,
                p: &p,
                st: &st,
                io: &io,
                res: &res,
                inputs: Vec::new(),
                outputs: Vec::new(),
                prims: Vec::new(),
                mesh_stride: 0,
            };
            let shader = lower_shader(&parts).expect("lower_shader");
            let lowered = lower(&parts).expect("lower");
            t.set(prev);
            (shader, lowered.dxil)
        })
    }

    #[test]
    fn ping_pong_lds_cap_falls_back_to_single_bank_near_32kib() {
        // v_readlane_b32 s16, v0, 33
        let readlane33 = [0xD760_0010, (128 + 33) << 9 | 0x100];

        // threads=1024 -> bank_stride = 4 * 16 = 64 dwords.
        // Program LDS = 0 -> 1 (halves) + 128 (2 banks) = 129 <= 8192: 2-bank ping-pong active
        // (1 wave_base entry barrier + 1 ping-pong exchange barrier = 2 total, vs 1 + 2 = 3).
        let (normal, dxil) = translate_wave64_cs(&readlane33, 1024, 0);
        assert!(dxil.starts_with(b"DXBC"));
        assert_eq!(normal.lds_dwords, 1 + 128);
        assert_eq!(normal.m.call_count("dx.op.barrier"), 2);
        normal.m.verify_ssa().expect("normal SSA");

        // Program LDS = 63 * 512 B = 8064 dwords (+ 1 halves = 8065 dwords):
        // 8065 + 128 = 8193 > 8192 (exceeds 32 KiB TGSM), so falls back gracefully to
        // 1-bank (8065 + 64 = 8129 <= 8192) with 1 wave_base + 2 fallback exchange barriers = 3.
        let (capped, dxil_capped) = translate_wave64_cs(&readlane33, 1024, 63);
        assert!(dxil_capped.starts_with(b"DXBC"));
        assert_eq!(capped.lds_dwords, 8064 + 1 + 64);
        assert!(capped.lds_dwords <= 8192, "must stay within 32 KiB D3D12 TGSM limit");
        assert_eq!(capped.m.call_count("dx.op.barrier"), 3);
        capped.m.verify_ssa().expect("capped SSA");
    }

    #[test]
    fn ping_pong_cuts_barriers_50_pct_and_guarded_readfirstlane_75_pct() {
        // 1) v_readlane_b32: exchange barriers 2 -> 1 (50% cut), plus 1 wave_base entry barrier.
        // 64 B ping-pong scratch (2 * 8 dwords) at threads=128.
        let readlane33 = [0xD760_0010, (128 + 33) << 9 | 0x100];
        let (single, _) = translate_wave64_cs(&readlane33, 128, 0);
        assert_eq!(single.lds_dwords, 1 + 16);
        assert_eq!(single.m.call_count("dx.op.barrier"), 1 + 1);
        single.m.verify_ssa().expect("single readlane SSA");

        // Two consecutive v_readlane_b32 exchanges alternate banks -> 1 + 2 = 3 total (instead of 1 + 4).
        let two_readlanes = [
            0xD760_0010,
            (128 + 33) << 9 | 0x100,
            0xD760_0011, // s17
            (128 + 34) << 9 | 0x100,
        ];
        let (double, _) = translate_wave64_cs(&two_readlanes, 128, 0);
        assert_eq!(double.m.call_count("dx.op.barrier"), 1 + 2);
        double.m.verify_ssa().expect("double readlane SSA");

        // 2) Guarded v_readfirstlane_b32 (exec guarded via v_cmpx_eq_u32 exec, 0, v0):
        // Uses exchange_halves_pair -> cuts exchange barriers 4 -> 1 (75% reduction) with ping-pong
        // (1 wave_base + 1 = 2 total), and 4 -> 2 even under 32 KiB fallback (1 wave_base + 2 = 3).
        let guarded_rfl = [
            0xD765_0002,
            (0x80 << 9) | 0xC1, // v_mbcnt_lo_u32_b32 v2, -1, 0 -> sets crosses=true (0 barriers)
            0x7DA4_0080,        // v_cmpx_eq_u32 exec, 0, v0 (intra-block guard)
            0x7E20_0500,        // v_readfirstlane_b32 s16, v0
        ];
        let (rfl_pp, dxil_rfl) = translate_wave64_cs(&guarded_rfl, 128, 0);
        assert!(dxil_rfl.starts_with(b"DXBC"));
        assert_eq!(rfl_pp.m.call_count("dx.op.barrier"), 1 + 1);
        rfl_pp.m.verify_ssa().expect("guarded readfirstlane ping-pong SSA");

        let (rfl_fb, dxil_fb) = translate_wave64_cs(&guarded_rfl, 1024, 63);
        assert!(dxil_fb.starts_with(b"DXBC"));
        assert_eq!(rfl_fb.m.call_count("dx.op.barrier"), 1 + 2);
        rfl_fb.m.verify_ssa().expect("guarded readfirstlane fallback SSA");
    }
}

#[cfg(test)]
mod walked_tests {
    use super::{MAX_KNOWN, Walked};
    use crate::ir::Value;
    use std::collections::HashMap;

    /// A small xorshift generator: the same walks on every run.
    fn next(state: &mut u64) -> u64 {
        *state ^= *state << 13;
        *state ^= *state >> 7;
        *state ^= *state << 17;
        *state
    }

    /// [`Walked`] answers as the lists it replaced: a walk is old when every condition of a
    /// list walked from its join before is among its own, repeats and order aside.
    #[test]
    fn walked_is_the_subset_test_of_every_list_kept() {
        let mut state = 0x2545_F491_4F6C_DD1D;
        let mut walked = Walked::default();
        let mut lists: HashMap<Value, Vec<Vec<(u32, bool)>>> = HashMap::new();
        let (mut new, mut old) = (0, 0);
        for _ in 0..20_000 {
            let v = Value(next(&mut state) as u32 % 64);
            // (now and then no condition at all, which every later walk from the join is under)
            let r = next(&mut state) as usize;
            let len = if r.is_multiple_of(64) { 0 } else { 1 + r % MAX_KNOWN };
            let known: Vec<(u32, bool)> = (0..len)
                .map(|_| {
                    let r = next(&mut state);
                    (r as u32 % 8, r >> 32 & 1 != 0)
                })
                .collect();
            let done = lists.entry(v).or_default();
            let expected = !done.iter().any(|d| d.iter().all(|c| known.contains(c)));
            if expected {
                done.push(known.clone());
                new += 1;
            } else {
                old += 1;
            }
            assert_eq!(walked.first(v, &known), expected, "{v:?} {known:?}");
        }
        // (both answers came up often)
        assert!(new > 100 && old > 100, "{new} new, {old} old");
    }

    #[test]
    fn walked_takes_a_set() {
        let mut walked = Walked::default();
        assert!(walked.first(Value(1), &[(3, true), (1, false)]));
        // the same conditions in another order, and with a repeat: walked
        assert!(!walked.first(Value(1), &[(1, false), (3, true), (1, false)]));
        // more conditions (fewer lanes): walked; another join: not
        assert!(!walked.first(Value(1), &[(1, false), (2, true), (3, true)]));
        assert!(walked.first(Value(2), &[(1, false), (3, true)]));
        // fewer conditions (more lanes): new, and then it covers what it is part of
        assert!(walked.first(Value(1), &[(3, true)]));
        assert!(!walked.first(Value(1), &[(3, true), (0, true)]));
        // no condition: new once, then every walk from that join is old
        assert!(walked.first(Value(1), &[]));
        assert!(!walked.first(Value(1), &[(0, false)]));
    }
}
/// [`Lower::f16_bits_rne`] on the CPU, op for op; `ftz` flushes the `fadd`'s denormals.
#[cfg(test)]
pub(crate) fn f16_bits_rne_model(x: u32, ftz: bool) -> u32 {
    let flush = |v: u32| if ftz && v & 0x7F80_0000 == 0 { v & 0x8000_0000 } else { v };
    let a = x & 0x7FFF_FFFF;
    let ac = a.min(0x477F_F000);
    let n = (ac >> 23).max(113);
    let cb = (n << 23).wrapping_add(13 << 23);
    let s = flush((f32::from_bits(flush(ac)) + f32::from_bits(cb)).to_bits());
    let h = n.wrapping_mul(F16_RNE_STEP).wrapping_add(s);
    let nan = ((a >> 13) | 0x200).wrapping_add(F16_RNE_K.wrapping_sub(0x38000));
    let h = if a > 0x7F80_0000 { nan } else { h };
    h.wrapping_add(((x >> 16) & 0x8000).wrapping_add(F16_RNE_K.wrapping_neg()))
}

#[cfg(test)]
mod rne_tests {
    use super::f16_bits_rne_model;

    /// The bit path of `Lower::f16_bits` to nearest even, op for op.
    fn bit_path(x: u32) -> u32 {
        let sign = (x >> 16) & 0x8000;
        let a = x & 0x7FFF_FFFF;
        let rebased = a.wrapping_sub(0x3800_0000);
        let lsb = (rebased >> 13) & 1;
        let normal = rebased.wrapping_add(0xFFF).wrapping_add(lsb) >> 13;
        let normal = if normal >= 0x7C00 { 0x7C00 } else { normal };
        let normal = if a == 0x7F80_0000 { 0x7C00 } else { normal };
        let e = a >> 23;
        let s = 126u32.wrapping_sub(e).min(31);
        let mant = if e == 0 { 0 } else { (a & 0x7F_FFFF) | 0x80_0000 };
        let q = mant >> s;
        let s1 = s.wrapping_sub(1) & 31;
        let half = (mant >> s1) & 1;
        let rest = u32::from(mant & ((1u32 << s1).wrapping_sub(1)) != 0);
        let den = q.wrapping_add(half & (rest | (q & 1)));
        let r = if a < 0x3880_0000 { den } else { normal };
        let r = if a > 0x7F80_0000 { ((a >> 13) & 0x3FF) | 0x7E00 } else { r };
        r | sign
    }

    #[test]
    fn rounding_in_the_binade_of_c_gives_the_bit_paths_halves() {
        // Every sign, exponent and top 7 mantissa bits, with the low 16 bits at each
        // multiple of 0x1000 and its neighbours: every f16 tie and its two sides in the
        // normal range (bit 12), all ties of the denormal range (bits 13 and up), the
        // overflow edge 0x477FF000, infinity and NaN payloads. (All 2^32 inputs were checked
        // the same way outside the test, with and without FTZ, and on an RTX 5070 Ti.)
        let mut checked = 0u64;
        for hi in 0u32..1 << 16 {
            for m in 0u32..16 {
                for d in [-1i32, 0, 1] {
                    let x = (hi << 16).wrapping_add((m << 12).wrapping_add_signed(d) & 0xFFFF);
                    let want = bit_path(x);
                    for ftz in [false, true] {
                        let got = f16_bits_rne_model(x, ftz);
                        assert_eq!(got, want, "{x:#010x} (ftz {ftz}): {got:#06x}, want {want:#06x}");
                    }
                    checked += 1;
                }
            }
        }
        assert_eq!(checked, 3 << 20);
    }
}



/// [`Lower::rcp_rounded`] on bits: `r` (near `1 / a`) moved to the rounded reciprocal.
#[cfg(test)]
fn rcp_rounded_bits(a: u32, r: u32) -> u32 {
    let e = a >> 23 & 0xFF;
    if !(1..=RCP_EXP_MAX).contains(&e) {
        return r;
    }
    let ma = a & 0x7F_FFFF | 0x80_0000;
    let d = ma.wrapping_mul(r & 0x7F_FFFF | 0x80_0000) as i32;
    let inv = f32::from_bits(r & 0x7FFF_FFFF)
        * f32::from_bits(a & 0x7F80_0000)
        * f32::from_bits(0x3400_0000);
    let off = (d as f32 * inv).round_ties_even() as i32;
    let rb = r.wrapping_sub(off as u32);
    let d2 = (ma.wrapping_mul(rb & 0x7F_FFFF | 0x80_0000) << 1) as i32;
    let t = ma as i32;
    rb.wrapping_sub(u32::from(d2 > t)).wrapping_add(u32::from(d2 < -t))
}

#[cfg(test)]
mod rcp_tests {
    use super::rcp_rounded_bits;

    /// The rounded reciprocal, through f64: rounding twice is exact here (53 bits are more
    /// than twice 24 and two).
    fn rounded(a: f32) -> u32 {
        ((1.0 / f64::from(a)) as f32).to_bits()
    }

    #[test]
    fn a_quotient_a_few_ulps_off_is_moved_to_the_rounded_reciprocal() {
        let mut values = vec![984.0f32, 992.0, 1000.0, 1.0, 2.0, 0.5, 3.0, 0.1, -7.3];
        values.extend([1.0f32.next_up(), 2.0f32.next_down(), 2.0f32.next_up()]);
        values.extend([f32::MIN_POSITIVE, f32::MIN_POSITIVE * 1.5, 2.0f32.powi(124) * 1.7]);
        let mut x = 0x1234_5678u32;
        for _ in 0..20_000 {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            let e = 1 + x % 251;
            values.push(f32::from_bits(x & 0x807F_FFFF | e << 23));
        }
        for a in values {
            let want = rounded(a);
            let exact = 1.0 / f64::from(a);
            let ulp = f64::from_bits(exact.abs().to_bits() >> 52 << 52) / f64::from(1 << 23);
            for off in -6i32..=6 {
                let r = want.wrapping_add_signed(off);
                let err = (f64::from(f32::from_bits(r)) - exact).abs();
                if r & 0x7F80_0000 != 0 && err <= 2.5 * ulp {
                    assert_eq!(rcp_rounded_bits(a.to_bits(), r), want, "1/{a:e}, {off} off");
                }
            }
        }
        assert_eq!(rcp_rounded_bits(984.0f32.to_bits(), 0x3A85_3409), 0x3A85_3408);
        assert_eq!(rcp_rounded_bits(2.0f32.to_bits(), 0x3EFF_FFFB), 0x3F00_0000);
    }

    #[test]
    fn zero_denormals_infinities_and_nans_keep_the_quotient() {
        for a in [0.0f32, -0.0, 1e-40, f32::INFINITY, f32::NAN, 2.0f32.powi(125), f32::MAX] {
            let r = (1.0 / a).to_bits();
            assert_eq!(rcp_rounded_bits(a.to_bits(), r), r, "1/{a:e}");
        }
        let a = 1.5 * 2.0f32.powi(125);
        let r = rounded(a) + 1;
        assert_eq!(rcp_rounded_bits(a.to_bits(), r), r, "1/{a:e}, one off");
    }
}

#[cfg(test)]
mod uav_fence_tests {
    use super::{Fixed, Parts, barrier_mode, lower, writes_uav};
    use crate::gfx10::{Cache, Fields};
    use crate::resource::Site;
    use crate::native::{
        ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource,
    };
    use crate::{io, ir, resource, structure};
    use std::collections::HashSet;

    fn flat(lds: bool) -> Fields {
        Fields::Flat {
            dst: None,
            addr: None,
            data: None,
            saddr: None,
            offset: 0,
            lds,
            cache: Cache::default(),
        }
    }

    #[test]
    fn global_flat_stores_and_atomics_request_uav_fence() {
        let fields = flat(false);
        assert!(writes_uav(&fields, "global_store_dword"));
        assert!(writes_uav(&fields, "global_atomic_add"));
        assert!(!writes_uav(&fields, "global_load_dword"));
        assert!(!writes_uav(&fields, "flat_store_dword"));
        assert!(!writes_uav(&fields, "scratch_store_dword"));

        assert_eq!(barrier_mode(writes_uav(&fields, "global_store_dword")), 1 | 2 | 8);
        assert_eq!(barrier_mode(writes_uav(&fields, "global_load_dword")), 1 | 8);
    }

    #[test]
    fn lds_backed_flat_store_does_not_request_uav_fence() {
        assert!(!writes_uav(&flat(true), "global_store_dword"));
    }

    const S_ENDPGM: u32 = 0xBF81_0000;
    const S_BARRIER: u32 = 0xBF8A_0000;
    const fn s_mov_b32(sdst: u8, src0: u8) -> u32 {
        0xBE80_0000 | (sdst as u32) << 16 | 0x03 << 8 | src0 as u32
    }
    const fn s_load_dwordx4_off(dst: u8, base: u8, byte_off: u32) -> [u32; 2] {
        [
            0x3D << 26 | 0x02 << 18 | (dst as u32) << 6 | (base as u32 >> 1),
            125 << 25 | (byte_off & 0x1F_FFFF),
        ]
    }
    const fn buffer_load_dword(vdata: u8, srsrc: u8, byte_off: u16) -> [u32; 2] {
        [
            0x38 << 26 | 0x0C << 18 | (byte_off as u32 & 0xFFF),
            0x80 << 24 | ((srsrc as u32 >> 2) & 0x1F) << 16 | (vdata as u32) << 8,
        ]
    }
    const fn buffer_store_dword(vdata: u8, srsrc: u8, byte_off: u16) -> [u32; 2] {
        [
            0x38 << 26 | 0x1C << 18 | (byte_off as u32 & 0xFFF),
            0x80 << 24 | ((srsrc as u32 >> 2) & 0x1F) << 16 | (vdata as u32) << 8,
        ]
    }
    const fn buffer_atomic_add(vdata: u8, srsrc: u8, byte_off: u16) -> [u32; 2] {
        [
            0x38 << 26 | 0x32 << 18 | (byte_off as u32 & 0xFFF),
            0x80 << 24 | ((srsrc as u32 >> 2) & 0x1F) << 16 | (vdata as u32) << 8,
        ]
    }
    const fn global_store_dword(vaddr: u8, vdata: u8) -> [u32; 2] {
        [
            0x37 << 26 | 0x1C << 18 | 2 << 14,
            0x7D << 16 | (vdata as u32) << 8 | vaddr as u32,
        ]
    }
    const fn global_load_dword(vdst: u8, vaddr: u8) -> [u32; 2] {
        [
            0x37 << 26 | 0x0C << 18 | 2 << 14,
            (vdst as u32) << 24 | 0x7D << 16 | vaddr as u32,
        ]
    }

    #[test]
    fn per_barrier_uav_fences_preserve_hazards_and_drop_unneeded() {
        let make_cs = |body: &[u32]| -> (HashSet<Site>, Vec<u8>) {
            // Table param at user_data 4 (s[4:5]):
            //   off 0  (dwords 0..4): SRV  -> loaded into s[8:11]
            //   off 16 (dwords 4..8): UAV0 -> loaded into s[12:15]
            //   off 32 (dwords 8..12): UAV1 -> loaded into s[16:19]
            let mut words = vec![s_mov_b32(5, 0x80)];
            words.extend_from_slice(&s_load_dwordx4_off(8, 4, 0));
            words.extend_from_slice(&s_load_dwordx4_off(12, 4, 16));
            words.extend_from_slice(&s_load_dwordx4_off(16, 4, 32));
            words.extend_from_slice(body);
            words.push(S_ENDPGM);
            let native = NativeProgram {
                stage: HwStage::Cs,
                wave64: false,
                vgprs: 8,
                layout: vec![
                    RootParam {
                        root: RootType::Constants,
                        table_offset_dwords: 0,
                        sgprs: 4,
                        base_register: 0,
                        user_data: 0,
                        slot: 0,
                    },
                    RootParam {
                        root: RootType::Table,
                        table_offset_dwords: 0,
                        sgprs: 1,
                        base_register: 0,
                        user_data: 4,
                        slot: 1,
                    },
                ],
                used: vec![
                    UsedResource {
                        kind: ResourceType::Srv,
                        root: RootType::Table,
                        table_offset_dwords: 0,
                        lower_bound: 0,
                        stride: 0,
                        dwords: 4,
                        user_data: 4,
                        slot: 1,
                    },
                    UsedResource {
                        kind: ResourceType::Uav,
                        root: RootType::Table,
                        table_offset_dwords: 4,
                        lower_bound: 0,
                        stride: 0,
                        dwords: 4,
                        user_data: 4,
                        slot: 1,
                    },
                    UsedResource {
                        kind: ResourceType::Uav,
                        root: RootType::Table,
                        table_offset_dwords: 8,
                        lower_bound: 1,
                        stride: 0,
                        dwords: 4,
                        user_data: 4,
                        slot: 1,
                    },
                ],
                io: StageIo::Cs(ComputeIo {
                    rsrc2: 5 << 1,
                    threads: [64, 1, 1],
                }),
                code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
            };
            let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
            let st = structure::structure(&p).expect("structure");
            let res = resource::track(&p, &native.layout, native.stage, Some(&st))
                .expect("resource::track");
            let io = io::raise(&p, &native).expect("io::raise");
            let parts = Parts {
                native: &native,
                p: &p,
                st: &st,
                io: &io,
                res: &res,
                inputs: Vec::new(),
                outputs: Vec::new(),
                prims: Vec::new(),
                mesh_stride: 0,
            };
            let fixed = Fixed::new(&parts);
            let mut dxil = lower(&parts).expect("lower").dxil;
            #[cfg(windows)]
            if let Some(path) = crate::emit::validator::Validator::default_path()
                && let Ok(mut val) = crate::emit::validator::Validator::load(Some(&path))
            {
                assert!(val.validate(&mut dxil).is_ok(), "barrier-fenced CS DXIL must validate");
            }
            (fixed.barrier_uav_fence, dxil)
        };

        // Case 1: SRV load -> s_barrier -> UAV0 store: no UAV write reaches the barrier.
        let mut c1 = Vec::new();
        c1.extend_from_slice(&buffer_load_dword(1, 8, 0));
        c1.push(S_BARRIER);
        c1.extend_from_slice(&buffer_store_dword(1, 12, 0));
        let (fences1, _) = make_cs(&c1);
        assert!(fences1.is_empty(), "barrier before any UAV store needs no UAV fence");

        // Case 2: SRV load -> B1 -> UAV0 store -> B2 -> UAV0 load -> UAV1 store:
        // only B2 bridges a UAV write.
        let mut c2 = Vec::new();
        c2.extend_from_slice(&buffer_load_dword(1, 8, 0));
        c2.push(S_BARRIER);
        c2.extend_from_slice(&buffer_store_dword(1, 12, 0));
        c2.push(S_BARRIER);
        c2.extend_from_slice(&buffer_load_dword(2, 12, 0));
        c2.extend_from_slice(&buffer_store_dword(2, 16, 0));
        let (fences2, _) = make_cs(&c2);
        assert_eq!(fences2.len(), 1, "only B2 bridges a UAV write");

        // Case 3: Inter-workgroup release: UAV0 store -> s_barrier -> UAV1 atomic.
        let mut c3 = Vec::new();
        c3.extend_from_slice(&buffer_store_dword(1, 12, 0));
        c3.push(S_BARRIER);
        c3.extend_from_slice(&buffer_atomic_add(1, 16, 0));
        let (fences3, _) = make_cs(&c3);
        assert_eq!(fences3.len(), 1, "barrier before release atomic must fence UAVs");

        // Case 4: Flat global_store -> s_barrier -> global_load.
        let mut c4 = Vec::new();
        c4.extend_from_slice(&global_store_dword(0, 1));
        c4.push(S_BARRIER);
        c4.extend_from_slice(&global_load_dword(2, 0));
        let (fences4, _) = make_cs(&c4);
        assert_eq!(fences4.len(), 1, "flat global_store across barrier must fence");

        // Case 5: Loop backedge: loop { UAV0 load -> UAV0 store -> s_barrier }.
        let mut c5 = Vec::new();
        c5.extend_from_slice(&buffer_load_dword(1, 12, 0));
        c5.extend_from_slice(&buffer_store_dword(1, 12, 0));
        c5.push(S_BARRIER);
        // s_branch -6 (loops back to buffer_load_dword: 2+2+1+1 = 6 dwords back)
        c5.push(0xBF82_0000 | ((-6i16 as u16) as u32));
        let (fences5, _) = make_cs(&c5);
        assert_eq!(fences5.len(), 1, "loop backedge barrier must fence UAV");
    }
}
