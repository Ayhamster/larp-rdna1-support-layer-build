#!/usr/bin/env bash
# Reverse-engineering on the RE host (RE_HOST: dfo1, or dfo2): IDA Pro + Hex-Rays (docker `ida-pool`, idalib) and Ghidra
# (docker `ghidra-mcp`, analyzeHeadless). One folder per title build, named by the first 12 hex digits
# of the executable's SHA-256, so two dumps never mix:  dfo1:$RE_DIR/<id>/  (IDA)  and
# /disk3/agent-stack/binaries/larp-<id>/ -> Ghidra project /projects/larp (program larp-<id>).
#
#   re.sh push [image...]        copy the title exe (default) or other images of the dump to dfo1
#   re.sh ida-analyse [image]    full IDA auto-analysis -> <image>.i64 + <image>.functions.tsv (hours for a big exe; detached)
#   re.sh ghidra-import [image]  Ghidra headless import + analysis (detached)
#   re.sh status                 progress of both
#   re.sh start [N] | stop       Hex-Rays decompile daemon pool (N workers, default 8); RE_WORKER_BASE/RE_WORKERS_TOTAL split one sweep over hosts
#   re.sh decomp RVA|0xEA...     decompile (cached); prints the local copy's path
#   re.sh pull                   *.functions.tsv/*.segments.tsv (+ decomp cache) -> work/re/<id>/
# Addresses: a value below the image base is taken as an RVA.
set -euo pipefail
. "$(dirname "$0")/env.sh"

# RE_BIN=/path/to/binary works on another target (e.g. the NVIDIA RM blob) instead of the title.
if [ -n "${RE_BIN:-}" ]; then
    title="$RE_BIN"; id="$(sha256sum "$title" | cut -c1-12)"; base0=0
else
    title="$(larp_title_exe)"; base0=0x140000000
    id="$(cut -c1-12 "$LARP_WORK/title.sha256" 2>/dev/null || sha256sum "$title" | cut -c1-12)"
fi
R="$RE_DIR/$id"                         # on RE_HOST, same path inside ida-pool
L="$LARP_WORK/re/$id"                   # local copy
GBIN="$RE_GBIN_ROOT/larp-$id"
here="$(cd "$(dirname "$0")/../re" && pwd)"

rsh() { ssh -o BatchMode=yes "$RE_HOST" bash -s 2>&1 <<<"$1" | grep -v -E 'post-quantum|store now|be upgraded|pq.html' || true; }
img() { echo "${1:-$(basename "$title")}"; }
running() { rsh "docker exec $RE_IDA_CONTAINER pgrep -f '[i]da_daemon.py.*$R' >/dev/null && echo yes" | grep -q yes; }

case "${1:-}" in
push)
    shift
    files=("$@"); [ ${#files[@]} -eq 0 ] && files=("$title")
    rsh "mkdir -p $R/inputs/names $R/queue $R/decomp $GBIN && chmod 777 $R/queue"
    for f in "${files[@]}"; do
        [ -f "$f" ] || f="$(larp_game_dir)/$f"
        rsync -a --info=progress2 "$f" "$RE_HOST:$R/"
        rsh "cp -f $R/$(basename "$f") $GBIN/"
    done
    rsync -a "$here"/ida_*.py "$RE_HOST:$R/"
    echo "pushed to $RE_HOST:$R" ;;
ida-analyse)
    i="$(img "${2:-}")"
    rsync -a "$here"/ida_*.py "$RE_HOST:$R/"
    rsh "docker exec -d $RE_IDA_CONTAINER sh -c 'cd $R && python3 $R/ida_analyse.py $R/$i > $R/analyse-$i.log 2>&1'"
    echo "IDA analysis started; log $RE_HOST:$R/analyse-$i.log (re.sh status)" ;;
ghidra-import)
    i="$(img "${2:-}")"
    # Heap and threads per RE host (env.sh); GoT's run on dfo1 died of heap at the default.
    # /projects belongs to uid 1004, not the container's default user; the project folder must exist.
    rsh "docker exec -u 1004 ghidra-mcp mkdir -p /projects/larp
         docker exec -d -u 1004:1004 -e HOME=/tmp -e MAXMEM=$RE_GHIDRA_MAXMEM ghidra-mcp sh -c '/opt/ghidra/support/analyzeHeadless /projects/larp larp \
        -import /binaries/larp-$id/$i -overwrite -max-cpu $RE_GHIDRA_CPUS > /projects/larp-import-$id-$i.log 2>&1'"
    echo "Ghidra import started; log in ghidra-mcp:/projects/larp-import-$id-$i.log (re.sh status)" ;;
status)
    rsh "ls -la $R 2>/dev/null | grep -E '\\.(i64|exe|dll|tsv|log)\$'
         for f in $R/analyse-*.log; do [ -e \"\$f\" ] && { echo \"== \$f\"; tail -3 \"\$f\"; }; done
         docker exec -u 1004 ghidra-mcp sh -c 'for f in /projects/larp-import-$id-*.log; do [ -e \"\$f\" ] && { echo \"== \$f\"; tail -3 \"\$f\"; }; done' 2>/dev/null
         echo \"decomp cached: \$(ls $R/decomp 2>/dev/null | wc -l)  queued: \$(ls $R/queue/*.req 2>/dev/null | wc -l)\"
         docker exec $RE_IDA_CONTAINER pgrep -fc '[i]da_daemon.py.*$R' 2>/dev/null | sed 's/^/daemon workers: /'" ;;
start)
    # Across hosts: RE_WORKER_BASE=k RE_WORKERS_TOTAL=T runs workers k..k+N-1 of T, so two hosts split one sweep.
    n="${2:-8}" i="$(img "${3:-}")" wb="${RE_WORKER_BASE:-0}" wt="${RE_WORKERS_TOTAL:-${2:-8}}"
    rsync -a "$here"/ida_*.py "$RE_HOST:$R/"
    rsh "for w in $R/queue/*.work*; do [ -e \"\$w\" ] && mv \"\$w\" \"\${w%.work*}.req\"; done
         for ((k = $wb; k < $wb + $n; k++)); do
           docker exec $RE_IDA_CONTAINER sh -c \"mkdir -p $R/w\$k && { [ $R/w\$k/$i.i64 -nt $R/$i.i64 ] || cp $R/$i.i64 $R/w\$k/; }\"
           docker exec -d -e IDA_ROOT=$R -e IDA_IMAGE=$i -e SWEEP_MAX=\${SWEEP_MAX:-40000} $RE_IDA_CONTAINER \
             sh -c \"python3 $R/ida_daemon.py --names --worker \$k --workers $wt >> $R/daemon.log 2>&1\"
         done; echo \"$n workers started, $wb..$((wb + n - 1)) of $wt\"" ;;
stop)
    rsh "docker exec $RE_IDA_CONTAINER pkill -f '[i]da_daemon.py.*' -e IDA_ROOT=$R 2>/dev/null; \
         docker exec $RE_IDA_CONTAINER sh -c 'for p in \$(pgrep -f [i]da_daemon.py); do grep -qz IDA_ROOT=$R /proc/\$p/environ && kill \$p; done; true'" ;;
decomp)
    shift
    base=$(awk '/^# imagebase/{print $3}' "$L/$(basename "$title").functions.tsv" 2>/dev/null || echo $base0)
    eas=(); for a in "$@"; do v=$((a)); [ "$v" -lt $((base)) ] && v=$((v + base)); eas+=("$(printf '0x%x' "$v")"); done
    running || "$0" start >&2
    rid="$(date +%s%N)-$$"
    rsh "printf '%s\n' ${eas[*]} > $R/queue/$rid.tmp && mv $R/queue/$rid.tmp $R/queue/$rid.req
         t=0; while [ ! -e $R/queue/$rid.done ] && [ \$t -lt \${IDA_WAIT:-1800} ]; do sleep 1; t=\$((t+1)); done; rm -f $R/queue/$rid.done"
    mkdir -p "$L/decomp"
    for e in "${eas[@]}"; do
        rsync -aL "$RE_HOST:$R/decomp/$e.c" "$L/decomp/" 2>/dev/null && echo "$L/decomp/$e.c" || echo "$e: not decompiled (yet)"
    done ;;
pull)
    mkdir -p "$L"
    rsync -a --include='*.tsv' --include='decomp/***' --exclude='*' "$RE_HOST:$R/" "$L/"
    ls -la "$L" ;;
*) sed -n '2,15p' "$0"; exit 1 ;;
esac
