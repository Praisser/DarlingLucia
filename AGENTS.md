# AGENTS.md — AI Coding & Testing Guide for DarlingLucia v2

This guide helps AI coding agents and contributors build, verify, and benchmark **DarlingLucia v2** cleanly without repeating known dead ends or tripping repository guardrails.

---

## 1. Repository Map

| Path | Purpose |
| :--- | :--- |
| `apps/larp/` | Main runtime entry point (`DarlingLucia.exe`), hooks (`hooks.rs`), run setup (`run.rs`), recording thread scaling (`subrender.rs`) |
| `crates/larp-gpu/` | D3D12 translation layer: submission (`host.rs`), draws/tables (`draw.rs`), descriptors (`descriptor/host.rs`), shader replacement, upscalers (`dlss.rs`, `fsr.rs`), VRAM/streaming (`pager.rs`, `cardmem.rs`), opt-in perf switches (`perf_flags.rs`) |
| `crates/larp-hle/` | Xbox/GDK HLE layer: graphics settings & world LOD hold (`settings.rs`), Aile native D3D12 mod menu (`modmenu.rs`), audio DSP & loudness-matched dry reverb (`modules/dsp.rs`), DirectStorage, input |
| `crates/larp-game/` | Build-keyed addresses, hooks metadata, and settings block definitions (`settings.rs`) |
| `crates/larp-shader/` & `crates/larp-pipeline/` | Shader lowering, DXIL emission, and pipeline cache |
| `launcher-tauri/` | Shipped Windows launcher and installer (React, TypeScript and Tauri) |
| `launcher-wpf/` | Legacy pitch-black Windows WPF desktop launcher (`Launcher.cs`, `Launcher.xaml`, `Backdrop.cs`, `Build.ps1`, OFL `Fonts/`) |
| `apps/darlinglucia-launcher/` | Legacy Rust `eframe`/`egui` launcher |
| `xtask/` | Repository clean-room asset & string policy checker (`cargo xtask policy`) |
| `docs/` | Setup, environment variables, controls, and troubleshooting guides |

---

## 2. Build Commands (Windows PowerShell)

### Prerequisites
- Windows 10/11 x64, Rust toolchain pinned in `rust-toolchain.toml`, MSVC C++ Build Tools + Windows SDK.
- `dxc.exe` (Windows SDK or Vulkan SDK) on `PATH` or pointed to by `$env:DXC` to compile embedded replacement shaders.

### Build Runtime & Launchers
```powershell
# 1. Runtime (DarlingLucia.exe)
$env:DXC = (Get-Command dxc.exe).Source
cargo build --release --locked -p larp

# 2. Shipped Tauri launcher (not in the Cargo workspace; needs resources/bin and icons copied in, both git-ignored)
cd launcher-tauri
npm ci
npx tauri build --no-bundle   # -> src-tauri\target\release\darlinglucia-launcher.exe

# 3. Legacy launchers (only when you edit them)
.\launcher-wpf\Build.ps1 -OutputName "..\DarlingLucia-play\DarlingLucia Launcher.exe"
cargo build --release --locked -p darlinglucia-launcher
```

> **Temp folder tip:** if tests fail creating temp files on a nearly full system drive, point `$env:TMP` and `$env:TEMP` at a folder on a drive with free space.

### Version Bump (one release = these five stamps, nothing else)
`apps/larp/src/version.rs` (`DL_VERSION`), `launcher-tauri/package.json`, `launcher-tauri/src-tauri/tauri.conf.json`, `launcher-tauri/src-tauri/Cargo.toml` and the `darlinglucia-launcher` entry in `launcher-tauri/src-tauri/Cargo.lock`. CI checks that they agree. Pushing a `vX.Y.Z` tag runs `.github/workflows/release.yml`, which builds the installer and the portable ZIP and publishes the release. Its notes start with `docs/releases/vX.Y.Z.md`; without that file GitHub lists the merged PRs.

> **Disk space tip:** Debug incremental caches under `target\debug\incremental` can grow past 15 GB. Clear `target\debug\incremental` if the linker fails on low-space drives.

---

## 3. Mandatory Verification Gate (Run Before Every Commit / Staging)

Every change MUST pass all three checks:

```powershell
# 1. Clean-room asset & string policy (zero retail strings, allowed file types only)
cargo xtask policy

# 2. Strict workspace Clippy (matches CI)
cargo clippy --all-targets -- -D warnings

# 3. Unit tests (affected crates + core runtime)
cargo test --locked -p larp-game
cargo test --locked -p larp-hle --lib dsp::tests
cargo test --locked -p larp-hle --lib settings::tests
cargo test --locked -p larp-hle --lib modmenu::tests
cargo test --locked -p larp-gpu --lib
```

If you edited `launcher-tauri/`, also run (matches the `launcher-tauri` CI job):
```powershell
cd launcher-tauri; npx tsc --noEmit; npx vite build
cd src-tauri; cargo clippy --locked --all-targets -- -D warnings; cargo test --locked
```

If you edited `launcher-wpf/`, also run the headless WPF self-test (must exit `0`):
```powershell
& "path\to\DarlingLucia Launcher.exe" --self-test
```

> **Note on `larp-hle` full test suite:** Two DirectStorage store disk-space tests in `larp-hle` may fail on low-free-space drives; run targeted module tests above or ensure sufficient free space on the test drive.
> **Formatting rule:** Do **not** run `cargo fmt` across whole crates (it creates massive unrelated diffs). Match surrounding formatting in touched lines only.

---

## 4. Optimal Benchmarking & Playtest Methodology

### Critical Caching Rule
- **Always benchmark from the same folder and executable name (`DarlingLucia.exe`)** and ignore the **1st run** on a fresh directory or driver update. A new folder path starts with a cold NVIDIA/D3D12 driver shader cache (~3× slower pipeline creation and heavy hitching).
- Change **one variable per run**, use a copied/consistent save and isolated `LARP_DATA_DIR`, and compare **2nd+ warm-cache runs**.

### Compare by Draw-Count Band, Not Headline Max FPS
FPS varies sharply by scene (~30 FPS on open water vs. 17–18 FPS in dense 5,000+ draw city driving). Always report:
- `median FPS`, `mean FPS`
- `present p50 / p95 / p99 ms`
- `median / max preparing ms`
- `median / max draws/frame` (filter to gameplay windows with `draws > 1500`)
- `VRAM MB` & `commit GiB`

Quick PowerShell log parser:
```powershell
$log = Get-ChildItem ".\Logs\*.log" | Sort-Object LastWriteTime -Descending | Select-Object -First 1
$rows = Select-String -Path $log.FullName -Pattern "fps, .* ms/frame \(.* preparing:" | ForEach-Object {
    if ($_.Line -match "(\d+\.\d+) fps, (\d+\.\d+) ms/frame \((\d+\.\d+) ms preparing:.* (\d+) draws") {
        [pscustomobject]@{ Fps=[double]$matches[1]; Ms=[double]$matches[2]; Prep=[double]$matches[3]; Draws=[int]$matches[4] }
    }
} | Where-Object { $_.Draws -gt 1500 }
$fps = $rows.Fps | Sort-Object; $prep = $rows.Prep | Sort-Object; $dr = $rows.Draws | Sort-Object
"Windows: $($rows.Count) | FPS med=$($fps[[int]($fps.Count/2)]) mean=$([math]::Round(($fps | Measure-Object -Average).Average,1)) max=$($fps[-1])"
"Prep med=$($prep[[int]($prep.Count/2)])ms max=$($prep[-1])ms | Draws med=$($dr[[int]($dr.Count/2)]) max=$($dr[-1])"
```

---

## 5. Architecture Reality & Proven Dead Ends (Do Not Repeat)

Matched playtests and fine-grained CPU/GPU profiling on an 8-core / 16 GB RAM / 8 GB VRAM laptop established the following:

### What Actually Works
- **World LOD hold (`LARP_LOD_SCALE=0.5`)**: Cuts draw calls ~4,920 → ~3,418 (+3–4 FPS).
- **Texture detail one level down (`LARP_TEXTURE_DETAIL="1 level down"`)**: Cuts ~75% of nearest-mip VRAM, eases 16 GB commit pressure.
- **6 recording workers (`LARP_SUBRENDER_WORKERS=6`)**: Lowest p99 stutter on 8-core CPUs.
- **Loudness-matched dry reverb (`LARP_DSP_CONVOLVE=dry`)**: Saves CPU FFT convolution (+2.8 FPS) without muting vehicles or reverb-routed stems.
- **2048 MiB streaming pool (`--stream-budget 2048`)**: Safe floor for 16 GB RAM systems.

### Proven Dead Ends (Do Not Re-Implement Without a Fundamentally New Design)
1. **Parallel RT worker `Condvar` pool (`RtPool`):** Regressed +6.8 ms/frame on 8-core laptops.
2. **Micro-optimizing single hotspots in `subrender.rs`, `host.rs`, `bufobj.rs`, or `draw.rs`:**
   - The 6 recording threads spend ~70–75% of their busy CPU in `list.rs`/`draw.rs`, mostly across ~49,000 descriptor-table entry lookups/frame, split evenly into five ~4–5 ms slices (0.06–0.69 µs/call). There is **no single large CPU hotspot** left, and lock contention is only ~2.7% (~3.5 ms total across all threads).
   - A/B tested with **zero usable FPS gain**: `subrender.rs` thread-local `TRACK`/`SHADOW_VIEWS` caches, `bufobj.rs`/`host.rs` scratch alloc cuts, all 5 opt-in `perf_flags.rs` switches, separate heap-feed copy queue (`LARP_HEAP_SEND_APART`), and per-slot table layout caches (`LARP_TABLE_LAYOUTS`).
3. **Lowering `--stream-budget` below `2048 MiB` (`1536` / `1024`):** Causes unloaded roads/buildings on long drives and crashes with `TileHeap` exhausted (`0x80000003` / Breakpad).
4. **2× Frame Generation (`FSR 3.1.6` / `MVFG`) at 20–25 base FPS:** Produces sky halos and skipped animations.
5. **Direct memory writes for simulation-owned mod-menu states:** World clock (`CClock`) works live; player health, weapons, and direct entity/physics teleport writes are overwritten by simulation/script threads — keep unverified rows cleanly gated until a proper script-thread invoker exists.

### RT-off Lighting (hardware ray tracing off)
With RT off the title's rays all report open sky, so the runtime patches several programs. Defaults below were confirmed in playtests; change them only with a before/after playtest at the same spot.
- **Window/door frost:** the sky gathers' ray distances (`RT_OFF_SKY_GATHER` in `pipeline.rs`, at every render height) are marked unlit while the picture counts as indoors: a held switch on from 0.9 interior share, off below 0.6 (`ambient::indoor_weight`). A plain skip or a smooth blend failed (stale rays, black porch, doorway flicker). `LARP_RT_OFF_SKY_GATHER`.
- **Blue indoor haze:** the fog composite is skipped (`LARP_RT_OFF_FOG=1` keeps it).
- **Frosted glass objects:** `LARP_RT_OFF_GLOSS` defaults to `smooth`. `rough` and `1` dim the outdoors seen through windows and flicker near them; `rough` alone does not fix glass.
- **Red specks on foliage at night:** `LARP_AMBIENT_RED_SCRUB` drops probe light that is almost only red, in reflections and transparent-surface light always, in solid-surface bounce only outdoors (scrub word bit 2). Applying it to indoor bounce brought back frosted doors and beds by removing warm lamplight.
- **Known open:** a slight bed flicker indoors, present with either gloss pass.

### Launcher Auto Profile
`launcher-tauri/src/data/f10Schema.ts` picks the preset for a PC (`resolveAutoTier`) and builds each preset's values (`buildPresetF10Values`). Textures are full in every preset, and on cards with 12 GB or more only the Performance preset lowers a picture option. Ray tracing is on in every preset. `src/lib/streamBudget.ts` mirrors the runtime's automatic stream-budget formula; keep the two in step if the runtime formula changes. A setting saved as `default` is removed from `settings.ini` so the title's own value applies.

---

## 6. Clean-Room & Git Guardrails

- Keep Rust files below the 786,432-byte policy limit. Preserve headroom in `crates/larp-gpu/src/host.rs` by putting new code in modules under `crates/larp-gpu/src/host/`. Do not grow `host.rs`.
- Changes under `crates/larp-shader/` or `shaders/replace/` invalidate every player’s shader cache (`Cache: FULL`). Leave both trees unchanged unless that reset is explicitly planned.

- **Clean-room policy:** Never commit proprietary files, retail title/executable/location names, external author names/handles, third-party fork names/URLs, or user machine paths. Keep `NOTICE` strictly to standard third-party library licenses (SDL3, D3D12MA, mimalloc, Tauri, Rust crates, libdeflate, libopus, fast-bcpack, NIS).
- **Never commit build artifacts:** Keep `target/`, `bin/`, `cache/`, `data/`, `Logs/`, and compiled `.exe` files out of git.
- **Respect user hardware guardrails:** Never modify user GPU clock locks, local title directories, or save directories.
- **Never `git push` without explicit user confirmation.**

---

## 7. Installer Packaging & Single-Folder Deployment Standard (Future Releases)

Apply this exact workflow for **future** installer builds (do not mix into unrelated feature commits):

1. **Build the runtime first:** Compile the latest release runtime (`cargo build --release -p larp`) before building the launcher installer.
2. **Stage the runtime and all required DLLs together:** Copy the freshly built `larp.exe` into `launcher-tauri/src-tauri/resources/bin/DarlingLucia.exe` (and keep `victory.exe` / companion DLLs and SDK subfolders in sync) **before** running the NSIS bundle step so the installer never ships a stale runtime.
3. **Single-folder, user-chosen installation:**
   - The installer must prompt the user for an install directory (including custom drives such as `G:\...`) and support optional silent/CLI installation flags.
   - Install **everything into that single chosen folder** — including `DarlingLucia Launcher.exe`, `bin\DarlingLucia.exe`, `bin\victory.exe`, and bundled DLLs — rather than splitting launcher and runtime binaries across separate drives or directories.
4. **Post-install configuration inside the app:** Do not hardcode the game directory or shader cache location at install time. Let the user configure both the **Cache directory** (e.g., on a secondary drive with more free space) and the **Game directory** after opening the launcher.
