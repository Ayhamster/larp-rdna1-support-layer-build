#!/usr/bin/env bash
# meshemu-corner.sh BIN_DIR: what pascal-gtx10's launcher runs before each launch (jeu/bin/meshemu-corner-maj.ps1):
# the "corner" conversion (the fast path: one DrawInstanced, no compute pass) of mesh pairs seen in earlier runs
# that have none yet. Writes only .cv11.* / .meta11 files in BIN_DIR/meshemu/cache. Errors never stop the launch.
. "$(dirname "$0")/../linux/env.sh"
me="$1/meshemu"; dump="$me/dump"; cache="$me/cache"; conv="$me/tools/meshemu-conv.exe"
[ -f "$conv" ] && [ -d "$dump" ] || { echo "meshemu corner: nothing to do (first run)"; exit 0; }
todo=()
for p in "$dump"/*.pair; do
    [ -e "$p" ] || continue
    full="$(basename "$p" .pair)"; ms="${full%%_*}"; ps="${full#*_}"
    [ "$ms" != "$full" ] && [[ "$ps" != *_* ]] || continue
    [ -f "$cache/$full.meta10" ] || continue
    [ -f "$cache/$full.cv11.dxil" ] || [ -f "$cache/$full.cv11.no" ] && continue
    [ -f "$dump/$ms.ms.dxil" ] && [ -f "$dump/$ps.ps.dxil" ] || continue
    todo+=("$full")
done
[ ${#todo[@]} -gt 0 ] || { echo "meshemu corner: nothing to do"; exit 0; }
tmp="$(mktemp -d "$LARP_WORK/meshemu-corner.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT
for full in "${todo[@]}"; do
    cp "$dump/${full%%_*}.ms.dxil" "$dump/${full#*_}.ps.dxil" "$tmp/"; : > "$tmp/$full.pair"
done
winpath() { echo "Z:${1//\//\\}"; }
[ -f "$me/wave-reads-all.txt" ] && export MESHEMU_WAVE_READS=all
out="$(WINEPREFIX="${WINEPREFIX:-$LARP_WORK/prefix}" WINEDEBUG=-all wine "$conv" corner "$(winpath "$tmp")" "$(winpath "$cache")" 2>&1 | tail -1)"
echo "meshemu corner: ${#todo[@]} pair(s): $out"
