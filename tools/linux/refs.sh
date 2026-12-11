#!/usr/bin/env bash
# Mirrors the reference repos in refs.txt into $LARP_ROOT/refs/<owner>__<repo> (full history, no LFS
# smudge), or fetches them when already there. Repos taken down later stay as we last saw them.
# Read-only references: nothing in them is built or run by these tools.
#   tools/linux/refs.sh [-j N]
set -uo pipefail
. "$(dirname "$0")/env.sh"
jobs="${2:-8}"
dest="$LARP_ROOT/refs"; mkdir -p "$dest"
export GIT_LFS_SKIP_SMUDGE=1 GIT_TERMINAL_PROMPT=0 dest
grep -E '^https://' "$(dirname "$0")/refs.txt" | xargs -P "$jobs" -I{} bash -c '
    url={}; name=$(echo "$url" | sed -E "s#https://github.com/##; s#/#__#")
    if [ -d "$dest/$name/.git" ]; then
        git -C "$dest/$name" fetch -q --all --tags 2>/dev/null && echo "updated $name" || echo "GONE?   $name (kept local copy)"
    else
        git clone -q --no-single-branch "$url" "$dest/$name" 2>/dev/null && echo "cloned  $name" || { rm -rf "$dest/$name"; echo "MISSING $name"; }
    fi'
date -Is > "$dest/.last-sync"
