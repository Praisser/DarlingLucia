//! Verified non-duplicate guest CPU optimizations for Xbox Series master build
//! `b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93`:
//! - `LARP_PSO_CACHE` (`0x00b5_a5d0` / `0x0248_2c70`): 128x2 TLS guest PSO cache
//! - `LARP_CAS_TO_LOCK_ADD`: 44 `[gfxContext+0x12198]` CAS loops -> LOCK ADD/XADD
//! - `LARP_DIV4_PATCH`: `0x04d9_f2c9..0x04d9_f2f8` div-by-4 -> `shr eax, 2`
//! - `LARP_FAST_TANF`: IAT `0x0679_4710` (<0.5 ULP Padé [7/6] `tanf`)
//! - `LARP_NATIVE_JOBS_EXT`: `RELEASE_DEPENDENCIES`, `ADD_LOOP`, `MERGE_LOOP`,
//!   AVX2 `visibility` culling loops, and `UPDATE_LOOP` prefetch

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use iced_x86::{Decoder, DecoderOptions, FlowControl};

mod cas_sites;
mod native_jobs;
mod rt_collector;

use cas_sites::{CAS_SITES, CasPatchKind, CasSite};

const RETAIL_BUILD_HASH: &str =
    "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";

const PSO_LOOKUP_RVA: usize = 0x00b5_a5d0;
const PSO_LOOKUP_PROLOGUE: [u8; 6] = [0x41, 0x57, 0x41, 0x56, 0x41, 0x55];

const PSO_TEARDOWN_RVA: usize = 0x0248_2c70;
const PSO_TEARDOWN_PROLOGUE: [u8; 6] = [0x41, 0x56, 0x56, 0x57, 0x55, 0x53];

const PSO_TABLE_CAP_RVA: usize = 0x075d_5ad8;
const PSO_TABLE_PTR_RVA: usize = 0x075d_5ae0;
const BLEND_TBL_RVA: usize = 0x075a_7ee0;
const DS_TBL_RVA: usize = 0x075a_58d0;
const RS_TBL_RVA: usize = 0x075a_5080;
const DS_FALLBACK_RVA: usize = 0x09dd_6f40;

const BLEND_TBL_CAP: usize = 512;
const DS_TBL_CAP: usize = 270;
const RS_TBL_CAP: usize = 78;

const PSO_SETS: usize = 128;
const PSO_GEN_MASK: u64 = (1u64 << 40) - 1;

const TANF_IAT_RVA: usize = 0x0679_4710;

static TITLE_BASE: AtomicUsize = AtomicUsize::new(0);
static ORIG_PSO_LOOKUP: AtomicUsize = AtomicUsize::new(0);
static ORIG_PSO_TEARDOWN: AtomicUsize = AtomicUsize::new(0);
static ORIG_TANF: AtomicUsize = AtomicUsize::new(0);

static PSO_GEN: AtomicU64 = AtomicU64::new(1);
static TABLE_WAS_NONEMPTY: AtomicBool = AtomicBool::new(false);

fn env_default_on(name: &str) -> bool {
    !matches!(
        std::env::var(name).ok().as_deref().map(str::trim),
        Some("0" | "false" | "off" | "no" | "FALSE" | "OFF" | "NO")
    )
}

pub(super) fn check_title_code(
    base: usize,
    info: &larp_pe::ImageInfo,
    rva: usize,
    len: usize,
    blake3_hex: &str,
) -> Result<(), String> {
    const EXECUTE: u32 = 0x2000_0000;
    let end = rva + len;
    let mapped = end <= info.size_of_image as usize
        && info.sections.iter().any(|s| {
            let start = s.rva as usize;
            s.characteristics & EXECUTE != 0
                && start <= rva
                && end - start <= s.virtual_size.min(s.file_size) as usize
        });
    if !mapped {
        return Err(format!("the image has no code at {rva:#x}"));
    }
    // SAFETY: `mapped` proved `[base + rva, base + rva + len)` is within an executable section.
    let code = unsafe { std::slice::from_raw_parts((base + rva) as *const u8, len) };
    if blake3::hash(code).to_hex().as_str() != blake3_hex {
        return Err(format!("the title's code at {rva:#x} differs"));
    }
    Ok(())
}

pub(super) unsafe fn patch_all(edits: &[(usize, &[u8], &[u8])]) -> Result<(), String> {
    let mut applied: Vec<(usize, &[u8], &[u8])> = Vec::with_capacity(edits.len());
    for &(addr, old, new) in edits {
        match unsafe { larp_loader::patch(addr, old, new) } {
            Ok(()) => applied.push((addr, old, new)),
            Err(e) => {
                for &(p_addr, p_old, p_new) in applied.iter().rev() {
                    let _ = unsafe { larp_loader::patch(p_addr, p_new, p_old) };
                }
                return Err(e.to_string());
            }
        }
    }
    Ok(())
}

#[inline(always)]
fn bump_pso_gen(counter: &AtomicU64) -> u64 {
    loop {
        let cur = counter.load(Ordering::Acquire);
        let mut next = (cur.wrapping_add(1)) & PSO_GEN_MASK;
        if next == 0 {
            next = 1;
        }
        if counter
            .compare_exchange_weak(cur, next, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            return next;
        }
    }
}

#[inline(always)]
fn load_pso_gen(counter: &AtomicU64) -> u64 {
    let g = counter.load(Ordering::Acquire) & PSO_GEN_MASK;
    if g == 0 { 1 } else { g }
}

#[repr(C, align(64))]
#[derive(Clone, Copy, Default)]
struct PsoEntry {
    prog_hash: u64,
    blend_hash: u64,
    ds_hash: u64,
    rs_hash: u64,
    tail_hi: u64,
    tail_lo_gen: u64,
    pso: usize,
    _pad: usize,
}

const _: () = {
    assert!(std::mem::size_of::<PsoEntry>() == 64);
    assert!(std::mem::align_of::<PsoEntry>() == 64);
};

#[derive(Clone, Copy, PartialEq, Eq)]
struct PsoKey {
    prog_hash: u64,
    blend_hash: u64,
    ds_hash: u64,
    rs_hash: u64,
    tail_hi: u64,
    tail_lo_gen: u64,
}

impl PsoKey {
    #[inline(always)]
    fn set_index(&self) -> usize {
        let mut h = self.prog_hash
            ^ self.blend_hash.wrapping_mul(0x9e37_79b9_7f4a_7c15)
            ^ self.ds_hash.wrapping_mul(0xbf58_476d_1ce4_e5b9)
            ^ self.rs_hash.wrapping_mul(0x94d0_49bb_1331_11eb)
            ^ self.tail_hi.wrapping_mul(0x517c_c1b7_2722_0a95)
            ^ (self.tail_lo_gen & 0x00FF_FFFF).wrapping_mul(0x2545_f491_4f6c_dd1d);
        h ^= h >> 32;
        h ^= h >> 16;
        (h as usize) & (PSO_SETS - 1)
    }

    #[inline(always)]
    fn matches(&self, e: &PsoEntry) -> bool {
        e.tail_lo_gen == self.tail_lo_gen
            && e.prog_hash == self.prog_hash
            && e.blend_hash == self.blend_hash
            && e.ds_hash == self.ds_hash
            && e.rs_hash == self.rs_hash
            && e.tail_hi == self.tail_hi
    }
}

struct PsoCache {
    sets: [[PsoEntry; 2]; PSO_SETS],
    lru: [u8; PSO_SETS],
}

impl PsoCache {
    fn new() -> Self {
        Self {
            sets: [[PsoEntry::default(); 2]; PSO_SETS],
            lru: [0; PSO_SETS],
        }
    }

    #[inline(always)]
    fn lookup(&mut self, key: &PsoKey) -> usize {
        let set_idx = key.set_index();
        let set = &self.sets[set_idx];
        if key.matches(&set[0]) {
            self.lru[set_idx] = 1;
            return set[0].pso;
        }
        if key.matches(&set[1]) {
            self.lru[set_idx] = 0;
            return set[1].pso;
        }
        0
    }

    #[inline(always)]
    fn insert(&mut self, key: &PsoKey, pso: usize) {
        let set_idx = key.set_index();
        let way = if key.matches(&self.sets[set_idx][0]) {
            0
        } else if key.matches(&self.sets[set_idx][1]) {
            1
        } else {
            (self.lru[set_idx] & 1) as usize
        };
        self.sets[set_idx][way] = PsoEntry {
            prog_hash: key.prog_hash,
            blend_hash: key.blend_hash,
            ds_hash: key.ds_hash,
            rs_hash: key.rs_hash,
            tail_hi: key.tail_hi,
            tail_lo_gen: key.tail_lo_gen,
            pso,
            _pad: 0,
        };
        self.lru[set_idx] = (way ^ 1) as u8;
    }
}

thread_local! {
    static TL_PSO_CACHE: RefCell<Option<Box<PsoCache>>> = const { RefCell::new(None) };
}

#[derive(Clone, Copy)]
struct GuestPsoTables {
    table_cap: *const u32,
    table_ptr: *const usize,
    blend_tbl: *const *const u8,
    ds_tbl: *const *const u8,
    rs_tbl: *const *const u8,
    ds_fallback: *const u16,
}

impl GuestPsoTables {
    #[inline(always)]
    fn from_base(base: usize) -> Self {
        Self {
            table_cap: (base + PSO_TABLE_CAP_RVA) as *const u32,
            table_ptr: (base + PSO_TABLE_PTR_RVA) as *const usize,
            blend_tbl: (base + BLEND_TBL_RVA) as *const *const u8,
            ds_tbl: (base + DS_TBL_RVA) as *const *const u8,
            rs_tbl: (base + RS_TBL_RVA) as *const *const u8,
            ds_fallback: (base + DS_FALLBACK_RVA) as *const u16,
        }
    }

    #[inline(always)]
    unsafe fn table_live(&self) -> bool {
        let cap = unsafe { self.table_cap.read_volatile() };
        let ptr = unsafe { self.table_ptr.read_volatile() };
        cap != 0 && ptr != 0
    }

    #[inline(always)]
    unsafe fn extract_key(&self, desc: *const u8, pso_gen: u64) -> Option<PsoKey> {
        if desc.is_null() {
            return None;
        }
        let prog = unsafe { (desc as *const *const u8).read() };
        if prog.is_null() {
            return None;
        }
        let extra = unsafe { (desc.add(8) as *const *const u8).read() };
        if !extra.is_null() {
            let prog8 = unsafe { (prog.add(8) as *const *const u8).read() };
            if !prog8.is_null() && unsafe { (*prog8.add(0x56) & 0x10) == 0 } {
                return None;
            }
        }
        let blend_slot = usize::from(unsafe { (desc.add(0x10) as *const u16).read_unaligned() });
        if blend_slot >= BLEND_TBL_CAP {
            return None;
        }
        let tail_hi = unsafe { (desc.add(0x18) as *const u64).read_unaligned() };
        let dsv_format = (tail_hi >> 56) as u8;
        let ds_slot = if dsv_format == 0 {
            usize::from(unsafe { self.ds_fallback.read_volatile() })
        } else {
            usize::from(unsafe { (desc.add(0x12) as *const u16).read_unaligned() })
        };
        if ds_slot >= DS_TBL_CAP {
            return None;
        }
        let rs_slot = usize::from(unsafe { *desc.add(0x14) });
        if rs_slot >= RS_TBL_CAP {
            return None;
        }
        let blend_ptr = unsafe { self.blend_tbl.add(blend_slot).read_volatile() };
        let ds_ptr = unsafe { self.ds_tbl.add(ds_slot).read_volatile() };
        let rs_ptr = unsafe { self.rs_tbl.add(rs_slot).read_volatile() };
        if blend_ptr.is_null() || ds_ptr.is_null() || rs_ptr.is_null() {
            return None;
        }
        let prog_hash = unsafe { (prog.add(0x68) as *const u64).read() };
        let blend_hash = unsafe { (blend_ptr.add(8) as *const u64).read() };
        let ds_hash = unsafe { (ds_ptr.add(8) as *const u64).read() };
        let rs_hash = unsafe { (rs_ptr.add(8) as *const u64).read() };
        let b15 = u64::from(unsafe { *desc.add(0x15) & 0x7f });
        let b16 = u64::from(unsafe { *desc.add(0x16) });
        let b17 = u64::from(unsafe { *desc.add(0x17) });
        let tail_lo_gen = b15 | (b16 << 8) | (b17 << 16) | (pso_gen << 24);
        Some(PsoKey {
            prog_hash,
            blend_hash,
            ds_hash,
            rs_hash,
            tail_hi,
            tail_lo_gen,
        })
    }
}

trait PsoCacheAccess {
    fn try_with_cache<R>(&mut self, f: impl FnOnce(&mut PsoCache) -> R) -> Option<R>;
}

struct TlsPsoCache;

impl PsoCacheAccess for TlsPsoCache {
    #[inline(always)]
    fn try_with_cache<R>(&mut self, f: impl FnOnce(&mut PsoCache) -> R) -> Option<R> {
        TL_PSO_CACHE
            .try_with(|cell| {
                let mut guard = cell.try_borrow_mut().ok()?;
                let cache = guard.get_or_insert_with(|| Box::new(PsoCache::new()));
                Some(f(cache))
            })
            .ok()
            .flatten()
    }
}

#[inline(always)]
unsafe fn pso_lookup_with<C, FO>(
    tables: &GuestPsoTables,
    pso_gen: &AtomicU64,
    was_nonempty: &AtomicBool,
    cache: &mut C,
    desc: *const u8,
    sync_compile: u8,
    orig: FO,
) -> usize
where
    C: PsoCacheAccess,
    FO: FnOnce(*const u8, u8) -> usize,
{
    if !unsafe { tables.table_live() } {
        if was_nonempty.swap(false, Ordering::AcqRel) {
            bump_pso_gen(pso_gen);
        }
        return orig(desc, sync_compile);
    }
    if sync_compile != 0 {
        return orig(desc, sync_compile);
    }
    if !was_nonempty.load(Ordering::Relaxed) {
        was_nonempty.store(true, Ordering::Relaxed);
    }
    let gen_before = load_pso_gen(pso_gen);
    let Some(key) = (unsafe { tables.extract_key(desc, gen_before) }) else {
        return orig(desc, sync_compile);
    };
    let hit = cache.try_with_cache(|c| c.lookup(&key)).unwrap_or(0);
    if hit != 0 && load_pso_gen(pso_gen) == gen_before {
        return hit;
    }
    let pso = orig(desc, sync_compile);
    if pso != 0 && unsafe { tables.table_live() } {
        let gen_after = load_pso_gen(pso_gen);
        if gen_after == gen_before
            && let Some(key_after) = (unsafe { tables.extract_key(desc, gen_after) })
            && key_after == key
        {
            let _ = cache.try_with_cache(|c| c.insert(&key, pso));
        }
    }
    pso
}

unsafe extern "C" fn hook_pso_lookup(desc: *const u8, sync_compile: u8) -> usize {
    let orig: unsafe extern "C" fn(*const u8, u8) -> usize =
        unsafe { std::mem::transmute(ORIG_PSO_LOOKUP.load(Ordering::Acquire)) };
    let base = TITLE_BASE.load(Ordering::Relaxed);
    let tables = GuestPsoTables::from_base(base);
    unsafe {
        pso_lookup_with(
            &tables,
            &PSO_GEN,
            &TABLE_WAS_NONEMPTY,
            &mut TlsPsoCache,
            desc,
            sync_compile,
            |d, sc| orig(d, sc),
        )
    }
}

unsafe extern "C" fn hook_pso_teardown() {
    bump_pso_gen(&PSO_GEN);
    TABLE_WAS_NONEMPTY.store(false, Ordering::Release);
    let orig: unsafe extern "C" fn() =
        unsafe { std::mem::transmute(ORIG_PSO_TEARDOWN.load(Ordering::Acquire)) };
    unsafe { orig() };
    bump_pso_gen(&PSO_GEN);
}

type PatchSpan = (u64, u64, Option<(u64, u64)>);

#[cfg(test)]
fn verify_cas_spans_no_interior_targets(
    code_sections: &[(u32, &[u8])],
    pdata_entries: &[(u32, u32, u32)],
    chained_entries: &[(u32, u32)],
    sites: &[CasSite],
) -> Result<(), String> {
    let mut spans: Vec<PatchSpan> = sites
        .iter()
        .map(|s| {
            let start = s.span_rva as u64;
            let end = (s.span_rva + s.expected.len()) as u64;
            let own_jne_ip = end.saturating_sub(2);
            (start, end, Some((own_jne_ip, s.lea_rva as u64)))
        })
        .collect();
    verify_spans_no_interior_targets(code_sections, pdata_entries, chained_entries, &mut spans)
}

fn verify_spans_no_interior_targets(
    code_sections: &[(u32, &[u8])],
    pdata_entries: &[(u32, u32, u32)],
    chained_entries: &[(u32, u32)],
    spans: &mut [PatchSpan],
) -> Result<(), String> {
    spans.sort_unstable_by_key(|s| s.0);
    let hits_interior = |target: u64, src_ip: Option<u64>| -> Option<(u64, u64)> {
        let idx = spans.partition_point(|s| s.1 <= target);
        if idx < spans.len() {
            let (s0, s1, own_edge) = spans[idx];
            if target > s0 && target < s1 {
                if src_ip.is_some_and(|source| own_edge == Some((source, target))) {
                    return None;
                }
                return Some((s0, s1));
            }
        }
        None
    };
    for &(b, e, _) in pdata_entries {
        if let Some((s0, s1)) = hits_interior(b as u64, None) {
            return Err(format!(".pdata begin {b:#x} lands inside patch span [{s0:#x}, {s1:#x})"));
        }
        if let Some((s0, s1)) = hits_interior(e as u64, None) {
            return Err(format!(".pdata end {e:#x} splits patch span [{s0:#x}, {s1:#x})"));
        }
    }
    for &(cb, ce) in chained_entries {
        if let Some((s0, s1)) = hits_interior(cb as u64, None) {
            return Err(format!("chained unwind begin {cb:#x} lands inside patch span [{s0:#x}, {s1:#x})"));
        }
        if let Some((s0, s1)) = hits_interior(ce as u64, None) {
            return Err(format!("chained unwind end {ce:#x} splits patch span [{s0:#x}, {s1:#x})"));
        }
    }
    for &(sec_rva, bytes) in code_sections {
        let sec_start = sec_rva as usize;
        let sec_end = sec_start + bytes.len();
        for &(fb, fe, _) in pdata_entries {
            let (fb_u, fe_u) = (fb as usize, fe as usize);
            if fb_u < sec_start || fe_u > sec_end || fe_u <= fb_u {
                continue;
            }
            let mut dec = Decoder::with_ip(
                64,
                &bytes[(fb_u - sec_start)..(fe_u - sec_start)],
                u64::from(fb),
                DecoderOptions::NONE,
            );
            while dec.can_decode() {
                let ins = dec.decode();
                if ins.is_invalid() {
                    break;
                }
                match ins.flow_control() {
                    FlowControl::UnconditionalBranch | FlowControl::ConditionalBranch | FlowControl::Call => {
                        let tgt = ins.near_branch_target();
                        if let Some((s0, s1)) = hits_interior(tgt, Some(ins.ip())) {
                            return Err(format!(
                                "branch at {:#x} targets {tgt:#x} inside patch span [{s0:#x}, {s1:#x})",
                                ins.ip()
                            ));
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    Ok(())
}

pub(super) fn verify_image_spans(
    base: usize,
    info: &larp_pe::ImageInfo,
    spans: &mut [PatchSpan],
) -> Result<(), String> {
    const SCN_MEM_EXECUTE: u32 = 0x2000_0000;
    const UNW_FLAG_CHAININFO: u8 = 0x04;
    let mapped_end = info
        .sections
        .iter()
        .map(|s| s.rva as usize + s.virtual_size as usize)
        .max()
        .unwrap_or(0);
    let mut pdata_entries: Vec<(u32, u32, u32)> = Vec::new();
    let mut chained_entries: Vec<(u32, u32)> = Vec::new();
    if let Some(psec) = info.sections.iter().find(|s| s.name == ".pdata") {
        let len = psec.virtual_size as usize;
        let bytes = unsafe { std::slice::from_raw_parts((base + psec.rva as usize) as *const u8, len) };
        for chunk in bytes.chunks_exact(12) {
            let b = u32::from_le_bytes(chunk[0..4].try_into().unwrap());
            let e = u32::from_le_bytes(chunk[4..8].try_into().unwrap());
            let u = u32::from_le_bytes(chunk[8..12].try_into().unwrap());
            if b == 0 && e == 0 {
                break;
            }
            if e > b {
                pdata_entries.push((b, e, u));
                if u != 0 && (u as usize) + 16 <= mapped_end {
                    let hdr = unsafe { std::slice::from_raw_parts((base + u as usize) as *const u8, 4) };
                    if (hdr[0] >> 3) & UNW_FLAG_CHAININFO != 0 {
                        let aligned_codes = ((hdr[2] as usize) + 1) & !1;
                        let chain_off = (u as usize) + 4 + aligned_codes * 2;
                        if chain_off + 12 <= mapped_end {
                            let cbytes = unsafe { std::slice::from_raw_parts((base + chain_off) as *const u8, 12) };
                            let cb = u32::from_le_bytes(cbytes[0..4].try_into().unwrap());
                            let ce = u32::from_le_bytes(cbytes[4..8].try_into().unwrap());
                            if ce > cb {
                                chained_entries.push((cb, ce));
                            }
                        }
                    }
                }
            }
        }
    }
    let code_sections: Vec<(u32, &[u8])> = info
        .sections
        .iter()
        .filter(|s| s.characteristics & SCN_MEM_EXECUTE != 0)
        .map(|s| {
            let slice = unsafe {
                std::slice::from_raw_parts((base + s.rva as usize) as *const u8, s.virtual_size as usize)
            };
            (s.rva, slice)
        })
        .collect();
    verify_spans_no_interior_targets(&code_sections, &pdata_entries, &chained_entries, spans)
}

fn verify_image_cas_targets(base: usize, info: &larp_pe::ImageInfo) -> Result<(), String> {
    let mut spans: Vec<PatchSpan> = CAS_SITES
        .iter()
        .map(|s| {
            let start = s.span_rva as u64;
            let end = (s.span_rva + s.expected.len()) as u64;
            let own_jne_ip = end.saturating_sub(2);
            (start, end, Some((own_jne_ip, s.lea_rva as u64)))
        })
        .collect();
    verify_image_spans(base, info, &mut spans)
}

fn install_cas_to_lock_add(base: usize, info: &larp_pe::ImageInfo) {
    if let Err(reason) = verify_image_cas_targets(base, info) {
        tracing::warn!(%reason, "title_opt: CAS interior-branch/unwind check failed; aborting all 44 patches");
        return;
    }
    for site in &CAS_SITES {
        if site.expected.len() != site.patch.len() {
            return;
        }
        let current = unsafe { std::slice::from_raw_parts((base + site.span_rva) as *const u8, site.expected.len()) };
        if current != site.expected {
            tracing::warn!(lea_rva = format_args!("{:#x}", site.lea_rva), "title_opt: CAS site byte mismatch");
            return;
        }
    }
    let mut applied: Vec<&CasSite> = Vec::with_capacity(CAS_SITES.len());
    let (mut direct_add, mut xadd_full, mut xadd_nocmp) = (0usize, 0usize, 0usize);
    for site in &CAS_SITES {
        match unsafe { larp_loader::patch(base + site.span_rva, site.expected, site.patch) } {
            Ok(()) => {
                applied.push(site);
                match site.kind {
                    CasPatchKind::DirectAdd => direct_add += 1,
                    CasPatchKind::XaddFull => xadd_full += 1,
                    CasPatchKind::XaddNoCmp => xadd_nocmp += 1,
                }
            }
            Err(e) => {
                tracing::warn!("title_opt: CAS patch failed ({e}); rolling back");
                for prev in applied.into_iter().rev() {
                    let _ = unsafe { larp_loader::patch(base + prev.span_rva, prev.patch, prev.expected) };
                }
                return;
            }
        }
    }
    tracing::info!(
        total = applied.len(),
        direct_add,
        xadd_full,
        xadd_nocmp,
        "title_opt: 44-site [gfxContext+0x12198] CAS -> LOCK ADD/XADD active (LARP_CAS_TO_LOCK_ADD=1)"
    );
}

fn install_div4_patch(base: usize) {
    const HELPER_4D9F3C0: [u8; 23] = [
        0x84, 0xC9, 0x7E, 0x10, 0xFE, 0xC9, 0x48, 0x8D, 0x15, 0xEB, 0xE1, 0x44, 0x01,
        0x0F, 0xB6, 0xC1, 0x8B, 0x04, 0x82, 0xC3, 0x31, 0xC0, 0xC3,
    ];
    const PRE_DIV_WINDOW: [u8; 30] = [
        0x4C, 0x89, 0xF0, 0x31, 0xD2, 0xC1, 0xE9, 0x03,
        0x4C, 0x89, 0x44, 0x24, 0x20,
        0xC7, 0x44, 0x24, 0x28, 0x88, 0x16, 0x00, 0x00,
        0x48, 0xC7, 0x44, 0x24, 0x30, 0x00, 0x00, 0x00, 0x00,
    ];
    const POST_DIV_WINDOW: [u8; 26] = [
        0x48, 0xB9, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00,
        0x89, 0x44, 0x24, 0x38,
        0x48, 0x8B, 0x05, 0xB0, 0xE7, 0x07, 0x05,
        0x48, 0x89, 0x4C, 0x24, 0x3C,
    ];
    let checks_ok = unsafe {
        std::slice::from_raw_parts((base + 0x04d9_f28e) as *const u8, 2) == [0xB1, 0x27]
            && std::slice::from_raw_parts((base + 0x04d9_f2da) as *const u8, PRE_DIV_WINDOW.len()) == PRE_DIV_WINDOW
            && std::slice::from_raw_parts((base + 0x04d9_f2fb) as *const u8, POST_DIV_WINDOW.len()) == POST_DIV_WINDOW
            && std::slice::from_raw_parts((base + 0x04d9_f3c0) as *const u8, HELPER_4D9F3C0.len()) == HELPER_4D9F3C0
            && ((base + 0x061e_d5b8 + 0x26 * 4) as *const u32).read_unaligned() == 32
    };
    if !checks_ok {
        tracing::warn!("title_opt: div4 patch skipped (verification mismatch)");
        return;
    }
    let sites: &[(usize, &[u8], &[u8])] = &[
        (0x04d9_f2c9, &[0xE8, 0xF2, 0x00, 0x00, 0x00], &[0x0F, 0x1F, 0x44, 0x00, 0x00]),
        (0x04d9_f2ce, &[0x89, 0xC1], &[0x66, 0x90]),
        (0x04d9_f2df, &[0xC1, 0xE9, 0x03], &[0x0F, 0x1F, 0x00]),
        (0x04d9_f2f8, &[0x48, 0xF7, 0xF1], &[0xC1, 0xE8, 0x02]),
    ];
    let edits: Vec<(usize, &[u8], &[u8])> = sites.iter().map(|&(rva, o, n)| (base + rva, o, n)).collect();
    if let Err(e) = unsafe { patch_all(&edits) } {
        tracing::warn!("title_opt: div4 patch skipped: {e}");
        return;
    }
    tracing::info!("title_opt: 0x4d9f200 div-by-4 patched to shr eax, 2 (LARP_DIV4_PATCH=1)");
}

#[inline(always)]
fn fast_tanf_core(x: f32) -> f32 {
    const INV_HALF_PI: f64 = std::f64::consts::FRAC_2_PI;
    const HALF_PI_HI: f64 = 1.570_796_326_734_125_6;
    const HALF_PI_LO: f64 = 6.077_100_506_506_192e-11;
    let xd = x as f64;
    let kf = (xd * INV_HALF_PI).round();
    let k = kf as i64;
    let r = (xd - kf * HALF_PI_HI) - kf * HALF_PI_LO;
    let r2 = r * r;
    let num = r * (135_135.0 + r2 * (-17_325.0 + r2 * (378.0 - r2)));
    let den = 135_135.0 + r2 * (-62_370.0 + r2 * (3_150.0 - 28.0 * r2));
    if (k & 1) == 0 { (num / den) as f32 } else { (-den / num) as f32 }
}

extern "C" fn hook_fast_tanf(x: f32) -> f32 {
    if x.is_finite() && x.abs() <= 1.0e5 {
        fast_tanf_core(x)
    } else {
        let orig: extern "C" fn(f32) -> f32 =
            unsafe { std::mem::transmute(ORIG_TANF.load(Ordering::Acquire)) };
        orig(x)
    }
}

fn install_fast_tanf(base: usize) {
    let jmp_check = unsafe { std::slice::from_raw_parts((base + 0x05f4_0840) as *const u8, 6) };
    if jmp_check != [0xFF, 0x25, 0xCA, 0x3E, 0x85, 0x00] {
        tracing::warn!("title_opt: fast tanf skipped (0x5f40840 thunk mismatch)");
        return;
    }
    let iat_addr = base + TANF_IAT_RVA;
    let old_ptr = unsafe { (iat_addr as *const usize).read_unaligned() };
    if old_ptr == 0 {
        return;
    }
    ORIG_TANF.store(old_ptr, Ordering::Release);
    let old_bytes = old_ptr.to_le_bytes();
    let new_bytes = (hook_fast_tanf as *const () as usize).to_le_bytes();
    if let Err(e) = unsafe { larp_loader::patch(iat_addr, &old_bytes, &new_bytes) } {
        tracing::warn!("title_opt: fast tanf IAT patch failed: {e}");
        return;
    }
    tracing::info!(iat = format_args!("{TANF_IAT_RVA:#x}"), "title_opt: <0.5 ULP Padé [7/6] fast tanf installed (LARP_FAST_TANF=1)");
}

pub(crate) fn install(blake3_hex: &str, base: usize, info: &larp_pe::ImageInfo) {
    if blake3_hex != RETAIL_BUILD_HASH {
        return;
    }
    let pso_on = env_default_on("LARP_PSO_CACHE");
    let cas_on = env_default_on("LARP_CAS_TO_LOCK_ADD");
    let div4_on = env_default_on("LARP_DIV4_PATCH");
    let tanf_on = env_default_on("LARP_FAST_TANF");
    let native_ext_on = env_default_on("LARP_NATIVE_JOBS_EXT");
    let rt_prefetch_on = env_default_on("LARP_RT_COLLECTOR_PREFETCH");

    TITLE_BASE.store(base, Ordering::Release);

    if pso_on {
        let lookup_target = base + PSO_LOOKUP_RVA;
        let teardown_target = base + PSO_TEARDOWN_RVA;
        let lookup_ok = unsafe {
            std::slice::from_raw_parts(lookup_target as *const u8, PSO_LOOKUP_PROLOGUE.len())
        } == PSO_LOOKUP_PROLOGUE;
        let teardown_ok = unsafe {
            std::slice::from_raw_parts(teardown_target as *const u8, PSO_TEARDOWN_PROLOGUE.len())
        } == PSO_TEARDOWN_PROLOGUE;
        if lookup_ok
            && teardown_ok
            && unsafe {
                larp_loader::detour(
                    teardown_target,
                    &PSO_TEARDOWN_PROLOGUE,
                    &[],
                    hook_pso_teardown as *const () as usize,
                    &ORIG_PSO_TEARDOWN,
                )
            }
            .is_ok()
            && unsafe {
                larp_loader::detour(
                    lookup_target,
                    &PSO_LOOKUP_PROLOGUE,
                    &[],
                    hook_pso_lookup as *const () as usize,
                    &ORIG_PSO_LOOKUP,
                )
            }
            .is_ok()
        {
            tracing::info!("title_opt: lock-free 128x2 TLS PSO cache active (LARP_PSO_CACHE=1)");
        }
    }
    if cas_on {
        install_cas_to_lock_add(base, info);
    }
    if div4_on {
        install_div4_patch(base);
    }
    if tanf_on {
        install_fast_tanf(base);
    }
    if native_ext_on {
        native_jobs::install(base, info);
    }
    if rt_prefetch_on {
        rt_collector::install(base, info);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fast_tanf_matches_f32_tan_within_1_ulp() {
        let mut samples: Vec<f32> = Vec::with_capacity(200_000);
        for i in -100_000i32..=100_000 {
            samples.push((i as f32) * 0.000_137);
        }
        for k in [-3i32, -1, 1, 3, 101, 50_001] {
            let pole = (k as f64 * std::f64::consts::FRAC_PI_2) as f32;
            let base_bits = pole.to_bits();
            for d in -20i32..=20 {
                samples.push(f32::from_bits(base_bits.wrapping_add(d as u32)));
            }
        }
        samples.extend([0.0f32, -0.0, 1e-30, -1e-30, f32::MIN_POSITIVE, -f32::MIN_POSITIVE, 99_999.5, -99_999.5]);
        for x in samples {
            let got = fast_tanf_core(x);
            let want = x.tan();
            if want == 0.0 && got == 0.0 {
                continue;
            }
            assert_eq!(got.is_sign_negative(), want.is_sign_negative());
            let ulp = got.to_bits().abs_diff(want.to_bits());
            assert!(ulp <= 1, "x={x}: ulp={ulp}");
        }
    }

    #[test]
    fn pso_cache_hits_evicts_lru_and_invalidates_on_gen() {
        let mut cache = PsoCache::new();
        let k1 = PsoKey { prog_hash: 1, blend_hash: 2, ds_hash: 3, rs_hash: 4, tail_hi: 5, tail_lo_gen: 1 << 24 };
        let mut k2 = PsoKey { prog_hash: 2, blend_hash: 2, ds_hash: 3, rs_hash: 4, tail_hi: 5, tail_lo_gen: 1 << 24 };
        while k2.set_index() != k1.set_index() {
            k2.prog_hash += 1;
        }
        let mut k3 = PsoKey { prog_hash: k2.prog_hash + 1, blend_hash: 2, ds_hash: 3, rs_hash: 4, tail_hi: 5, tail_lo_gen: 1 << 24 };
        while k3.set_index() != k1.set_index() {
            k3.prog_hash += 1;
        }
        cache.insert(&k1, 0x1000);
        cache.insert(&k2, 0x2000);
        assert_eq!(cache.lookup(&k1), 0x1000);
        assert_eq!(cache.lookup(&k2), 0x2000);
        // k1 was touched first, k2 second -> k1 is LRU, so k3 evicts k1.
        cache.insert(&k3, 0x3000);
        assert_eq!(cache.lookup(&k1), 0);
        assert_eq!(cache.lookup(&k2), 0x2000);
        assert_eq!(cache.lookup(&k3), 0x3000);
        // Bumping gen misses cleanly.
        let k2_next_gen = PsoKey { tail_lo_gen: 2 << 24, ..k2 };
        assert_eq!(cache.lookup(&k2_next_gen), 0);
    }

    #[test]
    fn cas_interior_branch_checker_rejects_jump_into_span() {
        let site = &CAS_SITES[0];
        let interior = (site.span_rva + 3) as u32;
        let pdata = [(0x1000u32, 0x1010u32, 0u32)];
        // `jmp rel32` at 0x1000 targeting `interior` (rel32 = interior - 0x1005).
        let rel = (interior as i32 - 0x1005i32).to_le_bytes();
        let mut code = [0x90u8; 16];
        code[0] = 0xE9;
        code[1..5].copy_from_slice(&rel);
        let err = verify_cas_spans_no_interior_targets(&[(0x1000, &code)], &pdata, &[], &[CasSite {
            lea_rva: site.lea_rva,
            span_rva: site.span_rva,
            kind: site.kind,
            delta: site.delta,
            expected: site.expected,
            patch: site.patch,
        }]);
        assert!(err.is_err());
    }
}
