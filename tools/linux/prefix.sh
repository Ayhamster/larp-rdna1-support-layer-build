#!/usr/bin/env bash
# Creates the Wine prefix (work/prefix) once and installs vkd3d-proton (d3d12, d3d12core) and DXVK (dxgi)
# into it; reinstalls when the tool folders change. Run.sh calls it on every launch (cheap when current).
#   tools/linux/prefix.sh [--force]
set -euo pipefail
. "$(dirname "$0")/env.sh"
stamp="$WINEPREFIX/.larp-dlls"
want="$VKD3D_DIR $DXVK_DIR"
if [ ! -f "$WINEPREFIX/system.reg" ]; then
    echo "creating $WINEPREFIX"
    WINEDLLOVERRIDES="mscoree,mshtml=" WINEDEBUG=-all "$WINE" wineboot -u >/dev/null 2>&1
fi
if [ "${1:-}" = --force ] || [ "$(cat "$stamp" 2>/dev/null)" != "$want" ]; then
    sys="$WINEPREFIX/drive_c/windows/system32"
    cp -f "$VKD3D_DIR"/d3d12.dll "$VKD3D_DIR"/d3d12core.dll "$sys/"
    cp -f "$DXVK_DIR"/dxgi.dll "$sys/"
    echo "$want" > "$stamp"
    echo "installed vkd3d-proton ($VKD3D_DIR) and DXVK dxgi ($DXVK_DIR) into $sys"
fi
