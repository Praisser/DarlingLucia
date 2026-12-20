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

## What's New in v2.4.20

- **Sub-µs Host CPU & Submission Pipeline (`Cache: NONE`):**
  - `thin.rs` 1536-word command chunks, `CaptureShadow` + batch lock, wake coalescing, per-thread `TLS_BACKS` pool, and `LARP_MERGE_SUBMIT_LISTS=1` coalescing consecutive small thin-recorded lists onto one open `HostList`.
  - `stage.rs` `Order` ring + 2-way `StagedMemo`, `ReadDedup` L1, `TableListsCache` (`MadeInline`), `LastBind` fast-skip, `LARP_INPUT_SHADOW` (`host_vb`/`host_ib`), inline `RootConst`, single-read `State::stand` decode, multi-table `own_table_cache`, `LARP_BYTE_VIEW_CACHE`, `pipelines_held` per-list PSO/root hold dedup (`LARP_PIPELINES_HELD_DEDUP`), and direct `DispatchMesh` (`list7`).
  - 4× unrolled AVX2 `safecopy` (zero-`vzeroupper`), `LARP_UPLOADED_SLAB`, `LARP_OFFLOCK_REAP`, 2-level `DynamicPool` slot summary + `is_buffer` bitmap, and atomic `bvh::arena_entry` cache.
  - `crates/larp-recomp` (`LARP_RECOMP=1`): 7 prologue-verified AVX2+FMA / AVX-512 detours for `ClearBoundDescriptorSlots`, `CriticalSectionLock*`, `MarkStreamingBit*`, and `Spatial*Cull`, plus in-place `monitorx`/`mwaitx` patching (`LARP_PATCH_WAITS=1`).
- **Stutter Elimination, GPU Bubble Cuts & Frame Pacing (`Cache: NONE`):**
  - `LARP_FOLD_COPYBACK=1`: replaces global `pResource = NULL` UAV barriers in `copyback::behind` with targeted per-buffer UAV barriers and skips empty copybacks.
  - In-world driver shader-compiler thread throttler (`LARP_THROTTLE_D3D_BG=1`), `ID3D12Device6::SetBackgroundProcessingMode(DISABLE)` (`LARP_D3D_BG_WORK`), and `LARP_MMCSS_WAIT_GUARD=1`.
  - High-res waitable timer (`LARP_PACE_HIRES_TIMER`), adaptive `PaceFloor` with asymmetric fast-decay, and thread priority isolation (`LARP_THREAD_PRIORITY_ISO`).
  - Targeted UAV & copy buffer barriers (`LARP_TARGETED_UAV_BARRIERS`, `LARP_TARGETED_COPY_BARRIERS`), `LARP_BARRIER_NOOP_READ`, TLS barrier scratch reuse (`LARP_BARRIER_SCRATCH_REUSE`), and transitive `copy_fence` waits.
- **Audio & DirectStorage Acceleration:**
  - Vendored **`libdeflate 1.27`**, **AVX2 `libopus 1.5.2`**, **`fast-bcpack 0.2.0`**, persistent `FORMAT=2` ZLIB DirectStorage store with 128 MiB hysteresis + uncached retry, lock-free APU worker pool with Dekker `SeqCst`, and `apu/short.rs` short-clip cache.
- **Wave32 Split, Real `mesh_prune`, Visual Parity & Public-Release Safety (`Cache v5`):**
  - **Static Wave64 → 2×Wave32 Split (`LARP_WAVE32_SPLIT=1`):** proves `own_bits` loops + `Atom::Uniform` exits with zero cross-half exchange (`wave32_split=147` compute pipelines in-game).
  - **Real `4 KiB`+ Mesh Shader Pruning (`LARP_MESH_PRUNE=1`):** DXIL output pruning + DCE including `ps == None` shadow/depth pipelines (`mesh_pruned=704` pipelines in-game) with superset-only 4-tier quantization.
  - **Quad-Masked Replaced Shaders (`LARP_QUAD_MASK_REPLACED=1`):** routes quad-masked draws on replaced pixel shaders (`43e24028d4a1faef`, `64ea0f3428db6a24`, `6539386abadf88c7`) to cached `shader-quad-mask.dxil`.
  - **Visual & Platform Safety:** 14 VODKA `v0.8.1` ray-query replacement shaders, Wave32 `shadow_tile.hlsli` LDS fix, `LARP_SECOND_LOD_BIAS`, `LARP_MIP_PUBLISH_COMPLETE`, `LARP_INTERP_ROWS`, `LARP_RT_SHADOW_FIX` (`/9` denoiser divisor), subnormal RayQuery `tmin` clamp, MSVC SEH `Create*PipelineState` guard, AMD RDNA 3/4 `CommittedRayT` & Wave32 PS guards, 8 GB VRAM / 16 GB RAM ASLR & purge guards, and `blobs::flush_and_join` clean exit.

<details>
<summary>Previous Releases (v2.4.11 – v2.4.18)</summary>

- **Intel XeSS 3.0.2 SDK, Optional Reflex 2 Frame Warp & SDKs Panel (#20, v2.4.18):** Full Intel XeSS 3.0.2 (`XeSS-SR`, `XeSS-FG 2x–4x`, `XeLL 1.3.2.10`), optional Reflex 2 Frame Warp (default `off`), dedicated **SDKs & Runtimes** tab, and `settings.ini` sanitization.
- **Runtime Pacing & VRAM Relief (#21, v2.4.18):** `LARP_HEAP_DIRECT`, `LARP_WATCH_FAST_FILTER`, `LARP_SUBMIT_MERGE`, VODKA `v0.7.6` prep/VRAM-RR relief, and WDDM tiered residency priorities.
- **LLVM PGO Release Builds & Launcher Polish (v2.4.17):** LLVM PGO + Fat LTO (`x86-64-v3`), hardware-aware presets, native file/folder pickers, Export Support Zip, and hardened NSIS self-updates.
- **Warm-Manifest Fast Boot & Redesigned Launcher (v2.4.13 → v2.4.16):** Warm-manifest startup (`warm-manifest-v2`), frameless Tauri v2 UI, 113-lever F10 sync, DualSense & Input panel, and PortWatch 4K capture (`F11`).
- **Core Stability Fixes (v2.4.11 → v2.4.12):** Fixed NVIDIA 30 FPS / MVFG half-rate Reflex lock (#14) and ported Neon3 water-fringe & pooled-texture barrier fix.

</details>

> [!IMPORTANT]
> **From v2.4.6 on, DarlingLucia needs a CPU with AVX2** (Intel 4th gen Core / Haswell or newer, AMD Ryzen or newer). On older CPUs, stay on v2.4.5.

---

## Performance

Measured on **Intel Core i5-12400F (6C/12T) + NVIDIA RTX 3060 12 GB + 24 GB RAM** (1080p DLSS Balanced, 30 FPS cap, `rt_local_shadows=low`, warm cache, active in-world driving `draws > 1500`; latest session `1797797443` on `8472faec` vs. base session `1797524751`):

| Metric | Base (`session-1797524751`) | Latest `v2.4.20` (`session-1797797443`) | Change |
|---|---|---|---|
| Median in-world FPS (30 FPS cap) | 21.8 | **26.9** | **+5.1 FPS (+23.4%)** |
| Mean in-world FPS (30 FPS cap) | 22.22 | **25.47** | **+3.25 FPS (+14.6%)** |
| Median frame time | 45.9 ms | **39.6 ms** | **−6.3 ms (−13.7%)** |
| Mean frame time | 46.80 ms | **39.93 ms** | **−6.87 ms (−14.7%)** |
| p95 / p99 frame time | 56.1 / 63.9 ms | **49.8 / 51.4 ms** | **−6.3 / −12.5 ms (−11.2% / −19.6%)** |
| Max frame time / Hitches (`>=150 ms`) | 698.7 ms (2 hitches) | **51.4 ms (0 hitches)** | **−647.3 ms (−92.6%, zero hitches)** |
| Warmup translation thread-time | 94.3 s (`manifest_skipped=0`) | **20.9 s (`manifest_skipped=96,173`)** | **−73.4 s (−77.8%)** |
| Shader optimizations active | 0 | **704 `mesh_pruned`, 147 `wave32_split`, 7/7 `larp-recomp`** | **live in-game** |

Measured on the baseline laptop (Ryzen 7 6800H, RTX 3070 Laptop 8 GB, 16 GB RAM, 1080p DLSS Balanced, RT ON, Series S profile), warm cache (2nd+ run), in-world medians:

| | Earlier Baseline | DarlingLucia v2.4.18 | Change |
|---|---|---|---|
| Median FPS, mixed driving (30 FPS cap) | 20.1–23.0 | **30.0** | **locked cap** |
| CPU frame preparation | 8.7–9.4 ms | **7.5 ms** | **−14–20 %** |
| p99 frame time (mixed driving) | 117.2 ms | **50.8 ms** | **−57 %** |
| Frame-to-frame delta (median) | 2.5 ms | **0.5 ms** | **−80 %** |
| Dense driving `>=150 ms` hitches (`5k–8.5k` draws) | 40.5% (v2.4.16) | **0–10.5%** | **far smoother** |
| Peak VRAM usage (8 GB card, RT ON) | 5,507 MB | **5,363 MB** | **−144 MB** |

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
