#!/usr/bin/env bash
set -euo pipefail

echo "==> Stopping and removing trackball-pad systemd user service..."
systemctl --user disable --now trackball-pad.service 2>/dev/null || true
rm -f "$HOME/.config/systemd/user/trackball-pad.service"
systemctl --user daemon-reload

echo "==> Removing binary and runtime files..."
rm -f "$HOME/.local/bin/trackball-pad"
rm -f "${XDG_RUNTIME_DIR:-/tmp}/trackball-pad.sock" "${XDG_RUNTIME_DIR:-/tmp}/trackball-pad.state"

if [[ -f /etc/udev/rules.d/70-trackball-pad.rules ]]; then
  echo "==> Removing udev rule..."
  sudo rm -f /etc/udev/rules.d/70-trackball-pad.rules
  sudo udevadm control --reload-rules
  sudo udevadm trigger --subsystem-match=input --action=change
fi

echo "Done. Your config at ~/.config/trackball-pad/config.toml was kept (delete it manually if desired)."
echo "To remove the Omarchy shell plugin itself, run: omarchy plugin remove h14h.trackball-pad"
