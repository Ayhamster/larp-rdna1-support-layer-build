#!/usr/bin/env bash
# Installs the kermode controller from makwa's tree (run on kermode). Copies to
# local disk, so the units still load when makwa or the mount is down.
set -eu
SRC=${1:-$HOME/git/larp/src/tools/guard/kermode}
mkdir -p ~/.config/systemd/user ~/.local/bin ~/larp-control ~/git/larp
install -m 755 "$SRC/makwa-watch" "$SRC/larp-handoff" ~/.local/bin/
install -m 644 "$SRC"/*.service ~/.config/systemd/user/
systemctl --user daemon-reload
systemctl --user enable --now larp-sshfs.service makwa-watch.service claude-tmux.service
