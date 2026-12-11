#!/usr/bin/env bash
# Queues a `preload` bench job for each card (1080 Ti first, then the AMD card), so a later run
# finds every listed pipeline's blob on disk and starts in minutes. Run it after a build that
# changes the translator, a vkd3d-proton change, or an NVIDIA driver or Mesa update.
#   tools/bench/preload-all.sh [--profile diag] [--only nvidia|amd]
# The AMD card drives the display: its preload waits while RDR2 runs.
set -euo pipefail
cd "$(dirname "$0")/../.."
profile=diag only=""
while [ $# -gt 0 ]; do
    case "$1" in
        --profile) profile="$2"; shift ;;
        --only) only="$2"; shift ;;
        *) echo "unknown argument $1" >&2; exit 1 ;;
    esac
    shift
done
for gpu in nvidia amd; do
    [ -n "$only" ] && [ "$only" != "$gpu" ] && continue
    if [ "$gpu" = amd ]; then
        while pgrep -f 'RDR2\.exe' >/dev/null; do sleep 60; done
    fi
    tools/bench/bench.py enqueue preload --gpu "$gpu" --profile "$profile" | grep -oE '^job [0-9]+'
done
