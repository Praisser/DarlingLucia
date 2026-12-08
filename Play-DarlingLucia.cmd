@echo off
setlocal EnableExtensions

set "ROOT=%~dp0"
set "BIN="
if exist "%ROOT%bin\DarlingLucia.exe" set "BIN=%ROOT%bin\DarlingLucia.exe"
if not defined BIN if exist "%ROOT%DarlingLucia.exe" set "BIN=%ROOT%DarlingLucia.exe"
if not defined BIN if exist "%ROOT%target\release\DarlingLucia.exe" set "BIN=%ROOT%target\release\DarlingLucia.exe"

if not defined BIN (
  echo [DarlingLucia] Could not find DarlingLucia.exe.
  echo Build it first with:
  echo   cargo build --release --locked --bin DarlingLucia --bin darlinglucia-launcher
  exit /b 1
)

rem Portable cache/data folders if present beside this script
if exist "%ROOT%cache" if not defined LARP_CACHE_DIR set "LARP_CACHE_DIR=%ROOT%cache"
if exist "%ROOT%data" if not defined LARP_DATA_DIR set "LARP_DATA_DIR=%ROOT%data"

rem Setup / utility subcommands
if /I "%~1"=="get-d3d12" (
  "%BIN%" get-d3d12
  exit /b %ERRORLEVEL%
)
if /I "%~1"=="get-dlss" (
  "%BIN%" get-dlss
  exit /b %ERRORLEVEL%
)
if /I "%~1"=="get-fsr" (
  "%BIN%" get-fsr
  exit /b %ERRORLEVEL%
)
if /I "%~1"=="zip-logs" (
  "%BIN%" zip-logs
  exit /b %ERRORLEVEL%
)
if /I "%~1"=="nv-profile" (
  shift
  "%BIN%" nv-profile %*
  exit /b %ERRORLEVEL%
)

set "MODE=play"
if /I "%~1"=="preload" (
  set "MODE=preload"
  shift
)

set "TITLE_PATH=%~1"
if not defined TITLE_PATH if defined LARP_GAME_DIR set "TITLE_PATH=%LARP_GAME_DIR%"
if not defined TITLE_PATH if defined VICTORY_GAME_DIR set "TITLE_PATH=%VICTORY_GAME_DIR%"
if not defined TITLE_PATH if exist "%ROOT%game-dir.txt" (
  set /p TITLE_PATH=<"%ROOT%game-dir.txt"
)

if not defined TITLE_PATH (
  echo [DarlingLucia] Usage:
  echo   Play-DarlingLucia.cmd "<title_dir_or_exe>"
  echo   Play-DarlingLucia.cmd preload "<title_dir_or_exe>"
  echo   Play-DarlingLucia.cmd get-d3d12
  echo   Play-DarlingLucia.cmd get-dlss
  echo   Play-DarlingLucia.cmd get-fsr
  echo   Play-DarlingLucia.cmd zip-logs
  echo.
  echo Or set LARP_GAME_DIR / create game-dir.txt containing your title directory path.
  exit /b 1
)

if not exist "%TITLE_PATH%" (
  echo [DarlingLucia] Path not found: "%TITLE_PATH%"
  exit /b 1
)

for %%I in ("%BIN%") do set "BIN_DIR=%%~dpI"
if not exist "%BIN_DIR%D3D12\D3D12Core.dll" (
  echo [DarlingLucia] Missing D3D12\D3D12Core.dll beside %BIN%.
  echo Run "Play-DarlingLucia.cmd get-d3d12" once to download the Agility SDK.
  exit /b 1
)

if not exist "%ROOT%logs" mkdir "%ROOT%logs"
set "LARP_GAME_DIR=%TITLE_PATH%"

if /I "%MODE%"=="preload" (
  "%BIN%" play --series-s --preload
  exit /b %ERRORLEVEL%
)

if not defined DARLINGLUCIA_PROFILE set "DARLINGLUCIA_PROFILE=series-s"
if /I "%DARLINGLUCIA_PROFILE%"=="series-x" (
  "%BIN%" play --fps 60
) else (
  "%BIN%" play --series-s --fps 60
)
exit /b %ERRORLEVEL%
