#!/usr/bin/env bash
# Launch DarlingLucia on Linux via Proton, GE-Proton, or umu-run.
#
# Usage:
#   ./scripts/run-linux-proton.sh --darlinglucia /path/to/DarlingLucia.exe --title /path/to/title [-- extra play args...]
#
# Environment overrides:
#   PROTON                            Path to Proton's `proton` executable (auto-detected if unset)
#   STEAM_COMPAT_DATA_PATH            Proton prefix directory (default: ~/.local/share/darlinglucia-proton)
#   STEAM_COMPAT_CLIENT_INSTALL_PATH  Steam root (default: ~/.local/share/Steam)
#   LARP_WINE_UPLOAD_HVV=1            Opt out of VKD3D_CONFIG=no_upload_hvv
#   LARP_RADV_BVH4=0                  Opt out of RADV_DEBUG=bvh4 on RDNA 4 with Mesa < 26.3.1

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
      sed -n '2,14p' "$0"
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

# Avoid vkd3d-proton upload heap stalls unless explicitly opted out.
if [[ "${LARP_WINE_UPLOAD_HVV:-0}" != "1" && -z "${VKD3D_CONFIG:-}" ]]; then
  export VKD3D_CONFIG="no_upload_hvv"
fi

# Enable NVAPI for NVIDIA DLSS / Reflex under Proton without overriding settings.ini.
if [[ -e /dev/nvidiactl ]]; then
  export PROTON_ENABLE_NVAPI="${PROTON_ENABLE_NVAPI:-1}"
  export DXVK_ENABLE_NVAPI="${DXVK_ENABLE_NVAPI:-1}"
fi

# On AMD RDNA 4 with Mesa < 26.3.1, enable RADV_DEBUG=bvh4 unless opted out.
if [[ "${LARP_RADV_BVH4:-1}" != "0" ]] && command -v vulkaninfo >/dev/null 2>&1; then
  VK_SUMMARY="$(vulkaninfo --summary 2>/dev/null || true)"
  if grep -qiE "Radeon RX 90|RDNA4|GFX12" <<<"$VK_SUMMARY"; then
    MESA_VER="$(grep -oE 'Mesa [0-9]+\.[0-9]+\.[0-9]+' <<<"$VK_SUMMARY" | head -n1 | awk '{print $2}' || true)"
    if [[ -n "$MESA_VER" ]] && [[ "$(printf '%s\n26.3.1\n' "$MESA_VER" | sort -V | head -n1)" != "26.3.1" ]]; then
      export RADV_DEBUG="${RADV_DEBUG:+${RADV_DEBUG},}bvh4"
    fi
  fi
fi

mkdir -p "$STEAM_COMPAT_DATA_PATH"

CMD_ARGS=(play)
if [[ -n "$TITLE" ]]; then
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
  "$HOME/.var/app/com.valvesoftware.Steam/.local/share/Steam/steamapps/common/Proton - Experimental/proton" \
  "$HOME/.var/app/com.valvesoftware.Steam/.local/share/Steam/steamapps/common/Proton 10.0/proton" \
  "$HOME/.var/app/com.valvesoftware.Steam/.local/share/Steam/steamapps/common/Proton 9.0/proton" \
  "$HOME/.var/app/com.valvesoftware.Steam/.local/share/Steam/compatibilitytools.d"/*/proton \
  /usr/share/steam/compatibilitytools.d/*/proton \
  "$HOME/.local/share/Steam/compatibilitytools.d"/*/proton; do
  if [[ -x "$candidate" ]]; then
    exec "$candidate" run "$EXE" "${CMD_ARGS[@]}"
  fi
done

echo "error: could not find Proton or umu-run; set PROTON=/path/to/proton" >&2
exit 1
