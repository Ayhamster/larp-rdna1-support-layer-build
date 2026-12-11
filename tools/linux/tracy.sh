#!/usr/bin/env bash
# Tracy 0.14.1 for a `--tracy` run (build: tools/linux/build.sh tracy).
#   tracy.sh gui                 open the profiler (connect to 127.0.0.1:8086)
#   tracy.sh capture [seconds]   headless capture -> work/profiles/tracy-<stamp>.tracy
#   tracy.sh csv FILE.tracy      zone statistics as CSV (tracy-csvexport)
# Start the game with `run.sh --tracy`: it waits up to 30 s (LARP_TRACY_WAIT) for a profiler, so
# the start of the run is recorded. LARP_TRACY_FINE=1 adds the per-draw zones, LARP_CARD_TIMES=1 GPU rows.
set -euo pipefail
. "$(dirname "$0")/env.sh"
case "${1:-gui}" in
    gui) exec "$TRACY_PROFILER" -a 127.0.0.1 ;;
    capture)
        mkdir -p "$LARP_WORK/profiles"
        out="$LARP_WORK/profiles/tracy-$(date +%Y%m%d-%H%M%S).tracy"
        "$TRACY_CAPTURE" -a 127.0.0.1 -o "$out" -f ${2:+-s "$2"}
        echo "$out" ;;
    csv) "$TRACY_CSVEXPORT" "${2:?file}" ;;
    *) sed -n '2,8p' "$0"; exit 1 ;;
esac
