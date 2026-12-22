# DarlingLucia

**DarlingLucia** is an open-source, clean-room Windows Direct3D 12 Xbox Series compatibility runtime and desktop launcher built for smooth frame pacing, low-memory stability, and effortless one-click updates.

> **Clean-room project:** Contains zero proprietary game files, binaries, assets, or keys. Point the launcher at your local Xbox Series / GDK title folder. Licensed under **GPL-3.0-or-later** ([`LICENSE`](LICENSE)).  
> **Contributors & AI agents:** See [`AGENTS.md`](AGENTS.md) for build commands, verification gates, and profiling notes.

---

## Install Once — Update From Inside the Launcher

1. Download and run **`DarlingLucia-vX.Y.Z-Setup.exe`** from [Releases](https://github.com/Praisser/DarlingLucia/releases/latest).
   - Per-user Windows installer (**zero Administrator prompt**), creates Desktop & Start Menu shortcuts, and registers cleanly in Windows **Apps & Features**.
2. Open **DarlingLucia Launcher**. The **Play** page's readiness checks show what's missing: pick your local title folder and click **Install** for the **D3D12 Agility SDK** and **DLSS** (NVIDIA), **FSR 3** (AMD / Intel), or **Intel XeSS 3.0.2** (from the **SDKs** tab). The hardware-aware **Auto** profile sets everything else from your GPU vendor, VRAM, and RAM.
3. **NVIDIA users:** Approve the one-time **NVIDIA Shader Heap** prompt (raises the 512 MiB driver default to 1024/2048 MiB to prevent `0x887A0005` Device Removed crashes).
4. Click **Play**. Future launcher & runtime releases update directly from inside the launcher while preserving your saves, caches, and previous builds.

> **Important — 1st Run vs. 2nd Run:**  
> Your **first launch** compiles shaders cold — do not judge performance or submit a benchmark report from it. Your **2nd launch** loads pipelines much faster and shows real FPS and 1% lows.

> **Saves & Shader Cache (Isolated to DarlingLucia):**  
> Saves (`%LOCALAPPDATA%\DarlingLucia\data`) and shader cache (`%LOCALAPPDATA%\DarlingLucia\Cache`) are stored separately from other builds and preserved across every build you switch to in the launcher. If you already have saves or a warm cache from another build (e.g. `%LOCALAPPDATA%\larp\`), you can copy or link them into those folders from **Setup → Folders & Paths**.

---

## What's New in v2.5.0

- **Sub-µs Host CPU & Submission Pipeline (`Cache: NONE`):**
  - `thin.rs` 1536-word command chunks, `CaptureShadow` + batch lock, wake coalescing, per-thread `TLS_BACKS` pool, and `LARP_MERGE_SUBMIT_LISTS=1` coalescing consecutive small thin-recorded lists onto one open `HostList`.
  - `stage.rs` `Order` ring + 2-way `StagedMemo`, `ReadDedup` L1, `TableListsCache` (`MadeInline`), `LastBind` fast-skip, `LARP_INPUT_SHADOW` (`host_vb`/`host_ib`), inline `RootConst`, single-read `State::stand` decode, multi-table `own_table_cache`, `LARP_BYTE_VIEW_CACHE`, `pipelines_held` per-list PSO/root hold dedup (`LARP_PIPELINES_HELD_DEDUP`), and direct `DispatchMesh` (`list7`).
  - 4× unrolled AVX2 `safecopy` (zero-`vzeroupper`), `LARP_UPLOADED_SLAB`, `LARP_OFFLOCK_REAP`, 2-level `DynamicPool` slot summary + `is_buffer` bitmap, and atomic `bvh::arena_entry` cache.
  - `crates/larp-recomp` (`LARP_RECOMP=1`): **18/18** prologue-verified AVX2+FMA / AVX-512 detours (`ClearBoundDescriptorSlots`, `CriticalSectionLock*`, `MarkStreamingBit*`, `Spatial*Cull`, `AllocLcmBump`, `ComputeLodScale`, `LookupShaderParamSet`, etc.) + `.pdata` static Zen 2 `insertq`/`extrq` trampoline patching (`LARP_PATCH_INSERTQ`) & `monitorx`/`mwaitx` patching (`LARP_PATCH_WAITS=1`).
  - **W5 Continuous CPU/GPU Pipelining & Parallel Heap Pass (`Cache: NONE`):** `LARP_SWAPCHAIN_BUFFERS=3` native triple buffering + `LARP_PRESENT_MAX_INFLIGHT` + `outputrate` exact-divisor VSync, non-draining CPU fence waits, `LARP_SEND_AS_PREPARED=1` 3-part early dispatch (`LARP_SEND_AS_PREPARED_MAX_INFLIGHT=2`), `HeapPassPool` parallel GPU heap pass (`LARP_PARALLEL_HEAP_PASS`), `LARP_DESC_READ_YIELD`, and 1,024-shard `texture_layout` CPU cache.
- **Stutter Elimination, GPU Bubble Cuts & Frame Pacing (`Cache: NONE`):**
  - `LARP_FOLD_COPYBACK=1`: replaces global `pResource = NULL` UAV barriers in `copyback::behind` with targeted per-buffer UAV barriers and skips empty copybacks.
  - In-world driver shader-compiler thread throttler (`LARP_THROTTLE_D3D_BG=1`), `ID3D12Device6::SetBackgroundProcessingMode(DISABLE)` (`LARP_D3D_BG_WORK`), and `LARP_MMCSS_WAIT_GUARD=1`.
  - High-res waitable timer (`LARP_PACE_HIRES_TIMER`), adaptive `PaceFloor` with asymmetric fast-decay, and thread priority isolation (`LARP_THREAD_PRIORITY_ISO`).
  - Targeted UAV & copy buffer barriers (`LARP_TARGETED_UAV_BARRIERS`, `LARP_TARGETED_COPY_BARRIERS`), `LARP_BARRIER_NOOP_READ`, TLS barrier scratch reuse (`LARP_BARRIER_SCRATCH_REUSE`), and transitive `copy_fence` waits.
- **Audio & DirectStorage Acceleration:**
  - Vendored **`libdeflate 1.27`**, **AVX2 `libopus 1.5.2`**, **`fast-bcpack 0.2.0`**, persistent `FORMAT=2` ZLIB DirectStorage store with 128 MiB hysteresis + uncached retry, lock-free APU worker pool with Dekker `SeqCst`, and `apu/short.rs` short-clip cache.
- **Wave32 Split, Real `mesh_prune`, Early-Z, Visual Parity & Public-Release Safety (`Cache v6`):**
  - **Static Wave64 → 2×Wave32 Split (`LARP_WAVE32_SPLIT=1`):** proves `own_bits` loops + `Atom::Uniform` exits with zero cross-half exchange (`wave32_split=147` compute pipelines in-game).
  - **Real `4 KiB`+ Mesh Shader Pruning (`LARP_MESH_PRUNE=1`):** DXIL output pruning + DCE including `ps == None` shadow/depth pipelines (`mesh_pruned=713` pipelines in-game) with superset-only 4-tier quantization.
  - **Real DXIL Passes & Early-Z (`W4/W4b`):** `LARP_EARLY_DEPTH_RECOVER` (`early_depth=1917` pipelines in-game), `LARP_ABI_WIDE_LOADS`, `LARP_GFX_REG_OPT`, and `LARP_LIGHTING_GATES` / `LARP_WAVE_FAST_SKIP`.
  - **Quad-Masked Replaced Shaders (`LARP_QUAD_MASK_REPLACED=1`):** routes quad-masked draws on replaced pixel shaders (`43e24028d4a1faef`, `64ea0f3428db6a24`, `6539386abadf88c7`) to cached `shader-quad-mask.dxil`.
- **Streamline DLSS-G, MFG Unlocker v1.8.0 & Launcher v2.5.0:**
  - Auto-engages Streamline DLSS Frame Generation when `sl.interposer.dll` + `MFGUnlocker.dll` are present, with F9 stats displaying effective generated FPS (`base (effective) fps` + `Frame Gen` row) and `get-mfg` upgraded to v1.8.0 + auto-Streamline v2.14.16.
  - Launcher auto-syncs `followGame` mode (F10/Launcher control 2×/3×/4× directly with 0 Insert menu opens), adds hardware-aware `Balanced` / `High 1440p` / `Low Spec` Auto-Config with 8 GB VRAM & 12+T tuning, and hardens `open_folder` / `uninstall_sdk` path validation.
- **8 GB VRAM, 16× AF, INT8 RR & High-Draw CPU Cuts (`W6–W9b`):**
  - 512 MiB cap per placed alias-pool `ID3D12Heap` (`split_heap_bands`), Format 26 night-rainbow & live-reset fixes, 16× Anisotropic Filtering, RTX 30 INT8 Ray Reconstruction guard, `ListStateShadow`, `LARP_SUBMIT_AHEAD=0` default, auto-sized `thin` workers (2/4), `sendprep` `min_weight=24`, `LARP_AUDIO_TAIL_SMT`, `O(1) is_skipped`, zero-Arc `view_bias`, and `4 MiB` `drivercache` pieces.
- **Visual & Platform Safety:** `hairtables.rs` LUT snapshots (`#4932`), 14 ray-query replacement shaders, Wave32 `shadow_tile.hlsli` LDS fix, `LARP_PLACED_UNMAP_EVICT`, `LARP_SECOND_LOD_BIAS`, `LARP_MIP_PUBLISH_COMPLETE`, `LARP_INTERP_ROWS`, `LARP_RT_SHADOW_FIX` (`/9` denoiser divisor), subnormal RayQuery `tmin` clamp, Reflex first-flip simulation end, DLSS RR Preset F `< 580.00` guard, idle Ray Reconstruction guide release, `XTaskQueueGetPort` null-handle guard, MSVC SEH `Create*PipelineState` guard + PSO quarantine (`W1`), AMD RDNA 3/4 `CommittedRayT` & Wave32 PS guards, 8 GB VRAM / 16 GB RAM ASLR & purge guards, and `blobs::flush_and_join` clean exit.

<details>
<summary>Previous Releases (v2.4.11 – v2.4.18)</summary>

- **Intel XeSS 3.0.2 SDK, Optional Reflex 2 Frame Warp & SDKs Panel (#20, v2.4.18):** Full Intel XeSS 3.0.2 (`XeSS-SR`, `XeSS-FG 2x–4x`, `XeLL 1.3.2.10`), optional Reflex 2 Frame Warp (default `off`), dedicated **SDKs & Runtimes** tab, and `settings.ini` sanitization.
- **Runtime Pacing & VRAM Relief (#21, v2.4.18):** `LARP_HEAP_DIRECT`, `LARP_WATCH_FAST_FILTER`, `LARP_SUBMIT_MERGE`, prep/VRAM-RR relief, and WDDM tiered residency priorities.
- **LLVM PGO Release Builds & Launcher Polish (v2.4.17):** LLVM PGO + Fat LTO (`x86-64-v3`), hardware-aware presets, native file/folder pickers, Export Support Zip, and hardened NSIS self-updates.
- **Warm-Manifest Fast Boot & Redesigned Launcher (v2.4.13 → v2.4.16):** Warm-manifest startup (`warm-manifest-v2`), frameless Tauri v2 UI, 113-lever F10 sync, DualSense & Input panel, and PresentMon 4K capture (`F11`).
- **Core Stability Fixes (v2.4.11 → v2.4.12):** Fixed NVIDIA 30 FPS / MVFG half-rate Reflex lock (#14) and ported Neon3 water-fringe & pooled-texture barrier fix.

</details>

> [!IMPORTANT]
> **From v2.4.6 on, DarlingLucia needs a CPU with AVX2** (Intel 4th gen Core / Haswell or newer, AMD Ryzen or newer). On older CPUs, stay on v2.4.5.

---

## Performance

Measured on **Intel Core i5-12400F (6C/12T) + NVIDIA RTX 3060 12 GB + 24 GB RAM** (1080p DLSS Balanced, 30 FPS cap, `rt_local_shadows=low`, warm cache, active in-world driving `draws/frame > 1500`; latest session `1797855711` on `fb0a3f2a` vs. base session `1797524751`):

| Metric | Base (`session-1797524751`) | Latest `v2.5.0` (`session-1797855711`) | Change |
|---|---|---|---|
| Median in-world FPS (30 FPS cap) | 21.8 | **27.3** | **+5.5 FPS (+25.2%)** |
| Mean in-world FPS (30 FPS cap) | 22.22 | **26.67** | **+4.45 FPS (+20.0%)** |
| Median frame time (prep time) | 45.9 ms | **36.9 ms (`6.0 ms` prep)** | **−9.0 ms (−19.6%)** |
| Mean frame time | 46.80 ms | **38.75 ms** | **−8.05 ms (−17.2%)** |
| p95 / p99 frame time | 56.1 / 63.9 ms | **46.9 / 68.6 ms** | **p95 −9.2 ms (−16.4%)** |
| Max frame time / Hitches (`>=150 ms`) | 698.7 ms (2 hitches) | **102.4 ms (0 hitches)** | **−596.3 ms (−85.3%, zero hitches)** |
| Warmup translation thread-time | 94.3 s (`manifest_skipped=0`) | **10.0 s (`manifest_skipped=96,144`)** | **−84.3 s (−89.4%)** |
| Workers making (`workers_making_s`) | 264.6 s | **96.7 s** | **−167.9 s (−63.5%)** |
| Shader & CPU optimizations active | 0 | **713 `mesh_pruned`, 147 `wave32_split`, 1917 `early_depth`, 18/18 `larp-recomp`** | **live in-game** |

Measured on the baseline laptop (Ryzen 7 6800H, RTX 3070 Laptop 8 GB, 16 GB RAM, 1080p DLSS Balanced, RT ON, Series S profile, 40 FPS cap, warm cache, in-world medians):

| | Earlier Baseline | DarlingLucia v2.5.0 | Change |
|---|---|---|---|
| Base FPS, mixed driving | 20.1–23.0 | **35.8 (51.5–63.7 with DLSS-G 2×)** | **+12.8–15.7 FPS base** |
| CPU frame preparation | 8.7–9.4 ms | **2.82–5.91 ms** | **−35–68 %** |
| p95 / p99 frame time | 117.2 ms (p99) | **37.2 / 51.8 ms** | **−56 % p99** |
| Frame-to-frame jitter (median) | 2.5 ms | **2.3 ms (0.6 ms with DLSS-G)** | **smoother** |
| Peak RAM usage (16 GB host) | 6.6–7.5 GB | **5.70 GB** | **−0.9–1.8 GB** |

- **Fewer stalls:** thousands of tiny GPU uploads a frame are merged into a few (larp #936), and the D3D12MA texture packer, 32 MiB card heaps on <9 GiB GPUs and wave-batched mip barriers cut descriptor and memory churn.
- **Fits in 16 GB:** the allocator returns memory sooner, the stream budget stays inside your VRAM so nothing spills into system RAM, and the launcher warns when RAM + page file is too small.
- **Crash fixes:** descriptor, fence and heap-span fixes against `0x887A0005` (device removed) and the RT-on hard freeze; 113 embedded HLSL replacement shaders.

> Numbers vary about ±2 FPS between sessions and with the route, cache state and laptop power limits; compare runs from one sitting. v2.4.6 and later need a CPU with AVX2.

---

## Documentation

- [Setup & Quickstart](docs/setup-and-quickstart.md)
- [LLVM PGO Builds](docs/PGO.md)
- [Environment Variables](docs/environment-variables.md)
- [Controls & Input](docs/controls-and-input.md)
- [Troubleshooting & Crashes](docs/troubleshooting-and-crashes.md)
- [FAQ](docs/faq.md)
- [AI Agent & Contributor Guide](AGENTS.md)

---

## Credits & License

Licensed under **GNU General Public License v3.0 or later** ([`LICENSE`](LICENSE)). Third-party license notices are in [`NOTICE`](NOTICE).

Thanks to everyone whose open-source work this builds on:
- [SDL](https://github.com/libsdl-org/SDL), [D3D12 Memory Allocator](https://github.com/GPUOpen-LibrariesAndSDKs/D3D12MemoryAllocator) and [mimalloc](https://github.com/microsoft/mimalloc)
- and all upstream open-source contributors.
