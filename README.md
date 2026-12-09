# DarlingLucia v2.1

**DarlingLucia v2.1** is an open-source, clean-room Windows Direct3D 12 Xbox Series compatibility runtime and desktop launcher built on [`Androtim/MiniXS`](https://github.com/Androtim/MiniXS) (`v2.1.1-rc.6` / `larp` 2.0 architecture) with targeted GPU/CPU optimizations, 8 GB VRAM / 16 GB RAM stability, and a native D3D12 in-game overlay.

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

> **Note — 1st Run May Not Give Optimal Results:**  
> Your **first launch** (or moving `DarlingLucia.exe` to a new folder / updating GPU drivers) compiles shaders and caches cold, causing lower FPS and extra stutters. Judge FPS on your **2nd+ run from the same folder** (or click **Warm up shaders** / `--preload` first).

### Test PC Specs
- **CPU:** AMD Ryzen 7 6800H (8C / 16T)
- **GPU:** NVIDIA RTX 3070 Laptop (8 GB VRAM, clock locked at 1500 MHz)
- **RAM:** 16 GB · **OS:** Windows 11 x64

### Recommended `Low spec` Quick Preset (Built Into WPF Launcher)

| Setting | Launcher Value | Why It Helps |
| :--- | :--- | :--- |
| **Resolution** | `720p` (`1280 × 720`) | Lower render & memory load |
| **Upscaler / Preset** | `DLSS Performance` · `Preset K` | Clean edges with strong FPS |
| **Object Detail Distance (LOD)** | `50%` | Cuts draw calls ~30% |
| **Texture Detail** | `One level down` | Cuts VRAM & 16 GB RAM pressure |
| **Recording Workers** | `6` | Smoothest frame pacing on 8-core CPUs |
| **Audio Reverb** | `Off, dry sound` | Saves CPU while keeping normal audio volume |
| **Streaming Budget** | `2048 MiB` | Safe for 16 GB RAM without unloaded roads/buildings |
| **Ray Tracing / Frame Gen** | `Off` | Best stability and responsiveness |

### FPS & Draw-Call Comparison

| Build Setting | Median FPS | Draws / Frame | Takeaway |
| :--- | :---: | :---: | :--- |
| **Default settings** *(1080p DLSS Quality, default LOD/textures/reverb)* | **14.5 FPS** | 6,414 | Baseline |
| **720p + default LOD / textures / reverb** | **20.1 FPS** | 5,926 | Lower res alone still hits draw-call limit |
| **LOD 50% enabled** | **24.3 FPS** | **3,418** | Biggest win (~30% fewer draws) |
| **Texture detail 1 level down** | **24.8 FPS** | 4,934 | Lower VRAM & RAM pressure |
| **Dry audio reverb (CPU bypass)** | **23.3 FPS** | 5,079 | Frees CPU with normal audio |
| **Full `Low spec` preset (DLSS Performance, `v2.1.1`)** | **22.6–30 FPS** | 2,660–3,742 | Best all-around 16 GB laptop preset (**~13.1 GiB** commit, down −2.1 GiB) |
| **Full `Low spec` preset (DLSS Ultra Perf)** | **23.9 FPS** | ~3,500 | ~1 FPS faster, softer image |
| **1080p DLSS Quality + Ray Tracing ON (`2048 MiB`)** | **20.5 FPS** *(28.5 max)* | 4,513 | Best visuals (~5 GB VRAM) |

*(FPS varies by area: ~30 FPS in open areas / water, 17–22 FPS in heavy city driving. For deeper profiling data and dead ends, see [`AGENTS.md`](AGENTS.md).)*

### Testing & Feedback
If you test this build, open an issue or share:
1. Your **CPU / GPU / VRAM / RAM**
2. Which preset you used (**Low spec**, **Performance**, or **Recommended**)
3. Your **2nd-run FPS** (city driving vs. open area) and any crashes or visual bugs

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
- **Core v2.1 foundation:** [`Androtim/MiniXS`](https://github.com/Androtim/MiniXS) (`v2.1.1-rc.6`, `63258cf`; v2.0 was built on `v2.0.2`) and [`gamingwithhomie/larp`](https://github.com/gamingwithhomie/larp)
- **Upstream fixes & features:** [`larpcity/larp`](https://github.com/larpcity/larp) (SSR 4×4 fix, RT/descriptor/cache/loader fixes, world LOD hold `#1937` with addresses from `ToLIManl/VIctory-Hydra`, audio reverb bypass `#2023`; in v2.1 the WaitOnAddress fence wait `#4477`, per-copy heap refresh stamp `#4178`, DirectStorage real-time priority `#4014` and NVIDIA profile lookup by executable path `#4313`; for lower RAM, small stream categories keeping the title's budgets `#3895`, a 128 MiB reserve for small hand-outs `#4097`, a RAM floor scaled to installed memory `#3183`, 16 MiB batches of idle shadow retirement `#3987` (part) and shader containers let go once stored `#3896` (part))
- **GPU hot-path optimizations:** `krighz` (`Larper_krighz`)
- **Community forks & v1 lineage:** [`Marvisak/VIctory`](https://github.com/Marvisak/VIctory), `fxceless/victory-fork`, `DexNom/VIctory`, `Belobug/VIctory-Belobug-AMD`, [`iceboerg00/larp-amd`](https://github.com/iceboerg00/larp-amd), [`wizard369op/wizardslop`](https://github.com/wizard369op/wizardslop), [`Tim-van-Oudheusden/VIctory-xmem-RDNA3`](https://github.com/Tim-van-Oudheusden/VIctory-xmem-RDNA3), and upstream community contributors.
