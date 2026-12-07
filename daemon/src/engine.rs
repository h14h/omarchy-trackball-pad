use crate::config::Config;

pub const EV_SYN: u16 = 0x00;
pub const EV_KEY: u16 = 0x01;
pub const EV_REL: u16 = 0x02;
pub const EV_ABS: u16 = 0x03;

pub const SYN_REPORT: u16 = 0x00;
pub const SYN_DROPPED: u16 = 0x03;

pub const BTN_LEFT: u16 = 0x110;
pub const BTN_RIGHT: u16 = 0x111;
pub const BTN_MIDDLE: u16 = 0x112;

pub const REL_X: u16 = 0x00;
pub const REL_Y: u16 = 0x01;
pub const REL_WHEEL: u16 = 0x08;
pub const REL_WHEEL_HI_RES: u16 = 0x0b;

pub const ABS_MT_SLOT: u16 = 0x2f;
pub const ABS_MT_POSITION_X: u16 = 0x35;
pub const ABS_MT_POSITION_Y: u16 = 0x36;
pub const ABS_MT_TOOL_TYPE: u16 = 0x37;
pub const ABS_MT_TRACKING_ID: u16 = 0x39;

pub const MT_TOOL_PALM: i32 = 2;

pub const MAX_SLOTS: usize = 8;
const HISTORY_CAP: usize = 64;
const EDGE_BUF_CAP: usize = 16;
/// Reject physically impossible single-frame jumps (> 45 mm in one frame).
const MAX_SINGLE_FRAME_JUMP_MM: f64 = 45.0;

#[derive(Debug, Clone, Copy)]
pub struct TouchpadInfo {
    pub max_x: i32,
    pub max_y: i32,
    pub res_x: f64, // raw units per mm
    pub res_y: f64, // raw units per mm
}

impl Default for TouchpadInfo {
    /// Exact specs of the Framework Laptop PIXA3854:00 093A:1343 Touchpad.
    fn default() -> Self {
        Self {
            max_x: 2833,
            max_y: 1723,
            res_x: 24.0,
            res_y: 24.0,
        }
    }
}

impl TouchpadInfo {
    pub fn width_mm(&self) -> f64 {
        self.max_x as f64 / self.res_x.max(1.0)
    }

    pub fn height_mm(&self) -> f64 {
        self.max_y as f64 / self.res_y.max(1.0)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct RawEvent {
    pub time_us: i64,
    pub ev_type: u16,
    pub code: u16,
    pub value: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutEvent {
    RelMove { dx: i32, dy: i32 },
    Button { code: u16, pressed: bool },
    Scroll { wheel: i32, wheel_hi_res: i32 },
    /// Subtle inertial bearing tick emitted every `haptic_tick_mm` of coasting travel (or on catch).
    /// `intensity` is 1..=100, scaled by current trackball velocity.
    HapticTick { intensity: u8 },
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ResyncSlot {
    pub tracking_id: i32,
    pub x: i32,
    pub y: i32,
    pub tool_type: i32,
}

#[derive(Debug, Clone, Copy, Default)]
struct Sample {
    time_us: i64,
    x_mm: f64,
    y_mm: f64,
}

#[derive(Debug, Clone, Copy)]
struct Slot {
    active: bool,
    tracking_id: i32,
    x_mm: f64,
    y_mm: f64,
    prev_x_mm: f64,
    prev_y_mm: f64,
    start_x_mm: f64,
    start_y_mm: f64,
    has_x: bool,
    has_y: bool,
    tool_type: i32,
    edge_suppressed: bool,
    is_anchor: bool,
    down_time_us: i64,

    // Buffered samples while edge-suppressed for fast-swipe recovery
    edge_buf: [Sample; EDGE_BUF_CAP],
    edge_buf_len: usize,

    // Pending changes accumulated before SYN_REPORT
    pend_tracking: Option<i32>,
    pend_x: Option<i32>,
    pend_y: Option<i32>,
    pend_tool: Option<i32>,
}

impl Default for Slot {
    fn default() -> Self {
        Self {
            active: false,
            tracking_id: -1,
            x_mm: 0.0,
            y_mm: 0.0,
            prev_x_mm: 0.0,
            prev_y_mm: 0.0,
            start_x_mm: 0.0,
            start_y_mm: 0.0,
            has_x: false,
            has_y: false,
            tool_type: 0,
            edge_suppressed: false,
            is_anchor: false,
            down_time_us: 0,
            edge_buf: [Sample::default(); EDGE_BUF_CAP],
            edge_buf_len: 0,
            pend_tracking: None,
            pend_x: None,
            pend_y: None,
            pend_tool: None,
        }
    }
}

impl Slot {
    /// Non-palm, non-edge, non-anchor finger that can aim, catch, flick, or scroll.
    fn is_aim_finger(&self) -> bool {
        self.active
            && self.has_x
            && self.has_y
            && self.tool_type != MT_TOOL_PALM
            && !self.edge_suppressed
            && !self.is_anchor
    }

    /// Stationary resting thumb in bottom strip (clicks without hijacking aim/coast/scroll).
    fn is_anchor_touch(&self) -> bool {
        self.active
            && self.has_x
            && self.has_y
            && self.tool_type != MT_TOOL_PALM
            && !self.edge_suppressed
            && self.is_anchor
    }

    fn push_edge_sample(&mut self, time_us: i64, x_mm: f64, y_mm: f64) {
        if self.edge_buf_len < EDGE_BUF_CAP {
            self.edge_buf[self.edge_buf_len] = Sample {
                time_us,
                x_mm,
                y_mm,
            };
            self.edge_buf_len += 1;
        }
    }

    fn clear_pending(&mut self) {
        self.pend_tracking = None;
        self.pend_x = None;
        self.pend_y = None;
        self.pend_tool = None;
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct EngineTelemetry {
    pub coast_vx_mm_s: f64,
    pub coast_vy_mm_s: f64,
    pub is_coasting: bool,
    pub last_launch_speed_mm_s: f64,
    pub launch_count: u64,
    pub brake_count: u64,
    pub dwell_cancel_count: u64,
    pub palm_ignored_count: u64,
    pub syn_dropped_count: u64,
}

pub struct TrackballEngine {
    cfg: Config,
    pad: TouchpadInfo,

    current_slot: usize,
    slots: [Slot; MAX_SLOTS],
    primary_slot: Option<usize>,

    // Primary finger sample ring buffer for lift-off velocity estimation
    history: [Sample; HISTORY_CAP],
    hist_len: usize,
    hist_head: usize,
    last_sample_us: i64,
    est_frame_us: f64,

    // Launch suppression flags
    scroll_suppress_launch: bool,
    handoff_suppress_until_us: i64,
    handoff_dist_mm: f64,

    // Trackball coasting velocity in mm/s
    coast_vx: f64,
    coast_vy: f64,
    coast_haptic_accum_mm: f64,
    last_tick_us: Option<i64>,

    // Sub-pixel fractional accumulators (in mouse counts)
    rem_x: f64,
    rem_y: f64,

    // Clickpad state & anti-nudge stabilization
    phys_btn_left: bool,
    pend_phys_btn_left: Option<bool>,
    latched_btn: Option<u16>,
    stab_until_us: i64,
    stab_dx_mm: f64,
    stab_dy_mm: f64,

    // Two-finger scroll state
    scroll_active: bool,
    scroll_accum_y_mm: f64,
    scroll_hi_res_rem: f64,
    scroll_detent_rem: i32,
    scroll_candidate_y_mm: f64,

    // SYN_DROPPED recovery state
    dropping_until_syn: bool,
    needs_device_resync: bool,

    pub telemetry: EngineTelemetry,
}

impl TrackballEngine {
    pub fn new(cfg: Config, pad: TouchpadInfo) -> Self {
        Self {
            cfg,
            pad,
            current_slot: 0,
            slots: [Slot::default(); MAX_SLOTS],
            primary_slot: None,
            history: [Sample::default(); HISTORY_CAP],
            hist_len: 0,
            hist_head: 0,
            last_sample_us: 0,
            est_frame_us: 8_000.0,
            scroll_suppress_launch: false,
            handoff_suppress_until_us: 0,
            handoff_dist_mm: 0.0,
            coast_vx: 0.0,
            coast_vy: 0.0,
            coast_haptic_accum_mm: 0.0,
            last_tick_us: None,
            rem_x: 0.0,
            rem_y: 0.0,
            phys_btn_left: false,
            pend_phys_btn_left: None,
            latched_btn: None,
            stab_until_us: 0,
            stab_dx_mm: 0.0,
            stab_dy_mm: 0.0,
            scroll_active: false,
            scroll_accum_y_mm: 0.0,
            scroll_hi_res_rem: 0.0,
            scroll_detent_rem: 0,
            scroll_candidate_y_mm: 0.0,
            dropping_until_syn: false,
            needs_device_resync: false,
            telemetry: EngineTelemetry::default(),
        }
    }

    pub fn config(&self) -> &Config {
        &self.cfg
    }

    pub fn set_config(&mut self, cfg: Config) {
        self.cfg = cfg;
    }

    pub fn set_initial_slot(&mut self, slot: usize) {
        self.current_slot = slot.min(MAX_SLOTS - 1);
    }

    pub fn is_coasting(&self) -> bool {
        self.coast_vx.hypot(self.coast_vy) > self.cfg.stop_speed
    }

    pub fn take_needs_resync(&mut self) -> bool {
        let v = self.needs_device_resync;
        self.needs_device_resync = false;
        v
    }

    /// True if no physical fingers or clickpad button are currently active.
    pub fn is_physically_idle(&self) -> bool {
        !self.phys_btn_left && self.slots.iter().all(|s| !s.active)
    }

    /// Resync internal touch/button state from kernel ioctl snapshot after SYN_DROPPED
    /// without releasing a button the user is still physically holding.
    pub fn resync_state(
        &mut self,
        now_us: i64,
        current_slot: usize,
        phys_btn_down: bool,
        hw_slots: &[ResyncSlot; MAX_SLOTS],
        out: &mut Vec<OutEvent>,
    ) {
        self.current_slot = current_slot.min(MAX_SLOTS - 1);
        self.dropping_until_syn = false;
        self.pend_phys_btn_left = None;

        // Preserve held virtual button if user is still physically holding clickpad!
        self.phys_btn_left = phys_btn_down;
        if !phys_btn_down {
            if let Some(btn) = self.latched_btn.take() {
                out.push(OutEvent::Button {
                    code: btn,
                    pressed: false,
                });
            }
        }

        let width_mm = self.pad.width_mm();
        let height_mm = self.pad.height_mm();
        self.slots = [Slot::default(); MAX_SLOTS];
        for (i, hw) in hw_slots.iter().enumerate() {
            if hw.tracking_id >= 0 {
                let x_mm = hw.x as f64 / self.pad.res_x.max(1.0);
                let y_mm = hw.y as f64 / self.pad.res_y.max(1.0);
                let edge_suppressed = self.cfg.edge_palm_mm > 0.0
                    && (x_mm < self.cfg.edge_palm_mm || x_mm > width_mm - self.cfg.edge_palm_mm);
                let is_anchor = !edge_suppressed
                    && hw.tool_type != MT_TOOL_PALM
                    && y_mm >= height_mm * self.cfg.anchor_zone_y_frac;
                self.slots[i] = Slot {
                    active: true,
                    tracking_id: hw.tracking_id,
                    x_mm,
                    y_mm,
                    prev_x_mm: x_mm,
                    prev_y_mm: y_mm,
                    start_x_mm: x_mm,
                    start_y_mm: y_mm,
                    has_x: true,
                    has_y: true,
                    tool_type: hw.tool_type,
                    edge_suppressed,
                    is_anchor,
                    down_time_us: now_us,
                    edge_buf: [Sample::default(); EDGE_BUF_CAP],
                    edge_buf_len: 0,
                    pend_tracking: None,
                    pend_x: None,
                    pend_y: None,
                    pend_tool: None,
                };
            }
        }

        self.primary_slot = self.find_aim_slot(None);
        self.clear_history();
        if let Some(pidx) = self.primary_slot {
            let s = self.slots[pidx];
            self.push_history(now_us, s.x_mm, s.y_mm);
            self.last_sample_us = now_us;
        }
        self.scroll_active = false;
        self.scroll_candidate_y_mm = 0.0;
        self.update_telemetry();
    }

    /// Release any held virtual buttons and reset all internal motion/touch state.
    pub fn reset(&mut self, out: &mut Vec<OutEvent>) {
        if let Some(btn) = self.latched_btn.take() {
            out.push(OutEvent::Button {
                code: btn,
                pressed: false,
            });
        }
        self.slots = [Slot::default(); MAX_SLOTS];
        self.primary_slot = None;
        self.clear_history();
        self.scroll_suppress_launch = false;
        self.handoff_suppress_until_us = 0;
        self.handoff_dist_mm = 0.0;
        self.coast_vx = 0.0;
        self.coast_vy = 0.0;
        self.coast_haptic_accum_mm = 0.0;
        self.rem_x = 0.0;
        self.rem_y = 0.0;
        self.phys_btn_left = false;
        self.pend_phys_btn_left = None;
        self.stab_until_us = 0;
        self.stab_dx_mm = 0.0;
        self.stab_dy_mm = 0.0;
        self.scroll_active = false;
        self.scroll_accum_y_mm = 0.0;
        self.scroll_hi_res_rem = 0.0;
        self.scroll_detent_rem = 0;
        self.scroll_candidate_y_mm = 0.0;
        self.last_tick_us = None;
        self.dropping_until_syn = false;
        self.needs_device_resync = false;
        self.update_telemetry();
    }

    /// Ingest one raw evdev event. Output events are appended to `out` on SYN_REPORT.
    pub fn handle_event(&mut self, ev: RawEvent, out: &mut Vec<OutEvent>) {
        if ev.ev_type == EV_SYN && ev.code == SYN_DROPPED {
            self.dropping_until_syn = true;
            self.telemetry.syn_dropped_count += 1;
            self.pend_phys_btn_left = None;
            for slot in &mut self.slots {
                slot.clear_pending();
            }
            return;
        }

        if self.dropping_until_syn {
            if ev.ev_type == EV_SYN && ev.code == SYN_REPORT {
                self.dropping_until_syn = false;
                // Request resync AFTER the dropped packet ends so pre-snapshot buffered events aren't replayed.
                self.needs_device_resync = true;
            }
            return;
        }

        match ev.ev_type {
            EV_ABS => match ev.code {
                ABS_MT_SLOT => {
                    if ev.value >= 0 && (ev.value as usize) < MAX_SLOTS {
                        self.current_slot = ev.value as usize;
                    }
                }
                ABS_MT_TRACKING_ID => {
                    self.slots[self.current_slot].pend_tracking = Some(ev.value);
                }
                ABS_MT_POSITION_X => {
                    self.slots[self.current_slot].pend_x = Some(ev.value);
                }
                ABS_MT_POSITION_Y => {
                    self.slots[self.current_slot].pend_y = Some(ev.value);
                }
                ABS_MT_TOOL_TYPE => {
                    self.slots[self.current_slot].pend_tool = Some(ev.value);
                }
                _ => {}
            },
            EV_KEY => {
                if ev.code == BTN_LEFT {
                    self.pend_phys_btn_left = Some(ev.value != 0);
                }
            }
            EV_SYN => {
                if ev.code == SYN_REPORT {
                    self.commit_frame(ev.time_us, out);
                }
            }
            _ => {}
        }
    }

    /// Advance the coasting physics simulation to `now_us`.
    pub fn tick(&mut self, now_us: i64, out: &mut Vec<OutEvent>) {
        let prev = match self.last_tick_us {
            Some(t) => t,
            None => {
                self.last_tick_us = Some(now_us);
                return;
            }
        };
        if now_us <= prev {
            return;
        }
        let dt = ((now_us - prev) as f64 / 1_000_000.0).min(0.05);
        self.last_tick_us = Some(now_us);

        if !self.is_coasting() {
            return;
        }

        // Only non-anchor aiming fingers inhibit coasting (a resting thumb anchor does NOT stop coast!).
        if self.aim_finger_count() > 0 {
            self.stop_coasting(false);
            return;
        }

        self.integrate_coast_step(dt, out);

        if self.coast_vx.hypot(self.coast_vy) <= self.cfg.stop_speed {
            self.stop_coasting(false);
        }
        self.update_telemetry();
    }

    fn integrate_coast_step(&mut self, dt: f64, out: &mut Vec<OutEvent>) {
        let vx0 = self.coast_vx;
        let vy0 = self.coast_vy;

        // 1. Viscous (exponential) friction.
        let vx1 = vx0 * (-self.cfg.viscous_friction * dt).exp();
        let vy1 = vy0 * (-self.cfg.viscous_friction * self.cfg.vertical_friction_ratio * dt).exp();

        // 2. Isotropic Coulomb (linear) friction for a crisp physical stop without crawl.
        let s1 = vx1.hypot(vy1);
        let s_new = (s1 - self.cfg.coulomb_decel * dt).max(0.0);
        let (vx_new, vy_new) = if s1 > 1e-6 {
            let scale = s_new / s1;
            (vx1 * scale, vy1 * scale)
        } else {
            (0.0, 0.0)
        };

        // Trapezoidal integration for accurate displacement over dt.
        let dx_mm = 0.5 * (vx0 + vx_new) * dt;
        let dy_mm = 0.5 * (vy0 + vy_new) * dt;

        self.coast_vx = vx_new;
        self.coast_vy = vy_new;

        self.emit_motion_mm(dx_mm, dy_mm, out);

        // Emit inertial haptic/audio tick proportional to trackball rotation & current speed.
        if self.cfg.haptic_tick_mm > 0.0 {
            self.coast_haptic_accum_mm += dx_mm.hypot(dy_mm);
            if self.coast_haptic_accum_mm >= self.cfg.haptic_tick_mm {
                self.coast_haptic_accum_mm -= self.cfg.haptic_tick_mm;
                let speed = vx_new.hypot(vy_new);
                let norm = (speed / 650.0).clamp(0.18, 1.0);
                let intensity = (norm * 100.0).round() as u8;
                out.push(OutEvent::HapticTick { intensity });
            }
        }
    }

    fn commit_frame(&mut self, now_us: i64, out: &mut Vec<OutEvent>) {
        // Advance last_tick_us only after checking whether this frame is a touch-down catch.
        // (Non-catching frames like palm/anchor integrate elapsed coasting up to now_us so zero coast time is lost.)
        let mut width_mm = self.pad.width_mm();
        let _ = &mut width_mm;
        let height_mm = self.pad.height_mm();
        let mut newly_down: Vec<usize> = Vec::new();
        let mut newly_lifted: Vec<usize> = Vec::new();
        let mut moved_slots: Vec<(usize, f64, f64)> = Vec::new();
        let mut edge_replays: Vec<(usize, f64, f64)> = Vec::new();
        let mut anchor_replays: Vec<(usize, f64, f64)> = Vec::new();
        let had_aim_finger_before = self.aim_finger_count() > 0;
        let phys_btn_effective = self.pend_phys_btn_left.unwrap_or(self.phys_btn_left);

        for idx in 0..MAX_SLOTS {
            let slot = &mut self.slots[idx];
            let was_active = slot.active;
            let was_aim = slot.is_aim_finger();
            let old_tid = slot.tracking_id;

            // Process tracking ID changes FIRST so a same-frame MT_TOOL_PALM isn't overwritten.
            if let Some(tid) = slot.pend_tracking.take() {
                if tid >= 0 {
                    // Direct tracking-ID replacement without an intervening -1: treat old contact as lifted.
                    if was_active && old_tid >= 0 && tid != old_tid {
                        newly_lifted.push(idx);
                    }
                    slot.active = true;
                    slot.tracking_id = tid;
                    slot.down_time_us = now_us;
                    slot.has_x = false;
                    slot.has_y = false;
                    slot.edge_suppressed = false;
                    slot.is_anchor = false;
                    slot.edge_buf_len = 0;
                    slot.tool_type = 0;
                    newly_down.push(idx);
                } else {
                    slot.active = false;
                    slot.tracking_id = -1;
                    slot.is_anchor = false;
                    slot.edge_suppressed = false;
                    slot.edge_buf_len = 0;
                    if was_active {
                        newly_lifted.push(idx);
                    }
                }
            }

            if let Some(tool) = slot.pend_tool.take() {
                slot.tool_type = tool;
                if tool == MT_TOOL_PALM && slot.active {
                    self.telemetry.palm_ignored_count += 1;
                    slot.is_anchor = false;
                }
            }

            // Adopt pre-existing touch gracefully if user enabled trackball mode mid-touch.
            let pos_update = slot.pend_x.is_some() || slot.pend_y.is_some();
            if pos_update && !slot.active && !newly_lifted.contains(&idx) {
                slot.active = true;
                slot.down_time_us = now_us;
                slot.has_x = false;
                slot.has_y = false;
                slot.edge_suppressed = false;
                slot.is_anchor = false;
                slot.edge_buf_len = 0;
                newly_down.push(idx);
            }

            let prev_x = slot.x_mm;
            let prev_y = slot.y_mm;
            let had_pos = slot.has_x && slot.has_y;

            if let Some(rx) = slot.pend_x.take() {
                slot.x_mm = rx as f64 / self.pad.res_x.max(1.0);
                slot.has_x = true;
            }
            if let Some(ry) = slot.pend_y.take() {
                slot.y_mm = ry as f64 / self.pad.res_y.max(1.0);
                slot.has_y = true;
            }

            if slot.active && slot.has_x && slot.has_y {
                if !had_pos || newly_down.contains(&idx) {
                    slot.start_x_mm = slot.x_mm;
                    slot.start_y_mm = slot.y_mm;
                    slot.prev_x_mm = slot.x_mm;
                    slot.prev_y_mm = slot.y_mm;

                    // Edge palm guard (uniform along both left and right edges — no bottom-right loophole).
                    if self.cfg.edge_palm_mm > 0.0
                        && (slot.x_mm < self.cfg.edge_palm_mm
                            || slot.x_mm > width_mm - self.cfg.edge_palm_mm)
                    {
                        slot.edge_suppressed = true;
                        slot.push_edge_sample(now_us, slot.x_mm, slot.y_mm);
                        self.telemetry.palm_ignored_count += 1;
                    } else if slot.tool_type != MT_TOOL_PALM
                        && slot.start_y_mm >= height_mm * self.cfg.anchor_zone_y_frac
                    {
                        // Stationary touch landing in the bottom strip starts as an anchor (e.g. resting thumb).
                        slot.is_anchor = true;
                    }
                } else {
                    // Check edge-palm escape (fast swipe escapes at edge_palm_escape_mm; slow creep needs 2.5x)
                    if slot.edge_suppressed {
                        slot.push_edge_sample(now_us, slot.x_mm, slot.y_mm);
                        let dx_from_start = slot.x_mm - slot.start_x_mm;
                        let dy_from_start = slot.y_mm - slot.start_y_mm;
                        let inward_x = if slot.start_x_mm < self.cfg.edge_palm_mm {
                            dx_from_start
                        } else {
                            -dx_from_start
                        };
                        let dt_s = (now_us - slot.down_time_us) as f64 / 1_000_000.0;
                        let dist = dx_from_start.hypot(dy_from_start);
                        let inward_speed = if dt_s > 0.001 { dist / dt_s } else { 0.0 };
                        let fast_escape = inward_x >= self.cfg.edge_palm_escape_mm
                            && dt_s <= 0.080
                            && inward_speed >= 40.0;
                        let slow_escape = inward_x >= self.cfg.edge_palm_escape_mm * 2.5;
                        if fast_escape || slow_escape {
                            slot.edge_suppressed = false;
                            if fast_escape {
                                // Fast deliberate swipe starting near edge: recover lost distance & velocity!
                                edge_replays.push((idx, dx_from_start, dy_from_start));
                            }
                            slot.prev_x_mm = slot.x_mm;
                            slot.prev_y_mm = slot.y_mm;
                        }
                    } else if slot.is_anchor {
                        // CRITICAL: NEVER promote an anchor while phys_btn_left is held OR while another
                        // aiming finger is present (keeps a rolling/pressing thumb from hijacking aim/flicks!).
                        // Only a LONE unclicked anchor promotes — and replays its travel for zero dead zone.
                        if !phys_btn_effective && !had_aim_finger_before {
                            let dx_from_start = slot.x_mm - slot.start_x_mm;
                            let dy_from_start = slot.y_mm - slot.start_y_mm;
                            let dist = dx_from_start.hypot(dy_from_start);
                            if dist >= self.cfg.anchor_escape_mm
                                || slot.y_mm < height_mm * self.cfg.anchor_zone_y_frac - 2.0
                            {
                                slot.is_anchor = false;
                                anchor_replays.push((idx, dx_from_start, dy_from_start));
                                slot.prev_x_mm = slot.x_mm;
                                slot.prev_y_mm = slot.y_mm;
                            }
                        }
                    }

                    if slot.is_aim_finger() && was_aim {
                        let dx = slot.x_mm - prev_x;
                        let dy = slot.y_mm - prev_y;
                        slot.prev_x_mm = prev_x;
                        slot.prev_y_mm = prev_y;
                        if dx.hypot(dy) <= MAX_SINGLE_FRAME_JUMP_MM {
                            moved_slots.push((idx, dx, dy));
                        }
                    } else if slot.is_aim_finger() {
                        slot.prev_x_mm = slot.x_mm;
                        slot.prev_y_mm = slot.y_mm;
                    }
                }
            }
        }

        // Handle physical clickpad button transition BEFORE motion so anti-nudge catches press tremor.
        if let Some(pressed) = self.pend_phys_btn_left.take() {
            if pressed != self.phys_btn_left {
                self.phys_btn_left = pressed;
                // Skip anti-nudge stabilization when a thumb anchor did the clicking while index is aiming!
                let thumb_clicking_for_index = self.anchor_count() > 0 && self.aim_finger_count() > 0;
                if thumb_clicking_for_index {
                    self.stab_until_us = 0;
                } else {
                    self.stab_until_us = now_us + (self.cfg.click_stabilize_ms * 1000.0) as i64;
                }
                self.stab_dx_mm = 0.0;
                self.stab_dy_mm = 0.0;

                if pressed {
                    // Only stop coast on click if there's no dedicated thumb anchor
                    // (allows thumb to click fire mid-spin while index flicked!).
                    if self.is_coasting() && self.anchor_count() == 0 {
                        self.stop_coasting(true);
                    }
                    self.scroll_active = false;
                    self.scroll_candidate_y_mm = 0.0;

                    let btn = self.choose_click_button();
                    self.latched_btn = Some(btn);
                    out.push(OutEvent::Button {
                        code: btn,
                        pressed: true,
                    });
                } else if let Some(btn) = self.latched_btn.take() {
                    out.push(OutEvent::Button {
                        code: btn,
                        pressed: false,
                    });
                }
            }
        }

        // Instant "catch / brake" when a valid non-anchor aiming finger touches down while coasting.
        // If NO aiming finger caught the ball (e.g. only a palm/anchor/edge frame arrived),
        // integrate coasting up to `now_us` so zero coast travel time is ever lost!
        if self.is_coasting() {
            let any_aim_down = newly_down.iter().any(|&i| self.slots[i].is_aim_finger())
                || edge_replays.iter().any(|&(i, _, _)| self.slots[i].is_aim_finger());
            if any_aim_down {
                self.stop_coasting(true);
                out.push(OutEvent::HapticTick { intensity: 55 });
            } else {
                self.tick(now_us, out);
            }
        }
        if !self.is_coasting() && self.last_tick_us.map_or(true, |t| now_us > t) {
            self.last_tick_us = Some(now_us);
        }

        // Check if primary finger lifted (or turned into palm / replaced tracking ID)
        if let Some(pidx) = self.primary_slot {
            if newly_lifted.contains(&pidx) || !self.slots[pidx].is_aim_finger() {
                let lifted_cleanly = newly_lifted.contains(&pidx);
                let remaining_aim = self.find_aim_slot(Some(pidx));

                // Launch if primary lifted cleanly and no OTHER non-anchor aiming fingers remain.
                // A resting thumb anchor (even holding click!) does NOT block coasting!
                let allow_launch = lifted_cleanly
                    && remaining_aim.is_none()
                    && (!self.phys_btn_left || self.anchor_count() > 0);

                if allow_launch {
                    self.try_launch_coast(now_us, out);
                }

                // If the same slot immediately started a new tracking ID, pick it or another aim slot
                let next_primary = if self.slots[pidx].is_aim_finger() {
                    Some(pidx)
                } else {
                    remaining_aim
                };

                self.primary_slot = next_primary;
                self.clear_history();
                if let Some(new_p) = self.primary_slot {
                    // Brief handoff suppression (clears after 3 mm travel or 60 ms so finger-walking can flick!)
                    self.handoff_suppress_until_us = now_us + 60_000;
                    self.handoff_dist_mm = 0.0;
                    let s = self.slots[new_p];
                    self.push_history(now_us, s.x_mm, s.y_mm);
                    self.last_sample_us = now_us;
                } else {
                    // All aim fingers are off the pad: clear scroll suppression for the next stroke
                    self.scroll_suppress_launch = false;
                    self.handoff_suppress_until_us = 0;
                    self.handoff_dist_mm = 0.0;
                }
            }
        }

        // Assign primary slot if we don't have one and an aiming finger is present
        if self.primary_slot.is_none() {
            if let Some(idx) = self.find_aim_slot(None) {
                self.primary_slot = Some(idx);
                self.clear_history();
                self.scroll_suppress_launch = false;
                self.handoff_suppress_until_us = 0;
                self.handoff_dist_mm = 0.0;
                let s = self.slots[idx];
                // If this slot just escaped the edge strip with buffered fast-swipe samples, replay them!
                if let Some(&(_, rdx, rdy)) = edge_replays.iter().find(|&&(i, _, _)| i == idx) {
                    let len = s.edge_buf_len;
                    for k in 0..len {
                        let sample = s.edge_buf[k];
                        self.push_history(sample.time_us, sample.x_mm, sample.y_mm);
                        self.last_sample_us = sample.time_us;
                    }
                    self.emit_motion_mm(rdx, rdy, out);
                } else if let Some(&(_, rdx, rdy)) = anchor_replays.iter().find(|&&(i, _, _)| i == idx) {
                    // Lone anchor promoted to aiming finger: replay travel so upward swipes from bottom have zero dead zone!
                    self.push_history(s.down_time_us, s.start_x_mm, s.start_y_mm);
                    self.push_history(now_us, s.x_mm, s.y_mm);
                    self.last_sample_us = now_us;
                    self.emit_motion_mm(rdx, rdy, out);
                } else {
                    self.push_history(now_us, s.x_mm, s.y_mm);
                    self.last_sample_us = now_us;
                }
            }
        } else if let Some(pidx) = self.primary_slot {
            // Edge replay if already primary
            if let Some(&(_, rdx, rdy)) = edge_replays.iter().find(|&&(i, _, _)| i == pidx) {
                let s = self.slots[pidx];
                let len = s.edge_buf_len;
                for k in 0..len {
                    let sample = s.edge_buf[k];
                    self.push_history(sample.time_us, sample.x_mm, sample.y_mm);
                    self.last_sample_us = sample.time_us;
                }
                self.emit_motion_mm(rdx, rdy, out);
            }
        }

        // Two-finger vertical scroll handling (ONLY non-anchor aiming fingers, NOT while clicking)
        let aim_slots = self.aim_slots();
        if aim_slots.len() != 2 || self.phys_btn_left {
            if self.scroll_active {
                self.scroll_active = false;
                self.scroll_accum_y_mm = 0.0;
                self.scroll_hi_res_rem = 0.0;
                self.scroll_detent_rem = 0;
            }
            self.scroll_candidate_y_mm = 0.0;
        }

        if self.cfg.two_finger_scroll && !self.phys_btn_left && aim_slots.len() == 2 {
            let s0 = aim_slots[0];
            let s1 = aim_slots[1];
            let landed_together =
                (self.slots[s0].down_time_us - self.slots[s1].down_time_us).abs() <= 200_000;

            let d0 = moved_slots
                .iter()
                .find(|&&(i, _, _)| i == s0)
                .map_or((0.0, 0.0), |&(_, dx, dy)| (dx, dy));
            let d1 = moved_slots
                .iter()
                .find(|&&(i, _, _)| i == s1)
                .map_or((0.0, 0.0), |&(_, dx, dy)| (dx, dy));

            let a0 = d0.1.abs();
            let a1 = d1.1.abs();
            let same_vert_dir = (d0.1 * d1.1) > 0.0 && a0 >= 0.25 && a1 >= 0.25;
            let similar_mag = a0.max(a1) > 0.0 && (a0.min(a1) / a0.max(a1)) >= 0.5;
            let avg_dy = 0.5 * (d0.1 + d1.1);
            let avg_dx = 0.5 * (d0.0 + d1.0);
            let vert_dominant = avg_dy.abs() >= avg_dx.abs() * 0.8;

            if self.scroll_active {
                self.scroll_suppress_launch = true;
                if d0.1 != 0.0 || d1.1 != 0.0 {
                    self.scroll_accum_y_mm += avg_dy;
                    self.emit_scroll(out);
                }
                self.update_telemetry();
                return;
            } else if landed_together && same_vert_dir && similar_mag && vert_dominant {
                self.scroll_candidate_y_mm += avg_dy;
                if self.scroll_candidate_y_mm.abs() >= 3.5 {
                    self.scroll_active = true;
                    self.scroll_suppress_launch = true;
                    self.stop_coasting(false);
                    self.scroll_accum_y_mm = self.scroll_candidate_y_mm;
                    self.emit_scroll(out);
                    self.update_telemetry();
                    return;
                }
                // IMPORTANT: do NOT return during candidate phase — let primary motion through!
            } else if d0.0 != 0.0 || d0.1 != 0.0 || d1.0 != 0.0 || d1.1 != 0.0 {
                // Any non-matching movement frame resets the scroll candidate cleanly.
                self.scroll_candidate_y_mm = 0.0;
            }
        }

        // Process primary finger movement for direct camera control
        if let Some(pidx) = self.primary_slot {
            if let Some(&(_, dx_mm, dy_mm)) = moved_slots.iter().find(|&&(i, _, _)| i == pidx) {
                let s = self.slots[pidx];
                let step = dx_mm.hypot(dy_mm);

                // Update touchpad frame period EMA (for adaptive dwell & lift handoff)
                if self.last_sample_us > 0 && now_us > self.last_sample_us {
                    let gap = (now_us - self.last_sample_us) as f64;
                    if (3_500.0..=18_000.0).contains(&gap) {
                        self.est_frame_us = self.est_frame_us * 0.8 + gap * 0.2;
                    }
                }

                // Clickpad anti-nudge stabilization window (only for single-finger clicks; replays on breakout!)
                let mut emit_dx = dx_mm;
                let mut emit_dy = dy_mm;
                if now_us < self.stab_until_us {
                    self.stab_dx_mm += dx_mm;
                    self.stab_dy_mm += dy_mm;
                    if self.stab_dx_mm.hypot(self.stab_dy_mm) < self.cfg.click_deadzone_mm {
                        // Keep history fresh while suppressing click tremor
                        self.push_history(now_us, s.x_mm, s.y_mm);
                        self.update_telemetry();
                        return;
                    } else {
                        // Deliberate movement broke out of stabilization: emit accumulated delta so zero aim is lost!
                        emit_dx = self.stab_dx_mm;
                        emit_dy = self.stab_dy_mm;
                        self.stab_dx_mm = 0.0;
                        self.stab_dy_mm = 0.0;
                        self.stab_until_us = 0;
                    }
                }

                self.push_history(now_us, s.x_mm, s.y_mm);
                if step >= 0.05 {
                    self.last_sample_us = now_us;
                    self.handoff_dist_mm += step;
                }

                self.emit_motion_mm(emit_dx, emit_dy, out);
            }
        }

        self.update_telemetry();
    }

    fn choose_click_button(&self) -> u16 {
        let width_mm = self.pad.width_mm();
        let height_mm = self.pad.height_mm();

        // 1. Check anchor touches (ignoring palms and edge-suppressed touches).
        let anchors: Vec<&Slot> = self
            .slots
            .iter()
            .filter(|s| s.is_anchor_touch())
            .collect();
        let aims: Vec<&Slot> = self
            .slots
            .iter()
            .filter(|s| s.is_aim_finger())
            .collect();

        if !anchors.is_empty() {
            if !aims.is_empty() {
                let anchor = anchors
                    .iter()
                    .max_by_key(|s| s.down_time_us)
                    .copied()
                    .unwrap();
                // Dedicated thumb anchor clicking while index aims: left of split = LMB, right = RMB.
                return if anchor.x_mm < width_mm * self.cfg.anchor_split_x_frac {
                    BTN_LEFT
                } else {
                    BTN_RIGHT
                };
            } else {
                // Two-finger click inside bottom strip still gives RMB (matches desktop expectation)
                if anchors.len() >= 2 {
                    let min_t = anchors.iter().map(|s| s.down_time_us).min().unwrap();
                    let max_t = anchors.iter().map(|s| s.down_time_us).max().unwrap();
                    if max_t - min_t <= 150_000 {
                        return if anchors.len() >= 3 {
                            BTN_MIDDLE
                        } else {
                            BTN_RIGHT
                        };
                    }
                }
                let anchor = anchors
                    .iter()
                    .max_by_key(|s| s.down_time_us)
                    .copied()
                    .unwrap();
                // Single stationary finger clicking in bottom strip: right-click zone triggers RMB.
                if self.cfg.right_click_zone
                    && anchor.start_x_mm >= width_mm * self.cfg.right_click_x_frac
                    && anchor.start_y_mm >= height_mm * self.cfg.right_click_y_frac
                {
                    return BTN_RIGHT;
                }
                return BTN_LEFT;
            }
        }

        // 2. No anchors: multi-finger simultaneous click in the main area.
        if aims.len() >= 3 {
            let min_t = aims.iter().map(|s| s.down_time_us).min().unwrap();
            let max_t = aims.iter().map(|s| s.down_time_us).max().unwrap();
            if max_t - min_t <= 150_000 {
                return BTN_MIDDLE;
            }
        }
        if aims.len() == 2 && (aims[0].down_time_us - aims[1].down_time_us).abs() <= 150_000 {
            return BTN_RIGHT;
        }

        // 3. Single aiming finger (even if it swiped into the lower-right area) ALWAYS fires LMB.
        BTN_LEFT
    }

    fn emit_scroll(&mut self, out: &mut Vec<OutEvent>) {
        let sign = if self.cfg.natural_scroll { 1.0 } else { -1.0 };
        let hi_res_delta = sign * (self.scroll_accum_y_mm / self.cfg.scroll_mm_per_detent) * 120.0;
        self.scroll_accum_y_mm = 0.0;
        self.scroll_hi_res_rem += hi_res_delta;

        let hi_res = self.scroll_hi_res_rem.trunc() as i32;
        if hi_res != 0 {
            self.scroll_hi_res_rem -= hi_res as f64;
            self.scroll_detent_rem += hi_res;
            let wheel = self.scroll_detent_rem / 120;
            self.scroll_detent_rem %= 120;
            out.push(OutEvent::Scroll {
                wheel,
                wheel_hi_res: hi_res,
            });
        }
    }

    fn emit_motion_mm(&mut self, dx_mm: f64, dy_mm: f64, out: &mut Vec<OutEvent>) {
        let raw_dx = dx_mm * self.cfg.sensitivity;
        let raw_dy = dy_mm * self.cfg.sensitivity * self.cfg.vertical_scale;

        self.rem_x += raw_dx;
        self.rem_y += raw_dy;

        let ix = self.rem_x.trunc() as i32;
        let iy = self.rem_y.trunc() as i32;

        if ix != 0 || iy != 0 {
            self.rem_x -= ix as f64;
            self.rem_y -= iy as f64;
            out.push(OutEvent::RelMove { dx: ix, dy: iy });
        }
    }

    fn try_launch_coast(&mut self, t_lift_us: i64, out: &mut Vec<OutEvent>) {
        if self.scroll_suppress_launch || self.hist_len < 2 {
            return;
        }

        // Handoff suppression expires after 3 mm travel OR 60 ms so finger-walking can still flick!
        if self.handoff_suppress_until_us > 0
            && t_lift_us < self.handoff_suppress_until_us
            && self.handoff_dist_mm < 3.0
        {
            return;
        }

        // 1. Adaptive dwell / stop-before-lift detection measured from last moving sample.
        let dwell_limit_us = ((self.cfg.dwell_cancel_ms * 1000.0) as i64)
            .max((self.est_frame_us * 1.85) as i64);
        let dwell_us = t_lift_us - self.last_sample_us;
        if dwell_us > dwell_limit_us {
            self.telemetry.dwell_cancel_count += 1;
            return;
        }

        let samples = self.ordered_history();
        if samples.len() < 2 {
            return;
        }

        // 2. Windowed recent swipe path length (last 60 ms) so long slow drags don't bypass min_flick_distance.
        let recent_60: Vec<Sample> = samples
            .iter()
            .copied()
            .filter(|s| s.time_us >= t_lift_us - 60_000)
            .collect();
        if recent_60.len() < 2 {
            return;
        }
        let mut recent_path = 0.0;
        for pair in recent_60.windows(2) {
            recent_path += (pair[1].x_mm - pair[0].x_mm).hypot(pair[1].y_mm - pair[0].y_mm);
        }
        if recent_path < self.cfg.min_flick_distance_mm {
            return;
        }

        let win_us = (self.cfg.velocity_window_ms * 1000.0) as i64;
        let recent: Vec<Sample> = samples
            .iter()
            .copied()
            .filter(|s| s.time_us >= t_lift_us - win_us)
            .collect();
        if recent.len() < 2 {
            return;
        }

        // 3. Two-segment braking detection INCLUDING the final pre-lift sample:
        //    Cancels deliberate deceleration (e.g. 400 -> 125 -> 12 mm/s) while ignoring single-frame peel-off spikes.
        let mut seg_speeds: Vec<f64> = Vec::with_capacity(recent.len());
        for pair in recent.windows(2) {
            let dt = (pair[1].time_us - pair[0].time_us) as f64 / 1_000_000.0;
            if dt >= 0.002 {
                let d = (pair[1].x_mm - pair[0].x_mm).hypot(pair[1].y_mm - pair[0].y_mm);
                seg_speeds.push(d / dt);
            }
        }
        if seg_speeds.len() >= 2 {
            let peak = seg_speeds
                .iter()
                .copied()
                .fold(0.0_f64, |a, b| a.max(b));
            let s_last = seg_speeds[seg_speeds.len() - 1];
            let s_prev = seg_speeds[seg_speeds.len() - 2];
            if peak > 1e-3 && s_prev < 0.60 * peak && s_last < 0.40 * peak {
                self.telemetry.dwell_cancel_count += 1;
                return;
            }
        }

        // 4. Frame-based lift-off trim (drops final `liftoff_trim_frames` samples when enough history exists).
        let trim = self.cfg.liftoff_trim_frames;
        let window: &[Sample] = if trim > 0 && recent.len() >= 2 + trim {
            &recent[..recent.len() - trim]
        } else {
            &recent[..]
        };

        if window.len() < 2 {
            return;
        }
        let span_s = (window.last().unwrap().time_us - window.first().unwrap().time_us) as f64
            / 1_000_000.0;
        if span_s < 0.004 {
            return;
        }

        let w_disp = (window.last().unwrap().x_mm - window.first().unwrap().x_mm)
            .hypot(window.last().unwrap().y_mm - window.first().unwrap().y_mm);
        if w_disp < self.cfg.min_flick_distance_mm * 0.45 {
            return;
        }

        // 5. Exponentially recency-weighted linear regression (tau = 20 ms)
        let t_end = window.last().unwrap().time_us;
        let tau_us = 20_000.0;
        let mut sw = 0.0;
        let mut st = 0.0;
        let mut sx = 0.0;
        let mut sy = 0.0;

        for s in window {
            let age = (t_end - s.time_us).max(0) as f64;
            let w = (-age / tau_us).exp();
            let t_s = (s.time_us - t_end) as f64 / 1_000_000.0;
            sw += w;
            st += w * t_s;
            sx += w * s.x_mm;
            sy += w * s.y_mm;
        }

        if sw <= 1e-9 {
            return;
        }
        let mean_t = st / sw;
        let mean_x = sx / sw;
        let mean_y = sy / sw;

        let mut var_t = 0.0;
        let mut cov_tx = 0.0;
        let mut cov_ty = 0.0;
        for s in window {
            let age = (t_end - s.time_us).max(0) as f64;
            let w = (-age / tau_us).exp();
            let dt = (s.time_us - t_end) as f64 / 1_000_000.0 - mean_t;
            var_t += w * dt * dt;
            cov_tx += w * dt * (s.x_mm - mean_x);
            cov_ty += w * dt * (s.y_mm - mean_y);
        }

        if var_t <= 1e-9 {
            return;
        }

        let mut vx = cov_tx / var_t;
        let mut vy = cov_ty / var_t;

        // 6. Smoothstep launch ramp (eliminates launch-threshold cliff on slow repositions!)
        let raw_speed = vx.hypot(vy);
        if raw_speed <= self.cfg.launch_ramp_min {
            return;
        }
        let ramp_t = ((raw_speed - self.cfg.launch_ramp_min)
            / (self.cfg.launch_ramp_max - self.cfg.launch_ramp_min).max(1.0))
        .clamp(0.0, 1.0);
        let smooth = ramp_t * ramp_t * (3.0 - 2.0 * ramp_t);
        let launch_scale = smooth * self.cfg.flick_gain;

        vx *= launch_scale;
        vy *= launch_scale;

        // 7. Optional launch-time horizon assist (keeps coast straight while reducing tiny horizontal-flick arc drift)
        if self.cfg.horizon_snap_deg > 0.0 {
            let angle_deg = vy.abs().atan2(vx.abs()).to_degrees();
            if angle_deg < self.cfg.horizon_snap_deg {
                vy *= self.cfg.horizon_snap_scale;
            }
        }

        let speed = vx.hypot(vy);
        if speed <= self.cfg.stop_speed {
            return;
        }
        if speed > self.cfg.max_launch_speed {
            let scale = self.cfg.max_launch_speed / speed;
            vx *= scale;
            vy *= scale;
        }

        self.coast_vx = vx;
        self.coast_vy = vy;
        self.coast_haptic_accum_mm = 0.0;
        self.telemetry.last_launch_speed_mm_s = vx.hypot(vy);
        self.telemetry.launch_count += 1;

        // 8. Seamless causal lift handoff: bridge the touchpad inter-frame gap across
        //    arbitrary 120 Hz VSync phases without either a sharp dip or a double-count spike.
        let lead_dt = (0.375 * self.est_frame_us / 1_000_000.0).clamp(0.002, 0.004);
        self.integrate_coast_step(lead_dt, out);
        if self.coast_vx.hypot(self.coast_vy) <= self.cfg.stop_speed {
            self.stop_coasting(false);
        } else {
            self.last_tick_us = Some(t_lift_us);
        }
        self.update_telemetry();
    }

    fn stop_coasting(&mut self, by_touch_brake: bool) {
        if by_touch_brake && self.is_coasting() {
            self.telemetry.brake_count += 1;
        }
        self.coast_vx = 0.0;
        self.coast_vy = 0.0;
        self.coast_haptic_accum_mm = 0.0;
        self.rem_x = 0.0;
        self.rem_y = 0.0;
        self.update_telemetry();
    }

    fn push_history(&mut self, time_us: i64, x_mm: f64, y_mm: f64) {
        self.history[self.hist_head] = Sample {
            time_us,
            x_mm,
            y_mm,
        };
        self.hist_head = (self.hist_head + 1) % HISTORY_CAP;
        if self.hist_len < HISTORY_CAP {
            self.hist_len += 1;
        }
    }

    fn clear_history(&mut self) {
        self.hist_len = 0;
        self.hist_head = 0;
    }

    fn ordered_history(&self) -> Vec<Sample> {
        let mut out = Vec::with_capacity(self.hist_len);
        if self.hist_len == 0 {
            return out;
        }
        let start = if self.hist_len < HISTORY_CAP {
            0
        } else {
            self.hist_head
        };
        for i in 0..self.hist_len {
            out.push(self.history[(start + i) % HISTORY_CAP]);
        }
        out
    }

    fn aim_finger_count(&self) -> usize {
        self.slots.iter().filter(|s| s.is_aim_finger()).count()
    }

    fn anchor_count(&self) -> usize {
        self.slots.iter().filter(|s| s.is_anchor_touch()).count()
    }

    fn aim_slots(&self) -> Vec<usize> {
        self.slots
            .iter()
            .enumerate()
            .filter_map(|(i, s)| s.is_aim_finger().then_some(i))
            .collect()
    }

    fn find_aim_slot(&self, exclude: Option<usize>) -> Option<usize> {
        self.slots
            .iter()
            .enumerate()
            .filter(|&(i, s)| Some(i) != exclude && s.is_aim_finger())
            .min_by_key(|&(_, s)| s.down_time_us)
            .map(|(i, _)| i)
    }

    fn update_telemetry(&mut self) {
        self.telemetry.coast_vx_mm_s = self.coast_vx;
        self.telemetry.coast_vy_mm_s = self.coast_vy;
        self.telemetry.is_coasting = self.is_coasting();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn send_touch_frame(
        eng: &mut TrackballEngine,
        t_us: i64,
        slot: i32,
        tid: Option<i32>,
        x_mm: Option<f64>,
        y_mm: Option<f64>,
        tool: Option<i32>,
        out: &mut Vec<OutEvent>,
    ) {
        eng.handle_event(
            RawEvent {
                time_us: t_us,
                ev_type: EV_ABS,
                code: ABS_MT_SLOT,
                value: slot,
            },
            out,
        );
        if let Some(id) = tid {
            eng.handle_event(
                RawEvent {
                    time_us: t_us,
                    ev_type: EV_ABS,
                    code: ABS_MT_TRACKING_ID,
                    value: id,
                },
                out,
            );
        }
        if let Some(x) = x_mm {
            eng.handle_event(
                RawEvent {
                    time_us: t_us,
                    ev_type: EV_ABS,
                    code: ABS_MT_POSITION_X,
                    value: (x * 24.0).round() as i32,
                },
                out,
            );
        }
        if let Some(y) = y_mm {
            eng.handle_event(
                RawEvent {
                    time_us: t_us,
                    ev_type: EV_ABS,
                    code: ABS_MT_POSITION_Y,
                    value: (y * 24.0).round() as i32,
                },
                out,
            );
        }
        if let Some(tt) = tool {
            eng.handle_event(
                RawEvent {
                    time_us: t_us,
                    ev_type: EV_ABS,
                    code: ABS_MT_TOOL_TYPE,
                    value: tt,
                },
                out,
            );
        }
        eng.handle_event(
            RawEvent {
                time_us: t_us,
                ev_type: EV_SYN,
                code: SYN_REPORT,
                value: 0,
            },
            out,
        );
    }

    #[test]
    fn flick_launches_coast_and_catch_stops_immediately() {
        let mut eng = TrackballEngine::new(Config::default(), TouchpadInfo::default());
        let mut out = Vec::new();

        for i in 0..=9 {
            let t = i * 8_000;
            let x = 25.0 + (i as f64) * 3.2; // 400 mm/s
            send_touch_frame(
                &mut eng,
                t,
                0,
                if i == 0 { Some(1) } else { None },
                Some(x),
                Some(36.0),
                None,
                &mut out,
            );
        }
        send_touch_frame(&mut eng, 80_000, 0, Some(-1), None, None, None, &mut out);
        assert!(eng.is_coasting(), "expected coasting after 400 mm/s flick");
        assert!(
            (eng.telemetry.last_launch_speed_mm_s - 400.0).abs() < 40.0,
            "launch speed was {}",
            eng.telemetry.last_launch_speed_mm_s
        );

        let mut coast_dx = 0;
        let mut t = 80_000;
        for _ in 0..48 {
            t += 2_083;
            out.clear();
            eng.tick(t, &mut out);
            for ev in &out {
                if let OutEvent::RelMove { dx, .. } = ev {
                    coast_dx += dx;
                }
            }
        }
        assert!(coast_dx > 400, "expected substantial coasting, got {coast_dx}");

        out.clear();
        send_touch_frame(
            &mut eng,
            t + 2_000,
            0,
            Some(2),
            Some(80.0),
            Some(20.0),
            None,
            &mut out,
        );
        assert!(!eng.is_coasting(), "expected immediate stop on touch-down");
        assert_eq!(eng.telemetry.brake_count, 1);
        assert!(
            !out.iter().any(|e| matches!(e, OutEvent::RelMove { .. })),
            "touch-down catch must not emit jump delta"
        );
    }

    #[test]
    fn aim_pause_then_lift_does_not_coast() {
        let mut eng = TrackballEngine::new(Config::default(), TouchpadInfo::default());
        let mut out = Vec::new();

        for i in 0..=6 {
            let t = i * 8_000;
            let x = 25.0 + (i as f64) * 3.0;
            send_touch_frame(
                &mut eng,
                t,
                0,
                if i == 0 { Some(1) } else { None },
                Some(x),
                Some(36.0),
                None,
                &mut out,
            );
        }
        // Clean 16 ms pause before lift
        send_touch_frame(
            &mut eng,
            48_000 + 16_000,
            0,
            Some(-1),
            None,
            None,
            None,
            &mut out,
        );
        assert!(!eng.is_coasting(), "16ms paused lift must not coast");
    }

    #[test]
    fn palm_does_not_move_or_brake() {
        let mut eng = TrackballEngine::new(Config::default(), TouchpadInfo::default());
        let mut out = Vec::new();

        send_touch_frame(
            &mut eng,
            0,
            0,
            Some(1),
            Some(40.0),
            Some(30.0),
            Some(MT_TOOL_PALM),
            &mut out,
        );
        send_touch_frame(&mut eng, 8_000, 0, None, Some(55.0), Some(30.0), None, &mut out);
        assert!(out.is_empty(), "palm must not produce movement");
    }

    #[test]
    fn syn_dropped_preserves_held_button() {
        let mut eng = TrackballEngine::new(Config::default(), TouchpadInfo::default());
        let mut out = Vec::new();
        send_touch_frame(&mut eng, 0, 0, Some(1), Some(40.0), Some(30.0), None, &mut out);
        eng.handle_event(
            RawEvent {
                time_us: 8_000,
                ev_type: EV_KEY,
                code: BTN_LEFT,
                value: 1,
            },
            &mut out,
        );
        eng.handle_event(
            RawEvent {
                time_us: 8_000,
                ev_type: EV_SYN,
                code: SYN_REPORT,
                value: 0,
            },
            &mut out,
        );
        assert!(out.contains(&OutEvent::Button {
            code: BTN_LEFT,
            pressed: true
        }));

        // SYN_DROPPED arrives while button is still held; resync triggers on the terminating SYN_REPORT
        out.clear();
        eng.handle_event(
            RawEvent {
                time_us: 16_000,
                ev_type: EV_SYN,
                code: SYN_DROPPED,
                value: 0,
            },
            &mut out,
        );
        assert!(!eng.take_needs_resync(), "must wait until terminating SYN_REPORT");
        eng.handle_event(
            RawEvent {
                time_us: 16_000,
                ev_type: EV_SYN,
                code: SYN_REPORT,
                value: 0,
            },
            &mut out,
        );
        assert!(eng.take_needs_resync());
        assert!(out.is_empty(), "SYN_DROPPED must not prematurely release held button");

        let mut hw = [ResyncSlot {
            tracking_id: -1,
            x: 0,
            y: 0,
            tool_type: 0,
        }; MAX_SLOTS];
        hw[0] = ResyncSlot {
            tracking_id: 1,
            x: 960,
            y: 720,
            tool_type: 0,
        };
        eng.resync_state(16_000, 0, true, &hw, &mut out);
        assert!(out.is_empty(), "resync with held button must keep button held");
    }
}
