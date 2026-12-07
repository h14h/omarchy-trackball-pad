use std::ffi::CString;
use std::fs;
use std::io;
use std::os::fd::RawFd;
use std::path::{Path, PathBuf};

use crate::engine::{
    OutEvent, RawEvent, ResyncSlot, TouchpadInfo, ABS_MT_POSITION_X, ABS_MT_POSITION_Y,
    ABS_MT_TOOL_TYPE, ABS_MT_TRACKING_ID, BTN_LEFT, BTN_MIDDLE, BTN_RIGHT, EV_KEY, EV_REL, EV_SYN,
    MAX_SLOTS, REL_WHEEL, REL_WHEEL_HI_RES, REL_X, REL_Y, SYN_REPORT,
};

// Verified against x86_64 Linux headers
const EVIOCGRAB: u64 = 0x4004_4590;
const EVIOCSCLOCKID: u64 = 0x4004_45a0;
const EVIOCGNAME_256: u64 = 0x8100_4506;
const EVIOCGPROP_8: u64 = 0x8008_4509;
const EVIOCGKEY_96: u64 = 0x8060_4518;
const EVIOCGMTSLOTS_36: u64 = 0x8024_450a;
const EVIOCGABS_MT_SLOT: u64 = 0x8018_456f;
const EVIOCGABS_MT_X: u64 = 0x8018_4575;
const EVIOCGABS_MT_Y: u64 = 0x8018_4576;
const EVIOCGBIT_ABS_16: u64 = 0x8010_4523;

const INPUT_PROP_DIRECT: usize = 1;

const UI_SET_EVBIT: u64 = 0x4004_5564;
const UI_SET_KEYBIT: u64 = 0x4004_5565;
const UI_SET_RELBIT: u64 = 0x4004_5566;
const UI_DEV_SETUP: u64 = 0x405c_5503;
const UI_DEV_CREATE: u64 = 0x5501;
const UI_DEV_DESTROY: u64 = 0x5502;

const BUS_VIRTUAL: u16 = 0x06;
pub const CLOCK_MONOTONIC: i32 = 1;
const TFD_NONBLOCK: i32 = 2048;
const TFD_CLOEXEC: i32 = 524288;
const O_RDONLY: i32 = 0;
const O_WRONLY: i32 = 1;
const O_NONBLOCK: i32 = 2048;
const O_CLOEXEC: i32 = 524288;
pub const POLLIN: i16 = 0x0001;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct TimeVal {
    pub tv_sec: i64,
    pub tv_usec: i64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct InputEvent {
    pub time: TimeVal,
    pub ev_type: u16,
    pub code: u16,
    pub value: i32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct InputAbsInfo {
    pub value: i32,
    pub minimum: i32,
    pub maximum: i32,
    pub fuzz: i32,
    pub flat: i32,
    pub resolution: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct MtSlotsReq {
    code: u32,
    values: [i32; MAX_SLOTS],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct InputId {
    bustype: u16,
    vendor: u16,
    product: u16,
    version: u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct UinputSetup {
    id: InputId,
    name: [u8; 80],
    ff_effects_max: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct Timespec {
    pub tv_sec: i64,
    pub tv_nsec: i64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct Itimerspec {
    pub it_interval: Timespec,
    pub it_value: Timespec,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct PollFd {
    pub fd: i32,
    pub events: i16,
    pub revents: i16,
}

extern "C" {
    fn open(path: *const i8, oflag: i32, ...) -> i32;
    fn close(fd: i32) -> i32;
    fn read(fd: i32, buf: *mut std::ffi::c_void, count: usize) -> isize;
    fn write(fd: i32, buf: *const std::ffi::c_void, count: usize) -> isize;
    fn ioctl(fd: i32, request: u64, ...) -> i32;
    fn clock_gettime(clk_id: i32, tp: *mut Timespec) -> i32;
    fn timerfd_create(clockid: i32, flags: i32) -> i32;
    fn timerfd_settime(
        fd: i32,
        flags: i32,
        new_value: *const Itimerspec,
        old_value: *mut Itimerspec,
    ) -> i32;
    fn poll(fds: *mut PollFd, nfds: u64, timeout: i32) -> i32;
}

pub fn monotonic_us() -> i64 {
    let mut ts = Timespec::default();
    unsafe {
        clock_gettime(CLOCK_MONOTONIC, &mut ts);
    }
    ts.tv_sec * 1_000_000 + ts.tv_nsec / 1_000
}

pub fn poll_fds(fds: &mut [PollFd], timeout_ms: i32) -> io::Result<i32> {
    let ret = unsafe { poll(fds.as_mut_ptr(), fds.len() as u64, timeout_ms) };
    if ret < 0 {
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::Interrupted {
            return Ok(0);
        }
        return Err(err);
    }
    Ok(ret)
}

pub struct PeriodicTimer {
    fd: RawFd,
}

impl PeriodicTimer {
    pub fn new() -> io::Result<Self> {
        let fd = unsafe { timerfd_create(CLOCK_MONOTONIC, TFD_NONBLOCK | TFD_CLOEXEC) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { fd })
    }

    pub fn raw_fd(&self) -> RawFd {
        self.fd
    }

    pub fn arm_hz(&self, hz: u32) -> io::Result<()> {
        let period_ns = 1_000_000_000i64 / (hz.max(1) as i64);
        let spec = Itimerspec {
            it_interval: Timespec {
                tv_sec: 0,
                tv_nsec: period_ns,
            },
            it_value: Timespec {
                tv_sec: 0,
                tv_nsec: period_ns,
            },
        };
        let ret = unsafe { timerfd_settime(self.fd, 0, &spec, std::ptr::null_mut()) };
        if ret < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub fn disarm(&self) -> io::Result<()> {
        let spec = Itimerspec::default();
        let ret = unsafe { timerfd_settime(self.fd, 0, &spec, std::ptr::null_mut()) };
        if ret < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub fn drain(&self) -> u64 {
        let mut buf = [0u8; 8];
        let n = unsafe { read(self.fd, buf.as_mut_ptr() as *mut std::ffi::c_void, 8) };
        if n == 8 {
            u64::from_ne_bytes(buf)
        } else {
            0
        }
    }
}

impl Drop for PeriodicTimer {
    fn drop(&mut self) {
        unsafe {
            close(self.fd);
        }
    }
}

pub struct EvdevTouchpad {
    fd: RawFd,
    grabbed: bool,
    monotonic_timestamps: bool,
    pub path: PathBuf,
    pub name: String,
    pub info: TouchpadInfo,
}

impl EvdevTouchpad {
    /// Discover the indirect multitouch touchpad (rejects touchscreens with INPUT_PROP_DIRECT).
    pub fn find_and_open(name_match: &str) -> io::Result<Self> {
        let mut entries: Vec<PathBuf> = fs::read_dir("/dev/input")?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .map_or(false, |s| s.starts_with("event"))
            })
            .collect();
        entries.sort();

        let match_lower = name_match.to_ascii_lowercase();
        let mut fallback: Option<Self> = None;

        for path in entries {
            let Ok(dev) = Self::try_open_touchpad(&path) else {
                continue;
            };
            if !match_lower.is_empty() && dev.name.to_ascii_lowercase().contains(&match_lower) {
                return Ok(dev);
            }
            if match_lower.is_empty() && dev.name.to_ascii_lowercase().contains("touchpad") {
                return Ok(dev);
            }
            if fallback.is_none() {
                fallback = Some(dev);
            }
        }

        fallback.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!(
                    "No accessible multitouch touchpad{} found in /dev/input (check udev permissions)",
                    if match_lower.is_empty() {
                        String::new()
                    } else {
                        format!(" matching '{name_match}'")
                    }
                ),
            )
        })
    }

    fn try_open_touchpad(path: &Path) -> io::Result<Self> {
        let cpath = CString::new(path.to_string_lossy().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid path"))?;
        let fd = unsafe { open(cpath.as_ptr(), O_RDONLY | O_NONBLOCK | O_CLOEXEC) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }

        // Reject direct-input touchscreens (INPUT_PROP_DIRECT) so we only match indirect touchpads.
        let mut prop_bits = [0u8; 8];
        if unsafe { ioctl(fd, EVIOCGPROP_8, prop_bits.as_mut_ptr()) } >= 0 {
            if (prop_bits[INPUT_PROP_DIRECT / 8] & (1 << (INPUT_PROP_DIRECT % 8))) != 0 {
                unsafe { close(fd) };
                return Err(io::Error::new(io::ErrorKind::Unsupported, "touchscreen"));
            }
        }

        // Require ABS_MT_POSITION_X so we never match a plain mouse.
        let mut abs_bits = [0u8; 16];
        let r_bits = unsafe { ioctl(fd, EVIOCGBIT_ABS_16, abs_bits.as_mut_ptr()) };
        if r_bits < 0 {
            unsafe { close(fd) };
            return Err(io::Error::last_os_error());
        }
        let mt_x = ABS_MT_POSITION_X as usize;
        if (abs_bits[mt_x / 8] & (1 << (mt_x % 8))) == 0 {
            unsafe { close(fd) };
            return Err(io::Error::new(io::ErrorKind::Unsupported, "not multitouch"));
        }

        let mut name_buf = [0u8; 256];
        let r_name = unsafe { ioctl(fd, EVIOCGNAME_256, name_buf.as_mut_ptr()) };
        let name = if r_name >= 0 {
            let end = name_buf.iter().position(|&b| b == 0).unwrap_or(name_buf.len());
            String::from_utf8_lossy(&name_buf[..end]).trim().to_string()
        } else {
            String::new()
        };

        let mut abs_x = InputAbsInfo::default();
        let mut abs_y = InputAbsInfo::default();
        unsafe {
            ioctl(fd, EVIOCGABS_MT_X, &mut abs_x);
            ioctl(fd, EVIOCGABS_MT_Y, &mut abs_y);
        }
        let max_x = if abs_x.maximum > 0 { abs_x.maximum } else { 2833 };
        let max_y = if abs_y.maximum > 0 { abs_y.maximum } else { 1723 };
        // Cross-laptop fallback when older touchpads report resolution == 0 (~110x70mm typical)
        let res_x = if abs_x.resolution > 0 {
            abs_x.resolution as f64
        } else {
            (max_x as f64 / 110.0).max(1.0)
        };
        let res_y = if abs_y.resolution > 0 {
            abs_y.resolution as f64
        } else {
            (max_y as f64 / 70.0).max(1.0)
        };
        let info = TouchpadInfo {
            max_x,
            max_y,
            res_x,
            res_y,
        };

        let mut clk = CLOCK_MONOTONIC;
        let clk_ret = unsafe { ioctl(fd, EVIOCSCLOCKID, &mut clk) };
        let monotonic_timestamps = clk_ret == 0;
        if !monotonic_timestamps {
            eprintln!("trackball-pad: EVIOCSCLOCKID failed; falling back to userspace CLOCK_MONOTONIC");
        }

        Ok(Self {
            fd,
            grabbed: false,
            monotonic_timestamps,
            path: path.to_path_buf(),
            name,
            info,
        })
    }

    pub fn raw_fd(&self) -> RawFd {
        self.fd
    }

    pub fn is_grabbed(&self) -> bool {
        self.grabbed
    }

    pub fn current_slot(&self) -> usize {
        let mut abs_slot = InputAbsInfo::default();
        let ret = unsafe { ioctl(self.fd, EVIOCGABS_MT_SLOT, &mut abs_slot) };
        if ret >= 0 && abs_slot.value >= 0 {
            (abs_slot.value as usize).min(MAX_SLOTS - 1)
        } else {
            0
        }
    }

    fn read_mt_slots(&self, code: u16) -> Option<[i32; MAX_SLOTS]> {
        let mut req = MtSlotsReq {
            code: code as u32,
            values: [-1; MAX_SLOTS],
        };
        let ret = unsafe { ioctl(self.fd, EVIOCGMTSLOTS_36, &mut req) };
        if ret >= 0 {
            Some(req.values)
        } else {
            None
        }
    }

    pub fn is_btn_left_down(&self) -> bool {
        let mut key_bits = [0u8; 96];
        let ret = unsafe { ioctl(self.fd, EVIOCGKEY_96, key_bits.as_mut_ptr()) };
        if ret < 0 {
            return false;
        }
        let code = BTN_LEFT as usize;
        (key_bits[code / 8] & (1 << (code % 8))) != 0
    }

    pub fn is_hw_idle(&self) -> bool {
        if self.is_btn_left_down() {
            return false;
        }
        if let Some(tids) = self.read_mt_slots(ABS_MT_TRACKING_ID) {
            return tids.iter().all(|&id| id < 0);
        }
        true
    }

    pub fn snapshot_state(&self) -> (usize, bool, [ResyncSlot; MAX_SLOTS]) {
        let cur_slot = self.current_slot();
        let btn_down = self.is_btn_left_down();
        let tids = self.read_mt_slots(ABS_MT_TRACKING_ID).unwrap_or([-1; MAX_SLOTS]);
        let xs = self.read_mt_slots(ABS_MT_POSITION_X).unwrap_or([0; MAX_SLOTS]);
        let ys = self.read_mt_slots(ABS_MT_POSITION_Y).unwrap_or([0; MAX_SLOTS]);
        let tools = self.read_mt_slots(ABS_MT_TOOL_TYPE).unwrap_or([0; MAX_SLOTS]);

        let mut slots = [ResyncSlot {
            tracking_id: -1,
            x: 0,
            y: 0,
            tool_type: 0,
        }; MAX_SLOTS];
        for i in 0..MAX_SLOTS {
            slots[i] = ResyncSlot {
                tracking_id: tids[i],
                x: xs[i],
                y: ys[i],
                tool_type: tools[i],
            };
        }
        (cur_slot, btn_down, slots)
    }

    pub fn set_grab(&mut self, enable: bool) -> io::Result<()> {
        if self.grabbed == enable {
            return Ok(());
        }
        let val: i32 = if enable { 1 } else { 0 };
        let ret = unsafe { ioctl(self.fd, EVIOCGRAB, val) };
        if ret < 0 {
            return Err(io::Error::last_os_error());
        }
        self.grabbed = enable;
        Ok(())
    }

    pub fn read_events(&self, out: &mut Vec<RawEvent>) -> io::Result<()> {
        let mut buf = [InputEvent::default(); 64];
        let byte_len = std::mem::size_of_val(&buf);
        loop {
            let n = unsafe { read(self.fd, buf.as_mut_ptr() as *mut std::ffi::c_void, byte_len) };
            if n < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::WouldBlock {
                    break;
                }
                return Err(err);
            }
            if n == 0 {
                break;
            }
            let fallback_us = if self.monotonic_timestamps {
                0
            } else {
                monotonic_us()
            };
            let count = (n as usize) / std::mem::size_of::<InputEvent>();
            for ev in &buf[..count] {
                let time_us = if self.monotonic_timestamps {
                    ev.time.tv_sec * 1_000_000 + ev.time.tv_usec
                } else {
                    fallback_us
                };
                out.push(RawEvent {
                    time_us,
                    ev_type: ev.ev_type,
                    code: ev.code,
                    value: ev.value,
                });
            }
        }
        Ok(())
    }
}

impl Drop for EvdevTouchpad {
    fn drop(&mut self) {
        let _ = self.set_grab(false);
        unsafe {
            close(self.fd);
        }
    }
}

pub struct VirtualMouse {
    fd: RawFd,
}

impl VirtualMouse {
    pub fn create(name: &str) -> io::Result<Self> {
        let cpath = CString::new("/dev/uinput").unwrap();
        let fd = unsafe { open(cpath.as_ptr(), O_WRONLY | O_NONBLOCK | O_CLOEXEC) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }

        let setup_res = (|| -> io::Result<()> {
            let check = |ret: i32| -> io::Result<()> {
                if ret < 0 {
                    Err(io::Error::last_os_error())
                } else {
                    Ok(())
                }
            };

            unsafe {
                check(ioctl(fd, UI_SET_EVBIT, EV_KEY as i32))?;
                check(ioctl(fd, UI_SET_KEYBIT, BTN_LEFT as i32))?;
                check(ioctl(fd, UI_SET_KEYBIT, BTN_RIGHT as i32))?;
                check(ioctl(fd, UI_SET_KEYBIT, BTN_MIDDLE as i32))?;

                check(ioctl(fd, UI_SET_EVBIT, EV_REL as i32))?;
                check(ioctl(fd, UI_SET_RELBIT, REL_X as i32))?;
                check(ioctl(fd, UI_SET_RELBIT, REL_Y as i32))?;
                check(ioctl(fd, UI_SET_RELBIT, REL_WHEEL as i32))?;
                check(ioctl(fd, UI_SET_RELBIT, REL_WHEEL_HI_RES as i32))?;

                let mut usetup = UinputSetup {
                    id: InputId {
                        bustype: BUS_VIRTUAL,
                        vendor: 0x1209,
                        product: 0x7b01,
                        version: 1,
                    },
                    name: [0u8; 80],
                    ff_effects_max: 0,
                };
                let bytes = name.as_bytes();
                let copy_len = bytes.len().min(79);
                usetup.name[..copy_len].copy_from_slice(&bytes[..copy_len]);

                check(ioctl(fd, UI_DEV_SETUP, &usetup))?;
                check(ioctl(fd, UI_DEV_CREATE))?;
            }
            Ok(())
        })();

        if let Err(e) = setup_res {
            unsafe { close(fd) };
            return Err(e);
        }

        Ok(Self { fd })
    }

    pub fn emit(&self, events: &[OutEvent]) -> io::Result<()> {
        if events.is_empty() {
            return Ok(());
        }
        let mut batch: Vec<InputEvent> = Vec::with_capacity(events.len() * 3 + 1);
        for &ev in events {
            match ev {
                OutEvent::RelMove { dx, dy } => {
                    if dx != 0 {
                        batch.push(InputEvent {
                            time: TimeVal::default(),
                            ev_type: EV_REL,
                            code: REL_X,
                            value: dx,
                        });
                    }
                    if dy != 0 {
                        batch.push(InputEvent {
                            time: TimeVal::default(),
                            ev_type: EV_REL,
                            code: REL_Y,
                            value: dy,
                        });
                    }
                }
                OutEvent::Button { code, pressed } => {
                    batch.push(InputEvent {
                        time: TimeVal::default(),
                        ev_type: EV_KEY,
                        code,
                        value: if pressed { 1 } else { 0 },
                    });
                }
                OutEvent::Scroll {
                    wheel,
                    wheel_hi_res,
                } => {
                    if wheel_hi_res != 0 {
                        batch.push(InputEvent {
                            time: TimeVal::default(),
                            ev_type: EV_REL,
                            code: REL_WHEEL_HI_RES,
                            value: wheel_hi_res,
                        });
                    }
                    if wheel != 0 {
                        batch.push(InputEvent {
                            time: TimeVal::default(),
                            ev_type: EV_REL,
                            code: REL_WHEEL,
                            value: wheel,
                        });
                    }
                }
                OutEvent::HapticTick { .. } => {}
            }
        }
        if batch.is_empty() {
            return Ok(());
        }
        batch.push(InputEvent {
            time: TimeVal::default(),
            ev_type: EV_SYN,
            code: SYN_REPORT,
            value: 0,
        });

        let byte_ptr = batch.as_ptr() as *const u8;
        let byte_len = batch.len() * std::mem::size_of::<InputEvent>();
        let written = unsafe { write(self.fd, byte_ptr as *const std::ffi::c_void, byte_len) };
        if written < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

impl Drop for VirtualMouse {
    fn drop(&mut self) {
        unsafe {
            ioctl(self.fd, UI_DEV_DESTROY);
            close(self.fd);
        }
    }
}
