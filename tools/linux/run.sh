#!/usr/bin/env bash
# Runs the title under Wine + vkd3d-proton: the Linux counterpart of release/bin/launch.ps1.
#
#   tools/linux/run.sh [options] [-- title args...]
#     --profile P        which staged build: release (default), diag, tracy, dev, or ship (release/bin as packed)
#     --series-s         the title sees a Series S (default Series X)
#     --intro            keep the intro video (otherwise -skipToIIS)
#     --frame-rate N     30 | 40 | 60 (default 60)
#     --stream-budget MB lower the title's streaming budget
#     --gpu nvidia|amd   which card vkd3d-proton uses (default $LARP_GPU); RT is off (LARP_HOST_RT=0) unless asked
#     --no-execute       map and bind only (larp run without --execute)
#     --tracy            Tracy build (implies --profile tracy) and wait up to 30 s for the profiler
#     --perf             sample with `perf record` (needs perf_event_paranoid <= 1); see profile.sh
#     --samply           sample with samply (Firefox Profiler UI)
#     --gdb              start under winedbg's gdb server (attach with the printed command)
#     --larp-cmd CMD     larp sub-command other than `run` (e.g. translate, census); args after --
# Extra LARP_* variables in the environment are passed through (e.g. LARP_LOG=debug LARP_GPU_TIMING=1).
set -euo pipefail
. "$(dirname "$0")/env.sh"

orig_args=("$@")
profile=release series=x intro=0 rate=60 budget="" execute=1 tracy=0 sampler="" gdb=0 cmd=run
while [ $# -gt 0 ]; do
    case "$1" in
        --profile) profile="$2"; shift ;;
        --series-s) series=s ;;
        --intro) intro=1 ;;
        --frame-rate) rate="$2"; shift ;;
        --stream-budget) budget="$2"; shift ;;
        --gpu) LARP_GPU="$2"; shift ;;
        --no-execute) execute=0 ;;
        --tracy) tracy=1; profile=tracy ;;
        --perf) sampler=perf ;;
        --samply) sampler=samply ;;
        --gdb) gdb=1 ;;
        --larp-cmd) cmd="$2"; shift ;;
        --) shift; break ;;
        -h|--help) sed -n '2,20p' "$0"; exit 0 ;;
        *) echo "unknown option $1" >&2; exit 1 ;;
    esac
    shift
done

if [ "$profile" = ship ]; then bin="$LARP_RELEASE/bin"; else bin="$LARP_WORK/bin-$profile"; fi
# The program: larp.exe; or vesper.exe (another runtime, same `run <title> --execute -- ...` command line)
# in a folder that has no larp.exe.
exe=larp.exe
[ -f "$bin/larp.exe" ] || [ ! -f "$bin/vesper.exe" ] || exe=vesper.exe
[ -f "$bin/$exe" ] || { echo "no $bin/larp.exe: run tools/linux/build.sh $profile" >&2; exit 1; }
LARP_GPU="$LARP_GPU" "$(dirname "$0")/prefix.sh" >/dev/null

winpath() { echo "Z:${1//\//\\}"; }
mkdir -p "$LARP_WORK"/{cache,data,logs,profiles}

# Only the switches set here or exported by the caller.
export LARP_CACHE_DIR="${LARP_CACHE_DIR:-$(winpath "$LARP_WORK/cache")}"
# LARP_DATA_DIR (a Windows path) may be given: another settings.ini (and saves) for a comparison run.
export LARP_DATA_DIR="${LARP_DATA_DIR:-$(winpath "$LARP_WORK/data")}"
export LARP_FRAME_RATE="$rate"
export LARP_DLSS_PATH="$(winpath "$bin/dlss")"
export LARP_FSR_PATH="$(winpath "$bin/fsr")"
[ "$tracy" = 1 ] && export LARP_TRACY_WAIT="${LARP_TRACY_WAIT:-30}"

# Wine / vkd3d-proton / DXVK.
export WINEDLLOVERRIDES="d3d12,d3d12core,dxgi=n,b;${WINEDLLOVERRIDES:-}"
export WINEDEBUG="${WINEDEBUG:--all}"
# Ray tracing off by default on both cards (neither has usable RT); LARP_HOST_RT=1 to allow it.
export LARP_HOST_RT="${LARP_HOST_RT:-0}"
# Neither card has DXR: upstream stops on such a GPU unless this is set (host RT stays off, its work dropped).
export LARP_ALLOW_NO_RT="${LARP_ALLOW_NO_RT:-1}"
# Frame snapshots (Vulkan screenshot layer: the game's own swapchain only, never the desktop). On for bench runs
# (they set LARP_INPUT_CONTROL), off for play unless LARP_SNAPSHOTS=1. snapshots.py turns them into JPEGs.
if [ "${LARP_SNAPSHOTS:-$([ -n "${LARP_INPUT_CONTROL:-}" ] && [ -z "${LARP_PRELOAD:-}" ] && echo 1 || echo 0)}" = 1 ] \
   && [ -f /usr/share/vulkan/explicit_layer.d/VkLayer_screenshot.json ]; then
    snapdir="$LARP_WORK/snapshots/$(date +%m%d-%H%M%S)-$LARP_GPU"; mkdir -p "$snapdir"
    export VK_INSTANCE_LAYERS="${VK_INSTANCE_LAYERS:+$VK_INSTANCE_LAYERS:}VK_LAYER_LUNARG_screenshot"
    export VK_SCREENSHOT_DIR="$snapdir" VK_SCREENSHOT_FRAMES="${LARP_SNAPSHOT_FRAMES:-600-80-150}"
    echo "# snapshots=$snapdir frames=$VK_SCREENSHOT_FRAMES"
fi
export VKD3D_DEBUG="${VKD3D_DEBUG:-warn}" DXVK_LOG_LEVEL="${DXVK_LOG_LEVEL:-warn}"
case "$LARP_GPU" in
    nvidia) # The 1080 Ti boots on nvidia (tools/linux/nvidia.sh up if it was unloaded); its device files are root:nvgpu 0660,
            # so the game (only) runs with that group, not the desktop.
            # After a boot the driver makes /dev/nvidia0 only on first use (nvidia-modprobe); make it if the module is loaded.
            if [ ! -e /dev/nvidia0 ] && [ -d /sys/module/nvidia ]; then sudo -n nvidia-modprobe -c 0 -u >/dev/null 2>&1 || sudo -n nvidia-smi -L >/dev/null 2>&1; fi
            if [ ! -e /dev/nvidia0 ]; then echo "1080 Ti not bound to nvidia: tools/linux/nvidia.sh up" >&2; exit 1; fi
            if ! id -nG | tr " " "\n" | grep -qx nvgpu && [ -z "${LARP_NVGPU_REEXEC:-}" ]; then
                exec sudo -n -E -u "$USER" -g nvgpu -- env PATH="$PATH" LARP_NVGPU_REEXEC=1 "$0" "${orig_args[@]}"
            fi
            export VKD3D_FILTER_DEVICE_NAME="GTX 1080" DXVK_FILTER_DEVICE_NAME="GTX 1080"
            # PRIME render offload: rendered on the 1080 Ti, shown by the AMD card that drives the desktop.
            export __NV_PRIME_RENDER_OFFLOAD=1 __VK_LAYER_NV_optimus=NVIDIA_only
            export __GL_SHADER_DISK_CACHE_SKIP_CLEANUP=1
            # No resizable BAR: GPU upload heaps (larp's list scratch) in the 256 MB BAR heap (our vkd3d-proton
            # build, env.sh); LARP_SMALL_BAR_UPLOAD=0 leaves them out (stock behaviour: scratch in PC memory).
            if [ "${LARP_SMALL_BAR_UPLOAD:-1}" = 1 ]; then
                export VKD3D_CONFIG="${VKD3D_CONFIG:+$VKD3D_CONFIG,}small_bar_gpu_upload"
            fi ;;
    amd)    export VKD3D_FILTER_DEVICE_NAME="RX 5700" DXVK_FILTER_DEVICE_NAME="RX 5700"
            # Our RADV (tools-src/mesa-larp, patch beside its source): fragment barycentrics on RDNA1 in the
            # hardware's own vertex order, which the translator assumes. LARP_SYSTEM_MESA=1 for the system's.
            # LARP_MESA_ICD: another of our RADV builds (e.g. mesa-larp-mesh: native mesh shaders on RDNA1).
            icd="${LARP_MESA_ICD:-$LARP_TOOLS/mesa-larp/share/vulkan/icd.d/radeon_icd.x86_64.json}"
            [ "${LARP_SYSTEM_MESA:-0}" != 1 ] && [ -f "$icd" ] && export VK_DRIVER_FILES="$icd"
            # With radv-cu-mode.patch (VIctory-Linux a12fbb6): compute that syncs storage at a workgroup barrier
            # runs in CU mode, so the face network reads no stale values (slack jaws). The driver cache must match.
            export RADV_VICTORY_CU_MODE="${RADV_VICTORY_CU_MODE:-1}"
            ;;   # RDNA1 has no RT hardware; radv_emulate_rt=true would emulate it (slow)
    *) echo "--gpu nvidia|amd" >&2; exit 1 ;;
esac
# The driver's own shader cache, per card, beside larp's (which is per card already: blobs-<device/driver/build>).
# Sized for the title's ~85,000 pipelines: Mesa's default (1 GB) would evict mid-run and a baseline would compile.
drvcache="$LARP_WORK/cache/driver-$LARP_GPU"; mkdir -p "$drvcache"
export MESA_SHADER_CACHE_DIR="${MESA_SHADER_CACHE_DIR:-$drvcache}" MESA_SHADER_CACHE_MAX_SIZE="${MESA_SHADER_CACHE_MAX_SIZE:-32G}"
export __GL_SHADER_DISK_CACHE_PATH="${__GL_SHADER_DISK_CACHE_PATH:-$drvcache}" __GL_SHADER_DISK_CACHE_SIZE="${__GL_SHADER_DISK_CACHE_SIZE:-34359738368}"

if [ -n "$sampler" ] && [ "$(cat /proc/sys/kernel/perf_event_paranoid)" -gt 1 ]; then
    echo "$sampler needs kernel.perf_event_paranoid <= 1 (now $(cat /proc/sys/kernel/perf_event_paranoid));" >&2
    echo "this kernel refuses even user-space sampling above that. See tools/linux/README.md (Profiling)." >&2
    exit 1
fi

args=()
if [ "$cmd" = run ]; then
    title="$(larp_title_exe)"
    args=(run "$(winpath "$title")")
    [ "$execute" = 1 ] && args+=(--execute)
    [ "$series" = s ] && args+=(--console series-s)
    [ -n "$budget" ] && args+=(--stream-budget "$budget")
    args+=(--)
    [ "$intro" = 0 ] && args+=(-skipToIIS)
    args+=("$@")
else
    args=("$cmd" "$@")
fi

stamp="$(date +%Y%m%d-%H%M%S)"
log="$LARP_WORK/logs/play-$stamp.log"
if [ "$exe" = vesper.exe ]; then
    # Vesper's own folders (never larp's), and a CSV of every frame.
    mkdir -p "$LARP_WORK/vesper/cache" "$LARP_WORK/vesper/data"
    export VESPER_GAME_DIR="${VESPER_GAME_DIR:-$(winpath "$(dirname "$(larp_title_exe)")")}"
    export VESPER_CACHE_DIR="${VESPER_CACHE_DIR:-$(winpath "$LARP_WORK/vesper/cache")}"
    export VESPER_DATA_DIR="${VESPER_DATA_DIR:-$(winpath "$LARP_WORK/vesper/data")}"
    export VESPER_FRAME_CSV="${VESPER_FRAME_CSV:-$(winpath "$LARP_WORK/logs/vesper-frames-$stamp.csv")}"
fi
ln -sfn "$(basename "$log")" "$LARP_WORK/logs/play.log"
{
    echo "# $(date -Is) profile=$profile gpu=$LARP_GPU build=$(cat "$bin/BUILD.txt" 2>/dev/null || echo ?)"
    echo "# $exe ${args[*]}"
    env | grep -E "^(LARP_|VESPER_|VKD3D_|DXVK_|RADV_|MESA_|__GL_|VK_|WINE)" | sort | sed 's/^/# /'
} > "$log"
echo "log: $log"

cd "$LARP_WORK"
launch=("$WINE" "$bin/$exe" "${args[@]}")
if [ "$gdb" = 1 ]; then
    echo "gdb server: attach with  gdb -ex 'target extended-remote :2345'  (or tools/linux/attach.sh)"
    launch=(winedbg --gdb --port 2345 --no-start "$bin/$exe" "${args[@]}")
fi
code=0
case "$sampler" in
    perf)
        out="$LARP_WORK/profiles/perf-$stamp.data"
        echo "perf: $out"
        perf record -F "${PERF_FREQ:-999}" -g -o "$out" -- "${launch[@]}" >> "$log" 2>&1 || code=$? ;;
    samply)
        out="$LARP_WORK/profiles/samply-$stamp.json.gz"
        echo "samply: $out"
        samply record --save-only -o "$out" -- "${launch[@]}" >> "$log" 2>&1 || code=$? ;;
    *)
        "${launch[@]}" >> "$log" 2>&1 || code=$? ;;
esac
echo "exit $code (log $log)"
exit $code
