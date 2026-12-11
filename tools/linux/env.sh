# Shared paths and settings for the Linux tooling. Sourced by the other scripts.
#
# Layout (everything game-derived stays outside src/, which `.larp-root` guards):
#   $LARP_ROOT/src        this repository
#   $LARP_ROOT/release    the prebuilt Windows package larp.zip came with (runtime DLLs taken from it)
#   $LARP_ROOT/tools-src  third-party tools: dxc, vkd3d-proton, DXVK, Tracy 0.14.1 (built here)
#   $LARP_ROOT/work       runs: Wine prefix, bin-<profile>/, cache/, data/, logs/, profiles/, re/
#
# Override any of these in $LARP_ROOT/work/local.env (not versioned).

LARP_SRC="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
LARP_ROOT="${LARP_ROOT:-$(dirname "$LARP_SRC")}"
LARP_RELEASE="${LARP_RELEASE:-$LARP_ROOT/release}"
LARP_TOOLS="${LARP_TOOLS:-$LARP_ROOT/tools-src}"
LARP_WORK="${LARP_WORK:-$LARP_ROOT/work}"

# Shader compiler for build.rs (the Linux build of dxc; validation is built in).
export DXC="${DXC:-$LARP_TOOLS/dxc-linux/bin/dxc}"

# Wine: system wine with vkd3d-proton (d3d12, d3d12core) and DXVK (dxgi) in a private prefix.
WINE="${WINE:-wine}"
export WINEPREFIX="${WINEPREFIX:-$LARP_WORK/prefix}"
export WINEARCH=win64
# Stock vkd3d-proton, but on the 1080 Ti our build of it (vkd3d-proton-*-larp, branch larp-small-bar in
# tools-src/vkd3d-proton-src: VKD3D_CONFIG=small_bar_gpu_upload puts GPU upload heaps in the 256 MB BAR heap).
if [ "${LARP_GPU:-amd}" = nvidia ] && [ "${LARP_STOCK_VKD3D:-0}" != 1 ]; then
    VKD3D_DIR="${VKD3D_DIR:-$(ls -d "$LARP_TOOLS"/vkd3d-proton/*-larp/x64 2>/dev/null | tail -1 || true)}"
fi
VKD3D_DIR="${VKD3D_DIR:-$(ls -d "$LARP_TOOLS"/vkd3d-proton/*/x64 2>/dev/null | grep -v -- -larp | tail -1 || true)}"
DXVK_DIR="${DXVK_DIR:-$(ls -d "$LARP_TOOLS"/dxvk-*/x64 2>/dev/null | tail -1 || true)}"

# Tracy 0.14.1 (the protocol larp-tracy's client crate speaks).
TRACY_PROFILER="${TRACY_PROFILER:-$LARP_TOOLS/tracy/build/profiler/tracy-profiler}"
TRACY_CAPTURE="${TRACY_CAPTURE:-$LARP_TOOLS/tracy/build/capture/tracy-capture}"
TRACY_CSVEXPORT="${TRACY_CSVEXPORT:-$LARP_TOOLS/tracy/build/csvexport/tracy-csvexport}"

# Which GPU vkd3d-proton uses: nvidia (GTX 1080 Ti) or amd (RX 5700 XT, RADV).
LARP_GPU="${LARP_GPU:-amd}"

# RE host (IDA in docker `ida-pool`, Ghidra in docker `ghidra-mcp`).
# RE_HOST=dfo2 uses the clone there (same containers, its own paths and sizes).
RE_HOST="${RE_HOST:-dfo1}"
case "$RE_HOST" in
dfo2) _re_share=/home/carl/ida-share;  _re_gbin=/home/ssacc/agent-stack/binaries; _re_mem=150G; _re_cpu=44 ;;
*)    _re_share=/home/carl/ida-share;  _re_gbin=/disk3/agent-stack/binaries;      _re_mem=200G; _re_cpu=48 ;;
esac
RE_DIR="${RE_DIR:-$_re_share/larp}"   # path on RE_HOST, mounted into ida-pool at the same path
RE_GBIN_ROOT="${RE_GBIN_ROOT:-$_re_gbin}"   # host dir mounted read-only at /binaries in ghidra-mcp
RE_GHIDRA_MAXMEM="${RE_GHIDRA_MAXMEM:-$_re_mem}"
RE_GHIDRA_CPUS="${RE_GHIDRA_CPUS:-$_re_cpu}"
RE_IDA_CONTAINER="${RE_IDA_CONTAINER:-ida-pool}"
unset _re_share _re_gbin _re_mem _re_cpu

[ -f "$LARP_WORK/local.env" ] && . "$LARP_WORK/local.env"

larp_game_dir() {
    local f="$LARP_WORK/game-dir.txt"
    [ -n "${LARP_GAME_DIR:-}" ] && { echo "$LARP_GAME_DIR"; return; }
    [ -f "$f" ] || { echo "no $f: run tools/linux/configure.sh <game dir>" >&2; return 1; }
    head -1 "$f"
}

larp_title_exe() {
    local d; d="$(larp_game_dir)" || return 1
    echo "$d/game_scarlett_master.exe"
}
