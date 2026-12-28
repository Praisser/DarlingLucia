import { useState } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { Copy, Plus, RotateCcw, Search, Terminal, Trash2 } from 'lucide-react'
import { isTauriRuntime } from '@/lib/tauriBridge'
import type { LauncherSettings } from '@/types/launcher'

type Category =
  | 'All'
  | 'CPU & Pacing'
  | 'GPU & Shaders'
  | 'Memory & VRAM'
  | 'AMD & Compat'
  | 'Diagnostics'
  | 'Custom'

interface EnvEntry {
  key: string
  category: Exclude<Category, 'All' | 'Custom'>
  cache: 'NONE' | 'FULL'
  description: string
  placeholder: string
  options?: string[]
  warnPath?: boolean
}

const ENV_CATALOG: EnvEntry[] = [
  { key: 'LARP_THIN_THREADS', category: 'CPU & Pacing', cache: 'NONE', description: 'Deferred command-list translator worker count (auto: 2 on <=12T, 4 on >12T).', placeholder: 'auto', options: ['', '2', '4', '6', '8'] },
  { key: 'LARP_SMOOTH_PACING', category: 'CPU & Pacing', cache: 'NONE', description: 'Adaptive blocking-flip frame pacer (auto-yields on FG/Frame Warp).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_PACE_HIRES_TIMER', category: 'CPU & Pacing', cache: 'NONE', description: 'High-resolution waitable timer for frame pacing.', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_PACE_SMOOTH', category: 'CPU & Pacing', cache: 'NONE', description: 'EMA pace floor smoothing against micro-spikes.', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_FLIP_REBASE', category: 'CPU & Pacing', cache: 'NONE', description: 'Rebase pacing deadline after late flips.', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_FRAME_CATCH_UP', category: 'CPU & Pacing', cache: 'NONE', description: 'Allow frame catch-up after hitches.', placeholder: '0', options: ['', '0', '1'] },
  { key: 'LARP_THREAD_PRIORITY_ISO', category: 'CPU & Pacing', cache: 'NONE', description: 'Isolate submit/worker thread priorities.', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_CORES', category: 'CPU & Pacing', cache: 'NONE', description: 'CPU affinity policy (set "free" to disable pinning).', placeholder: 'auto', options: ['', 'free'] },
  { key: 'LARP_DEFER_LISTS', category: 'CPU & Pacing', cache: 'NONE', description: 'Parallel deferred command-list recording.', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_SEND_AS_PREPARED', category: 'CPU & Pacing', cache: 'NONE', description: 'Submit prepared command lists directly (default 1, min_weight=24).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_SUBMIT_AHEAD', category: 'CPU & Pacing', cache: 'NONE', description: 'Offload queue Submit/Signal/Wait onto larp-submit-ahead (default 0; avoids stall & lets sendprep run).', placeholder: '0', options: ['', '0', '1'] },
  { key: 'LARP_CONSOLE_REWRITE', category: 'CPU & Pacing', cache: 'NONE', description: 'Static load-time .pdata Zen 2 instruction rewriter.', placeholder: 'auto', options: ['', 'auto', 'off'] },
  { key: 'LARP_PATCH_INSERTQ', category: 'CPU & Pacing', cache: 'NONE', description: 'Rewrite SSE4a extrq/insertq instructions statically.', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_FOLD_COPYBACK', category: 'GPU & Shaders', cache: 'NONE', description: 'Targeted per-buffer UAV barriers on copyback readbacks.', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_MERGE_SUBMIT_LISTS', category: 'GPU & Shaders', cache: 'NONE', description: 'Coalesce consecutive small closed command lists.', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_HEAP_DIRECT', category: 'GPU & Shaders', cache: 'NONE', description: 'Direct GPU_UPLOAD ring for graphics heap feeds.', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_WAVE32_SPLIT', category: 'GPU & Shaders', cache: 'FULL', description: 'Split half-independent Wave64 shaders to 2xWave32.', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_MESH_PRUNE', category: 'GPU & Shaders', cache: 'FULL', description: 'Prune dead mesh shader output attributes.', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_MESH_LANES', category: 'GPU & Shaders', cache: 'FULL', description: 'NVIDIA cards: some car, people, cable and shadow programs do the work of several threads in one. 0 turns it off, 2 or 4 use it for every mesh program.', placeholder: 'auto', options: ['', '0', '2', '4'] },
  { key: 'LARP_PACK_HALVES', category: 'GPU & Shaders', cache: 'FULL', description: 'NVIDIA cards: some car pipelines hand 16-bit values from one stage to the next two at a time. 0 turns it off, 1 uses it wherever it can.', placeholder: 'auto', options: ['', '0', '1'] },
  { key: 'LARP_FAST_PROGRAMS', category: 'GPU & Shaders', cache: 'FULL', description: 'NVIDIA cards: faster hand-written programs for light, reflections, culling and clouds. 0 runs the ones used before, 1 uses the new ones on any card.', placeholder: 'auto', options: ['', '0', '1'] },
  { key: 'LARP_FOG_PROGRAMS', category: 'GPU & Shaders', cache: 'FULL', description: 'NVIDIA cards: faster hand-written programs for fog, air and clouds. 0 runs the translated ones, 1 uses the new ones on any card.', placeholder: 'auto', options: ['', '0', '1'] },
  { key: 'LARP_QUAD_MASK_REPLACED', category: 'GPU & Shaders', cache: 'FULL', description: 'Route quad-masked foliage draws on replaced pixel shaders.', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_SUN_LEAF_ALPHA', category: 'GPU & Shaders', cache: 'NONE', description: 'Leaves cast their cut-out shape in ray-traced sun shadows above Low (default OFF).', placeholder: '0', options: ['', '0', '1'] },
  { key: 'LARP_PAD_VIBRATION', category: 'AMD & Compat', cache: 'NONE', description: 'Controller vibration. 0 turns it off, for pads that keep vibrating without end.', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_FIRST_SPEED', category: 'CPU & Pacing', cache: 'NONE', description: 'Objects new to the scene count as still, so their sun shadows show no dots.', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_CRASH_GUARDS', category: 'CPU & Pacing', cache: 'NONE', description: 'Keep the game running where a full pool or a missing object would end it.', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_WATER_DISTURBER_ORDER', category: 'CPU & Pacing', cache: 'NONE', description: 'Keep pool and fountain foam in its own frame so it does not flicker.', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_LIGHTING_SPLIT', category: 'CPU & Pacing', cache: 'NONE', description: 'Experimental: record the lighting on three threads at once (needs 6+ recording threads; time only logs how long it takes).', placeholder: '0', options: ['', '0', '1', 'time'] },
  { key: 'LARP_LIGHTING_GATES', category: 'GPU & Shaders', cache: 'FULL', description: 'Skip lighting work no active lane needs.', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_EARLY_DEPTH_RECOVER', category: 'GPU & Shaders', cache: 'FULL', description: 'Restore hardware early-Z on eligible pixel shaders.', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_SWAPCHAIN_BUFFERS', category: 'CPU & Pacing', cache: 'NONE', description: 'Native swapchain back buffers (default 3; 2 disables triple buffering).', placeholder: '3', options: ['', '3', '2', '4'] },
  { key: 'LARP_PRESENT_MAX_INFLIGHT', category: 'CPU & Pacing', cache: 'NONE', description: 'Cap queued native presents (default buffers-2; 0 unbounded).', placeholder: 'auto', options: ['', '0', '1', '2'] },
  { key: 'LARP_SEND_AS_PREPARED_MAX_INFLIGHT', category: 'CPU & Pacing', cache: 'NONE', description: 'Skip early batch splitting when queue signals in flight reach cap (default 2).', placeholder: '2', options: ['', '2', '0', '3'] },
  { key: 'LARP_PARALLEL_HEAP_PASS', category: 'CPU & Pacing', cache: 'NONE', description: 'Parallelize per-frame GPU heap buffer view pass across workers.', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_DESC_READ_YIELD', category: 'CPU & Pacing', cache: 'NONE', description: 'Yield briefly before parking on contended descriptor reads.', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_SEND_AS_PREPARED_MIN_WEIGHT', category: 'CPU & Pacing', cache: 'NONE', description: 'Minimum batch weight for early group dispatch (default 24 on <=12T).', placeholder: '24', options: ['', '24', '80', '160', '256'] },
  { key: 'LARP_POOLHEAP_ISOLATE_FMT26', category: 'Memory & VRAM', cache: 'NONE', description: 'Isolate Format 26 HDR surfaces in alias pool to fix night-time rainbow outlines.', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_ALIAS_OVERLAP_LIMIT', category: 'Memory & VRAM', cache: 'NONE', description: 'Bound alias pool host overlap by shared console bytes.', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_MVFG_CLEAN_RESOLVE', category: 'GPU & Shaders', cache: 'NONE', description: 'Enable the MVFG foliage, pillar, rear-window, and bumper-shadow resolve fixes.', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_ANISOTROPY', category: 'GPU & Shaders', cache: 'NONE', description: 'Upgrade linear/anisotropic dynamic samplers to N× AF (default 16, 0 disables).', placeholder: '16', options: ['', '16', '8', '4', '0'] },
  { key: 'LARP_DLSS_INT8', category: 'GPU & Shaders', cache: 'NONE', description: 'Force/enable DLSS INT8 SR standby guard on RTX 20/30 (auto-detects unlocker DLLs).', placeholder: 'auto', options: ['', '1', '0'] },
  { key: 'LARP_RAY_DENOISER', category: 'GPU & Shaders', cache: 'NONE', description: 'Unified ray denoiser backend (off, raw, beer_rr, nrd_reblur, ffx). Raw, ReBLUR & FFX 1.3 work on all GPUs/upscalers.', placeholder: 'off', options: ['', 'off', 'raw', 'beer_rr', 'nrd_reblur', 'ffx'] },
  { key: 'LARP_RR_PRESET', category: 'GPU & Shaders', cache: 'NONE', description: 'NVIDIA DLSS Ray Reconstruction preset (auto, d, e, f).', placeholder: 'auto', options: ['', 'auto', 'd', 'e', 'f'] },
  { key: 'LARP_BEER_RR_SCOPE', category: 'GPU & Shaders', cache: 'NONE', description: 'Beer RR (DLSS-RR) denoising scope (default reflections to prevent GI flicker).', placeholder: 'reflections', options: ['', 'reflections', 'reflections_gi', 'full'] },
  { key: 'LARP_DENOISE_SKIP_TITLE', category: 'GPU & Shaders', cache: 'NONE', description: 'Title denoiser bypass policy (spatial default keeps TemporalResolve2 active for camera matrices).', placeholder: 'spatial', options: ['', 'spatial', 'off', 'aggressive'] },
  { key: 'LARP_RR_MIP_BIAS', category: 'GPU & Shaders', cache: 'NONE', description: 'NVIDIA DLSS auto mip-bias curve under Ray Reconstruction for sharp road textures (default 1).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_RR_SANITIZE_COLOR', category: 'GPU & Shaders', cache: 'NONE', description: 'Clamp NaN/Inf/negative HDR values to 0 and <= 65000 before DLSS-RR evaluation (default 1).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_UPSCALER_MASKS', category: 'GPU & Shaders', cache: 'NONE', description: 'Enable 3x3 spatial-contrast reactive/firefly mask generation for DLSS-RR (default 1).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_VIEW_TABLE_CAP', category: 'Memory & VRAM', cache: 'NONE', description: 'Descriptor view-table entry cap (default RAM-tiered: 131072 <=16GB, 262144 24GB, 524288 >=32GB).', placeholder: 'auto', options: ['', '131072', '262144', '524288'] },
  { key: 'LARP_LIST_STATE_SHADOW', category: 'CPU & Pacing', cache: 'NONE', description: 'Per-HostList D3D12 COM state shadow with auto-invalidation on raw() (default 1).', placeholder: '1', options: ['', '0', '1'] },
  { key: 'LARP_NOP_CLWB', category: 'CPU & Pacing', cache: 'NONE', description: 'NOP console CLWB cache-line flushes on coherent PC RAM (default 1).', placeholder: '1', options: ['', '0', '1'] },
  { key: 'LARP_PATCH_CLZERO', category: 'CPU & Pacing', cache: 'NONE', description: 'Statically rewrite Zen 2 CLZERO instructions to GPR zeroing thunks when host CPU lacks CLZERO (default 1).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_STAND_PREFETCH', category: 'CPU & Pacing', cache: 'NONE', description: 'Prefetch staged descriptor entries and StagedMemo sets 3 slots ahead (default 1).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_DESCRIPTOR_COARSE_STRIPES', category: 'CPU & Pacing', cache: 'NONE', description: 'Share descriptor sequence stripes across 8 adjacent slots to cut atomic fences.', placeholder: '0', options: ['', '0', '1'] },
  { key: 'LARP_AUDIO_TAIL_SMT', category: 'CPU & Pacing', cache: 'NONE', description: 'Prefer tail SMT siblings via SetThreadIdealProcessor for audio threads (default 1 on <=12T).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_AUDIO_PRIORITY', category: 'CPU & Pacing', cache: 'NONE', description: 'Enable MMCSS Pro Audio / elevated audio thread priority (default 0 on <=12T, 1 on >12T).', placeholder: '0', options: ['', '0', '1'] },
  { key: 'LARP_DSP_CONVOLVE', category: 'CPU & Pacing', cache: 'NONE', description: 'DSP convolution reverb mode (on, dry passthrough without FIR, 0 silence).', placeholder: 'on', options: ['', 'on', 'dry', '0'] },
  { key: 'LARP_DELTA_BIND', category: 'CPU & Pacing', cache: 'NONE', description: 'Opt-in: per-stage & per-slot dirty_roots delta-bind (default 0, 1 enables).', placeholder: '0', options: ['', '0', '1'] },
  { key: 'LARP_THIN_EARLY_HANDOVER', category: 'CPU & Pacing', cache: 'NONE', description: 'Hand over medium/large thin command lists immediately on Close (default 1, 0 disables).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_JOIN_PARTS', category: 'CPU & Pacing', cache: 'NONE', description: 'Opt-in: prepare queue parts that are ready together in one submission (default 0, 1 enables).', placeholder: '0', options: ['', '0', '1'] },
  { key: 'LARP_QUEUE_COALESCE', category: 'CPU & Pacing', cache: 'NONE', description: 'Coalesce back-to-back Held::Run submissions separated only by met waits (default 1, 0 disables).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_HEAP_TLS_BATCH', category: 'CPU & Pacing', cache: 'NONE', description: 'Per-thread ThreadSmallBatch buffering for heapfeed::written (default 1, 0 disables).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_PICKS_INCREMENTAL', category: 'CPU & Pacing', cache: 'NONE', description: 'Incremental Picks::spans maintenance & fast HeapPass CLAIMED check (default 1, 0 disables).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_MIRROR_BATCH', category: 'CPU & Pacing', cache: 'NONE', description: 'Batch contiguous CopyDescriptorsSimple mirroring under block-striped made_locks (default 1, 0 disables).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_GLOBAL_TABLE_SPIN', category: 'CPU & Pacing', cache: 'NONE', description: 'Spin-check iterations on GLOBAL_TABLE_LOCK contention before blocking (default 32, 0..=512).', placeholder: '32' },
  { key: 'LARP_APU_DECODER_POOL', category: 'CPU & Pacing', cache: 'NONE', description: 'Pool idle Opus decoders across APU stream Deactivate/Activate (default 1, 0 disables).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_JOB_FUTEX', category: 'CPU & Pacing', cache: 'NONE', description: 'Use WaitOnAddress/WakeByAddressSingle for SysDependency job waits (default 1, 0 disables).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_CAS_TO_LOCK_ADD', category: 'CPU & Pacing', cache: 'NONE', description: 'Rewrite verified [gfxContext+0x12198] CAS loops to LOCK ADD/XADD (default 1, 0 disables).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_DIV4_PATCH', category: 'CPU & Pacing', cache: 'NONE', description: 'Rewrite verified unsigned div-by-4 sites to SHR EAX, 2 (default 1, 0 disables).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_FAST_TANF', category: 'CPU & Pacing', cache: 'NONE', description: 'Use <0.5 ULP Pade [7/6] tanf IAT replacement (default 1, 0 disables).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_PSO_CACHE', category: 'CPU & Pacing', cache: 'NONE', description: 'Lock-free 128x2 TLS guest PSO lookup cache (default 1, 0 disables).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_NATIVE_JOBS_EXT', category: 'CPU & Pacing', cache: 'NONE', description: 'Native SysDependency hooks, AVX2 visibility culling, and UPDATE_LOOP prefetch (default 1, 0 disables).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_BARRIER_COALESCE', category: 'CPU & Pacing', cache: 'NONE', description: 'Coalesce consecutive D3D12 barriers and adjacent subresource transitions (default 1, 0 disables).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_HEAP_WATCH_INDEX', category: 'CPU & Pacing', cache: 'NONE', description: 'Page-bucketed WatchIndex for HeapPass watched-range lookups (default 1, 0 disables).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_SHADOW_RADIX', category: 'CPU & Pacing', cache: 'NONE', description: 'Lock-free 2-level 64 KiB granule radix tree for shadow::found() (default 1, 0 disables).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_DSTORAGE_INFLATE_CACHE_MB', category: 'Memory & VRAM', cache: 'NONE', description: 'Fixed in-RAM DirectStorage zlib inflate cache MiB ceiling (unset = elastic 128..1024 MiB, 0 disables).', placeholder: 'auto' },
  { key: 'LARP_DSTORAGE_INFLATE_CACHE_DYNAMIC', category: 'Memory & VRAM', cache: 'NONE', description: 'Elastic 128..1024 MiB DirectStorage inflate cache with 64 MiB hysteresis and gradual 10-15% shard trim (default 1, 0 disables).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_DSTORAGE_HOT_HASH', category: 'Memory & VRAM', cache: 'NONE', description: 'Fixed-8 GB one-time hot-hash DirectStorage SSD cache from hot_hashes.bin (auto when present, 0 forces Off).', placeholder: 'auto', options: ['', '1', '0'] },
  { key: 'LARP_DSTORAGE_HOT_PROFILE', category: 'Memory & VRAM', cache: 'NONE', description: 'Capture Mode: disables all DirectStorage disk store I/O and writes hot_hashes.bin every 60s + exit (default 0, 1 enables).', placeholder: '0', options: ['', '0', '1'] },
  { key: 'LARP_DSTORAGE_BURST', category: 'CPU & Pacing', cache: 'NONE', description: 'Pre-spawned parked burst DirectStorage worker (2 -> 3 max on 6C/12T tail SMT; default 1, 0 disables).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_BUFFER_SEQ_ISOLATE', category: 'CPU & Pacing', cache: 'NONE', description: 'Isolate buffer copy caches from texture-only stage::changed bumps (default 1, 0 disables).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_ENTRY_BUSY_DIRECT', category: 'CPU & Pacing', cache: 'NONE', description: 'Direct-slot fallback after 96 spins on contested staged descriptor entries (default 1, 0 disables).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_HOLD_ONCE', category: 'CPU & Pacing', cache: 'NONE', description: 'Deduplicate repeated HostList::keep() COM holds per list with 1-slot fast check (default 1, 0 disables).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_SRV_REMAKE_BATCH', category: 'CPU & Pacing', cache: 'NONE', description: 'Batch event SRV remakes through a thread-local scratch descriptor heap (default 1, 0 disables).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_FEED_REPLAY_SPLIT', category: 'CPU & Pacing', cache: 'NONE', description: 'Parallelize >= 1 MiB fed-heap replays across workers while keeping small frames serial (default 1, 0 disables).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_TABLEFILL_CACHE', category: 'CPU & Pacing', cache: 'NONE', description: '64-slot TLS descriptor table layout cache with header-sig validation (default 1, 0 disables).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_FUSED_CARD_FETCH', category: 'GPU & Shaders', cache: 'NONE', description: 'Opt-in: fused uint4 CARD_COMPARE_AND_FETCH shader (default 0, 1 enables).', placeholder: '0', options: ['', '0', '1'] },
  { key: 'LARP_SPLIT_CARD_INFLIGHT', category: 'GPU & Shaders', cache: 'NONE', description: 'Opt-in: allow disjoint Graphics/Compute card flights without unconditional serialization (default 0).', placeholder: '0', options: ['', '0', '1'] },
  { key: 'LARP_RT_OWN_SCRATCH', category: 'GPU & Shaders', cache: 'NONE', description: 'Lend working memory to ray-tracing builds the game gave too little, so the object is not missing from shadows and reflections.', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_RT_BLAS_DEDUP', category: 'GPU & Shaders', cache: 'NONE', description: 'Opt-in: lossless same-batch duplicate RT BLAS build/refit deduplication (default 0, 1 enables).', placeholder: '0', options: ['', '0', '1'] },
  { key: 'LARP_EI_COALESCE', category: 'GPU & Shaders', cache: 'NONE', description: 'Opt-in: coalesce >=4 identical-state draws via ExecuteIndirect (default 0).', placeholder: '0', options: ['', '0', '1'] },
  { key: 'LARP_BYTEVIEW_CACHE', category: 'GPU & Shaders', cache: 'NONE', description: 'Opt-in: per-frame byteviews::srv descriptor lookup cache (default 0, 1 enables).', placeholder: '0', options: ['', '0', '1'] },
  { key: 'LARP_PTLAS', category: 'GPU & Shaders', cache: 'NONE', description: 'Persistent top-level acceleration structure updates instead of full rebuilds (default 1, 0 disables).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_PTLAS_REBUILD_EVERY', category: 'GPU & Shaders', cache: 'NONE', description: 'Periodic full TLAS rebuild cadence in frames when LARP_PTLAS=1 (default auto).', placeholder: 'auto' },
  { key: 'LARP_RT_TRACE_PREF', category: 'GPU & Shaders', cache: 'NONE', description: 'Ray-tracing trace preference and fast-trace flags (default auto, 0 disables).', placeholder: 'auto', options: ['', 'auto', '1', '0'] },
  { key: 'LARP_RT_TRANSIENT_POOL', category: 'GPU & Shaders', cache: 'NONE', description: 'Pooled transient RT scratch and instance allocations (default 1, 0 disables).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_RT_BUILD_OVERLAP', category: 'GPU & Shaders', cache: 'NONE', description: 'Overlap RT BLAS/TLAS builds across independent command lists (default 1, 0 disables).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_RT_COMPACTION', category: 'GPU & Shaders', cache: 'NONE', description: 'Enable RT acceleration structure compaction (default 1, 0 disables).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_RT_RECORD_SCRATCH', category: 'GPU & Shaders', cache: 'NONE', description: 'Per-recorder RT scratch suballocation (default 1, 0 disables).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_PIECES_READ_APART', category: 'CPU & Pacing', cache: 'NONE', description: 'Track read and written marks separately per 64 KiB streamed piece (default 1, 0 disables).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_PIPELINE_READY_FAST', category: 'CPU & Pacing', cache: 'NONE', description: 'Lock-free fast path in pipeline::make::ready() once settled (default 1, 0 disables).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_SUBRENDER_LPT', category: 'CPU & Pacing', cache: 'NONE', description: 'Subrender worker-queue LPT scheduling mode (default dynamic, off disables).', placeholder: 'dynamic', options: ['', 'dynamic', 'all', 'top4', 'top6', 'off'] },
  { key: 'LARP_RECOMP_TABLES', category: 'CPU & Pacing', cache: 'NONE', description: 'Native Rust descriptor-table filler detours (default 1, 0 disables).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_RECOMP_RING', category: 'CPU & Pacing', cache: 'NONE', description: 'Native Rust constant-ring allocator detours (default 1, 0 disables).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_RECOMP_RENDER', category: 'CPU & Pacing', cache: 'NONE', description: 'Native Rust render-thread binding and indirect-draw detours (default 0, 1 enables).', placeholder: '0', options: ['', '0', '1'] },
  { key: 'LARP_RECOMP_JOBS', category: 'CPU & Pacing', cache: 'NONE', description: 'Native Rust job-dependency ring and enqueue detours (default 1, 0 disables).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_RECOMP_MEM', category: 'CPU & Pacing', cache: 'NONE', description: 'Native Rust Heap 0/2 resource allocator detours (default 1, 0 disables).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_RECOMP_STREAM_GC', category: 'CPU & Pacing', cache: 'NONE', description: 'Native Rust streaming slot lookup and script GC detours (default 1, 0 disables).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_RECOMP_CORE_RT', category: 'CPU & Pacing', cache: 'NONE', description: 'Native Rust core runtime helper detours (default 1, 0 disables).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_RECOMP_CLOCK', category: 'CPU & Pacing', cache: 'NONE', description: 'Title clock millisecond carry, step-floor, and script-rate hooks (default 1, 0 disables).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_RECOMP_JOB_PACKETS', category: 'CPU & Pacing', cache: 'NONE', description: 'Batched 16-job priority ring publisher (default 1, 0 disables).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_STAGE_IDLE_ADAPTIVE', category: 'GPU & Shaders', cache: 'NONE', description: 'Adaptive staged descriptor idle retention 32/8/4 frames (default 1, 0 fixes at 4).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_DESC_BATCH_32', category: 'CPU & Pacing', cache: 'NONE', description: '32-slot batched descriptor-record reads in State::stand (default 1, 0 disables).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_CONST_RAW_SRV_CACHE', category: 'GPU & Shaders', cache: 'NONE', description: 'Per-list constant-buffer raw SRV deduplication cache (default 1, 0 disables).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_INDIRECT_ARGS_PIN', category: 'CPU & Pacing', cache: 'NONE', description: 'Pin resolved Shadow across consecutive ExecuteIndirect calls (default 1, 0 disables).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_THIN_DEMAND', category: 'CPU & Pacing', cache: 'NONE', description: 'Demand-driven worker priority boost & WORKER_QUANTUM=1 handoff in thin.rs (default 1, 0 disables).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_THIN_WAKE_COALESCE', category: 'CPU & Pacing', cache: 'NONE', description: 'Coalesce larp-list-* worker wakeups when no workers are idle (default 1, 0 disables).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_LASTING_CHANGED_PAGES', category: 'Memory & VRAM', cache: 'NONE', description: 'Upload only changed 4 KiB pages on lasting fed-heap WriteBack (default 1, 0 disables).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_APU_RECV_SPIN', category: 'CPU & Pacing', cache: 'NONE', description: 'Brief 16-iter spin_loop() before kernel wait on larp-apu-* workers (default 1, 0 disables).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_ALLOW_TAA_OFF', category: 'GPU & Shaders', cache: 'NONE', description: 'Allow taa=0 while temporal upscaler (DLSS/FSR/XeSS) is active (default 0, guards jitter).', placeholder: '0', options: ['', '0', '1'] },
  { key: 'MIMALLOC_ARENA_EAGER_COMMIT', category: 'Memory & VRAM', cache: 'NONE', description: 'Eagerly commit mimalloc arenas (auto-enabled by launcher on >=16 GiB RAM).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'MIMALLOC_ALLOW_LARGE_OS_PAGES', category: 'Memory & VRAM', cache: 'NONE', description: 'Opt-in 2 MiB OS large pages in mimalloc (requires SeLockMemoryPrivilege + non-elevated launch).', placeholder: '0', options: ['', '0', '1'] },
  { key: 'LARP_PLACED_UNMAP_EVICT', category: 'Memory & VRAM', cache: 'NONE', description: 'Evict placed textures when guest virtual memory unmaps.', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_KEPT_MIPS_MB', category: 'Memory & VRAM', cache: 'NONE', description: 'Optional cap on kept streamed mip memory (MiB).', placeholder: 'auto' },
  { key: 'LARP_XMEM_JOIN_VIEWS', category: 'Memory & VRAM', cache: 'NONE', description: 'Neighbor-view coalescing in XMemMapPhysicalPages (auto: Wine only, 0 off, 1 force on).', placeholder: 'auto', options: ['', 'auto', '0', '1'] },
  { key: 'LARP_DSTORAGE_LOW_IO_PRIO', category: 'Memory & VRAM', cache: 'NONE', description: 'Demote DirectStorage I/O & decompression threads to BELOW_NORMAL (default 1 on <=12T).', placeholder: 'auto', options: ['', '1', '0'] },
  { key: 'LARP_KEPT_ZLIB_MB', category: 'Memory & VRAM', cache: 'NONE', description: 'Keep recently unpacked zlib data in memory, in MB (auto: 192 at 16 GB of RAM, more above 32 GB; 0 off).', placeholder: 'auto', options: ['', '0', '192', '384', '768'] },
  { key: 'LARP_DSTORAGE_THREADS', category: 'Memory & VRAM', cache: 'NONE', description: 'Override DirectStorage decompression worker count (default 2 on <=12T).', placeholder: 'auto' },
  { key: 'LARP_DSTORAGE_STORE_WRITES', category: 'Memory & VRAM', cache: 'NONE', description: 'DirectStorage disk cache write policy (grow_only stops at cap with zero evictions, 1 wrap, 0 read-only).', placeholder: 'grow_only', options: ['', 'grow_only', '1', '0'] },
  { key: 'LARP_HEAP_DIRECT', category: 'Memory & VRAM', cache: 'NONE', description: 'Opt-in: CPU-mapped GPU_UPLOAD heap direct writes (default 0, 1 enables).', placeholder: '0', options: ['', '0', '1'] },
  { key: 'LARP_HEAP_AHEAD', category: 'Memory & VRAM', cache: 'NONE', description: 'Background fed-heap ahead staging (default 0, 1 enables).', placeholder: '0', options: ['', '0', '1'] },
  { key: 'LARP_CACHE_DIR', category: 'Memory & VRAM', cache: 'NONE', description: 'Override shader/pipeline cache directory.', placeholder: 'default', warnPath: true },
  { key: 'LARP_DATA_DIR', category: 'Memory & VRAM', cache: 'NONE', description: 'Override title saves/data directory.', placeholder: 'default', warnPath: true },
  { key: 'LARP_COMPILER_GUARD', category: 'AMD & Compat', cache: 'NONE', description: 'SEH guard around D3D12 PSO compilation.', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_NO_LIVE_QUADS', category: 'AMD & Compat', cache: 'FULL', description: 'Force kill-exit instead of live-quad continuation.', placeholder: 'auto', options: ['', '1', '0'] },
  { key: 'LARP_HEAP_FIRST_LANE', category: 'AMD & Compat', cache: 'FULL', description: 'Windows AMD PS WaveReadFirstLane heap indexing.', placeholder: 'auto', options: ['', '1', '0'] },
  { key: 'LARP_ANTILAG2', category: 'AMD & Compat', cache: 'NONE', description: 'AMD Anti-Lag 2 latency reduction (auto-paused with XeLL).', placeholder: '1', options: ['', '1', '0'] },
  { key: 'LARP_HANG_FALLBACK', category: 'Diagnostics', cache: 'NONE', description: 'Arm last-64 submitted shader fallback after TDR.', placeholder: '0', options: ['', '0', '1'] },
  { key: 'LARP_D3D12_DRED', category: 'Diagnostics', cache: 'NONE', description: 'Enable D3D12 DRED breadcrumbs on device removal.', placeholder: '0', options: ['', '0', '1'] },
  { key: 'LARP_CARD_TIMES', category: 'Diagnostics', cache: 'NONE', description: 'Log per-pass GPU timing breakdown.', placeholder: '0', options: ['', '0', '1'] },
]

const CATEGORIES: Category[] = [
  'All',
  'CPU & Pacing',
  'GPU & Shaders',
  'Memory & VRAM',
  'AMD & Compat',
  'Diagnostics',
  'Custom',
]

export default function DevEnvTab({
  settings,
  onUpdateSettings,
}: {
  settings: LauncherSettings
  onUpdateSettings: (patch: Partial<LauncherSettings>) => void
}) {
  const [query, setQuery] = useState('')
  const [category, setCategory] = useState<Category>('All')
  const [customKey, setCustomKey] = useState('')
  const [customVal, setCustomVal] = useState('')
  const [sysEnvOpen, setSysEnvOpen] = useState(false)
  const [sysEnv, setSysEnv] = useState<Record<string, string> | null>(null)
  const [copied, setCopied] = useState(false)

  const catalogKeys = new Set(ENV_CATALOG.map((e) => e.key))
  const customKeys = Object.keys(settings.envOverrides).filter((k) => !catalogKeys.has(k))
  const q = query.trim().toLowerCase()

  const setOverride = (key: string, val: string) => {
    const nextOverrides = { ...settings.envOverrides }
    if (val === '') {
      delete nextOverrides[key]
    } else {
      nextOverrides[key] = val
    }
    onUpdateSettings({ envOverrides: nextOverrides })
  }

  const toggleRemoved = (key: string) => {
    const has = settings.envRemoved.includes(key)
    const nextRemoved = has
      ? settings.envRemoved.filter((k) => k !== key)
      : [...settings.envRemoved, key]
    onUpdateSettings({ envRemoved: nextRemoved })
  }

  const validCustomKey = /^[A-Z0-9_]+$/.test(customKey)
  const addCustom = () => {
    if (!validCustomKey || !customVal.trim()) return
    setOverride(customKey, customVal.trim())
    setCustomKey('')
    setCustomVal('')
  }

  const copyPowerShell = () => {
    const lines = [
      ...settings.envRemoved.map((k) => `Remove-Item Env:${k} -ErrorAction SilentlyContinue`),
      ...Object.entries(settings.envOverrides).map(([k, v]) => `$env:${k}="${v}"`),
    ]
    navigator.clipboard?.writeText(lines.join('\n'))
    setCopied(true)
    setTimeout(() => setCopied(false), 1500)
  }

  const loadSysEnv = async () => {
    const next = !sysEnvOpen
    setSysEnvOpen(next)
    if (next && isTauriRuntime()) {
      const res = await invoke<Record<string, string>>('get_system_larp_env').catch(() => ({}))
      setSysEnv(res)
    }
  }

  const filteredCatalog = ENV_CATALOG.filter((e) => {
    if (category === 'Custom') return false
    if (category !== 'All' && e.category !== category) return false
    if (!q) return true
    return e.key.toLowerCase().includes(q) || e.description.toLowerCase().includes(q)
  })

  return (
    <div className="space-y-4">
      <div className="flex flex-wrap items-center gap-2">
        <div className="relative flex-1 min-w-[200px]">
          <Search className="w-3.5 h-3.5 text-[#7c7c7c] absolute left-3 top-1/2 -translate-y-1/2" />
          <input
            type="text"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder="Filter LARP_* variables..."
            className="w-full h-8.5 pl-8.5 pr-3 rounded-lg bg-[#0b0b0b] border border-[#262626] text-[12px] text-white placeholder-[#666666]"
          />
        </div>
        <div className="flex flex-wrap gap-1.5">
          {CATEGORIES.map((cat) => (
            <button
              key={cat}
              type="button"
              onClick={() => setCategory(cat)}
              className={`h-7 px-2.5 rounded-lg text-[11px] font-medium border transition-colors cursor-pointer ${
                category === cat
                  ? 'bg-[#181818] text-white border-[#383838]'
                  : 'bg-[#0b0b0b] text-[#888888] border-[#222222] hover:text-white'
              }`}
            >
              {cat}
            </button>
          ))}
        </div>
      </div>

      <section className="rounded-xl bg-[#141414] border border-[#222222] divide-y divide-[#1f1f1f]">
        {filteredCatalog.map((item) => {
          const val = settings.envOverrides[item.key] ?? ''
          const removed = settings.envRemoved.includes(item.key)
          return (
            <div key={item.key} className="px-4 py-2.5 flex items-center justify-between gap-3">
              <div className="min-w-0">
                <div className="flex items-center gap-2 flex-wrap">
                  <code className="text-[12px] font-mono text-white">{item.key}</code>
                  <span
                    className={`px-1.5 py-0.5 rounded text-[10px] font-medium border ${
                      item.cache === 'FULL'
                        ? 'bg-[#2a1d10] text-[#f59e0b] border-[#4d3319]'
                        : 'bg-[#0f2419] text-[#10b981] border-[#1d402c]'
                    }`}
                  >
                    Cache: {item.cache}
                  </span>
                  {item.warnPath && (
                    <span className="px-1.5 py-0.5 rounded text-[10px] font-medium bg-[#261616] text-[#f87171] border border-[#452222]">
                      Path override
                    </span>
                  )}
                </div>
                <div className="text-[11px] text-[#7c7c7c] mt-0.5">{item.description}</div>
              </div>
              <div className="flex items-center gap-1.5 shrink-0">
                {item.options ? (
                  <select
                    value={val}
                    disabled={removed}
                    onChange={(e) => setOverride(item.key, e.target.value)}
                    className="h-7.5 px-2 rounded-lg bg-[#0b0b0b] border border-[#262626] text-[11.5px] text-white cursor-pointer disabled:opacity-40"
                  >
                    {item.options.map((opt) => (
                      <option key={opt || 'default'} value={opt}>
                        {opt === '' ? `Default (${item.placeholder})` : opt}
                      </option>
                    ))}
                  </select>
                ) : (
                  <input
                    type="text"
                    value={val}
                    disabled={removed}
                    placeholder={item.placeholder}
                    onChange={(e) => setOverride(item.key, e.target.value)}
                    className="w-28 h-7.5 px-2 rounded-lg bg-[#0b0b0b] border border-[#262626] text-[11.5px] text-white placeholder-[#555555] disabled:opacity-40"
                  />
                )}
                <button
                  type="button"
                  title="Remove from child environment"
                  onClick={() => toggleRemoved(item.key)}
                  className={`h-7.5 px-2 rounded-lg border text-[11px] cursor-pointer ${
                    removed
                      ? 'bg-[#2a1515] text-[#f87171] border-[#4d2424]'
                      : 'bg-[#0b0b0b] text-[#7c7c7c] border-[#222222] hover:text-white'
                  }`}
                >
                  Unset
                </button>
                {(val !== '' || removed) && (
                  <button
                    type="button"
                    title="Reset row"
                    onClick={() => {
                      setOverride(item.key, '')
                      if (removed) toggleRemoved(item.key)
                    }}
                    className="h-7.5 w-7.5 rounded-lg bg-[#0b0b0b] border border-[#222222] text-[#888888] hover:text-white flex items-center justify-center cursor-pointer"
                  >
                    <RotateCcw className="w-3 h-3" />
                  </button>
                )}
              </div>
            </div>
          )
        })}

        {(category === 'All' || category === 'Custom') &&
          customKeys
            .filter((k) => !q || k.toLowerCase().includes(q))
            .map((key) => (
              <div key={key} className="px-4 py-2.5 flex items-center justify-between gap-3">
                <div className="flex items-center gap-2">
                  <code className="text-[12px] font-mono text-white">{key}</code>
                  <span className="px-1.5 py-0.5 rounded text-[10px] font-medium bg-[#181818] text-[#a3a3a3] border border-[#2a2a2a]">
                    Custom
                  </span>
                </div>
                <div className="flex items-center gap-1.5">
                  <input
                    type="text"
                    value={settings.envOverrides[key] ?? ''}
                    onChange={(e) => setOverride(key, e.target.value)}
                    className="w-32 h-7.5 px-2 rounded-lg bg-[#0b0b0b] border border-[#262626] text-[11.5px] text-white"
                  />
                  <button
                    type="button"
                    onClick={() => setOverride(key, '')}
                    className="h-7.5 w-7.5 rounded-lg bg-[#0b0b0b] border border-[#222222] text-[#888888] hover:text-[#f87171] flex items-center justify-center cursor-pointer"
                  >
                    <Trash2 className="w-3.5 h-3.5" />
                  </button>
                </div>
              </div>
            ))}
      </section>

      <section className="rounded-xl bg-[#141414] border border-[#222222] p-3.5 space-y-2.5">
        <div className="text-[12px] font-medium text-white flex items-center gap-1.5">
          <Terminal className="w-3.5 h-3.5 text-[#888888]" />
          Add Custom Child-Process Override
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <input
            type="text"
            value={customKey}
            onChange={(e) => setCustomKey(e.target.value.toUpperCase())}
            placeholder="LARP_CUSTOM_KEY"
            className="flex-1 min-w-[160px] h-8 px-2.5 rounded-lg bg-[#0b0b0b] border border-[#262626] font-mono text-[11.5px] text-white placeholder-[#555555]"
          />
          <input
            type="text"
            value={customVal}
            onChange={(e) => setCustomVal(e.target.value)}
            placeholder="value"
            className="w-36 h-8 px-2.5 rounded-lg bg-[#0b0b0b] border border-[#262626] font-mono text-[11.5px] text-white placeholder-[#555555]"
          />
          <button
            type="button"
            disabled={!validCustomKey || !customVal.trim()}
            onClick={addCustom}
            className="h-8 px-3 rounded-lg bg-[#ededed] text-[#0a0a0a] text-[12px] font-medium inline-flex items-center gap-1 disabled:opacity-40 cursor-pointer"
          >
            <Plus className="w-3.5 h-3.5" />
            Add
          </button>
        </div>
      </section>

      <div className="flex flex-wrap items-center justify-between gap-2 pt-1">
        <div className="flex items-center gap-2">
          <button
            type="button"
            onClick={copyPowerShell}
            className="h-8 px-3 rounded-lg bg-[#0d0d0d] hover:bg-[#1a1a1a] border border-[#262626] text-[12px] text-[#cccccc] inline-flex items-center gap-1.5 cursor-pointer"
          >
            <Copy className="w-3.5 h-3.5" />
            {copied ? 'Copied!' : 'Copy as PowerShell'}
          </button>
          <button
            type="button"
            onClick={() => onUpdateSettings({ envOverrides: {}, envRemoved: [] })}
            className="h-8 px-3 rounded-lg bg-[#0d0d0d] hover:bg-[#1a1a1a] border border-[#262626] text-[12px] text-[#cccccc] inline-flex items-center gap-1.5 cursor-pointer"
          >
            <RotateCcw className="w-3.5 h-3.5" />
            Reset All Overrides
          </button>
        </div>
        <button
          type="button"
          onClick={loadSysEnv}
          className="h-8 px-3 rounded-lg bg-[#0d0d0d] hover:bg-[#1a1a1a] border border-[#262626] text-[12px] text-[#888888] hover:text-white cursor-pointer"
        >
          {sysEnvOpen ? 'Hide' : 'Active'} Windows User Env (LARP_*)
        </button>
      </div>

      {sysEnvOpen && (
        <section className="rounded-xl bg-[#0b0b0b] border border-[#222222] p-3 text-[11px] font-mono text-[#a3a3a3] space-y-1">
          {sysEnv && Object.keys(sysEnv).length > 0 ? (
            Object.entries(sysEnv).map(([k, v]) => (
              <div key={k} className="truncate">
                <span className="text-white">{k}</span>={v}
              </div>
            ))
          ) : (
            <div className="text-[#666666]">No persistent LARP_* variables in current environment.</div>
          )}
        </section>
      )}
    </div>
  )
}
