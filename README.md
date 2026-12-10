# DarlingLucia

**DarlingLucia** is an open-source, clean-room Windows Direct3D 12 Xbox Series compatibility runtime and desktop launcher built for smooth frame pacing, low-memory stability, and effortless one-click updates.

> **Clean-room project:** Contains zero proprietary game files, binaries, assets, or keys. Point the launcher at your local Xbox Series / GDK title folder. Licensed under **GPL-3.0-or-later** ([`LICENSE`](LICENSE)).  
> **Contributors & AI agents:** See [`AGENTS.md`](AGENTS.md) for build commands, verification gates, and profiling notes.

---

## Install Once — Update From Inside the Launcher

1. Download and run **`DarlingLucia-vX.Y.Z-Setup.exe`** from [Releases](https://github.com/Praisser/DarlingLucia/releases/latest).
   - Per-user Windows installer (**zero Administrator prompt**), creates Desktop & Start Menu shortcuts, and registers cleanly in Windows **Apps & Features**.
2. Open **DarlingLucia Launcher**, select your local title folder in **Setup**, and install **D3D12 Agility SDK** (plus optional **DLSS**, **FSR 3**, or **MVFG Unlocker**).
3. **NVIDIA users:** Approve the one-time **NVIDIA Shader Heap** prompt (raises the 512 MiB driver default to 1024/2048 MiB to prevent `0x887A0005` Device Removed crashes).
4. Click **Launch**. Future launcher & runtime releases update directly from inside the launcher while preserving your saves, caches, and previous builds.

> **Important — 1st Run vs. 2nd Run:**  
> Your **first launch** compiles shaders cold — do not judge performance or submit a benchmark report from it. Your **2nd launch** loads pipelines much faster and shows real FPS and 1% lows.

> **Saves & Shader Cache (Isolated to DarlingLucia):**  
> Saves (`%LOCALAPPDATA%\DarlingLucia\data`) and shader cache (`%LOCALAPPDATA%\DarlingLucia\Cache`) are stored separately from other builds and preserved across every build you switch to in the launcher. If you already have saves or a warm cache from another build (e.g. `%LOCALAPPDATA%\larp\`), you can copy or link them into those folders from **Setup → Folders & Paths**.

---

## Highlights

- **Smooth Frame Pacing & Stability:** Best-fit `D3D12MA` texture packing, `32 MiB` card heaps on `<9 GiB` GPUs, VRAM-local RT counters, descriptor/fence/heap-span crash fixes (`0x887A0005` & RT-ON hard-freeze prevention), wave-batched mip barriers, and 86 embedded HLSL replacement shaders.
- **Minimal Desktop Launcher (`launcher-tauri/`):**
  - **Hardware Auto-Tune** (`Low Spec`, `Balanced`, `High 1440p`, and `Auto` presets).
  - **Last Run Stats** on the Home screen (Avg FPS, 1% Low, p99 frame time, Peak Commit/VRAM, Warm/Cold badge, and 1-click Copy Report).
  - **Version Manager & Cloud Updates:** Download, switch, and keep older builds in a dedicated `builds\` folder with live progress bars and automatic SHA-256 verification.
  - **PortWatch Mode:** Enforces 1440p → 4K (`3840×2160` Quality, Frame Gen OFF), 1-click Windows 4K DSR/VSR switching & restore, and a built-in **120s PresentMon** frame-time recorder (`F11` global hotkey).
  - **Low Memory Footprint:** Auto-minimizes on launch (WebView2 Efficiency Mode) and trims its working set while you play.

---

## In-Game Hotkeys

| Key | Action |
|---|---|
| **`F1`** / **`F10`** | DarlingLucia Settings Overlay (also releases mouse) |
| **`F3`** | Performance & Stats Overlay |
| **`F5`** | Toggle Keyboard Driving Mode |
| **`F7`** | Toggle First-Person View |
| **`F8`** | Cycle Vehicle Camera Auto-Center |
| **`F11`** | Start / Stop PortWatch 120s Frame-Time Recorder |
| **`F12`** | Lossless Full-Resolution Screenshot |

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
- **Core foundation:** [`Androtim/MiniXS`](https://github.com/Androtim/MiniXS) (`v2.1.1-rc.6` / `rc.7` / selective `rc.8`) and [`gamingwithhomie/larp`](https://github.com/gamingwithhomie/larp)
- **Upstream fixes & features:** [`larpcity/larp`](https://github.com/larpcity/larp) (SSR 4×4 fix, RT/descriptor/fence/heap-span/mip-barrier fixes, world LOD hold `#1937` with addresses from `ToLIManl/VIctory-Hydra`, dry audio reverb `#2023`, `WaitOnAddress` `#4477`, published heap spans `#4178` + `#4726`, DirectStorage realtime priority `#4014`, `nv-profile` path query `#4313`, and RAM reduction `#3895`/`#4097`/`#3183`/`#3987`/`#3896`)
- **Additional upstream fixes:** `skuza-oss/vodka` (4K Series S UI pool sizing) and `krighz` (`Larper_krighz`)
- **Community forks & lineage:** [`Marvisak/VIctory`](https://github.com/Marvisak/VIctory), `fxceless/victory-fork`, `DexNom/VIctory`, `Belobug/VIctory-Belobug-AMD`, [`iceboerg00/larp-amd`](https://github.com/iceboerg00/larp-amd), [`wizard369op/wizardslop`](https://github.com/wizard369op/wizardslop), [`Tim-van-Oudheusden/VIctory-xmem-RDNA3`](https://github.com/Tim-van-Oudheusden/VIctory-xmem-RDNA3), and upstream community contributors.
