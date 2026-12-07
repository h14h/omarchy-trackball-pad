#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
BIN_DIR="$HOME/.local/bin"
SERVICE_DIR="$HOME/.config/systemd/user"
UDEV_RULE="/etc/udev/rules.d/70-trackball-pad.rules"

echo "==> Building trackball-pad daemon (zero external crates)..."
if ! command -v cargo >/dev/null 2>&1; then
  echo "Error: Rust toolchain (cargo) is required to build the daemon." >&2
  echo "Install with: omarchy pkg add rust" >&2
  exit 1
fi

(cd "$SCRIPT_DIR/daemon" && cargo build --release)

echo "==> Installing binary to $BIN_DIR/trackball-pad..."
mkdir -p "$BIN_DIR"
systemctl --user stop trackball-pad.service 2>/dev/null || true
install -m 0755 "$SCRIPT_DIR/daemon/target/release/trackball-pad" "$BIN_DIR/trackball-pad"

echo "==> Installing udev rule ($UDEV_RULE) for non-root touchpad access..."
sudo tee "$UDEV_RULE" >/dev/null <<'EOF'
# Grant active-seat user access solely to multitouch touchpads for trackball-pad
SUBSYSTEM=="input", KERNEL=="event*", ENV{ID_INPUT_TOUCHPAD}=="1", TAG+="uaccess"
EOF
sudo udevadm control --reload-rules
sudo udevadm trigger --subsystem-match=input --action=change

echo "==> Installing systemd user service (standby until toggled)..."
mkdir -p "$SERVICE_DIR"
cat > "$SERVICE_DIR/trackball-pad.service" <<'EOF'
[Unit]
Description=Trackball-Pad inertial touchpad daemon (standby until toggled)
After=graphical-session.target

[Service]
Type=simple
ExecStart=%h/.local/bin/trackball-pad daemon
Restart=on-failure
RestartSec=2

[Install]
WantedBy=graphical-session.target
EOF

systemctl --user daemon-reload
systemctl --user enable --now trackball-pad.service

echo "==> Verifying hardware access..."
"$BIN_DIR/trackball-pad" probe

echo ""
echo "Done! Add the widget to your bar with:"
echo "  omarchy bar put h14h.trackball-pad --section right"
echo ""
echo "Optional Hyprland keybind (~/.config/hypr/bindings.lua):"
echo '  o.rebind("ALT + SPACE", "Toggle trackball mode", os.getenv("HOME") .. "/.local/bin/trackball-pad toggle")'
echo ""
echo "Optional flat accel profile (~/.config/hypr/input.lua):"
echo '  hl.device({ name = "trackball-pad-virtual-mouse", accel_profile = "flat", sensitivity = 0 })'
