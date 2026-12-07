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
for cmd in cargo sha256sum install systemctl awk mktemp cp mv rm; do
  if ! command -v "$cmd" >/dev/null 2>&1; then
    echo "Error: Required tool '$cmd' is not installed." >&2
    if [[ "$cmd" == "cargo" ]]; then
      echo "Install Rust with: omarchy pkg add rust" >&2
    fi
    exit 1
  fi
done

# Fail fast BEFORE building or touching any running service if any target collides or was edited.
if [[ -L "$MANIFEST_PATH" || ( -e "$MANIFEST_PATH" && ! -f "$MANIFEST_PATH" ) ]]; then
  echo "Error: Refusing to use non-regular install manifest at $MANIFEST_PATH." >&2
  exit 1
fi
verify_safe_to_write "$BIN_PATH" "BIN_SHA256" "binary"
verify_safe_to_write "$SERVICE_PATH" "SERVICE_SHA256" "systemd user service"
verify_safe_to_write "$UDEV_RULE" "UDEV_SHA256" "udev rule"

STAGE_BASE="${XDG_RUNTIME_DIR:-$HOME/.cache}"
mkdir -p "$STAGE_BASE"
STAGE_DIR="$(mktemp -d "$STAGE_BASE/trackball-pad-install.XXXXXX")"
chmod 0700 "$STAGE_DIR"
BACKUP_DIR="$STAGE_DIR/backup"
mkdir -p "$BACKUP_DIR"

BIN_TMP=""
SERVICE_TMP=""
MANIFEST_TMP=""
UDEV_TMP=""

HAD_PREV_BIN=0
HAD_PREV_SERVICE=0
HAD_PREV_UDEV=0
HAD_PREV_MANIFEST=0
PREV_SERVICE_ENABLED=0
PREV_SERVICE_ACTIVE=0

IN_TRANSACTION=0
PUBLISHED_UDEV=0
PUBLISHED_BIN=0
PUBLISHED_SERVICE=0
PUBLISHED_MANIFEST=0
TOUCHED_SYSTEMD=0
ROLLBACK_FAILED=0

cleanup_staged_temps() {
  if [[ -n "$BIN_TMP" ]]; then
    rm -f "$BIN_TMP" 2>/dev/null || true
    BIN_TMP=""
  fi
  if [[ -n "$SERVICE_TMP" ]]; then
    rm -f "$SERVICE_TMP" 2>/dev/null || true
    SERVICE_TMP=""
  fi
  if [[ -n "$MANIFEST_TMP" ]]; then
    rm -f "$MANIFEST_TMP" 2>/dev/null || true
    MANIFEST_TMP=""
  fi
  if [[ -n "$UDEV_TMP" ]]; then
    sudo rm -f "$UDEV_TMP" 2>/dev/null || true
    UDEV_TMP=""
  fi
}

restore_user_file() {
  local mode="$1"
  local src="$2"
  local dst="$3"
  local tmp="${dst}.restore.$$"
  if install -m "$mode" "$src" "$tmp" && mv -f "$tmp" "$dst"; then
    return 0
  fi
  rm -f "$tmp" 2>/dev/null || true
  return 1
}

ensure_service_disabled() {
  systemctl --user disable trackball-pad.service 2>/dev/null || true
  local state
  state="$(systemctl --user is-enabled trackball-pad.service 2>/dev/null || true)"
  case "$state" in
    disabled|static|indirect|masked|not-found)
      return 0
      ;;
    *)
      return 1
      ;;
  esac
}

ensure_service_stopped() {
  systemctl --user stop trackball-pad.service 2>/dev/null || true
  local state
  state="$(systemctl --user is-active trackball-pad.service 2>/dev/null || true)"
  case "$state" in
    inactive|failed|dead|unknown)
      return 0
      ;;
    *)
      return 1
      ;;
  esac
}

rollback_install() {
  echo "Warning: Installation failed after live edits began; rolling back..." >&2
  ROLLBACK_FAILED=0

  # On a fresh install where systemd was touched, stop and disable BEFORE removing the unit file
  # so systemd can cleanly remove .wants/ symlinks and stop the unit.
  if [[ "$HAD_PREV_SERVICE" -eq 0 && "$TOUCHED_SYSTEMD" -eq 1 ]]; then
    ensure_service_stopped || ROLLBACK_FAILED=1
    ensure_service_disabled || ROLLBACK_FAILED=1
  fi

  if [[ "$PUBLISHED_MANIFEST" -eq 1 ]]; then
    if [[ "$HAD_PREV_MANIFEST" -eq 1 ]]; then
      restore_user_file 0600 "$BACKUP_DIR/install-manifest.env" "$MANIFEST_PATH" || ROLLBACK_FAILED=1
    elif [[ -e "$MANIFEST_PATH" || -L "$MANIFEST_PATH" ]]; then
      rm -f "$MANIFEST_PATH" || ROLLBACK_FAILED=1
    fi
  fi

  if [[ "$PUBLISHED_SERVICE" -eq 1 ]]; then
    if [[ "$HAD_PREV_SERVICE" -eq 1 ]]; then
      restore_user_file 0644 "$BACKUP_DIR/trackball-pad.service" "$SERVICE_PATH" || ROLLBACK_FAILED=1
    elif [[ -e "$SERVICE_PATH" || -L "$SERVICE_PATH" ]]; then
      rm -f "$SERVICE_PATH" || ROLLBACK_FAILED=1
    fi
  fi

  if [[ "$PUBLISHED_BIN" -eq 1 ]]; then
    if [[ "$HAD_PREV_BIN" -eq 1 ]]; then
      restore_user_file 0755 "$BACKUP_DIR/trackball-pad" "$BIN_PATH" || ROLLBACK_FAILED=1
    elif [[ -e "$BIN_PATH" || -L "$BIN_PATH" ]]; then
      rm -f "$BIN_PATH" || ROLLBACK_FAILED=1
    fi
  fi

  if [[ "$PUBLISHED_UDEV" -eq 1 ]]; then
    if [[ "$HAD_PREV_UDEV" -eq 1 ]]; then
      local udev_restore_tmp="/etc/udev/rules.d/.70-trackball-pad.rules.restore.$$"
      if sudo install -m 0644 -o root -g root "$BACKUP_DIR/70-trackball-pad.rules" "$udev_restore_tmp" \
        && sudo mv -f "$udev_restore_tmp" "$UDEV_RULE"; then
        sudo udevadm control --reload-rules || ROLLBACK_FAILED=1
        sudo udevadm trigger --subsystem-match=input --action=change || ROLLBACK_FAILED=1
      else
        sudo rm -f "$udev_restore_tmp" 2>/dev/null || true
        ROLLBACK_FAILED=1
      fi
    elif [[ -e "$UDEV_RULE" || -L "$UDEV_RULE" ]]; then
      if sudo rm -f "$UDEV_RULE"; then
        sudo udevadm control --reload-rules || ROLLBACK_FAILED=1
        sudo udevadm trigger --subsystem-match=input --action=change || ROLLBACK_FAILED=1
      else
        ROLLBACK_FAILED=1
      fi
    fi
  fi

  if [[ "$TOUCHED_SYSTEMD" -eq 1 || "$PUBLISHED_SERVICE" -eq 1 || "$PUBLISHED_BIN" -eq 1 ]]; then
    systemctl --user daemon-reload || ROLLBACK_FAILED=1
    if [[ "$HAD_PREV_SERVICE" -eq 1 ]]; then
      if [[ "$PREV_SERVICE_ENABLED" -eq 1 ]]; then
        systemctl --user enable trackball-pad.service || ROLLBACK_FAILED=1
      else
        ensure_service_disabled || ROLLBACK_FAILED=1
      fi
      if [[ "$PREV_SERVICE_ACTIVE" -eq 1 ]]; then
        systemctl --user restart trackball-pad.service || ROLLBACK_FAILED=1
      else
        ensure_service_stopped || ROLLBACK_FAILED=1
      fi
    elif [[ "$TOUCHED_SYSTEMD" -eq 1 ]]; then
      # Confirm unit remains stopped and disabled after daemon-reload
      ensure_service_stopped || ROLLBACK_FAILED=1
      ensure_service_disabled || ROLLBACK_FAILED=1
    fi
  fi

  if [[ "$ROLLBACK_FAILED" -ne 0 ]]; then
    echo "Error: Rollback encountered errors; recovery backups preserved at: $BACKUP_DIR" >&2
  else
    echo "==> Rollback completed cleanly; previous system state restored." >&2
  fi
}

on_exit() {
  local rc=$?
  set +e
  cleanup_staged_temps
  if [[ "$IN_TRANSACTION" -eq 1 ]]; then
    rollback_install
  fi
  if [[ "$ROLLBACK_FAILED" -eq 0 ]]; then
    rm -rf "$STAGE_DIR"
  fi
  exit "$rc"
}
trap on_exit EXIT

echo "==> Building trackball-pad daemon (zero external crates)..."
(cd "$SCRIPT_DIR/daemon" && cargo build --release)

echo "==> Preparing and verifying replacement artifacts..."
install -m 0755 "$SCRIPT_DIR/daemon/target/release/trackball-pad" "$STAGE_DIR/trackball-pad"

# Verify staged binary executes cleanly before touching any destination or running service.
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

cat > "$STAGE_DIR/install-manifest.env" <<EOF
# Managed-By: h14h.trackball-pad
BIN_SHA256=$NEW_BIN_SHA
SERVICE_SHA256=$NEW_SERVICE_SHA
UDEV_SHA256=$NEW_UDEV_SHA
EOF
chmod 0600 "$STAGE_DIR/install-manifest.env"
NEW_MANIFEST_SHA="$(sha256_file "$STAGE_DIR/install-manifest.env")"

# Re-verify ownership right before backing up and staging on destination filesystems.
verify_safe_to_write "$BIN_PATH" "BIN_SHA256" "binary"
verify_safe_to_write "$SERVICE_PATH" "SERVICE_SHA256" "systemd user service"
verify_safe_to_write "$UDEV_RULE" "UDEV_SHA256" "udev rule"

# Capture recovery backups before staging or modifying anything live.
if [[ -f "$BIN_PATH" ]]; then
  cp -p "$BIN_PATH" "$BACKUP_DIR/trackball-pad"
  HAD_PREV_BIN=1
fi
if [[ -f "$SERVICE_PATH" ]]; then
  cp -p "$SERVICE_PATH" "$BACKUP_DIR/trackball-pad.service"
  HAD_PREV_SERVICE=1
  if systemctl --user is-enabled --quiet trackball-pad.service 2>/dev/null; then
    PREV_SERVICE_ENABLED=1
  fi
  if systemctl --user is-active --quiet trackball-pad.service 2>/dev/null; then
    PREV_SERVICE_ACTIVE=1
  fi
fi
if [[ -f "$UDEV_RULE" ]]; then
  cp -p "$UDEV_RULE" "$BACKUP_DIR/70-trackball-pad.rules"
  HAD_PREV_UDEV=1
fi
if [[ -f "$MANIFEST_PATH" && ! -L "$MANIFEST_PATH" ]]; then
  cp -p "$MANIFEST_PATH" "$BACKUP_DIR/install-manifest.env"
  HAD_PREV_MANIFEST=1
fi

NEED_UDEV_UPDATE=1
if [[ -f "$UDEV_RULE" && "$(sha256_file "$UDEV_RULE")" == "$NEW_UDEV_SHA" ]]; then
  NEED_UDEV_UPDATE=0
fi

# Stage ALL destination files BEFORE publishing any live path.
echo "==> Staging verified files on destination filesystems..."
mkdir -p "$BIN_DIR" "$SERVICE_DIR" "$STATE_DIR"

BIN_TMP="$BIN_DIR/.trackball-pad.new.$$"
SERVICE_TMP="$SERVICE_DIR/.trackball-pad.service.new.$$"
MANIFEST_TMP="$STATE_DIR/.install-manifest.env.new.$$"

install -m 0755 "$STAGE_DIR/trackball-pad" "$BIN_TMP"
install -m 0644 "$STAGE_DIR/trackball-pad.service" "$SERVICE_TMP"
install -m 0600 "$STAGE_DIR/install-manifest.env" "$MANIFEST_TMP"

if [[ "$(sha256_file "$BIN_TMP")" != "$NEW_BIN_SHA" ]]; then
  echo "Error: Checksum mismatch while staging binary on $BIN_DIR." >&2
  exit 1
fi
if [[ "$(sha256_file "$SERVICE_TMP")" != "$NEW_SERVICE_SHA" ]]; then
  echo "Error: Checksum mismatch while staging service on $SERVICE_DIR." >&2
  exit 1
fi
if [[ "$(sha256_file "$MANIFEST_TMP")" != "$NEW_MANIFEST_SHA" ]]; then
  echo "Error: Checksum mismatch while staging manifest on $STATE_DIR." >&2
  exit 1
fi

if [[ "$NEED_UDEV_UPDATE" -eq 1 ]]; then
  echo "==> Staging udev rule ($UDEV_RULE) for non-root touchpad access..."
  UDEV_TMP="/etc/udev/rules.d/.70-trackball-pad.rules.new.$$"
  sudo install -m 0644 -o root -g root "$STAGE_DIR/70-trackball-pad.rules" "$UDEV_TMP"
  if [[ "$(sha256_file "$UDEV_TMP")" != "$NEW_UDEV_SHA" ]]; then
    echo "Error: Checksum mismatch while staging udev rule." >&2
    exit 1
  fi
else
  echo "==> Udev rule ($UDEV_RULE) is already up to date."
fi

# Begin live publication transaction: EVERY failure from here until IN_TRANSACTION=0 triggers rollback_install.
echo "==> Publishing staged files and reloading trackball-pad.service..."
IN_TRANSACTION=1

if [[ "$NEED_UDEV_UPDATE" -eq 1 ]]; then
  PUBLISHED_UDEV=1
  sudo mv -f "$UDEV_TMP" "$UDEV_RULE"
  UDEV_TMP=""
  sudo udevadm control --reload-rules
  sudo udevadm trigger --subsystem-match=input --action=change
fi

PUBLISHED_BIN=1
mv -f "$BIN_TMP" "$BIN_PATH"
BIN_TMP=""

PUBLISHED_SERVICE=1
mv -f "$SERVICE_TMP" "$SERVICE_PATH"
SERVICE_TMP=""

TOUCHED_SYSTEMD=1
systemctl --user daemon-reload
systemctl --user enable trackball-pad.service
systemctl --user restart trackball-pad.service

PUBLISHED_MANIFEST=1
mv -f "$MANIFEST_TMP" "$MANIFEST_PATH"
MANIFEST_TMP=""

IN_TRANSACTION=0

echo "==> Verifying hardware access..."
if ! "$BIN_PATH" probe; then
  echo "Warning: Hardware probe did not detect an accessible touchpad yet (install succeeded)." >&2
fi

echo ""
echo "Done! Add the widget to your bar with:"
echo "  omarchy bar put h14h.trackball-pad --section right"
echo ""
echo "Optional Hyprland keybind (~/.config/hypr/bindings.lua):"
echo '  o.rebind("ALT + SPACE", "Toggle trackball mode", os.getenv("HOME") .. "/.local/bin/trackball-pad toggle")'
echo ""
echo "Optional flat accel profile (~/.config/hypr/input.lua):"
echo '  hl.device({ name = "trackball-pad-virtual-mouse", accel_profile = "flat", sensitivity = 0 })'
