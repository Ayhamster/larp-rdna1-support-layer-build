#!/usr/bin/env bash
# Root half of larp-guard. Run once from a wheel account:  sudo bash install-root.sh
# 1. SDDM autologin for carl with Relogin=true: after a compositor crash, or after
#    the guard ends a safe-mode Hyprland, SDDM logs straight back in (no greeter).
# 2. polkit: carl may reboot without a password, even with no active session
#    (the guard's last resort when the display stays dead after a GPU reset).
set -euo pipefail
cat >/etc/sddm.conf.d/20-larp-autologin.conf <<'CONF'
[Autologin]
User=carl
Session=hyprland.desktop
Relogin=true
CONF
cat >/etc/polkit-1/rules.d/49-larp-guard-reboot.rules <<'RULES'
polkit.addRule(function(action, subject) {
    if (subject.user == "carl" &&
        (action.id == "org.freedesktop.login1.reboot" ||
         action.id == "org.freedesktop.login1.reboot-multiple-sessions" ||
         action.id == "org.freedesktop.login1.reboot-ignore-inhibit")) {
        return polkit.Result.YES;
    }
});
RULES
echo "installed: /etc/sddm.conf.d/20-larp-autologin.conf, /etc/polkit-1/rules.d/49-larp-guard-reboot.rules"
