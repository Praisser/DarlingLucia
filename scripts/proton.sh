#!/usr/bin/env bash
# Pinned GE-Proton launcher helper for Linux/CachyOS testing.
# Downloads GE-Proton11-16 once with SHA-512 verification and executes the target binary.
set -euo pipefail

here=$(dirname "$(realpath "$0")")
data=${XDG_DATA_HOME:-$HOME/.local/share}/darlinglucia
tools=$data/proton
release=GE-Proton11-16
build=$release-x86_64
proton=$tools/$build/proton
url=https://github.com/GloriousEggroll/proton-ge-custom/releases/download/$release/$build.tar.gz
sha512=ea6d7c8b0f9f1bda56d89887674491cdf23f197b23be6c559e932469c47216dd321ca2bc7d12d4f63bc985e2e9b390464749bbb421b7d30026fa4b8fda264822

mkdir -p "$tools" "$data/prefix"

exec 9>"$tools/.lock"
flock -s 9
if [[ ! -x $proton ]]; then
    flock -x 9
    if [[ ! -x $proton ]]; then
        download=$(mktemp -d "$tools/.download.XXXXXXXX")
        trap 'rm -rf "$download"' EXIT
        curl -fL --progress-bar -o "$download/$build.tar.gz" "$url"
        (cd "$download" && printf '%s  %s.tar.gz\n' "$sha512" "$build" | sha512sum -c -)
        tar -xzf "$download/$build.tar.gz" -C "$download"
        mv -T "$download/$build" "$tools/$build"
        rm -rf "$download"
        trap - EXIT
    fi
    flock -s 9
fi

export STEAM_COMPAT_DATA_PATH=$data/prefix
if [[ -z ${STEAM_COMPAT_CLIENT_INSTALL_PATH:-} ]]; then
    STEAM_COMPAT_CLIENT_INSTALL_PATH=$HOME/.local/share/Steam
    [[ -d $STEAM_COMPAT_CLIENT_INSTALL_PATH ]] || STEAM_COMPAT_CLIENT_INSTALL_PATH=$data
    export STEAM_COMPAT_CLIENT_INSTALL_PATH
fi

export VKD3D_DISABLE_EXTENSIONS=VK_EXT_descriptor_heap,VK_NV_memory_decompression${VKD3D_DISABLE_EXTENSIONS:+,$VKD3D_DISABLE_EXTENSIONS}
export __GL_SHADER_DISK_CACHE_SIZE=${__GL_SHADER_DISK_CACHE_SIZE:-68719476736}
export __GL_SHADER_DISK_CACHE_SKIP_CLEANUP=1
export MESA_SHADER_CACHE_MAX_SIZE=${MESA_SHADER_CACHE_MAX_SIZE:-64G}
export MALLOC_ARENA_MAX=${MALLOC_ARENA_MAX:-4}
export LARP_ANTILAG2=0

exec "$proton" run "$@"
