# DarlingLucia

**DarlingLucia** is an open-source, clean-room Windows Direct3D 12 Xbox Series compatibility runtime and desktop launcher built for smooth frame pacing, low-memory stability, and effortless one-click updates.

> **Clean-room project:** Contains zero proprietary game files, binaries, assets, or keys. Point the launcher at your local Xbox Series / GDK title folder. Licensed under **GPL-3.0-or-later** ([`LICENSE`](LICENSE)).  
> **Contributors & AI agents:** See [`AGENTS.md`](AGENTS.md) for build commands, verification gates, and profiling notes.

---

## Install Once — Update From Inside the Launcher

1. Download and run **`DarlingLucia-vX.Y.Z-Setup.exe`** from [Releases](https://github.com/Praisser/DarlingLucia/releases/latest).
   - Per-user Windows installer (**zero Administrator prompt**), creates Desktop & Start Menu shortcuts, and registers cleanly in Windows **Apps & Features**.
2. Open **DarlingLucia Launcher**. The **Play** page's readiness checks show what's missing: pick your local title folder and click **Install** for the **D3D12 Agility SDK** and **DLSS** (NVIDIA) or **FSR 3** (AMD / Intel). The **Auto** profile sets everything else from your VRAM and RAM.
3. **NVIDIA users:** Approve the one-time **NVIDIA Shader Heap** prompt (raises the 512 MiB driver default to 1024/2048 MiB to prevent `0x887A0005` Device Removed crashes).
4. Click **Play**. Future launcher & runtime releases update directly from inside the launcher while preserving your saves, caches, and previous builds.

> **Important — 1st Run vs. 2nd Run:**  
> Your **first launch** compiles shaders cold — do not judge performance or submit a benchmark report from it. Your **2nd launch** loads pipelines much faster and shows real FPS and 1% lows.

> **Saves & Shader Cache (Isolated to DarlingLucia):**  
> Saves (`%LOCALAPPDATA%\DarlingLucia\data`) and shader cache (`%LOCALAPPDATA%\DarlingLucia\Cache`) are stored separately from other builds and preserved across every build you switch to in the launcher. If you already have saves or a warm cache from another build (e.g. `%LOCALAPPDATA%\larp\`), you can copy or link them into those folders from **Setup → Folders & Paths**.

---

## What's New in v2.4.5

- **Launcher overhaul**
  - **Hardware Auto profile:** reads your VRAM (8 / 12 / 16 / 24 / 32 GB) and RAM (16 / 24 / 32 / 64 GB) and picks resolution, upscaler, stream budget, lighting quality, LOD, grass and workers to match. An RTX 3070 Laptop (8 GB) with 16 GB RAM is the baseline; bigger machines get more. Change anything and it becomes **Custom**.
  - **Readiness checks** on the Play page: runtime, title folder, D3D12, DLSS / FSR, NVIDIA shader heap, memory tuning, stream budget, commit (RAM + page file), disk and shader cache, with an "x/y ready" summary.
  - **Console & Logs tab:** live game console with filters, search, copy and follow, plus run telemetry charts and one-click log zip (Ctrl+` jumps to it).
  - **Resizes cleanly** from 820×580 up; no freezes when switching Settings tabs.
  - **Paths & Builds** checks GitHub for the latest release on open and updates in place.
  - **PortWatch 4K:** 4K readiness checks, switch Windows to 3840×2160 and back, a PresentMon recorder with countdown, and an "Open captures folder" button.
  - **Stream budget "auto"** now follows the game's own VRAM-based formula instead of a fixed 4096 MB.
- **Cleaner RT-off lighting:** no frosted doors, windows, beds or glass objects indoors, at every render size (DLSS Performance included); no red specks on foliage at night.
- **Sturdier memory and streaming:** the streaming floor scales with your VRAM, pooled heaps retry after brief memory pressure, and water keeps its CPU targets when a readback fails.

---

## Performance

Measured on the baseline laptop (Ryzen 7 6800H, RTX 3070 Laptop 8 GB, 16 GB RAM), warm cache (2nd+ run), in-world medians:

| | Before | DarlingLucia | Change |
|---|---|---|---|
| FPS, median (v2.1 vs v2.0.3) | 22.6 | **22.8** | steady |
| p99 frame time | 100.4 ms | **89.7 ms** | **−11 %** (fewer hitches) |
| CPU frame preparation | ~9.0 ms | **7.2 ms** | **−20 %** |
| Low spec preset vs previous defaults | 20.5 FPS | **22.6 FPS** | **+10 %** |
| Committed memory (built-in allocator tuning) | 15.10 GiB | **14.12 GiB** | **−1 GiB** |

- **Fewer stalls:** thousands of tiny GPU uploads a frame are merged into a few (larp #936), and the D3D12MA texture packer, 32 MiB card heaps on <9 GiB GPUs and wave-batched mip barriers cut descriptor and memory churn.
- **Fits in 16 GB:** the allocator returns memory sooner, the stream budget stays inside your VRAM so nothing spills into system RAM, and the launcher warns when RAM + page file is too small.
- **Crash fixes:** descriptor, fence and heap-span fixes against `0x887A0005` (device removed) and the RT-on hard freeze; 86 embedded HLSL replacement shaders.

> On this laptop the game itself and the GPU queue set the frame-rate ceiling, so most of the gain shows up as smoother frames and lower memory rather than a higher average. Faster CPUs and bigger GPUs gain more. Numbers vary about ±2 FPS between sessions; compare runs from one sitting.

---

## Documentation

- [AI Agent & Contributor Guide](AGENTS.md)
- [Environment Variables](docs/environment-variables.md)
- [Controls & Input](docs/controls-and-input.md)
- [Troubleshooting & Crashes](docs/troubleshooting-and-crashes.md)

---

## Credits & License

Licensed under **GNU General Public License v3.0 or later** ([`LICENSE`](LICENSE)). Third-party MIT notices (`D3D12MA`, `mimalloc`) are in [`NOTICE`](NOTICE).

Built on the open-source work of:
- **Core foundation:** [`Androtim/MiniXS`](https://github.com/Androtim/MiniXS) (`v2.1.1-rc.6` / `rc.7` / selective `rc.8`; selective `v2.1.2-rc.2`/`rc.4`, `rc.5`, `rc.6`, `rc.7`) and [`gamingwithhomie/larp`](https://github.com/gamingwithhomie/larp)
- **Upstream fixes & features:** [`larpcity/larp`](https://github.com/larpcity/larp) (SSR 4×4 fix, RT/descriptor/fence/heap-span/mip-barrier fixes, world LOD hold `#1937` with addresses from `ToLIManl/VIctory-Hydra`, dry audio reverb `#2023`, `WaitOnAddress` `#4477`, published heap spans `#4178` + `#4726`, DirectStorage realtime priority `#4014`, `nv-profile` path query `#4313`, and RAM reduction `#3895`/`#4097`/`#3183`/`#3987`/`#3896`)
- **Additional upstream fixes:** `skuza-oss/vodka` (4K Series S UI pool sizing; v0.5.x smooth mouse, compile RAM guard, 8 GB DLSS-G fix, stability fixes and live world sliders — see NOTICE §40) and `krighz` (`Larper_krighz`)
- **Community forks & lineage:** [`Marvisak/VIctory`](https://github.com/Marvisak/VIctory), `fxceless/victory-fork`, `DexNom/VIctory`, `Belobug/VIctory-Belobug-AMD`, [`iceboerg00/larp-amd`](https://github.com/iceboerg00/larp-amd), [`wizard369op/wizardslop`](https://github.com/wizard369op/wizardslop), [`Tim-van-Oudheusden/VIctory-xmem-RDNA3`](https://github.com/Tim-van-Oudheusden/VIctory-xmem-RDNA3), and upstream community contributors.
