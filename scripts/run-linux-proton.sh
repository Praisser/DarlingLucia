#!/usr/bin/env bash
# Launch DarlingLucia on Linux via Proton or umu-run.
#
# Usage:
#   ./scripts/run-linux-proton.sh --darlinglucia /path/to/DarlingLucia.exe --title /path/to/title [-- extra play args...]
#
# Environment overrides:
#   PROTON                  Path to Proton's `proton` executable (auto-detected if unset)
#   STEAM_COMPAT_DATA_PATH  Proton prefix directory (default: ~/.local/share/darlinglucia-proton)
#   STEAM_COMPAT_CLIENT_INSTALL_PATH  Steam root (default: ~/.local/share/Steam)

set -euo pipefail

EXE=""
TITLE=""
EXTRA_ARGS=()

while [[ $# -gt 0 ]]; do
  case "$1" in
    --darlinglucia)
      EXE="$2"
      shift 2
      ;;
    --title)
      TITLE="$2"
      shift 2
      ;;
    --)
      shift
      EXTRA_ARGS+=("$@")
      break
      ;;
    -h|--help)
      sed -n '2,12p' "$0"
      exit 0
      ;;
    *)
      EXTRA_ARGS+=("$1")
      shift
      ;;
  esac
done

if [[ -z "$EXE" || ! -f "$EXE" ]]; then
  echo "error: --darlinglucia must point to DarlingLucia.exe" >&2
  exit 1
fi

export STEAM_COMPAT_DATA_PATH="${STEAM_COMPAT_DATA_PATH:-$HOME/.local/share/darlinglucia-proton}"
export STEAM_COMPAT_CLIENT_INSTALL_PATH="${STEAM_COMPAT_CLIENT_INSTALL_PATH:-$HOME/.local/share/Steam}"
export SDL_HINT_JOYSTICK_ALLOW_BACKGROUND_EVENTS="${SDL_HINT_JOYSTICK_ALLOW_BACKGROUND_EVENTS:-1}"
mkdir -p "$STEAM_COMPAT_DATA_PATH"

CMD_ARGS=(play)
if [[ -n "$TITLE" ]]; then
  # Convert Linux absolute path to Wine Z: path
  ABS_TITLE="$(realpath "$TITLE")"
  WIN_TITLE="Z:${ABS_TITLE//\//\\}"
  CMD_ARGS+=(--title "$WIN_TITLE")
fi
CMD_ARGS+=("${EXTRA_ARGS[@]}")

if [[ -n "${PROTON:-}" && -x "$PROTON" ]]; then
  exec "$PROTON" run "$EXE" "${CMD_ARGS[@]}"
fi

if command -v umu-run >/dev/null 2>&1; then
  export WINEPREFIX="$STEAM_COMPAT_DATA_PATH/pfx"
  exec umu-run "$EXE" "${CMD_ARGS[@]}"
fi

for candidate in \
  "$STEAM_COMPAT_CLIENT_INSTALL_PATH/steamapps/common/Proton - Experimental/proton" \
  "$STEAM_COMPAT_CLIENT_INSTALL_PATH/steamapps/common/Proton 10.0/proton" \
  "$STEAM_COMPAT_CLIENT_INSTALL_PATH/steamapps/common/Proton 9.0/proton" \
  /usr/share/steam/compatibilitytools.d/*/proton \
  "$HOME/.local/share/Steam/compatibilitytools.d"/*/proton; do
  if [[ -x "$candidate" ]]; then
    exec "$candidate" run "$EXE" "${CMD_ARGS[@]}"
  fi
done

echo "error: could not find Proton or umu-run; set PROTON=/path/to/proton" >&2
exit 1
