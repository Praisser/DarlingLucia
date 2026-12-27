//! Xbox Series shaders to host shaders.
//!
//! An Xbox Series shader is a standard DXBC container ([`dxbc`]). Its `DXIL`
//! part ([`dxil`]) may carry Xbox additions around the LLVM bitcode: an
//! `XDAT` table before it indexing blobs after it, among them `xbop`
//! (compiler options) and the zlib-compressed GFX10 code. The bitcode may use
//! console-only intrinsics, so the GFX10 code is translated in general.

pub mod bvh;
pub mod dxbc;
pub mod dxil;
pub mod emit;
pub mod gfx10;
pub mod io;
pub mod ir;
pub mod native;
pub mod resource;
pub mod spill;
pub mod structure;

pub use dxbc::{Container, FourCC, Part};
pub use dxil::{DxilProgram, ShaderKind, XboxExtras};
pub use native::{
    HwStage, NativeProgram, ResourceType, RootParam, RootType, UsedResource, native_programs,
};

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ShaderError {
    #[error("not a DXBC container")]
    NotDxbc,
    #[error("malformed shader: {0}")]
    Malformed(&'static str),
    #[error("GFX10 code at {offset:#x}: {reason}")]
    Isa { offset: usize, reason: &'static str },
    /// Valid code the translator cannot handle yet: an opcode name or a construct.
    #[error("GFX10 code at {offset:#x}: {what} is not supported")]
    Unsupported { offset: usize, what: &'static str },
}

/// The translator's own sources, by which translations kept on disk tell
/// whether this translator made them (`larp-gpu` `shader_cache`): a
/// rebuild that changed no file here keeps them. Every source file of the crate but the data files of the
/// rules by hash (`emit/by_hash/*.rs` and `emit/sites/table.rs`, the
/// tables read by the code of `emit::by_hash` and `emit::sites`): each
/// translation is kept by what of them applies to its program instead
/// ([`emit::rules_for`]).
pub fn sources() -> &'static [&'static str] {
    &[
        include_str!("bvh.rs"),
        include_str!("dxbc.rs"),
        include_str!("dxil.rs"),
        include_str!("emit/alike.rs"),
        include_str!("emit/bitcode.rs"),
        include_str!("emit/bitcode/loops.rs"),
        include_str!("emit/bitcode/opt.rs"),
        include_str!("emit/bitcode/opt/cbv_remat.rs"),
        include_str!("emit/bitcode/opt/certain_loads.rs"),
        include_str!("emit/bitcode/opt/guarded.rs"),
        include_str!("emit/bitcode/opt/half_lanes.rs"),
        include_str!("emit/bitcode/opt/lds_init.rs"),
        include_str!("emit/bitcode/opt/lds_strip.rs"),
        include_str!("emit/bitcode/opt/meet_barriers.rs"),
        include_str!("emit/bitcode/opt/nests.rs"),
        include_str!("emit/bitcode/opt/pressure.rs"),
        include_str!("emit/bitcode/opt/ranges.rs"),
        include_str!("emit/bitcode/opt/stores.rs"),
        include_str!("emit/bitcode/opt/wavec_barriers.rs"),
        include_str!("emit/bitcode/pairs.rs"),
        include_str!("emit/bitcode/pressure.rs"),
        include_str!("emit/bitcode/uniform_analysis.rs"),
        include_str!("emit/bitcode/weave.rs"),
        include_str!("emit/by_hash.rs"),
        include_str!("emit/container.rs"),
        include_str!("emit/counted.rs"),
        include_str!("emit/f16native.rs"),
        include_str!("emit/halves.rs"),
        include_str!("emit/host.rs"),
        include_str!("emit/interphigh.rs"),
        include_str!("emit/intersect.rs"),
        include_str!("emit/lower.rs"),
        include_str!("emit/made.rs"),
        include_str!("emit/mesh_prune.rs"),
        include_str!("emit/meshcounts.rs"),
        include_str!("emit/meshexact.rs"),
        include_str!("emit/mod.rs"),
        include_str!("emit/out_rows.rs"),
        include_str!("emit/own_bits.rs"),
        include_str!("emit/postfx.rs"),
        include_str!("emit/rect.rs"),
        include_str!("emit/rayquery.rs"),
        include_str!("emit/sampler.rs"),
        include_str!("emit/shader.rs"),
        include_str!("emit/sites.rs"),
        include_str!("emit/threading.rs"),
        include_str!("emit/validator.rs"),
        include_str!("emit/wave.rs"),
        include_str!("gfx10/fields.rs"),
        include_str!("gfx10/mod.rs"),
        include_str!("gfx10/opcodes.rs"),
        include_str!("gfx10/sp3.rs"),
        include_str!("io.rs"),
        include_str!("ir.rs"),
        include_str!("lib.rs"),
        include_str!("native.rs"),
        include_str!("resource.rs"),
        include_str!("spill.rs"),
        include_str!("structure.rs"),
    ]
}

/// The switches the translation of a shader reads (`LARP_...`): part of
/// what a kept translation was made with. The screen effect options
/// (`LARP_DEPTH_OF_FIELD`, `LARP_VIGNETTE`, `LARP_DARK_EDGES` and their `F10`
/// rows) are not among them: the translator reads none of them, `larp-gpu`'s
/// `shader_cache` takes them from the settings and keys only the programs they change
/// ([`emit::with_postfx_strips`]).
pub const TRANSLATOR_DIGEST: &str = env!("LARP_TRANSLATOR_DIGEST");

pub fn pass_telemetry() -> (u64, u64, u64) {
    use std::sync::atomic::Ordering::Relaxed;
    (
        emit::bitcode::opt::ABI_WIDE_FUSED.load(Relaxed),
        emit::bitcode::opt::LIGHTING_GATES_APPLIED.load(Relaxed),
        emit::bitcode::opt::GFX_REG_SUNK.load(Relaxed),
    )
}

pub const SWITCHES: &[&str] = &[
    "LARP_ABI_WIDE_LOADS",
    "LARP_BVH_FENCES",
    "LARP_CLASSIFIER_UINT",
    "LARP_COHERENT_VIEWS",
    "LARP_CUBE_ARRAYS",
    "LARP_CULL_FLOOR",
    "LARP_EARLY_DEPTH_RECOVER",
    "LARP_EVEN_WAITS",
    "LARP_F16_NATIVE",
    "LARP_FIXED_LDS_STORES",
    "LARP_GFX_REG_OPT",
    "LARP_GROUP_FENCES",
    "LARP_HALVES_MEET",
    "LARP_HEAP_FIRST_LANE",
    "LARP_INPUT_CASTS",
    "LARP_INTERP_HIGH_HALF",
    "LARP_LAMP_SHADOW_FENCE",
    "LARP_LIGHTING_GATES",
    "LARP_LOOP_EXIT",
    "LARP_LOOP_LIGHTING_GATES",
    "LARP_LOOP_REPORT",
    "LARP_LOOP_SHAPE",
    "LARP_LOOP_SHAPE_DEMOTE",
    "LARP_LOOP_SHAPE_OFF",
    "LARP_MESH_EDGE_FLAGS",
    "LARP_MESH_EXACT",
    "LARP_MESH_LANES",
    "LARP_MESH_PRUNE",
    "LARP_NO_LIVE_QUADS",
    "LARP_PACK_HALVES",
    "LARP_PIXEL_WAVE_SKIP",
    "LARP_PLAIN_INTS",
    "LARP_PROMOTE_BINDINGS",
    "LARP_QUAD_MASK_REPLACED",
    "LARP_ROAD_GRADIENTS",
    "LARP_ROOT_BUDGET_GUARD",
    "LARP_ROUNDED_POINT_SAMPLES",
    "LARP_RT_OPAQUE",
    "LARP_SHADER_D2",
    "LARP_SHADER_LOOP_LIMIT",
    "LARP_SHADER_OPT",
    "LARP_SHADER_PROFILES",
    "LARP_SHADOW_CS_RELIEF",
    "LARP_SOUND_MULS",
    "LARP_SUN_TILE_PACK",
    "LARP_UNIFORM_FIRST_LANE",
    "LARP_W32_CBV_REMAT",
    "LARP_WATER_RAY_CHECK",
    "LARP_WAVE32_SPLIT",
    "LARP_WAVEC_BARRIERS",
    "LARP_WAVE_FAST_SKIP",
    "LARP_WAVE_UNIFORM_OPT",
    "LARP_WRITE_ONLY_LDS_STRIP",
    "LARP_WINDOW_FAR",
];
