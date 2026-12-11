#!/bin/bash
# Installs and (re)starts the bench daemon as a systemd user service with this session's display.
set -e
d="$HOME/.config/systemd/user"; mkdir -p "$d"
ln -sf "$(cd "$(dirname "$0")" && pwd)/larp-bench.service" "$d/larp-bench.service"
systemctl --user import-environment DISPLAY WAYLAND_DISPLAY XDG_RUNTIME_DIR DBUS_SESSION_BUS_ADDRESS XDG_SESSION_TYPE 2>/dev/null || true
systemctl --user daemon-reload
systemctl --user enable --now larp-bench.service
systemctl --user restart larp-bench.service
systemctl --user --no-pager status larp-bench.service | head -5
