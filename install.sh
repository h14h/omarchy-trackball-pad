#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
BIN_DIR="$HOME/.local/bin"
BIN_PATH="$BIN_DIR/trackball-pad"
SERVICE_DIR="$HOME/.config/systemd/user"
SERVICE_PATH="$SERVICE_DIR/trackball-pad.service"
STATE_DIR="${XDG_STATE_HOME:-$HOME/.local/state}/h14h.trackball-pad"
MANIFEST_PATH="$STATE_DIR/install-manifest.env"
UDEV_RULE="/etc/udev/rules.d/70-trackball-pad.rules"

sha256_file() {
  sha256sum -- "$1" | awk '{print $1}'
}

read_manifest_var() {
  local key="$1"
  if [[ -f "$MANIFEST_PATH" && ! -L "$MANIFEST_PATH" ]]; then
    awk -F'=' -v k="$key" '$1 == k {print $2; exit}' "$MANIFEST_PATH"
  fi
}

# Refuse to overwrite unrelated files or files edited/replaced after installation.
# Only allows: (a) path does not exist, or (b) regular file whose SHA-256 matches our install manifest.
verify_safe_to_write() {
  local path="$1"
  local manifest_key="$2"
  local label="$3"

  if [[ ! -e "$path" && ! -L "$path" ]]; then
    return 0
  fi

  if [[ -L "$path" || ! -f "$path" ]]; then
    echo "Error: Refusing to overwrite $label at $path (exists and is not a regular managed file)." >&2
    return 1
  fi

  local recorded_sha
  recorded_sha="$(read_manifest_var "$manifest_key")"
  if [[ -z "$recorded_sha" ]]; then
    echo "Error: Refusing to overwrite existing $label at $path (not recorded in $MANIFEST_PATH)." >&2
    echo "       Move or remove it manually if you want Trackball Mode to manage this path." >&2
    return 1
  fi

  local current_sha
  current_sha="$(sha256_file "$path")"
  if [[ "$current_sha" != "$recorded_sha" ]]; then
    echo "Error: Refusing to overwrite $label at $path (file was edited or replaced after installation)." >&2
    echo "       Preserve your changes or remove the file before re-running install.sh." >&2
    return 1
  fi
}

echo "==> Checking prerequisites and target paths..."
for cmd in cargo sha256sum install systemctl awk mktemp; do
  if ! command -v "$cmd" >/dev/null 2>&1; then
    echo "Error: Required tool '$cmd' is not installed." >&2
    if [[ "$cmd" == "cargo" ]]; then
      echo "Install Rust with: omarchy pkg add rust" >&2
    fi
    exit 1
  fi
done

# Fail fast BEFORE building or touching any running service if any target collides or was edited.
verify_safe_to_write "$BIN_PATH" "BIN_SHA256" "binary"
verify_safe_to_write "$SERVICE_PATH" "SERVICE_SHA256" "systemd user service"
verify_safe_to_write "$UDEV_RULE" "UDEV_SHA256" "udev rule"

STAGE_BASE="${XDG_RUNTIME_DIR:-$HOME/.cache}"
mkdir -p "$STAGE_BASE"
STAGE_DIR="$(mktemp -d "$STAGE_BASE/trackball-pad-install.XXXXXX")"
chmod 0700 "$STAGE_DIR"

BIN_TMP=""
SERVICE_TMP=""
UDEV_TMP=""
cleanup() {
  rm -rf "$STAGE_DIR"
  if [[ -n "$BIN_TMP" ]]; then
    rm -f "$BIN_TMP"
  fi
  if [[ -n "$SERVICE_TMP" ]]; then
    rm -f "$SERVICE_TMP"
  fi
  if [[ -n "$UDEV_TMP" ]]; then
    sudo rm -f "$UDEV_TMP" 2>/dev/null || true
  fi
}
trap cleanup EXIT

echo "==> Building trackball-pad daemon (zero external crates)..."
(cd "$SCRIPT_DIR/daemon" && cargo build --release)

echo "==> Staging and verifying replacement files..."
install -m 0755 "$SCRIPT_DIR/daemon/target/release/trackball-pad" "$STAGE_DIR/trackball-pad"

# Verify staged binary executes cleanly before touching the live service.
STAGED_VERSION="$("$STAGE_DIR/trackball-pad" --version)"
if [[ "$STAGED_VERSION" != trackball-pad\ * ]]; then
  echo "Error: Staged binary failed verification (got: $STAGED_VERSION)." >&2
  exit 1
fi
echo "    Verified staged binary: $STAGED_VERSION"

cat > "$STAGE_DIR/trackball-pad.service" <<'EOF'
# Managed-By: h14h.trackball-pad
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
chmod 0644 "$STAGE_DIR/trackball-pad.service"

cat > "$STAGE_DIR/70-trackball-pad.rules" <<'EOF'
# Managed-By: h14h.trackball-pad
# Grant active-seat user access solely to multitouch touchpads for trackball-pad
SUBSYSTEM=="input", KERNEL=="event*", ENV{ID_INPUT_TOUCHPAD}=="1", TAG+="uaccess"
EOF
chmod 0644 "$STAGE_DIR/70-trackball-pad.rules"

NEW_BIN_SHA="$(sha256_file "$STAGE_DIR/trackball-pad")"
NEW_SERVICE_SHA="$(sha256_file "$STAGE_DIR/trackball-pad.service")"
NEW_UDEV_SHA="$(sha256_file "$STAGE_DIR/70-trackball-pad.rules")"

# Back up any currently managed files in STAGE_DIR so a failed update can roll back cleanly.
HAD_PREV_BIN=0
HAD_PREV_SERVICE=0
HAD_PREV_UDEV=0
UDEV_CHANGED=0
if [[ -f "$BIN_PATH" ]]; then
  cp -p "$BIN_PATH" "$STAGE_DIR/prev-bin"
  HAD_PREV_BIN=1
fi
if [[ -f "$SERVICE_PATH" ]]; then
  cp -p "$SERVICE_PATH" "$STAGE_DIR/prev-service"
  HAD_PREV_SERVICE=1
fi
if [[ -f "$UDEV_RULE" ]]; then
  cp -p "$UDEV_RULE" "$STAGE_DIR/prev-udev"
  HAD_PREV_UDEV=1
fi

# Re-verify ownership right before modifying any target path (closes build-time TOCTOU window).
verify_safe_to_write "$BIN_PATH" "BIN_SHA256" "binary"
verify_safe_to_write "$SERVICE_PATH" "SERVICE_SHA256" "systemd user service"
verify_safe_to_write "$UDEV_RULE" "UDEV_SHA256" "udev rule"

# Install or update udev rule first (skip sudo entirely on upgrades if unchanged).
CUR_UDEV_SHA=""
if [[ -f "$UDEV_RULE" ]]; then
  CUR_UDEV_SHA="$(sha256_file "$UDEV_RULE")"
fi
if [[ "$CUR_UDEV_SHA" != "$NEW_UDEV_SHA" ]]; then
  echo "==> Installing udev rule ($UDEV_RULE) for non-root touchpad access..."
  UDEV_TMP="/etc/udev/rules.d/.70-trackball-pad.rules.new.$$"
  sudo install -m 0644 -o root -g root "$STAGE_DIR/70-trackball-pad.rules" "$UDEV_TMP"
  sudo mv -f "$UDEV_TMP" "$UDEV_RULE"
  UDEV_TMP=""
  UDEV_CHANGED=1
  sudo udevadm control --reload-rules
  sudo udevadm trigger --subsystem-match=input --action=change
else
  echo "==> Udev rule ($UDEV_RULE) is already up to date."
fi

# Stage replacements on destination filesystems and atomically swap them in place.
echo "==> Installing verified binary and systemd user service..."
mkdir -p "$BIN_DIR" "$SERVICE_DIR" "$STATE_DIR"
BIN_TMP="$BIN_DIR/.trackball-pad.new.$$"
SERVICE_TMP="$SERVICE_DIR/.trackball-pad.service.new.$$"

install -m 0755 "$STAGE_DIR/trackball-pad" "$BIN_TMP"
install -m 0644 "$STAGE_DIR/trackball-pad.service" "$SERVICE_TMP"

if [[ "$(sha256_file "$BIN_TMP")" != "$NEW_BIN_SHA" ]]; then
  echo "Error: Checksum mismatch while staging binary on $BIN_DIR." >&2
  exit 1
fi

mv -f "$BIN_TMP" "$BIN_PATH"
BIN_TMP=""
mv -f "$SERVICE_TMP" "$SERVICE_PATH"
SERVICE_TMP=""

rollback_install() {
  echo "Warning: Service restart failed; restoring previous installation..." >&2
  if [[ "$HAD_PREV_BIN" -eq 1 ]]; then
    install -m 0755 "$STAGE_DIR/prev-bin" "$BIN_PATH"
  else
    rm -f "$BIN_PATH"
  fi
  if [[ "$HAD_PREV_SERVICE" -eq 1 ]]; then
    install -m 0644 "$STAGE_DIR/prev-service" "$SERVICE_PATH"
  else
    rm -f "$SERVICE_PATH"
  fi
  if [[ "$UDEV_CHANGED" -eq 1 ]]; then
    if [[ "$HAD_PREV_UDEV" -eq 1 ]]; then
      sudo install -m 0644 -o root -g root "$STAGE_DIR/prev-udev" "$UDEV_RULE" 2>/dev/null || true
    else
      sudo rm -f "$UDEV_RULE" 2>/dev/null || true
    fi
    sudo udevadm control --reload-rules 2>/dev/null || true
    sudo udevadm trigger --subsystem-match=input --action=change 2>/dev/null || true
  fi
  systemctl --user daemon-reload 2>/dev/null || true
  if [[ "$HAD_PREV_SERVICE" -eq 1 ]]; then
    systemctl --user restart trackball-pad.service 2>/dev/null || true
  fi
}

echo "==> Reloading and starting trackball-pad.service (standby until toggled)..."
systemctl --user daemon-reload
if ! systemctl --user enable trackball-pad.service || ! systemctl --user restart trackball-pad.service; then
  rollback_install
  exit 1
fi

# Record verified SHA-256 manifest atomically.
MANIFEST_TMP="$STATE_DIR/.install-manifest.env.new.$$"
cat > "$MANIFEST_TMP" <<EOF
# Managed-By: h14h.trackball-pad
BIN_SHA256=$NEW_BIN_SHA
SERVICE_SHA256=$NEW_SERVICE_SHA
UDEV_SHA256=$NEW_UDEV_SHA
EOF
chmod 0600 "$MANIFEST_TMP"
mv -f "$MANIFEST_TMP" "$MANIFEST_PATH"

echo "==> Verifying hardware access..."
"$BIN_PATH" probe

echo ""
echo "Done! Add the widget to your bar with:"
echo "  omarchy bar put h14h.trackball-pad --section right"
echo ""
echo "Optional Hyprland keybind (~/.config/hypr/bindings.lua):"
echo '  o.rebind("ALT + SPACE", "Toggle trackball mode", os.getenv("HOME") .. "/.local/bin/trackball-pad toggle")'
echo ""
echo "Optional flat accel profile (~/.config/hypr/input.lua):"
echo '  hl.device({ name = "trackball-pad-virtual-mouse", accel_profile = "flat", sensitivity = 0 })'
