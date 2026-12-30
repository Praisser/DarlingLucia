# Running DarlingLucia on Linux (Proton / SteamOS / Wine)

DarlingLucia runs on Linux (including Steam Deck, Bazzite, Arch, Fedora, and Ubuntu) via **Proton**, **GE-Proton**, or **umu-run** with **vkd3d-proton**.

## Automatic Wine / Proton Optimizations Built In

When DarlingLucia detects Wine/Proton (`ntdll!wine_get_version`), it automatically enables Linux-safe defaults:
- **64 MiB pipeline worker stacks** (`LARP_WORKER_STACK_MB`) so vkd3d-proton's deep DXIL → SPIR-V translation never overflows worker stacks.
- **`VKD3D_CONFIG=no_upload_hvv`** (opt-out with `LARP_WINE_UPLOAD_HVV=1`) to avoid vkd3d-proton host-visible upload-heap stalls.
- **No `settings.ini` overrides:** `scripts/run-linux-proton.sh` leaves upscaler, frame generation, and Reflex choices to `settings.ini` and the in-game `F10` menu.
- **NVIDIA & AMD auto-tuning in `run-linux-proton.sh`:** enables `PROTON_ENABLE_NVAPI=1` / `DXVK_ENABLE_NVAPI=1` on NVIDIA GPUs and enables `RADV_DEBUG=bvh4` on AMD RDNA 4 with Mesa older than `26.3.1` (opt-out: `LARP_RADV_BVH4=0`).

## Quick Start (Script)

```bash
chmod +x scripts/run-linux-proton.sh
./scripts/run-linux-proton.sh \
  --darlinglucia /path/to/DarlingLucia.exe \
  --title /path/to/title-folder
```

You can override the Proton binary or prefix directory:

```bash
PROTON="$HOME/.local/share/Steam/compatibilitytools.d/GE-Proton10-1/proton" \
STEAM_COMPAT_DATA_PATH="$HOME/.local/share/darlinglucia-proton" \
./scripts/run-linux-proton.sh --darlinglucia ./DarlingLucia.exe --title /path/to/title-folder
```

## Quick Start (Steam Non-Steam Game / Steam Deck)

1. Add `DarlingLucia.exe` as a **Non-Steam Game** in Steam.
2. Open **Properties → Compatibility** and select **Proton Experimental** (or **GE-Proton 9/10+**).
3. In **Launch Options**, set:
   ```text
   VKD3D_CONFIG=no_upload_hvv PROTON_ENABLE_NVAPI=1 %command% play --title "Z:\path\to\title-folder"
   ```
   *(On AMD GPUs, you can omit `PROTON_ENABLE_NVAPI=1`.)*

## DualSense Adaptive Triggers & Haptics on Linux

Install the included `udev` rule so `hidraw` access works over USB and Bluetooth:

```bash
sudo cp udev/70-dualsense.rules /etc/udev/rules.d/
sudo udevadm control --reload-rules && sudo udevadm trigger
```

Then reconnect your controller.
