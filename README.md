# Trackball Mode for Omarchy (`h14h.trackball-pad`)

<p align="center">
  <img src="preview.png" alt="Trackball Mode for Omarchy — bar widget, quick-tuning popup, touchpad ergonomics, and 120 Hz physics curve" width="960">
</p>

Steam Controller–style inertial trackball mode for Linux laptop touchpads on [Omarchy](https://omarchy.org/) (Hyprland).

Play 3D, FPS, and third-person games without a mouse or controller: flick your touchpad to spin the camera smoothly with viscous + Coulomb friction, touch down anywhere in the main surface to catch and brake instantaneously, and rest your thumb along the bottom strip to click or hold fire while aiming and flicking with your index finger.

## Features

- **Bar indicator & quick-tuning popup**: live ON/OFF status in the Omarchy bar via inotify (zero polling timers). Right-click to toggle immediately; left-click for **Low / Medium / High** friction presets and a live **Sensitivity** slider (`8–40 cnt/mm`).
- **480 Hz physics daemon**: zero-dependency Rust `evdev` → `uinput` daemon (~250 KB RAM, 0% CPU when idle or not spinning).
- **Zero WASD lockout**: grabs the touchpad at `evdev` and emits standard virtual mouse events, bypassing `libinput` disable-while-typing while Trackball Mode is active.
- **Ergonomics built for real hands**:
  - **Bottom 20% thumb anchor strip**: rest, roll, or hold-click with your thumb without hijacking index aim, blocking flick launches, or triggering ghost scrolls.
  - **Smoothstep launch ramp & stop detection**: smooth `75 → 170 mm/s` ramp, 2-segment braking detection, and 1-frame capacitive peel-off spike trimming eliminate ghost flicks when stopping to aim.
  - **5 mm edge palm guards**: block accidental WASD palm brushes while recovering fast deliberate edge-to-edge swipes with `< 0.1 mm` loss.
  - **Safe toggling & `SYN_DROPPED` resync**: deferred `EVIOCGRAB` / ungrab waits for fingers to lift so `libinput` never inherits ghost touches or stuck buttons.
- **Brief OSD feedback**: triggers native `omarchy-osd` (falling back to `notify-send`) on every toggle.

## Physics & Feel Telemetry

<p align="center">
  <img src="assets/physics-and-ergonomics.png" alt="120 Hz inertial spin & catch telemetry and smoothstep launch ramp" width="960">
</p>

## Dependencies

- **Build**: Rust toolchain (`cargo` — zero external crates downloaded; install with `omarchy pkg add rust`)
- **Runtime**: Linux `evdev` + `uinput`, `systemd --user`, `udev` (for touchpad-only `uaccess` permissions), and `omarchy-osd` (or `notify-send`)
- **Optional**: `pw-cat` (PipeWire) if you opt in to `audio_haptic_ticks = true`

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
5. Optional — pin 1:1 flat mouse acceleration for the virtual mouse in `~/.config/hypr/input.lua`:
   ```lua
   hl.device({ name = "trackball-pad-virtual-mouse", accel_profile = "flat", sensitivity = 0 })
   ```

## Configuration

All physics and ergonomic parameters live in `~/.config/trackball-pad/config.toml` and reload automatically on toggle, preset change, or `trackball-pad reload`.

## Headless Testing

Run the unit tests and 22-scenario adversarial physics/feel suite without grabbing your live touchpad:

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

## License

[MIT](LICENSE)
