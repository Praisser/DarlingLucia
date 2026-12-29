# Running DarlingLucia on Linux (Proton / Wine)

DarlingLucia runs on Linux (SteamOS, Bazzite, CachyOS, Arch, Fedora, Ubuntu, etc.) via **Proton** and **`vkd3d-proton`** (D3D12 over Vulkan).

## What Works Out of the Box

- **Pre-compiled internal helper shaders:** All internal D3D12 helper shaders (Host Ray Tracing geometry/instance/copy passes, indirect argument clamping, overlay blending, GPU-side card memory readback, present planes, and the tiny-lights calming filter) are pre-compiled to DXBC at build time, so Wine/Proton's built-in `d3dcompiler_47` (`vkd3d-shader`) is not required for them.
- **AMD Anti-Lag 2 auto-guard:** `LARP_ANTILAG2` automatically defaults to `0` under Wine/Proton to avoid a pre-first-frame crash in `vkd3d-proton`'s Anti-Lag 2 extension shim. Pass `LARP_ANTILAG2=1` only if you want to test it explicitly.
- **Wine-friendly memory copy path:** Host-to-title memory writebacks automatically use `ReadProcessMemory` under Wine to avoid wineserver round-trip stalls.

## Recommended Stack

- **GPU driver:**
  - **AMD:** Mesa RADV (`25.x` / `26.x` or newer) with Vulkan ray-tracing support (`RADV_PERFTEST` not required on recent Mesa).
  - **NVIDIA:** Proprietary Linux driver (`560+` / `570+`) with Vulkan 1.3 and `VK_KHR_ray_query`.
- **Proton / Wine:** Proton 10 / 11, Proton-GE, or Proton-CachyOS with **`vkd3d-proton` 2.13+** (3.x recommended) and `ntsync` or `fsync` enabled.
- **Memory:** 16 GB RAM and 8+ GB VRAM recommended (12–16 GB VRAM for Series X profile).

## Quick Launch (Steam / Non-Steam Game)

1. Extract the **Portable** release (`DarlingLucia-vX.Y.Z-Portable.zip`) to a Linux folder (for example `~/Games/DarlingLucia`).
2. Add `DarlingLucia.exe` (or `DarlingLucia Launcher.exe`) as a Non-Steam Game in Steam and force a recent **Proton** compatibility tool.
3. Optional launch options for `DarlingLucia.exe` directly:
   ```text
   SDL_HINT_JOYSTICK_ALLOW_BACKGROUND_EVENTS=1 %command% play --title "Z:\path\to\your\title\folder"
   ```
4. For the first launch, allow extra time for shader and pipeline cache warmup; subsequent launches load directly from disk cache.

## Command-Line Launch Helper

You can also launch directly from a terminal with `scripts/run-linux-proton.sh`:

```bash
chmod +x scripts/run-linux-proton.sh
./scripts/run-linux-proton.sh \
  --darlinglucia ~/Games/DarlingLucia/bin/DarlingLucia.exe \
  --title ~/Games/MyTitleFolder
```

Set `PROTON` (path to your Proton `proton` script) or install `umu-run`, and override `WINEPREFIX` / `STEAM_COMPAT_DATA_PATH` if you want a custom prefix.

## Controllers on Linux

- Place `SDL3.dll` beside `DarlingLucia.exe` (included in full installs or fetched via `DarlingLucia.exe get-sdl3`).
- `SDL_HINT_JOYSTICK_ALLOW_BACKGROUND_EVENTS=1` ensures Xbox, DualShock 4, and DualSense controllers stay responsive even if the window focus changes.
- Steam Input can be disabled for the shortcut if you want native DualSense adaptive triggers and haptics.

## Saves & Logs Inside a Proton Prefix

Inside your Proton prefix (`$STEAM_COMPAT_DATA_PATH/pfx/drive_c/users/steamuser/`):

- **Data, settings & saves:** `AppData/Local/DarlingLucia/` (or `AppData/Local/larp/data/` depending on portable vs installed layout)
- **Session logs:** `AppData/Local/DarlingLucia/Logs/`

## Troubleshooting

- **First launch takes several minutes:** Normal. Both `vkd3d-proton` and DarlingLucia warm their pipeline caches once on first world entry.
- **AMD RDNA 2 (`RX 6000`) stability:** `LARP_HEAP_NONUNIFORM` is already tuned automatically for RDNA 2 under Proton.
- **Forcing native `d3dcompiler_47.dll`:** Not needed for normal play since internal helper shaders are pre-compiled; if you test optional dynamic shader passes (such as custom sharpening or RT-off gloss), you can still pass `WINEDLLOVERRIDES="d3dcompiler_47=n"` with a native `d3dcompiler_47.dll` in the prefix.
- **Overlay & settings in-game:** Press **F10** for settings and **F3** for the performance overlay (supports Compact FPS-Only mode in F10).
