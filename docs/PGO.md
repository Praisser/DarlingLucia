# LLVM Profile-Guided Optimization (PGO)

DarlingLucia supports two-pass LLVM PGO for `DarlingLucia.exe` (`apps/larp`). PGO only optimizes host CPU machine code — it does not touch `crates/larp-shader/**`, `shaders/replace/**`, or shader cache keys (`Cache: NONE`).

## Local Maintainer Workflow (4 Steps)

1. **Build an instrumented binary** (installs `llvm-tools-preview` if missing):
   ```powershell
   .\scripts\build-pgo.ps1 -Stage Instrument -InstallTools
   ```
2. **Collect gameplay traces:**
   Copy `target\release\DarlingLucia.exe` into your launcher `bin\` folder (and refresh `victory.exe`), drive for 3–5 minutes in dense city gameplay, and close the game cleanly so `.profraw` files flush into `target\pgo-data\`.
3. **Merge profiles and build the PGO-optimized binary:**
   ```powershell
   .\scripts\build-pgo.ps1 -Stage MergeAndBuild -ExportZst
   ```
   Pass `-StageForLauncher` to also copy the optimized `DarlingLucia.exe` into `launcher-tauri\src-tauri\resources\bin\`.
4. **Publish the profile for GitHub Actions releases (optional):**
   Upload `target\pgo-data\darlinglucia-pgo.profdata.zst` (or `.zip`) to a rolling `pgo-profile` GitHub Release asset:
   ```powershell
   gh release upload pgo-profile target\pgo-data\darlinglucia-pgo.profdata.zst --clobber
   ```
   Then set the repository variable `PGO_PROFILE_URL` (and optionally `PGO_PROFILE_SHA256`) in **Settings → Secrets and variables → Actions → Variables**.

## GitHub Actions Behavior

- When `vars.PGO_PROFILE_URL` is set (and `use_pgo` is not `false`), `.github/workflows/release.yml` downloads the profile, verifies `vars.PGO_PROFILE_SHA256` if configured, and compiles `DarlingLucia.exe` with `-Cprofile-use=... -Cllvm-args=-pgo-warn-missing-function`.
- If `PGO_PROFILE_URL` is unset or unreachable, the workflow logs a warning and automatically falls back to a standard Fat LTO release build so releases never break.
