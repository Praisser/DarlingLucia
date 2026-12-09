# DarlingLucia v2

**DarlingLucia v2** is an open-source, clean-room Windows Direct3D 12 Xbox Series compatibility runtime and native GUI launcher, rebased onto [`Androtim/MiniXS`](https://github.com/Androtim/MiniXS) (`v2.0.2`, [`gamingwithhomie/larp`](https://github.com/gamingwithhomie/larp) 2.0 architecture) with cherry-picked GPU hot-path optimizations and full 8 GB VRAM / 16 GB RAM stability.

> **Clean-room project:** Contains zero proprietary files, binaries, assets, or decryption keys. Point it at a local Xbox Series / GDK title directory (`<title_dir>\<title_exe>`). Licensed under **GPL-3.0-or-later** ([`LICENSE`](LICENSE)).

---

## What's New in DarlingLucia v2

- **Modern `larp` 2.0 / `MiniXS` v2.0.2 core:** UMA heap-feed & pooled texture streaming (`0.1 ms` copies, `0.1 ms` copyback), `mimalloc` allocator, `#1256` VRAM trim & eviction caps (stays cleanly under 6 GB VRAM on 8 GB GPUs), automatic VRAM-tier stream budgets, and **86 embedded HLSL replacement shaders** compiled directly into `DarlingLucia.exe`.
- **Cherry-picked GPU hot-path wins:**
  - **Fixed-function state deduplication** (`gamingwithhomie/larp` PR #1557): elides redundant `IASetPrimitiveTopology`, `RSSetViewports`, `RSSetScissorRects`, `OMSetBlendFactor`, `OMSetStencilRef`, and `OMSetDepthBounds` calls on the command list.
  - **Ray tracing prebuild & recording optimizations** (from `Larper_krighz`): cached TLAS/BLAS prebuild sizes without per-job geometry cloning, single bulk descriptor reads, batched `map_read()`, direct `ID3D12GraphicsCommandList7` dispatch (eliminating per-call COM casts), decode SRV deduplication, hoisted per-batch TLAS `live()` scratch uploads, and coalesced targeted UAV barriers.
  - **Contiguous copy coalescing & batched texture events** (from `Larper_krighz`): merges contiguous `heapfeed::send` buffer copies and batches `texevents::tried_batch` under a single lock.
- **Cherry-picked upstream fixes & optimizations** (from [`larpcity/larp`](https://github.com/larpcity/larp)):
  - **SSR 4×4 reflection fix (`9b3d8db`)**: correctly rounds reciprocals feeding `ceil`/`floor`/`trunc` so NVIDIA GPUs stop resolving screen-space reflections in 4×4 squares on water, boats, and glass.
  - **Descriptor, RT, audio, loader, and cache hardening (`fd0e1aa`, `e94d3ce`, `c5afd02`, `4d6b1c2`, `1cfbb4d`, `3e6c00c`)**: spatial audio fallback, packed RT index-buffer sizing, null-view sampler safety, stack-timer clamp, concurrent pipeline-cache hit recovery, and zero-alloc copyback deduplication.
- **Original DarlingLucia Desktop Launchers & Aile In-Game Mod Menu:**
  - **WPF Desktop Launcher (`launcher-wpf/`)**: Pitch-black Windows WPF launcher with moving particle backdrop, saved color picker, embedded Poppins typography, mouse-following spotlight cards, render-scale estimator, DLSS Preset K/E/M & FSR 3 selectors, VRAM streaming budget, session FPS logs, working-profile recovery, and `--self-test`. Build with `.\launcher-wpf\Build.ps1`.
  - **Rust `eframe`/`egui` Launcher (`apps/darlinglucia-launcher/`)**: Library, Shader Warm-up, Mods manager, and Past Runs FPS chart.
  - **Aile Native D3D12 In-Game Mod Menu (`F4` / `Insert`)**: Zero-idle-overhead swapchain overlay with live search, favorites, activity log, Left/Center/Right placement, live runtime controls, and verified gameplay hooks (world clock, freeze clock, sector-encoded teleport, vehicle flip).
- **Fixed `Play-DarlingLucia.cmd`:** Clean CLI launcher with automatic runtime discovery and built-in `get-d3d12`, `get-dlss`, `get-fsr`, `preload`, `nv-profile`, and `zip-logs` commands.

---

## Requirements

- **OS:** Windows 10 / 11 x64
- **CPU:** x86-64 with **AVX2**
- **GPU:** Direct3D 12 GPU with **Shader Model 6.6** and **Mesh Shader** support (8 GB+ VRAM recommended)
- **Build tools (from source):**
  - Rust toolchain pinned in `rust-toolchain.toml` + MSVC C++ Build Tools & Windows SDK
  - DirectX Shader Compiler (`dxc.exe`, from Windows SDK or Vulkan SDK) to compile the 86 embedded replacement shaders at build time

---

## 1. Build from Source

```powershell
$env:DXC = (Get-Command dxc.exe).Source
cargo build --release --locked --bin DarlingLucia --bin darlinglucia-launcher
```

Produces:
- `target\release\DarlingLucia.exe` (runtime)
- `target\release\darlinglucia-launcher.exe` (native GUI launcher)

Run verification checks:

```powershell
cargo xtask policy
cargo test --locked -p darlinglucia-launcher
cargo test --locked -p larp-gpu --lib
```

---

## 2. First-Time Setup (Agility SDK + Optional Upscalers)

Install the Microsoft Direct3D 12 Agility SDK (`D3D12\D3D12Core.dll`) once beside `DarlingLucia.exe`:

- **In the GUI launcher:** Click **Setup D3D12** (and optionally **Setup DLSS** on NVIDIA or **Setup FSR** on AMD/Intel).
- **Or via CLI:**
  ```powershell
  .\Play-DarlingLucia.cmd get-d3d12
  # Optional:
  .\Play-DarlingLucia.cmd get-dlss
  .\Play-DarlingLucia.cmd get-fsr
  ```
- **NVIDIA GPUs (recommended once as Administrator):** Raise the driver shader heap to prevent `0x887A0005` Device Lost errors (`--mb 1024` for 8 GB GPUs, `--mb 2048` for 12 GB+ GPUs):
  ```powershell
  .\Play-DarlingLucia.cmd nv-profile --mb 1024 --exe DarlingLucia.exe
  ```

---

## 3. Run

### Option A — Native GUI Launcher (Recommended)

1. Run `darlinglucia-launcher.exe`.
2. Click **Browse...** next to **Game folder** and select your local `<title_exe>` (or place the title folder path in `game-dir.txt`).
3. Keep **Auto (Recommended for GPU)** or pick a preset (e.g. **Series S · 1080p · DLSS Quality** for 8 GB GPUs).
4. Optional: click **Preload Shaders** once before your first play session to warm the shader cache.
5. Click **▶ Play**.

### Option B — Command Line (`Play-DarlingLucia.cmd`)

```powershell
.\Play-DarlingLucia.cmd "<title_dir>"
```

Or run `DarlingLucia.exe play` directly for full CLI control:

```powershell
.\DarlingLucia.exe play "<title_dir>\<title_exe>" --series-s --dlss quality --fps 60
```

See [Setup & Quickstart](docs/setup-and-quickstart.md), [Environment Variables](docs/environment-variables.md), [Controls & Input](docs/controls-and-input.md), and [Troubleshooting & Crashes](docs/troubleshooting-and-crashes.md) for full documentation.

---

## Credits & License

Licensed under **GNU General Public License v3.0 or later** ([`LICENSE`](LICENSE)). See [`NOTICE`](NOTICE) for bundled third-party MIT library notices (`D3D12MA`, `mimalloc`).

All upstream projects and contributors whose open-source work powers **DarlingLucia v2** are credited here:

- **World LOD scale hold:** [`larpcity/larp` #1937](https://github.com/larpcity/larp/pull/1937), with world LOD addresses credited there to ToLIManl/VIctory-Hydra (`ecbd78be7`).
- **Audio DSP dry reverb bypass:** [`larpcity/larp` #2023](https://github.com/larpcity/larp/pull/2023) (extended with impulse-response loudness matching).

- **Core v2 foundation:** [`Androtim/MiniXS`](https://github.com/Androtim/MiniXS) (`v2.0.2`), [`gamingwithhomie/larp`](https://github.com/gamingwithhomie/larp) (including PR #1557 fixed-function state deduplication and upstream PRs `#139`, `#140`, `#153`, `#240`, `#246`, `#247`, `#259`, `#263`, `#271`, `#274`–`#277`, `#290`, `#301`, `#306`, `#309`, `#320`, `#335`, `#376`, `#432`, `#452`, `#515`, `#518`, `#519`, `#525`, `#526`, `#531`, `#590`, `#593`–`#595`, `#600`, `#608`, `#637`–`#642`, `#654`, `#655`, `#708`, `#716`, `#719`, `#722`, `#724`, `#727`, `#728`, `#741`, `#745`, `#746`, `#761`, `#774`, `#778`, `#795`, `#803`–`#805`, `#809`, `#811`, `#814`, `#820`, `#821`, `#939`, `#1090`, `#1135`, `#1329`, `#1436`, `#1475`, `#1492`, `#1549`, `#1560`, `#1576`, `#1585`, `#1586`, `#1629`, `#1640`, `#1662`, `#1679`, `#1751`).
- **Cherry-picked GPU optimizations:** `krighz` (`Larper_krighz`, GPL-3.0-or-later) — TLAS/BLAS prebuild caches, in-place `size_job`, bulk build descriptor reads, batched `map_read()`, decode SRV dedup, hoisted TLAS `live()` upload, coalesced targeted UAV barriers, contiguous `heapfeed` copy coalescing, and batched `texevents::tried_batch`.
- **Upstream community contributors & forks:** `CNF`, `Darner` (`TrustNo1` / `tyr0nsur`), [`iceboerg00/larp-amd`](https://github.com/iceboerg00/larp-amd), [`wizard369op/wizardslop`](https://github.com/wizard369op/wizardslop), [`Tim-van-Oudheusden/VIctory-xmem-RDNA3`](https://github.com/Tim-van-Oudheusden/VIctory-xmem-RDNA3), `ZerefDragnee1l`, `brunofgmag`, `erdtreefaithful`, `ambrosia-works`, `jfmmm`, `dot-mike`, `Kal0s-design`, `beamdotdev`, `RussianSanta12`, `java1202`, `SophieTheDoe`, `smacket-dev`, `HolyRoses`, `Tuxeeee`, `owsware`, and `Zettrox`.
- **Original DarlingLucia v1 lineage:** [`Marvisak/VIctory`](https://github.com/Marvisak/VIctory), `fxceless/victory-fork`, `DexNom/VIctory`, `Belobug/VIctory-Belobug-AMD` (`beloooo`), `FQY55kai/ZJOU-VICTORY`, `codec-d/cool_fox`, `readmet3xt-lab/foxhound`, and `avatarmanz/VIctory-7900XTX`.
