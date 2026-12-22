//! The Kindle: the e-ink screen through FBInk, the pen and the touch panel through evdev.
//!
//! Runs on one Scribe Colorsoft (firmware 5.20.1); no other model has been tried. The parts most
//! likely to need adjusting on another device are marked "TUNE".
//!
//! Input devices are found by what they report, not by path:
//!   touch  ABS_MT_POSITION_X
//!   pen    ABS_X with BTN_TOOL_PEN. The Scribe has two: a virtual pen the system scales to the
//!          screen (position and buttons only) and the raw digitizer (pressure too). Position
//!          comes from the scaled one when there is one, pressure from the raw one.
//! Both are grabbed, so the paused Kindle UI underneath never sees a tap.
//!
//! If taps or ink land mirrored or rotated, put an `input.conf` in the data folder (TUNE):
//!   touch swap mirror-x mirror-y
//!   pen   swap mirror-x mirror-y
//!   display flip no-pen-mode
//! with only the words that apply on each line.
use crate::app::App;
use crate::gfx::Rect;
use crate::platform::{Damage, Phase, Refresh};
use crate::sync;
use libc::{c_int, c_ulong, c_void};
use std::ffi::CString;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Leave after this long without a touch, so that a forgotten planner cannot keep the Kindle
/// awake until its battery is flat (the launcher holds the screensaver off while we run).
const IDLE_EXIT: Duration = Duration::from_secs(20 * 60);
/// A palm that lands just after the pen lifts is still a palm.
const PALM_GUARD: Duration = Duration::from_millis(400);

// ---- FBInk, through csrc/fbshim.c ----

#[repr(C)]
struct FbState {
    screen_width: u32,
    screen_height: u32,
    bpp: u32,
    dpi: u32,
    rota: u8,
    is_mtk: bool,
    has_color_panel: bool,
    device_name: [u8; 32],
}

extern "C" {
    fn planner_fb_open() -> c_int;
    fn planner_fb_close(fd: c_int) -> c_int;
    fn planner_fb_init(fd: c_int, out: *mut FbState) -> c_int;
    fn planner_fb_blit(fd: c_int, rgb: *const u8, w: c_int, h: c_int, x: c_int, y: c_int, kind: c_int, color_panel: bool) -> c_int;
    fn planner_fb_wait(fd: c_int) -> c_int;
    fn planner_fb_pen_mode(fd: c_int, on: bool) -> c_int;
    fn planner_fb_marker() -> u32;
    fn planner_fb_wait_marker(fd: c_int, marker: u32) -> c_int;
}

struct Display {
    fd: c_int,
    w: i32,
    h: i32,
    color: bool,
    flip: bool,
    scratch: Vec<u8>,
    /// The driver's pen mode: live ink starts on the panel at once instead of queueing behind
    /// the ink before it. `pen_allowed` goes off for good if the driver refuses it.
    mtk: bool,
    pen_allowed: bool,
    pen_mode: bool,
    pen_marker: u32,
    /// When the last standard (non-ink) update was sent, and roughly how long it takes.
    standard_at: Instant,
    standard_for: Duration,
    ink_frames: u32,
    ink_pen_frames: u32,
}

impl Display {
    fn open() -> Result<Display, String> {
        // SAFETY: plain calls into FBInk; `st` is a zeroed plain-data struct the shim fills.
        unsafe {
            let fd = planner_fb_open();
            if fd < 0 {
                return Err("could not open the framebuffer".into());
            }
            let mut st: FbState = std::mem::zeroed();
            if planner_fb_init(fd, &mut st) < 0 {
                planner_fb_close(fd);
                return Err("FBInk could not initialise the screen".into());
            }
            let name = String::from_utf8_lossy(&st.device_name).trim_end_matches('\0').to_string();
            eprintln!(
                "planner: screen {}x{} {} bpp, {} dpi, rotation {}, colour panel {}, mtk {}, device {name}",
                st.screen_width, st.screen_height, st.bpp, st.dpi, st.rota, st.has_color_panel, st.is_mtk
            );
            Ok(Display { fd, w: st.screen_width as i32, h: st.screen_height as i32, color: st.has_color_panel,
                flip: false,
                scratch: Vec::new(),
                mtk: st.is_mtk,
                pen_allowed: st.is_mtk,
                pen_mode: false,
                pen_marker: 0,
                standard_at: Instant::now(),
                standard_for: Duration::ZERO,
                ink_frames: 0,
                ink_pen_frames: 0,
            })
        }
    }

    fn present(&mut self, app: &App, d: Damage) {
        let r = d.rect.intersect(Rect::new(0, 0, self.w, self.h));
        if r.is_empty() {
            return;
        }
        app.frame().extract(r, &mut self.scratch);
        let (mut x, mut y) = (r.x, r.y);
        if self.flip {
            // The picture turned half a turn: its pixels in reverse order, at the opposite corner.
            let n = self.scratch.len() / 3;
            for i in 0..n / 2 {
                let j = n - 1 - i;
                for k in 0..3 {
                    self.scratch.swap(i * 3 + k, j * 3 + k);
                }
            }
            x = self.w - r.x - r.w;
            y = self.h - r.y - r.h;
        }
        if d.mode == Refresh::Ink {
            // Pen mode and a standard update must never be on the panel together. Waiting for
            // the standard one would stall the pen, so until it has had time to finish, ink
            // goes out as plain DU (slower to appear, never wrong).
            if self.pen_allowed && !self.pen_mode && self.standard_at.elapsed() >= self.standard_for {
                self.set_pen_mode(true);
            }
            self.ink_frames += 1;
            self.ink_pen_frames += self.pen_mode as u32;
        } else {
            if self.pen_mode {
                // The pen's last update first, then back to the standard path.
                // SAFETY: plain ioctl wrappers on our descriptor.
                unsafe { planner_fb_wait_marker(self.fd, self.pen_marker) };
                self.set_pen_mode(false);
            }
            self.standard_at = Instant::now();
            self.standard_for = match d.mode {
                Refresh::Ui => Duration::from_millis(450),
                Refresh::Full => Duration::from_millis(200), // present waits for it below
                _ => Duration::from_millis(1200),
            };
        }
        let kind = match d.mode {
            Refresh::Ink => 0,
            Refresh::Ui => 1,
            Refresh::Color => 2,
            Refresh::Full => 3,
        };
        // SAFETY: scratch holds exactly r.w * r.h RGB pixels, which is what the shim reads.
        let rc = unsafe { planner_fb_blit(self.fd, self.scratch.as_ptr(), r.w, r.h, x, y, kind, self.color) };
        if rc < 0 {
            eprintln!("planner: screen update failed ({rc}) for {r:?}");
        }
        if d.mode == Refresh::Ink {
            // SAFETY: reads FBInk's last marker.
            self.pen_marker = unsafe { planner_fb_marker() };
        }
        if d.mode == Refresh::Full {
            // SAFETY: a plain ioctl wrapper. Only after a whole-screen flash: never while writing,
            // because the pen's events must go on being read (the kernel keeps only 128 of them).
            unsafe { planner_fb_wait(self.fd) };
        }
    }
}

impl Display {
    fn set_pen_mode(&mut self, on: bool) {
        // SAFETY: a plain ioctl wrapper on our descriptor.
        let rc = unsafe { planner_fb_pen_mode(self.fd, on) };
        if rc < 0 {
            eprintln!("planner: the driver refused pen mode ({rc}); ink stays on the standard path");
            self.pen_allowed = false;
            self.pen_mode = false;
        } else {
            self.pen_mode = on;
        }
    }
}

impl Drop for Display {
    fn drop(&mut self) {
        eprintln!("planner: {} ink updates, {} of them in pen mode", self.ink_frames, self.ink_pen_frames);
        if self.pen_mode {
            self.set_pen_mode(false);
        }
        // SAFETY: fd came from planner_fb_open.
        unsafe { planner_fb_close(self.fd) };
    }
}

// ---- evdev ----

const EV_SYN: u16 = 0;
const EV_KEY: u16 = 1;
const EV_ABS: u16 = 3;
const SYN_REPORT: u16 = 0;
const BTN_TOOL_PEN: u16 = 0x140;
const BTN_TOOL_RUBBER: u16 = 0x141;
const BTN_TOUCH: u16 = 0x14a;
const BTN_STYLUS: u16 = 0x14b;
const ABS_X: u16 = 0x00;
const ABS_Y: u16 = 0x01;
const ABS_PRESSURE: u16 = 0x18;
const ABS_MT_SLOT: u16 = 0x2f;
const ABS_MT_POSITION_X: u16 = 0x35;
const ABS_MT_POSITION_Y: u16 = 0x36;
const ABS_MT_TRACKING_ID: u16 = 0x39;

/// struct input_event as a 32-bit ARM kernel writes it: two longs of time, type, code, value.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct InputEvent {
    sec: c_ulong,
    usec: c_ulong,
    kind: u16,
    code: u16,
    value: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct AbsInfo {
    value: i32,
    minimum: i32,
    maximum: i32,
    fuzz: i32,
    flat: i32,
    resolution: i32,
}

/// The kernel's _IOC for the architectures the Kindle uses (dir: 1 write, 2 read).
const fn ioc(dir: u32, nr: u32, size: u32) -> u32 {
    (dir << 30) | (size << 16) | ((b'E' as u32) << 8) | nr
}

fn has_bit(bits: &[u8], n: u16) -> bool {
    bits.get(n as usize / 8).is_some_and(|b| b & (1 << (n % 8)) != 0)
}

struct Device {
    fd: c_int,
    name: String,
    abs: Vec<u8>,
    keys: Vec<u8>,
}

impl Device {
    fn open(path: &str) -> Option<Device> {
        let c = CString::new(path).ok()?;
        // SAFETY: open and ioctl on a path we own the buffers for; sizes passed match the buffers.
        unsafe {
            let fd = libc::open(c.as_ptr(), libc::O_RDONLY | libc::O_NONBLOCK | libc::O_CLOEXEC);
            if fd < 0 {
                return None;
            }
            let mut name = [0u8; 80];
            libc::ioctl(fd, ioc(2, 0x06, name.len() as u32) as _, name.as_mut_ptr());
            let mut abs = vec![0u8; 8];
            let mut keys = vec![0u8; 96];
            libc::ioctl(fd, ioc(2, 0x20 + EV_ABS as u32, abs.len() as u32) as _, abs.as_mut_ptr());
            libc::ioctl(fd, ioc(2, 0x20 + EV_KEY as u32, keys.len() as u32) as _, keys.as_mut_ptr());
            let name = String::from_utf8_lossy(&name).trim_end_matches('\0').to_string();
            Some(Device { fd, name, abs, keys })
        }
    }
    fn range(&self, axis: u16) -> (i32, i32) {
        let mut info = AbsInfo::default();
        // SAFETY: EVIOCGABS fills one input_absinfo, which AbsInfo mirrors.
        unsafe { libc::ioctl(self.fd, ioc(2, 0x40 + axis as u32, std::mem::size_of::<AbsInfo>() as u32) as _, &mut info as *mut AbsInfo) };
        (info.minimum, info.maximum.max(info.minimum + 1))
    }
    fn grab(&self) {
        // SAFETY: EVIOCGRAB takes an int by value.
        unsafe { libc::ioctl(self.fd, ioc(1, 0x90, 4) as _, 1 as c_int) };
    }
    fn close(self) {
        // SAFETY: our own descriptor; closing it also drops the grab.
        unsafe { libc::close(self.fd) };
    }
    /// The events waiting, without blocking.
    fn read(&self, out: &mut Vec<InputEvent>) {
        let mut buf = [InputEvent::default(); 64];
        loop {
            // SAFETY: reads whole input_event structs into a buffer of them.
            let n = unsafe { libc::read(self.fd, buf.as_mut_ptr() as *mut c_void, std::mem::size_of_val(&buf)) };
            if n <= 0 {
                return;
            }
            out.extend_from_slice(&buf[..n as usize / std::mem::size_of::<InputEvent>()]);
        }
    }
}

/// Turns a device's coordinates into the screen's.
#[derive(Clone, Copy, Default)]
struct Axes {
    x: (i32, i32),
    y: (i32, i32),
    swap: bool,
    mirror_x: bool,
    mirror_y: bool,
}

impl Axes {
    fn map(&self, x: i32, y: i32, w: i32, h: i32) -> (i32, i32) {
        let norm = |v: i32, (lo, hi): (i32, i32)| ((v - lo) as f32 / (hi - lo) as f32).clamp(0.0, 1.0);
        let (mut fx, mut fy) = (norm(x, self.x), norm(y, self.y));
        if self.swap {
            std::mem::swap(&mut fx, &mut fy);
        }
        if self.mirror_x {
            fx = 1.0 - fx;
        }
        if self.mirror_y {
            fy = 1.0 - fy;
        }
        ((fx * (w - 1) as f32).round() as i32, (fy * (h - 1) as f32).round() as i32)
    }
    fn configure(&mut self, words: &[&str]) {
        self.swap = words.contains(&"swap");
        self.mirror_x = words.contains(&"mirror-x");
        self.mirror_y = words.contains(&"mirror-y");
    }
}

#[derive(Default)]
struct TouchState {
    slot: i32,
    x: i32,
    y: i32,
    /// What this report said about the first finger: Some(true) came down, Some(false) lifted.
    change: Option<bool>,
    down: bool,
    moved: bool,
}

#[derive(Default)]
struct PenState {
    x: i32,
    y: i32,
    pressure: i32,
    near: bool,
    rubber: bool,
    button: bool,
    touching: bool,
    was_touching: bool,
    moved: bool,
}

static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_: c_int) {
    STOP.store(true, Ordering::Relaxed);
}

pub fn run(data: &Path) -> Result<(), String> {
    std::fs::create_dir_all(data).map_err(|e| format!("{}: {e}", data.display()))?;
    // SAFETY: the handler only stores to an atomic.
    unsafe {
        libc::signal(libc::SIGTERM, on_signal as *const () as usize);
        libc::signal(libc::SIGINT, on_signal as *const () as usize);
    }
    let mut display = Display::open()?;

    // Find the touch panel and the pens.
    let (mut touch, mut pen_pos, mut pen_raw): (Option<Device>, Option<Device>, Option<Device>) = (None, None, None);
    for i in 0..16 {
        let Some(d) = Device::open(&format!("/dev/input/event{i}")) else { continue };
        let is_touch = has_bit(&d.abs, ABS_MT_POSITION_X);
        let is_pen = has_bit(&d.abs, ABS_X) && has_bit(&d.keys, BTN_TOOL_PEN);
        let has_pressure = has_bit(&d.abs, ABS_PRESSURE);
        eprintln!("planner: input event{i} \"{}\": touch {is_touch}, pen {is_pen}, pressure {has_pressure}", d.name);
        if is_touch && touch.is_none() {
            touch = Some(d);
        } else if is_pen && !has_pressure && pen_pos.is_none() {
            pen_pos = Some(d);
        } else if is_pen && has_pressure && pen_raw.is_none() {
            pen_raw = Some(d);
        } else {
            d.close();
        }
    }
    // With no scaled pen, the raw digitizer gives the position too.
    let pos_is_raw = pen_pos.is_none();
    let touch = touch.ok_or("no touch panel found")?;
    let mut touch_axes = Axes { x: touch.range(ABS_MT_POSITION_X), y: touch.range(ABS_MT_POSITION_Y), ..Default::default() };
    let pos_dev = pen_pos.as_ref().or(pen_raw.as_ref());
    let mut pen_axes = pos_dev.map(|d| Axes { x: d.range(ABS_X), y: d.range(ABS_Y), ..Default::default() }).unwrap_or_default();
    let pressure_max = pen_raw.as_ref().map(|d| d.range(ABS_PRESSURE).1).unwrap_or(0);
    if pos_dev.is_none() {
        eprintln!("planner: no pen found; touch only");
    }
    if let Ok(conf) = std::fs::read_to_string(data.join("input.conf")) {
        for line in conf.lines() {
            let words: Vec<&str> = line.split_whitespace().collect();
            match words.first() {
                Some(&"touch") => touch_axes.configure(&words[1..]),
                Some(&"pen") => pen_axes.configure(&words[1..]),
                Some(&"display") => {
                    display.flip = words.contains(&"flip");
                    if words.contains(&"no-pen-mode") {
                        display.pen_allowed = false;
                    }
                }
                _ => {}
            }
        }
    }
    touch.grab();
    // The scaled pen is grabbed; the raw one is only read, so the system keeps feeding the scaled one.
    if let Some(d) = &pen_pos {
        d.grab();
    } else if let Some(d) = &pen_raw {
        d.grab();
    }

    eprintln!("planner: pen mode {}", if display.pen_allowed { "on" } else if display.mtk { "off (input.conf)" } else { "unavailable (not a MediaTek screen driver)" });
    sync::init("/var/local/planner-private".into(), true);
    let mut app = App::new(display.w, display.h, data);
    // Accounts copied over USB: set up, the file deleted, and the Calendars screen shown, where
    // Microsoft's sign-in code appears.
    if sync::import_file(&data.join("calendars.conf")) {
        app.tab = crate::app::Tab::Calendars;
    }
    app.render();
    let first = app.full(Refresh::Full);
    display.present(&app, first);

    let (mut ts, mut ps) = (TouchState::default(), PenState::default());
    let mut events = Vec::new();
    let mut last_input = Instant::now();
    let mut pen_left = Instant::now() - PALM_GUARD;
    let mut fds: Vec<libc::pollfd> = [Some(&touch), pen_pos.as_ref(), pen_raw.as_ref()]
        .into_iter()
        .flatten()
        .map(|d| libc::pollfd { fd: d.fd, events: libc::POLLIN, revents: 0 })
        .collect();

    while !app.quit && !STOP.load(Ordering::Relaxed) {
        // SAFETY: fds is a valid array of pollfd for the call.
        unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, 120) };
        let mut damage: Vec<Damage> = Vec::new();

        // The pen first: its ink is what must never wait.
        for (dev, is_pos, is_raw) in [(pen_pos.as_ref(), true, false), (pen_raw.as_ref(), pos_is_raw, true)] {
            let Some(dev) = dev else { continue };
            events.clear();
            dev.read(&mut events);
            for e in &events {
                match (e.kind, e.code) {
                    (EV_ABS, ABS_X) if is_pos => (ps.x, ps.moved) = (e.value, true),
                    (EV_ABS, ABS_Y) if is_pos => (ps.y, ps.moved) = (e.value, true),
                    (EV_ABS, ABS_PRESSURE) if is_raw => ps.pressure = e.value,
                    (EV_KEY, BTN_TOOL_PEN) if is_pos => ps.near = e.value != 0,
                    (EV_KEY, BTN_TOOL_RUBBER) if is_pos => (ps.rubber, ps.near) = (e.value != 0, e.value != 0),
                    (EV_KEY, BTN_STYLUS) if is_pos => ps.button = e.value != 0,
                    (EV_KEY, BTN_TOUCH) if is_pos => ps.touching = e.value != 0,
                    (EV_SYN, SYN_REPORT) if is_pos => {
                        let phase = match (ps.was_touching, ps.touching) {
                            (false, true) => Some(Phase::Down),
                            (true, true) if ps.moved => Some(Phase::Move),
                            (true, false) => Some(Phase::Up),
                            _ => None,
                        };
                        ps.was_touching = ps.touching;
                        ps.moved = false;
                        if !ps.near && !ps.touching {
                            pen_left = Instant::now();
                        }
                        if let Some(phase) = phase {
                            last_input = Instant::now();
                            let (x, y) = pen_axes.map(ps.x, ps.y, display.w, display.h);
                            // No pressure reading: a medium, even line.
                            let pressure = if pressure_max > 0 { (ps.pressure as i64 * 255 / pressure_max as i64).clamp(1, 255) as u8 } else { 160 };
                            // For the log, once: which of the two this pen's button reports as.
                            static SEEN: [std::sync::Once; 2] = [std::sync::Once::new(), std::sync::Once::new()];
                            if ps.button {
                                SEEN[0].call_once(|| eprintln!("planner: pen side button seen (highlights)"));
                            }
                            if ps.rubber {
                                SEEN[1].call_once(|| eprintln!("planner: pen eraser end seen (erases)"));
                            }
                            app.pen_button = ps.button;
                            damage.extend(app.pen(phase, x, y, pressure, ps.rubber));
                        }
                    }
                    _ => {}
                }
            }
        }

        events.clear();
        touch.read(&mut events);
        for e in &events {
            match (e.kind, e.code) {
                (EV_ABS, ABS_MT_SLOT) => ts.slot = e.value,
                // Only the first finger: the planner has no two-finger gestures.
                (EV_ABS, _) if ts.slot != 0 => {}
                (EV_ABS, ABS_MT_TRACKING_ID) => ts.change = Some(e.value >= 0),
                (EV_ABS, ABS_MT_POSITION_X) => (ts.x, ts.moved) = (e.value, true),
                (EV_ABS, ABS_MT_POSITION_Y) => (ts.y, ts.moved) = (e.value, true),
                (EV_SYN, SYN_REPORT) => {
                    let phase = match (ts.change.take(), ts.down) {
                        (Some(true), false) => Some(Phase::Down),
                        (Some(false), true) => Some(Phase::Up),
                        (None, true) if ts.moved => Some(Phase::Move),
                        _ => None,
                    };
                    ts.moved = false;
                    let Some(phase) = phase else { continue };
                    ts.down = phase != Phase::Up;
                    // A hand on the screen while the pen is near, or just after, is not a tap.
                    if ps.near || ps.touching || pen_left.elapsed() < PALM_GUARD {
                        continue;
                    }
                    last_input = Instant::now();
                    let (x, y) = touch_axes.map(ts.x, ts.y, display.w, display.h);
                    damage.extend(app.touch(phase, x, y));
                }
                _ => {}
            }
        }

        if damage.is_empty() {
            damage.extend(app.tick());
        }
        // Several pieces of live ink from one turn of the loop go out as one update.
        let mut ink = Rect::default();
        for d in damage {
            if d.mode == Refresh::Ink {
                ink = ink.union(d.rect);
            } else {
                if !ink.is_empty() {
                    display.present(&app, Damage { rect: std::mem::take(&mut ink), mode: Refresh::Ink });
                }
                display.present(&app, d);
            }
        }
        if !ink.is_empty() {
            display.present(&app, Damage { rect: ink, mode: Refresh::Ink });
        }
        if last_input.elapsed() > IDLE_EXIT {
            eprintln!("planner: idle for {} minutes, leaving", IDLE_EXIT.as_secs() / 60);
            break;
        }
    }
    app.flush();
    Ok(())
}
