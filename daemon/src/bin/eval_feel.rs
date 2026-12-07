use trackball_pad::config::Config;
use trackball_pad::engine::{
    OutEvent, RawEvent, TouchpadInfo, TrackballEngine, ABS_MT_POSITION_X, ABS_MT_POSITION_Y,
    ABS_MT_SLOT, ABS_MT_TOOL_TYPE, ABS_MT_TRACKING_ID, BTN_LEFT, BTN_RIGHT, EV_ABS, EV_KEY,
    EV_SYN, MT_TOOL_PALM, SYN_REPORT,
};

const PAD_FRAME_US: i64 = 8_000; // 125 Hz PIXA3854 report rate
const TICK_US: i64 = 2_083; // 480 Hz physics tick (4x 120 Hz display)

struct SimRunner {
    eng: TrackballEngine,
    pad: TouchpadInfo,
    now_us: i64,
    next_tick_us: i64,
    next_tid: i32,
    log: Vec<(i64, OutEvent)>,
}

impl SimRunner {
    fn new(cfg: Config) -> Self {
        Self::new_with_tick_phase(cfg, 731) // Deliberately unaligned with 8000 us touchpad frames!
    }

    fn new_with_tick_phase(cfg: Config, tick_phase_us: i64) -> Self {
        let pad = TouchpadInfo::default();
        Self {
            eng: TrackballEngine::new(cfg, pad),
            pad,
            now_us: 0,
            next_tick_us: tick_phase_us,
            next_tid: 1,
            log: Vec::new(),
        }
    }

    fn alloc_tid(&mut self) -> i32 {
        let t = self.next_tid;
        self.next_tid += 1;
        t
    }

    fn quant_x(&self, x_mm: f64) -> i32 {
        (x_mm * self.pad.res_x)
            .round()
            .clamp(0.0, self.pad.max_x as f64) as i32
    }

    fn quant_y(&self, y_mm: f64) -> i32 {
        (y_mm * self.pad.res_y)
            .round()
            .clamp(0.0, self.pad.max_y as f64) as i32
    }

    fn emit_raw(&mut self, ev_type: u16, code: u16, value: i32) {
        let mut out = Vec::new();
        self.eng.handle_event(
            RawEvent {
                time_us: self.now_us,
                ev_type,
                code,
                value,
            },
            &mut out,
        );
        for e in out {
            self.log.push((self.now_us, e));
        }
    }

    fn syn(&mut self) {
        self.emit_raw(EV_SYN, SYN_REPORT, 0);
    }

    fn touch_down(&mut self, slot: i32, x_mm: f64, y_mm: f64, tool: i32) -> i32 {
        let tid = self.alloc_tid();
        self.emit_raw(EV_ABS, ABS_MT_SLOT, slot);
        self.emit_raw(EV_ABS, ABS_MT_TRACKING_ID, tid);
        self.emit_raw(EV_ABS, ABS_MT_POSITION_X, self.quant_x(x_mm));
        self.emit_raw(EV_ABS, ABS_MT_POSITION_Y, self.quant_y(y_mm));
        if tool != 0 {
            self.emit_raw(EV_ABS, ABS_MT_TOOL_TYPE, tool);
        }
        tid
    }

    fn touch_move(&mut self, slot: i32, x_mm: f64, y_mm: f64) {
        self.emit_raw(EV_ABS, ABS_MT_SLOT, slot);
        self.emit_raw(EV_ABS, ABS_MT_POSITION_X, self.quant_x(x_mm));
        self.emit_raw(EV_ABS, ABS_MT_POSITION_Y, self.quant_y(y_mm));
    }

    fn touch_up(&mut self, slot: i32) {
        self.emit_raw(EV_ABS, ABS_MT_SLOT, slot);
        self.emit_raw(EV_ABS, ABS_MT_TRACKING_ID, -1);
    }

    fn click_phys(&mut self, pressed: bool) {
        self.emit_raw(EV_KEY, BTN_LEFT, if pressed { 1 } else { 0 });
    }

    /// Advance time by `dur_us`, firing unaligned 480 Hz physics ticks strictly on their own clock.
    fn advance(&mut self, dur_us: i64) {
        let target = self.now_us + dur_us;
        while self.next_tick_us <= target {
            if self.next_tick_us > self.now_us {
                self.now_us = self.next_tick_us;
                let mut out = Vec::new();
                self.eng.tick(self.now_us, &mut out);
                for e in out {
                    self.log.push((self.now_us, e));
                }
            }
            self.next_tick_us += TICK_US;
        }
        self.now_us = target;
    }

    fn sum_rel_since_idx(&self, start_idx: usize) -> (i32, i32) {
        let mut sx = 0;
        let mut sy = 0;
        for &(_, ev) in &self.log[start_idx..] {
            if let OutEvent::RelMove { dx, dy } = ev {
                sx += dx;
                sy += dy;
            }
        }
        (sx, sy)
    }

    fn sum_rel_in_range(&self, t0: i64, t1: i64) -> (i32, i32) {
        let mut sx = 0;
        let mut sy = 0;
        for &(t, ev) in &self.log {
            if t >= t0 && t <= t1 {
                if let OutEvent::RelMove { dx, dy } = ev {
                    sx += dx;
                    sy += dy;
                }
            }
        }
        (sx, sy)
    }

    fn frames_120hz(&self, t0: i64, t1: i64) -> Vec<(i32, i32)> {
        let frame_us = 8_333i64;
        let n = (((t1 - t0).max(0)) / frame_us + 1) as usize;
        let mut buckets = vec![(0i32, 0i32); n];
        for &(t, ev) in &self.log {
            if t >= t0 && t <= t1 {
                if let OutEvent::RelMove { dx, dy } = ev {
                    let idx = ((t - t0) / frame_us) as usize;
                    if idx < buckets.len() {
                        buckets[idx].0 += dx;
                        buckets[idx].1 += dy;
                    }
                }
            }
        }
        buckets
    }

    fn last_motion_time_in(&self, t0: i64, t1: i64) -> Option<i64> {
        self.log
            .iter()
            .rev()
            .find(|&&(t, ev)| t >= t0 && t <= t1 && matches!(ev, OutEvent::RelMove { .. }))
            .map(|&(t, _)| t)
    }
}

fn check(name: &str, cond: bool, detail: &str, failures: &mut Vec<String>) {
    if cond {
        println!("  [PASS] {name}: {detail}");
    } else {
        println!("  [FAIL] {name}: {detail}");
        failures.push(format!("{name}: {detail}"));
    }
}

fn run_flick_scenario(
    label: &str,
    cfg: &Config,
    target_speed_mm_s: f64,
    angle_deg: f64,
    swipe_mm: f64,
    liftoff_spike_mm: (f64, f64),
    print_curve: bool,
) -> (i32, i32, f64) {
    let mut sim = SimRunner::new(cfg.clone());
    let rad = angle_deg.to_radians();
    let dir_x = rad.cos();
    let dir_y = rad.sin();

    let mut x = 22.0;
    let mut y = 36.0;
    let t_start = sim.now_us;
    sim.touch_down(0, x, y, 0);
    sim.syn();

    let mut traveled = 0.0;
    let mut frame_idx = 0;
    while traveled < swipe_mm {
        sim.advance(PAD_FRAME_US);
        let speed_frac = match frame_idx {
            0 => 0.50,
            1 => 0.85,
            _ => 1.00,
        };
        let step = target_speed_mm_s * speed_frac * (PAD_FRAME_US as f64 / 1_000_000.0);
        x += dir_x * step;
        y += dir_y * step;
        traveled += step;
        sim.touch_move(0, x, y);
        sim.syn();
        frame_idx += 1;
    }

    if liftoff_spike_mm.0 != 0.0 || liftoff_spike_mm.1 != 0.0 {
        sim.advance(PAD_FRAME_US);
        x += liftoff_spike_mm.0;
        y += liftoff_spike_mm.1;
        sim.touch_move(0, x, y);
        sim.syn();
    }

    let idx_before_lift = sim.log.len();
    sim.advance(PAD_FRAME_US);
    let t_lift = sim.now_us;
    sim.touch_up(0);
    sim.syn();

    let launch_speed = sim.eng.telemetry.last_launch_speed_mm_s;
    let (direct_x, direct_y) = sim.log[..idx_before_lift].iter().fold((0, 0), |(ax, ay), &(_, ev)| {
        if let OutEvent::RelMove { dx, dy } = ev {
            (ax + dx, ay + dy)
        } else {
            (ax, ay)
        }
    });

    sim.advance(2_000_000);
    let t_end = sim.now_us;
    let (coast_x, coast_y) = sim.sum_rel_since_idx(idx_before_lift);
    let coast_last_t = sim.last_motion_time_in(t_lift, t_end).unwrap_or(t_lift);
    let coast_dur_ms = (coast_last_t - t_lift) as f64 / 1000.0;

    // Measure 120 Hz frame curve INCLUDING across the lift transition!
    let frames_around_lift = sim.frames_120hz(t_lift - 25_000, coast_last_t);
    let lift_bucket = (25_000 / 8_333) as usize;
    let pre_lift_mag = frames_around_lift
        .get(lift_bucket.saturating_sub(1))
        .map_or(0.0, |&(dx, dy)| (dx as f64).hypot(dy as f64));
    let lift_frame_mag = frames_around_lift
        .get(lift_bucket)
        .map_or(0.0, |&(dx, dy)| (dx as f64).hypot(dy as f64));

    let frames = sim.frames_120hz(t_lift, coast_last_t);
    let mut crawl_frames = 0usize;
    for &(dx, dy) in frames.iter().rev() {
        if (dx as f64).hypot(dy as f64) <= 1.5 {
            crawl_frames += 1;
        } else {
            break;
        }
    }
    let tail_crawl_ms = crawl_frames as f64 * 8.333;

    let total_x = direct_x + coast_x;
    let total_y = direct_y + coast_y;
    let ratio = if direct_x != 0 {
        coast_x as f64 / direct_x as f64
    } else {
        0.0
    };
    let approx_deg = (total_x as f64) / (3000.0 / 180.0);

    println!("--- [{label}] ---");
    println!(
        "  Input: speed={target_speed_mm_s:.0} mm/s angle={angle_deg:.1}° swipe={swipe_mm:.1} mm ({frame_idx} frames)"
    );
    println!(
        "  Launch: detected={launch_speed:.1} mm/s coast_dur={coast_dur_ms:.0} ms tail_crawl={tail_crawl_ms:.0} ms pre_lift_120Hz={pre_lift_mag:.0} lift_120Hz={lift_frame_mag:.0}"
    );
    println!(
        "  Counts: direct=({direct_x},{direct_y}) coast=({coast_x},{coast_y}) [coast/direct={ratio:.2}x] total=({total_x},{total_y}) [~{approx_deg:.0}°]"
    );

    if print_curve && !frames.is_empty() {
        println!("  120 Hz coast curve (every ~16.7ms):");
        for (i, &(dx, dy)) in frames.iter().enumerate().step_by(2).take(26) {
            let mag = (dx as f64).hypot(dy as f64);
            let bar_len = (mag / 2.5).round().min(40.0) as usize;
            println!(
                "    t+{:4.0}ms | dx={:3} dy={:3} | {}",
                i as f64 * 8.333,
                dx,
                dy,
                "#".repeat(bar_len)
            );
        }
    }
    let _ = t_start;
    (coast_x, coast_y, coast_dur_ms)
}

/// Adversarial Suite 1: Resting thumb + aiming index (Probes C, C2, C3, F, F2)
fn suite_resting_thumb(cfg: &Config, failures: &mut Vec<String>) {
    println!("=== [ADVERSARIAL 1: Resting Thumb Anchor + Index Aim/Flick/Fire] ===");
    let mut sim = SimRunner::new(cfg.clone());
    // Thumb rests in bottom-left anchor zone (25, 64)
    sim.touch_down(0, 25.0, 64.0, 0);
    sim.syn();
    sim.advance(40_000);

    // 1a. Index lands & flicks 35 mm right while thumb jitters ±1 sensor unit (0.042 mm)
    let mut ix = 30.0;
    let idx0 = sim.log.len();
    sim.touch_down(1, ix, 32.0, 0);
    sim.syn();
    for step_i in 1..=10 {
        sim.advance(PAD_FRAME_US);
        ix += 3.5; // 437.5 mm/s
        let jitter = if step_i % 2 == 0 { 0.042 } else { -0.042 };
        sim.touch_move(0, 25.0 + jitter, 64.0 + jitter);
        sim.touch_move(1, ix, 32.0);
        sim.syn();
    }
    let (direct_x, _) = sim.sum_rel_since_idx(idx0);
    let idx_lift = sim.log.len();
    sim.advance(PAD_FRAME_US);
    sim.touch_up(1);
    sim.syn();
    sim.advance(1_000_000);
    let (coast_x, _) = sim.sum_rel_since_idx(idx_lift);
    let expected_direct = (35.0 * cfg.sensitivity).round() as i32;
    let direct_err_pct = ((direct_x - expected_direct).abs() as f64 / expected_direct as f64) * 100.0;
    check(
        "Thumb resting + index flick direct 1:1",
        direct_err_pct <= 5.0,
        &format!("direct_x={direct_x} expected={expected_direct} (err={direct_err_pct:.1}%)"),
        failures,
    );
    check(
        "Thumb resting + index flick launches coast",
        sim.eng.telemetry.launch_count == 1 && coast_x > 800,
        &format!("launches={} coast_x={coast_x}", sim.eng.telemetry.launch_count),
        failures,
    );

    // 1b. Thumb HOLDS click (firing!) while index flicks 35 mm right
    sim.click_phys(true);
    sim.syn();
    sim.advance(50_000);
    let launches_before = sim.eng.telemetry.launch_count;
    let mut ix2 = 30.0;
    sim.touch_down(1, ix2, 32.0, 0);
    sim.syn();
    for _ in 1..=10 {
        sim.advance(PAD_FRAME_US);
        ix2 += 3.5;
        sim.touch_move(1, ix2, 32.0);
        sim.syn();
    }
    let idx_fire_lift = sim.log.len();
    sim.advance(PAD_FRAME_US);
    sim.touch_up(1);
    sim.syn();
    sim.advance(800_000);
    let (fire_coast_x, _) = sim.sum_rel_since_idx(idx_fire_lift);
    sim.click_phys(false);
    sim.syn();
    check(
        "Thumb holding fire + index flick coasts while firing",
        sim.eng.telemetry.launch_count == launches_before + 1 && fire_coast_x > 800,
        &format!("launches={} fire_coast_x={fire_coast_x}", sim.eng.telemetry.launch_count),
        failures,
    );

    // 1c. Index pitch-aims down 32 mm while resting thumb jitters ±1 sensor unit (Probe F2)
    sim.advance(50_000);
    let idx_pitch = sim.log.len();
    let mut iy = 18.0;
    sim.touch_down(1, 55.0, iy, 0);
    sim.syn();
    for step_i in 1..=32 {
        sim.advance(PAD_FRAME_US);
        iy += 1.0;
        let jitter = if step_i % 2 == 0 { 0.042 } else { -0.042 };
        sim.touch_move(0, 25.0, 64.0 + jitter);
        sim.touch_move(1, 55.0, iy);
        sim.syn();
    }
    let (_, pitch_y) = sim.sum_rel_since_idx(idx_pitch);
    let scroll_units: i32 = sim.log[idx_pitch..]
        .iter()
        .map(|&(_, ev)| match ev {
            OutEvent::Scroll { wheel_hi_res, .. } => wheel_hi_res.abs(),
            _ => 0,
        })
        .sum();
    let expected_pitch = (32.0 * cfg.sensitivity * cfg.vertical_scale).round() as i32;
    let pitch_err_pct = ((pitch_y - expected_pitch).abs() as f64 / expected_pitch as f64) * 100.0;
    check(
        "Pitch aim 32mm w/ jittering thumb: zero ghost scroll & 1:1 pitch",
        scroll_units == 0 && pitch_err_pct <= 5.0,
        &format!("pitch_y={pitch_y}/{expected_pitch} (err={pitch_err_pct:.1}%) scroll={scroll_units}"),
        failures,
    );

    // 1d. Opus v2 blocker #1: Rolling thumb (3.2 mm shift during hard press) while holding fire & index flicks!
    {
        let mut s2 = SimRunner::new(cfg.clone());
        let mut tx = 25.0;
        let mut ty = 64.0;
        s2.touch_down(0, tx, ty, 0);
        s2.click_phys(true);
        s2.syn();
        s2.advance(30_000);
        let mut ix = 30.0;
        s2.touch_down(1, ix, 30.0, 0);
        s2.syn();
        // Thumb rolls 3.4 mm over 320 ms while holding fire, then index flicks 35 mm right!
        for i in 1..=30 {
            s2.advance(PAD_FRAME_US);
            tx += 0.11;
            ty -= 0.03;
            s2.touch_move(0, tx, ty);
            if i > 20 {
                ix += 3.5;
                s2.touch_move(1, ix, 30.0);
            }
            s2.syn();
        }
        let idx_l = s2.log.len();
        s2.advance(PAD_FRAME_US);
        s2.touch_up(1);
        s2.syn();
        s2.advance(800_000);
        let (cx, _) = s2.sum_rel_since_idx(idx_l);
        check(
            "Rolling thumb (3.4mm shift) while holding fire still lets index launch",
            s2.eng.telemetry.launch_count == 1 && cx > 800,
            &format!("launches={} coast_x={cx}", s2.eng.telemetry.launch_count),
            failures,
        );
    }

    // 1e. Opus v2 blocker #2: Index tracking at 60 mm/s and 25 mm/s during thumb click loses 0 counts!
    {
        let mut s3 = SimRunner::new(cfg.clone());
        s3.touch_down(0, 25.0, 64.0, 0); // thumb anchor
        let mut ix = 40.0;
        s3.touch_down(1, ix, 30.0, 0);
        s3.syn();
        let idx_start = s3.log.len();
        for i in 1..=30 {
            s3.advance(PAD_FRAME_US);
            ix += 0.48; // 60 mm/s -> 14.4 mm total = 288 counts
            s3.touch_move(1, ix, 30.0);
            if i == 10 {
                s3.click_phys(true);
            }
            if i == 20 {
                s3.click_phys(false);
            }
            s3.syn();
        }
        let (dx, _) = s3.sum_rel_since_idx(idx_start);
        check(
            "Index tracking @ 60 mm/s during thumb click loses 0 counts (no hitch)",
            (dx - 288).abs() <= 4,
            &format!("emitted={dx}/288"),
            failures,
        );
    }

    // 1f. Lone anchor upward swipe replays start-to-promotion distance (zero 3 mm dead zone)
    {
        let mut s4 = SimRunner::new(cfg.clone());
        let mut y = 64.0;
        let idx0 = s4.log.len();
        s4.touch_down(0, 55.0, y, 0);
        s4.syn();
        for _ in 1..=10 {
            s4.advance(PAD_FRAME_US);
            y -= 1.0; // 10 mm upward = -200 counts
            s4.touch_move(0, 55.0, y);
            s4.syn();
        }
        let (_, dy) = s4.sum_rel_since_idx(idx0);
        check(
            "Lone upward swipe starting in bottom strip loses 0 dead-zone distance",
            (dy + 200).abs() <= 4,
            &format!("emitted_y={dy}/-200"),
            failures,
        );
    }
}

/// Adversarial Suite 2: Flick then brake & clean pauses (Probes B, B2 + Scenario 6)
fn suite_brake_and_pause(cfg: &Config, failures: &mut Vec<String>) {
    println!("=== [ADVERSARIAL 2: Flick-Then-Brake & Clean Stops (Probes B, B2)] ===");

    // 2a. Probe B2: 400 -> 125 -> 12 mm/s over last 2 frames, then lift
    {
        let mut sim = SimRunner::new(cfg.clone());
        let mut x = 25.0;
        sim.touch_down(0, x, 36.0, 0);
        sim.syn();
        for _ in 0..8 {
            sim.advance(PAD_FRAME_US);
            x += 3.2; // 400 mm/s
            sim.touch_move(0, x, 36.0);
            sim.syn();
        }
        // Two braking frames: 125 mm/s (1.0 mm) then 12 mm/s (0.096 mm)
        sim.advance(PAD_FRAME_US);
        x += 1.0;
        sim.touch_move(0, x, 36.0);
        sim.syn();
        sim.advance(PAD_FRAME_US);
        x += 0.096;
        sim.touch_move(0, x, 36.0);
        sim.syn();

        let idx_lift = sim.log.len();
        sim.advance(PAD_FRAME_US);
        sim.touch_up(0);
        sim.syn();
        sim.advance(600_000);
        let (gx, _) = sim.sum_rel_since_idx(idx_lift);
        check(
            "Braking 400->125->12 mm/s cancels launch",
            sim.eng.telemetry.launch_count == 0 && gx == 0,
            &format!("launches={} ghost_counts={gx}", sim.eng.telemetry.launch_count),
            failures,
        );
    }

    // 2b. Probe B: clean 16 ms and 24 ms stops (no events before lift)
    for &stop_ms in &[16i64, 24i64] {
        let mut sim = SimRunner::new(cfg.clone());
        let mut x = 25.0;
        sim.touch_down(0, x, 36.0, 0);
        sim.syn();
        for _ in 0..8 {
            sim.advance(PAD_FRAME_US);
            x += 3.2;
            sim.touch_move(0, x, 36.0);
            sim.syn();
        }
        let idx_lift = sim.log.len();
        sim.advance(stop_ms * 1_000);
        sim.touch_up(0);
        sim.syn();
        sim.advance(600_000);
        let (gx, _) = sim.sum_rel_since_idx(idx_lift);
        check(
            &format!("Clean {stop_ms}ms stop cancels launch"),
            sim.eng.telemetry.launch_count == 0 && gx == 0,
            &format!("launches={} ghost_counts={gx}", sim.eng.telemetry.launch_count),
            failures,
        );
    }

    // 2c. Scenario 6: Reverse peel-off spike on a real 420 mm/s flick MUST still launch!
    let (cx, _, _) = run_flick_scenario(
        "6. Medium Flick w/ Reverse Peel-Off Spike",
        cfg,
        420.0,
        0.0,
        45.0,
        (-1.0, 0.8),
        false,
    );
    check(
        "Reverse 1-frame peel-off spike still launches real flick",
        cx > 1200,
        &format!("coast_x={cx}"),
        failures,
    );
}

/// Adversarial Suite 3: Fire-button choice (Probes E, E2, E3)
fn suite_button_choice(cfg: &Config, failures: &mut Vec<String>) {
    println!("=== [ADVERSARIAL 3: Fire-Button Choice (Probes E, E2, E3)] ===");

    let run_click = |setup: &dyn Fn(&mut SimRunner)| -> Option<u16> {
        let mut sim = SimRunner::new(cfg.clone());
        setup(&mut sim);
        sim.log.iter().find_map(|&(_, ev)| match ev {
            OutEvent::Button {
                code,
                pressed: true,
            } => Some(code),
            _ => None,
        })
    };

    // E1: index aiming + thumb clicking bottom-left => BTN_LEFT
    let b1 = run_click(&|sim| {
        sim.touch_down(0, 55.0, 30.0, 0);
        sim.syn();
        sim.advance(40_000);
        sim.touch_move(0, 62.0, 30.0);
        sim.syn();
        sim.advance(20_000);
        sim.touch_down(1, 25.0, 63.0, 0);
        sim.click_phys(true);
        sim.syn();
    });
    check(
        "Index aiming + thumb click bottom-left => BTN_LEFT",
        b1 == Some(BTN_LEFT),
        &format!("got={b1:?}"),
        failures,
    );

    // E2: left palm in edge strip + index click => BTN_LEFT
    let b2 = run_click(&|sim| {
        sim.touch_down(0, 3.0, 45.0, 0); // left edge strip
        sim.syn();
        sim.advance(20_000);
        sim.touch_down(1, 55.0, 35.0, 0);
        sim.click_phys(true);
        sim.syn();
    });
    check(
        "Left edge palm + index click => BTN_LEFT",
        b2 == Some(BTN_LEFT),
        &format!("got={b2:?}"),
        failures,
    );

    // E3: lone index swipes to (85, 55) and clicks => BTN_LEFT
    let b3 = run_click(&|sim| {
        sim.touch_down(0, 45.0, 30.0, 0);
        sim.syn();
        for i in 1..=8 {
            sim.advance(PAD_FRAME_US);
            sim.touch_move(0, 45.0 + i as f64 * 5.0, 30.0 + i as f64 * 3.125);
            sim.syn();
        }
        sim.click_phys(true);
        sim.syn();
    });
    check(
        "Lone index swiping into lower-right (85,55) and clicking => BTN_LEFT",
        b3 == Some(BTN_LEFT),
        &format!("got={b3:?}"),
        failures,
    );

    // Two fingers landing together in main area => BTN_RIGHT
    let b4 = run_click(&|sim| {
        sim.touch_down(0, 48.0, 35.0, 0);
        sim.touch_down(1, 64.0, 35.0, 0);
        sim.click_phys(true);
        sim.syn();
    });
    check(
        "Two fingers landing together in main area => BTN_RIGHT",
        b4 == Some(BTN_RIGHT),
        &format!("got={b4:?}"),
        failures,
    );

    // Lone stationary finger in bottom-right zone => BTN_RIGHT
    let b5 = run_click(&|sim| {
        sim.touch_down(0, 96.0, 62.0, 0);
        sim.click_phys(true);
        sim.syn();
    });
    check(
        "Stationary bottom-right zone click => BTN_RIGHT",
        b5 == Some(BTN_RIGHT),
        &format!("got={b5:?}"),
        failures,
    );

    // Two-finger click inside bottom strip => BTN_RIGHT
    let b6 = run_click(&|sim| {
        sim.touch_down(0, 35.0, 62.0, 0);
        sim.touch_down(1, 52.0, 63.0, 0);
        sim.click_phys(true);
        sim.syn();
    });
    check(
        "Two-finger click inside bottom strip => BTN_RIGHT",
        b6 == Some(BTN_RIGHT),
        &format!("got={b6:?}"),
        failures,
    );
}

/// Adversarial Suite 4: Finger-walk + Smoothstep launch threshold sweep (Probes D, A)
fn suite_fingerwalk_and_ramp(cfg: &Config, failures: &mut Vec<String>) {
    println!("=== [ADVERSARIAL 4: Finger-Walk & Smoothstep Ramp Sweep (Probes D, A)] ===");

    // Probe D: Finger A drags, B lands, A lifts, B flicks 30 mm
    {
        let mut sim = SimRunner::new(cfg.clone());
        sim.touch_down(0, 25.0, 35.0, 0);
        sim.syn();
        for i in 1..=6 {
            sim.advance(PAD_FRAME_US);
            sim.touch_move(0, 25.0 + i as f64 * 2.0, 35.0);
            sim.syn();
        }
        // B lands while A is still down
        let mut bx = 30.0;
        sim.advance(PAD_FRAME_US);
        sim.touch_down(1, bx, 35.0, 0);
        sim.syn();
        // A lifts
        sim.advance(PAD_FRAME_US);
        sim.touch_up(0);
        sim.syn();
        // B immediately flicks 30 mm at 375 mm/s
        for _ in 0..10 {
            sim.advance(PAD_FRAME_US);
            bx += 3.0;
            sim.touch_move(1, bx, 35.0);
            sim.syn();
        }
        let idx_lift = sim.log.len();
        sim.advance(PAD_FRAME_US);
        sim.touch_up(1);
        sim.syn();
        sim.advance(1_000_000);
        let (cx, _) = sim.sum_rel_since_idx(idx_lift);
        check(
            "Finger-walk handoff B still launches flick",
            sim.eng.telemetry.launch_count == 1 && cx > 700,
            &format!("launches={} coast_x={cx}", sim.eng.telemetry.launch_count),
            failures,
        );
    }

    // Probe A: Smoothstep threshold sweep 70..=170 mm/s in 5 mm/s steps
    let mut prev_coast = 0i32;
    let mut max_step = 0i32;
    let mut monotonic = true;
    let mut sweep_summary = String::new();
    for speed in (70..=170).step_by(5) {
        let mut sim = SimRunner::new(cfg.clone());
        let mut x = 25.0;
        sim.touch_down(0, x, 36.0, 0);
        sim.syn();
        let step_mm = (speed as f64) * (PAD_FRAME_US as f64 / 1_000_000.0);
        for _ in 0..12 {
            sim.advance(PAD_FRAME_US);
            x += step_mm;
            sim.touch_move(0, x, 36.0);
            sim.syn();
        }
        let idx_lift = sim.log.len();
        sim.advance(PAD_FRAME_US);
        sim.touch_up(0);
        sim.syn();
        sim.advance(1_500_000);
        let (cx, _) = sim.sum_rel_since_idx(idx_lift);
        if cx < prev_coast - 5 {
            monotonic = false;
        }
        max_step = max_step.max(cx - prev_coast);
        if speed % 20 == 10 || speed == 70 || speed == 170 {
            sweep_summary.push_str(&format!("{speed}->{cx} "));
        }
        prev_coast = cx;
    }
    check(
        "Launch threshold sweep (70..170 mm/s) smooth & monotonic (max step <= 120)",
        monotonic && max_step <= 120,
        &format!("monotonic={monotonic} max_step={max_step} samples=[{sweep_summary}]"),
        failures,
    );
}

/// Adversarial Suite 5: Realistic noisy flick + edge start + 45° straightness + mid-coast palm (Probes G, I2, K, L)
fn suite_realistic_flick(cfg: &Config, failures: &mut Vec<String>) {
    println!("=== [ADVERSARIAL 5: Realistic Noisy 45° Edge Flick + Mid-Coast Palm] ===");

    let run_realistic = |with_mid_coast_palm: bool| -> (i32, i32, f64, f64, f64) {
        let mut sim = SimRunner::new_with_tick_phase(cfg.clone(), 1_117);
        let angle = 45.0_f64.to_radians();
        let start_x = 4.0; // Inside 5 mm edge palm zone!
        let start_y = 12.0;

        // Bell-shaped minimum-jerk profile over 14 frames (112 ms), released at ~70% of peak (~420 mm/s)
        // Total travel ~38 mm along 45 deg.
        let total_dist = 38.0;
        let total_t_ms = 112.0;
        let release_u = 0.72; // released on downslope at ~70% of peak velocity
        let min_jerk = |u: f64| 10.0 * u.powi(3) - 15.0 * u.powi(4) + 6.0 * u.powi(5);

        // Deterministic pseudo-noise for ±1 sensor unit (0.042 mm) and ±1.5 ms timestamp jitter
        let jitter_us = [0, 900, -1100, 1300, -700, 1200, -900, 600, -1400, 1100, -500, 800, -1000, 700];
        let noise_mm = [0.0, 0.04, -0.04, 0.03, -0.04, 0.04, -0.03, 0.04, -0.04, 0.03, -0.04, 0.04, -0.03, 0.04];

        sim.touch_down(0, start_x, start_y, 0);
        sim.syn();

        let mut prev_t = 0i64;
        let mut final_x = start_x;
        let mut final_y = start_y;
        let mut last_move_t = 0i64;

        for i in 1..=12 {
            // Simulate 1 dropped frame mid-swipe (frame 6)
            if i == 6 {
                continue;
            }
            let u = (i as f64 / 12.0) * release_u;
            let s = min_jerk(u) / min_jerk(release_u) * total_dist;
            let ideal_t = ((i as f64 / 12.0) * total_t_ms * release_u * 1000.0) as i64;
            let t = (ideal_t + jitter_us[i]).max(prev_t + 4_000);
            sim.advance(t - sim.now_us);
            prev_t = t;
            last_move_t = t;

            final_x = start_x + s * angle.cos() + noise_mm[i];
            final_y = start_y + s * angle.sin() - noise_mm[i];
            sim.touch_move(0, final_x, final_y);
            sim.syn();
        }

        let idx_lift = sim.log.len();
        sim.advance(PAD_FRAME_US);
        let t_lift = sim.now_us;
        sim.touch_up(0);
        sim.syn();

        let (direct_x, direct_y) = sim.log[..idx_lift].iter().fold((0, 0), |(ax, ay), &(_, ev)| {
            if let OutEvent::RelMove { dx, dy } = ev {
                (ax + dx, ay + dy)
            } else {
                (ax, ay)
            }
        });
        let actual_mm = (final_x - start_x).hypot(final_y - start_y);
        let emitted_direct_mm = (direct_x as f64).hypot(direct_y as f64) / cfg.sensitivity;
        let lost_edge_mm = (actual_mm - emitted_direct_mm).max(0.0);

        // Optionally send 20 palm frames mid-coast to verify zero coast time is dropped!
        if with_mid_coast_palm {
            sim.advance(20_000);
            sim.touch_down(2, 60.0, 40.0, MT_TOOL_PALM);
            sim.syn();
            for k in 1..=20 {
                sim.advance(7_300); // deliberately unaligned with 2083 us ticks!
                sim.touch_move(2, 60.0 + k as f64 * 0.2, 40.0);
                sim.syn();
            }
            sim.advance(7_300);
            sim.touch_up(2);
            sim.syn();
        }

        sim.advance(1_500_000);
        let (coast_x, coast_y) = sim.sum_rel_since_idx(idx_lift);

        // Measure largest output gap across [last_move_t - 10ms, t_lift + 30ms]
        let mut prev_emit_t = last_move_t;
        let mut max_gap_ms = 0.0_f64;
        for &(t, ev) in &sim.log {
            if t > last_move_t && t <= t_lift + 30_000 && matches!(ev, OutEvent::RelMove { .. }) {
                let gap = (t - prev_emit_t) as f64 / 1000.0;
                max_gap_ms = max_gap_ms.max(gap);
                prev_emit_t = t;
            }
        }

        // Measure coast angle drift between first 100 ms of coast and last 100 ms of coast
        let (early_x, early_y) = sim.sum_rel_in_range(t_lift, t_lift + 120_000);
        let (late_x, late_y) = sim.sum_rel_in_range(t_lift + 120_001, t_lift + 1_500_000);
        let early_ang = (early_y as f64).atan2(early_x as f64).to_degrees();
        let late_ang = (late_y as f64).atan2(late_x as f64).to_degrees();
        let angle_drift_deg = (late_ang - early_ang).abs();

        (coast_x, coast_y, max_gap_ms, lost_edge_mm, angle_drift_deg)
    };

    let (cx0, cy0, max_gap_ms, lost_edge_mm, angle_drift_deg) = run_realistic(false);
    let (cx1, cy1, _, _, _) = run_realistic(true);
    let palm_coast_diff = ((cx1 - cx0).abs() + (cy1 - cy0).abs()) as f64;

    check(
        "Lift handoff gap <= 8.33 ms (1x 120 Hz frame)",
        max_gap_ms <= 8.33,
        &format!("max_gap={max_gap_ms:.2} ms"),
        failures,
    );
    check(
        "Edge-start swipe lost distance < 1.5 mm",
        lost_edge_mm < 1.5,
        &format!("lost={lost_edge_mm:.2} mm"),
        failures,
    );
    check(
        "45° coast angle straightness (drift <= 1.0°)",
        angle_drift_deg <= 1.0 && cx0 > 400 && cy0 > 400,
        &format!("drift={angle_drift_deg:.2}° coast=({cx0},{cy0})"),
        failures,
    );
    check(
        "Mid-coast unaligned palm frames lose 0 coast distance (Probe L)",
        palm_coast_diff <= 2.0,
        &format!("clean=({cx0},{cy0}) with_palm=({cx1},{cy1}) diff={palm_coast_diff:.0}"),
        failures,
    );
}

fn run_extra_baselines(cfg: &Config, failures: &mut Vec<String>) {
    println!("=== [CORE ERGONOMICS SANITY] ===");
    // Click anti-nudge + spray tracking
    {
        let mut sim = SimRunner::new(cfg.clone());
        let mut x = 55.0;
        let mut y = 38.0;
        sim.touch_down(0, x, y, 0);
        sim.syn();
        sim.advance(20_000);
        let idx_click = sim.log.len();
        sim.click_phys(true);
        sim.syn();
        for _ in 0..3 {
            sim.advance(PAD_FRAME_US);
            y += 0.26;
            x += 0.06;
            sim.touch_move(0, x, y);
            sim.syn();
        }
        let (nx, ny) = sim.sum_rel_since_idx(idx_click);
        let idx_spray = sim.log.len();
        for _ in 0..25 {
            sim.advance(PAD_FRAME_US);
            x += 0.96;
            sim.touch_move(0, x, y);
            sim.syn();
        }
        let (sx, _) = sim.sum_rel_since_idx(idx_spray);
        check(
            "Clickpad anti-nudge + spray tracking",
            nx == 0 && ny == 0 && sx >= 460,
            &format!("nudge=({nx},{ny}) spray_24mm={sx}"),
            failures,
        );
    }

    // Two-finger scroll
    {
        let mut sim = SimRunner::new(cfg.clone());
        let mut y0 = 20.0;
        let mut y1 = 22.0;
        sim.touch_down(0, 45.0, y0, 0);
        sim.touch_down(1, 60.0, y1, 0);
        sim.syn();
        for _ in 0..18 {
            sim.advance(PAD_FRAME_US);
            y0 += 1.0;
            y1 += 1.0;
            sim.touch_move(0, 45.0, y0);
            sim.touch_move(1, 60.0, y1);
            sim.syn();
        }
        let idx_lift = sim.log.len();
        sim.advance(PAD_FRAME_US);
        sim.touch_up(0);
        sim.touch_up(1);
        sim.syn();
        sim.advance(300_000);
        let (post_x, post_y) = sim.sum_rel_since_idx(idx_lift);
        let wheel: i32 = sim
            .log
            .iter()
            .map(|&(_, ev)| match ev {
                OutEvent::Scroll { wheel, .. } => wheel,
                _ => 0,
            })
            .sum();
        check(
            "Two-finger vertical scroll (18mm down, 0 post-lift coast)",
            wheel >= 2 && post_x == 0 && post_y == 0,
            &format!("wheel={wheel} post_lift=({post_x},{post_y})"),
            failures,
        );
    }
}

fn main() {
    let cfg = Config::default();
    let mut failures: Vec<String> = Vec::new();

    println!("================================================================");
    println!("TRACKBALL-PAD v2 FEEL EVALUATION HARNESS (PIXA3854 118x72mm)");
    println!("================================================================");
    println!(
        "Params: sens={:.1} cnt/mm, v_scale={:.2}, viscous={:.2}/s, coulomb={:.1} mm/s^2, v_fric={:.2}x",
        cfg.sensitivity,
        cfg.vertical_scale,
        cfg.viscous_friction,
        cfg.coulomb_decel,
        cfg.vertical_friction_ratio
    );
    println!(
        "        ramp={:.0}..{:.0} mm/s, stop={:.1} mm/s, horizon_snap={:.0}°x{:.2}, trim={}f, dwell={:.0}ms",
        cfg.launch_ramp_min,
        cfg.launch_ramp_max,
        cfg.stop_speed,
        cfg.horizon_snap_deg,
        cfg.horizon_snap_scale,
        cfg.liftoff_trim_frames,
        cfg.dwell_cancel_ms
    );
    println!();

    run_flick_scenario("1. Gentle Peek Flick", &cfg, 180.0, 0.0, 22.0, (0.0, 0.0), false);
    run_flick_scenario("2. Medium 180° Flick", &cfg, 420.0, 0.0, 45.0, (0.0, 0.0), true);
    run_flick_scenario("3. Hard 360° Flick", &cfg, 800.0, 0.0, 65.0, (0.0, 0.0), false);
    run_flick_scenario("4. Short Crisp Flick (28ms)", &cfg, 380.0, 0.0, 12.0, (0.0, 0.0), false);
    run_flick_scenario("5. Small-Arc Horizontal Flick (5°)", &cfg, 450.0, 5.0, 45.0, (0.0, 0.0), false);

    println!();
    suite_resting_thumb(&cfg, &mut failures);
    println!();
    suite_brake_and_pause(&cfg, &mut failures);
    println!();
    suite_button_choice(&cfg, &mut failures);
    println!();
    suite_fingerwalk_and_ramp(&cfg, &mut failures);
    println!();
    suite_realistic_flick(&cfg, &mut failures);
    println!();
    run_extra_baselines(&cfg, &mut failures);

    println!();
    if failures.is_empty() {
        println!("ALL ADVERSARIAL FEEL CHECKS PASSED!");
    } else {
        println!("FAILED {} CHECK(S):", failures.len());
        for f in &failures {
            println!("  - {f}");
        }
        std::process::exit(1);
    }
}
