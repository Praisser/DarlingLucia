//! The warm manifest: for each title pipeline made in an earlier run of the
//! same build, the name of its blob on disk (`super::blobs::name`), so that a
//! start after the first passes over a pipeline made only for its blob
//! (`super::make`, `Pending::make`) without translating its shaders or
//! describing its host pipeline (`HostPipeline::new`) to learn that name.
//!
//! A blob's name is a hash of the host description, which follows from the
//! title pipeline's key only for one build of everything between them: the
//! executable (translator, root signatures, the host's description of the
//! state), the translation's settings ([`translation_settings`]), the
//! shader replacements, the driver, the static samplers' places
//! (`super::samplers`), the host's D3D12 runtime and the environment's
//! switches. The file holds a hash of all of them ([`Parts`]); a file of
//! another identity is not read, and the next save writes it anew. A name
//! with this run's own sampler places is never kept ([`note`]). A pipeline
//! passed over by the manifest still has its blob checked on disk
//! (`super::blobs::on_disk`), so a missing or deleted blob is made as before.
//!
//! The file, `warm-manifest-v1.bin` beside the blobs: [`MAGIC`], the
//! identity (32 bytes), then records of 32 bytes: the title pipeline's key
//! and its blob's name, 16 bytes each (both are 32 hex digits). A torn last
//! record is ignored; of two records of one key the later wins. It is written
//! whole, to a temporary name renamed over it, by whoever saves the list of
//! creations (`super::blobs::save_created`), when something changed.
//!
//! `LARP_WARM_MANIFEST` (read as `larp_core::switch::word_in` reads a word):
//! unset, empty, `1`, `on`, `true` or `yes` on; `0`, `off`, `false` or `no`
//! off; `verify` makes each pipeline the manifest would pass over anyway and
//! warns of an entry whose name differs. Any other value warns and is on. Off
//! with the blobs off (`LARP_PIPELINE_BLOBS=0`) or without a cache folder.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock, RwLock};

const FILE: &str = "warm-manifest-v1.bin";
const MAGIC: &[u8; 8] = b"VICMAN01";
/// The first of the identity's parts: a change of the format or of what a
/// name follows from changes it.
const VERSION: &[u8] = b"warm-manifest-v2";
const IDENTITY: usize = 32;
const HEADER: usize = MAGIC.len() + IDENTITY;
const RECORD: usize = 32;
/// Maximum manifest file size read on startup (64 MiB).
const MAX_MANIFEST_BYTES: u64 = 64 << 20;

/// Variables of these names change nothing a blob's name follows from:
/// runtime knobs, logging, audio/thread tuning, and this switch itself.
const RUNTIME_ONLY: &[&str] = &[
    "LARP_STREAMLINE_DIR",
    "LARP_PRELOAD",
    "LARP_KEEP_GRAPHICS_PIPELINES",
    "LARP_KEEP_DRAWN_PIPELINES",
    "LARP_KEEP_WORLD_LOAD",
    "LARP_QUAD_PREWARM",
    "LARP_QUAD_VARIANT_WAIT",
    "LARP_DRAWN_PIPELINE_LIMIT",
    "LARP_PIPELINE_WAIT_MS",
    "LARP_PIPELINE_HOLD_PRIORITY",
    "LARP_WORKER_STACK_MB",
    "LARP_LOG",
    "LARP_CARD_TIMES",
    "LARP_CAPTURE",
    "LARP_SCREENSHOT_DIR",
    "LARP_TRACY_FINE",
    "LARP_TRACY_WAIT",
    "LARP_DYNAMIC_VRAM",
    "LARP_STREAM_OUTPUT_DETAIL",
    "LARP_STREAM_POOL_RAISE",
    "LARP_WATER_DISTURBER_ORDER",
    "LARP_FIRST_SPEED",
    "LARP_PAD_VIBRATION",
    "LARP_STAY_AWAKE",
    "LARP_CRASH_GUARDS",
    "LARP_SCRIPT_GUARD",
    "LARP_INSTANCE_LIST_GUARD",
    "LARP_VEHICLE_REPAIR_GUARD",
    "LARP_CARD_AWAKE",
    "LARP_PGO_RESET_AFTER_COMPILE",
    "LARP_RT_OWN_SCRATCH",
    "LARP_KEPT_ZLIB_MB",
    "LARP_WARM_MANIFEST",
    "LARP_SUBMIT_AHEAD",
    "LARP_PLACE_MOVE",
    "LARP_ASYNC_COMPUTE",
    "LARP_TRUE_COMPUTE",
    "LARP_FAST_HEAP_TABLES",
    "LARP_WEATHER_FIX",
    "LARP_RAIN_FIX",
    "LARP_PERF_OVERLAY",
    "LARP_COMPILE_ASYNC",
    "LARP_FRAME_GENERATION",
    "LARP_HDR",
    "LARP_NO_MODS",
    "LARP_CONSOLE",
    "LARP_D3D_BG_WORK",
    "LARP_PATCH_WAITS",
    "LARP_PIPELINES_HELD_DEDUP",
    "LARP_RECOMP",
    "LARP_FRAME_RATE",
    "LARP_PROMPTS",
    "LARP_SKIP_PIPELINE_PREBUILD",
    "LARP_HEAP_DIRECT",
    "LARP_FOLD_COPYBACK",
    "LARP_MERGE_SUBMIT_LISTS",
    "LARP_HANG_FALLBACK",
    "LARP_SMOOTH_PACING",
    "LARP_FLIP_REBASE",
    "LARP_FRAME_CATCH_UP",
    "LARP_LIGHTING_SPLIT",
    "LARP_ALLOW_TAA_OFF",
    "LARP_FRAME_PRIORITY",
    "LARP_PLACED_UNMAP_EVICT",
    "LARP_DSTORAGE_LOW_IO_PRIO",
    "LARP_KEPT_MIPS_MB",
    "LARP_CONSOLE_REWRITE",
    "LARP_PATCH_INSERTQ",
    "LARP_ANTILAG2",
    "LARP_WATCH_FAST_FILTER",
    "LARP_SUBMIT_MERGE",
    "LARP_DRIVER_CACHE_WARM",
    "LARP_VRAM_FEATURE_RESERVE",
    "LARP_DSTORAGE_TAIL_SMT",
    "LARP_RESIDENCY_PRIORITY",
    "LARP_CARD_PACE",
    "LARP_RT_MINIMIZE_MEM",
    "LARP_TRANSITION_RUNS",
    "LARP_AUDIO_NO_ECOQOS",
    "LARP_SHADER_REPLACE_DISK",
    "LARP_SHADER_REPLACE_DIR",
    "LARP_RESIDENCY_PLACED_GUARD",
    "LARP_RESIDENCY_TITLE_HEAP",
    "LARP_SPARSE_PRESSURE_UNMAP",
    "LARP_RT_PREBUILD_MEMO",
    "LARP_RT_KEEP_REPLACED_TOP",
    "LARP_OWNERLESS_VIEWS",
    "LARP_DSTORAGE_FIFO",
    "LARP_DSTORAGE_IN_ORDER",
    "LARP_BATCHED_ASYNC_COPY",
    "LARP_BOUNCED_LIGHT_UPDATES",
    "LARP_DISCARD_ZERO",
    "LARP_DSTORAGE_AHEAD",
    "LARP_DSTORAGE_IO_YIELD",
    "LARP_DSTORAGE_SHIELD",
    "LARP_GI_RNG_FIX",
    "LARP_LEAN_POST",
    "LARP_LEAN_WATER",
    "LARP_MEMORY_GOVERNOR",
    "LARP_MENU_120_FPS",
    "LARP_NATIVE_DECIPHER_MASK",
    "LARP_NATIVE_RENDERER",
    "LARP_RT_LEAF_CUTOUT",
    "LARP_RT_LOCAL_SHADOW_FIX",
    "LARP_RT_RAYWORD_4K_FIX",
    "LARP_STEADY_LIGHTS_PRE",
    "LARP_STREAM_MIP_REACH",
    "LARP_TRIED_SETTINGS_GUARD",
    "LARP_UPSCALER_MIP_BIAS",
    "LARP_XMA_PCM_CACHE",
    "LARP_DSTORAGE_BARRIER_PRIO",
    "LARP_DSTORAGE_LAND_PROTECT",
    "LARP_STAGED_MEMO",
    "LARP_DSTORAGE_STORE_ZLIB",
    "LARP_DSP_SIMD",
    "LARP_SECOND_LOD_BIAS",
    "LARP_MIP_PUBLISH_COMPLETE",
    "LARP_COMPILER_GUARD",
    "LARP_THIN_CHUNK",
    "LARP_THIN_WAKE_COALESCE",
    "LARP_THIN_DEDUP",
    "LARP_THIN_BATCH_LOCK",
    "LARP_TABLE_CACHE_PERSISTENT",
    "LARP_BIND_FAST_SKIP",
    "LARP_READ_DEDUP",
    "LARP_INPUT_SHADOW",
    "LARP_STAGE_ORDER_RING",
    "LARP_OFFLOCK_REAP",
    "LARP_PACE_HIRES_TIMER",
    "LARP_PACE_SMOOTH",
    "LARP_PACE_FLOOR_MAX_US",
    "LARP_THREAD_PRIORITY_ISO",
    "LARP_TARGETED_UAV_BARRIERS",
    "LARP_TARGETED_COPY_BARRIERS",
    "LARP_BARRIER_NOOP_READ",
    "LARP_BARRIER_COALESCE_GLOBAL",
    "LARP_COPY_QUEUE_TRANSITIVE",
    "LARP_GPU_PASS_TIMING",
    "LARP_PACE_FAST_DECAY",
    "LARP_SAFECOPY_UNROLL",
    "LARP_UPLOADED_SLAB",
    "LARP_DYNAMIC_SLOT_SUMMARY",
    "LARP_DSTORAGE_CACHE_GB",
    "LARP_DSTORAGE_STORE_CAP_GB",
    "LARP_DSTORAGE_STORE_COMPACT",
    "LARP_DSTORAGE_STORE_HYSTERESIS",
    "LARP_DSTORAGE_STORE_THROTTLE",
    // Final Boss Stage 1 (Cache: NONE)
    "LARP_INFLATE",
    "LARP_OPUS",
    "LARP_OPUS_AVX2_SILK",
    "LARP_APU_SHORT_CACHE",
    "LARP_FAST_BCPACK",
    "LARP_COUNTER_POLL_SLEEP",
    "LARP_AT_POOL_EXPAND",
    "LARP_DLSS_INT8_FG",
    "LARP_HDR_CAS",
    // Commit M1/M2 (Cache: NONE)
    "LARP_THROTTLE_D3D_BG",
    "LARP_MMCSS_WAIT_GUARD",
    "LARP_MULTI_OWN_CACHE",
    "LARP_BYTE_VIEW_CACHE",
    // Commit N1 (Cache: NONE)
    "LARP_STAND_SINGLE_READ",
    "LARP_INLINE_TABLE_CACHE",
    "LARP_INLINE_ROOT_CONSTS",
    "LARP_DIRECT_DISPATCH_MESH",
    "LARP_BARRIER_SCRATCH_REUSE",
    // Commit W5 (Cache: NONE)
    "LARP_SWAPCHAIN_BUFFERS",
    "LARP_PRESENT_MAX_INFLIGHT",
    "LARP_VSYNC",
    "LARP_PARALLEL_HEAP_PASS",
    "LARP_DESC_READ_YIELD",
    // Commit W6 (Cache: NONE)
    "LARP_POOLHEAP_ISOLATE_FMT26",
    "LARP_ALIAS_OVERLAP_LIMIT",
    "LARP_MVFG_CLEAN_RESOLVE",
    // Commit W7+W8+W9 (Cache: NONE)
    "LARP_ANISOTROPY",
    "LARP_DLSS_INT8",
    "LARP_DLSS_AHEAD",
    "LARP_LATE_HEAPS",
    "LARP_KNOWN_VARIANTS",
    "LARP_CARD_NEIGHBOURS",
    "LARP_CARD_RESERVE",
    "LARP_FIRST_BIND_LOCK",
    "LARP_LIST_STATE_SHADOW",
    "LARP_STAND_PREFETCH",
    "LARP_NOP_CLWB",
    "LARP_DESCRIPTOR_COARSE_STRIPES",
    "LARP_AUDIO_TAIL_SMT",
    "LARP_AUDIO_PRIORITY",
    "LARP_DSP_CONVOLVE",
    // Overlay / MFG / storage runtime-only switches (Cache: NONE)
    "LARP_PANEL_POSITION",
    "LARP_MENU_SCALE",
    "LARP_OVERLAY_OPACITY",
    "LARP_HITCH_MS",
    "LARP_MFG_UNLOCK",
    "LARP_MFG_PATH",
    "LARP_MFG_TRUST_SHA256",
    "LARP_PIPELINE_FREEZE_MS",
    // Numbers the title's world is run with; no pipeline is described by them.
    "LARP_LOD_SCALE",
    "LARP_HOLD_FPS",
    "LARP_DRAW_SCALE",
    "LARP_CROWD_DENSITY",
    "LARP_TRAFFIC_DENSITY",
    // Commit W11 (Cache: NONE)
    "LARP_BYTEVIEW_CACHE",
    "MIMALLOC_ALLOW_LARGE_OS_PAGES",
    "MIMALLOC_ARENA_EAGER_COMMIT",
    "LARP_DELTA_BIND",
    "LARP_THIN_EARLY_HANDOVER",
    "LARP_JOIN_PARTS",
    "LARP_TABLEFILL_CACHE",
    "LARP_FUSED_CARD_FETCH",
    "LARP_SPLIT_CARD_INFLIGHT",
    "LARP_RT_BLAS_DEDUP",
    "LARP_EI_COALESCE",
    // Commit W16 (Cache: NONE)
    "LARP_XMEM_JOIN_VIEWS",
    "LARP_DSTORAGE_THREADS",
    // Commit W17 (Cache: NONE)
    "LARP_PATCH_CLZERO",
    // Clean perf/v2.5.0-clean (W19 selective + defaults)
    "LARP_DSTORAGE_STORE_WRITES",
    "LARP_HEAP_AHEAD",
    // Consolidated v2.6 CPU Wave (Cache: NONE)
    "LARP_QUEUE_COALESCE",
    "LARP_HEAP_TLS_BATCH",
    "LARP_PICKS_INCREMENTAL",
    "LARP_MIRROR_BATCH",
    "LARP_GLOBAL_TABLE_SPIN",
    "LARP_APU_DECODER_POOL",
    // Distant windows: a barrier (Cache: NONE)
    "LARP_WINDOW_FENCE",
    "LARP_EXPOSURE_WAIT",
    // Room for ray-tracing structures: no program
    "LARP_RT_ROOM",
    // Runtime CPU & scheduler toggles (Cache: NONE)
    "LARP_JOB_FUTEX",
    "LARP_CAS_TO_LOCK_ADD",
    "LARP_DIV4_PATCH",
    "LARP_FAST_TANF",
    "LARP_PSO_CACHE",
    "LARP_NATIVE_JOBS_EXT",
    "LARP_BARRIER_COALESCE",
    "LARP_HEAP_WATCH_INDEX",
    "LARP_SHADOW_RADIX",
    "LARP_DSTORAGE_INFLATE_CACHE_MB",
    // Surgical CPU optimizations (Cache: NONE)
    "LARP_BUFFER_SEQ_ISOLATE",
    "LARP_ENTRY_BUSY_DIRECT",
    "LARP_HEAP_COALESCE",
    "LARP_HEAP_COALESCE_GAP",
    "LARP_HEAP_COALESCE_DEDUP",
    // CPU Phase 2 (Cache: NONE)
    "LARP_HOLD_ONCE",
    "LARP_SRV_REMAKE_BATCH",
    "LARP_FEED_REPLAY_SPLIT",
    "LARP_DSTORAGE_INFLATE_CACHE_DYNAMIC",
    "LARP_DSTORAGE_IC_ADMIT_2HIT",
    "LARP_DSTORAGE_STORE_DYNAMIC_AGAIN",
    "LARP_STAGE_RETIRE_BATCH",
    "LARP_READABLE_EPOCH_SKIP",
    "LARP_DSTORAGE_BURST",
    "LARP_DSTORAGE_HOT_PROFILE",
    "LARP_DSTORAGE_HOT_HASH",
    "LARP_PERF_OVERLAY_COMPACT",
    "LARP_RAY_DENOISER",
    "LARP_RR_PRESET",
    "LARP_BEER_RR_SCOPE",
    "LARP_DENOISE_SKIP_TITLE",
    "LARP_VIEW_TABLE_CAP",
    // Ray denoiser quality / mip-bias / mask toggles (Cache: NONE)
    "LARP_RR_MIP_BIAS",
    "LARP_RR_SANITIZE_COLOR",
    "LARP_UPSCALER_MASKS",
    "LARP_UPSCALER_SANITIZE",
    "LARP_FG_RESET_CUTS",
    "LARP_COMPUTE_PAGES",
    "LARP_LISTS_OF_RETURNS",
    "LARP_VEHICLE_SEARCH",
    "LARP_WINE_UPLOAD_HVV",
    "LARP_STREAM_BUDGET_RENDER_SIZE",
    "LARP_BURST_REST_MS",
    "LARP_GOVERNOR_RECOVERY",
    "LARP_CLOSE_LIMIT_MS",
    "LARP_HIT_RECORD_ENDS",
    "LARP_FREEZE_GUARD_COLD",
    "LARP_DSTORAGE_EVICT",
    "LARP_RECOMP_OCCLUSION",
    "LARP_RT_COLLECTOR_PREFETCH",
    "LARP_WORLD_LOADER_PRIORITY",
    "LARP_SHADOW_FIRST",
    "LARP_DS_TRIGGER_STRENGTH",
    "LARP_DS_HAPTICS",
    "LARP_HAPTICS_GAIN_DB",
    "LARP_MERGE_MAX_DRAWS",
    // Commit 2 runtime-only toggles (Cache: NONE)
    "LARP_PTLAS",
    "LARP_PTLAS_REBUILD_EVERY",
    "LARP_RT_TRACE_PREF",
    "LARP_RT_TRANSIENT_POOL",
    "LARP_RT_BUILD_OVERLAP",
    "LARP_RT_COMPACTION",
    "LARP_RT_RECORD_SCRATCH",
    "LARP_PIECES_READ_APART",
    "LARP_PIPELINE_READY_FAST",
    "LARP_SUBRENDER_LPT",
    "LARP_RECOMP_TABLES",
    "LARP_RECOMP_RING",
    "LARP_RECOMP_RENDER",
    "LARP_RECOMP_JOBS",
    "LARP_RECOMP_MEM",
    "LARP_RECOMP_STREAM_GC",
    "LARP_RECOMP_CORE_RT",
    "LARP_RECOMP_CLOCK",
    "LARP_RECOMP_JOB_PACKETS",
    "LARP_D3D12_DRED",
    // Storm tuning, larp-list / heapfeed cuts & retired/runtime-only vars (Cache: NONE)
    "LARP_PROMOTED_STAGE_CACHE",
    "LARP_RT_MAX_BATCH",
    "LARP_RT_COMPACT_MOST",
    "LARP_RT_OFF_GLOSS",
    "LARP_ADAPTER",
    "LARP_CALM_LIGHTS",
    "LARP_CHILD_GUARD",
    "LARP_DENORMALS",
    "LARP_DS_TRIGGERS",
    "LARP_FILLED_LEVELS",
    "LARP_FOLD_SENDS",
    "LARP_MOUSE_CAMERA",
    "LARP_TITLE_MEMORY",
    "LARP_TITLE_PRIORITY_MAX",
    "LARP_STAGE_IDLE_ADAPTIVE",
    "LARP_DESC_BATCH_32",
    "LARP_CONST_RAW_SRV_CACHE",
    "LARP_INDIRECT_ARGS_PIN",
    "LARP_LASTING_CHANGED_PAGES",
    "LARP_TABLE_LIST_CACHE",
    "LARP_INDIRECT_FAST_PATH",
    "LARP_HEAP_EVENTS_BATCH_READ",
    "LARP_TABLEFILL_INPLACE_REUSE",
    "LARP_TABLEFILL_DELTA_PATCH",
    "LARP_GLOBAL_TABLE_LOCKFREE",
    "LARP_COPYBACK_FRAME_END",
    "LARP_ONE_QUEUE",
    "LARP_ASYNC_DRAIN_HELD",
    // Wave 5A (Cache: NONE)
    "LARP_OPT_COPYBACK_COALESCE",
    "LARP_OPT_MIP_COPY_BATCH",
    "LARP_OPT_DEPTH_TWIN_DIRTY",
    // Wave 5B (Cache: NONE)
    "LARP_QUEUE_WAIT_DEDUP",
    "LARP_BARRIER_REDUNDANT_FOLD",
    "LARP_COPY_SOURCE_BARRIER",
];
/// Nor do those with these prefixes.
const RUNTIME_ONLY_PREFIXES: &[&str] = &[
    "LARP_PRELOAD_",
    "LARP_LOG_",
    "LARP_CAPTURE_",
    "LARP_WAVE",
    "LARP_PREP_METER",
    "LARP_SEND_AS_PREPARED",
    "LARP_SUBRENDER_",
    "LARP_THIN_",
    "LARP_DEFER_",
    "LARP_OPT_",
    "LARP_REFLEX_",
    "LARP_XESS_",
    "LARP_XEFG_",
    "LARP_XELL_",
    "LARP_FRAME_WARP",
    "LARP_LATEWARP_",
    "LARP_APU_",
    "LARP_DSP_",
    "LARP_AUDIO_",
    "LARP_XMA_",
    "LARP_SKIP_",
    "LARP_DLSS",
    "LARP_FG_",
    "LARP_MODS_",
    "LARP_STREAM_BUDGET",
    "LARP_CACHE_",
    "LARP_SAVES_",
    "LARP_DATA_",
];

/// `LARP_WARM_MANIFEST`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Off,
    On,
    Verify,
}

/// The words `LARP_WARM_MANIFEST` takes.
const WORDS: [&str; 9] = ["0", "off", "false", "no", "1", "on", "true", "yes", "verify"];

/// `LARP_WARM_MANIFEST`'s mode: on unless an off word or `verify`; a value
/// that is none of [`WORDS`] warns (`larp_core::switch::word_in`) and is on.
fn parse_mode(value: Option<&OsStr>) -> Mode {
    match larp_core::switch::word_in("LARP_WARM_MANIFEST", value, &WORDS) {
        Some("0" | "off" | "false" | "no") => Mode::Off,
        Some("verify") => Mode::Verify,
        _ => Mode::On,
    }
}

/// What `Pending::make` does with a pipeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Warm {
    /// Describes and makes it as without a manifest (`blobs::unless_on_disk`).
    Normal,
    /// Passes it over: its blob is on disk under the name the manifest has.
    Skip,
    /// Describes it as without a manifest and checks the name against it.
    Verify,
}

/// What `Pending::make` does with a pipeline made only for its blob
/// (`warming`), given whether the manifest has a name for it (`listed`) and
/// whether a blob of that name is on disk.
pub(crate) fn warm_decision(mode: Mode, warming: bool, listed: bool, on_disk: bool) -> Warm {
    if !warming || !listed || !on_disk {
        return Warm::Normal;
    }
    match mode {
        Mode::Off => Warm::Normal,
        Mode::On => Warm::Skip,
        Mode::Verify => Warm::Verify,
    }
}

/// Pipelines passed over by the manifest, and entries `verify` found wrong.
pub(crate) static SKIPPED: AtomicU64 = AtomicU64::new(0);
pub(crate) static MISMATCHED: AtomicU64 = AtomicU64::new(0);

type Entries = HashMap<[u8; 16], [u8; 16]>;

struct Loaded {
    mode: Mode,
    path: PathBuf,
    identity: [u8; IDENTITY],
    state: RwLock<State>,
}

struct State {
    entries: Entries,
    /// Changed since the file was read or written.
    dirty: bool,
}

static MANIFEST: OnceLock<Loaded> = OnceLock::new();
/// Lock-free dirty flag checked by `blobs::save_soon`.
static DIRTY: AtomicBool = AtomicBool::new(false);
/// One save at a time, in the order their contents were taken.
static FLUSHING: Mutex<()> = Mutex::new(());

fn read_state(loaded: &Loaded) -> std::sync::RwLockReadGuard<'_, State> {
    loaded.state.read().unwrap_or_else(|e| e.into_inner())
}

fn write_state(loaded: &Loaded) -> std::sync::RwLockWriteGuard<'_, State> {
    loaded.state.write().unwrap_or_else(|e| e.into_inner())
}

/// Whether the manifest has unsaved changes (lock-free).
pub(crate) fn dirty() -> bool {
    DIRTY.load(Ordering::Acquire)
}

/// Reads the file at `path` if its size does not exceed `limit` bytes.
fn read_capped(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    let file = File::open(path)?;
    let len = file.metadata()?.len();
    if len > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("file is {len} bytes (exceeds {limit}-byte limit)"),
        ));
    }
    let mut bytes = Vec::with_capacity(len as usize);
    file.take(limit.saturating_add(1)).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("file exceeds {limit}-byte limit"),
        ));
    }
    Ok(bytes)
}

/// Reads the manifest of this build, if it is on (`make::listed`, before
/// the listed pipelines are queued; until then every pipeline is made as
/// without one). Hashes the executable, on the calling thread.
pub(crate) fn load() {
    if MANIFEST.get().is_some() {
        return;
    }
    let mode = parse_mode(std::env::var_os("LARP_WARM_MANIFEST").as_deref());
    if mode == Mode::Off {
        tracing::info!("pipeline warm manifest: off (LARP_WARM_MANIFEST)");
        return;
    }
    let Some(dir) = super::blobs::entries_dir() else {
        tracing::debug!("pipeline warm manifest: off, the pipelines' blobs are not kept on disk");
        return;
    };
    let began = std::time::Instant::now();
    let Some(identity) = identity_now(dir) else { return };
    let path = dir.join(FILE);
    let (entries, found) = match read_capped(&path, MAX_MANIFEST_BYTES) {
        Ok(bytes) => match decode(&bytes, &identity) {
            Some(entries) => (entries, "this build's"),
            None => (Entries::new(), "another build's, replaced at the next save"),
        },
        Err(e) if e.kind() == io::ErrorKind::NotFound => (Entries::new(), "none"),
        Err(e) => {
            tracing::warn!(error = %e, path = %path.display(), "pipeline warm manifest: not read, written anew");
            (Entries::new(), "unreadable")
        }
    };
    let count = entries.len();
    let loaded = Loaded {
        mode,
        path,
        identity,
        state: RwLock::new(State { entries, dirty: false }),
    };
    if MANIFEST.set(loaded).is_err() {
        return;
    }
    let ms = began.elapsed().as_millis() as u64;
    if count > 0 {
        tracing::info!(
            entries = count,
            ?mode,
            ms,
            "pipeline warm manifest: loaded, pipelines with a blob on disk are passed over undescribed"
        );
    } else {
        tracing::debug!(file = found, ?mode, ms, "pipeline warm manifest: no entries");
    }
}

/// The mode of a loaded manifest; [`Mode::Off`] without one.
pub(crate) fn mode() -> Mode {
    MANIFEST.get().map_or(Mode::Off, |loaded| loaded.mode)
}

/// The blob's name the manifest has for the title pipeline with `key`.
pub(crate) fn expected(key: &str) -> Option<String> {
    let loaded = MANIFEST.get()?;
    let key = hex16(key)?;
    let name = *read_state(loaded).entries.get(&key)?;
    Some(to_hex(&name))
}

/// The title pipeline with `key` was made, loaded or passed over under the
/// blob's name `name` (`blobs::take_last_name`). A key or name that is not
/// 32 lower-case hex digits is not kept. A name that holds this run's own
/// static sampler places (`run_own`, `super::samplers::take_run_own`) is not
/// kept either, and drops the key's entry: a later run never reads that blob,
/// and would pass the pipeline over for an older one of another name.
pub(crate) fn note(key: &str, name: Option<String>, run_own: bool) {
    let Some(loaded) = MANIFEST.get() else { return };
    if let Some(key_bytes) = hex16(key) {
        let already_matches = {
            let state = read_state(loaded);
            if run_own {
                !state.entries.contains_key(&key_bytes)
            } else {
                match name.as_deref().and_then(hex16) {
                    Some(name_bytes) => state.entries.get(&key_bytes) == Some(&name_bytes),
                    None => true,
                }
            }
        };
        if already_matches {
            return;
        }
    } else {
        return;
    }
    let mut state = write_state(loaded);
    if described_into(&mut state.entries, key, name.as_deref(), run_own) {
        state.dirty = true;
        DIRTY.store(true, Ordering::Release);
    }
}

/// [`note`] in `entries`; whether that changed them.
fn described_into(entries: &mut Entries, key: &str, name: Option<&str>, run_own: bool) -> bool {
    if run_own {
        return hex16(key).is_some_and(|key| entries.remove(&key).is_some());
    }
    name.is_some_and(|name| note_into(entries, key, name))
}

/// Puts `key`'s `name` in `entries`; whether that changed them.
fn note_into(entries: &mut Entries, key: &str, name: &str) -> bool {
    let (Some(key), Some(name)) = (hex16(key), hex16(name)) else { return false };
    entries.insert(key, name) != Some(name)
}

/// Drops the entry of the title pipeline with `key`.
pub(crate) fn forget(key: &str) {
    let (Some(loaded), Some(key)) = (MANIFEST.get(), hex16(key)) else { return };
    if !read_state(loaded).entries.contains_key(&key) {
        return;
    }
    let mut state = write_state(loaded);
    if state.entries.remove(&key).is_some() {
        state.dirty = true;
        DIRTY.store(true, Ordering::Release);
    }
}

/// `verify`: whether the name the pipeline with `key` was described under
/// (`actual`) is the one the manifest has; a mismatch is counted and said.
pub(crate) fn verified(key: &str, expected: &str, actual: Option<&str>) -> bool {
    if actual == Some(expected) {
        return true;
    }
    let n = MISMATCHED.fetch_add(1, Ordering::Relaxed);
    if n < 16 {
        tracing::warn!(
            pipeline = key,
            expected,
            actual = actual.unwrap_or("none"),
            "pipeline warm manifest: an entry names another blob than the pipeline's (LARP_WARM_MANIFEST=verify), it is replaced"
        );
    }
    false
}

/// Writes the manifest if it changed (`blobs::save_created` /
/// `blobs::save_created_periodic`): the number of entries written, `None`
/// without a manifest or a change. A failed write is tried again at the next
/// save.
pub(crate) fn flush() -> Option<io::Result<usize>> {
    let loaded = MANIFEST.get()?;
    let _one = FLUSHING.lock().unwrap_or_else(|e| e.into_inner());
    if !read_state(loaded).dirty {
        return None;
    }
    let entries: Vec<([u8; 16], [u8; 16])> = {
        let mut state = write_state(loaded);
        if !state.dirty {
            return None;
        }
        state.dirty = false;
        DIRTY.store(false, Ordering::Release);
        state.entries.iter().map(|(k, v)| (*k, *v)).collect()
    };
    let count = entries.len();
    let bytes = encode(&loaded.identity, entries);
    match write_whole(&loaded.path, &bytes) {
        Ok(()) => {
            tracing::debug!(
                entries = count,
                skipped = SKIPPED.load(Ordering::Relaxed),
                mismatched = MISMATCHED.load(Ordering::Relaxed),
                "pipeline warm manifest: written"
            );
            Some(Ok(count))
        }
        Err(e) => {
            write_state(loaded).dirty = true;
            DIRTY.store(true, Ordering::Release);
            Some(Err(e))
        }
    }
}

/// The file's entries, if it is a manifest of `identity`.
fn decode(bytes: &[u8], identity: &[u8; IDENTITY]) -> Option<Entries> {
    if bytes.len() < HEADER || &bytes[..MAGIC.len()] != MAGIC || bytes[MAGIC.len()..HEADER] != identity[..] {
        return None;
    }
    let mut entries = Entries::new();
    // `chunks_exact` leaves a torn last record out.
    for record in bytes[HEADER..].chunks_exact(RECORD) {
        let (key, name) = record.split_at(16);
        if let (Ok(key), Ok(name)) = (key.try_into(), name.try_into()) {
            entries.insert(key, name);
        }
    }
    Some(entries)
}

/// The file of `entries` (in sorted order, so that one content is one file).
fn encode(identity: &[u8; IDENTITY], mut entries: Vec<([u8; 16], [u8; 16])>) -> Vec<u8> {
    entries.sort_unstable();
    let mut bytes = Vec::with_capacity(HEADER + entries.len() * RECORD);
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(identity);
    for (key, name) in entries {
        bytes.extend_from_slice(&key);
        bytes.extend_from_slice(&name);
    }
    bytes
}

/// Writes `bytes` to a temporary name beside `path`, renamed over it when
/// whole: the file under `path` is always a whole one.
fn write_whole(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let tmp = path.with_file_name(format!("warm-manifest-v1.{}.tmp", std::process::id()));
    let create_tmp = || match File::create(&tmp) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            File::create(&tmp)
        }
        other => other,
    };
    let written = create_tmp()
        .and_then(|mut file| {
            file.write_all(bytes)?;
            file.sync_data()
        })
        .and_then(|()| std::fs::rename(&tmp, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

/// 32 lower-case hex digits as 16 bytes; `None` for anything else.
fn hex16(text: &str) -> Option<[u8; 16]> {
    let digits = text.as_bytes();
    if digits.len() != 32 {
        return None;
    }
    let nibble = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        _ => None,
    };
    let mut bytes = [0u8; 16];
    for (byte, pair) in bytes.iter_mut().zip(digits.chunks_exact(2)) {
        *byte = (nibble(pair[0])? << 4) | nibble(pair[1])?;
    }
    Some(bytes)
}

fn to_hex(bytes: &[u8; 16]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::with_capacity(32), |mut text, b| {
        let _ = write!(text, "{b:02x}");
        text
    })
}

const PIPELINE_FORMAT_VERSION: &[u8] = b"pipeline-format-v1";

/// The sources in this crate that a blob's name follows from: how a pipeline
/// is described, its samplers' places and the name itself. The translator's
/// are in [`larp_shader::sources`]. A change to one starts a fresh manifest
/// without waiting for the next release's stamp.
const DESCRIPTION_SOURCES: &[&str] = &[
    include_str!("host.rs"),
    include_str!("samplers.rs"),
    include_str!("blobs.rs"),
];

/// What a blob's name follows from, beyond the title pipeline's key.
#[derive(Clone)]
struct Parts {
    /// The blobs' folder (adapter, driver and PIX mode, or vkd3d-proton's host).
    dir: Vec<u8>,
    /// Hash of shader translator sources, package version, and pipeline format
    /// (stable across CPU-only `Cache: NONE` rebuilds).
    exe: [u8; 32],
    /// The translation's settings ([`translation_settings`]); its sources
    /// and the package version are in [`Parts::exe`].
    translation: [u8; 32],
    diagnostics: bool,
    /// The shader replacements (`crate::shader_replace::identity`).
    replacements: [u8; 32],
    /// The NVIDIA driver's version (influences replacement selection).
    driver: Option<u32>,
    /// What the static samplers' places in a name are this run
    /// (`super::samplers::identity`): the list's, none, or this run's own.
    samplers: &'static [u8],
    /// The loaded D3D12 runtime's modules, by their contents: the same
    /// runtime in another install folder keeps the manifest.
    modules: [Vec<u8>; 2],
    /// The `LARP_` and `VKD3D_` variables that may change a description.
    env: Vec<(Vec<u8>, Vec<u8>)>,
}

impl Parts {
    fn identity(&self) -> [u8; IDENTITY] {
        let mut hash = blake3::Hasher::new();
        let mut part = |bytes: &[u8]| {
            hash.update(&(bytes.len() as u64).to_le_bytes());
            hash.update(bytes);
        };
        part(VERSION);
        part(&self.dir);
        part(&self.exe);
        part(&self.translation);
        part(&[u8::from(self.diagnostics)]);
        part(&self.replacements);
        let mut driver = vec![u8::from(self.driver.is_some())];
        driver.extend_from_slice(&self.driver.unwrap_or(0).to_le_bytes());
        part(&driver);
        part(self.samplers);
        for module in &self.modules {
            part(module);
        }
        part(&(self.env.len() as u64).to_le_bytes());
        for (key, value) in &self.env {
            part(key);
            part(value);
        }
        *hash.finalize().as_bytes()
    }
}

/// This run's identity, derived from shader translator sources, pipeline format,
/// driver, replacements, modules, and translation settings (stable across CPU-only
/// `Cache: NONE` rebuilds).
fn identity_now(dir: &Path) -> Option<[u8; IDENTITY]> {
    // The release stamp, not the crates' version (0.1.0 in every build): every
    // release can change how pipelines are described in this crate, which the
    // translator's sources do not cover, so each release starts a fresh manifest.
    let sources: Vec<&str> = larp_shader::sources().iter().chain(DESCRIPTION_SOURCES).copied().collect();
    let exe = pipeline_code_hash(&sources, RELEASE_STAMP);
    let host = crate::host::host();
    let parts = Parts {
        dir: dir.as_os_str().as_encoded_bytes().to_vec(),
        exe,
        translation: translation_settings(),
        diagnostics: cfg!(feature = "diagnostics"),
        replacements: crate::shader_replace::identity(),
        driver: host.and_then(|h| h.nvidia_driver_version()),
        // After the host is made: its device primes the samplers.
        samplers: super::samplers::identity(),
        modules: [module("d3d12.dll"), module("D3D12Core.dll")],
        env: blob_env(std::env::vars_os()),
    };
    Some(parts.identity())
}

/// The settings a translation runs with, as the shader cache's identity
/// takes them in (`crate::shader_cache::BuildInputs`): every host knob read
/// through the same `larp_shader::emit` accessors plus every switch in
/// `larp_shader::SWITCHES` by name. The sources, `shader_cache.rs`, and the
/// package version are in [`Parts::exe`]. An input added to `BuildInputs` is
/// to be added here.
fn translation_settings() -> [u8; 32] {
    let mut hash = blake3::Hasher::new();
    hash.update(&larp_shader::emit::loop_limit().to_le_bytes());
    // The view heap's limits follow from the host's regions, known once
    // they are probed (as the shader cache's identity probes them).
    crate::descriptor::host::probe_view_limit();
    hash.update(&larp_shader::emit::view_heap_limit().to_le_bytes());
    hash.update(&larp_shader::emit::view_title_limit().to_le_bytes());
    hash.update(&[
        u8::from(larp_shader::emit::host_uses_wave32()),
        u8::from(larp_shader::emit::host_nvidia()),
        u8::from(larp_shader::emit::host_amd()),
        larp_shader::emit::mesh_ls32() as u8,
        u8::from(larp_shader::emit::host_wave64()),
        u8::from(larp_shader::emit::bvh_fences_enabled()),
        u8::from(larp_shader::emit::coherent_views_enabled()),
        u8::from(larp_shader::emit::quad_live_on()),
        u8::from(larp_shader::emit::loop_exit()),
        u8::from(larp_shader::emit::join_edges()),
        u8::from(larp_shader::emit::early_depth_on()),
        u8::from(larp_shader::emit::loop_limit_keep()),
    ]);
    hash.update(&0u32.to_le_bytes());
    let first_lane = larp_shader::emit::heap_first_lane().describe();
    hash.update(&(first_lane.len() as u32).to_le_bytes());
    hash.update(first_lane.as_bytes());
    let nonuniform = larp_shader::emit::heap_nonuniform().describe();
    hash.update(&(nonuniform.len() as u32).to_le_bytes());
    hash.update(nonuniform.as_bytes());
    hash.update(&larp_shader::emit::shader_opt().to_le_bytes());
    hash.update(&(larp_shader::SWITCHES.len() as u64).to_le_bytes());
    for name in larp_shader::SWITCHES {
        hash.update(&(name.len() as u64).to_le_bytes());
        hash.update(name.as_bytes());
        match std::env::var_os(name) {
            Some(value) => {
                let value = value.as_encoded_bytes();
                hash.update(&[1]);
                hash.update(&(value.len() as u64).to_le_bytes());
                hash.update(value);
            }
            None => {
                hash.update(&[0]);
            }
        }
    }
    *hash.finalize().as_bytes()
}

/// The runtime's version file (`DL_VERSION`), bumped with every release.
const RELEASE_STAMP: &str = include_str!("../../../../apps/larp/src/version.rs");

fn pipeline_code_hash(sources: &[&str], pkg_version: &str) -> [u8; 32] {
    let mut hash = blake3::Hasher::new();
    hash.update(PIPELINE_FORMAT_VERSION);
    hash.update(larp_shader::TRANSLATOR_DIGEST.as_bytes());
    hash.update(&(pkg_version.len() as u64).to_le_bytes());
    hash.update(pkg_version.as_bytes());
    hash.update(&(sources.len() as u64).to_le_bytes());
    for source in sources {
        hash.update(&(source.len() as u64).to_le_bytes());
        hash.update(source.as_bytes());
    }
    *hash.finalize().as_bytes()
}

/// The loaded module `name`: its contents' hash, or that it is not loaded.
fn module(name: &str) -> Vec<u8> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleW};
    const ROOM: usize = 32_768;
    let mut out = name.as_bytes().to_vec();
    let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
    // SAFETY: a terminated name; no reference is taken.
    let handle = unsafe { GetModuleHandleW(wide.as_ptr()) };
    if handle.is_null() {
        out.extend_from_slice(b": not loaded");
        return out;
    }
    let mut path = vec![0u16; ROOM];
    // SAFETY: a module's handle and a buffer of the length given.
    let length = unsafe { GetModuleFileNameW(handle, path.as_mut_ptr(), ROOM as u32) } as usize;
    // The whole buffer: a path cut short.
    let Some(path) = path.get(..length).filter(|p| !p.is_empty() && p.len() < ROOM) else {
        out.extend_from_slice(b": no path");
        return out;
    };
    out.extend_from_slice(&module_contents(&PathBuf::from(OsString::from_wide(path))));
    out
}

/// What tells one build of a module from another: the hash of its file. One
/// that cannot be read is told by its path, as every folder's was before.
fn module_contents(path: &Path) -> Vec<u8> {
    match std::fs::read(path) {
        Ok(bytes) => [b": blake3 ".as_slice(), blake3::hash(&bytes).as_bytes()].concat(),
        Err(e) => {
            let mut out = b": ".to_vec();
            out.extend_from_slice(path.as_os_str().as_encoded_bytes());
            out.extend_from_slice(format!(" unreadable {:?}", e.kind()).as_bytes());
            out
        }
    }
}

/// Whether the variable `key` may change what a pipeline is described as.
fn affects_blobs(key: &OsStr) -> bool {
    let key = key.to_string_lossy().to_ascii_uppercase();
    if larp_shader::SWITCHES.contains(&key.as_str()) {
        return true;
    }
    (key.starts_with("LARP_") || key.starts_with("VKD3D_"))
        && !RUNTIME_ONLY.contains(&key.as_str())
        && !RUNTIME_ONLY_PREFIXES.iter().any(|prefix| key.starts_with(prefix))
}

/// Those of `vars` that [`affects_blobs`], sorted by name and value.
fn blob_env(vars: impl Iterator<Item = (OsString, OsString)>) -> Vec<(Vec<u8>, Vec<u8>)> {
    let mut env: Vec<_> = vars
        .filter(|(key, _)| affects_blobs(key))
        .map(|(key, value)| (key.as_encoded_bytes().to_vec(), value.as_encoded_bytes().to_vec()))
        .collect();
    env.sort();
    env
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parts() -> Parts {
        Parts {
            dir: b"C:/cache/pipelines/blobs-windows-v1-x".to_vec(),
            exe: [1; 32],
            translation: [2; 32],
            diagnostics: false,
            replacements: [3; 32],
            driver: Some(61664),
            samplers: b"title places",
            modules: [b"d3d12.dll: C:/w/d3d12.dll".to_vec(), b"D3D12Core.dll: not loaded".to_vec()],
            env: vec![(b"LARP_X".to_vec(), b"1".to_vec())],
        }
    }

    #[test]
    fn every_part_changes_the_identity() {
        type Flip = fn(&mut Parts);
        let flips: [(&str, Flip); 14] = [
            ("dir", |p| p.dir.push(b'2')),
            ("exe", |p| p.exe[31] ^= 1),
            ("translation settings", |p| p.translation[0] ^= 1),
            ("diagnostics", |p| p.diagnostics = true),
            ("replacements", |p| p.replacements[5] ^= 1),
            ("driver version", |p| p.driver = Some(61665)),
            ("driver unknown", |p| p.driver = None),
            // The static samplers' places: a refused list, or no order kept.
            ("samplers refused", |p| p.samplers = b"this run's places"),
            ("samplers unordered", |p| p.samplers = b"unordered"),
            ("d3d12", |p| p.modules[0].push(b'!')),
            ("d3d12core", |p| p.modules[1] = b"D3D12Core.dll: C:/w/D3D12Core.dll".to_vec()),
            ("env value", |p| p.env[0].1 = b"2".to_vec()),
            ("env added", |p| p.env.push((b"VKD3D_CONFIG".to_vec(), b"fault".to_vec()))),
            // Length prefixes: moving a byte between parts is a change.
            ("env split", |p| p.env[0] = (b"LARP_X1".to_vec(), Vec::new())),
        ];
        let base = parts().identity();
        assert_eq!(base, parts().identity(), "deterministic");
        let mut seen = std::collections::HashSet::from([base]);
        for (name, flip) in flips {
            let mut p = parts();
            flip(&mut p);
            assert!(seen.insert(p.identity()), "{name} did not change the identity");
        }
    }

    #[test]
    fn pipeline_code_hash_is_stable_across_cpu_only_changes_and_sensitive_to_sources() {
        let a = pipeline_code_hash(&["fn a() {}", "fn b() {}"], "0.1.0");
        let b = pipeline_code_hash(&["fn a() {}", "fn b() {}"], "0.1.0");
        assert_eq!(a, b);
        assert_ne!(a, pipeline_code_hash(&["fn a() {}", "fn c() {}"], "0.1.0"));
        assert_ne!(a, pipeline_code_hash(&["fn a() {}", "fn b() {}"], "0.1.1"));
        assert!(RELEASE_STAMP.contains("DL_VERSION"), "the release stamp is the runtime's version file");
    }

    #[test]
    fn a_module_is_known_by_its_contents_wherever_it_is() {
        let dir = std::env::temp_dir().join(format!("larp-manifest-module-{}", std::process::id()));
        let (a, b) = (dir.join("a").join("D3D12Core.dll"), dir.join("b").join("D3D12Core.dll"));
        for file in [&a, &b] {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, b"one build").unwrap();
        }
        assert_eq!(module_contents(&a), module_contents(&b), "the folder changed it");
        std::fs::write(&b, b"two build").unwrap();
        assert_ne!(module_contents(&a), module_contents(&b), "same length, other contents");
        std::fs::remove_dir_all(&dir).unwrap();
        assert_ne!(module_contents(&a), module_contents(&b), "unreadable ones stay apart");
    }

    #[test]
    fn the_environment_leaves_out_runtime_knobs() {
        let vars = [
            "LARP_PRELOAD", "LARP_PRELOAD_FLUSH_S", "LARP_KEEP_GRAPHICS_PIPELINES", "LARP_KEEP_DRAWN_PIPELINES",
            "LARP_KEEP_WORLD_LOAD", "LARP_QUAD_PREWARM", "LARP_QUAD_VARIANT_WAIT", "LARP_DRAWN_PIPELINE_LIMIT",
            "LARP_PIPELINE_WAIT_MS", "LARP_PIPELINE_HOLD_PRIORITY", "LARP_WORKER_STACK_MB", "LARP_LOG",
            "LARP_LOG_FILE", "LARP_LOG_STALL_MS", "LARP_STREAMLINE_DIR", "LARP_DLSS_PATH",
            "LARP_CARD_TIMES", "LARP_CAPTURE", "LARP_CAPTURE_FRAMES", "LARP_CAPTURE_WORLD",
            "LARP_SCREENSHOT_DIR", "LARP_TRACY_FINE", "LARP_TRACY_WAIT", "LARP_DYNAMIC_VRAM",
            "LARP_STREAM_OUTPUT_DETAIL", "LARP_STREAM_POOL_RAISE", "LARP_PIPELINE_FREEZE_MS", "LARP_MFG_TRUST_SHA256",
            "LARP_WATER_DISTURBER_ORDER", "LARP_FIRST_SPEED", "LARP_KEPT_ZLIB_MB", "LARP_LIGHTING_SPLIT",
            "LARP_CRASH_GUARDS",
    "LARP_SCRIPT_GUARD",
    "LARP_INSTANCE_LIST_GUARD",
    "LARP_VEHICLE_REPAIR_GUARD",
    "LARP_CARD_AWAKE",
    "LARP_PGO_RESET_AFTER_COMPILE", "LARP_RT_OWN_SCRATCH",
            "LARP_LOD_SCALE", "LARP_HOLD_FPS", "LARP_DRAW_SCALE", "LARP_CROWD_DENSITY", "LARP_TRAFFIC_DENSITY",
            "LARP_THIN_COMPARE", "LARP_WARM_MANIFEST", "larp_log", "PATH", "LARPX", "LARP_SHADER_REPLACE",
            "LARP_NVIDIA_SHADOW_REPLACE", "VKD3D_CONFIG", "LARP_PRELOADX", "LARP_CAPTUREX",
            "Larp_Pipeline_Blobs",
            "LARP_WAVE8_PRIORITY", "LARP_PREP_METER", "LARP_THIN_THREADS",
            "LARP_SEND_AS_PREPARED", "LARP_DEFER_LISTS", "LARP_SUBMIT_AHEAD",
            "LARP_PLACE_MOVE", "LARP_ASYNC_COMPUTE", "LARP_OPT_LIST_REUSE",
            "LARP_FAST_HEAP_TABLES", "LARP_REFLEX_SLEEP", "LARP_SKIP_INTRO",
            "LARP_APU_THREADS", "LARP_DSP_THREADS", "LARP_STREAM_BUDGET_MB",
            "LARP_XESS_PATH", "LARP_XEFG_TEST", "LARP_XELL_TEST", "LARP_REFLEX_WITH_XEFG",
            "LARP_FRAME_WARP", "LARP_FRAME_WARP_MAX_DEG", "LARP_LATEWARP_PATH",
        ];
        let env = blob_env(vars.iter().rev().map(|k| (OsString::from(k), OsString::from("v"))));
        let names: Vec<&[u8]> = env.iter().map(|(k, _)| k.as_slice()).collect();
        assert_eq!(
            names,
            [
                &b"LARP_CAPTUREX"[..],
                b"LARP_NVIDIA_SHADOW_REPLACE",
                b"LARP_PRELOADX",
                b"LARP_SHADER_REPLACE",
                b"Larp_Pipeline_Blobs",
                b"VKD3D_CONFIG",
            ]
        );
    }

    #[test]
    fn changing_tracy_or_screenshot_settings_reuses_the_warm_manifest() {
        let base = parts();
        let bytes = encode(&base.identity(), vec![(name(1), name(2))]);
        for (key, value) in [
            ("LARP_TRACY_FINE", "1"),
            ("LARP_TRACY_WAIT", "10"),
            ("LARP_SCREENSHOT_DIR", "D:\\Shots"),
            ("LARP_DYNAMIC_VRAM", "0"),
            ("LARP_LOD_SCALE", "0.5"),
        ] {
            let mut recording = base.clone();
            recording
                .env
                .extend(blob_env([(OsString::from(key), OsString::from(value))].into_iter()));
            let entries = decode(&bytes, &recording.identity())
                .unwrap_or_else(|| panic!("{key} invalidated the manifest"));
            assert_eq!(entries.get(&name(1)), Some(&name(2)));
        }
    }

    /// No runtime knob, by name or prefix, leaves out of the identity a
    /// variable a blob's name follows from: the translator's switches, the
    /// shader replacements, or the blobs' own switch.
    #[test]
    fn runtime_knobs_never_name_a_description_input() {
        let inputs = larp_shader::SWITCHES.iter().copied().chain([
            "LARP_SHADER_REPLACE",
            "LARP_NVIDIA_SHADOW_REPLACE",
            "LARP_PIPELINE_BLOBS",
        ]);
        for input in inputs {
            assert!(affects_blobs(OsStr::new(input)), "{input} is left out of the identity");
            assert!(!RUNTIME_ONLY.contains(&input), "{input} is listed as runtime-only");
        }
        for knob in RUNTIME_ONLY {
            assert!(!affects_blobs(OsStr::new(knob)), "{knob}");
        }
    }

    fn name(n: u8) -> [u8; 16] {
        [n; 16]
    }

    #[test]
    fn the_file_round_trips_and_reads_safely() {
        let identity = [7u8; IDENTITY];
        let entries = vec![(name(1), name(2)), (name(3), name(4)), (name(5), name(6))];
        let bytes = encode(&identity, entries.clone());
        assert_eq!(bytes.len(), HEADER + 3 * RECORD);
        let expected: Entries = entries.iter().copied().collect();
        assert_eq!(decode(&bytes, &identity), Some(expected.clone()));
        // Sorted: one content is one file.
        assert_eq!(bytes, encode(&identity, entries.iter().rev().copied().collect()));

        // A torn last record is left out.
        let mut torn = bytes.clone();
        torn.extend_from_slice(&[9; RECORD - 1]);
        assert_eq!(decode(&torn, &identity), Some(expected.clone()));

        // Another build's, another format's, or no manifest at all.
        assert_eq!(decode(&bytes, &[8u8; IDENTITY]), None);
        let mut magic = bytes.clone();
        magic[0] ^= 1;
        assert_eq!(decode(&magic, &identity), None);
        assert_eq!(decode(&bytes[..HEADER - 1], &identity), None);
        assert_eq!(decode(&bytes[..HEADER], &identity), Some(Entries::new()));

        // Of two records of one key, the later wins.
        let mut twice = bytes.clone();
        twice.extend_from_slice(&name(3));
        twice.extend_from_slice(&name(9));
        assert_eq!(decode(&twice, &identity).unwrap().get(&name(3)), Some(&name(9)));

        // Written whole (creating missing parent directories on cold cache) and read back.
        let nonce = std::time::UNIX_EPOCH.elapsed().unwrap_or_default().as_nanos();
        let dir = std::env::temp_dir().join(format!("larp-manifest-test-{}-{nonce}", std::process::id()));
        let nested = dir.join("cold").join("cache");
        let path = nested.join(FILE);
        write_whole(&path, &bytes).unwrap();
        write_whole(&path, &twice).unwrap();
        assert_eq!(read_capped(&path, MAX_MANIFEST_BYTES).unwrap(), twice);
        assert!(read_capped(&path, (twice.len() - 1) as u64).is_err(), "oversize manifest rejected");
        assert_eq!(std::fs::read_dir(&nested).unwrap().count(), 1, "no temporary file left");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_32_hex_digit_keys_and_names_are_kept() {
        let key = "0123456789abcdef0123456789abcdef";
        let name = "fedcba9876543210fedcba9876543210";
        assert_eq!(hex16(key).map(|b| to_hex(&b)).as_deref(), Some(key));
        let mut entries = Entries::new();
        assert!(note_into(&mut entries, key, name));
        assert!(!note_into(&mut entries, key, name), "the same entry is no change");
        for bad in [
            "",
            "abc",
            "0123456789abcdef0123456789abcde",
            "0123456789abcdef0123456789abcdef0",
            "0123456789ABCDEF0123456789abcdef",
            "0123456789abcdef0123456789abcdeg",
            "0123456789abcdef0123456789abcdé",
        ] {
            assert_eq!(hex16(bad), None, "{bad:?}");
            assert!(!note_into(&mut entries, bad, name));
            assert!(!note_into(&mut entries, key, bad));
        }
        assert_eq!(entries.len(), 1);
        assert_eq!(entries.get(&hex16(key).unwrap()).map(to_hex).as_deref(), Some(name));
    }

    /// A name with this run's own static sampler places (`super::samplers`)
    /// is never kept: the next run would find this run's blob on disk under
    /// it and pass over a pipeline whose name by then is another.
    #[test]
    fn a_name_of_this_runs_own_is_never_kept_and_drops_the_entry() {
        let key = "0123456789abcdef0123456789abcdef";
        let name = "fedcba9876543210fedcba9876543210";
        let later = "00112233445566778899aabbccddeeff";
        let mut entries = Entries::new();
        assert!(!described_into(&mut entries, key, Some(name), true), "nothing to drop");
        assert!(entries.is_empty());
        assert!(described_into(&mut entries, key, Some(name), false));
        assert!(!described_into(&mut entries, key, None, false), "no name leaves the entry");
        assert_eq!(entries.get(&hex16(key).unwrap()).map(to_hex).as_deref(), Some(name));
        // Described again under this run's own name: the older entry goes.
        assert!(described_into(&mut entries, key, Some(later), true));
        assert!(entries.is_empty());
        assert!(!described_into(&mut entries, key, None, true));
        assert!(!described_into(&mut entries, "not a key", Some(name), true));
    }

    #[test]
    fn the_decision_passes_over_only_a_listed_blob_only_pipeline_on_disk() {
        for mode in [Mode::Off, Mode::On, Mode::Verify] {
            for warming in [false, true] {
                for listed in [false, true] {
                    for on_disk in [false, true] {
                        let expected = match (mode, warming && listed && on_disk) {
                            (Mode::On, true) => Warm::Skip,
                            (Mode::Verify, true) => Warm::Verify,
                            _ => Warm::Normal,
                        };
                        assert_eq!(
                            warm_decision(mode, warming, listed, on_disk),
                            expected,
                            "{mode:?} warming={warming} listed={listed} on_disk={on_disk}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn the_switch_reads_off_verify_and_on() {
        let mode = |value: Option<&str>| parse_mode(value.map(OsStr::new));
        for off in ["0", "off", "OFF", " false ", "no", "No", "0\r"] {
            assert_eq!(mode(Some(off)), Mode::Off, "{off:?}");
        }
        assert_eq!(mode(Some("verify")), Mode::Verify);
        assert_eq!(mode(Some(" Verify")), Mode::Verify);
        for on in [None, Some("1"), Some(""), Some(" "), Some("on"), Some("TRUE"), Some("yes")] {
            assert_eq!(mode(on), Mode::On, "{on:?}");
        }
        // Not one of the words: warned of, and on.
        for bogus in ["2", "disabled", "verify-all", "\"0\""] {
            assert_eq!(mode(Some(bogus)), Mode::On, "{bogus:?}");
        }
    }

    #[test]
    fn dred_is_runtime_only_so_toggling_never_invalidates_warm_manifest() {
        assert!(RUNTIME_ONLY.contains(&"LARP_D3D12_DRED"));
    }

    #[test]
    fn runtime_only_has_no_duplicates_and_excludes_all_new_and_retired_toggles_from_env_hash() {
        let mut seen = std::collections::HashSet::new();
        for &name in RUNTIME_ONLY {
            assert!(seen.insert(name), "duplicate RUNTIME_ONLY entry: {name}");
        }
        for var in [
            "LARP_PROMOTED_STAGE_CACHE",
            "LARP_D3D12_DRED",
            "LARP_RECOMP_RENDER",
            "LARP_PTLAS",
            "LARP_RT_MAX_BATCH",
            "LARP_RT_COMPACT_MOST",
            "LARP_RT_OFF_GLOSS",
            "LARP_ADAPTER",
            "LARP_CALM_LIGHTS",
            "LARP_CHILD_GUARD",
            "LARP_DENORMALS",
            "LARP_DS_TRIGGERS",
            "LARP_FILLED_LEVELS",
            "LARP_FOLD_SENDS",
            "LARP_MOUSE_CAMERA",
            "LARP_TITLE_MEMORY",
            "LARP_TITLE_PRIORITY_MAX",
            "LARP_XMA_CARRY",
            "LARP_XMA_HOLD_MS",
            "LARP_XMA_KEEP_DRY",
            "LARP_XMA_PRIORITY",
            "LARP_XMA_REFILL",
            "LARP_STAGE_IDLE_ADAPTIVE",
            "LARP_DESC_BATCH_32",
            "LARP_CONST_RAW_SRV_CACHE",
            "LARP_INDIRECT_ARGS_PIN",
            "LARP_THIN_DEMAND",
            "LARP_THIN_WAKE_COALESCE",
            "LARP_LASTING_CHANGED_PAGES",
            "LARP_APU_RECV_SPIN",
            "LARP_TABLE_LIST_CACHE",
            "LARP_INDIRECT_FAST_PATH",
            "LARP_HEAP_EVENTS_BATCH_READ",
            "LARP_ASYNC_DRAIN_HELD",
            "LARP_DSTORAGE_IC_ADMIT_2HIT",
            "LARP_DSTORAGE_STORE_DYNAMIC_AGAIN",
            "LARP_STAGE_RETIRE_BATCH",
            "LARP_READABLE_EPOCH_SKIP",
            "LARP_TABLEFILL_DELTA_PATCH",
            "LARP_GLOBAL_TABLE_LOCKFREE",
            "LARP_COPYBACK_FRAME_END",
            "LARP_ONE_QUEUE",
        ] {
            assert!(!affects_blobs(OsStr::new(var)), "{var} must not affect Parts::env");
        }
        assert!(
            affects_blobs(OsStr::new("LARP_RT_OPAQUE")),
            "LARP_RT_OPAQUE is a shader switch and must affect Parts::env"
        );
    }
}
