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

## What's New in v2.4.18

- **Intel XeSS 3.0.2 SDK, Optional Reflex 2 Frame Warp & SDKs Panel (#20, v2.4.18):**
  - Full **Intel XeSS 3.0.2** support (`XeSS-SR`, `XeSS-FG 2x–4x`, `XeLL 1.3.2.10`) with automatic NVAPI Reflex pause while XeSS-FG runs its own XeLL pacer.
  - Optional **NVIDIA Reflex 2 Frame Warp** (default `off`, zero cost when disabled).
  - Dedicated **SDKs & Runtimes** launcher tab with 1-click SHA-256-verified XeSS 3.0.2 install, DLSS/FSR/SDL3 status, `nvngx_latewarp.dll` import, and automatic `settings.ini` sanitization.
- **Runtime Pacing & VRAM Relief (#21, v2.4.18):**
  - `LARP_HEAP_DIRECT` (direct ReBAR `GPU_UPLOAD` graphics heap writes), `LARP_WATCH_FAST_FILTER` (lock-free TLS fast path), `LARP_SUBMIT_MERGE` (consecutive direct-queue command-list coalescing), VODKA `v0.7.6` prep/VRAM-RR relief, and WDDM tiered residency priorities — all independently kill-switched.
- **LLVM PGO Release Builds & Launcher Polish (v2.4.17):**
  - Official releases are compiled with **LLVM Profile-Guided Optimization (PGO) + Fat LTO (`x86-64-v3`)** from real gameplay traces (see [`docs/PGO.md`](docs/PGO.md)), with automatic Fat LTO fallback.
  - Hardware-aware **Auto / Low-Spec / Balanced / High 1440p** presets, native Windows file/folder pickers for paths and persistent custom wallpapers, working **Export Support Zip**, `stream_budget = auto` fix, and hardened in-place NSIS self-updates.
- **Warm-Manifest Fast Boot & Redesigned Launcher (v2.4.13 → v2.4.16):**
  - Warm-manifest startup skips `77,000+` cached pipelines for ~12–14 s cold-to-menu boot, non-blocking async cache scans, instant local SHA-256 preflight, and a frameless Tauri v2 UI with collapsible sidebar, `Ctrl+K` command palette, 113-lever **Game Tuning (F10)** two-way sync, **DualSense & Input** panel, and **Performance & PortWatch 4K** capture suite (`F11`).
- **Core Stability Fixes (v2.4.11 → v2.4.12):**
  - Fixed the NVIDIA 30 FPS / MVFG half-rate Reflex lock (#14) and ported the Neon3 water-fringe & pooled-texture barrier fix.

> [!IMPORTANT]
> **From v2.4.6 on, DarlingLucia needs a CPU with AVX2** (Intel 4th gen Core / Haswell or newer, AMD Ryzen or newer). On older CPUs, stay on v2.4.5.

---

## Performance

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
- [`Androtim/MiniXS`](https://github.com/Androtim/MiniXS)
- [`gamingwithhomie/larp`](https://github.com/gamingwithhomie/larp)
- [`larpcity/larp`](https://github.com/larpcity/larp)
- `skuza-oss/vodka`
- `krighz` (`Larper_krighz`)
- `ToLIManl/VIctory-Hydra`
- [`Marvisak/VIctory`](https://github.com/Marvisak/VIctory), `fxceless/victory-fork`, `DexNom/VIctory`, `Belobug/VIctory-Belobug-AMD`, [`iceboerg00/larp-amd`](https://github.com/iceboerg00/larp-amd), [`wizard369op/wizardslop`](https://github.com/wizard369op/wizardslop), [`Tim-van-Oudheusden/VIctory-xmem-RDNA3`](https://github.com/Tim-van-Oudheusden/VIctory-xmem-RDNA3)
- [SDL](https://github.com/libsdl-org/SDL), [D3D12 Memory Allocator](https://github.com/GPUOpen-LibrariesAndSDKs/D3D12MemoryAllocator) and [mimalloc](https://github.com/microsoft/mimalloc)
- and all upstream community contributors.
