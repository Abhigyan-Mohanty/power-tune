#!/bin/bash
# ./install.sh          install, and retire gpu-settings and ThermalTune (asks for your password)
# ./install.sh remove   remove everything, including the permanent GPU temperature limit; then reboot
set -e
cd "$(dirname "$(readlink -f "$0")")"
BIN=target/release
if [ "$(id -u)" != 0 ]; then
  if [ "$1" != remove ]; then
    [ -x $BIN/power-tune ] && [ -x $BIN/power-tune-helper ] || { echo "Build it first: ~/.cargo/bin/cargo build --release"; exit 1; }
    [ -x ~/.local/bin/gpu-priority ] || { echo "~/.local/bin/gpu-priority is missing"; exit 1; }
  fi
  exec sudo GPU_PRIORITY="$HOME/.local/bin/gpu-priority" OLD_LINK="$HOME/.local/bin/gpu-settings" ./install.sh "$@"
fi
SLEEP=/usr/lib/systemd/system-sleep
if [ "$1" = remove ]; then
  systemctl disable power-tune.service || true
  rm -fv /etc/systemd/system/power-tune.service /usr/local/bin/power-tune /usr/local/sbin/power-tune-helper /usr/local/sbin/power-tune-gpu-priority \
    /etc/power-tune.conf /etc/modprobe.d/mx330-limit.conf /usr/local/sbin/mx330-set-limit $SLEEP/power-tune \
    /etc/systemd/system/nvidia-{suspend,hibernate,resume}.service.d/mx330-limit.conf \
    /usr/share/polkit-1/actions/local.power-tune.policy /usr/share/applications/power-tune.desktop
  systemctl daemon-reload
  echo "Removed. Reboot to get the firmware's own values back."; exit
fi

# the saved settings move over first, because the GPU limit hook reads them from the new file
[ -e /etc/power-tune.conf ] || [ ! -e /etc/gpu-settings.conf ] || install -v -m 644 /etc/gpu-settings.conf /etc/power-tune.conf
install -v -m 755 $BIN/power-tune /usr/local/bin/power-tune
install -v -m 755 $BIN/power-tune-helper /usr/local/sbin/power-tune-helper
install -v -m 755 "$GPU_PRIORITY" /usr/local/sbin/power-tune-gpu-priority
install -v -m 755 system/mx330-set-limit /usr/local/sbin/mx330-set-limit
install -v -m 644 system/mx330-limit.conf /etc/modprobe.d/mx330-limit.conf
for s in suspend hibernate; do install -v -D -m 644 system/mx330-suspend.conf /etc/systemd/system/nvidia-$s.service.d/mx330-limit.conf; done
install -v -D -m 644 system/mx330-resume.conf /etc/systemd/system/nvidia-resume.service.d/mx330-limit.conf
install -v -m 644 system/power-tune.service /etc/systemd/system/power-tune.service
install -v -D -m 755 system/sleep-hook $SLEEP/power-tune
install -v -m 644 system/local.power-tune.policy /usr/share/polkit-1/actions/local.power-tune.policy
install -v -m 644 system/power-tune.desktop /usr/share/applications/power-tune.desktop

# the two old programs would write the same limits; their source folders stay in backburner
systemctl disable gpu-settings.service thermaltune.service 2>/dev/null || true
if [ -e /etc/thermaltune/config.json ]; then mv -v /etc/thermaltune/config.json /etc/thermaltune-config.old.json; fi
rm -fv /etc/systemd/system/{gpu-settings,thermaltune}.service /usr/local/sbin/{gpu-settings-helper,thermaltune-helper} /usr/local/bin/thermaltune \
  /usr/share/polkit-1/actions/local.thermaltune.policy /usr/share/applications/thermaltune.desktop $SLEEP/thermaltune
[ ! -e /etc/gpu-settings.conf ] || mv -v /etc/gpu-settings.conf /etc/gpu-settings.conf.old
[ ! -L "$OLD_LINK" ] || rm -v "$OLD_LINK"
systemctl daemon-reload
systemctl enable --now power-tune.service
echo; echo "Installed. Open 'Power Tune' from the menu, or run: power-tune"
