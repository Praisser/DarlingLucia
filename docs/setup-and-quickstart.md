# Setup, Quick Start & Save Migration Guide

> **Notice:** This repository contains **only** the open-source `DarlingLucia.exe` compatibility layer (`GPL-3.0-or-later`). It contains **no** game files, assets, or proprietary SDK DLLs.

---

## 1. Prerequisites & Folder Layout

Recommended way to install and run: use **DarlingLucia Launcher** (from the `DarlingLucia-vX.Y.Z-Setup.exe` installer). Its **Play** page runs readiness checks and installs the Agility SDK (`D3D12\D3D12Core.dll`) and the DLSS or FSR runtimes (`dlss\`, `fsr\`) with one click, and its **Auto** profile picks settings from your VRAM and RAM. **Console & Logs** shows the live console and zips logs for bug reports.

**Portable ZIP:** `DarlingLucia-vX.Y.Z-Portable.zip` holds the same launcher and runtime without an installer. Extract it anywhere. The file `portable.txt` beside the launcher makes it keep settings, saves, shader cache, logs, screenshots and SDK downloads in `Data` in that folder instead of `%LOCALAPPDATA%`. Extract a newer ZIP over the folder to update; each copy of the folder uses its own `Data`.

For standalone or manual setups, `DarlingLucia.exe` embeds all compiled replacement shaders (`shader-replace`) directly inside the executable, so no external `shader-replace\` folder is required (an adjacent `shader-replace\` folder or `LARP_SHADER_REPLACE=<dir>` still overrides it if present).

Expected runtime folder layout beside `DarlingLucia.exe`:
```text
<install-dir>\
├── DarlingLucia.exe
├── D3D12\                  (Agility SDK 1.620.2 D3D12Core.dll — required)
│   └── D3D12Core.dll
├── dlss\                   (optional — NVIDIA NGX / Streamline DLLs)
├── fsr\                    (optional — AMD FidelityFX DLLs)
├── shader-replace\         (optional — disk override for embedded replacements)
├── mods\                   (optional — .dll / .asi plugins)
├── mfg\                    (optional — proxy winmm.dll)
└── controls.ini            (optional — see docs/controls.example.ini)
```

---

## 2. Step-by-Step First Launch

### Step 1 — Configure NVIDIA Shader Heap (NVIDIA GPUs only)
By default, NVIDIA's D3D12 driver limits the shader heap to **512 MiB**, which can cause **`exit -2005270523` (`0x887A0005` Device Removed)** once several thousand RT/compute pipelines load.

Open **Windows PowerShell as Administrator** and run one command matching your GPU VRAM:

- **For 12 GB+ VRAM cards:**
  ```powershell
  .\DarlingLucia.exe nv-profile --mb 2048 --exe DarlingLucia.exe
  ```
- **For 8–10 GB VRAM cards:**
  ```powershell
  .\DarlingLucia.exe nv-profile --mb 1024 --exe DarlingLucia.exe
  ```

*(Inspect current state anytime without Admin rights using `.\DarlingLucia.exe nv-profile --exe DarlingLucia.exe`.)*

### Step 2 — Laptop / Dual-GPU Systems: Force Dedicated GPU
If your PC has both an integrated GPU and a dedicated RTX / Radeon GPU:
1. Open **Windows Settings > System > Display > Graphics**.
2. Add `DarlingLucia.exe` and set GPU preference to **High Performance**.

### Step 3 — Launch from the launcher (or `DarlingLucia.exe play`)

```powershell
.\DarlingLucia.exe play "<title_dir>\<title_exe>" --series-s --dlss quality --fps 60
```

The launcher's **Auto** profile applies these for you with ray tracing on for every card (it turns itself off on a GPU without DXR 1.1); AMD and Intel GPUs get FSR instead of DLSS. The baseline is an RTX 3070 Laptop 8 GB with 16 GB RAM. With 16 GB of RAM, Auto stays on Series S and 1080p whatever the card; Series X needs 12 GB+ VRAM and 24 GB+ RAM.

| GPU VRAM | Profile | `--stream-budget` | Upscaler | Ray tracing |
|---|---|---|---|---|
| **8 GB** (baseline) | **`--series-s`**, 1080p | `2048` | DLSS Quality | on |
| **12 GB** | Series X, 1440p | `3072` | DLSS Quality | on |
| **16 GB** | Series X, 1440p | `4096` | DLSS Quality | on |
| **24 GB** | Series X, 4K | `6144` | DLSS Balanced | on |
| **32 GB** | Series X, 4K | `6144` | DLSS Quality | on |

- **Below 8 GB VRAM or 14 GB RAM:** use the **Low spec** preset (720p, DLSS Performance). Do not set `--stream-budget` below `2048`: roads and buildings stop loading on long drives and the game can crash (`TileHeap` exhausted).
- **Frame generation** at a 20–25 FPS base adds sky halos and skipped animations; leave it off unless your base frame rate is well above that.

### Step 4 — Wait for Startup Pipeline Compilation
On first launch (or after clearing the cache directory), keyboard, mouse, and gamepad input remain held while queued pipelines compile to disk. Once the startup log prints:
```text
pipelines: every queued one is made, the title gets its input
```
input is handed to the title cleanly.

---

## 3. Updating GPU Drivers or `DarlingLucia.exe`

Deleting the shader/pipeline cache folder after a GPU driver update ensures old driver-specific pipeline blobs are rebuilt cleanly. *(Clearing cache never removes save data under `%LOCALAPPDATA%\DarlingLucia\data\<TitleId>\` or `LARP_DATA_DIR`.)*

---

## 4. Migrating Game Saves (`<TitleId>`)

Save data lives under `<data_dir>\<TitleId>\` (both `saves\` and `storage\`). Always keep both directories together at `<data_dir>\<TitleId>\saves\` and `<data_dir>\<TitleId>\storage\`, and do not copy incompatible `settings.ini` or `temp\` files across major runtime revisions.
