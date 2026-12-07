use std::env;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::thread;
use std::time::Duration;

use trackball_pad::config::Config;
use trackball_pad::engine::{OutEvent, RawEvent, TrackballEngine};
use trackball_pad::linux_input::{
    monotonic_us, poll_fds, EvdevTouchpad, PeriodicTimer, PollFd, VirtualMouse, POLLIN,
};

static SHUTDOWN: AtomicBool = AtomicBool::new(false);

const SIGINT: i32 = 2;
const SIGTERM: i32 = 15;
const SIGCHLD: i32 = 17;
const SIG_IGN: usize = 1;

const DEFER_TIMEOUT_US: i64 = 2_000_000;

extern "C" {
    fn signal(sig: i32, handler: usize) -> usize;
}

extern "C" fn handle_signal(_sig: i32) {
    SHUTDOWN.store(true, Ordering::SeqCst);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ModeState {
    Off,
    PendingGrab { deadline_us: i64 },
    Active,
    PendingUngrab { deadline_us: i64 },
}

impl ModeState {
    fn is_user_on(self) -> bool {
        matches!(self, ModeState::Active | ModeState::PendingGrab { .. })
    }
}

fn runtime_dir() -> PathBuf {
    PathBuf::from(env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".to_string()))
}

fn socket_path() -> PathBuf {
    runtime_dir().join("trackball-pad.sock")
}

fn state_path() -> PathBuf {
    runtime_dir().join("trackball-pad.state")
}

fn config_path() -> PathBuf {
    if let Ok(xdg) = env::var("XDG_CONFIG_HOME") {
        PathBuf::from(xdg).join("trackball-pad/config.toml")
    } else if let Ok(home) = env::var("HOME") {
        PathBuf::from(home).join(".config/trackball-pad/config.toml")
    } else {
        PathBuf::from("/tmp/trackball-pad.toml")
    }
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {}
            c => out.push(c),
        }
    }
    out
}

/// Write live daemon state in-place so Quickshell's FileView inotify watch keeps the same inode.
fn write_state_file(running: bool, active: bool, pad: &EvdevTouchpad, cfg: &Config) {
    let payload = format!(
        "{{\"running\":{},\"active\":{},\"touchpad\":\"{}\",\"width_mm\":{:.1},\"height_mm\":{:.1},\"preset\":\"{}\",\"sensitivity\":{:.1},\"viscous_friction\":{:.2},\"coulomb_decel\":{:.1}}}\n",
        running,
        active,
        json_escape(&pad.name),
        pad.info.width_mm(),
        pad.info.height_mm(),
        cfg.friction_preset_name(),
        cfg.sensitivity,
        cfg.viscous_friction,
        cfg.coulomb_decel,
    );
    if let Ok(mut f) = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(state_path())
    {
        let _ = f.write_all(payload.as_bytes());
    }
}

fn save_config_file(cfg: &Config) {
    let path = config_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(&path, cfg.to_toml());
}

fn send_osd(active: bool) {
    let msg = if active {
        "Trackball Mode: ON"
    } else {
        "Trackball Mode: OFF"
    };
    let res = Command::new("omarchy-osd")
        .args(["-i", "touchpad", "-m", msg, "-d", "1400"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();

    if res.is_err() {
        let _ = Command::new("notify-send")
            .args([
                "-a",
                "Trackball Mode",
                "-t",
                "1400",
                "-h",
                "string:x-canonical-private-synchronous:trackball-mode",
                msg,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
}

fn ensure_config_file() -> Config {
    let path = config_path();
    if !path.exists() {
        let default_cfg = Config::default();
        save_config_file(&default_cfg);
        default_cfg
    } else {
        Config::load_or_default(&path)
    }
}

/// Optional ultra-subtle acoustic bearing-tick synthesizer via PipeWire (`pw-cat`).
struct AudioHapticTicker {
    tx: Option<SyncSender<u8>>,
}

impl AudioHapticTicker {
    fn new(enabled: bool) -> Self {
        let mut s = Self { tx: None };
        if enabled {
            s.ensure_started();
        }
        s
    }

    fn set_enabled(&mut self, enabled: bool) {
        if enabled && self.tx.is_none() {
            self.ensure_started();
        } else if !enabled {
            self.tx = None;
        }
    }

    fn trigger(&self, intensity: u8) {
        if let Some(tx) = &self.tx {
            let _ = tx.try_send(intensity);
        }
    }

    fn ensure_started(&mut self) {
        let (tx, rx) = mpsc::sync_channel::<u8>(32);
        thread::spawn(move || {
            let sample_rate = 48_000usize;
            let click_len = (sample_rate * 24) / 10_000;
            let mut base_click = Vec::with_capacity(click_len);
            for i in 0..click_len {
                let t = i as f32 / sample_rate as f32;
                let env = (-t * 1600.0).exp() * (1.0 - (-t * 18000.0).exp());
                let wave = (2.0 * std::f32::consts::PI * 1350.0 * t).sin()
                    + 0.4 * (2.0 * std::f32::consts::PI * 2900.0 * t).sin();
                base_click.push(env * wave * 0.08);
            }

            let Ok(mut child) = Command::new("pw-cat")
                .args([
                    "--playback",
                    "--raw",
                    "--rate",
                    "48000",
                    "--channels",
                    "1",
                    "--format",
                    "f32",
                    "--latency",
                    "5ms",
                    "--media-role",
                    "Game",
                    "-",
                ])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            else {
                return;
            };
            let Some(mut stdin) = child.stdin.take() else {
                let _ = child.kill();
                return;
            };

            let mut bytes = Vec::with_capacity(click_len * 4);
            while let Ok(intensity) = rx.recv() {
                let gain = (intensity as f32 / 100.0).clamp(0.15, 1.0);
                bytes.clear();
                for &s in &base_click {
                    bytes.extend_from_slice(&(s * gain).to_le_bytes());
                }
                if stdin.write_all(&bytes).is_err() || stdin.flush().is_err() {
                    break;
                }
            }
            drop(stdin);
            let _ = child.kill();
        });
        self.tx = Some(tx);
    }
}

fn run_probe() -> io::Result<()> {
    let cfg = ensure_config_file();
    let pad = EvdevTouchpad::find_and_open(&cfg.device_name_match)?;
    println!(
        "Touchpad: {} ({}) size={:.1}x{:.1}mm max={}x{} res={:.0}x{:.0}/mm idle={}",
        pad.name,
        pad.path.display(),
        pad.info.width_mm(),
        pad.info.height_mm(),
        pad.info.max_x,
        pad.info.max_y,
        pad.info.res_x,
        pad.info.res_y,
        pad.is_hw_idle()
    );
    let _vmouse = VirtualMouse::create(&cfg.virtual_device_name)?;
    println!("Virtual mouse uinput probe: OK ({})", cfg.virtual_device_name);
    Ok(())
}

fn complete_grab(
    pad: &mut EvdevTouchpad,
    vmouse: &VirtualMouse,
    engine: &mut TrackballEngine,
    cfg: &mut Config,
    out_buf: &mut Vec<OutEvent>,
    raw_buf: &mut Vec<RawEvent>,
) -> io::Result<()> {
    *cfg = Config::load_or_default(&config_path());
    engine.set_config(cfg.clone());
    out_buf.clear();
    engine.reset(out_buf);
    let _ = vmouse.emit(out_buf);
    raw_buf.clear();
    let _ = pad.read_events(raw_buf);
    engine.set_initial_slot(pad.current_slot());
    pad.set_grab(true)?;
    if !pad.is_hw_idle() {
        let (slot, btn, hw_slots) = pad.snapshot_state();
        out_buf.clear();
        engine.resync_state(monotonic_us(), slot, btn, &hw_slots, out_buf);
        let _ = vmouse.emit(out_buf);
    }
    Ok(())
}

fn run_daemon(start_active: bool) -> io::Result<()> {
    unsafe {
        signal(SIGINT, handle_signal as *const () as usize);
        signal(SIGTERM, handle_signal as *const () as usize);
        signal(SIGCHLD, SIG_IGN);
    }

    let mut cfg = ensure_config_file();
    let sock_path = socket_path();
    if sock_path.exists() {
        if UnixStream::connect(&sock_path).is_ok() {
            eprintln!("trackball-pad daemon is already running at {}", sock_path.display());
            return Ok(());
        }
        let _ = fs::remove_file(&sock_path);
    }

    let listener = UnixListener::bind(&sock_path)?;
    listener.set_nonblocking(true)?;

    let mut pad = EvdevTouchpad::find_and_open(&cfg.device_name_match)?;
    let vmouse = VirtualMouse::create(&cfg.virtual_device_name)?;
    let timer = PeriodicTimer::new()?;
    let mut engine = TrackballEngine::new(cfg.clone(), pad.info);
    let mut audio_ticker = AudioHapticTicker::new(false);

    let mut state = ModeState::Off;
    let mut timer_armed = false;
    let mut raw_buf: Vec<RawEvent> = Vec::with_capacity(64);
    let mut out_buf: Vec<OutEvent> = Vec::with_capacity(32);

    write_state_file(true, false, &pad, &cfg);

    let request_mode = |target_on: bool,
                        notify: bool,
                        state: &mut ModeState,
                        timer_armed: &mut bool,
                        pad: &mut EvdevTouchpad,
                        vmouse: &VirtualMouse,
                        timer: &PeriodicTimer,
                        engine: &mut TrackballEngine,
                        cfg: &mut Config,
                        out_buf: &mut Vec<OutEvent>,
                        raw_buf: &mut Vec<RawEvent>|
     -> io::Result<()> {
        if target_on == state.is_user_on() {
            return Ok(());
        }
        let now = monotonic_us();
        if target_on {
            if pad.is_grabbed() || pad.is_hw_idle() {
                complete_grab(pad, vmouse, engine, cfg, out_buf, raw_buf)?;
                *state = ModeState::Active;
            } else {
                raw_buf.clear();
                let _ = pad.read_events(raw_buf);
                *state = ModeState::PendingGrab {
                    deadline_us: now + DEFER_TIMEOUT_US,
                };
            }
            write_state_file(true, true, pad, cfg);
            if notify {
                send_osd(true);
            }
        } else {
            if *timer_armed {
                let _ = timer.disarm();
                *timer_armed = false;
            }
            out_buf.clear();
            engine.reset(out_buf);
            let _ = vmouse.emit(out_buf);

            if !pad.is_grabbed() {
                *state = ModeState::Off;
            } else if pad.is_hw_idle() {
                pad.set_grab(false)?;
                *state = ModeState::Off;
            } else {
                *state = ModeState::PendingUngrab {
                    deadline_us: now + DEFER_TIMEOUT_US,
                };
            }
            write_state_file(true, false, pad, cfg);
            if notify {
                send_osd(false);
            }
        }
        Ok(())
    };

    if start_active {
        request_mode(
            true,
            true,
            &mut state,
            &mut timer_armed,
            &mut pad,
            &vmouse,
            &timer,
            &mut engine,
            &mut cfg,
            &mut out_buf,
            &mut raw_buf,
        )?;
    }

    while !SHUTDOWN.load(Ordering::SeqCst) {
        let now = monotonic_us();

        match state {
            ModeState::PendingGrab { deadline_us } => {
                if pad.is_hw_idle() || now >= deadline_us {
                    if complete_grab(&mut pad, &vmouse, &mut engine, &mut cfg, &mut out_buf, &mut raw_buf).is_ok() {
                        state = ModeState::Active;
                        write_state_file(true, true, &pad, &cfg);
                    }
                }
            }
            ModeState::PendingUngrab { deadline_us } => {
                if pad.is_hw_idle() || now >= deadline_us {
                    let _ = pad.set_grab(false);
                    state = ModeState::Off;
                }
            }
            _ => {}
        }

        audio_ticker.set_enabled(state == ModeState::Active && cfg.audio_haptic_ticks);

        let need_timer = state == ModeState::Active && engine.is_coasting();
        if need_timer && !timer_armed {
            timer.arm_hz(cfg.tick_hz)?;
            timer_armed = true;
        } else if !need_timer && timer_armed {
            timer.disarm()?;
            timer_armed = false;
        }

        let watch_pad = state != ModeState::Off;
        let mut fds = [
            PollFd {
                fd: listener.as_raw_fd(),
                events: POLLIN,
                revents: 0,
            },
            PollFd {
                fd: if watch_pad { pad.raw_fd() } else { -1 },
                events: POLLIN,
                revents: 0,
            },
            PollFd {
                fd: if timer_armed { timer.raw_fd() } else { -1 },
                events: POLLIN,
                revents: 0,
            },
        ];

        let poll_timeout = match state {
            ModeState::PendingGrab { .. } | ModeState::PendingUngrab { .. } => 25,
            _ => 250,
        };
        poll_fds(&mut fds, poll_timeout)?;

        if (fds[0].revents & POLLIN) != 0 {
            while let Ok((mut stream, _)) = listener.accept() {
                let _ = stream.set_read_timeout(Some(Duration::from_millis(20)));
                let _ = stream.set_write_timeout(Some(Duration::from_millis(20)));
                let mut req_buf = [0u8; 128];
                let n = stream.read(&mut req_buf).unwrap_or(0);
                let raw_cmd = String::from_utf8_lossy(&req_buf[..n]).trim().to_string();
                let mut parts = raw_cmd.split_whitespace();
                let cmd = parts.next().unwrap_or("");
                let arg = parts.next().unwrap_or("");

                let resp = match cmd {
                    "toggle" => match request_mode(
                        !state.is_user_on(),
                        true,
                        &mut state,
                        &mut timer_armed,
                        &mut pad,
                        &vmouse,
                        &timer,
                        &mut engine,
                        &mut cfg,
                        &mut out_buf,
                        &mut raw_buf,
                    ) {
                        Ok(()) => if state.is_user_on() { "on\n" } else { "off\n" }.to_string(),
                        Err(e) => format!("error: {e}\n"),
                    },
                    "on" => match request_mode(
                        true,
                        true,
                        &mut state,
                        &mut timer_armed,
                        &mut pad,
                        &vmouse,
                        &timer,
                        &mut engine,
                        &mut cfg,
                        &mut out_buf,
                        &mut raw_buf,
                    ) {
                        Ok(()) => "on\n".to_string(),
                        Err(e) => format!("error: {e}\n"),
                    },
                    "off" => match request_mode(
                        false,
                        true,
                        &mut state,
                        &mut timer_armed,
                        &mut pad,
                        &vmouse,
                        &timer,
                        &mut engine,
                        &mut cfg,
                        &mut out_buf,
                        &mut raw_buf,
                    ) {
                        Ok(()) => "off\n".to_string(),
                        Err(e) => format!("error: {e}\n"),
                    },
                    "preset" => {
                        if cfg.apply_friction_preset(arg) {
                            save_config_file(&cfg);
                            engine.set_config(cfg.clone());
                            write_state_file(true, state.is_user_on(), &pad, &cfg);
                            format!("preset:{}\n", cfg.friction_preset_name())
                        } else {
                            "error: invalid preset (use low, medium, or high)\n".to_string()
                        }
                    }
                    "set-sensitivity" => {
                        if let Ok(val) = arg.parse::<f64>() {
                            cfg.sensitivity = val.clamp(8.0, 40.0);
                            save_config_file(&cfg);
                            engine.set_config(cfg.clone());
                            write_state_file(true, state.is_user_on(), &pad, &cfg);
                            format!("sensitivity:{:.1}\n", cfg.sensitivity)
                        } else {
                            "error: invalid sensitivity\n".to_string()
                        }
                    }
                    "reload" => {
                        cfg = Config::load_or_default(&config_path());
                        engine.set_config(cfg.clone());
                        write_state_file(true, state.is_user_on(), &pad, &cfg);
                        "reloaded\n".to_string()
                    }
                    "status" => if state.is_user_on() { "on\n" } else { "off\n" }.to_string(),
                    "quit" => {
                        SHUTDOWN.store(true, Ordering::SeqCst);
                        "bye\n".to_string()
                    }
                    _ => format!("unknown command: {raw_cmd}\n"),
                };
                let _ = stream.write_all(resp.as_bytes());
            }
        }

        if watch_pad && (fds[1].revents & POLLIN) != 0 {
            raw_buf.clear();
            if pad.read_events(&mut raw_buf).is_ok() && !raw_buf.is_empty() {
                match state {
                    ModeState::Active => {
                        out_buf.clear();
                        for &ev in &raw_buf {
                            engine.handle_event(ev, &mut out_buf);
                            if engine.take_needs_resync() {
                                let (slot, btn, hw_slots) = pad.snapshot_state();
                                engine.resync_state(ev.time_us, slot, btn, &hw_slots, &mut out_buf);
                            }
                        }
                        if !out_buf.is_empty() {
                            let _ = vmouse.emit(&out_buf);
                            if cfg.audio_haptic_ticks {
                                for ev in &out_buf {
                                    if let OutEvent::HapticTick { intensity } = *ev {
                                        audio_ticker.trigger(intensity);
                                    }
                                }
                            }
                        }
                    }
                    ModeState::PendingGrab { .. } => {
                        if pad.is_hw_idle() {
                            if complete_grab(&mut pad, &vmouse, &mut engine, &mut cfg, &mut out_buf, &mut raw_buf).is_ok() {
                                state = ModeState::Active;
                                write_state_file(true, true, &pad, &cfg);
                            }
                        }
                    }
                    ModeState::PendingUngrab { .. } => {
                        if pad.is_hw_idle() {
                            let _ = pad.set_grab(false);
                            state = ModeState::Off;
                        }
                    }
                    ModeState::Off => {}
                }
            }
        }

        if timer_armed && (fds[2].revents & POLLIN) != 0 {
            let expirations = timer.drain();
            if expirations > 0 && state == ModeState::Active {
                out_buf.clear();
                engine.tick(monotonic_us(), &mut out_buf);
                if !out_buf.is_empty() {
                    let _ = vmouse.emit(&out_buf);
                    if cfg.audio_haptic_ticks {
                        for ev in &out_buf {
                            if let OutEvent::HapticTick { intensity } = *ev {
                                audio_ticker.trigger(intensity);
                            }
                        }
                    }
                }
            }
        }
    }

    if timer_armed {
        let _ = timer.disarm();
    }
    out_buf.clear();
    engine.reset(&mut out_buf);
    let _ = vmouse.emit(&out_buf);
    let _ = pad.set_grab(false);
    write_state_file(false, false, &pad, &cfg);
    let _ = fs::remove_file(&sock_path);
    Ok(())
}

fn send_control(cmd: &str) -> io::Result<String> {
    let sock_path = socket_path();
    let stream_res = UnixStream::connect(&sock_path);
    let mut stream = match stream_res {
        Ok(s) => s,
        Err(_) if cmd == "toggle" || cmd == "on" || cmd.starts_with("preset ") || cmd.starts_with("set-sensitivity ") => {
            let exe = env::current_exe()?;
            Command::new(exe)
                .arg("daemon")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?;
            let mut connected = None;
            for _ in 0..30 {
                thread::sleep(Duration::from_millis(50));
                if let Ok(s) = UnixStream::connect(&sock_path) {
                    connected = Some(s);
                    break;
                }
            }
            connected.ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::TimedOut,
                    "Timed out waiting for trackball-pad daemon to start",
                )
            })?
        }
        Err(_) if cmd == "status" => {
            return Ok("off (daemon not running)\n".to_string());
        }
        Err(_) if cmd == "off" => {
            return Ok("off\n".to_string());
        }
        Err(e) => return Err(e),
    };

    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    stream.write_all(cmd.as_bytes())?;
    stream.shutdown(std::net::Shutdown::Write)?;
    let mut resp = String::new();
    stream.read_to_string(&mut resp)?;
    Ok(resp)
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let cmd = args.get(1).map(|s| s.as_str()).unwrap_or("help");

    let res = match cmd {
        "daemon" => {
            let start_active = args.iter().any(|a| a == "--active");
            run_daemon(start_active)
        }
        "toggle" | "on" | "off" | "status" | "reload" | "quit" => send_control(cmd).map(|r| {
            print!("{r}");
        }),
        "preset" => {
            let arg = args.get(2).map(|s| s.as_str()).unwrap_or("");
            send_control(&format!("preset {arg}")).map(|r| print!("{r}"))
        }
        "set-sensitivity" => {
            let arg = args.get(2).map(|s| s.as_str()).unwrap_or("");
            send_control(&format!("set-sensitivity {arg}")).map(|r| print!("{r}"))
        }
        "probe" => run_probe(),
        "version" | "--version" | "-V" => {
            println!("trackball-pad {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        "write-default-config" => {
            let cfg = Config::default();
            save_config_file(&cfg);
            println!("Wrote default config to {}", config_path().display());
            Ok(())
        }
        _ => {
            eprintln!(
                "Usage: trackball-pad <daemon [--active] | toggle | on | off | status | preset <low|medium|high> | set-sensitivity <8..40> | reload | quit | probe | write-default-config>"
            );
            std::process::exit(1);
        }
    };

    if let Err(e) = res {
        eprintln!("trackball-pad error: {e}");
        std::process::exit(1);
    }
}
