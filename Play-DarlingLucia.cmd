@echo off
setlocal EnableExtensions DisableDelayedExpansion

rem DarlingLucia (VIctory Native Performance Overhaul) — PortWatch Lab Launcher
rem Highest-FPS PortWatch setup: 4K output (3840x2160), 1440p internal (67% / Quality),
rem Ray Tracing OFF by default (override VICTORY_RT_RESOLVE=1 & VICTORY_ACTIVATE_RAYS=1 for RT ON),
rem NO frame generation of any kind, NO driver upscaling.
rem
rem Usage:
rem   Play-DarlingLucia.cmd shaders [DumpDir]   Pre-build shader cache before first launch (recommended)
rem   Play-DarlingLucia.cmd [DumpDir]           Launch game
rem   Play-DarlingLucia.cmd warm                Pre-warm recorded D3D12 pipelines (optional)

set "mode=run"
if /i "%~1"=="shaders" (
  set "mode=shaders"
  if not "%~2"=="" set "VICTORY_GAME_DIR=%~2"
) else if /i "%~1"=="warm" (
  set "mode=warm"
) else if not "%~1"=="" (
  set "VICTORY_GAME_DIR=%~1"
)

if not defined VICTORY_GAME_DIR set "VICTORY_GAME_DIR=%~dp0..\GTA6.Xbox.v1.0.2.1"
if /i not "%mode%"=="warm" (
  if not exist "%VICTORY_GAME_DIR%\game_scarlett_master.exe" (
    echo Set VICTORY_GAME_DIR to your Xbox Series dump folder containing game_scarlett_master.exe. 1>&2
    echo Example: set VICTORY_GAME_DIR=D:\Path\To\YourDump 1>&2
    echo      or: Play-DarlingLucia.cmd shaders "D:\Path\To\YourDump" 1>&2
    echo      or: Play-DarlingLucia.cmd "D:\Path\To\YourDump" 1>&2
    exit /b 2
  )
)

if defined VICTORY_RUNNER (
  set "runner=%VICTORY_RUNNER%"
) else (
  set "runner=%~dp0target\release\victory.exe"
  if not exist "%runner%" set "runner=%~dp0victory.exe"
)
if not exist "%runner%" (
  echo Binary not found. Build first with: 1>&2
  echo   cargo build --release --locked -p victory 1>&2
  exit /b 2
)

rem PortWatch Lab standard: 4K output, 1440p internal (67% / Quality), NO frame generation
set "VICTORY_CONSOLE=series-x"
set "VICTORY_DISPLAY_MODE=3840x2160"
set "VICTORY_FRAMEGEN=0"
set "VICTORY_FSR_FRAMEGEN=0"

rem Ray Tracing OFF by default for highest FPS (set both to 1 to test RT ON)
if not defined VICTORY_RT_RESOLVE set "VICTORY_RT_RESOLVE=0"
if not defined VICTORY_ACTIVATE_RAYS set "VICTORY_ACTIVATE_RAYS=0"

rem Optional NVIDIA DLSS Quality (67% = 1440p -> 4K, Preset K) when Streamline SDK path is provided
if defined VICTORY_STREAMLINE_DIR (
  set "VICTORY_DLSS=1"
  set "VICTORY_DLSS_MODE=quality"
  if not defined VICTORY_DLSS_PRESET set "VICTORY_DLSS_PRESET=k"
  if not defined VICTORY_STREAMLINE_PRESENT set "VICTORY_STREAMLINE_PRESENT=1"
)

if not defined VICTORY_CACHE_DIR set "VICTORY_CACHE_DIR=%LOCALAPPDATA%\VIctory\cache-darlinglucia"
if not defined VICTORY_LOG if not defined RUST_LOG set "VICTORY_LOG=warn"

rem Core scheduling, thin translation, relay & async submit
if not defined VICTORY_THIN set "VICTORY_THIN=1"
if not defined VICTORY_RELAY set "VICTORY_RELAY=2"
if not defined VICTORY_RELAY_COPY set "VICTORY_RELAY_COPY=1"
if not defined VICTORY_WIDE_BACK set "VICTORY_WIDE_BACK=1"
if not defined VICTORY_WIDE_SPIN set "VICTORY_WIDE_SPIN=0"
if not defined VICTORY_WIDE_FEWEST set "VICTORY_WIDE_FEWEST=16"
if not defined VICTORY_HELPER_PRIORITY set "VICTORY_HELPER_PRIORITY=1"
if not defined VICTORY_LATE_WAIT set "VICTORY_LATE_WAIT=3"
if not defined VICTORY_LATE_WAIT_LISTS set "VICTORY_LATE_WAIT_LISTS=512"
if not defined VICTORY_JOIN_PARTS set "VICTORY_JOIN_PARTS=16"
if not defined VICTORY_JOIN_LISTS set "VICTORY_JOIN_LISTS=128"
if not defined VICTORY_JOIN_COPIES set "VICTORY_JOIN_COPIES=1"
if not defined VICTORY_PLACED_ORDER set "VICTORY_PLACED_ORDER=1"
if not defined VICTORY_CARD_AWAKE set "VICTORY_CARD_AWAKE=1"
if not defined VICTORY_CARD_STEPS set "VICTORY_CARD_STEPS=2"
if not defined VICTORY_CARD_REHASH_RUNS set "VICTORY_CARD_REHASH_RUNS=1"
if not defined VICTORY_CARD_BUFFERS_MIN_KB set "VICTORY_CARD_BUFFERS_MIN_KB=64"
if not defined VICTORY_INDIRECT_WINDOW set "VICTORY_INDIRECT_WINDOW=1"
if not defined VICTORY_INDIRECT_BATCH set "VICTORY_INDIRECT_BATCH=2"
if not defined VICTORY_INDIRECT_MERGE set "VICTORY_INDIRECT_MERGE=0"
if not defined VICTORY_SUBMIT_SPLIT set "VICTORY_SUBMIT_SPLIT=0"

rem Verified CPU, GPU, tiled residency, descriptor sync, streaming & I/O optimizations
if not defined VICTORY_TILED set "VICTORY_TILED=1"
if not defined VICTORY_TILED_MB set "VICTORY_TILED_MB=2048"
if not defined VICTORY_TILED_ORDER set "VICTORY_TILED_ORDER=1"
if not defined VICTORY_TILED_FILLS set "VICTORY_TILED_FILLS=1"
if not defined VICTORY_CPU_SIDES set "VICTORY_CPU_SIDES=plain"
if not defined VICTORY_WC_NO_BACK set "VICTORY_WC_NO_BACK=1"
if not defined VICTORY_WC_NO_BACK_MIN_KB set "VICTORY_WC_NO_BACK_MIN_KB=1024"
if not defined VICTORY_WC_BAR set "VICTORY_WC_BAR=1"
if not defined VICTORY_WINDOWS_BAR_MB set "VICTORY_WINDOWS_BAR_MB=512"
if not defined VICTORY_SEND_BAR set "VICTORY_SEND_BAR=0"
if not defined VICTORY_STRIDES_BAR set "VICTORY_STRIDES_BAR=1"
if not defined VICTORY_SYNC_IN_PLACE set "VICTORY_SYNC_IN_PLACE=1"
if not defined VICTORY_SPANS_QUICK set "VICTORY_SPANS_QUICK=1"
if not defined VICTORY_SYNC_FINE set "VICTORY_SYNC_FINE=1"
if not defined VICTORY_VIEW_KNOWN set "VICTORY_VIEW_KNOWN=1"
if not defined VICTORY_ARM_SPAN set "VICTORY_ARM_SPAN=16"
if not defined VICTORY_GPU_BACK_MAX_KB set "VICTORY_GPU_BACK_MAX_KB=1024"
if not defined VICTORY_INDEX_HEAP_SPANS set "VICTORY_INDEX_HEAP_SPANS=1"
if not defined VICTORY_HEAP_WORKER set "VICTORY_HEAP_WORKER=1"
if not defined VICTORY_UPLOAD_AHEAD set "VICTORY_UPLOAD_AHEAD=1"
if not defined VICTORY_SHOW_AFTER set "VICTORY_SHOW_AFTER=1"
if not defined VICTORY_TEXTURE_NO_WAIT set "VICTORY_TEXTURE_NO_WAIT=1"
if not defined VICTORY_LEVELS_ON_DEMAND set "VICTORY_LEVELS_ON_DEMAND=0"
if not defined VICTORY_QUEUE_MARKS set "VICTORY_QUEUE_MARKS=1"
if not defined VICTORY_QUEUE_HOST_TEXTURES set "VICTORY_QUEUE_HOST_TEXTURES=0"
if not defined VICTORY_TABLED_REREAD set "VICTORY_TABLED_REREAD=1"
if not defined VICTORY_STORE_BESIDE set "VICTORY_STORE_BESIDE=1"
if not defined VICTORY_COPY_BESIDE set "VICTORY_COPY_BESIDE=1"
if not defined VICTORY_DSTORAGE_READERS set "VICTORY_DSTORAGE_READERS=2"
if not defined VICTORY_WATCH_GAP_KB set "VICTORY_WATCH_GAP_KB=8192"
if not defined VICTORY_SYNC_CAP set "VICTORY_SYNC_CAP=1"
if not defined VICTORY_SYNC_JOIN set "VICTORY_SYNC_JOIN=1"
if not defined VICTORY_SYNC_WORDS set "VICTORY_SYNC_WORDS=1"
if not defined VICTORY_SYNC_NULL_RUNS set "VICTORY_SYNC_NULL_RUNS=1"
if not defined VICTORY_SYNC_MAKE_CACHE set "VICTORY_SYNC_MAKE_CACHE=1"
if not defined VICTORY_TEXBACK_ASYNC set "VICTORY_TEXBACK_ASYNC=1"
if not defined VICTORY_UPLOAD_POOL set "VICTORY_UPLOAD_POOL=1"
if not defined VICTORY_READBACK_POOL set "VICTORY_READBACK_POOL=1"
if not defined VICTORY_SKIP_UNUSED_RT_PREP set "VICTORY_SKIP_UNUSED_RT_PREP=1"
if not defined VICTORY_FILE_BUFFERED set "VICTORY_FILE_BUFFERED=1"
if not defined VICTORY_FILE_READAHEAD set "VICTORY_FILE_READAHEAD=1"
if not defined VICTORY_MAP_THREADS set "VICTORY_MAP_THREADS=1"
if not defined VICTORY_MAP_GROUP set "VICTORY_MAP_GROUP=16"
if not defined VICTORY_DUE_INDEX set "VICTORY_DUE_INDEX=1"
if not defined VICTORY_QUEUE_BATCH set "VICTORY_QUEUE_BATCH=1"
if not defined VICTORY_RELAXED_CAST set "VICTORY_RELAXED_CAST=1"
if not defined VICTORY_RETIRE_SHARDS set "VICTORY_RETIRE_SHARDS=8"
if not defined VICTORY_PORT_CONSTANTS set "VICTORY_PORT_CONSTANTS=0"

rem Lighting, shader stability & view heap (shared with `shaders` pre-build so cache keys match)
if not defined VICTORY_VIEW_REMAP set "VICTORY_VIEW_REMAP=0"
if not defined VICTORY_WAVE_PAIRS set "VICTORY_WAVE_PAIRS=1"
if not defined VICTORY_WAVE_PAIRS_FIRST set "VICTORY_WAVE_PAIRS_FIRST=1"
if not defined VICTORY_SKIP_DEFRAG set "VICTORY_SKIP_DEFRAG=0"
if not defined VICTORY_SKIP_HEAT_HAZE set "VICTORY_SKIP_HEAT_HAZE=1"
if not defined VICTORY_AMBIENT set "VICTORY_AMBIENT=0.8"
if not defined VICTORY_AMBIENT_AIR set "VICTORY_AMBIENT_AIR=1.5"
if not defined VICTORY_AMBIENT_ONCE set "VICTORY_AMBIENT_ONCE=1"
if not defined VICTORY_AMBIENT_SPECULAR set "VICTORY_AMBIENT_SPECULAR=0.8,0.25"
if not defined VICTORY_LEAVE_OUT set "VICTORY_LEAVE_OUT=02384a60fda6f2d0,5dc3b25986622949,6f225b641c5b0708"

if /i "%mode%"=="shaders" (
  echo [DarlingLucia] Pre-building shader cache into %VICTORY_CACHE_DIR% ...
  "%runner%" shaders "%VICTORY_GAME_DIR%"
  exit /b %errorlevel%
)
if /i "%mode%"=="warm" (
  echo [DarlingLucia] Pre-warming recorded D3D12 pipelines in %VICTORY_CACHE_DIR% ...
  "%runner%" warm
  exit /b %errorlevel%
)

echo [DarlingLucia] 4K output (3840x2160) / 1440p internal (67%% Quality) ^| RT=%VICTORY_RT_RESOLVE% ^| FrameGen=0
"%runner%" run "%VICTORY_GAME_DIR%\game_scarlett_master.exe" --console %VICTORY_CONSOLE% --execute
exit /b %errorlevel%
