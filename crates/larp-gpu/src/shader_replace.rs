//! Our own compiled shaders in place of the translator's output, chosen by
//! the title program's hash (the binding contract: `shaders/replace/README.md`).
//!
//! The folder ([`folder`]) is `LARP_SHADER_REPLACE=<folder>` when that is
//! set, else the first that exists of `shader-replace` in the executable's
//! folder (a distribution's layout) and `..\..\shader-replace` from it (the
//! build tree: the executable is `target\<target>\<profile>\larp.exe`,
//! and the build compiles the replacements into `target\shader-replace`).
//! `larp run` and `translate` stop at their start, with the folders
//! they looked for, when none is found or it cannot be read ([`open`]):
//! the programs the layer runs are those with their replacements.
//!
//! The folder holds `<hash>.<stage>.dxil`: the 16 hex digits the layer
//! prints for a program, and `vertex`, `pixel`, `compute` or `mesh`. Only
//! the code is replaced: the translation still runs (or comes from the
//! shader cache, which therefore never holds a replacement) and its
//! [`HostShader`] is kept, its `dxil` swapped for the file's bytes. So a
//! replacement binds a subset of what the translation binds; that is
//! checked against the container's `PSV0` at the program's first use.
//!
//! The folder is read once per process, at [`open`]; every file is checked
//! then and a file that is not a usable container is refused with one
//! line. A refused file, or a replacement whose bindings the host does not
//! declare, leaves the translation in place.
//!
//! Beside a container, `<hash>.<stage>.views` declares the structure views
//! the replacement traces with ray queries ([`View`]): what the translation
//! of a program in `sites::TABLE` declares when its walk is substituted, for
//! a program whose walk is not. [`apply`] adds them to the translation's
//! interface. A view declared with `positions` also has its top level's
//! instance array and the pool of the triangles' positions (`crate::rt`) and
//! the counters (`u252`) bound, for the replacement's position reads. A
//! `heap` line says the replacement also traces structures it picks from the
//! view heap by index, which the layer shows in their slots (`crate::rt`
//! "heap slots").
//!
//! A program that does not translate has no interface to take. Its
//! replacement comes with `<hash>.<stage>.interface` ([`Interface`]): the
//! interface is made from the console's layout and that file
//! ([`without_translation`]).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use larp_shader::emit::sites::{RTAS_VIEWS, SLOT_RT_COUNTS, SLOT_RTAS, USER_RTAS, is_rtas_slot};
use larp_shader::emit::{
    HostShader, ROOT_CBV_SPACE, SAMPLER_SPACE, SLOT_SHIFTS, SLOT_STRIDES, SLOT_TABLES, StaticSampler, USER_DATA_SPACE,
    USER_GROUP_BASE, UserData,
};
use larp_shader::{Container, DxilProgram, FourCC, HwStage, NativeProgram, ResourceType, RootType, ShaderKind};

/// The stages a replacement can be for, as the layer names them.
const STAGES: [(&str, ShaderKind); 4] = [
    ("vertex", ShaderKind::Vertex),
    ("pixel", ShaderKind::Pixel),
    ("compute", ShaderKind::Compute),
    ("mesh", ShaderKind::Mesh),
];

/// The layer's name of a translated program's stage.
pub fn stage_name(stage: HwStage) -> Option<&'static str> {
    match stage {
        HwStage::Vs => Some("vertex"),
        HwStage::Ps => Some("pixel"),
        HwStage::Cs => Some("compute"),
        HwStage::Ms => Some("mesh"),
        _ => None,
    }
}

/// A resource bound by register, as `PSV0` lists it.
#[derive(Debug, Clone, Copy)]
struct Binding {
    /// PSV resource type: 1 sampler, 2 CBV, 3 to 5 SRV (typed, raw,
    /// structured), 6 to 9 UAV (the same, and structured with a counter).
    kind: u32,
    space: u32,
    lower: u32,
    upper: u32,
    /// Whether the resource is a `RaytracingAccelerationStructure` (DXIL
    /// resource kind 16, in the records of `PSV0` version 1 and later; a raw
    /// SRV by its type).
    structure: bool,
    /// DXIL resource kind from `PSV0` version 1+ (1..11, 16), if present.
    resource_kind: Option<u32>,
}

impl Binding {
    fn matches_shape(&self, shape: u8) -> bool {
        let shape = u32::from(shape & 0x7f);
        if let Some(rk) = self.resource_kind {
            return rk == shape;
        }
        match shape {
            11 => self.kind == 4 || self.kind == 7,
            _ => self.kind == 3 || self.kind == 6,
        }
    }
}

/// DXIL's resource kind of a `RaytracingAccelerationStructure`.
const KIND_STRUCTURE: u32 = 16;

/// A structure view a replacement declares: the host top level bound at
/// `t<SLOT_RTAS + k> space1` is the one the title's view names that begins
/// at dword `dword` of the descriptor table at root parameter `slot`, as the
/// translation of a substituted walk declares it (`emit::sites`: root SRV
/// `SLOT_RTAS + k` and a user-data dword of kind `USER_RTAS + k` naming the
/// table and dword, which the shader does not read).
///
/// With `positions` (the word after the dword): also the root UAVs
/// `u<SLOT_INSTANCES + k> space1`, the instance array of that top level,
/// `u<SLOT_POOL> space1`, the pool of the bottom levels' copies of their
/// triangles' positions, and `u<SLOT_RT_COUNTS> space1`, the counters the
/// replacement adds to (`crate::rt::POSITION_COUNTS_AT`), all read only but
/// the counters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct View {
    k: u8,
    slot: u8,
    dword: u32,
    positions: bool,
}

impl std::fmt::Display for Binding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (class, what) = match self.kind {
            4 if self.structure => ('t', "ray-tracing structure"),
            1 => ('s', "sampler"),
            2 => ('b', "constant buffer"),
            3 => ('t', "typed SRV"),
            4 => ('t', "raw SRV"),
            5 => ('t', "structured SRV"),
            6 => ('u', "typed UAV"),
            7 => ('u', "raw UAV"),
            8 => ('u', "structured UAV"),
            9 => ('u', "structured UAV with a counter"),
            _ => ('?', "resource of unknown type"),
        };
        write!(f, "{what} {class}{}", self.lower)?;
        if self.upper != self.lower {
            write!(f, "..{}", self.upper)?;
        }
        write!(f, " space{}", self.space)
    }
}

/// A compact key for the replacement filename's 16 hexadecimal digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct ReplacementHash(u64);

impl ReplacementHash {
    fn parse(hash: &str) -> Option<Self> {
        if hash.len() != 16 || !hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            return None;
        }
        u64::from_str_radix(hash, 16).ok().map(Self)
    }
}

impl std::fmt::Display for ReplacementHash {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:016x}", self.0)
    }
}

/// A usable file of the folder.
struct File {
    path: PathBuf,
    /// The container, its digest set if the file's did not match.
    bytes: Vec<u8>,
    /// Whether the file's digest was wrong (zero: compiled without
    /// validation) and was set.
    digest_set: bool,
    bindings: Vec<Binding>,
    /// The structure views its `.views` file declares (none without one).
    views: Vec<View>,
    /// Its `.views` file has a `heap` line: it picks structures from the view heap.
    heap: bool,
    /// Its `.interface` file, for a program that does not translate.
    interface: Option<Interface>,
    /// Promoted static table CBVs from `.cbvs`: `(b_reg, table_slot, entry)`.
    cbvs: Vec<(u8, u8, u32)>,
    /// Promoted static constant-offset raw SRVs from `.srvs`: `(t_reg, table_slot, entry, max_bytes)`.
    srvs: Vec<(u8, u8, u32, u32)>,
    srv_shift_dword: Option<u32>,
    /// Promoted 1-DWORD descriptor-table SRVs from `.tsrvs`: `(t_reg, table_slot, entry, shape)`.
    tsrvs: Vec<(u8, u8, u32, u8)>,
    tsrv_shift_dword: Option<u32>,
    /// Promoted 1-DWORD descriptor-table UAVs from `.tuavs`: `(u_reg, table_slot, entry, shape)`.
    tuavs: Vec<(u8, u8, u32, u8)>,
    tuav_shift_dword: Option<u32>,
}

impl File {
    fn uses_promoted_bindings(&self) -> bool {
        !self.cbvs.is_empty()
            || !self.srvs.is_empty()
            || !self.tsrvs.is_empty()
            || !self.tuavs.is_empty()
    }

    fn shift_dword(&self) -> Option<u32> {
        self.srv_shift_dword
            .or(self.tsrv_shift_dword)
            .or(self.tuav_shift_dword)
    }

    fn raw_uav_shift_base(&self) -> u8 {
        self.tsrvs
            .iter()
            .filter(|t| t.3 == 11)
            .map(|t| t.0 + 1)
            .max()
            .unwrap_or(0)
    }

    fn has_raw_tuavs(&self) -> bool {
        self.tuavs.iter().any(|u| u.3 & 0x7f == 11)
    }

    fn tsrv_bundle(&self, enabled: bool) -> u8 {
        if enabled
            && self.tsrvs.len() >= 2
            && self.tsrvs.iter().enumerate().all(|(i, t)| usize::from(t.0) == i)
        {
            u8::try_from(self.tsrvs.len()).unwrap_or(0)
        } else {
            0
        }
    }

    fn validate_shifts(&self) -> Result<(), String> {
        if let (Some(a), Some(b)) = (self.srv_shift_dword, self.tsrv_shift_dword)
            && a != b
        {
            return Err(format!(".srvs shift dword {a} differs from .tsrvs shift dword {b}"));
        }
        if let (Some(a), Some(b)) = (self.srv_shift_dword.or(self.tsrv_shift_dword), self.tuav_shift_dword)
            && a != b
        {
            return Err(format!("shift dword {a} differs from .tuavs shift dword {b}"));
        }
        let need_shift = !self.srvs.is_empty()
            || self.tsrvs.iter().any(|t| t.3 == 11)
            || self.has_raw_tuavs();
        if need_shift && self.shift_dword().is_none() {
            return Err("raw promoted SRVs/UAVs require `shift <dword>` in .srvs/.tsrvs/.tuavs".to_owned());
        }
        let uav_base = self.raw_uav_shift_base();
        for u in &self.tuavs {
            if u.3 & 0x7f == 11 && u.0.saturating_add(uav_base) > 15 {
                return Err(format!("raw UAV u{} + base {uav_base} exceeds 16 shift fields", u.0));
            }
        }
        let max_srv = self.srvs.iter().map(|s| s.0.saturating_sub(128)).max();
        let min_tsrv = self.tsrvs.iter().filter(|t| t.3 == 11).map(|t| 15u8.saturating_sub(t.0)).min();
        if let (Some(hi_srv), Some(lo_tsrv)) = (max_srv, min_tsrv)
            && hi_srv >= lo_tsrv
        {
            return Err("promoted root SRV and raw table SRV shift fields overlap".to_owned());
        }
        Ok(())
    }
}

/// The usable files of the folder, or why the folder was not read.
static FOLDER: OnceLock<Result<HashMap<(ReplacementHash, &'static str), File>, String>> =
    OnceLock::new();

/// Compiled replacement shader files embedded in the binary at build time.
static WATER_VARIANTS: OnceLock<[&'static [u8]; 15]> = OnceLock::new();
static GI_VARIANTS: OnceLock<[&'static [u8]; 3]> = OnceLock::new();
pub fn set_neon_variants(water: [&'static [u8]; 15], gi: [&'static [u8]; 3]) {
    let _ = WATER_VARIANTS.set(water);
    let _ = GI_VARIANTS.set(gi);
}

/// The light's blend over time without the frames it keeps at least (`LIGHT_HOLD` in both files):
/// of the usual file, and of the faster one.
static LIGHT_PLAIN: OnceLock<[&'static [u8]; 2]> = OnceLock::new();

/// Registers the builds `LARP_LIGHT_HOLD=0` picks. Called at process startup before [`open`].
/// Later calls are ignored.
pub fn set_light_plain(entries: [&'static [u8]; 2]) {
    let _ = LIGHT_PLAIN.set(entries);
}

pub(crate) fn neon() -> [bool; 10] {
    static FLAGS: OnceLock<[bool; 10]> = OnceLock::new();
    *FLAGS.get_or_init(|| ["WORLD","WATER","FOLIAGE","FINITE","DEPTH","SPEC","HISTORY","COMPOSITE","VALIDATE","CAPTURE"]
        .map(|key| std::env::var(format!("LARP_NEON_{key}")).is_ok_and(|v| v == "1")))
}

fn masked_group(hash: &str, flags: [bool; 10]) -> Option<usize> {
    match hash {
        "43e24028d4a1faef" if flags[0] => Some(0),
        "64ea0f3428db6a24" | "6539386abadf88c7" if flags[2] => Some(1),
        _ => None,
    }
}

pub(crate) fn neon_mask(hash: &str) -> bool {
    masked_group(hash, neon()).is_some()
}

/// `LARP_QUAD_MASK_REPLACED=0|off|false|no` disables routing quad-masked draws
/// on replaced pixel shaders (e.g. `43e24028d4a1faef`, `64ea0f3428db6a24`,
/// `6539386abadf88c7`) to their cached `shader-quad-mask.dxil` variant (default ON).
pub(crate) fn quad_mask_replaced_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        !matches!(
            std::env::var("LARP_QUAD_MASK_REPLACED")
                .ok()
                .as_deref()
                .map(str::trim)
                .map(str::to_ascii_lowercase)
                .as_deref(),
            Some("0" | "off" | "false" | "no")
        )
    })
}

pub(crate) fn masked_draw(hash: &str, variant: bool) {
    static DRAWS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
    if let Some(group) = masked_group(hash, neon()) {
        let n = DRAWS[group * 2 + usize::from(variant)].fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        if n.is_power_of_two() {
            tracing::info!(group, hash, variant, draws=n, "neon: masked draw milestone");
        }
    }
}

fn water_index(flags: [bool; 10]) -> usize {
    usize::from(flags[1]) + 2 * usize::from(flags[3]) + 4 * usize::from(flags[4]) + 8 * usize::from(flags[7])
}

fn gi_index(flags: [bool; 10]) -> usize {
    usize::from(flags[5]) + 2 * usize::from(flags[6])
}

#[test]
fn independent_neon_paths() {
    for mask in 0..1024 {
        let flags = [1,2,4,8,16,32,64,128,256,512].map(|bit| mask & bit != 0);
        assert_eq!(masked_group("43e24028d4a1faef",flags),flags[0].then_some(0));
        for h in ["64ea0f3428db6a24","6539386abadf88c7"] {
            assert_eq!(masked_group(h,flags),flags[2].then_some(1));
        }
        assert_eq!(masked_group("unrelated",flags),None);
        assert_eq!(water_index(flags), (mask & 2) / 2 + (mask & 8) / 4 + (mask & 16) / 4 + (mask & 128) / 16);
        assert_eq!(gi_index(flags), (mask >> 5) & 3);
    }
}

/// The sun's ray-traced shadow programs built to test leaves by their texture
/// (`shaders/replace/sun_leaf.hlsli`), by the names of the entries they stand in for.
static SUN_LEAF: OnceLock<&'static [(&'static str, &'static [u8])]> = OnceLock::new();

/// Registers the build of the sun's shadow programs [`sun_leaf_alpha`] picks. Called at process
/// startup before [`open`]. Later calls are ignored.
pub fn set_sun_leaf(entries: &'static [(&'static str, &'static [u8])]) {
    let _ = SUN_LEAF.set(entries);
}

/// `LARP_SUN_LEAF_ALPHA=1` (off by default): leaves cast the shadow of their cut-out shape in the
/// sun's ray-traced shadows, not of the whole card they are drawn on.
fn sun_leaf_alpha() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("LARP_SUN_LEAF_ALPHA")
            .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true" | "yes"))
    })
}

/// The faster programs for light, reflections and culling (`shaders/replace/fast`), by file name.
static FAST: OnceLock<&'static [(&'static str, &'static [u8])]> = OnceLock::new();
/// The usable ones of [`FAST`], read by [`open`] with the embedded table; empty where a folder
/// is used in its place.
static FAST_FILES: OnceLock<HashMap<(ReplacementHash, &'static str), File>> = OnceLock::new();

/// Registers the faster programs [`fast_file`] picks. Called at process startup before [`open`].
/// Later calls are ignored.
pub fn set_fast(entries: &'static [(&'static str, &'static [u8])]) {
    let _ = FAST.set(entries);
}

static EMBEDDED: OnceLock<&'static [(&'static str, &'static [u8])]> = OnceLock::new();

/// Registers the build-time embedded `shader-replace` entries (`<filename>`, `<bytes>`).
/// Called at process startup before [`open`]. Later calls are ignored.
pub fn set_embedded(entries: &'static [(&'static str, &'static [u8])]) {
    let _ = EMBEDDED.set(entries);
}

/// Parses every embedded replacement `.dxil`, `.views`, and `.interface` entry and
/// returns the loaded count, failing if any entry is refused.
pub fn validate_embedded(entries: &[(&'static str, &'static [u8])]) -> Result<usize, String> {
    let before = REFUSED.load(Relaxed);
    let loaded = read_embedded(entries)?;
    let refused = REFUSED.load(Relaxed).saturating_sub(before);
    if refused != 0 {
        return Err(format!("{refused} embedded replacement shader(s) refused"));
    }
    if loaded.is_empty() {
        return Err("no embedded replacement shaders loaded".to_owned());
    }
    Ok(loaded.len())
}

/// Programs replaced; files refused (when the folder was read, or at a
/// program's first use); files whose program does not translate.
static REPLACED: AtomicU64 = AtomicU64::new(0);
static REFUSED: AtomicU64 = AtomicU64::new(0);
static UNTRANSLATED: AtomicU64 = AtomicU64::new(0);
/// Programs replaced without a translation (an interface from the layout and the file).
static WITHOUT: AtomicU64 = AtomicU64::new(0);

/// What the replacement source [`open`] read holds, taken just before reading:
/// the source kind (`env-dir`, `disk-dir`, or `embedded`) and, for disk
/// folders, its path and every file by name and bytes ([`folder_identity`]).
static READ_IDENTITY: OnceLock<[u8; 32]> = OnceLock::new();

/// What identifies the replacements this run uses, for the pipelines' warm
/// manifest (`pipeline::manifest`): whether they are switched off, whether
/// the NVIDIA 616.x shadow replacement OOM skip is active, whether and why the
/// source was not read, and what it holds ([`READ_IDENTITY`]).
pub(crate) fn identity() -> [u8; 32] {
    let mut hash = blake3::Hasher::new();
    hash.update(&[
        u8::from(switched_off()),
        u8::from(skip_nvidia_shadow_oom_now(false)),
        u8::from(quad_mask_replaced_on()),
        u8::from(sun_leaf_alpha()),
    ]);
    hash.update(&neon().map(u8::from));
    if crate::neon::options()[4] { hash.update(b"neon3-original-gi"); }
    match FOLDER.get() {
        None => {
            hash.update(b"unopened");
        }
        Some(Err(why)) => {
            hash.update(b"unread");
            hash.update(&(why.len() as u64).to_le_bytes());
            hash.update(why.as_bytes());
        }
        Some(Ok(_)) => {
            hash.update(b"read");
            hash.update(READ_IDENTITY.get().map_or(&[0u8; 32][..], |id| &id[..]));
        }
    }
    *hash.finalize().as_bytes()
}

/// The replacement source's tag (`env-dir` or `disk-dir`), its path, and its
/// files by name and bytes in sorted order; a file that does not read counts
/// by its error's kind.
fn folder_identity(source: &[u8], dir: &Path) -> [u8; 32] {
    let mut hash = blake3::Hasher::new();
    let mut part = |bytes: &[u8]| {
        hash.update(&(bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    };
    part(source);
    part(dir.as_os_str().as_encoded_bytes());
    match std::fs::read_dir(dir) {
        Ok(entries) => {
            let mut names: Vec<_> =
                entries.flatten().filter(|e| e.path().is_file()).map(|e| e.file_name()).collect();
            names.sort();
            part(format!("{}", names.len()).as_bytes());
            for name in names {
                part(name.as_encoded_bytes());
                match std::fs::read(dir.join(&name)) {
                    Ok(bytes) => part(&bytes),
                    Err(e) => part(format!("unreadable: {:?}", e.kind()).as_bytes()),
                }
            }
        }
        Err(e) => part(format!("none: {:?}", e.kind()).as_bytes()),
    }
    *hash.finalize().as_bytes()
}

/// The programs whose replacement in use picks structures from the view heap, by hash.
static HEAP: std::sync::Mutex<Vec<ReplacementHash>> = std::sync::Mutex::new(Vec::new());

/// What `<hash>.<stage>.interface` declares, one per line (`#` begins a comment):
/// - `user <index> group-base`: user-data dword `index` is the number of the first thread
///   group in x (`USER_GROUP_BASE`), which a dispatch in parts sets;
/// - `strides`: the root SRV `t<SLOT_STRIDES> space1`, the stride table of the view heap's
///   buffer views, which also has those views made ready for the dispatch;
/// - `sampler <n> <w0> <w1> <w2> <w3> [compare]`: the immediate sampler `s<n> space0`, the
///   console's four sampler words in hex (a comparison sampler with `compare`), `n` from 0
///   without gaps.
///
/// The rest of the interface is the console layout's (see [`without_translation`]).
#[derive(Debug, Clone, Default)]
struct Interface {
    group_base: Option<u32>,
    strides: bool,
    samplers: Vec<([u32; 4], bool)>,
}

/// Replacements made for the picture on NVIDIA cards; elsewhere the translation runs:
/// the small levels of the sun's shadow map (dark squares in its light), and the width of
/// the haze's blur where the picture is drawn small.
const NVIDIA_ONLY: [&str; 2] = ["52a86f2c41d1882b", "68029c67dca01425"];

/// Replacements that march the fog faster (`shaders/replace/gather_march.hlsli`), and the
/// switch that picks them ([`faster_wanted`]).
const FOG_PROGRAMS: [&str; 2] = ["915ed81ea580a276", "8bbcbda6008eaa37"];
const FOG_SWITCH: &str = "LARP_FOG_PROGRAMS";

/// The switch that picks the faster programs of `shaders/replace/fast` ([`fast_file`]).
const FAST_SWITCH: &str = "LARP_FAST_PROGRAMS";

/// Whether the programs of a switch ([`FOG_SWITCH`], [`FAST_SWITCH`]) are used: `asked` 0 never,
/// 1 on any card, anything else on NVIDIA cards (elsewhere they were not measured).
fn faster_wanted(asked: Option<&str>, nvidia: bool) -> bool {
    match asked.map(str::trim) {
        Some("0") => false,
        Some("1") => true,
        _ => nvidia,
    }
}

/// Whether `hash` is one of the [`FOG_PROGRAMS`] and they are not used.
fn fog_left_out(hash: &str) -> bool {
    static ASKED: OnceLock<Option<String>> = OnceLock::new();
    FOG_PROGRAMS.contains(&hash)
        && !faster_wanted(
            ASKED.get_or_init(|| std::env::var(FOG_SWITCH).ok()).as_deref(),
            larp_shader::emit::host_nvidia(),
        )
}

/// The faster program for `hash`, where they are used. The variants of the light's blend over time
/// that the neon switches pick are of the other file: with one picked, that file is used.
fn fast_file(hash: &str, stage: &str) -> Option<&'static File> {
    static ASKED: OnceLock<Option<String>> = OnceLock::new();
    let asked = ASKED.get_or_init(|| std::env::var(FAST_SWITCH).ok()).as_deref();
    if !faster_wanted(asked, larp_shader::emit::host_nvidia())
        || (hash == crate::neon::GI && gi_index(neon()) != 0)
    {
        return None;
    }
    let stage = STAGES.iter().find(|s| s.0 == stage)?.0;
    FAST_FILES.get()?.get(&(ReplacementHash::parse(hash)?, stage))
}

/// Whether `hash` is in `LARP_SHADER_REPLACE_SKIP`, program hashes with commas between:
/// their translation runs instead of the replacement.
fn skipped(hash: &str) -> bool {
    static SKIP: OnceLock<String> = OnceLock::new();
    let list = SKIP.get_or_init(|| std::env::var("LARP_SHADER_REPLACE_SKIP").unwrap_or_default());
    !list.is_empty() && list.split(',').any(|h| h.trim().eq_ignore_ascii_case(hash))
}

/// The usable file for program `hash` of `stage`.
fn file(hash: &str, stage: &str) -> Option<&'static File> {
    if skipped(hash)
        || fog_left_out(hash)
        || (NVIDIA_ONLY.contains(&hash) && !larp_shader::emit::host_nvidia())
    {
        return None;
    }
    if let Some(fast) = fast_file(hash, stage) {
        return Some(fast);
    }
    let stage = STAGES.iter().find(|s| s.0 == stage)?.0;
    let hash = ReplacementHash::parse(hash)?;
    files().get(&(hash, stage))
}

/// Reads the replacement shaders once, checking `LARP_SHADER_REPLACE=0`,
/// explicit/adjacent disk `shader-replace/` directories first (developer
/// override), and falling back to the embedded table registered via
/// [`set_embedded`].
pub fn open() -> Result<(), String> {
    FOLDER
        .get_or_init(|| {
            if switched_off() {
                tracing::info!(
                    "shader replacements: off (LARP_SHADER_REPLACE=0), every shader is the translation's"
                );
                return Ok(HashMap::new());
            }
            if let Some(dir) = std::env::var_os("LARP_SHADER_REPLACE_DIR")
                .or_else(|| std::env::var_os("LARP_SHADER_REPLACE"))
                .filter(|v| !v.is_empty())
            {
                let dir = PathBuf::from(dir);
                // Before the files load: an edit while reading changes this, so it fails closed.
                let _ = READ_IDENTITY.set(folder_identity(b"env-dir", &dir));
                return read(&dir);
            }
            let read_embedded_with_id = |entries| {
                // Embedded replacement bytes are already hashed in `manifest::Parts::exe`.
                let _ = READ_IDENTITY.set(*blake3::hash(b"embedded").as_bytes());
                if let Some(&fast) = FAST.get() {
                    let _ = FAST_FILES.set(read_embedded(fast)?);
                }
                read_embedded(entries)
            };
            let allow_disk = std::env::var("LARP_SHADER_REPLACE_DISK").as_deref() == Ok("1");
            if !allow_disk {
                if let Ok(Some(stale)) = disk_folder() {
                    tracing::warn!(
                        path = %stale.display(),
                        "shader replacements: ignoring stale on-disk shader-replace/ folder; using embedded shaders (set LARP_SHADER_REPLACE_DISK=1 to override)"
                    );
                }
                return match EMBEDDED.get().copied() {
                    Some(entries) => read_embedded_with_id(entries),
                    None => Err("no embedded replacement shaders".to_owned()),
                };
            }
            match disk_folder() {
                Ok(Some(dir)) => {
                    let _ = READ_IDENTITY.set(folder_identity(b"disk-dir", &dir));
                    read(&dir)
                }
                Ok(None) => match EMBEDDED.get().copied() {
                    Some(entries) => read_embedded_with_id(entries),
                    None => Err("no replacement shaders on disk and none embedded".to_owned()),
                },
                Err(e) => match EMBEDDED.get().copied() {
                    Some(entries) => read_embedded_with_id(entries),
                    None => Err(e),
                },
            }
        })
        .as_ref()
        .map(|_| ())
        .map_err(Clone::clone)
}

/// `LARP_SHADER_REPLACE=0` (or `off` / `none`): no replacement is read and every
/// shader is the translation's.
fn switched_off() -> bool {
    std::env::var("LARP_SHADER_REPLACE").is_ok_and(|v| matches!(v.trim(), "0" | "off" | "none"))
}

/// The usable files, read by [`open`] at the start.
fn files() -> &'static HashMap<(ReplacementHash, &'static str), File> {
    FOLDER.get().and_then(|f| f.as_ref().ok()).expect("shader_replace::open succeeded at the start")
}

/// Returns the first optional developer disk override folder among
/// [`candidates`].
fn disk_folder() -> Result<Option<PathBuf>, String> {
    let exe = std::env::current_exe()
        .map_err(|e| format!("no replacement shaders: the executable's folder is not known ({e})"))?;
    let at = exe.parent().unwrap_or(Path::new("."));
    let looked = candidates(at);
    Ok(looked.into_iter().find(|d| d.is_dir()))
}

/// Where the disk override folder is looked for, in order, from the
/// executable's folder `at`: beside the executable (a distribution's
/// layout), then the build tree's `target\shader-replace`, which `build.rs`
/// writes: one level up from `target\<profile>\` (a plain `cargo build`)
/// and two levels up from `target\<target>\<profile>\` (a build with
/// `--target`).
fn candidates(at: &Path) -> Vec<PathBuf> {
    [Some(at), at.parent(), at.parent().and_then(Path::parent)]
        .into_iter()
        .flatten()
        .map(|d| d.join("shader-replace"))
        .collect()
}

enum SourceEntry {
    Disk(PathBuf),
    Embedded { name: &'static str, bytes: &'static [u8] },
}

impl SourceEntry {
    fn file_name(&self) -> &str {
        match self {
            SourceEntry::Disk(p) => p.file_name().and_then(|n| n.to_str()).unwrap_or_default(),
            SourceEntry::Embedded { name, .. } => name,
        }
    }

    fn display_path(&self) -> PathBuf {
        match self {
            SourceEntry::Disk(p) => p.clone(),
            SourceEntry::Embedded { name, .. } => PathBuf::from(format!("embedded://{name}")),
        }
    }

    fn read_bytes(&self) -> Result<Vec<u8>, String> {
        match self {
            SourceEntry::Disk(p) => std::fs::read(p).map_err(|e| format!("unreadable: {e}")),
            SourceEntry::Embedded { bytes, .. } => Ok(bytes.to_vec()),
        }
    }

    fn read_text(&self) -> Result<String, String> {
        match self {
            SourceEntry::Disk(p) => std::fs::read_to_string(p).map_err(|e| format!("unreadable: {e}")),
            SourceEntry::Embedded { bytes, .. } => {
                std::str::from_utf8(bytes).map(str::to_owned).map_err(|e| format!("invalid utf-8: {e}"))
            }
        }
    }
}

fn read(dir: &Path) -> Result<HashMap<(ReplacementHash, &'static str), File>, String> {
    let entries = std::fs::read_dir(dir)
        .map_err(|e| format!("the replacement shaders' folder {} cannot be read: {e}", dir.display()))?;
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.is_file()).collect();
    paths.sort();
    // The names as this pass saw them, for the warning below (no second listing).
    let names = file_names(&paths);
    let wrapped: Vec<SourceEntry> = paths.into_iter().map(SourceEntry::Disk).collect();
    let files = assemble(&dir.display().to_string(), wrapped)?;
    if let Some(why) = nothing_usable(files.len(), &names) {
        tracing::warn!(folder = %dir.display(), "shader replacements: {why}");
    }
    Ok(files)
}

fn read_embedded(entries: &[(&'static str, &'static [u8])]) -> Result<HashMap<(ReplacementHash, &'static str), File>, String> {
    let leaves: &[(&'static str, &'static [u8])] =
        if sun_leaf_alpha() { SUN_LEAF.get().copied().unwrap_or_default() } else { &[] };
    if sun_leaf_alpha() {
        tracing::info!(programs = leaves.len(), "sun shadows: leaves by their cut-out shape (LARP_SUN_LEAF_ALPHA)");
    }
    let mut wrapped: Vec<SourceEntry> = entries
        .iter()
        .map(|&(name, mut bytes)| {
            if name == "6871d6e4b3ac9a10.compute.dxil" {
                let [world,water,foliage,finite,depth,spec,history,composite,validate,capture] = neon();
                let index = water_index(neon());
                if index > 0 {
                    bytes = WATER_VARIANTS.get().expect("register water variants before open")[index - 1];
                }
                tracing::info!(world, water, foliage, finite, depth, spec, history, composite, validate, capture, index, "neon: embedded shader selection");
            } else if name == "34fb51b8a0312e82.compute.dxil" {
                let index = gi_index(neon());
                if index > 0 {
                    bytes = GI_VARIANTS.get().expect("register GI variants before open")[index - 1];
                } else if !crate::switch_on("LARP_LIGHT_HOLD")
                    && let Some(plain) = LIGHT_PLAIN.get()
                {
                    let fast = FAST.get().is_some_and(|f| std::ptr::eq(*f, entries));
                    bytes = plain[usize::from(fast)];
                }
                tracing::info!(index, "neon: GI variant");
            } else if let Some(&(_, leaf)) = leaves.iter().find(|l| l.0 == name) {
                bytes = leaf;
            }
            SourceEntry::Embedded { name, bytes }
        })
        .collect();
    wrapped.sort_by(|a, b| a.file_name().cmp(b.file_name()));
    assemble("embedded", wrapped)
}

fn assemble(source: &str, entries: Vec<SourceEntry>) -> Result<HashMap<(ReplacementHash, &'static str), File>, String> {
    let mut files = HashMap::new();
    let mut refused = 0u64;
    let (declarations, entries): (Vec<SourceEntry>, Vec<SourceEntry>) =
        entries.into_iter().partition(|e| e.file_name().ends_with(".views"));
    let (interfaces, entries): (Vec<SourceEntry>, Vec<SourceEntry>) =
        entries.into_iter().partition(|e| e.file_name().ends_with(".interface"));
    let (cbvs, entries): (Vec<SourceEntry>, Vec<SourceEntry>) =
        entries.into_iter().partition(|e| e.file_name().ends_with(".cbvs"));
    let (srvs, entries): (Vec<SourceEntry>, Vec<SourceEntry>) =
        entries.into_iter().partition(|e| e.file_name().ends_with(".srvs"));
    let (tsrvs, entries): (Vec<SourceEntry>, Vec<SourceEntry>) =
        entries.into_iter().partition(|e| e.file_name().ends_with(".tsrvs"));
    let (tuavs, entries): (Vec<SourceEntry>, Vec<SourceEntry>) =
        entries.into_iter().partition(|e| e.file_name().ends_with(".tuavs"));
    for entry in entries {
        match load_entry(&entry) {
            Ok((key, file)) => {
                files.insert(key, file);
            }
            Err(why) => {
                refused += 1;
                tracing::warn!(file = %entry.display_path().display(), "shader replacement refused: {why}; the translation is used");
            }
        }
    }
    for entry in declarations {
        let name = entry.file_name();
        let declared = key(name, ".views").ok_or_else(|| {
            "not named <16 lower-case hex digits>.<vertex|pixel|compute|mesh>.views".to_owned()
        });
        let declared = declared.and_then(|(hash, stage, _)| {
            let key = (hash, stage);
            if !files.contains_key(&key) {
                return Err(format!(
                    "a declaration of structure views with no usable {}.{}.dxil beside it",
                    key.0, key.1
                ));
            }
            let text = entry.read_text()?;
            match parse_views(&text) {
                Ok((views, heap)) => {
                    let file = files.get_mut(&key).expect("checked above");
                    file.views = views;
                    file.heap = heap;
                    Ok(())
                }
                Err(why) => {
                    // The container was written to trace these views: without them it is not used.
                    let name = files.remove(&key).map(|f| f.path.display().to_string()).unwrap_or_default();
                    Err(format!("{why}; the replacement {name} beside it is not used"))
                }
            }
        });
        if let Err(why) = declared {
            refused += 1;
            tracing::warn!(file = %entry.display_path().display(), "shader replacement refused: {why}; the translation is used");
        }
    }
    for entry in interfaces {
        let name = entry.file_name();
        let declared = key(name, ".interface")
            .ok_or_else(|| "not named <16 lower-case hex digits>.<vertex|pixel|compute|mesh>.interface".to_owned())
            .and_then(|(hash, stage, _)| {
                let key = (hash, stage);
                if !files.contains_key(&key) {
                    return Err(format!("an interface with no usable {}.{}.dxil beside it", key.0, key.1));
                }
                let text = entry.read_text()?;
                let interface = parse_interface(&text)?;
                files.get_mut(&key).expect("checked above").interface = Some(interface);
                Ok(())
            });
        if let Err(why) = declared {
            refused += 1;
            tracing::warn!(file = %entry.display_path().display(), "shader replacement interface refused: {why}");
        }
    }
    for (suffix, entries_group, kind_id) in [
        (".cbvs", cbvs, 0u8),
        (".srvs", srvs, 1u8),
        (".tsrvs", tsrvs, 2u8),
        (".tuavs", tuavs, 3u8),
    ] {
        for entry in entries_group {
            let name = entry.file_name();
            let declared = key(name, suffix)
                .ok_or_else(|| format!("not named <16 lower-case hex digits>.<stage>{suffix}"))
                .and_then(|(hash, stage, _)| {
                    let key = (hash, stage);
                    if !files.contains_key(&key) {
                        return Err(format!("sidecar with no usable {}.{}.dxil beside it", key.0, key.1));
                    }
                    let text = entry.read_text()?;
                    let file = files.get_mut(&key).expect("checked above");
                    match kind_id {
                        0 => file.cbvs = parse_cbvs(&text)?,
                        1 => {
                            let (sh, v) = parse_srvs(&text)?;
                            file.srv_shift_dword = Some(sh);
                            file.srvs = v;
                        }
                        2 => {
                            let (sh, v) = parse_tsrvs(&text)?;
                            file.tsrv_shift_dword = sh;
                            file.tsrvs = v;
                        }
                        3 => {
                            if stage != "compute" && stage != "pixel" {
                                return Err(".tuavs is only valid on compute or pixel stages".to_owned());
                            }
                            let (sh, v) = parse_tuavs(&text)?;
                            file.tuav_shift_dword = sh;
                            file.tuavs = v;
                        }
                        _ => unreachable!(),
                    }
                    Ok(())
                });
            if let Err(why) = declared {
                refused += 1;
                if let Some((hash, stage, _)) = key(name, suffix) {
                    files.remove(&(hash, stage));
                }
                tracing::warn!(file = %entry.display_path().display(), "shader replacement refused: {why}; the translation is used");
            }
        }
    }
    let bad_shifts: Vec<_> = files
        .iter()
        .filter_map(|(k, f)| f.validate_shifts().err().map(|e| (*k, e)))
        .collect();
    for (k, why) in bad_shifts {
        refused += 1;
        if let Some(f) = files.remove(&k) {
            tracing::warn!(file = %f.path.display(), "shader replacement refused: {why}; the translation is used");
        }
    }
    REFUSED.fetch_add(refused, Relaxed);
    tracing::info!(
        source,
        usable = files.len(),
        with_structure_views = files.values().filter(|f| !f.views.is_empty()).count(),
        with_interface = files.values().filter(|f| f.interface.is_some()).count(),
        refused,
        "shader replacements: loaded"
    );
    Ok(files)
}

/// The file names of `paths` (those that are not valid Unicode left out).
fn file_names(paths: &[PathBuf]) -> Vec<String> {
    paths.iter().filter_map(|p| p.file_name()?.to_str().map(str::to_owned)).collect()
}

/// Whether `name` is an HLSL source, by its extension in any case.
fn is_hlsl(name: &str) -> bool {
    Path::new(name).extension().is_some_and(|e| e.eq_ignore_ascii_case("hlsl"))
}

/// Why a folder that gave no usable replacement deserves a warning: every
/// program then runs as translated, and the ray tracing programs among them
/// (the distant shadow traces, the shadow rays, the VBuffer trace) walk the
/// console's own structures, which nothing builds under host ray tracing, so
/// their effects silently miss (`rt::walks_unbuilt`). The usual cause is
/// naming the HLSL sources (`shaders\replace`) in place of the compiled
/// folder the build writes (`target\shader-replace`). `None` when something
/// is usable.
fn nothing_usable(usable: usize, names: &[String]) -> Option<String> {
    if usable > 0 {
        return None;
    }
    let sources = names.iter().filter(|n| is_hlsl(n)).count();
    Some(if sources > 0 {
        format!(
            "no usable replacement: the folder holds {sources} HLSL sources (.hlsl), not compiled .dxil files; \
             name the compiled folder the build writes (target\\shader-replace, or bin\\shader-replace in the \
             package). Without them ray traced shadows and reflections are missing"
        )
    } else {
        "no usable replacement in the folder: every program runs as translated, and ray traced shadows and \
         reflections are missing (LARP_SHADER_REPLACE=0 is the way to run without them on purpose)"
            .to_owned()
    })
}

/// The (hash, stage name, stage) a file of the folder is for, by its name:
/// `<16 lower-case hex digits>.<stage><suffix>`.
fn key(name: &str, suffix: &str) -> Option<(ReplacementHash, &'static str, ShaderKind)> {
    name.strip_suffix(suffix)
        .and_then(|stem| stem.split_once('.'))
        .and_then(|(hash, stage)| {
            let hash = ReplacementHash::parse(hash)?;
            STAGES.iter().find(|s| s.0 == stage).map(|s| (hash, s.0, s.1))
        })
}

/// The structure views a `.views` file declares: one per line, `<k> <root
/// parameter> <dword>` (decimal; `#` begins a comment), `k` below
/// `RTAS_VIEWS` and each at most once, the dword a multiple of 8 (a view
/// descriptor is 32 bytes), optionally followed by the word `positions`
/// ([`View`]); and a line `heap` for a replacement that also picks
/// structures from the view heap. Whether it has that line.
fn parse_views(text: &str) -> Result<(Vec<View>, bool), String> {
    let mut views: Vec<View> = Vec::new();
    let mut heap = false;
    for (n, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or_default().trim();
        if line.is_empty() {
            continue;
        }
        if line == "heap" {
            heap = true;
            continue;
        }
        let bad =
            |what: &str| format!("line {}: {what} (a line is `<k> <root parameter> <dword>` [positions])", n + 1);
        let mut words: Vec<&str> = line.split_whitespace().collect();
        let positions = words.len() == 4 && words[3] == "positions";
        if positions {
            words.pop();
        }
        let words: Vec<u32> = words
            .into_iter()
            .map(str::parse)
            .collect::<Result<_, _>>()
            .map_err(|_| bad("not three decimal numbers"))?;
        let &[k, slot, dword] = words.as_slice() else {
            return Err(bad("not three numbers"));
        };
        if k >= u32::from(RTAS_VIEWS) {
            return Err(bad(&format!("structure view {k}: there are {RTAS_VIEWS} (t{SLOT_RTAS}..)")));
        }
        let slot = u8::try_from(slot).map_err(|_| bad(&format!("root parameter {slot}")))?;
        if dword % 8 != 0 {
            return Err(bad(&format!("dword {dword} is not the start of a descriptor (a multiple of 8)")));
        }
        if views.iter().any(|v| u32::from(v.k) == k) {
            return Err(bad(&format!("structure view {k} declared twice")));
        }
        views.push(View { k: k as u8, slot, dword, positions });
    }
    if views.is_empty() {
        return Err("it declares no structure view".to_owned());
    }
    Ok((views, heap))
}

/// What an `.interface` file declares ([`Interface`]).
fn parse_interface(text: &str) -> Result<Interface, String> {
    let mut f = Interface::default();
    for (n, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or_default().trim();
        if line.is_empty() {
            continue;
        }
        let bad = |what: &str| format!("line {}: {what}", n + 1);
        let words: Vec<&str> = line.split_whitespace().collect();
        match words.as_slice() {
            ["user", index, "group-base"] => {
                let index = index.parse().map_err(|_| bad("not a decimal user-data dword"))?;
                if f.group_base.replace(index).is_some() {
                    return Err(bad("the group base declared twice"));
                }
            }
            ["strides"] => f.strides = true,
            ["sampler", at, w @ ..] if (4..=5).contains(&w.len()) => {
                let at: usize = at.parse().map_err(|_| bad("not a decimal sampler number"))?;
                if at != f.samplers.len() {
                    return Err(bad(&format!("sampler {at} where s{} comes next", f.samplers.len())));
                }
                let compare = match w.get(4) {
                    None => false,
                    Some(&"compare") => true,
                    Some(_) => return Err(bad("the word after the sampler's four is not `compare`")),
                };
                let mut words = [0u32; 4];
                for (k, word) in w[..4].iter().enumerate() {
                    words[k] = u32::from_str_radix(word.trim_start_matches("0x"), 16)
                        .map_err(|_| bad("a sampler word that is not hex"))?;
                }
                f.samplers.push((words, compare));
            }
            _ => {
                return Err(bad(
                    "not `user <index> group-base`, `strides` or `sampler <n> <four hex words> [compare]`",
                ));
            }
        }
    }
    Ok(f)
}

/// One `.dxil` entry (from disk or embedded table): its key (hash, stage) and parsed [`File`].
fn load_entry(entry: &SourceEntry) -> Result<((ReplacementHash, &'static str), File), String> {
    let name = entry.file_name();
    let Some((hash, stage, kind)) = key(name, ".dxil") else {
        return Err(
            "not named <16 lower-case hex digits>.<vertex|pixel|compute|mesh>.dxil (or .views, a declaration)".to_owned()
        );
    };
    let mut bytes = entry.read_bytes()?;
    let c = Container::parse(&bytes).map_err(|e| format!("its container does not parse ({e})"))?;
    if c.size != bytes.len() {
        return Err(format!("{} bytes, its container {}", bytes.len(), c.size));
    }
    let part = c.part(FourCC::DXIL).ok_or("a container without a DXIL part")?;
    let program = DxilProgram::parse(part.data).map_err(|e| format!("its DXIL part does not parse: {e}"))?;
    if program.kind != kind {
        return Err(format!("a {:?} program, named {stage}", program.kind));
    }
    if c.part(FourCC::RTS0).is_some() {
        return Err("it has a root signature of its own (RTS0); the host's is made from the translation".to_owned());
    }
    let bindings = bindings(&c)?;
    let digest = larp_shader::emit::container_digest(&bytes);
    let digest_set = bytes[4..20] != digest;
    if digest_set {
        bytes[4..20].copy_from_slice(&digest);
    }
    let file = File {
        path: entry.display_path(),
        bytes,
        digest_set,
        bindings,
        views: Vec::new(),
        heap: false,
        interface: None,
        cbvs: Vec::new(),
        srvs: Vec::new(),
        srv_shift_dword: None,
        tsrvs: Vec::new(),
        tsrv_shift_dword: None,
        tuavs: Vec::new(),
        tuav_shift_dword: None,
    };
    Ok(((hash, stage), file))
}

/// The resources a container binds by register (`PSV0`: the runtime
/// info's size and the info, the resource count, the record size, the
/// records, each starting type, space, lower and upper register, from
/// version 1 (24-byte records) then the resource kind and flags).
fn bindings(c: &Container) -> Result<Vec<Binding>, String> {
    let psv = c.part(FourCC::PSV0).ok_or("no PSV0 part: its bindings cannot be checked")?.data;
    let word = |at: usize| {
        psv.get(at..at + 4)
            .map(|b| u32::from_le_bytes(b.try_into().expect("4 bytes")))
            .ok_or_else(|| "a PSV0 part cut short".to_owned())
    };
    let info = word(0)? as usize;
    let count = word(4 + info)? as usize;
    if count == 0 {
        return Ok(Vec::new());
    }
    let stride = word(8 + info)? as usize;
    if stride < 16 {
        return Err(format!("PSV0 resource records of {stride} bytes"));
    }
    (0..count)
        .map(|i| {
            let at = 12 + info + i * stride;
            let resource_kind = if stride >= 24 { Some(word(at + 16)?) } else { None };
            Ok(Binding {
                kind: word(at)?,
                space: word(at + 4)?,
                lower: word(at + 8)?,
                upper: word(at + 12)?,
                structure: resource_kind == Some(KIND_STRUCTURE),
                resource_kind,
            })
        })
        .collect()
}

/// Whether the host's root signature declares register `register` of
/// binding `b`'s kind for a stage translated as `host`
/// (`pipeline::host::HostPipeline::new`): user data as root constants at
/// `b0 space0`, root views at `b/t/u<root parameter> space1` (SRVs and UAVs
/// are raw views or, the layer's own, root descriptors), immediate samplers
/// at `s<n> space0`. A structure binds only at a host structure's slot
/// (`t<SLOT_RTAS + k>`), and nothing else does.
fn declared(host: &HostShader, b: &Binding, register: u32) -> bool {
    let root = |slots: &[u8]| b.space == ROOT_CBV_SPACE && u8::try_from(register).is_ok_and(|r| slots.contains(&r));
    let promoted_tsrv = || {
        b.space == larp_shader::emit::PROMOTED_TABLE_SRV_SPACE
            && u8::try_from(register).is_ok_and(|r| {
                host.promoted_table_srvs
                    .iter()
                    .any(|&(t_reg, _, _, shape)| t_reg == r && b.matches_shape(shape))
            })
    };
    let promoted_tuav = || {
        b.space == larp_shader::emit::PROMOTED_TABLE_SRV_SPACE
            && u8::try_from(register).is_ok_and(|r| {
                host.promoted_table_uavs
                    .iter()
                    .any(|&(u_reg, _, _, shape)| u_reg == r && b.matches_shape(shape))
            })
    };
    match b.kind {
        2 => {
            (b.space == USER_DATA_SPACE && register == 0 && host.user_data_dwords() > 0) || root(&host.root_cbvs)
        }
        3 => promoted_tsrv(),
        4 => {
            (root(&host.root_srvs) && u8::try_from(register).is_ok_and(is_rtas_slot) == b.structure)
                || (!b.structure && promoted_tsrv())
        }
        6 => promoted_tuav(),
        7 => root(&host.root_uavs) || promoted_tuav(),
        1 => b.space == SAMPLER_SPACE && (register as usize) < host.static_samplers.len(),
        _ => false,
    }
}

fn parse_shape(s: &str) -> Result<u8, String> {
    match s {
        "tex1d" => Ok(1),
        "tex1du" => Ok(1 | 0x80),
        "tex2d" => Ok(2),
        "tex2du" => Ok(2 | 0x80),
        "tex2dms" => Ok(3),
        "tex3d" => Ok(4),
        "tex3du" => Ok(4 | 0x80),
        "texcube" => Ok(5),
        "tex1darray" => Ok(6),
        "tex2darray" => Ok(7),
        "tex2darrayu" => Ok(7 | 0x80),
        "tex2dmsarray" => Ok(8),
        "buf" => Ok(10),
        "bufu" => Ok(10 | 0x80),
        "raw" => Ok(11),
        "rawu" => Ok(11 | 0x80),
        _ => Err(format!("unknown shape `{s}`")),
    }
}

fn parse_cbvs(text: &str) -> Result<Vec<(u8, u8, u32)>, String> {
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or_default().trim();
        if line.is_empty() {
            continue;
        }
        let w: Vec<&str> = line.split_whitespace().collect();
        let &[b_s, slot_s, entry_s] = w.as_slice() else {
            return Err(format!("line {}: expected `<b_reg> <table_slot> <entry>`", n + 1));
        };
        let b_reg: u8 = b_s.parse().map_err(|_| format!("line {}: bad b_reg", n + 1))?;
        let slot: u8 = slot_s.parse().map_err(|_| format!("line {}: bad slot", n + 1))?;
        let entry: u32 = entry_s.parse().map_err(|_| format!("line {}: bad entry", n + 1))?;
        if b_reg < larp_shader::emit::PROMOTED_CBV_BASE {
            return Err(format!("line {}: b{b_reg} below promoted base", n + 1));
        }
        if out.iter().any(|x: &(u8, u8, u32)| x.0 == b_reg) {
            return Err(format!("line {}: duplicate b{b_reg}", n + 1));
        }
        out.push((b_reg, slot, entry));
    }
    Ok(out)
}

fn parse_srvs(text: &str) -> Result<(u32, Vec<(u8, u8, u32, u32)>), String> {
    let mut shift = None;
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or_default().trim();
        if line.is_empty() {
            continue;
        }
        let w: Vec<&str> = line.split_whitespace().collect();
        if let ["shift", dw_s] = w.as_slice() {
            let dw: u32 = dw_s.parse().map_err(|_| format!("line {}: bad shift dword", n + 1))?;
            if dw >= 32 || shift.replace(dw).is_some() {
                return Err(format!("line {}: invalid or duplicate shift", n + 1));
            }
            continue;
        }
        let &[t_s, slot_s, entry_s, bytes_s] = w.as_slice() else {
            return Err(format!("line {}: expected `<t_reg> <table_slot> <entry> <max_bytes>`", n + 1));
        };
        let t_reg: u8 = t_s.parse().map_err(|_| format!("line {}: bad t_reg", n + 1))?;
        let slot: u8 = slot_s.parse().map_err(|_| format!("line {}: bad slot", n + 1))?;
        let entry: u32 = entry_s.parse().map_err(|_| format!("line {}: bad entry", n + 1))?;
        let max_bytes: u32 = bytes_s.parse().map_err(|_| format!("line {}: bad max_bytes", n + 1))?;
        if t_reg < 128 || t_reg >= SLOT_RTAS || !(16..=65536).contains(&max_bytes) {
            return Err(format!("line {}: t{t_reg} or max_bytes {max_bytes} out of range", n + 1));
        }
        if out.iter().any(|x: &(u8, u8, u32, u32)| x.0 == t_reg) {
            return Err(format!("line {}: duplicate t{t_reg}", n + 1));
        }
        out.push((t_reg, slot, entry, max_bytes));
    }
    let shift = shift.ok_or_else(|| "missing `shift <dword>` in .srvs".to_owned())?;
    Ok((shift, out))
}

fn parse_tsrvs(text: &str) -> Result<(Option<u32>, Vec<(u8, u8, u32, u8)>), String> {
    let mut shift = None;
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or_default().trim();
        if line.is_empty() {
            continue;
        }
        let w: Vec<&str> = line.split_whitespace().collect();
        if let ["shift", dw_s] = w.as_slice() {
            let dw: u32 = dw_s.parse().map_err(|_| format!("line {}: bad shift dword", n + 1))?;
            if dw >= 32 || shift.replace(dw).is_some() {
                return Err(format!("line {}: invalid or duplicate shift", n + 1));
            }
            continue;
        }
        let &[t_s, slot_s, entry_s, shape_s] = w.as_slice() else {
            return Err(format!("line {}: expected `<t_reg> <table_slot> <entry> <shape>`", n + 1));
        };
        let t_reg: u8 = t_s.parse().map_err(|_| format!("line {}: bad t_reg", n + 1))?;
        let slot: u8 = slot_s.parse().map_err(|_| format!("line {}: bad slot", n + 1))?;
        let entry: u32 = entry_s.parse().map_err(|_| format!("line {}: bad entry", n + 1))?;
        let shape = parse_shape(shape_s).map_err(|e| format!("line {}: {e}", n + 1))?;
        if shape == 11 && t_reg >= 16 {
            return Err(format!("line {}: raw t{t_reg} must be < 16", n + 1));
        }
        if out.iter().any(|x: &(u8, u8, u32, u8)| x.0 == t_reg) {
            return Err(format!("line {}: duplicate t{t_reg}", n + 1));
        }
        out.push((t_reg, slot, entry, shape));
    }
    Ok((shift, out))
}

fn parse_tuavs(text: &str) -> Result<(Option<u32>, Vec<(u8, u8, u32, u8)>), String> {
    let mut shift = None;
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or_default().trim();
        if line.is_empty() {
            continue;
        }
        let w: Vec<&str> = line.split_whitespace().collect();
        if let ["shift", dw_s] = w.as_slice() {
            let dw: u32 = dw_s.parse().map_err(|_| format!("line {}: bad shift dword", n + 1))?;
            if dw >= 32 || shift.replace(dw).is_some() {
                return Err(format!("line {}: invalid or duplicate shift", n + 1));
            }
            continue;
        }
        let &[u_s, slot_s, entry_s, shape_s] = w.as_slice() else {
            return Err(format!("line {}: expected `<u_reg> <table_slot> <entry> <shape>`", n + 1));
        };
        let u_reg: u8 = u_s.parse().map_err(|_| format!("line {}: bad u_reg", n + 1))?;
        let slot: u8 = slot_s.parse().map_err(|_| format!("line {}: bad slot", n + 1))?;
        let entry: u32 = entry_s.parse().map_err(|_| format!("line {}: bad entry", n + 1))?;
        let shape = parse_shape(shape_s).map_err(|e| format!("line {}: {e}", n + 1))?;
        if shape & 0x7f == 11 && u_reg >= 16 {
            return Err(format!("line {}: raw u{u_reg} must be < 16", n + 1));
        }
        if out.len() >= 16 || out.iter().any(|x: &(u8, u8, u32, u8)| x.0 == u_reg) {
            return Err(format!("line {}: duplicate or too many u{u_reg}", n + 1));
        }
        out.push((u_reg, slot, entry, shape));
    }
    Ok((shift, out))
}

/// What the host declares for a stage translated as `host`, for the log.
fn interface(host: &HostShader) -> String {
    let slots = |s: &[u8]| s.iter().map(u8::to_string).collect::<Vec<_>>().join(",");
    let user = host
        .user_data
        .iter()
        .map(|u| format!("{}:{}/{:?}/{}", u.index, u.slot, u.root, u.dword))
        .collect::<Vec<_>>()
        .join(" ");
    let (structures, raw): (Vec<u8>, Vec<u8>) = host.root_srvs.iter().partition(|&&s| is_rtas_slot(s));
    format!(
        "user data b0 space0 {} dwords [dword:root parameter/type/dword {user}]; root CBVs b space1 [{}]; raw SRVs t \
         space1 [{}]; structures t space1 [{}]; raw UAVs u space1 [{}]; immediate samplers s0..s{} space0",
        host.user_data_dwords(),
        slots(&host.root_cbvs),
        slots(&raw),
        slots(&structures),
        slots(&host.root_uavs),
        host.static_samplers.len() as i64 - 1,
    )
}

/// The declared structure views, for the log: `t<slot>=<root parameter>/<dword>`, and
/// `+positions` for one declared with them.
fn views_text(views: &[View]) -> String {
    if views.is_empty() {
        return "none declared".to_owned();
    }
    let positions = |v: &View| {
        if v.positions {
            format!("+positions(u{},u{})", crate::rt::SLOT_INSTANCES + v.k, crate::rt::SLOT_POOL)
        } else {
            String::new()
        }
    };
    views
        .iter()
        .map(|v| format!("t{}={}/{}{}", SLOT_RTAS + v.k, v.slot, v.dword, positions(v)))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whether a container binds the positions' pool (`u<SLOT_POOL> space1`).
fn reads_positions(file: &File) -> bool {
    file.bindings.iter().any(|b| {
        b.kind == 7 && b.space == ROOT_CBV_SPACE && (b.lower..=b.upper).contains(&u32::from(crate::rt::SLOT_POOL))
    })
}

/// vkd3d-proton's hash of a shader (`vkd3d_shader_hash`, FNV-1 over the
/// bytes): the name of its dumps (`VKD3D_SHADER_DUMP_PATH`).
fn fnv1(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &b| h.wrapping_mul(0x0000_0100_0000_01b3) ^ u64::from(b))
}

/// `host` with the structure views `views` declared as the translation of a
/// substituted walk declares them (`emit::sites`): root SRV `SLOT_RTAS + k`,
/// and a user-data dword of kind `USER_RTAS + k` naming the view's table and
/// dword, at the first dword after the translation's last (so the root
/// constants, `user_data_dwords`, cover it). A view the translation already
/// declares must be declared at the same place; why not otherwise.
fn with_views(host: &HostShader, views: &[View]) -> Result<HostShader, String> {
    let mut with = host.clone();
    for v in views {
        let root = RootType::Other(USER_RTAS + u32::from(v.k));
        if let Some(u) = host.user_data.iter().find(|u| u.root == root) {
            if (u.slot, u.dword) != (v.slot, v.dword) {
                return Err(format!(
                    "it declares structure view {} at root parameter {} dword {}, the translation at root parameter {} \
                     dword {}",
                    v.k, v.slot, v.dword, u.slot, u.dword
                ));
            }
        } else {
            let index = with.user_data.iter().map(|u| u.index + 1).max().unwrap_or(0);
            with.user_data.push(UserData { index, slot: v.slot, root, dword: v.dword });
        }
        let slot = SLOT_RTAS + v.k;
        if !with.root_srvs.contains(&slot) {
            with.root_srvs.push(slot);
        }
        if v.positions {
            for slot in [crate::rt::SLOT_INSTANCES + v.k, crate::rt::SLOT_POOL, SLOT_RT_COUNTS] {
                if !with.root_uavs.contains(&slot) {
                    with.root_uavs.push(slot);
                }
            }
        }
    }
    Ok(with)
}

// Known structured -O3 `191ecaed66eea3b1.compute.dxil` builds (40,636 bytes,
// DXC 1.8.2502.11 and Windows SDK 10.0.26100.0, cs_6_6, -Qstrip_reflect).
// These do not trigger the #249 NVIDIA 616-620 compiler OOM (#939).
const STRUCTURED_SHADOW_DXC18: [u8; 16] = [
    0x81, 0xe6, 0xd9, 0xbc, 0xb4, 0xe0, 0x88, 0x58, 0x03, 0xea, 0x12, 0x92, 0xe8, 0x74, 0x84, 0xa3,
];
const STRUCTURED_SHADOW_WINSDK: [u8; 16] = [
    0x6f, 0xb8, 0xd1, 0x0f, 0x4b, 0xe5, 0xb7, 0x3e, 0xb4, 0xad, 0x39, 0xf9, 0x53, 0x4c, 0x2d, 0x9a,
];

const STRUCTURED_SHADOW_COMPACT: [u8; 16] = [
    0xc8, 0x42, 0x39, 0x77, 0xa2, 0x7a, 0x04, 0xf6, 0x29, 0xdd, 0xd9, 0xfd, 0xe6, 0x84, 0x95, 0xfc,
];

fn structured_shadow(bytes: &[u8]) -> bool {
    bytes.len() >= 20
        && (bytes[4..20] == STRUCTURED_SHADOW_COMPACT
            || bytes[4..20] == STRUCTURED_SHADOW_DXC18
            || bytes[4..20] == STRUCTURED_SHADOW_WINSDK)
}

fn skip_nvidia_shadow_oom_for_version(version: u32, env_override: Option<&str>, structured: bool, warn: bool) -> bool {
    match env_override.map(str::trim) {
        Some("1") => return false,
        Some("0") => return true,
        _ => {}
    }
    if structured {
        return false;
    }
    if version >= 61600 {
        if warn {
            tracing::warn!(
                hash = "191ecaed66eea3b1",
                driver = format_args!("{}.{:02}", version / 100, version % 100),
                "shader replacement skipped on NVIDIA 616+ driver to avoid compiler OOM (#249); falling back to translated shader (set LARP_NVIDIA_SHADOW_REPLACE=1 to force)"
            );
        }
        return true;
    }
    false
}

fn skip_nvidia_shadow_oom_now(warn: bool) -> bool {
    let env_val = std::env::var("LARP_NVIDIA_SHADOW_REPLACE").ok();
    let structured = file("191ecaed66eea3b1", "compute").is_some_and(|f| structured_shadow(&f.bytes));
    let Some(version) = crate::host::host().and_then(|h| h.nvidia_driver_version()) else {
        return matches!(env_val.as_deref().map(str::trim), Some("0"));
    };
    skip_nvidia_shadow_oom_for_version(version, env_val.as_deref(), structured, warn)
}

/// Checks whether the `191ecaed66eea3b1` replacement shader should be skipped
/// on native Windows NVIDIA drivers in the affected `616.00..621.00` range
/// (issue #249 compiler OOM), unless overridden via `LARP_NVIDIA_SHADOW_REPLACE`.
fn skip_nvidia_shadow_oom(hash: &str, stage: &str) -> bool {
    stage == "compute" && hash == "191ecaed66eea3b1" && skip_nvidia_shadow_oom_now(true)
}

/// Puts the replacement for program `hash` of `stage`, if the folder has a
/// usable one, in place of `host`'s code, with the structure views it
/// declares added to the interface. The file's path when it did.
fn bundle_tsrvs() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::switch_on("LARP_REPLACE_TSRV_BUNDLE"))
}

pub fn apply(hash: &str, stage: &str, host: &mut HostShader) -> Option<&'static Path> {
    if skip_nvidia_shadow_oom(hash, stage) {
        return None;
    }
    let file = file(hash, stage)?;
    if file.uses_promoted_bindings() && !crate::pipeline::promote_bindings_enabled() {
        return None;
    }
    let mut with = match with_views(host, &file.views) {
        Ok(with) => with,
        Err(why) => {
            REFUSED.fetch_add(1, Relaxed);
            tracing::warn!(
                hash,
                stage,
                file = %file.path.display(),
                "shader replacement refused: {why}; the translation is used"
            );
            return None;
        }
    };
    let had_abi_opt = !with.promoted_cbvs.is_empty()
        || !with.promoted_srvs.is_empty()
        || !with.promoted_table_srvs.is_empty()
        || !with.promoted_table_uavs.is_empty()
        || with.packed_shifts;
    if !with.promoted_cbvs.is_empty() {
        with.root_cbvs.retain(|&s| s < larp_shader::emit::PROMOTED_CBV_BASE);
        if !with.root_srvs.contains(&larp_shader::emit::SLOT_TABLES) {
            with.root_srvs.push(larp_shader::emit::SLOT_TABLES);
        }
        with.promoted_cbvs.clear();
    }
    if !with.promoted_srvs.is_empty() || !with.promoted_table_srvs.is_empty() || !with.promoted_table_uavs.is_empty() {
        with.root_srvs.retain(|&s| {
            !(s >= larp_shader::emit::PROMOTED_SRV_BASE && s < larp_shader::emit::sites::SLOT_RTAS)
        });
        with.user_data
            .retain(|u| u.root != RootType::Other(larp_shader::emit::USER_PROMOTED_SRV_SHIFTS));
        if !with.root_srvs.contains(&larp_shader::emit::SLOT_TABLES) {
            with.root_srvs.push(larp_shader::emit::SLOT_TABLES);
        }
        with.promoted_srvs.clear();
        with.promoted_table_srvs.clear();
        with.promoted_table_uavs.clear();
        with.promoted_bundle = 0;
    }
    with.promoted_samplers.clear();
    if had_abi_opt {
        with.packed_shifts = false;
        if with.root_srvs.contains(&larp_shader::emit::SLOT_TABLES)
            && !with.root_srvs.contains(&larp_shader::emit::SLOT_SHIFTS)
        {
            with.root_srvs.push(larp_shader::emit::SLOT_SHIFTS);
        }
    }
    let binds_shifts = file.bindings.iter().any(|b| {
        b.kind == 4
            && b.space == ROOT_CBV_SPACE
            && (b.lower..=b.upper).contains(&u32::from(larp_shader::emit::SLOT_SHIFTS))
    });
    if !binds_shifts {
        with.root_srvs.retain(|&s| s != larp_shader::emit::SLOT_SHIFTS);
    }
    let binds_tables = file.bindings.iter().any(|b| {
        b.kind == 4
            && b.space == ROOT_CBV_SPACE
            && (b.lower..=b.upper).contains(&u32::from(larp_shader::emit::SLOT_TABLES))
    });
    if !binds_tables {
        with.root_srvs.retain(|&s| s != larp_shader::emit::SLOT_TABLES);
    }
    for &(b_reg, table_slot, entry) in &file.cbvs {
        if !with.root_cbvs.contains(&b_reg) {
            with.root_cbvs.push(b_reg);
        }
        with.promoted_cbvs.push((b_reg, table_slot, entry));
    }
    let needs_raw_shift = !file.srvs.is_empty()
        || file.tsrvs.iter().any(|&(_, _, _, sh)| sh == 11)
        || file.has_raw_tuavs();
    if file.has_raw_tuavs() {
        with.raw_uav_shift_base = file.raw_uav_shift_base();
    }
    if needs_raw_shift {
        let Some(shift_dw) = file.shift_dword() else {
            REFUSED.fetch_add(1, Relaxed);
            return None;
        };
        if with.user_data.iter().any(|u| u.index == shift_dw) {
            REFUSED.fetch_add(1, Relaxed);
            tracing::warn!(
                hash,
                stage,
                file = %file.path.display(),
                shift_dw,
                "shader replacement refused: .srvs/.tsrvs/.tuavs shift dword {shift_dw} collides with existing user_data; the translation is used"
            );
            return None;
        }
        with.user_data.push(UserData {
            index: shift_dw,
            slot: 0,
            root: RootType::Other(larp_shader::emit::USER_PROMOTED_SRV_SHIFTS),
            dword: 0,
        });
    }
    for &(t_reg, table_slot, entry, max_bytes) in &file.srvs {
        if !with.root_srvs.contains(&t_reg) {
            with.root_srvs.push(t_reg);
        }
        with.promoted_srvs.push((t_reg, table_slot, entry, max_bytes));
    }
    with.promoted_table_srvs.clone_from(&file.tsrvs);
    with.promoted_table_uavs.clone_from(&file.tuavs);
    let unbundled_dwords = with.user_data_dwords()
        + 2 * (with.root_cbvs.len() as u32 + with.root_srvs.len() as u32)
        + with.root_uavs.len() as u32
        + with.promoted_table_srvs.len() as u32
        + u32::from(!with.promoted_table_uavs.is_empty());
    let bundle = bundle_tsrvs() || unbundled_dwords > larp_shader::emit::ROOT_SIGNATURE_DWORDS;
    with.promoted_bundle = file.tsrv_bundle(bundle);
    let undeclared = file.bindings.iter().find_map(|b| {
        let unbounded = b.upper < b.lower || b.upper - b.lower >= 256;
        (unbounded || (b.lower..=b.upper).any(|r| !declared(&with, b, r))).then_some(b)
    });
    if let Some(b) = undeclared {
        REFUSED.fetch_add(1, Relaxed);
        tracing::warn!(
            hash,
            stage,
            file = %file.path.display(),
            "shader replacement refused: it binds {b}, which the host does not declare for this program (it \
             declares: {}); the translation is used",
            interface(&with)
        );
        return None;
    }
    *host = with;
    host.dxil = file.bytes.clone();
    // The replacement's own code says how it reads its views: no place is
    // shown an unsigned twin for it (`crate::halves`).
    host.half_views.clear();
    host.half_accesses = 0;
    // And it takes every entry of its tables as a view's slot alone: none
    // is named by its bytes' place for it
    // (`larp_shader::emit::BYTES_IN_HEAP`).
    host.slot_views = host
        .user_data
        .iter()
        .filter(|u| u.root == RootType::Table)
        .map(|u| (u.slot, larp_shader::emit::EVERY_ENTRY))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    // (nor are the translation's meetings its)
    host.lds_meetings = [0; 2];
    REPLACED.fetch_add(1, Relaxed);
    if file.heap {
        let mut heap = HEAP.lock().unwrap_or_else(|e| e.into_inner());
        let hash = ReplacementHash::parse(hash).expect("file() validated the replacement hash");
        if !heap.contains(&hash) {
            heap.push(hash);
        }
    }
    tracing::info!(
        hash,
        stage,
        file = %file.path.display(),
        size = file.bytes.len(),
        blake3 = %&blake3::hash(&file.bytes).to_hex()[..16],
        vkd3d_hash = format_args!("{:016x}", fnv1(&file.bytes)),
        digest = if file.digest_set { "set (the file's did not match)" } else { "kept" },
        structure_views = %views_text(&file.views),
        heap_structures = file.heap,
        positions = if reads_positions(file) { "read" } else { "not read" },
        interface = %interface(host),
        "shader replaced"
    );
    Some(&file.path)
}

/// Program `hash` of `stage` does not translate: said if the folder has a
/// replacement for it, which then is not used.
pub fn untranslated(hash: &str, stage: &str) {
    let Some(file) = file(hash, stage) else {
        return;
    };
    if file.interface.is_some() {
        // Its interface from the layout was refused: said there.
        return;
    }
    UNTRANSLATED.fetch_add(1, Relaxed);
    tracing::warn!(
        hash,
        stage,
        file = %file.path.display(),
        "shader replacement not used: the program does not translate, and its binding interface comes from the \
         translation"
    );
}

/// For program `hash` of `stage`, which does not translate, the interface
/// its replacement's `.interface` file asks for, if the folder has both: what
/// [`apply`] then puts the replacement in. Made from the console layout
/// `native`, as the translation binds the same parameters:
/// - user data for each `Constants` and `Table` parameter: dword `d` of the
///   parameter at index `user_data + d` (a parameter's ranges share it);
/// - the table lists `t<SLOT_TABLES>` when a table holds views;
/// - root descriptors (`Descriptor` parameters) as root views `b`, `t` or
///   `u<root parameter> space1` by the kind the used-resource list gives (a
///   root UAV gets no bias dword: the replacement reads it from its start);
/// - what the file adds ([`Interface`]).
///
/// A program with a spilled user-data table is refused (its parameters'
/// dwords are not where the layout says), as is a layout parameter of another
/// kind.
pub fn without_translation(hash: &str, stage: &str, native: &NativeProgram) -> Option<HostShader> {
    let file = file(hash, stage)?;
    let f = file.interface.as_ref()?;
    let refuse = |why: String| {
        REFUSED.fetch_add(1, Relaxed);
        tracing::warn!(hash, stage, file = %file.path.display(), "shader replacement refused: {why}");
        None
    };
    if larp_shader::spill::is_spilled(native) {
        return refuse("the program does not translate and has a spilled user-data table".to_owned());
    }
    let mut host = HostShader {
        stage: native.stage,
        dxil: Vec::new(),
        user_data: Vec::new(),
        samplers: Vec::new(),
        static_samplers: Vec::new(),
        root_cbvs: Vec::new(),
        root_srvs: Vec::new(),
        root_uavs: Vec::new(),
        promoted_cbvs: Vec::new(),
        promoted_srvs: Vec::new(),
        promoted_table_srvs: Vec::new(),
        promoted_bundle: 0,
        promoted_samplers: Vec::new(),
        promoted_table_uavs: Vec::new(),
        raw_uav_shift_base: 0,
        packed_shifts: false,
        root_indexed_views: Vec::new(),
        half_views: Vec::new(),
        half_accesses: 0,
        lds_meetings: [0; 2],
        constant_reads: Vec::new(),
        slot_views: Vec::new(),
        ps_consumed_vtx: 0,
        ps_consumed_prim: 0,
        ps_mask_known: false,
        ms_vtx_mask: 0,
        ms_prim_mask: 0,
        ms_output_bytes: 0,
        ms_prune_eligible: false,
        wave32_split: false,
        early_depth: false,
    };
    for p in &native.layout {
        match p.root {
            RootType::Constants | RootType::Table => {
                for dword in 0..p.sgprs.max(1) {
                    let index = u32::from(p.user_data) + dword;
                    if !host.user_data.iter().any(|u| u.index == index) {
                        host.user_data.push(UserData { index, slot: p.slot, root: p.root, dword });
                    }
                }
            }
            RootType::Descriptor => {
                let kinds: Vec<ResourceType> =
                    native.used.iter().filter(|u| u.slot == p.slot && u.root == p.root).map(|u| u.kind).collect();
                let list = match kinds.first() {
                    Some(ResourceType::Cbv) => &mut host.root_cbvs,
                    Some(ResourceType::Srv) => &mut host.root_srvs,
                    Some(ResourceType::Uav) => &mut host.root_uavs,
                    _ => return refuse(format!("root descriptor parameter {} is read as {kinds:?}", p.slot)),
                };
                if !list.contains(&p.slot) {
                    list.push(p.slot);
                }
            }
            RootType::ImmediateSampler | RootType::ResourceHeap | RootType::SamplerHeap => {}
            RootType::Other(n) => return refuse(format!("a layout parameter of kind {n}")),
        }
    }
    let views_in_tables =
        native.used.iter().any(|u| u.root == RootType::Table && !matches!(u.kind, ResourceType::Sampler));
    if views_in_tables {
        host.root_srvs.push(SLOT_TABLES);
    }
    if f.strides {
        host.root_srvs.push(SLOT_STRIDES);
    }
    // The bytes each raw buffer view of the heap begins early by, as the
    // translation binds them for a program that reads views from tables or
    // the heap.
    if views_in_tables || f.strides {
        host.root_srvs.push(SLOT_SHIFTS);
    }
    if let Some(index) = f.group_base {
        if host.user_data.iter().any(|u| u.index == index) {
            return refuse(format!("user-data dword {index} is the layout's and the group base's"));
        }
        host.user_data.push(UserData { index, slot: 0, root: RootType::Other(USER_GROUP_BASE), dword: 0 });
    }
    for &(words, compare) in &f.samplers {
        let mut s = StaticSampler::from_words(words);
        if compare {
            s.filter |= 0x80;
        }
        host.samplers.push(words);
        host.static_samplers.push(s);
    }
    host.user_data.sort_by_key(|u| u.index);
    WITHOUT.fetch_add(1, Relaxed);
    tracing::debug!(
        hash,
        stage,
        file = %file.path.display(),
        interface = %interface(&host),
        "shader replacement: the program does not translate, the replacement's interface is made from the console \
         layout and its .interface file"
    );
    Some(host)
}

/// Whether the replacement in use for program `hash` picks structures from
/// the view heap (its `.views` file's `heap` line).
pub fn heap_structures(hash: &str) -> bool {
    ReplacementHash::parse(hash).is_some_and(|hash| {
        HEAP.lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&hash)
    })
}

/// Programs replaced, files refused and files for programs that do not
/// translate (and have no interface of their own), since the start.
pub fn counts() -> [u64; 3] {
    [REPLACED.load(Relaxed), REFUSED.load(Relaxed), UNTRANSLATED.load(Relaxed)]
}

/// The diagnostics report's line.
#[cfg(feature = "diagnostics")]
pub(crate) fn report() {
    let [replaced, refused, untranslated] = counts();
    let without_translation = WITHOUT.load(Relaxed);
    tracing::debug!(
        replaced,
        without_translation,
        refused,
        untranslated,
        "shader replacements since the start: programs replaced, of which without a translation (an interface \
         from the layout), files refused (when the folder was read or at the program's first use), files for \
         programs that do not translate"
    );
}

#[cfg(test)]
mod tests {
    use super::{faster_wanted, parse_interface, parse_views, read_embedded};

    #[test]
    fn the_faster_programs_are_for_nvidia_cards_unless_asked() {
        for (asked, nvidia, used) in [
            (None, true, true),
            (None, false, false),
            (Some(" 0 "), true, false),
            (Some("1"), false, true),
            (Some(""), false, false),
        ] {
            assert_eq!(faster_wanted(asked, nvidia), used, "{asked:?} {nvidia}");
        }
    }

    #[test]
    fn replacement_folder_is_looked_for_beside_the_exe_then_in_both_build_tree_layouts() {
        use std::path::Path;
        let repo = Path::new("repo");
        let target = repo.join("target");
        // `cargo build --release -p larp`: target\release\DarlingLucia.exe, and build.rs
        // writes target\shader-replace, one level up.
        let plain = target.join("release");
        assert_eq!(
            super::candidates(&plain),
            vec![
                plain.join("shader-replace"),
                target.join("shader-replace"),
                repo.join("shader-replace"),
            ]
        );
        // `--target x86_64-pc-windows-gnu`: target\<target>\release\DarlingLucia.exe,
        // two levels up, as before.
        let explicit = target.join("x86_64-pc-windows-gnu").join("release");
        assert_eq!(super::candidates(&explicit)[2], target.join("shader-replace"));
    }

    #[test]
    fn a_folder_of_sources_or_of_nothing_is_warned_about_and_a_usable_one_is_not() {
        let names = |list: &[&str]| list.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
        let sources = names(&["002e93a6cc2aa355.compute.hlsl", "002e93a6cc2aa355.compute.views"]);
        assert!(super::nothing_usable(0, &sources).is_some_and(|w| w.contains("1 HLSL sources") && w.contains("target\\shader-replace")));
        assert!(super::nothing_usable(0, &names(&[])).is_some_and(|w| w.contains("no usable replacement in the folder")));
        assert_eq!(super::nothing_usable(85, &sources), None);
        // Any case of the extension.
        assert!(super::nothing_usable(0, &names(&["002E93A6CC2AA355.COMPUTE.HLSL"])).is_some_and(|w| w.contains("1 HLSL sources")));
    }

    #[test]
    fn a_folder_of_hlsl_sources_reads_as_nothing_usable_and_its_names_give_the_hint() {
        let dir = std::env::temp_dir().join(format!("larp-shader-replace-sources-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["002e93a6cc2aa355.compute.hlsl", "02737aba304c298a.compute.HLSL", "002e93a6cc2aa355.compute.views"] {
            std::fs::write(dir.join(name), b"// source, not a container").unwrap();
        }
        let files = super::read(&dir).expect("a readable folder");
        let mut paths: Vec<std::path::PathBuf> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()).collect();
        paths.sort();
        let warning = super::nothing_usable(files.len(), &super::file_names(&paths));
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(files.is_empty());
        assert!(warning.is_some_and(|w| w.contains("2 HLSL sources") && w.contains("target\\shader-replace")));
    }

    #[test]
    fn embedded_empty_table_loads_without_disk_folder() {
        let map = read_embedded(&[]).expect("empty embedded table");
        assert!(map.is_empty());
    }

    #[test]
    fn parse_views_and_interface_work_from_memory() {
        let (views, heap) = parse_views("0 1 8 positions\nheap\n").expect("valid views");
        assert!(heap);
        assert_eq!(views.len(), 1);
        assert_eq!(views[0].slot, 1);
        assert_eq!(views[0].dword, 8);
        assert!(views[0].positions);

        let iface = parse_interface("user 2 group-base\nstrides\n").expect("valid interface");
        assert_eq!(iface.group_base, Some(2));
        assert!(iface.strides);
    }

    #[test]
    fn replacement_hash_uses_inline_u64_and_preserves_filename_format() {
        assert_eq!(
            std::mem::size_of::<super::ReplacementHash>(),
            std::mem::size_of::<u64>()
        );
        let hash = super::ReplacementHash::parse("191ecaed66eea3b1").unwrap();
        assert_eq!(hash.0, 0x191ecaed66eea3b1);
        assert_eq!(hash.to_string(), "191ecaed66eea3b1");

        assert!(super::ReplacementHash::parse("191ECAED66EEA3B1").is_none());
        assert!(super::ReplacementHash::parse("191ecaed66eea3").is_none());
        assert!(super::ReplacementHash::parse("191ecaed66eea3bZ").is_none());
        let (parsed, stage, _) = super::key("191ecaed66eea3b1.compute.dxil", ".dxil").unwrap();
        assert_eq!(parsed, hash);
        assert_eq!(stage, "compute");
        assert!(super::key("191ECAED66EEA3B1.compute.dxil", ".dxil").is_none());
    }

    #[test]
    fn folder_identity_tracks_source_tag_filenames_and_contents() {
        let dir = std::env::temp_dir().join(format!("larp-shader-replace-id-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("191ecaed66eea3b1.compute.dxil"), b"v1").unwrap();
        let disk = super::folder_identity(b"disk-dir", &dir);
        let env = super::folder_identity(b"env-dir", &dir);
        assert_ne!(disk, env);
        assert_eq!(disk, super::folder_identity(b"disk-dir", &dir));
        std::fs::write(dir.join("191ecaed66eea3b1.compute.dxil"), b"v2").unwrap();
        assert_ne!(disk, super::folder_identity(b"disk-dir", &dir));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn structured_shadow_accepts_known_digests_on_617_42() {
        let mut dxc18 = vec![0u8; 40_636];
        dxc18[4..20].copy_from_slice(&super::STRUCTURED_SHADOW_DXC18);
        assert!(super::structured_shadow(&dxc18));

        let mut winsdk = vec![0u8; 40_636];
        winsdk[4..20].copy_from_slice(&super::STRUCTURED_SHADOW_WINSDK);
        assert!(super::structured_shadow(&winsdk));

        let mut compact = vec![0u8; 30_840];
        compact[4..20].copy_from_slice(&super::STRUCTURED_SHADOW_COMPACT);
        assert!(super::structured_shadow(&compact));

        let mut legacy = vec![0u8; 40_636];
        legacy[4] = 0xAA;
        assert!(!super::structured_shadow(&legacy));

        // On 617.42 and 621.47 without env var: structured builds are NOT skipped; legacy builds ARE skipped.
        assert!(!super::skip_nvidia_shadow_oom_for_version(61742, None, true, false));
        assert!(super::skip_nvidia_shadow_oom_for_version(61742, None, false, false));
        assert!(!super::skip_nvidia_shadow_oom_for_version(62147, None, true, false));
        assert!(super::skip_nvidia_shadow_oom_for_version(62147, None, false, false));
        // Explicit env overrides still win.
        assert!(super::skip_nvidia_shadow_oom_for_version(61742, Some("0"), true, false));
        assert!(!super::skip_nvidia_shadow_oom_for_version(61742, Some("1"), false, false));
    }

    #[test]
    fn temporal_resolve2_cbvs_preserves_observe_rr_dispatch_slot_152() {
        let cbvs_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../shaders/replace/71883e40620a567a.compute.cbvs");
        let text = std::fs::read_to_string(&cbvs_path).expect("71883e40620a567a.compute.cbvs");
        let cbvs = super::parse_cbvs(&text).expect("parse 71883e40620a567a.compute.cbvs");
        // observe_rr_dispatch reads table slot 1, dword offset 152 (entry 19 = 152 / 8)
        // for camera matrices (120 dwords passed to crate::rr::note_view).
        assert!(cbvs.contains(&(129, 1, 19)), "missing b129 -> slot 1 entry 19 (dword 152): {cbvs:?}");
        assert_eq!(19u32 * 8, 152);
    }
}
