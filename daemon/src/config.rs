use std::fs;
use std::path::Path;

/// Tunable parameters for the trackball physics and touchpad ergonomics.
/// All physical distances are in millimeters (mm) and times in milliseconds (ms)
/// so behavior stays consistent across different laptop touchpads.
#[derive(Debug, Clone)]
pub struct Config {
    /// Optional touchpad name substring override. Empty string = auto-detect the laptop touchpad.
    pub device_name_match: String,
    /// Virtual uinput mouse name exposed to Hyprland / games.
    pub virtual_device_name: String,

    /// Physics tick rate in Hz (480 Hz divides 60, 120, and 240 Hz displays cleanly).
    pub tick_hz: u32,

    /// Base sensitivity in relative mouse counts per millimeter of finger motion.
    pub sensitivity: f64,
    /// Vertical sensitivity multiplier relative to horizontal (1.0 = isotropic).
    pub vertical_scale: f64,

    /// Exponential (viscous) friction coefficient in 1/s. Higher = snappier stop.
    pub viscous_friction: f64,
    /// Linear (Coulomb) deceleration in mm/s^2. Gives a crisp physical stop without crawl.
    pub coulomb_decel: f64,
    /// Extra friction multiplier on vertical axis while coasting (1.0 = straight diagonal coasts).
    pub vertical_friction_ratio: f64,
    /// Launch-time horizon assist: flicks within this angle (deg) of horizontal have their
    /// initial vy scaled by `horizon_snap_scale`.
    pub horizon_snap_deg: f64,
    pub horizon_snap_scale: f64,

    /// Multiplier applied to detected release velocity on flick launch (1.0 = exact handoff).
    pub flick_gain: f64,
    /// Smoothstep launch ramp start (mm/s): releases slower than this produce 0 coast.
    pub launch_ramp_min: f64,
    /// Smoothstep launch ramp end (mm/s): releases faster than this launch at full 1:1 speed.
    pub launch_ramp_max: f64,
    /// Maximum launch speed clamp (mm/s) to guard against capacitive glitches.
    pub max_launch_speed: f64,
    /// Coasting speed below which the virtual trackball snaps to a full stop (mm/s).
    pub stop_speed: f64,

    /// Minimum recent swipe distance (mm, within last 60 ms) required to trigger a flick coast.
    pub min_flick_distance_mm: f64,
    /// Sliding window length (ms) used for lift-off velocity estimation.
    pub velocity_window_ms: f64,
    /// Trailing touchpad frames dropped before lift to suppress capacitive peel-off spikes.
    pub liftoff_trim_frames: usize,
    /// If no motion arrives for longer than this (ms) before lift, treat as a deliberate stop.
    pub dwell_cancel_ms: f64,

    /// Duration (ms) after physical clickpad press/release where small tremor is suppressed.
    pub click_stabilize_ms: f64,
    /// Movement threshold (mm) that breaks out of click stabilization immediately.
    pub click_deadzone_mm: f64,

    /// Bottom strip fraction (0.0..1.0) where a stationary resting finger is treated as a thumb anchor.
    pub anchor_zone_y_frac: f64,
    /// Movement distance (mm) before a lone anchor promotes to a regular aiming finger.
    pub anchor_escape_mm: f64,
    /// Left/right X split fraction (0.0..1.0) for a thumb anchor clicking while index aims.
    pub anchor_split_x_frac: f64,

    /// Optional subtle acoustic micro-ticks via PipeWire (`pw-cat`) during inertial coasting.
    pub audio_haptic_ticks: bool,
    /// Virtual trackball travel distance (mm) between inertial haptic/audio ticks.
    pub haptic_tick_mm: f64,

    /// Enable bottom-right clickpad zone for single-finger right-click.
    pub right_click_zone: bool,
    /// Right-click zone X start fraction (0.0..1.0).
    pub right_click_x_frac: f64,
    /// Right-click zone Y start fraction (0.0..1.0).
    pub right_click_y_frac: f64,

    /// Enable 2-finger vertical scrolling.
    pub two_finger_scroll: bool,
    /// Invert scroll direction.
    pub natural_scroll: bool,
    /// Millimeters of 2-finger movement per full scroll detent (120 hi-res units).
    pub scroll_mm_per_detent: f64,

    /// Edge palm-guard width (mm) along left and right edges.
    pub edge_palm_mm: f64,
    /// Distance (mm) a touch starting in the edge zone must move inward before activating.
    pub edge_palm_escape_mm: f64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            device_name_match: String::new(),
            virtual_device_name: "Trackball-Pad Virtual Mouse".to_string(),

            tick_hz: 480,

            sensitivity: 20.0,
            vertical_scale: 1.0,

            viscous_friction: 4.0,
            coulomb_decel: 90.0,
            vertical_friction_ratio: 1.0,
            horizon_snap_deg: 7.0,
            horizon_snap_scale: 0.45,

            flick_gain: 1.0,
            launch_ramp_min: 75.0,
            launch_ramp_max: 170.0,
            max_launch_speed: 1800.0,
            stop_speed: 6.0,

            min_flick_distance_mm: 3.5,
            velocity_window_ms: 48.0,
            liftoff_trim_frames: 1,
            dwell_cancel_ms: 15.0,

            click_stabilize_ms: 45.0,
            click_deadzone_mm: 1.1,

            anchor_zone_y_frac: 0.80,
            anchor_escape_mm: 3.0,
            anchor_split_x_frac: 0.55,

            audio_haptic_ticks: false,
            haptic_tick_mm: 5.5,

            right_click_zone: true,
            right_click_x_frac: 0.70,
            right_click_y_frac: 0.80,

            two_finger_scroll: true,
            natural_scroll: true,
            scroll_mm_per_detent: 5.5,

            edge_palm_mm: 5.0,
            edge_palm_escape_mm: 2.5,
        }
    }
}

fn strip_comment(line: &str) -> &str {
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' if in_double => escaped = true,
            '"' if !in_single => in_double = !in_double,
            '\'' if !in_double => in_single = !in_single,
            '#' if !in_single && !in_double => return &line[..idx],
            _ => {}
        }
    }
    line
}

impl Config {
    pub fn load_or_default(path: &Path) -> Self {
        let mut cfg = Self::default();
        let Ok(content) = fs::read_to_string(path) else {
            return cfg;
        };
        cfg.apply_toml(&content);
        cfg
    }

    pub fn apply_friction_preset(&mut self, preset: &str) -> bool {
        match preset.to_ascii_lowercase().as_str() {
            "low" => {
                self.viscous_friction = 3.0;
                self.coulomb_decel = 65.0;
                true
            }
            "medium" => {
                self.viscous_friction = 4.0;
                self.coulomb_decel = 90.0;
                true
            }
            "high" => {
                self.viscous_friction = 5.0;
                self.coulomb_decel = 120.0;
                true
            }
            _ => false,
        }
    }

    pub fn friction_preset_name(&self) -> &'static str {
        if (self.viscous_friction - 3.0).abs() < 0.25 && (self.coulomb_decel - 65.0).abs() < 10.0 {
            "low"
        } else if (self.viscous_friction - 4.0).abs() < 0.25 && (self.coulomb_decel - 90.0).abs() < 10.0 {
            "medium"
        } else if (self.viscous_friction - 5.0).abs() < 0.25 && (self.coulomb_decel - 120.0).abs() < 10.0 {
            "high"
        } else {
            "custom"
        }
    }

    pub fn apply_toml(&mut self, content: &str) {
        for (line_no, raw_line) in content.lines().enumerate() {
            let line = strip_comment(raw_line).trim();
            if line.is_empty() || line.starts_with('[') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                eprintln!("trackball-pad: ignoring malformed config line {}", line_no + 1);
                continue;
            };
            let key = k.trim();
            let val = v.trim();
            let unquote = |s: &str| {
                let s = s.trim();
                if (s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')) {
                    s[1..s.len().saturating_sub(1)].to_string()
                } else {
                    s.to_string()
                }
            };
            match key {
                "device_name_match" => self.device_name_match = unquote(val),
                "virtual_device_name" => self.virtual_device_name = unquote(val),
                "tick_hz" => {
                    if let Ok(n) = val.parse::<u32>() {
                        self.tick_hz = n.clamp(60, 1000);
                    }
                }
                "sensitivity" => {
                    if let Ok(n) = val.parse::<f64>() {
                        self.sensitivity = n.clamp(1.0, 200.0);
                    }
                }
                "vertical_scale" => {
                    if let Ok(n) = val.parse::<f64>() {
                        self.vertical_scale = n.clamp(0.1, 3.0);
                    }
                }
                "viscous_friction" => {
                    if let Ok(n) = val.parse::<f64>() {
                        self.viscous_friction = n.clamp(0.1, 20.0);
                    }
                }
                "coulomb_decel" => {
                    if let Ok(n) = val.parse::<f64>() {
                        self.coulomb_decel = n.clamp(0.0, 1000.0);
                    }
                }
                "vertical_friction_ratio" => {
                    if let Ok(n) = val.parse::<f64>() {
                        self.vertical_friction_ratio = n.clamp(0.5, 4.0);
                    }
                }
                "horizon_snap_deg" => {
                    if let Ok(n) = val.parse::<f64>() {
                        self.horizon_snap_deg = n.clamp(0.0, 25.0);
                    }
                }
                "horizon_snap_scale" => {
                    if let Ok(n) = val.parse::<f64>() {
                        self.horizon_snap_scale = n.clamp(0.0, 1.0);
                    }
                }
                "flick_gain" => {
                    if let Ok(n) = val.parse::<f64>() {
                        self.flick_gain = n.clamp(0.1, 4.0);
                    }
                }
                "launch_ramp_min" | "min_launch_speed" => {
                    if let Ok(n) = val.parse::<f64>() {
                        self.launch_ramp_min = n.clamp(5.0, 1000.0);
                    }
                }
                "launch_ramp_max" => {
                    if let Ok(n) = val.parse::<f64>() {
                        self.launch_ramp_max = n.clamp(20.0, 1500.0);
                    }
                }
                "max_launch_speed" => {
                    if let Ok(n) = val.parse::<f64>() {
                        self.max_launch_speed = n.clamp(100.0, 5000.0);
                    }
                }
                "stop_speed" => {
                    if let Ok(n) = val.parse::<f64>() {
                        self.stop_speed = n.clamp(0.5, 100.0);
                    }
                }
                "min_flick_distance_mm" => {
                    if let Ok(n) = val.parse::<f64>() {
                        self.min_flick_distance_mm = n.clamp(0.5, 50.0);
                    }
                }
                "velocity_window_ms" => {
                    if let Ok(n) = val.parse::<f64>() {
                        self.velocity_window_ms = n.clamp(15.0, 150.0);
                    }
                }
                "liftoff_trim_frames" => {
                    if let Ok(n) = val.parse::<usize>() {
                        self.liftoff_trim_frames = n.min(4);
                    }
                }
                "dwell_cancel_ms" => {
                    if let Ok(n) = val.parse::<f64>() {
                        self.dwell_cancel_ms = n.clamp(8.0, 150.0);
                    }
                }
                "click_stabilize_ms" => {
                    if let Ok(n) = val.parse::<f64>() {
                        self.click_stabilize_ms = n.clamp(0.0, 150.0);
                    }
                }
                "click_deadzone_mm" => {
                    if let Ok(n) = val.parse::<f64>() {
                        self.click_deadzone_mm = n.clamp(0.0, 10.0);
                    }
                }
                "anchor_zone_y_frac" => {
                    if let Ok(n) = val.parse::<f64>() {
                        self.anchor_zone_y_frac = n.clamp(0.5, 0.98);
                    }
                }
                "anchor_escape_mm" => {
                    if let Ok(n) = val.parse::<f64>() {
                        self.anchor_escape_mm = n.clamp(0.5, 15.0);
                    }
                }
                "anchor_split_x_frac" => {
                    if let Ok(n) = val.parse::<f64>() {
                        self.anchor_split_x_frac = n.clamp(0.25, 0.85);
                    }
                }
                "audio_haptic_ticks" => {
                    if let Ok(b) = val.parse::<bool>() {
                        self.audio_haptic_ticks = b;
                    }
                }
                "haptic_tick_mm" => {
                    if let Ok(n) = val.parse::<f64>() {
                        self.haptic_tick_mm = n.clamp(1.5, 25.0);
                    }
                }
                "right_click_zone" => {
                    if let Ok(b) = val.parse::<bool>() {
                        self.right_click_zone = b;
                    }
                }
                "right_click_x_frac" => {
                    if let Ok(n) = val.parse::<f64>() {
                        self.right_click_x_frac = n.clamp(0.3, 0.95);
                    }
                }
                "right_click_y_frac" => {
                    if let Ok(n) = val.parse::<f64>() {
                        self.right_click_y_frac = n.clamp(0.3, 0.95);
                    }
                }
                "two_finger_scroll" => {
                    if let Ok(b) = val.parse::<bool>() {
                        self.two_finger_scroll = b;
                    }
                }
                "natural_scroll" => {
                    if let Ok(b) = val.parse::<bool>() {
                        self.natural_scroll = b;
                    }
                }
                "scroll_mm_per_detent" => {
                    if let Ok(n) = val.parse::<f64>() {
                        self.scroll_mm_per_detent = n.clamp(1.0, 30.0);
                    }
                }
                "edge_palm_mm" => {
                    if let Ok(n) = val.parse::<f64>() {
                        self.edge_palm_mm = n.clamp(0.0, 30.0);
                    }
                }
                "edge_palm_escape_mm" => {
                    if let Ok(n) = val.parse::<f64>() {
                        self.edge_palm_escape_mm = n.clamp(0.5, 25.0);
                    }
                }
                other => {
                    eprintln!("trackball-pad: unknown config key '{other}' on line {}", line_no + 1);
                }
            }
        }
        if self.launch_ramp_max <= self.launch_ramp_min {
            self.launch_ramp_max = self.launch_ramp_min + 20.0;
        }
    }

    pub fn to_toml(&self) -> String {
        format!(
            r#"# Trackball-Pad configuration (~/.config/trackball-pad/config.toml)
# Changes reload automatically on toggle, preset change, or `trackball-pad reload`.

# Touchpad matching (empty = auto-detect laptop touchpad) and virtual mouse identity
device_name_match = "{}"
virtual_device_name = "{}"

# Physics tick rate (480 Hz divides 60/120/240 Hz displays cleanly)
tick_hz = {}

# Tracking feel
# sensitivity: relative mouse counts per mm of finger travel
sensitivity = {:.2}
# vertical_scale: vertical speed relative to horizontal (1.0 = isotropic)
vertical_scale = {:.2}

# Trackball momentum & friction
# Presets: Low (3.0 / 65), Medium (4.0 / 90), High (5.0 / 120)
viscous_friction = {:.2}
coulomb_decel = {:.2}
vertical_friction_ratio = {:.2}
horizon_snap_deg = {:.2}
horizon_snap_scale = {:.2}
flick_gain = {:.2}
launch_ramp_min = {:.2}
launch_ramp_max = {:.2}
max_launch_speed = {:.2}
stop_speed = {:.2}

# Lift-off spike & stop-before-lift filtering
min_flick_distance_mm = {:.2}
velocity_window_ms = {:.2}
liftoff_trim_frames = {}
dwell_cancel_ms = {:.2}

# Clickpad anti-nudge stabilization
click_stabilize_ms = {:.2}
click_deadzone_mm = {:.2}

# Resting thumb anchor zone (bottom strip where a stationary thumb clicks without blocking aim)
anchor_zone_y_frac = {:.2}
anchor_escape_mm = {:.2}
anchor_split_x_frac = {:.2}

# Optional subtle PipeWire acoustic micro-ticks during inertial coasting
audio_haptic_ticks = {}
haptic_tick_mm = {:.2}

# Single-finger bottom-right right-click zone (2-finger click also right-clicks anywhere)
right_click_zone = {}
right_click_x_frac = {:.2}
right_click_y_frac = {:.2}

# Two-finger vertical scroll
two_finger_scroll = {}
natural_scroll = {}
scroll_mm_per_detent = {:.2}

# Edge palm guard (helps when resting left hand on WASD)
edge_palm_mm = {:.2}
edge_palm_escape_mm = {:.2}
"#,
            self.device_name_match,
            self.virtual_device_name,
            self.tick_hz,
            self.sensitivity,
            self.vertical_scale,
            self.viscous_friction,
            self.coulomb_decel,
            self.vertical_friction_ratio,
            self.horizon_snap_deg,
            self.horizon_snap_scale,
            self.flick_gain,
            self.launch_ramp_min,
            self.launch_ramp_max,
            self.max_launch_speed,
            self.stop_speed,
            self.min_flick_distance_mm,
            self.velocity_window_ms,
            self.liftoff_trim_frames,
            self.dwell_cancel_ms,
            self.click_stabilize_ms,
            self.click_deadzone_mm,
            self.anchor_zone_y_frac,
            self.anchor_escape_mm,
            self.anchor_split_x_frac,
            self.audio_haptic_ticks,
            self.haptic_tick_mm,
            self.right_click_zone,
            self.right_click_x_frac,
            self.right_click_y_frac,
            self.two_finger_scroll,
            self.natural_scroll,
            self.scroll_mm_per_detent,
            self.edge_palm_mm,
            self.edge_palm_escape_mm,
        )
    }
}
