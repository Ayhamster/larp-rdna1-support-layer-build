#!/usr/bin/env bash
# The GTX 1080 Ti (01:00.0) for larp on makwa.
#
# Since 2026-12-08 makwa no longer keeps the card for VFIO passthrough (vfio.conf,
# the NVIDIA blacklist and the initramfs vfio modules are gone), so it boots on nvidia.
# Device files stay root:nvgpu 0660 (nvidia-private.conf) so desktop apps don't open it;
# udev keeps it off seat0 and Hyprland is pinned to the AMD card (AQ_DRM_DEVICES).
# nvidia-drm loads modeset=1 fbdev=0 for PRIME render offload.
#
#   nvidia.sh up      bind 01:00.0 to nvidia (580xx), load the modules (also takes it from vfio-pci)
#   nvidia.sh down    unload them, clear the override (driver swaps)
#   nvidia.sh status
#   nvidia.sh run CMD...   run CMD as carl with group nvgpu (what run.sh --gpu nvidia uses)
set -euo pipefail
DEV=0000:01:00.0
S=/sys/bus/pci/devices/$DEV

drv() { basename "$(readlink -f "$S/driver" 2>/dev/null)" 2>/dev/null || echo none; }

case "${1:-status}" in
up)
    if [[ $(drv) == vfio-pci ]]; then
        echo "$DEV" | sudo -n tee "$S/driver/unbind" >/dev/null
    fi
    echo nvidia | sudo -n tee "$S/driver_override" >/dev/null
    sudo -n modprobe nvidia
    sudo -n modprobe nvidia_modeset
    sudo -n modprobe nvidia_uvm
    sudo -n modprobe nvidia_drm
    [[ $(drv) == nvidia ]] || echo "$DEV" | sudo -n tee /sys/bus/pci/drivers/nvidia/bind >/dev/null
    sudo -n nvidia-smi -pm 1 >/dev/null 2>&1 || true
    "$0" status
    ;;
down)
    sudo -n nvidia-smi -pm 0 >/dev/null 2>&1 || true
    for m in nvidia_drm nvidia_uvm nvidia_modeset nvidia; do
        lsmod | grep -q "^$m " && sudo -n rmmod "$m"
    done
    echo | sudo -n tee "$S/driver_override" >/dev/null
    "$0" status
    ;;
status)
    echo "01:00.0 driver: $(drv)"
    lsmod | grep -E '^nvidia' | awk '{print "  " $1}'
    ls -l /dev/nvidia* 2>/dev/null | awk '{print "  " $1, $3":"$4, $NF}'
    if [[ $(drv) == nvidia ]]; then
        sudo -n -g nvgpu nvidia-smi --query-gpu=name,driver_version,memory.used,memory.total,temperature.gpu,pstate --format=csv,noheader
    fi
    ;;
run)
    shift
    exec sudo -n -E -u carl -g nvgpu -- "$@"
    ;;
*) echo "usage: $0 up|down|status|run CMD..."; exit 2 ;;
esac
