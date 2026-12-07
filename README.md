# Trackball Mode for Omarchy (`h14h.trackball-pad`)

Steam Controller–style inertial trackball mode for Linux laptop touchpads on [Omarchy](https://omarchy.org/) (Hyprland).

Play 3D/FPS/third-person games without a mouse or controller: flick your touchpad to spin the camera smoothly with viscous + Coulomb friction, touch down anywhere in the main area to catch/brake instantaneously, and rest your thumb along the bottom strip to click/hold fire while aiming and flicking with your index finger.

## Features

- **Bar widget + quick-tuning popup**: live ON/OFF indicator in the Omarchy bar, right-click to toggle, left-click for friction presets (**Low** / **Medium** / **High**) and a live sensitivity slider (`8–40 cnt/mm`).
- **480 Hz physics loop**: zero-dependency Rust `evdev` → `uinput` daemon (0% CPU when idle or not spinning; ~250 KB RAM).
- **No WASD lockout**: grabs the touchpad at `evdev` and emits virtual mouse events, bypassing `libinput` disable-while-typing while active.
- **Ergonomics built for real hands**:
  - **Bottom 20% thumb anchor strip**: rest or hold-click with your thumb without blocking index aim, flicks, or causing ghost scrolls.
  - **Lift-off & stop filtering**: smoothstep launch ramp (`75–170 mm/s`), 2-segment braking detection, and 1-frame peel-off spike trimming prevent accidental ghost flicks when stopping to aim.
  - **Edge palm guards**: 5 mm left/right palm guards with fast inward-swipe recovery so full-width flicks aren't clipped.
  - **Deferred grab/ungrab & `SYN_DROPPED` resync**: never leaves `libinput` with stuck buttons or ghost touches when toggling.
- **Brief OSD feedback**: uses `omarchy-osd` (falling back to `notify-send`) on every toggle.

## Install

1. Add the Omarchy shell plugin:
   ```bash
   omarchy plugin add https://github.com/h14h/omarchy-trackball-pad
   ```
2. Build and install the Rust daemon, touchpad-only `uaccess` udev rule, and systemd user service:
   ```bash
   ~/.config/omarchy/plugins/h14h.trackball-pad/install.sh
   ```
3. Put the widget on your bar:
   ```bash
   omarchy bar put h14h.trackball-pad --section right
   ```
4. Optional — bind a toggle hotkey in `~/.config/hypr/bindings.lua`:
   ```lua
   o.rebind("ALT + SPACE", "Toggle trackball mode", os.getenv("HOME") .. "/.local/bin/trackball-pad toggle")
   ```
5. Optional — ensure 1:1 flat mouse acceleration for the virtual mouse in `~/.config/hypr/input.lua`:
   ```lua
   hl.device({ name = "trackball-pad-virtual-mouse", accel_profile = "flat", sensitivity = 0 })
   ```

## Configuration

All physics and ergonomic parameters live in `~/.config/trackball-pad/config.toml` and reload automatically on toggle, preset change, or `trackball-pad reload`.

## Headless Testing

You can run the unit tests and 22-scenario adversarial physics/feel suite without grabbing your live touchpad:

```bash
cd ~/.config/omarchy/plugins/h14h.trackball-pad/daemon
cargo test
cargo run --bin eval-feel
```

## Uninstall

```bash
~/.config/omarchy/plugins/h14h.trackball-pad/uninstall.sh
omarchy plugin remove h14h.trackball-pad
```
