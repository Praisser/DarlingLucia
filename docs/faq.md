# Frequently Asked Questions

---

### 1. Why is `DarlingLucia v2` much lower in RAM usage and higher in FPS than v1? How does it handle UMA?
Console titles target a 16 GB **Unified Memory Architecture (UMA)** where CPU and GPU share physical RAM. Earlier layers spent significant CPU/PCIe time page-guarding and mirroring memory every frame. The v2 (`larp`) engine eliminates most of that overhead in four ways:
1. **Direct Graphics Heap Feed (`heapfeed.rs`):** Feeds the title's graphics heap into a single GPU buffer over the async copy queue without byte-by-byte CPU diffing.
2. **D3D12 Tiled / Reserved Resources (`sparse.rs`):** Ray-tracing acceleration structures (BVH), triangle position pools, and streamed geometry use hardware tiled resources (`Tier 2+`), committing physical VRAM tiles only where used.
3. **Pooled Placed Textures (`texheap.rs`):** Sub-allocates textures from 64 MB `D3D12MemAlloc` heaps within your GPU's VRAM budget.
4. **Disk-Backed PSO Release (`pipeline/make.rs`):** Compiled pipelines are cached to disk blobs and released from host RAM, saving over 11 GB of system RAM compared to keeping every pipeline resident in memory.

---

### 2. Is Ray Tracing on by default? What resolution does `--series-s` vs Series X run at?
- **Ray Tracing:** **Yes** when the GPU supports DXR `Tier 1.1+` (unless explicitly disabled via `VICTORY_HW_RT=0` + `VICTORY_RAYS=0` / `LARP_HW_RT=0`).
- **Resolution:**
  - `--series-s` targets a `1920x1080` console output profile (upscaled internally via DLSS/FSR/title upscaler).
  - Default (Series X) targets a `3840x2160` (4K) output profile (upscaled internally via DLSS/FSR/title upscaler).
  - Press **`Alt + Enter`** (or set `--set LARP_DISPLAY_MODE=borderless` / `VICTORY_FULLSCREEN=borderless`) for borderless fullscreen.

---

### 3. Do I still need NVIDIA Profile Inspector?
- **No** — run `.\DarlingLucia.exe nv-profile --mb 2048 --exe DarlingLucia.exe` (or `1024` on 8 GB cards) from an **Administrator PowerShell** once so the NVIDIA shader heap (`0x001ABC0F`) applies specifically to **`DarlingLucia.exe`**!
- Manual Profile Inspector configurations targeting `victory.exe` do not cover `DarlingLucia.exe` unless `DarlingLucia.exe` is added to the driver profile.

---

### 4. Why does a low-VRAM (8 GB) GPU crash after a few minutes or hitch while moving quickly?
1. Verify `.\DarlingLucia.exe nv-profile --exe DarlingLucia.exe` reports `1024 MiB` or `2048 MiB` for `DarlingLucia.exe`.
2. Use the launcher's **Auto** profile, or launch with `--series-s --stream-budget 2048`, so streamed mip/geometry residency fits inside 8 GB VRAM. Do not go below `2048` (missing roads and buildings, `TileHeap` crashes).
3. Press **`F1`** or **`F10`** in-game and set **Texture Detail** to `-1` (1 level down) if VRAM pressure stays near 100%.
4. Ensure your system has an SSD-backed Windows pagefile (System Managed or 16–32 GB).

---

### 5. Saving / migrating profiles shows an empty save or asserts at boot
- Copy **both** `saves\` **and** `storage\` together into `<data_dir>\<TitleId>\` (`saves\` + `storage\` directly inside `<TitleId>\`, with no extra nested folder).
- Do **not** copy `settings.ini` or `temp\` from incompatible older builds.

---

### 6. Building from source
Every line of `DarlingLucia` is open-source (`GPL-3.0-or-later`). Install Rust (`rustup`, matching `rust-toolchain.toml`), Visual Studio C++ Build Tools + Windows SDK (with `dxc.exe`), and build with:
```powershell
cargo build --release --locked -p larp
```
The launcher is built separately from `launcher-tauri\` (`npm ci`, then `npx tauri build`); see [`AGENTS.md`](../AGENTS.md).

---

### 7. Optional title wait polling (`LARP_WAIT_SPIN_US`)
- **Off by default.** Set `LARP_WAIT_SPIN_US=50` in the process environment before launch to briefly poll non-alertable single-object title waits (`WaitForSingleObject` / `WaitForSingleObjectEx`, no caller-RVA filter) before blocking.
- Capped at `200` µs (start at `50` µs and benchmark the same route, as longer spin windows can steal worker CPU time and hurt frame time). Finite wait timeouts may be extended by the spin window plus one in-flight polling call.
- Note: `LARP_WAIT_SPIN` without `_US` is a no-op.
