#!/usr/bin/env bash
# Names the game's folder (the one holding game_scarlett_master.exe) for the other scripts.
#   tools/linux/configure.sh /path/to/dump
set -euo pipefail
. "$(dirname "$0")/env.sh"
dir="$(realpath "${1:?usage: configure.sh <game dir>}")"
[ -f "$dir/game_scarlett_master.exe" ] || { echo "no game_scarlett_master.exe in $dir" >&2; exit 1; }
case "$dir/" in "$LARP_SRC"/*) echo "the dump must not live under $LARP_SRC (.larp-root)" >&2; exit 1 ;; esac
mkdir -p "$LARP_WORK"
echo "$dir" > "$LARP_WORK/game-dir.txt"
echo "game folder: $dir"
sha256sum "$dir/game_scarlett_master.exe" | tee "$LARP_WORK/title.sha256"
