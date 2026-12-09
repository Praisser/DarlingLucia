# DarlingLucia v2

**DarlingLucia v2** is an open-source, clean-room Windows Direct3D 12 Xbox Series compatibility runtime and desktop launcher built on [`Androtim/MiniXS`](https://github.com/Androtim/MiniXS) (`v2.0.2` / `larp` 2.0 architecture) with targeted GPU/CPU optimizations, 8 GB VRAM / 16 GB RAM stability, and a native D3D12 in-game overlay.

> **Clean-room project:** Contains zero proprietary files, binaries, assets, or decryption keys. Point it at a local Xbox Series / GDK title directory (`<title_dir>\<title_exe>`). Licensed under **GPL-3.0-or-later** ([`LICENSE`](LICENSE)).  
> **Using an AI coding agent or contributing?** See [`AGENTS.md`](AGENTS.md) for build commands, verification gates, benchmarking rules, and known dead ends.

**Quick Navigation:** [Highlights](#highlights) · [Setup & Run](#setup--run) · [Tested Settings & FPS](#tested-settings--performance-reference) · [Build from Source](#build-from-source) · [Docs](#documentation) · [Credits](#credits--license)

---

## Highlights

- **Runtime core:** UMA heap-feed & pooled texture streaming, `mimalloc`, automatic VRAM-tier streaming budgets, `#1256` VRAM eviction caps, 86 embedded HLSL replacement shaders, and upstream SSR 4×4 reflection & stability fixes.
- **Measured CPU & laptop wins:** World LOD scale hold (`LARP_LOD_SCALE`), loudness-matched dry audio reverb bypass (`LARP_DSP_CONVOLVE=dry`), fixed-function state deduplication, and RT prebuild/copy-coalescing optimizations.
- **Desktop Launchers:**
  - **WPF Launcher (`launcher-wpf/`):** Pitch-black Windows UI with **Low spec** quick preset, DLSS Preset K/E/M & FSR 3 selectors, LOD scale, texture detail, recording worker count, dry reverb toggle, VRAM streaming budget, session FPS logs, and `--self-test`.
  - **Rust `eframe` Launcher (`apps/darlinglucia-launcher/`):** Cross-featured library, shader warm-up, mods manager, and FPS chart.
- **Aile In-Game Mod Menu (`F4` / `Insert`):** Native D3D12 overlay with live FPS HUD, frame-rate cap, LOD scale, first-person & M&K camera controls, and live world clock hooks.

---

## Setup & Run

### Requirements
- **OS:** Windows 10 / 11 x64
- **CPU:** x86-64 with **AVX2**
- **GPU:** Direct3D 12 GPU with **Shader Model 6.6** and **Mesh Shader** support (8 GB+ VRAM recommended)

### 1. First-Time Setup (Run Once)
Install the D3D12 Agility SDK (`D3D12\D3D12Core.dll`) beside `DarlingLucia.exe` via the launcher (**Setup D3D12**, plus optional **Setup DLSS** / **Setup FSR**) or CLI:

```powershell
.\Play-DarlingLucia.cmd get-d3d12
.\Play-DarlingLucia.cmd get-dlss   # NVIDIA (optional)
.\Play-DarlingLucia.cmd get-fsr    # AMD / Intel (optional)

# NVIDIA GPUs (recommended once as Administrator to prevent Device Lost):
.\Play-DarlingLucia.cmd nv-profile --mb 1024 --exe DarlingLucia.exe
```

### 2. Launch
- **Desktop Launcher (Recommended):** Open `DarlingLucia Launcher.exe` (or `darlinglucia-launcher.exe`), select your `<title_exe>` in **Setup**, choose a quick preset (e.g. **Low spec** for 16 GB / 8 GB laptops, or **Recommended**), and click **Play**.
- **CLI:**
  ```powershell
  .\Play-DarlingLucia.cmd "<title_dir>"
  # or directly:
  .\DarlingLucia.exe play "<title_dir>\<title_exe>" --series-s --dlss quality --fps 30
  ```

---

## Tested Settings & Performance Reference

> **Important — 1st Run May Not Give Optimal Results:**  
> On your **first launch** (or after moving `DarlingLucia.exe` to a new folder or updating your GPU driver), the D3D12 driver cache, pipeline cache, and DirectStorage store compile cold (~**3× slower** pipeline creation with extra stutters and lower FPS). Always judge performance on your **2nd+ run from the same folder** (or run **Warm up shaders / `--preload`** first).

Measured in matched live gameplay runs on an **AMD Ryzen 7 6800H (8C/16T), NVIDIA RTX 3070 Laptop GPU (8 GB VRAM, locked to 1500 MHz), 16 GB RAM, Windows 11 x64**. FPS varies strongly by scene (~30 FPS open water vs. 17–18 FPS dense 5,000+ draw city driving), so compare settings within similar draw counts.

### Recommended `Low spec` Quick Preset (Built Into WPF Launcher)

| Setting | Launcher Value | CLI / Env Equivalent | Why It Helps |
| :--- | :--- | :--- | :--- |
| **Resolution** | `720p · 1280 × 720` | `--res 720p` | Lowers render & target memory load |
| **Upscaler / Preset** | `DLSS Performance` · `Preset K` | `--dlss performance --set LARP_DLSS_PRESET=K` | Clean edges (~1 FPS cost vs. Ultra Performance) |
| **Object Detail Distance (LOD)** | `50%` | `--set LARP_LOD_SCALE=0.5` | Cuts draws ~4,920 → ~3,418 (**+3.7 FPS**) |
| **Texture Detail** | `One level down` | `--set "LARP_TEXTURE_DETAIL=1 level down"` | Cuts ~75% nearest-mip VRAM, eases 16 GB RAM pressure |
| **Recording Workers** | `6` | `--set LARP_SUBRENDER_WORKERS=6` | Lowest p99 stutter on 8-core CPUs |
| **Audio Reverb** | `Off, dry sound (saves CPU)` | `--set LARP_DSP_CONVOLVE=dry` | Skips CPU FFT convolution at matched loudness (**+2.8 FPS**) |
| **Streaming Budget** | `2048 MiB` | `--stream-budget 2048` | Prevents 16 GB commit crashes without starving streaming |
| **Hardware Ray Tracing** | `Off` | `--set LARP_HW_RT=0` | Saves CPU BVH & GPU RT overhead |
| **Frame Generation** | `Off` | `--framegen off` | Avoids halos & skipped animations at 20–25 base FPS |

### Measured Playtest Reference Table

| Configuration / Change Tested | Median FPS | Present p99 | Median Draws | Verdict / Notes |
| :--- | :---: | :---: | :---: | :--- |
| **Baseline (8 workers, default LOD/textures/reverb)** | 17.0 | 135.2 ms | 6,414 | Early heavy-scene baseline |
| **5 recording workers** (`LARP_SUBRENDER_WORKERS=5`) | 17.1 | 140.0 ms | 6,214 | Worse p99 than 6 workers |
| **6 recording workers** (`LARP_SUBRENDER_WORKERS=6`) | 16.45 | **105.6 ms** | 6,090 | **Adopted** — lowest p99 stutter on 8 cores |
| **World LOD hold at 50%** (`LARP_LOD_SCALE=0.5`) | **24.3** *(vs 20.55)* | ~91 ms | **3,418** *(vs 4,920)* | **Adopted** — largest single draw-call & FPS win |
| **Texture detail 1 level down** | **24.8** | 107.9 ms | 4,934 | **Adopted** — cheapest VRAM/RAM & FPS win |
| **Dry reverb** (`LARP_DSP_CONVOLVE=dry`) | **23.3** *(vs 20.5)* | 106.9 ms | 5,079 | **Adopted** — loudness fix keeps vehicle audio normal |
| **Combined `Low spec` preset (DLSS Performance)** | **22.6** *(vs 20.5)* | 100.4 ms | 3,742 | **Adopted** — balanced Low spec preset |
| **Combined `Low spec` preset (DLSS Ultra Perf)** | **23.9** | 62.7 ms | ~3,500 | ~1 FPS faster at lower internal resolution |
| **1080p DLSS Quality + Hardware RT ON (`2048 MiB`)** | **20.5** *(21.1 mean / 28.5 max)* | ~106 ms | 4,513 | Viable visual preset (~5.06 GB VRAM, 0 dropped PSOs) |
| **All 5 experimental `perf_flags` ON** | 21.4 *(vs 21.0)* | 101.5 ms | — | **Not promoted** — within noise; remain opt-in (`OFF`) |
| **Streaming pool `1536 MiB` / `1024 MiB`** | 28.6–29.9 *(starved)* | 84–98 ms | 780–4,048 | **Not recommended** — missing roads/buildings & `TileHeap` crashes |
| **Frame Generation 2× (FSR 3.1.6 / MVFG)** | 25.1–25.9 *(~43–47 disp.)* | 96.7–98.7 ms | — | **Not recommended** — halos & skipped animations at ~25 base FPS |

---

## Build from Source

Requires the Rust toolchain in `rust-toolchain.toml`, MSVC Build Tools, and `dxc.exe` (Windows SDK / Vulkan SDK):

```powershell
$env:DXC = (Get-Command dxc.exe).Source
cargo build --release --locked --bin DarlingLucia --bin darlinglucia-launcher
.\launcher-wpf\Build.ps1 -OutputName "DarlingLucia Launcher.exe"
```

Verify policy, lint, and tests:
```powershell
cargo xtask policy
cargo clippy --all-targets -- -D warnings
cargo test --locked -p larp-game -p darlinglucia-launcher
```

---

## Documentation

- [AI Agent & Contributor Guide](AGENTS.md)
- [Setup & Quickstart](docs/setup-and-quickstart.md)
- [Environment Variables](docs/environment-variables.md)
- [Controls & Input](docs/controls-and-input.md)
- [Troubleshooting & Crashes](docs/troubleshooting-and-crashes.md)

---

## Credits & License

Licensed under **GNU General Public License v3.0 or later** ([`LICENSE`](LICENSE)). Third-party MIT notices (`D3D12MA`, `mimalloc`) are in [`NOTICE`](NOTICE).

Built on the open-source work of:
- **Core v2 foundation:** [`Androtim/MiniXS`](https://github.com/Androtim/MiniXS) (`v2.0.2`) and [`gamingwithhomie/larp`](https://github.com/gamingwithhomie/larp)
- **Upstream fixes & features:** [`larpcity/larp`](https://github.com/larpcity/larp) (SSR 4×4 fix, RT/descriptor/cache/loader fixes, world LOD hold `#1937` with addresses from `ToLIManl/VIctory-Hydra`, and audio reverb bypass `#2023`)
- **GPU hot-path optimizations:** `krighz` (`Larper_krighz`)
- **Community forks & v1 lineage:** [`Marvisak/VIctory`](https://github.com/Marvisak/VIctory), `fxceless/victory-fork`, `DexNom/VIctory`, `Belobug/VIctory-Belobug-AMD`, [`iceboerg00/larp-amd`](https://github.com/iceboerg00/larp-amd), [`wizard369op/wizardslop`](https://github.com/wizard369op/wizardslop), [`Tim-van-Oudheusden/VIctory-xmem-RDNA3`](https://github.com/Tim-van-Oudheusden/VIctory-xmem-RDNA3), and upstream community contributors.
