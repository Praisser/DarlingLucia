# Comparing runtime logs

Run `cargo xtask benchmark` from the repository root. It reads the supplied logs without launching the runtime or changing the logs, settings, saves or caches. Use one file per session.

```powershell
cargo xtask benchmark --baseline .\logs\a1.log

cargo xtask benchmark `
  --baseline .\logs\a1.log --baseline .\logs\a2.log --baseline .\logs\a3.log `
  --candidate .\logs\b1.log --candidate .\logs\b2.log --candidate .\logs\b3.log `
  --cold .\logs\first.log
```

Adjust the paths to your recordings. Repeat flags for additional sessions. A duplicate path or a log without a supported host interval is an error.

## Recording matched runs

1. Keep the same directory, `DarlingLucia.exe` name, driver and shader cache. Use an isolated `LARP_DATA_DIR` with a copied save. Match the route, weather, camera and duration.
2. Set 1080p, six recording workers, four translation workers, LOD 0.5, texture detail one level down, RT on, RR and frame generation off, and a fixed 2,048 MiB streaming budget. Compare automatic budgeting separately.
3. Put the first run after an installation, path or driver change under `--cold`. Keep at least three warm runs per configuration. A positive `shader_cache_misses=` also excludes the entire session from warm comparisons. The absence of that counter cannot establish a warm driver cache.
4. Change one variable at a time. For state shadowing compare `LARP_LIST_STATE_SHADOW=0` and `1`. Keep `LARP_SEND_AS_PREPARED` and `LARP_SEND_AS_PREPARED_PARTS` fixed and record them alongside the results. The `report` mode plans splits without executing them.
5. To isolate the fallback change, repeat the shadow pair on the original and W10 builds. The parts limit alone cannot restore the old algorithm. Compare their separate reports manually after checking build provenance. Repeat the selected combination with 2× frame generation and live transitions in separate runs.

## Interpreting results

The tool groups windows by average draws per base frame. It skips windows at or below 1,500 and uses cut points of 4,000, 6,000 and 8,000. Only bands present on both sides get deltas. Check the sample counts and keep route lengths comparable because longer sessions contribute more windows.

* FPS median and arithmetic mean use window FPS. Preparation and draws show the median and maximum per-frame averages. Memory shows peak local VRAM in binary MB and peak private commit in GiB.
* `larp_interval_v1` follows the readable host line on the same record. `elapsed_us`, `base_frames`, draw totals, preparation and GPU wait cover one reporting window. `present_intervals` counts the individual gaps in `present_us`, measured in microseconds. A count mismatch indicates incomplete data. The first frame may have no predecessor. The tool pools those gaps to compute p50, p95 and p99 in milliseconds and counts gaps strictly above 100 ms.
* Legacy logs use the median of each reported percentile. They cannot supply individual stall counts. The launcher uses the same decoder, a 500-draw gameplay threshold and elapsed-time weighting for its session average.
* `original_misses`, `fallback_attempts`, `split_fallbacks` and `unsplit_calls` distinguish missed targets, retries, rescues and unsplit calls. `queue_lead_us` sums queue lead across submissions. It does not measure time saved. A dash means unavailable, including dependency checks when diagnostics are disabled. The accepted and observed FG multipliers describe the presenter at the end of the interval. They can differ when a frame is bypassed or the backend reports results late. Check the presenter and split mode for unintended changes.
* Automatic changes require a matching version and revision stamp, one shared schema and no invalid interval records. Unknown builds, including `dev`, cannot establish comparability. An identical stamp cannot detect local edits. Keep a record of the exact binaries and settings.

For a pacing claim, look for a repeatable p99 reduction of at least 15%, fewer severe stalls and no median FPS regression beyond 2% in matched bands. Confirm zero ordering and dependency errors with diagnostics enabled. Check geometry, memory stability, frame generation and settings persistence separately during playtests.

## Repository checks

`cargo xtask impact --base HEAD` reports the largest Rust sources and changes under `crates/larp-shader/` and `shaders/replace/`. A cache impact of `FULL` flags a required reset for release planning. The command never clears the cache. `cargo xtask policy` enforces the Rust source size limit of less than 786,432 bytes. Release CI checks the staged runtime, its alias and SDL against the build inputs with `cargo xtask verify-stage`.

## Stall diagnostics

The release runtime logs `larp_stall_v1` for gaps over 100 ms. Set `LARP_LOG_STALL_MS` to a different threshold or zero to turn these events off. No diagnostic build or shader rebuild is needed. The first present establishes the time origin.

Each event identifies the frame, presenter and accepted and observed FG multipliers. The following microsecond fields partition `gap_us`.

| Field | Time covered |
|---|---|
| `before_us` | Work since the last completed frame through the proxy's pre-present hooks |
| `pacing_setup_us` | Local pacing and sync parameter selection |
| `present_us` | The swap-chain Present call, including any proxy work inside it |
| `after_us` | Flip draining, proxy completion and optional queue waits until the meter samples again |
| `generated_us` | The entire native generation call when it owns presentation. In this case the three swap-chain fields are zero. |

Pipeline wait counters include waits completed across all threads since the preceding meter sample. `make_peak_us` measures the longest synchronous local creation and `wait_peak_us` the longest wait on another maker. `pipeline_thread_us` sums thread time and can exceed wall time. Never add these to the gap. A wait crossing the sample boundary can appear in the next frame. Individual waits above the same threshold emit `larp_pipeline_wait_v1` with the requested frame, `local` flag and elapsed `us`.

Each wait also reports the pipeline `key` and `warmed`. A true `warmed` means an earlier pass released the object or passed over an existing blob. For a successful local creation, `from_blob` records whether the driver accepted the cached data. `blob_lookup_us` measures lookup and validation, and `driver_us` includes any rejected attempt. Both are part of the local wait. A thread waiting on another maker has no local creation timing.

The background driver scan records `priority_ms` and `pin_ms` separately. Compare the four-second pattern in frame gaps with these scan times. The log line marks completion on a worker. With `LARP_THROTTLE_D3D_BG=0` both scans and their scheduling changes are disabled. Keep the executable path, cache, save and graphics settings fixed when comparing warm runs.

Warm-up ranks graphics pipelines using slow waits from up to four earlier local `darlinglucia-play-*.log` files in the play log directory. It reads up to the last 2 MiB of each file on the catalog thread. Only `warmed=true` waits (`larp_pipeline_wait_v1`) or absences (`larp_pipeline_late_v1`) of at least 100 ms with matching catalog keys qualify. Each session contributes its largest wait per key, capped at five seconds, with the weight halved for each older session. The highest 256 keys can move ahead of bulk work. The startup message reports ranked and matched counts. Record the order of benchmark runs because prior sessions can change warm-up order.

The first bind can promote an existing job or request a released pipeline. If the queue is busy a later bind can try again. Actual draws take precedence and retain their configured wait policy. After startup, the progress thread can retry one previously used graphics pipeline per idle 250 ms tick. It checks again two seconds after a failed memory probe and keeps the remaining candidates available after the first 30 seconds. Speculative retries share the residency cap and require at least 2 GiB available RAM, 4 GiB commit headroom and space below the VRAM guard.

* `larp_prefetch_v1` reports changes over roughly ten seconds. `admitted` includes promoted binds and new bind jobs. `deferred` counts transient deferrals, which may recur for one pipeline. `pressure` counts released retries stopped by the worker's residency check. Each source's `ready` and `pending` counts distinguish a usable object at first draw from one still unavailable. A hit can occur in a later interval than its admission.
* `larp_pipeline_worker_v1` identifies in-world worker jobs above the stall threshold in queue or creation time. Correlate by `key` with `larp_pipeline_wait_v1`. `queue_us` starts at initial admission and includes time before promotion. `make_us` measures the worker's full creation path. On successful creation, `driver_us` and `blob_lookup_us` are components of that path. Waiters can overlap the same job. Compare wall-clock spans before drawing conclusions about individual stalls.

* `larp_pipeline_late_v1` marks a pipeline whose draws were left out because its frame had already stood still for `LARP_PIPELINE_FREEZE_MS`. `us` is the time from the first draw left out until it was made. Report these beside the longest gap: a shorter freeze bought with long absences is no gain. With the guard on, `larp_pipeline_wait_v1` can record a wait that ended before the pipeline was made. Compare with `LARP_PIPELINE_FREEZE_MS=0` on the same route.

For large `before_us`, check pipeline peaks and nearby wait events before attributing the gap to a driver call. For large `present_us`, correlate with GPU queue activity. A timing correlation alone cannot establish causality. In the session log confirm the selected upscaler from the context and successful feature creation. A launcher file check only establishes that a model was found.
