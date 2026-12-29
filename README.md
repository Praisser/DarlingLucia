# DarlingLucia

A Windows Direct3D 12 compatibility runtime for a locally installed Xbox Series title, with a desktop launcher.

It contains no game files, assets or keys. You point the launcher at your own title folder.

## Install

1. Download `DarlingLucia-vX.Y.Z-Setup.exe` from [Releases](https://github.com/Praisser/DarlingLucia/releases/latest) and run it. It does not need administrator rights.
2. Open the launcher, choose your title folder and install the SDKs it lists as missing.
3. On NVIDIA, accept the one-time shader heap prompt. It prevents a common crash after the loading screen.
4. Press **Play**.

No installer: extract `DarlingLucia-vX.Y.Z-Portable.zip` to any folder and run the launcher there. Everything it writes stays in that folder.

The first launch compiles shaders and runs slowly. Judge performance from the second launch on.

## Requirements

- Windows 10 or 11 (64-bit), or Linux via Proton + `vkd3d-proton` (see [Linux / Proton guide](docs/linux-proton.md))
- A CPU with AVX2
- A Direct3D 12 graphics card with 8 GB of video memory or more recommended
- 16 GB of memory

## Presets

| Preset | For |
|---|---|
| Auto | Picks settings from your graphics card and memory |
| Performance | Lower picture settings for more FPS |
| Balanced | Full picture settings on cards with 12 GB or more, a few lowered below that |
| Ultra 1440p | Every picture setting left at full |
| Testing Preset | 1440p to 4K, quality upscaling, ray tracing on, no frame generation |

Press **F10** in the game to change settings, **F3** for the FPS overlay.

## Controllers

Xbox, DualShock 4 and DualSense pads work over USB and Bluetooth. A DualSense also gets adaptive triggers, the light bar and haptics.

## Documentation

- [Setup](docs/setup-and-quickstart.md)
- [Linux / Proton](docs/linux-proton.md)
- [Controls](docs/controls-and-input.md)
- [Environment variables](docs/environment-variables.md)
- [Troubleshooting](docs/troubleshooting-and-crashes.md)
- [FAQ](docs/faq.md)
- [Building and contributing](AGENTS.md)

## License

GPL-3.0-or-later, see [`LICENSE`](LICENSE). Third-party notices are in [`NOTICE`](NOTICE).
