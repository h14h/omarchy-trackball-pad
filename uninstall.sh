#!/usr/bin/env bash
set -euo pipefail

BIN_PATH="$HOME/.local/bin/trackball-pad"
SERVICE_PATH="$HOME/.config/systemd/user/trackball-pad.service"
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

# Returns 0 only if path is a regular (non-symlink) file matching the SHA-256 recorded at install time.
is_owned_unmodified() {
  local path="$1"
  local manifest_key="$2"
  if [[ ! -f "$path" || -L "$path" ]]; then
    return 1
  fi
  local recorded_sha
  recorded_sha="$(read_manifest_var "$manifest_key")"
  if [[ -z "$recorded_sha" ]]; then
    return 1
  fi
  [[ "$(sha256_file "$path")" == "$recorded_sha" ]]
}

if [[ ! -f "$MANIFEST_PATH" || -L "$MANIFEST_PATH" ]]; then
  echo "No Trackball Mode install manifest found at $MANIFEST_PATH." >&2
  echo "Refusing to remove unverified files; remove any manually installed files yourself." >&2
  exit 1
fi

PRESERVED_ANY=0
REMOVED_ANY=0

# 1. Systemd user service: stop, disable, and remove ONLY if still owned & unmodified.
if [[ -e "$SERVICE_PATH" || -L "$SERVICE_PATH" ]]; then
  if is_owned_unmodified "$SERVICE_PATH" "SERVICE_SHA256"; then
    echo "==> Stopping, disabling, and removing managed trackball-pad.service..."
    systemctl --user disable --now trackball-pad.service 2>/dev/null || true
    rm -f "$SERVICE_PATH"
    systemctl --user daemon-reload 2>/dev/null || true
    REMOVED_ANY=1
  else
    echo "Preserving $SERVICE_PATH (modified or replaced since installation)." >&2
    PRESERVED_ANY=1
  fi
fi

# 2. Binary: remove ONLY if still owned & unmodified.
if [[ -e "$BIN_PATH" || -L "$BIN_PATH" ]]; then
  if is_owned_unmodified "$BIN_PATH" "BIN_SHA256"; then
    echo "==> Removing managed binary ($BIN_PATH)..."
    rm -f "$BIN_PATH"
    REMOVED_ANY=1
  else
    echo "Preserving $BIN_PATH (modified or replaced since installation)." >&2
    PRESERVED_ANY=1
  fi
fi

# 3. Runtime socket/state in user-owned XDG_RUNTIME_DIR (only if we removed managed components).
if [[ "$REMOVED_ANY" -eq 1 && -n "${XDG_RUNTIME_DIR:-}" && -d "$XDG_RUNTIME_DIR" && -O "$XDG_RUNTIME_DIR" ]]; then
  rm -f "$XDG_RUNTIME_DIR/trackball-pad.sock" "$XDG_RUNTIME_DIR/trackball-pad.state"
fi

# 4. Udev rule: remove ONLY if still owned & unmodified.
if [[ -e "$UDEV_RULE" || -L "$UDEV_RULE" ]]; then
  if is_owned_unmodified "$UDEV_RULE" "UDEV_SHA256"; then
    echo "==> Removing managed udev rule ($UDEV_RULE)..."
    sudo rm -f "$UDEV_RULE"
    sudo udevadm control --reload-rules
    sudo udevadm trigger --subsystem-match=input --action=change
    REMOVED_ANY=1
  else
    echo "Preserving $UDEV_RULE (modified or replaced since installation)." >&2
    PRESERVED_ANY=1
  fi
fi

if [[ "$PRESERVED_ANY" -eq 0 ]]; then
  rm -f "$MANIFEST_PATH"
  rmdir "$STATE_DIR" 2>/dev/null || true
fi

echo "Done. Your config at ~/.config/trackball-pad/config.toml was kept (delete it manually if desired)."
echo "To remove the Omarchy shell plugin itself, run: omarchy plugin remove h14h.trackball-pad"
