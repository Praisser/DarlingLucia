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

## What's New in v2.4.9

- **Faster frames (v2.4.6 → v2.4.9)**
  - **New GPU submission pipeline** (v2.4.6): about 20–30% more FPS on the baseline laptop than v2.4.4, with fewer and shorter hitches.
  - **Replacement shaders and a shader optimizer** (v2.4.8): busy city scenes about 2–3 FPS faster again, and the CPU's work per frame nearly halved. The shader cache rebuilds once after updating to v2.4.8.
  - **Smarter scheduling, binding and pipeline warmup** (v2.4.9). No cache reset.
- **Ray tracing on for every card** in the Auto profile.
- **DualShock 4 / DualSense support** out of the box: the installer includes `SDL3.dll`.
- **DLSS Ray Reconstruction:** **Setup DLSS** now installs its DLL too.
- **Launcher fixes:** each install runs its own game (a test folder and the main install no longer swap builds), a warning when the stream budget is far below what your card holds, and no stale version label.

> [!IMPORTANT]
> **From v2.4.6 on, DarlingLucia needs a CPU with AVX2** (Intel 4th gen Core / Haswell or newer, AMD Ryzen or newer). On older CPUs, stay on v2.4.5.

---

## Performance

Measured on the baseline laptop (Ryzen 7 6800H, RTX 3070 Laptop 8 GB, 16 GB RAM), warm cache (2nd+ run), in-world medians:

| | Before | DarlingLucia | Change |
|---|---|---|---|
| FPS, busy city (v2.4.8 vs v2.4.4, 1080p DLSS) | 16.2 | **21.7** | **+34 %** |
| FPS, medium scenes (v2.4.8 vs v2.4.6) | 20.1 | **23.0** | **+14 %** |
| CPU frame preparation (v2.4.8 vs v2.4.6) | 7.6 ms | **4.2 ms** | **−45 %** |
| p99 frame time (v2.4.8 vs v2.4.4) | 125–175 ms | **98 ms** | **fewer hitches** |
| Committed memory (built-in allocator tuning) | 15.10 GiB | **14.12 GiB** | **−1 GiB** |

- **Fewer stalls:** thousands of tiny GPU uploads a frame are merged into a few (larp #936), and the D3D12MA texture packer, 32 MiB card heaps on <9 GiB GPUs and wave-batched mip barriers cut descriptor and memory churn.
- **Fits in 16 GB:** the allocator returns memory sooner, the stream budget stays inside your VRAM so nothing spills into system RAM, and the launcher warns when RAM + page file is too small.
- **Crash fixes:** descriptor, fence and heap-span fixes against `0x887A0005` (device removed) and the RT-on hard freeze; 113 embedded HLSL replacement shaders.

> Numbers vary about ±2 FPS between sessions and with the route, cache state and laptop power limits; compare runs from one sitting. v2.4.6 and later need a CPU with AVX2.

---

## Documentation

- [AI Agent & Contributor Guide](AGENTS.md)
- [Environment Variables](docs/environment-variables.md)
- [Controls & Input](docs/controls-and-input.md)
- [Troubleshooting & Crashes](docs/troubleshooting-and-crashes.md)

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
