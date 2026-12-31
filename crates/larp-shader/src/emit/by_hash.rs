//! Rules for single programs, keyed by hash: what the general forms cannot give a program, and
//! what in its console code justifies the exception. The title is never updated, so a program's
//! code never changes and a rule here is for good. A rule belongs here when only that program
//! needs it; what many programs need is a rule of the translation itself.
//!
//! Three kinds of rule, each with the key available where it is consulted:
//!
//! - Replaced code ([`CODE`]): a stretch of the program's GFX10 code is swapped for other
//!   GFX10 code before the program is decoded (a program may have several such stretches),
//!   on a host of 32-lane waves or on every host as the rule says ([`replace_code`],
//!   consulted from [`crate::native::NativeProgram::patched_code`], which every translation
//!   path builds its IR from). What follows – IR, structurisation, lowering – then treats the
//!   program like any other. The key is the length and FNV-1a of the code, the only bytes
//!   that path holds. Code replaced to keep more in LDS than the title's build of the program
//!   allocates gets its LDS by the same key ([`LDS_BYTES`]).
//! - Lowering rules ([`Rules`], [`TABLE`]): what the lowering does differently for the
//!   program ([`rules`], entered in `emit` for every form tried). The key is the first 8
//!   bytes of the BLAKE3 hash of the container's `DXIL` part (the console code and its stage
//!   data): the 16 hex digits whose first 8 the `translate` tool prints as `~code` beside a
//!   container's `#hash`.
//!
//! - Rules by the program's own hash ([`Rule`], [`WHOLE`], [`IDLE_LDS_READS`], and the
//!   lowering lists [`ALIKE`], [`HALF_WAVE_LDS`], [`BATCHED_LANE_READS`], [`COUNTED_VIEWS`],
//!   [`CHOSEN_SAMPLERS`], [`OWN_BARRIERS`], [`ORDERED_VIEWS`], [`EXCHANGED_ADDS`],
//!   [`STRIPPED_GONE`]): a
//!   form chosen for the program in `emit`, or a lowering detail ([`rule`], [`idle_lds_reads`],
//!   [`lowering`], [`stripped_gone`]: the lists' analyses are general, the lists say for which
//!   programs they are on). The key is the hash a program is known by ([`hash`]): the first 16 hex digits of the BLAKE3 of
//!   its container, which the saved shaders, the logs and the crash reports name it with.
//!
//! Containers that differ only around the code share either of the first two keys, so such a
//! rule holds for each of them; a rule of the third kind is for the one container.

use crate::dxbc::{Container, FourCC};
use crate::ir::Reg;

/// A stretch of one program's code replaced by other code.
pub(crate) struct Code {
    /// The key: the length in bytes and the FNV-1a (64-bit) of the program's GFX10 code as
    /// stored, which is what is replaced. (Containers that differ only around the code share a
    /// rule.)
    pub len: usize,
    pub fnv: u64,
    /// The bytes replaced, `from..to`: `words`, then `s_nop` up to `to`.
    pub from: usize,
    pub to: usize,
    pub words: &'static [u32],
    /// Whether the rule holds on every host, or only on one of 32-lane waves (code that has
    /// no form there; a host with the console's waves runs the title's code as it is).
    pub every_host: bool,
}

/// The table.
pub(crate) const CODE: &[Code] = include!("by_hash/code.rs");

/// The replacement of CS_DefragHeap_ComputeRelocations' scan (0xcc..0x5dc), for the two builds
/// of the program in [`CODE`]: see the comment of the first.
const DEFRAG_SCAN: &[u32] = include!("by_hash/defrag_scan.rs");

const S_NOP: u32 = 0xBF80_0000;

/// The rules of [`CODE`] for a program's GFX10 code as stored, on this host, in the table's
/// order: a program may have several, each a stretch of its own.
pub(super) fn code_rules(code: &[u8]) -> impl Iterator<Item = &'static Code> {
    code_rules_for(code.len(), code_key(code))
}

fn code_rules_for(len: usize, fnv: u64) -> impl Iterator<Item = &'static Code> {
    CODE.iter()
        .filter(|r| r.every_host || super::host_uses_wave32())
        .filter(move |r| r.len == len && r.fnv == fnv)
}

/// `code` (a program's GFX10 code as stored) with what [`CODE`] replaces in that program on
/// this host, plus verified pre-translation fixes for RT local shadow denoisers (`/9` divisor,
/// `LARP_RT_SHADOW_FIX`) and sunlit black-square tile dropouts (`LARP_SUN_TILE_FIX`).
pub(crate) fn replace_code(code: &mut [u8]) {
    let rules: Vec<&Code> = code_rules(code).collect();
    for rule in rules {
        let words = rule.words.iter().copied().chain(std::iter::repeat(S_NOP));
        for (at, word) in (rule.from..rule.to).step_by(4).zip(words) {
            code[at..at + 4].copy_from_slice(&word.to_le_bytes());
        }
    }
    apply_sun_tile_fix(code);
    apply_rt_shadow_denoise_fix(code);
}

/// Fixes sunlit black tile dropouts on FNV `0x7c6d_ae8c_1b0c_607b` (len `7424`)
/// without touching emissive/UI intensity.
fn apply_sun_tile_fix(code: &mut [u8]) {
    const LEN: usize = 7424;
    const FNV: u64 = 0x7c6d_ae8c_1b0c_607b;
    const EDITS: [(usize, u32); 2] = [(0x1330, 0x8709_8F14), (0x1354, 0x98AE_0809)];
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let on = *ON.get_or_init(|| {
        !std::env::var("LARP_SUN_TILE_FIX").is_ok_and(|v| {
            matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no")
        })
    });
    if !on || code.len() != LEN || code_key(code) != FNV {
        return;
    }
    for (at, word) in EDITS {
        code[at..at + 4].copy_from_slice(&word.to_le_bytes());
    }
}

/// RT local shadow denoiser `/9` divisor patch
/// (`CS_DenoiseShadowMaskPoissonDisc` `0x75e7_806f` and `Packed` `0xc2ba_2d31`).
/// Redirects the final `v_add_f32` of the gated 3x3 sum into `s_code_end` padding,
/// multiplies by `1/9` (`0x3DE3_8E39`), and branches back. Verifies exact code length
/// and all five original instruction words before mutating.
fn apply_rt_shadow_denoise_fix(code: &mut [u8]) {
    const NINTH: u32 = 0x3DE3_8E39;
    const CODE_END: u32 = 0xBF9F_0000;
    const fn branch(at: usize, to: usize) -> u32 {
        0xBF82_0000 | (((to as i32 - (at as i32 + 4)) / 4) as u16 as u32)
    }
    const fn patch_words(at: usize, add: u32, tail: usize, mul: u32) -> [(usize, u32, u32); 5] {
        [
            (at, add, branch(at, tail)),
            (tail, CODE_END, add),
            (tail + 4, CODE_END, mul),
            (tail + 8, CODE_END, NINTH),
            (tail + 12, CODE_END, branch(tail + 12, at + 4)),
        ]
    }
    const FIXES: [(usize, [(usize, u32, u32); 5]); 2] = [
        (10496, patch_words(0x27a0, 0x0618_2B16, 0x2808, 0x1018_18FF)),
        (10624, patch_words(0x2820, 0x060C_2D18, 0x2888, 0x100C_0CFF)),
    ];
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let on = *ON.get_or_init(|| {
        !std::env::var("LARP_RT_SHADOW_FIX").is_ok_and(|v| {
            matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no")
        })
    });
    if !on {
        return;
    }
    for (len, words) in FIXES {
        if code.len() != len {
            continue;
        }
        let matches = words.iter().all(|&(at, old, _)| {
            at + 4 <= code.len()
                && u32::from_le_bytes(code[at..at + 4].try_into().unwrap()) == old
        });
        if matches {
            for &(at, _, new) in &words {
                code[at..at + 4].copy_from_slice(&new.to_le_bytes());
            }
            return;
        }
    }
}

/// The FNV-1a (64-bit) of a program's code as stored: with the code's length, the key of a
/// [`Code`] rule.
pub fn code_key(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// Shared memory required by replacement code on every host, keyed by the same
/// (length, FNV-1a) as CODE. The last field is the allocation in bytes.
const LDS_BYTES: &[(usize, u64, u32)] = include!("by_hash/lds_bytes.rs");

fn lds_rule(len: usize, fnv: u64) -> Option<u32> {
    LDS_BYTES.iter().find(|e| e.0 == len && e.1 == fnv).map(|e| e.2)
}

/// Only hash candidates. This runs once per lowering attempt, on the original code.
pub(super) fn lds_bytes(code: &[u8], cs: &crate::native::ComputeIo) -> u32 {
    if !LDS_BYTES.iter().any(|e| e.0 == code.len()) {
        return cs.lds_bytes();
    }
    lds_rule(code.len(), code_key(code)).unwrap_or_else(|| cs.lds_bytes())
}

pub(crate) fn rt_opaque_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("LARP_RT_OPAQUE").is_ok_and(|v| {
            matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no")
        })
    })
}

/// What is overridden for one program. The default overrides nothing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Rules {
    /// `ds_swizzle_b32` gives 0 for a source lane outside EXEC, as the ISA has it (the
    /// instruction reads `thread_valid[j] ? data[j] : 0`), where every lane of the wave walks
    /// the code and EXEC is each lane's guard. Without the rule a swizzle reads whatever the
    /// source lane's register holds.
    pub swizzle_exec: bool,
    /// Registers whose values coming into a join over one of its edges the console never
    /// reads ([`Unread`]): the lowering takes those edges for dead (`Lower::live_edges`), so a
    /// value without a host form there stops nothing. The entry's comment says why no lane
    /// that comes that way reads them.
    pub unread: &'static [Unread],
}

/// Registers no lane carries to a read over one edge into a join: the join's and the
/// predecessor's block, each by the offset of its first instruction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Unread {
    pub join: usize,
    pub from: usize,
    pub regs: &'static [Reg],
}

/// (code hash, the saved container and the program's name, what is overridden).
const TABLE: &[(u64, &str, Rules)] = include!("by_hash/rules.rs");

/// The key of the program in `c`: see the module notes. None without a `DXIL` part.
fn key(c: &Container) -> Option<u64> {
    let code = c.part(FourCC::DXIL)?.data;
    let hash = blake3::hash(code);
    let mut first = [0u8; 8];
    first.copy_from_slice(&hash.as_bytes()[..8]);
    Some(u64::from_be_bytes(first))
}

/// The rules of the program in `c`.
pub(super) fn rules(c: &Container) -> Rules {
    let Some(key) = key(c) else {
        return Rules::default();
    };
    let Some(row) = TABLE.iter().find(|row| row.0 == key) else {
        return Rules::default();
    };
    row.2
}

thread_local! {
    /// The rules of the program being emitted on this thread ([`enter`]).
    static CURRENT: std::cell::Cell<Rules> =
        const { std::cell::Cell::new(Rules { swizzle_exec: false, unread: &[] }) };
}

/// Restores the rules that held before [`enter`] when dropped.
pub(super) struct Entered(Rules);

impl Drop for Entered {
    fn drop(&mut self) {
        CURRENT.set(self.0);
    }
}

/// Makes `rules` the current ones on this thread until the result is dropped: the lowering
/// reads them ([`current`]) for every form of the program it tries.
pub(super) fn enter(rules: Rules) -> Entered {
    Entered(CURRENT.replace(rules))
}

/// The rules of the program being emitted on this thread; none outside [`enter`].
pub(super) fn current() -> Rules {
    CURRENT.get()
}

thread_local! {
    /// The hash of the program being emitted on this thread ([`enter_hash`]).
    static HASH: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Restores the hash that held before [`enter_hash`] when dropped.
pub(super) struct EnteredHash(u64);

impl Drop for EnteredHash {
    fn drop(&mut self) {
        HASH.set(self.0);
    }
}

/// Makes `hash` ([`hash`]) the current program's on this thread until the result is dropped.
pub(super) fn enter_hash(hash: u64) -> EnteredHash {
    EnteredHash(HASH.replace(hash))
}

/// The hash of the program being emitted on this thread; 0 outside [`enter_hash`].
pub(super) fn current_hash() -> u64 {
    HASH.get()
}

/// What is done differently for a program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Rule {
    /// A console wave64 compute program whose thread group is one console wave, on a host of
    /// 32-lane waves: the program as it is, with the per-lane branches around its cross-lane
    /// code taken by the whole console wave (`widen` in the parent module) and the two host
    /// waves exchanging through group memory – before the forms that leave skips out and
    /// before any approximate form. For a program whose wave is its unit of work (a tile, a probe):
    /// each half-wave on its own would compute half-tile results.
    WaveWide,
    /// A console wave64 compute program on a host of 32-lane waves: before any other form
    /// for such a host, the program as the console runs it with every thread carrying two
    /// console lanes (`lane_pairs` in the parent module). A host wave then is a whole console
    /// wave and gives the wave-wide values itself: no group barrier, no group memory but the
    /// dword the host waves count themselves with. The entry's comment names the wave-wide
    /// values and why each half-wave's own would be wrong.
    LanePairs,
    /// A console wave64 compute program whose thread group is one console wave, on a host of
    /// 32-lane waves: before any approximate form, the program as the console runs it. The
    /// per-lane branches around its wave-wide values are taken by the whole console wave
    /// (`widen` in the parent module, on the program with every skip left in), and the two
    /// host waves exchange those values through group memory. The entry's comment names the
    /// wave-wide values and why each half-wave's own would be wrong.
    ///
    /// Unlike [`Rule::WaveWide`] it is tried after the exact forms, with the resources
    /// (waterfall proofs) tracked on the per-lane form of the program and with the lowering's
    /// rules for console branches (`lower::with_console_branches`: lane loops kept whole in
    /// their regions, values made of scalars read without an exchange).
    ConsoleBranches,
    /// A console wave64 compute program whose thread group is one console wave, on a host of
    /// 32-lane waves: the program as it is, with the per-lane branches around its cross-lane
    /// code taken by the whole console wave (`widen` in the parent module) and the two host
    /// waves exchanging through group memory – before the forms that leave skips out and
    /// before any approximate form – and its first-lane reads of values made of scalars alone
    /// given as what each thread's scalars make (`lower::with_made`, `made`), with no
    /// exchange. For a program whose wave is its unit of work: each half-wave on its own would
    /// compute half-wave results.
    ///
    /// Not `emit`'s own wave-wide form, which starts from the program with its skips left
    /// out: there a wave with no lane in EXEC walks into loops the console never enters with
    /// EXEC empty, and a loop left by a VCC test (`s_cbranch_vccz` back while no lane's compare
    /// holds) never ends, since no lane's compare can hold. It runs to the iteration limit
    /// with every group barrier inside it, which is what stood on the card in four runs
    /// (`ptfx_CS_lightAtlas_Sprite`, 0x3898..0x612c, entered with the skip at 0x377c gone).
    WaveWideMade,
    /// A console wave64 compute program on a host of 32-lane waves whose only wave-wide values
    /// are the allocation idiom's (`lower::wave_local` proves it, or the rule does nothing):
    /// before any other form, each host wave as a wave of its own (`lower::with_local_waves`).
    /// Each host wave counts its own lanes and reserves its own slots with its own atomic add:
    /// no group barrier and no group memory but the dword the host waves count themselves with.
    /// For a program whose first form translates, with the two host waves exchanging lane masks
    /// and the reservation's base through group memory, and loses one host wave's slots on a
    /// host: the entry's comment says what was seen.
    LocalWaves,
}

const WHOLE: &[(u64, Rule)] = include!("by_hash/whole.rs");

/// Programs whose LDS reads stay inside the group's memory in the lanes outside EXEC
/// (`lower::with_idle_lds_reads`). Each of them runs on a host of 32-lane waves in a form that
/// leaves skips or early-outs out, so that every lane walks to the group barriers its LDS
/// accesses need; the lanes the console keeps out of a region then stand at its `ds_read`s
/// with whatever their address registers last held (the places of each program with its
/// entries).
// The same holds for every program that reads LDS under a guard; the rule is by hash only so
// that the other programs' translations stay as they are.
const IDLE_LDS_READS: &[u64] = include!("by_hash/idle_lds_reads.rs");

/// Whether the program in `c` is one of [`IDLE_LDS_READS`].
pub(super) fn idle_lds_reads(c: &Container) -> bool {
    idle_lds_reads_of(hash(c))
}

fn idle_lds_reads_of(h: u64) -> bool {
    IDLE_LDS_READS.contains(&h)
}

/// Programs that are one console wave per group and keep wave-uniform data in VGPRs: the
/// lowering asks [`super::alike`] what every lane of the console wave holds alike and which
/// blocks the wave reaches together, instead of the plainer `lower::lane_uniform` and
/// `lower::all_lane_blocks`. A first-lane read of a value alike in every lane is then the
/// lane's own value (no exchange), and a branch on such values is one the wave takes
/// together (the two host waves can meet behind it).
const ALIKE: &[u64] = include!("by_hash/alike.rs");

/// Programs whose LDS is read and written in one lane-branch region that only lanes of one
/// half of the console wave enter (`lower::lds_meetings` with the lane's number): one host wave
/// holds all of them, and the halves meet before and after the region.
const HALF_WAVE_LDS: &[u64] = include!("by_hash/half_wave_lds.rs");

/// Programs whose lane reads (`v_readlane_b32` at a lane of the other host wave, in a block
/// every lane runs) that stand together in one block share their two group barriers, one LDS
/// dword each (`Lower::lane_reads`).
const BATCHED_LANE_READS: &[u64] = include!("by_hash/batched_lane_reads.rs");

/// Programs that load a 4-dword buffer view from their table only to read its record count
/// (dword 2) as a number, and use the view for nothing else (`Lower::descriptor_data`): the
/// count is the host view's size over the stride of the program's used-resource entry, as for
/// a view an instruction uses.
const COUNTED_VIEWS: &[u64] = include!("by_hash/counted_views.rs");

/// Programs whose immediate sampler is one of two constants by the branch the wave took
/// (`Lower::chosen_samplers`): each constant gets a static sampler of its own, the sample is made
/// with each at the same place and coordinates, and each channel is taken from the sample of the
/// edge the wave came into the join by. The host has no sampler handle that control flow picks
/// (neither a phi nor a select of handles), so the program does not translate otherwise. What
/// the console code does, and the places of each program: with the entries.
const CHOSEN_SAMPLERS: &[u64] = include!("by_hash/chosen_samplers.rs");

/// Programs of several console waves per group, on a host of 32-lane waves, whose LDS needs no
/// barrier beyond the console's own when each host wave runs as a wave of its own (local waves,
/// `lower::with_local_waves`): between two of the console's `s_barrier`s, every LDS dword that
/// one lane writes and another lane reads is touched only by atomics, or by one lane alone. The
/// two host waves of a console wave then keep every order the program relies on without the
/// group barriers a console wave split in two otherwise gets before its LDS accesses
/// (`lower::lds_meetings`), and the wave-wide values are the allocation idiom's, whose
/// reservation may be an atomic add on a counter in LDS (`lower::wave_local`), shared by the
/// whole group as a buffer counter is by every group. These programs' local waves reserve no
/// exchange dwords. (The host waves' own count, `wave_base`, keeps its barrier in the prologue.)
///
/// The number is the LDS the program's own arrays take, in dwords (the console allocates in
/// 512-byte steps): the dword the host waves count themselves with (`wave_base`) goes after it,
/// inside the 32 KiB a host group may have. Every form of the program gets its LDS cut to that
/// number, so the program must not reach past it: say in the entry what bounds its addresses.
const OWN_BARRIERS: &[(u64, u32)] = include!("by_hash/own_barriers.rs");

/// Pixel programs whose unordered views are all rasterizer ordered on the console (its
/// primitive-ordered section, which waits for the earlier overlapping waves before it reads
/// and writes them): every UAV handle of the program is declared rasterizer ordered
/// (`Shader::heap_handle`). What in the console code shows which views the section orders:
/// with the entries.
const ORDERED_VIEWS: &[u64] = include!("by_hash/ordered_views.rs");

/// Compute programs whose LDS atomic adds (`ds_add_u32`, `ds_add_rtn_u32`) are emitted as a
/// compare-exchange loop on the dword (`lower::Lower::lds_exchanged_add`) instead of an
/// `atomicrmw add`: the same value stored, the same old value returned, for a host driver that
/// refuses the pipeline of the program with the atomic add. What the program adds and what
/// the driver refuses: with the entries.
const EXCHANGED_ADDS: &[u64] = include!("by_hash/exchanged_adds.rs");

/// Programs whose scalar buffer reads (`s_buffer_load_dword*`) of a table's SRV at an offset
/// the code computes must stop at the title's view (`Lower::smem`): each such entry is taken
/// as a slot alone (`HostShader::slot_views`), so the host binds a raw view with the title's
/// bounds and D3D12 gives zero past it, as the console's range check does. Elsewhere the
/// entry may be served from the whole-heap view (`BYTES_IN_HEAP`), which keeps the view's
/// start but not its end. What the program reads past its view: with the entries.
const BOUNDED_SCALAR_READS: &[u64] = include!("by_hash/bounded_scalar_reads.rs");

/// Programs whose samples of the console's 2D array dimension read a cube array: the code works
/// out a face (`v_cubeid`) and adds 8 times the slice, and the title binds a cube array view
/// (`lower`, `array_kind`). Read as a 2D array, the sample gets nothing (black).
/// What each reads: with the entries.
const CUBE_ARRAYS: &[u64] = include!("by_hash/cube_arrays.rs");

/// `LARP_CUBE_ARRAYS=0` leaves [`CUBE_ARRAYS`] out (those reads come back black, as before).
/// The key of each listed program takes it ([`rules_for`]); no other program reads it.
fn cube_arrays_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| on_unless_off("LARP_CUBE_ARRAYS"))
}

/// Compute programs whose groups are one wave and whose lanes hand each other values through
/// group memory with no barrier: on the console the lanes go in step, so a write stands before
/// the read behind it. The host's compiler may move such a read ahead of the write. `lower`
/// (`inst`) puts a group memory fence before each access; no lane waits for another there, so
/// it may stand under a branch.
const GROUP_FENCES: &[u64] = include!("by_hash/group_fences.rs");

/// `LARP_GROUP_FENCES=0` leaves [`GROUP_FENCES`] out, and the waits `lower` puts behind a branch
/// that writes group memory (`one_wave_meetings`).
pub(super) fn group_fences_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| on_unless_off("LARP_GROUP_FENCES"))
}

/// `LARP_EVEN_WAITS=0`: a wave that jumps over waits of its group stays short of them
/// (`Module::even_waits`).
pub(super) fn even_waits_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| on_unless_off("LARP_EVEN_WAITS"))
}

/// Optimization profile selected for a single program by hash (`PROFILES` or
/// `LARP_SHADER_PROFILES`), trading cross-block CSE, hoisting, and
/// rematerialization against Wave32 register pressure and occupancy.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub(crate) enum OptProfile {
    #[default]
    Auto,
    Standard,
    Balanced,
    Aggressive,
    NoFixed,
    NoHoist,
    RematOnly,
    BalancedRemat,
    BalancedSinkRemat,
    AggressiveRemat,
    AggressiveSinkRemat,
    NoHoistRemat,
    NoFixedRemat,
    WideLoads,
    BalancedWide,
    BalancedRematWide,
    BalancedSinkRematWide,
    NoHoistWide,
    AggressiveSinkRematWide,
    LoopOnlyDesc,
    LoopOnlyDescWide,
}

impl OptProfile {
    fn tag(self) -> u64 {
        match self {
            Self::Auto => 0,
            Self::Standard => 1,
            Self::Balanced => 2,
            Self::Aggressive => 3,
            Self::NoFixed => 4,
            Self::NoHoist => 5,
            Self::RematOnly => 6,
            Self::BalancedRemat => 7,
            Self::BalancedSinkRemat => 8,
            Self::AggressiveRemat => 9,
            Self::AggressiveSinkRemat => 10,
            Self::NoHoistRemat => 11,
            Self::NoFixedRemat => 12,
            Self::WideLoads => 13,
            Self::BalancedWide => 14,
            Self::BalancedRematWide => 15,
            Self::BalancedSinkRematWide => 16,
            Self::NoHoistWide => 17,
            Self::AggressiveSinkRematWide => 18,
            Self::LoopOnlyDesc => 19,
            Self::LoopOnlyDescWide => 20,
        }
    }

    fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" | "default" => Some(Self::Auto),
            "standard" | "std" | "baseline" => Some(Self::Standard),
            "balanced" | "bal" => Some(Self::Balanced),
            "aggressive" | "agg" => Some(Self::Aggressive),
            "nofixed" | "no_fixed" => Some(Self::NoFixed),
            "nohoist" | "no_hoist" => Some(Self::NoHoist),
            "rematonly" | "remat_only" | "remat" => Some(Self::RematOnly),
            "balancedremat" | "balanced_remat" | "balremat" => Some(Self::BalancedRemat),
            "balancedsinkremat" | "balanced_sink_remat" | "balsink" => {
                Some(Self::BalancedSinkRemat)
            }
            "aggressiveremat" | "aggressive_remat" | "aggremat" => Some(Self::AggressiveRemat),
            "aggressivesinkremat" | "aggressive_sink_remat" | "aggsink" => {
                Some(Self::AggressiveSinkRemat)
            }
            "nohoistremat" | "nohoist_remat" | "no_hoist_remat" => Some(Self::NoHoistRemat),
            "nofixedremat" | "nofixed_remat" | "no_fixed_remat" => Some(Self::NoFixedRemat),
            "wideloads" | "wide_loads" | "load4" => Some(Self::WideLoads),
            "balancedwide" | "balanced_wide" => Some(Self::BalancedWide),
            "balancedrematwide" | "balanced_remat_wide" => Some(Self::BalancedRematWide),
            "balancedsinkrematwide" | "balanced_sink_remat_wide" => {
                Some(Self::BalancedSinkRematWide)
            }
            "nohoistwide" | "no_hoist_wide" => Some(Self::NoHoistWide),
            "aggressivesinkrematwide" | "aggressive_sink_remat_wide" => {
                Some(Self::AggressiveSinkRematWide)
            }
            "looponlydesc" | "loop_only_desc" => Some(Self::LoopOnlyDesc),
            "looponlydescwide" | "loop_only_desc_wide" => Some(Self::LoopOnlyDescWide),
            _ => None,
        }
    }

    pub(crate) fn allows_dom_loads(self) -> bool {
        !matches!(
            self,
            Self::Balanced
                | Self::BalancedRemat
                | Self::BalancedSinkRemat
                | Self::BalancedWide
                | Self::BalancedRematWide
                | Self::BalancedSinkRematWide
                | Self::Aggressive
                | Self::AggressiveRemat
                | Self::AggressiveSinkRemat
                | Self::AggressiveSinkRematWide
                | Self::NoFixed
                | Self::NoFixedRemat
        )
    }

    pub(crate) fn allows_fixed(self) -> bool {
        !matches!(self, Self::NoFixed | Self::NoFixedRemat)
    }

    pub(crate) fn allows_hoist_heap(self) -> bool {
        matches!(
            self,
            Self::Auto
                | Self::Standard
                | Self::RematOnly
                | Self::WideLoads
                | Self::LoopOnlyDesc
                | Self::LoopOnlyDescWide
        )
    }

    pub(crate) fn allows_licm(self) -> bool {
        !matches!(
            self,
            Self::Aggressive
                | Self::AggressiveRemat
                | Self::AggressiveSinkRemat
                | Self::AggressiveSinkRematWide
                | Self::NoHoist
                | Self::NoHoistWide
                | Self::NoHoistRemat
        )
    }

    pub(crate) fn allows_place_descriptors(self) -> bool {
        !matches!(
            self,
            Self::Aggressive
                | Self::AggressiveRemat
                | Self::AggressiveSinkRemat
                | Self::AggressiveSinkRematWide
                | Self::NoFixed
                | Self::NoFixedRemat
                | Self::NoHoist
                | Self::NoHoistWide
                | Self::NoHoistRemat
        )
    }

    pub(crate) fn wants_remat(self) -> bool {
        matches!(
            self,
            Self::RematOnly
                | Self::BalancedRemat
                | Self::BalancedSinkRemat
                | Self::AggressiveRemat
                | Self::AggressiveSinkRemat
                | Self::NoHoistRemat
                | Self::NoFixedRemat
                | Self::BalancedRematWide
                | Self::BalancedSinkRematWide
                | Self::AggressiveSinkRematWide
        )
    }
}

const PROFILES: &[(u64, OptProfile)] = include!("by_hash/profiles.rs");

struct EnvProfiles {
    map: std::collections::HashMap<u64, OptProfile>,
    wildcard: Option<OptProfile>,
}

fn env_profiles() -> &'static EnvProfiles {
    static ENV: std::sync::OnceLock<EnvProfiles> = std::sync::OnceLock::new();
    ENV.get_or_init(|| {
        let mut map = std::collections::HashMap::new();
        let mut wildcard = None;
        if let Ok(val) = std::env::var("LARP_SHADER_PROFILES") {
            for token in val.split([',', ';', '\n']) {
                let token = token.split('#').next().unwrap_or("").trim();
                let Some((lhs, rhs)) = token.split_once('=') else { continue };
                let Some(prof) = OptProfile::parse(rhs) else { continue };
                let key = lhs.trim();
                if key == "*" {
                    wildcard = Some(prof);
                } else {
                    let hex = key
                        .strip_prefix("0x")
                        .or_else(|| key.strip_prefix("0X"))
                        .unwrap_or(key);
                    if let Ok(h) = u64::from_str_radix(hex, 16) {
                        map.insert(h, prof);
                    }
                }
            }
        }
        EnvProfiles { map, wildcard }
    })
}

/// Per-shader `PROFILES` tag for a 16-hex shader hash, or `None` when the
/// shader uses `OptProfile::Auto`. Used by `larp-gpu` pipeline keys so adding
/// or updating an entry in `by_hash/profiles.rs` invalidates ONLY pipelines
/// referencing that shader hash.
pub fn per_shader_profile_tag(hash_hex: &str) -> Option<u64> {
    let h = u64::from_str_radix(hash_hex, 16).ok()?;
    let p = opt_profile_of(h);
    (p != OptProfile::Auto).then_some(p.tag())
}

pub(crate) fn opt_profile_of(h: u64) -> OptProfile {
    let env = env_profiles();
    if let Some(&p) = env.map.get(&h) {
        return p;
    }
    if let Some(p) = env.wildcard {
        return p;
    }
    PROFILES
        .iter()
        .find(|&&(id, _)| id == h)
        .map_or(OptProfile::Auto, |&(_, p)| p)
}

pub(crate) fn current_opt_profile() -> OptProfile {
    opt_profile_of(current_hash())
}

/// Programs whose `v_mul_legacy_f32` keeps `0 x anything = 0` for every factor. Elsewhere the
/// product is a plain one unless a factor plainly may be infinite, which a texture's sample is
/// not taken to be (`Module::may_be_non_finite`).
const SOUND_MULS: &[u64] = include!("by_hash/sound_muls.rs");

/// `LARP_SOUND_MULS=0` leaves [`SOUND_MULS`] out.
fn sound_muls_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| on_unless_off("LARP_SOUND_MULS"))
}

/// Four cull compute programs whose writes/atomics into view dword `1480` must
/// stay at or above `16 MiB` (`LARP_CULL_FLOOR`, on; `=0` disables).
const CULL_FLOORED: [u64; 4] = [
    0x17af_15c4_015c_b4b6,
    0x5567_9a05_4764_9d0b,
    0x89d0_8e56_1897_d4e5,
    0xfdd5_6d97_a806_bcca,
];

pub(super) const CULL_VIEW_DWORD: u32 = 1480;
pub(super) const CULL_FLOOR: u32 = 16 << 20;

fn cull_floor_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| on_unless_off("LARP_CULL_FLOOR"))
}

fn cull_floor_of(h: u64) -> bool {
    CULL_FLOORED.contains(&h) && cull_floor_on()
}

/// Lamp shadow mask compute shaders that need per-access group-memory fences
/// (`LARP_LAMP_SHADOW_FENCE`, on; `=0` disables for these three hashes even
/// when `LARP_GROUP_FENCES=1`).
const LAMP_SHADOWS: [u64; 3] = [0x5cf0_0dc3_9042_edaf, 0x208e_39fa_fbdf_639d, 0x4760_8b6c_1315_2cd1];

fn lamp_shadow_fence_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| on_unless_off("LARP_LAMP_SHADOW_FENCE"))
}

/// Wave32 compute programs where the two host halves must synchronize at a
/// specific instruction offset (`LARP_HALVES_MEET`, on; `=0` disables).
const HALVES_MEET: [(u64, &[usize]); 2] = [
    (0x038b_dace_6570_bb21, &[0x20d4]),
    (0x508b_d37c_5156_bbe2, &[0x20d4]),
];

fn halves_meet_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| on_unless_off("LARP_HALVES_MEET"))
}

fn halves_meet_of(h: u64) -> &'static [usize] {
    HALVES_MEET
        .iter()
        .find(|e| e.0 == h && super::host_uses_wave32() && halves_meet_on())
        .map_or(&[], |e| e.1)
}

/// Whether `switch` is anything but a plain no.
fn on_unless_off(switch: &str) -> bool {
    std::env::var(switch)
        .map_or(true, |v| !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
}

/// `CS_DistanceWindowEmissivesCulling`, which parts the lit windows of far buildings in two lists
/// with four samples of the depth pyramid. Far away that test can drop a whole facade in plain
/// sight, and takes it back a frame later. `lower` (`write_f`) puts the far plane in place of
/// the two depths it compares with, on both paths, so the two lists stay apart; the frustum, the
/// places on the screen and the depth test of the draw stay as they are.
const WINDOW_CULL: u64 = 0xa1f6cdf8874960a9;
const WINDOW_CULL_DEPTHS: [usize; 2] = [0xd00, 0xe74];

/// `LARP_WINDOW_FAR=0` keeps the title's own test.
fn window_far_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| on_unless_off("LARP_WINDOW_FAR"))
}

/// `CS_TemporalResolve2_Water`. Its centre and all its depth-guided neighbours leave a texel out
/// whose ray number has bit 29 set (no ray was sent there; the light of such a texel is never
/// written). The ten taps of its two fallback searches ask no such thing and could take what an
/// earlier frame, or another texture, left there: patches of water that flash. These are the
/// byte offsets of the ten in this exact program. Adapted from other GPL-3.0-or-later builds.
const WATER_RESOLVE: u64 = 0x9a33a94e28209a2f;
const WATER_FALLBACK_LOADS: [usize; 10] = [
    0x12244, 0x12294, 0x122d0, 0x12314, 0x1236c, //
    0x1246c, 0x124bc, 0x124f8, 0x1253c, 0x12594,
];
/// Its views (root table slot, dword in the table), as `Lower::table_place` gives them.
const WATER_RADIANCE: (u8, u32) = (1, 13 * 8);
const WATER_RAY_ID: (u8, u32) = (1, 6 * 8);
/// The bit of a ray's number that says no ray was sent.
pub(super) const WATER_NO_RAY: u32 = 1 << 29;

/// `LARP_WATER_RAY_CHECK=0` keeps the ten taps as the title has them.
fn water_ray_check_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| on_unless_off("LARP_WATER_RAY_CHECK"))
}

/// Whether the load at `offset` of the current program is one of [`WATER_FALLBACK_LOADS`].
pub(super) fn water_fallback_load(offset: usize) -> bool {
    current_lowering().water_ray_check && WATER_FALLBACK_LOADS.contains(&offset)
}

/// Whether the texture at `place` holds the ray numbers of [`WATER_RESOLVE`] (integers).
pub(super) fn water_ray_ids(place: Option<(u8, u32)>) -> bool {
    current_lowering().water_ray_check && place == Some(WATER_RAY_ID)
}

/// Where the ray numbers that go with the light at `radiance` lie: only if the same table
/// (`user_data`) is one the program already reads them from.
pub(super) fn water_ray_view(
    radiance: Option<(u8, u32)>,
    user_data: u8,
    used: &[crate::UsedResource],
) -> Option<u32> {
    (radiance == Some(WATER_RADIANCE)
        && used.iter().any(|u| {
            u.root == crate::RootType::Table
                && u.kind == crate::ResourceType::Srv
                && u.user_data == user_data
                && (u.slot, u.table_offset_dwords) == WATER_RAY_ID
                && u.dwords == 8
        }))
    .then_some(WATER_RAY_ID.1)
}

/// Whether the float result at `offset` of the current program is one of [`WINDOW_CULL_DEPTHS`].
pub(super) fn window_cull_depth(offset: usize) -> bool {
    WINDOW_CULL_DEPTHS.contains(&offset) && current_lowering().window_far
}

/// Programs behind traced reflections that read a texel's ray and colour
/// without checking bit 29 (`NOT_TRACED`, marking a ray skipped by the ray
/// budget) at one compare. Counting such a ray as none prevents sampling stale
/// or unrelated colours in mirrors and wet roads.
const UNTRACED_RAYS: &[(u64, usize)] = &[
    (0x5bd8_c98d_531f_1ffb, 0x1170),
    (0xc2e7_9432_ea3a_a5fe, 0x34cc),
    (0xb1ef_93ea_4cf2_4e66, 0x1328),
    (0xc6e2_5bcb_f786_246b, 0x369c),
    (0xefa0_8e9c_39dd_660b, 0x1394),
    (0xa1e3_9804_6e06_4c21, 0x0398),
    (0x70b2_05a9_bd63_b9f0, 0x1254),
    (0xcdaa_46da_629c_a631, 0x0268),
    (0x441c_0b39_40dd_fa2d, 0x03cc),
    (0x1069_ceb5_74bc_92ca, 0x03d4),
    (0x3499_2f2b_65a7_89a5, 0x0350),
];

/// Bit 29 marks a ray skipped by the ray budget (no-ray all-ones has it set too).
pub(super) const NOT_TRACED: u32 = 1 << 29;

/// `LARP_UNTRACED_RAYS`: on unless `0`, which leaves [`UNTRACED_RAYS`] out.
fn untraced_rays_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_UNTRACED_RAYS").ok().as_deref().map(str::trim) != Some("0"))
}

/// The lowering details switched on for one program. The default switches nothing on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Lowering {
    /// [`ALIKE`].
    pub alike: bool,
    /// [`HALF_WAVE_LDS`].
    pub halves: bool,
    /// [`BATCHED_LANE_READS`].
    pub batch: bool,
    /// [`COUNTED_VIEWS`].
    pub counted: bool,
    /// [`CHOSEN_SAMPLERS`].
    pub chosen_samplers: bool,
    /// [`OWN_BARRIERS`]: the dwords of LDS the program's own arrays take.
    pub own_barriers: Option<u32>,
    /// [`ORDERED_VIEWS`].
    pub ordered_views: bool,
    /// [`EXCHANGED_ADDS`].
    pub exchanged_adds: bool,
    /// [`BOUNDED_SCALAR_READS`].
    pub bounded_scalar_reads: bool,
    /// [`CUBE_ARRAYS`].
    pub cube_arrays: bool,
    /// [`WINDOW_CULL`].
    pub window_far: bool,
    /// [`WATER_RESOLVE`].
    pub water_ray_check: bool,
    /// [`GROUP_FENCES`].
    pub group_fences: bool,
    /// [`SOUND_MULS`].
    pub sound_muls: bool,
    /// [`CULL_FLOORED`].
    pub cull_floor: bool,
    /// [`HALVES_MEET`].
    pub halves_meet: &'static [usize],
    /// [`UNTRACED_RAYS`].
    pub untraced_ray: Option<usize>,
    /// Table view containing a scalar unsigned UAV: user-data index and table dword.
    pub uint_buffer: Option<(u8, u32)>,
}

/// The lowering details of the program in `c`.
pub(super) fn lowering(c: &Container) -> Lowering {
    lowering_of(hash(c))
}

fn lowering_of(h: u64) -> Lowering {
    Lowering {
        alike: ALIKE.contains(&h),
        halves: HALF_WAVE_LDS.contains(&h),
        batch: BATCHED_LANE_READS.contains(&h),
        counted: COUNTED_VIEWS.contains(&h),
        chosen_samplers: CHOSEN_SAMPLERS.contains(&h),
        own_barriers: OWN_BARRIERS.iter().find(|e| e.0 == h).map(|e| e.1),
        ordered_views: ORDERED_VIEWS.contains(&h),
        exchanged_adds: EXCHANGED_ADDS.contains(&h),
        bounded_scalar_reads: BOUNDED_SCALAR_READS.contains(&h),
        cube_arrays: CUBE_ARRAYS.contains(&h) && cube_arrays_on(),
        window_far: h == WINDOW_CULL && window_far_on(),
        water_ray_check: h == WATER_RESOLVE && water_ray_check_on(),
        group_fences: GROUP_FENCES.contains(&h)
            && group_fences_on()
            && (!LAMP_SHADOWS.contains(&h) || lamp_shadow_fence_on()),
        sound_muls: SOUND_MULS.contains(&h) && sound_muls_on(),
        cull_floor: cull_floor_of(h),
        halves_meet: halves_meet_of(h),
        untraced_ray: UNTRACED_RAYS
            .iter()
            .find(|e| e.0 == h && untraced_rays_on())
            .map(|e| e.1),
        // The shadow and raster classifiers access packed tile flags through R32_UINT.
        // Off by default (LARP_CLASSIFIER_UINT=1 turns it back on): with it on the
        // tiled shadows broke on the RTX 5060 (the scene lost most of its shadows).
        uint_buffer: (classifier_uint()
            && matches!(h, 0x9991e29feaa26e3e | 0x67353810417f6c19 | 0x4e9b58cc637d9272))
            .then_some((4, 480)),
    }
}

/// Whether the classifiers' packed tile flags are typed R32_UINT
/// (`LARP_CLASSIFIER_UINT`): off unless asked, see [`lowering_of`].
fn classifier_uint() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("LARP_CLASSIFIER_UINT").is_some())
}

thread_local! {
    /// The lowering details of the program being emitted on this thread ([`enter_lowering`]).
    static LOWERING: std::cell::Cell<Lowering> =
        const { std::cell::Cell::new(Lowering {
            alike: false,
            halves: false,
            batch: false,
            counted: false,
            chosen_samplers: false,
            own_barriers: None,
            ordered_views: false,
            exchanged_adds: false,
            bounded_scalar_reads: false,
            cube_arrays: false,
            window_far: false,
            water_ray_check: false,
            group_fences: false,
            sound_muls: false,
            cull_floor: false,
            halves_meet: &[],
            untraced_ray: None,
            uint_buffer: None,
        }) };
}

/// Restores the details that held before [`enter_lowering`] when dropped.
pub(super) struct EnteredLowering(Lowering);

impl Drop for EnteredLowering {
    fn drop(&mut self) {
        LOWERING.set(self.0);
    }
}

/// Makes `l` the current details on this thread until the result is dropped: the lowering
/// reads them ([`current_lowering`]) for every form of the program it tries.
pub(super) fn enter_lowering(l: Lowering) -> EnteredLowering {
    EnteredLowering(LOWERING.replace(l))
}

/// The lowering details of the program being emitted on this thread; none outside
/// [`enter_lowering`].
pub(super) fn current_lowering() -> Lowering {
    LOWERING.get()
}

/// Programs whose stripped forms (`ir::without_early_outs`, `ir::without_skips`, alone or under
/// the wave-wide branches) keep each `s_cbranch_execz` they leave out as a mark, and keep a wave
/// that has no lane left there from what the console does not run behind it (`ir::gone_on`,
/// `lower::Lower::gone`): at an early-out it ends; behind a skip it loads and stores nothing and
/// leaves every loop at its next test. What in the console code asks for it: with the entries.
///
/// Keyed by hash so that no other program reaches the code: CS_ClusterLightsWorldSpace
/// (d3e5b737ea7cc150), whose APPROXIMATE local-waves form also leaves early-outs out, chose
/// another form with it and stays as it was.
pub(super) const STRIPPED_GONE: &[u64] = include!("by_hash/stripped_gone.rs");

/// Programs of [`STRIPPED_GONE`] whose stripped forms also leave out the cautious half of the
/// stall guard (`ir::loops_open`): the tiled shadow programs, which keep skips to it and fall
/// to the approximate local-waves form with them (5 each in the first three). Their marks already end every loop
/// of a region for a wave with no lane left. Keyed by hash so that the water program the guard
/// was written for (CS_TransmissionVolumetrics_Tiled, dark 8 x 8 slabs without it) keeps it.
pub(super) const LOOPS_OPEN: &[u64] = &[
    0xd7db57731ada919b, // CS_ShadowRenderTiledCascadesAlphaPPPC
    0xb4b0427232707598, // CS_ShadowRenderTiledMiscHairPPPC
    0xabd7a22106898c66, // CS_ShadowRenderTiledMiscHairAlphaPPPC
    0xf133e35efed2a48a, // CS_ShadowRenderTiledCascadesAlphaCBPPPC
    0x20b78ee12ecdb57d, // CS_ShadowRenderTiledCascadesCBPPPC
    0xce79e9eba7ae0348, // CS_ShadowRenderTiledCascadesPPPC
    0xfa0bd10a35bfef3c, // CS_ShadowRenderTiledMiscAlphaPPPC
    0x922e1d0ee1e19a85, // CS_ShadowRenderTiledCascadesAlphaCB
    0xbe6ce5d849d51127, // CS_ShadowRenderTiledCascadesCB
];

/// Whether the program in `c` is one of [`LOOPS_OPEN`].
pub(super) fn loops_open(c: &Container) -> bool {
    LOOPS_OPEN.contains(&hash(c))
}

/// Whether the program in `c` is one of [`STRIPPED_GONE`].
pub(super) fn stripped_gone(c: &Container) -> bool {
    stripped_gone_of(hash(c))
}

fn stripped_gone_of(h: u64) -> bool {
    STRIPPED_GONE.contains(&h)
}

/// The hash `c` is known by, as a number (its 16 hex digits).
pub(super) fn hash(c: &Container) -> u64 {
    let h = blake3::hash(c.raw);
    u64::from_be_bytes(h.as_bytes()[..8].try_into().expect("8 bytes"))
}

/// The rule for the program in `c`, if it has one.
pub(super) fn rule(c: &Container) -> Option<Rule> {
    rule_of(hash(c))
}

fn rule_of(h: u64) -> Option<Rule> {
    WHOLE.iter().find(|e| e.0 == h).map(|e| e.1)
}

/// Mesh programs whose threads each take several of the console's lanes (`bitcode/weave.rs`),
/// and how many: an NVIDIA card runs the 128 threads of a group as four rounds of 32, each
/// waiting for its own reads, and with four lanes in a thread those reads go out together.
/// Programs with much behind branches lose by it, so only those measured to gain are named.
const LANES: &[(u64, u8)] = include!("by_hash/lanes.rs");

/// Whether `LARP_SHADER_MESH_PACK_EXT=1` opts into extended RTX 20+ / RDNA2+
/// mesh lane weaving and packed mesh/pixel halves (default `0`).
pub(super) fn mesh_pack_ext_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("LARP_SHADER_MESH_PACK_EXT").is_ok_and(|v| {
            matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true" | "yes")
        })
    })
}

/// The lanes a thread of mesh program `h` takes on this host ([`LANES`], on NVIDIA cards only,
/// or also on RDNA2+ hosts when `LARP_SHADER_MESH_PACK_EXT=1`);
/// one with `LARP_MESH_LANES=0`, and with 2 or 4 there so many for every mesh program on any
/// card (to measure). Part of a kept translation's key ([`rules_for`]).
pub(super) fn lanes_in_one(h: u64) -> usize {
    static ASKED: std::sync::OnceLock<Option<usize>> = std::sync::OnceLock::new();
    let asked = *ASKED.get_or_init(|| match std::env::var("LARP_MESH_LANES").as_deref().map(str::trim) {
        Ok("0") => Some(1),
        Ok("2") => Some(2),
        Ok("4") => Some(4),
        _ => None,
    });
    if let Some(n) = asked {
        return n;
    }
    if !super::host_nvidia() && !mesh_pack_ext_on() {
        return 1;
    }
    LANES.iter().find(|e| e.0 == h).map_or(1, |e| usize::from(e.1))
}

/// Mesh and pixel programs whose pipelines run both as their packed variants
/// ([`super::translate_packed`]): (mesh, pixel).
const PACKED: &[(u64, u64)] = include!("by_hash/packed.rs");

/// Whether the pipeline of these two programs runs their packed variants on this host
/// (all compatible mesh+pixel pairs on NVIDIA cards, or RDNA2+ hosts when
/// `LARP_SHADER_MESH_PACK_EXT=1`): `LARP_PACK_HALVES=0` disables, `listed` restricts to
/// [`PACKED`], and `1` enables on any card.
pub fn packs_halves(mesh: u64, pixel: u64) -> bool {
    #[derive(Clone, Copy)]
    enum Mode {
        Off,
        All,
        Listed,
        Default,
    }
    static ASKED: std::sync::OnceLock<Mode> = std::sync::OnceLock::new();
    match *ASKED.get_or_init(|| match std::env::var("LARP_PACK_HALVES").as_deref().map(str::trim) {
        Ok("0") => Mode::Off,
        Ok("1") => Mode::All,
        Ok("listed") => Mode::Listed,
        _ => Mode::Default,
    }) {
        Mode::Off => false,
        Mode::All => true,
        Mode::Listed => (super::host_nvidia() || mesh_pack_ext_on()) && PACKED.contains(&(mesh, pixel)),
        Mode::Default => super::host_nvidia() || mesh_pack_ext_on(),
    }
}

/// [`rules_for`] of a program no table names.
pub const NO_RULES: [u8; 32] = [0; 32];

/// The rules by hash that apply to the program in `container`, as one digest of their values
/// (not of their source text, so that a comment or the order of a table's entries changes
/// nothing): what each lookup above gives for it, the same lookups [`super::translate`]
/// consults, and the [`super::sites`] entry ([`super::sites::feed`]), each in a canonical
/// encoding behind a tag of its own; [`NO_RULES`] when none applies. The shader cache keys
/// each translation on it (`larp-gpu` `shader_cache`), and the tables' data files
/// (`by_hash/`, `sites/`) are not among the translator's sources ([`crate::sources`]): an
/// entry edited, added or removed changes the key of the programs it applies to and of no
/// other. What an entry's fields mean is this file's and the lowering's code, which are.
pub fn rules_for(container: &[u8]) -> [u8; 32] {
    let Ok(c) = Container::parse(container) else {
        return NO_RULES;
    };
    let h = hash(&c);
    let mut f = Feed(blake3::Hasher::new());
    // Hash the stored code once for both the replacements and their LDS allocation.
    let mut any = super::translated_program(&c)
        .is_ok_and(|p| feed_code(&mut f, p.code.len(), code_key(&p.code)));
    // [`TABLE`], by the code's key
    let r = rules(&c);
    if r != Rules::default() {
        let Rules { swizzle_exec, unread } = r;
        f.u64(2);
        f.bool(swizzle_exec);
        f.list(unread, |f, u| {
            let Unread { join, from, regs } = u;
            f.usize(*join);
            f.usize(*from);
            f.list(regs, |f, &r| f.reg(r));
        });
        any = true;
    }
    // [`WHOLE`]
    if let Some(rule) = rule_of(h) {
        f.u64(3);
        f.u64(match rule {
            Rule::WaveWide => 0,
            Rule::LanePairs => 1,
            Rule::ConsoleBranches => 2,
            Rule::WaveWideMade => 3,
            Rule::LocalWaves => 4,
        });
        any = true;
    }
    // the lowering lists
    let l = lowering_of(h);
    if l != Lowering::default() {
        let Lowering {
            alike, halves, batch, counted, chosen_samplers, own_barriers, ordered_views, exchanged_adds,
            bounded_scalar_reads, cube_arrays, window_far, water_ray_check, group_fences, sound_muls,
            cull_floor, halves_meet, untraced_ray, uint_buffer,
        } = l;
        f.u64(4);
        for on in [alike, halves, batch, counted, chosen_samplers] {
            f.bool(on);
        }
        match own_barriers {
            None => f.u64(0),
            Some(dwords) => {
                f.u64(1);
                f.u32(dwords);
            }
        }
        f.bool(ordered_views);
        f.bool(exchanged_adds);
        if let Some((user_data, dword)) = uint_buffer {
            f.u64(8);
            f.u64(u64::from(user_data));
            f.u32(dword);
        }
        // Only when on, so that the digest of every program the list does not name stays
        // as it was.
        if bounded_scalar_reads {
            f.u64(9);
        }
        if cube_arrays {
            f.u64(13);
        }
        if window_far {
            f.u64(14);
            f.list(&WINDOW_CULL_DEPTHS, |f, &offset| f.usize(offset));
        }
        if water_ray_check {
            f.u64(15);
            f.u32(WATER_NO_RAY);
            for (slot, dword) in [WATER_RADIANCE, WATER_RAY_ID] {
                f.u8(slot);
                f.u32(dword);
            }
            f.list(&WATER_FALLBACK_LOADS, |f, &offset| f.usize(offset));
        }
        if group_fences {
            f.u64(16);
        }
        if sound_muls {
            f.u64(17);
        }
        if cull_floor {
            f.u64(18);
            f.u32(CULL_VIEW_DWORD);
            f.u32(CULL_FLOOR);
        }
        if !halves_meet.is_empty() {
            f.u64(19);
            f.list(halves_meet, |f, &offset| f.usize(offset));
        }
        if let Some(at) = untraced_ray {
            f.u64(21);
            f.usize(at);
        }
        any = true;
    }
    if idle_lds_reads_of(h) {
        f.u64(5);
        any = true;
    }
    if stripped_gone_of(h) {
        f.u64(6);
        any = true;
    }
    // (tag 7)
    any |= super::sites::feed(h, &mut f);
    let lanes = lanes_in_one(h);
    if lanes > 1 {
        f.u64(12);
        f.usize(lanes);
        any = true;
    }
    let profile = opt_profile_of(h);
    if profile != OptProfile::Auto {
        f.u64(20);
        f.u64(profile.tag());
        any = true;
    }
    if any { *f.0.finalize().as_bytes() } else { NO_RULES }
}

fn feed_code(f: &mut Feed, len: usize, fnv: u64) -> bool {
    let mut any = false;
    for rule in code_rules_for(len, fnv) {
        let Code { len, fnv, from, to, words, every_host } = rule;
        f.u64(1);
        f.usize(*len);
        f.u64(*fnv);
        f.usize(*from);
        f.usize(*to);
        f.list(words, |f, &w| f.u32(w));
        f.bool(*every_host);
        any = true;
    }
    // [`LDS_BYTES`], by the same code
    if let Some(bytes) = lds_rule(len, fnv) {
        f.u64(10);
        f.u32(bytes);
        any = true;
    }
    any
}

/// The encoding [`rules_for`] digests: every number as 8 bytes little-endian, a list with its
/// length first, a choice by a number of its own.
pub(super) struct Feed(blake3::Hasher);

impl Feed {
    pub(super) fn u64(&mut self, v: u64) {
        self.0.update(&v.to_le_bytes());
    }

    pub(super) fn usize(&mut self, v: usize) {
        self.u64(v as u64);
    }

    pub(super) fn u32(&mut self, v: u32) {
        self.u64(u64::from(v));
    }

    pub(super) fn u8(&mut self, v: u8) {
        self.u64(u64::from(v));
    }

    pub(super) fn bool(&mut self, v: bool) {
        self.u64(u64::from(v));
    }

    pub(super) fn reg(&mut self, r: Reg) {
        match r {
            Reg::S(n) => {
                self.u64(0);
                self.u8(n);
            }
            Reg::Scc => self.u64(1),
            Reg::V(n) => {
                self.u64(2);
                self.u8(n);
            }
        }
    }

    pub(super) fn list<T>(&mut self, items: &[T], mut each: impl FnMut(&mut Self, &T)) {
        self.usize(items.len());
        for item in items {
            each(self, item);
        }
    }
}

#[cfg(test)]
mod reflection_tests;

#[cfg(test)]
mod loops_open_tests {
    use super::*;

    /// The nine tiled shadow programs that leave the cautious stall guard out.
    const SHADOWS: [u64; 9] = [
        0xd7db57731ada919b,
        0xb4b0427232707598,
        0xabd7a22106898c66,
        0xf133e35efed2a48a,
        0x20b78ee12ecdb57d,
        0xce79e9eba7ae0348,
        0xfa0bd10a35bfef3c,
        0x922e1d0ee1e19a85,
        0xbe6ce5d849d51127,
    ];

    /// CS_TV_Tiled, the water program the cautious guard was written for.
    const WATER: u64 = 0x5dc3b25986622949;

    #[test]
    fn the_table_holds_the_nine_shadow_programs_and_nothing_else() {
        let mut table = LOOPS_OPEN.to_vec();
        table.sort_unstable();
        let mut shadows = SHADOWS.to_vec();
        shadows.sort_unstable();
        assert_eq!(table, shadows);
    }

    #[test]
    fn every_shadow_program_is_also_stripped_gone() {
        // The table only narrows STRIPPED_GONE: a program outside it never reaches the guard.
        for h in SHADOWS {
            assert!(stripped_gone_of(h), "{h:#018x}");
        }
    }

    #[test]
    fn the_water_program_keeps_the_cautious_guard() {
        // It is stripped like the shadows, so only this table keeps the guard on for it.
        assert!(stripped_gone_of(WATER));
        assert!(!LOOPS_OPEN.contains(&WATER));
    }

    #[test]
    fn tables_name_each_program_once() {
        let tables: [(&str, Vec<u64>); 17] = [
            ("TABLE", TABLE.iter().map(|e| e.0).collect()),
            ("WHOLE", WHOLE.iter().map(|e| e.0).collect()),
            ("OWN_BARRIERS", OWN_BARRIERS.iter().map(|e| e.0).collect()),
            ("IDLE_LDS_READS", IDLE_LDS_READS.to_vec()),
            ("ALIKE", ALIKE.to_vec()),
            ("HALF_WAVE_LDS", HALF_WAVE_LDS.to_vec()),
            ("BATCHED_LANE_READS", BATCHED_LANE_READS.to_vec()),
            ("COUNTED_VIEWS", COUNTED_VIEWS.to_vec()),
            ("CHOSEN_SAMPLERS", CHOSEN_SAMPLERS.to_vec()),
            ("ORDERED_VIEWS", ORDERED_VIEWS.to_vec()),
            ("EXCHANGED_ADDS", EXCHANGED_ADDS.to_vec()),
            ("BOUNDED_SCALAR_READS", BOUNDED_SCALAR_READS.to_vec()),
            ("STRIPPED_GONE", STRIPPED_GONE.to_vec()),
            ("LOOPS_OPEN", LOOPS_OPEN.to_vec()),
            ("CUBE_ARRAYS", CUBE_ARRAYS.to_vec()),
            ("GROUP_FENCES", GROUP_FENCES.to_vec()),
            ("SOUND_MULS", SOUND_MULS.to_vec()),
        ];
        for (name, table) in tables {
            let mut seen = std::collections::HashSet::new();
            let twice: Vec<String> = table
                .iter()
                .filter(|&&h| !seen.insert(h))
                .map(|h| format!("{h:016x}"))
                .collect();
            assert!(twice.is_empty(), "{name} names {twice:?} more than once");
        }
    }

    /// The decoration blur's two programs, and no other, read their table's SRV with bounds.
    #[test]
    fn bounded_scalar_reads_name_the_decoration_blur_only() {
        for h in [0xfd67_a8f1_ed9d_bd52, 0x99c7_7b68_6a2d_332c] {
            let on = Lowering { bounded_scalar_reads: true, ..Lowering::default() };
            assert_eq!(lowering_of(h), on, "{h:016x}");
        }
        assert!(!lowering_of(0xfd67_a8f1_ed9d_bd53).bounded_scalar_reads);
        assert_eq!(BOUNDED_SCALAR_READS.len(), 2);
    }
    #[test]
    fn cull_floor_names_four_cull_shaders() {
        for h in CULL_FLOORED {
            assert!(lowering_of(h).cull_floor, "{h:016x}");
        }
        assert_eq!(CULL_FLOOR, 0x0100_0000);
        assert_eq!(CULL_VIEW_DWORD, 1480);
    }

    #[test]
    fn halves_meet_names_exact_offsets() {
        for (h, at) in HALVES_MEET {
            assert_eq!(at, &[0x20d4], "{h:016x}");
        }
    }

    #[test]
    fn lamp_shadows_are_inside_group_fences() {
        for h in LAMP_SHADOWS {
            assert!(GROUP_FENCES.contains(&h), "{h:016x}");
        }
    }

    #[test]
    fn profiles_have_unique_hashes_and_expected_counts() {
        let mut seen = std::collections::HashSet::new();
        let mut standard = 0usize;
        for &(h, p) in PROFILES {
            assert!(seen.insert(h), "duplicate profile hash {h:016x}");
            if p == OptProfile::Standard {
                standard += 1;
            }
        }
        assert!(PROFILES.len() >= 66);
        assert_eq!(standard, 7);
        assert_eq!(opt_profile_of(0x922e1d0ee1e19a85), OptProfile::NoHoist);
        assert_eq!(opt_profile_of(0xbad01f53f53248e5), OptProfile::Standard);
        assert_eq!(opt_profile_of(0x2fe078146e7045ff), OptProfile::BalancedSinkRematWide);
        assert_eq!(opt_profile_of(0xa53a7977fe762268), OptProfile::BalancedSinkRematWide);
        assert_eq!(opt_profile_of(0x87df99711607dd60), OptProfile::BalancedSinkRemat);
        assert_eq!(opt_profile_of(0x5a51983c7d66607b), OptProfile::WideLoads);
        assert_eq!(opt_profile_of(0x776d835da5ffa646), OptProfile::NoHoistRemat);
        assert_eq!(opt_profile_of(0x2bf91065944bcff4), OptProfile::NoHoistRemat);
        assert_eq!(per_shader_profile_tag("776d835da5ffa646"), Some(OptProfile::NoHoistRemat.tag()));
        assert_eq!(per_shader_profile_tag("0000000000000000"), None);
    }
}

#[cfg(test)]
mod tiled_shadow_tests {
    use super::stripped_gone_of;

    #[test]
    fn tiled_shadows_keep_distinct_routes_and_guarded_fallbacks() {
        let paired = [
            0xab5455fc6abb804f, 0x31d703207b51549a, 0x1d44a723bdebbf27,
            0x65de113e23fa4fdd, 0x466ec41d3f9d24c0, 0x56f3bf2d9388e5a7,
            0x240cb516c1af0bc3, 0xb4b0427232707598, 0xabd7a22106898c66,
            0xd7db57731ada919b, 0x804b342cb4b9d1e9, // existing MiscCB route
        ];
        for h in paired {
            assert_eq!(super::rule_of(h), Some(super::Rule::LanePairs), "{h:016x}");
            assert!(stripped_gone_of(h), "missing guarded fallback: {h:016x}");
        }
        // The six #432 routes, plus the translated fallback for plain Cascades.
        for h in [0xf133e35efed2a48a, 0x20b78ee12ecdb57d, 0xce79e9eba7ae0348,
                  0xfa0bd10a35bfef3c, 0x922e1d0ee1e19a85, 0xbe6ce5d849d51127,
                  0x191ecaed66eea3b1] {
            assert_eq!(super::rule_of(h), None, "{h:016x}");
            assert!(stripped_gone_of(h), "missing guarded form: {h:016x}");
        }
    }
}
