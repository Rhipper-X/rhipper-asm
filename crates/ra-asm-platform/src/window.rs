//! The host of a console's program on Windows: a window for its picture, the keyboard and an
//! XInput gamepad for its controllers, and a wave-out device for its sound. It is written on the
//! system's own calls, so the engine takes no windowing or audio library with it.
//!
//! The keyboard's layout: the arrows are the direction pad; `Z` cross, `X` circle, `A` square,
//! `S` triangle; `Q` and `W` the upper shoulder buttons, `1` and `2` the lower; `Enter` start and
//! `Backspace` select. A gamepad's buttons are the pad's by their places. `F9` goes on to the next
//! of what is shown over the picture ([`crate::meter`]).
//!
//! The window opens over the whole screen, without a border; `F11` or `Alt+Enter` make it a
//! window among the others and back, and `Alt+F4` closes it.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::ffi::c_void;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::host::{Audio, Frame, Input, Video};
use crate::pad;

#[repr(C)]
struct WndClass {
    style: u32,
    procedure: unsafe extern "system" fn(isize, u32, usize, isize) -> isize,
    class_extra: i32,
    window_extra: i32,
    instance: isize,
    icon: isize,
    cursor: isize,
    background: isize,
    menu: *const u16,
    name: *const u16,
}

#[repr(C)]
#[derive(Default)]
struct Msg {
    window: isize,
    message: u32,
    wparam: usize,
    lparam: isize,
    time: u32,
    point: [i32; 2],
    private: u32,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
#[derive(Default)]
struct MonitorInfo {
    size: u32,
    screen: Rect,
    work: Rect,
    flags: u32,
}

#[repr(C)]
struct BitmapInfo {
    size: u32,
    width: i32,
    height: i32,
    planes: u16,
    bits: u16,
    compression: u32,
    image_size: u32,
    x_per_meter: i32,
    y_per_meter: i32,
    colours_used: u32,
    colours_important: u32,
}

#[repr(C)]
struct WaveFormat {
    tag: u16,
    channels: u16,
    rate: u32,
    bytes_per_second: u32,
    block_align: u16,
    bits: u16,
    extra: u16,
}

#[repr(C)]
struct WaveHeader {
    data: *mut u8,
    length: u32,
    recorded: u32,
    user: usize,
    flags: u32,
    loops: u32,
    next: *mut WaveHeader,
    reserved: usize,
}

#[repr(C)]
#[derive(Default)]
struct XInputState {
    packet: u32,
    buttons: u16,
    left_trigger: u8,
    right_trigger: u8,
    thumbs: [i16; 4],
}

#[link(name = "user32")]
unsafe extern "system" {
    fn RegisterClassW(class: *const WndClass) -> u16;
    fn CreateWindowExW(
        ex_style: u32,
        class: *const u16,
        title: *const u16,
        style: u32,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        parent: isize,
        menu: isize,
        instance: isize,
        parameter: *const c_void,
    ) -> isize;
    fn DefWindowProcW(window: isize, message: u32, wparam: usize, lparam: isize) -> isize;
    fn PeekMessageW(message: *mut Msg, window: isize, min: u32, max: u32, remove: u32) -> i32;
    fn TranslateMessage(message: *const Msg) -> i32;
    fn DispatchMessageW(message: *const Msg) -> isize;
    fn GetDC(window: isize) -> isize;
    fn ReleaseDC(window: isize, context: isize) -> i32;
    fn GetClientRect(window: isize, rect: *mut Rect) -> i32;
    fn AdjustWindowRect(rect: *mut Rect, style: u32, menu: i32) -> i32;
    fn ShowWindow(window: isize, command: i32) -> i32;
    fn DestroyWindow(window: isize) -> i32;
    fn GetAsyncKeyState(key: i32) -> i16;
    fn GetForegroundWindow() -> isize;
    fn LoadCursorW(instance: isize, name: *const u16) -> isize;
    fn SetCursor(cursor: isize) -> isize;
    fn GetWindowRect(window: isize, rect: *mut Rect) -> i32;
    fn SetWindowLongPtrW(window: isize, index: i32, value: isize) -> isize;
    fn SetWindowPos(window: isize, after: isize, x: i32, y: i32, width: i32, height: i32, flags: u32) -> i32;
    fn SetForegroundWindow(window: isize) -> i32;
    fn MonitorFromWindow(window: isize, otherwise: u32) -> isize;
    fn GetMonitorInfoW(monitor: isize, info: *mut MonitorInfo) -> i32;
}

#[link(name = "gdi32")]
unsafe extern "system" {
    fn StretchDIBits(
        context: isize,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        source_x: i32,
        source_y: i32,
        source_width: i32,
        source_height: i32,
        bits: *const c_void,
        info: *const BitmapInfo,
        usage: u32,
        operation: u32,
    ) -> i32;
    fn SetStretchBltMode(context: isize, mode: i32) -> i32;
    fn PatBlt(context: isize, x: i32, y: i32, width: i32, height: i32, operation: u32) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> isize;
    fn LoadLibraryW(name: *const u16) -> isize;
    fn GetProcAddress(module: isize, name: *const u8) -> *const c_void;
}

#[link(name = "winmm")]
unsafe extern "system" {
    fn waveOutOpen(device: *mut isize, id: u32, format: *const WaveFormat, callback: usize, instance: usize, flags: u32) -> u32;
    fn waveOutPrepareHeader(device: isize, header: *mut WaveHeader, size: u32) -> u32;
    fn waveOutWrite(device: isize, header: *mut WaveHeader, size: u32) -> u32;
    fn waveOutUnprepareHeader(device: isize, header: *mut WaveHeader, size: u32) -> u32;
    fn waveOutReset(device: isize) -> u32;
    fn waveOutClose(device: isize) -> u32;
}

const WM_CLOSE: u32 = 0x0010;
const WM_KEYDOWN: u32 = 0x0100;
const WM_SETCURSOR: u32 = 0x0020;
const WM_SYSKEYDOWN: u32 = 0x0104;
const WM_SYSCHAR: u32 = 0x0106;
const WS_OVERLAPPEDWINDOW: u32 = 0x00cf_0000;
const WS_POPUP: u32 = 0x8000_0000;
const WS_VISIBLE: u32 = 0x1000_0000;
const F11: usize = 0x7a;
const ENTER: usize = 0x0d;
const WAVE_DONE: u32 = 1;
/// The most sound queued at the device before more is dropped: a run slower than the console
/// would otherwise fall ever further behind its own picture.
const QUEUED_MOST: usize = 12;
/// The frames of sound kept at the device: so many may come late before it runs dry, which is
/// heard as a pop. The frames' own time follows how far the queue is from it, as the device's
/// clock and the system's never quite agree.
const QUEUED_AIM: usize = 4;

/// The person closed the window. One program runs in a process, so one flag serves.
static CLOSED: AtomicBool = AtomicBool::new(false);
/// The window's handle while it is open, for a card another thread shows over it.
static HANDLE: AtomicIsize = AtomicIsize::new(0);
/// The next window opens as a window among the others, not over the screen.
static WINDOWED: AtomicBool = AtomicBool::new(false);
/// The window is over the whole screen.
static FULL: AtomicBool = AtomicBool::new(false);
/// Where the window was before it went over the screen, once it has been anywhere.
static PLACE: Mutex<Option<Rect>> = Mutex::new(None);

/// Has the program's window open as a window among the others.
pub fn windowed() {
    WINDOWED.store(true, Ordering::Relaxed);
}

/// The screen the window is on, all of it.
fn screen(window: isize) -> Rect {
    let mut info = MonitorInfo { size: size_of::<MonitorInfo>() as u32, ..MonitorInfo::default() };
    // SAFETY: the call fills a local whose size it is told; the primary screen stands in.
    unsafe { GetMonitorInfoW(MonitorFromWindow(window, 1), &raw mut info) };
    info.screen
}

/// Puts the window over its screen without a border, or back where it was.
fn turn(window: isize, full: bool) {
    let screen = screen(window);
    let (style, to) = if full {
        let mut before = Rect::default();
        // SAFETY: the call fills a local.
        unsafe { GetWindowRect(window, &raw mut before) };
        *PLACE.lock().unwrap_or_else(PoisonError::into_inner) = Some(before);
        (WS_POPUP, screen)
    } else {
        let before = *PLACE.lock().unwrap_or_else(PoisonError::into_inner);
        (WS_OVERLAPPEDWINDOW, before.unwrap_or_else(|| amid(&screen)))
    };
    FULL.store(full, Ordering::Relaxed);
    // SAFETY: the window is this process's; its frame is drawn anew (SWP_FRAMECHANGED).
    unsafe {
        SetWindowLongPtrW(window, -16, (style | WS_VISIBLE) as isize);
        SetWindowPos(window, 0, to.left, to.top, to.right - to.left, to.bottom - to.top, 0x20);
    }
}

/// Where a window among the others goes at first: a console's picture, twice as large where the
/// screen has the room, in its middle.
fn amid(screen: &Rect) -> Rect {
    let (width, height) = (screen.right - screen.left, screen.bottom - screen.top);
    let times = if width > 1500 && height > 1100 { 2 } else { 1 };
    let mut rect = Rect { left: 0, top: 0, right: 640 * times, bottom: 480 * times };
    // SAFETY: the call changes a local.
    unsafe { AdjustWindowRect(&raw mut rect, WS_OVERLAPPEDWINDOW, 0) };
    let (wide, high) = (rect.right - rect.left, rect.bottom - rect.top);
    let (left, top) = (screen.left + (width - wide) / 2, screen.top + (height - high) / 2);
    Rect { left, top, right: left + wide, bottom: top + high }
}

/// Where a picture of `frame` goes in an area of `area`: as large as fits in the shape it has on
/// its console's screen (a television's 4 to 3, whatever its pixels; a handheld's own), amid it.
pub(crate) fn fit(area: (i32, i32), frame: (u32, u32)) -> (i32, i32, i32, i32) {
    let (across, down) = if frame == (480, 272) { (480, 272) } else { (4, 3) };
    let width = area.0.min(area.1 * across / down);
    let height = area.1.min(area.0 * down / across);
    ((area.0 - width) / 2, (area.1 - height) / 2, width, height)
}

/// The program's window, when it has one open.
pub fn handle() -> Option<isize> {
    Some(HANDLE.load(Ordering::Relaxed)).filter(|&window| window != 0)
}

unsafe extern "system" fn procedure(window: isize, message: u32, wparam: usize, lparam: isize) -> isize {
    if message == WM_CLOSE {
        CLOSED.store(true, Ordering::Relaxed);
        return 0;
    }
    // F9 as it goes down, not as it repeats while it is held.
    if message == WM_KEYDOWN && wparam == 0x78 && lparam & (1 << 30) == 0 {
        crate::meter::cycle();
        return 0;
    }
    let turns = (message == WM_KEYDOWN && wparam == F11) || (message == WM_SYSKEYDOWN && wparam == ENTER);
    if turns && lparam & (1 << 30) == 0 {
        turn(window, !FULL.load(Ordering::Relaxed));
        return 0;
    }
    // The system would beep at a key with Alt that no menu has.
    if message == WM_SYSCHAR && wparam == ENTER {
        return 0;
    }
    // No pointer over the picture while there is nothing but it.
    if message == WM_SETCURSOR && lparam & 0xffff == 1 && FULL.load(Ordering::Relaxed) {
        unsafe { SetCursor(0) };
        return 1;
    }
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// A buffer of sound at the device: its header, which the device holds a pointer to, and its
/// samples, both kept where they are until the device is done with them.
struct Queued {
    header: Box<WaveHeader>,
    _samples: Vec<i16>,
}

pub struct Window {
    window: isize,
    /// When the last frame was shown and the messages were last read.
    shown: Instant,
    pumped: Instant,
    /// The frame's time, by the rate the frames come at.
    frame_time: Duration,
    wave: isize,
    wave_rate: u32,
    queued: VecDeque<Queued>,
    /// `XInputGetState`, when the system has the library.
    xinput: Option<unsafe extern "system" fn(u32, *mut XInputState) -> u32>,
}

impl Window {
    /// A window titled `title`, over the whole screen unless [`windowed`] says otherwise; `None`
    /// when the system gives none (a session without a desktop).
    pub fn open(title: &str) -> Option<Self> {
        CLOSED.store(false, Ordering::Relaxed);
        let class_name = wide("RhipperConsole");
        let full = !WINDOWED.load(Ordering::Relaxed);
        FULL.store(full, Ordering::Relaxed);
        *PLACE.lock().unwrap_or_else(PoisonError::into_inner) = None;
        // The screen the person is at.
        // SAFETY: the call names the window in front.
        let screen = screen(unsafe { GetForegroundWindow() });
        let (style, rect) = if full { (WS_POPUP, screen) } else { (WS_OVERLAPPEDWINDOW, amid(&screen)) };
        // SAFETY: the calls take pointers to locals that outlive them, and the class's procedure
        // is a function of this module, which the process never unloads.
        let window = unsafe {
            let instance = GetModuleHandleW(std::ptr::null());
            let class = WndClass {
                style: 0,
                procedure,
                class_extra: 0,
                window_extra: 0,
                instance,
                icon: 0,
                // IDC_ARROW.
                cursor: LoadCursorW(0, 32512 as *const u16),
                background: 0,
                menu: std::ptr::null(),
                name: class_name.as_ptr(),
            };
            // A second window of the process finds the class there already.
            RegisterClassW(&raw const class);
            let window = CreateWindowExW(
                0,
                class_name.as_ptr(),
                wide(title).as_ptr(),
                style,
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
                0,
                0,
                instance,
                std::ptr::null(),
            );
            if window == 0 {
                return None;
            }
            ShowWindow(window, 5);
            SetForegroundWindow(window);
            HANDLE.store(window, Ordering::Relaxed);
            window
        };
        let xinput = ["xinput1_4.dll", "xinput1_3.dll", "xinput9_1_0.dll"].iter().find_map(|name| {
            // SAFETY: the library's function has the signature its documentation gives.
            unsafe {
                let module = LoadLibraryW(wide(name).as_ptr());
                let found = if module == 0 { std::ptr::null() } else { GetProcAddress(module, c"XInputGetState".as_ptr().cast()) };
                (!found.is_null())
                    .then(|| std::mem::transmute::<*const c_void, unsafe extern "system" fn(u32, *mut XInputState) -> u32>(found))
            }
        });
        let now = Instant::now();
        Some(Self {
            window,
            shown: now,
            pumped: now,
            frame_time: Duration::from_nanos(1_000_000_000 / 60),
            wave: 0,
            wave_rate: 0,
            queued: VecDeque::new(),
            xinput,
        })
    }

    /// Reads the window's messages; `false` once the person closed it.
    fn pump(&mut self) -> bool {
        self.pumped = Instant::now();
        let mut message = Msg::default();
        // SAFETY: the message is a local the calls fill and read.
        unsafe {
            while PeekMessageW(&raw mut message, 0, 0, 0, 1) != 0 {
                TranslateMessage(&raw const message);
                DispatchMessageW(&raw const message);
            }
        }
        !CLOSED.load(Ordering::Relaxed)
    }

    fn key(key: i32) -> bool {
        // SAFETY: the call reads the keyboard's state.
        unsafe { GetAsyncKeyState(key).cast_unsigned() & 0x8000 != 0 }
    }

    /// Whether the keys are the program's: its window is in front, and no key with Alt is held, which
    /// is the window's.
    fn listens(&self) -> bool {
        // SAFETY: the call names the window in front.
        unsafe { GetForegroundWindow() == self.window && !Self::key(0x12) }
    }

    /// Whether the key of a number of the system's is held, for one no controller has a button for.
    pub fn holds(&self, key: i32) -> bool {
        self.listens() && Self::key(key)
    }

    fn keyboard(&self) -> u16 {
        if !self.listens() {
            return 0;
        }
        const KEYS: [(i32, u16); 14] = [
            (0x26, pad::UP),
            (0x28, pad::DOWN),
            (0x25, pad::LEFT),
            (0x27, pad::RIGHT),
            (0x5a, pad::CROSS),
            (0x58, pad::CIRCLE),
            (0x41, pad::SQUARE),
            (0x53, pad::TRIANGLE),
            (0x51, pad::L1),
            (0x57, pad::R1),
            (0x31, pad::L2),
            (0x32, pad::R2),
            (0x0d, pad::START),
            (0x08, pad::SELECT),
        ];
        KEYS.iter().filter(|(key, _)| Self::key(*key)).fold(0, |buttons, (_, button)| buttons | button)
    }

    /// The gamepad `index` as a pad, when one is connected.
    fn gamepad(&self, index: u32) -> Option<pad::State> {
        let mut state = XInputState::default();
        // SAFETY: the function fills the state it is handed.
        if unsafe { (self.xinput?)(index, &raw mut state) } != 0 {
            return None;
        }
        const BUTTONS: [(u16, u16); 14] = [
            (0x0001, pad::UP),
            (0x0002, pad::DOWN),
            (0x0004, pad::LEFT),
            (0x0008, pad::RIGHT),
            (0x0010, pad::START),
            (0x0020, pad::SELECT),
            (0x0040, pad::L3),
            (0x0080, pad::R3),
            (0x0100, pad::L1),
            (0x0200, pad::R1),
            (0x1000, pad::CROSS),
            (0x2000, pad::CIRCLE),
            (0x4000, pad::SQUARE),
            (0x8000, pad::TRIANGLE),
        ];
        let mut buttons = BUTTONS.iter().filter(|(bit, _)| state.buttons & bit != 0).fold(0, |all, (_, button)| all | button);
        if state.left_trigger > 64 {
            buttons |= pad::L2;
        }
        if state.right_trigger > 64 {
            buttons |= pad::R2;
        }
        // The pad's sticks run from 0 to 255 with down and right the high end.
        let axis = |v: i16, flip: bool| {
            let v = if flip { -(i32::from(v) + 1) } else { i32::from(v) };
            ((v + 0x8000) >> 8) as u8
        };
        let [lx, ly, rx, ry] = state.thumbs;
        Some(pad::State { buttons, sticks: [axis(rx, false), axis(ry, true), axis(lx, false), axis(ly, true)], mode: false })
    }

    fn close_wave(&mut self) {
        if self.wave != 0 {
            // SAFETY: the device is open, and the reset hands every buffer back before the close.
            unsafe {
                waveOutReset(self.wave);
                for mut buffer in self.queued.drain(..) {
                    waveOutUnprepareHeader(self.wave, &raw mut *buffer.header, size_of::<WaveHeader>() as u32);
                }
                waveOutClose(self.wave);
            }
            self.wave = 0;
        }
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        self.close_wave();
        HANDLE.store(0, Ordering::Relaxed);
        // SAFETY: the window is this value's own.
        unsafe {
            DestroyWindow(self.window);
        }
    }
}

/// The window as each part of the host: one window is the picture, the input and the sound.
pub struct Shared(pub Rc<RefCell<Window>>);

impl Video for Shared {
    fn present(&mut self, frame: &Frame) -> bool {
        let mut window = self.0.borrow_mut();
        if !window.pump() {
            return false;
        }
        window.draw(frame);
        window.pace();
        true
    }

    fn idle(&mut self) -> bool {
        let mut window = self.0.borrow_mut();
        window.pumped.elapsed() < Duration::from_millis(30) || window.pump()
    }
}

impl Window {
    /// The window's handle, for what shows in it by other means than [`Self::draw`].
    pub fn handle(&self) -> isize {
        self.window
    }

    /// Reads the window's messages at a frame's end; `false` once the person closed it.
    pub fn answer(&mut self) -> bool {
        self.pump()
    }

    /// Puts a picture in the window, as large as fits in the shape its console's screen has.
    pub fn draw(&mut self, frame: &Frame) {
        let window = self;
        let info = BitmapInfo {
            size: size_of::<BitmapInfo>() as u32,
            width: frame.width.cast_signed(),
            // A negative height is a picture whose first row is the top one.
            height: -frame.height.cast_signed(),
            planes: 1,
            bits: 32,
            compression: 0,
            image_size: 0,
            x_per_meter: 0,
            y_per_meter: 0,
            colours_used: 0,
            colours_important: 0,
        };
        let mut client = Rect::default();
        // SAFETY: the pixels are `width * height` words, as the header says, and the device
        // context is released where it was taken.
        unsafe {
            let context = GetDC(window.window);
            GetClientRect(window.window, &raw mut client);
            // COLORONCOLOR: the pixels as they are, not averaged.
            SetStretchBltMode(context, 3);
            let (left, top, width, height) = fit((client.right, client.bottom), (frame.width, frame.height));
            // BLACKNESS, on each side the picture leaves.
            for (x, y, w, h) in [
                (0, 0, client.right, top),
                (0, top + height, client.right, client.bottom - top - height),
                (0, top, left, height),
                (left + width, top, client.right - left - width, height),
            ] {
                if w > 0 && h > 0 {
                    PatBlt(context, x, y, w, h, 0x42);
                }
            }
            StretchDIBits(
                context,
                left,
                top,
                width,
                height,
                0,
                0,
                frame.width.cast_signed(),
                frame.height.cast_signed(),
                frame.pixels.as_ptr().cast(),
                &raw const info,
                0,
                0x00cc_0020,
            );
            ReleaseDC(window.window, context);
        }
    }

    /// Ends a frame that was shown: waits for its time, and tells the graphs.
    pub fn pace(&mut self) {
        let window = self;
        // A run faster than the console waits for the frame's time.
        let due = window.shown + window.frame_time;
        let now = Instant::now();
        let mut waited = Duration::ZERO;
        if due > now {
            std::thread::sleep(due - now);
            waited = now.elapsed();
            crate::profile::waited(waited);
            window.shown = due;
        } else {
            // A late frame's time is made up by the next ones, unless the run is further behind
            // than a person would not see it hurry.
            window.shown = due.max(now.checked_sub(window.frame_time * 3).unwrap_or(now));
        }
        crate::meter::frame(window.frame_time, waited);
    }
}

impl Input for Shared {
    fn pad(&mut self, port: usize) -> Option<pad::State> {
        let window = self.0.borrow();
        let gamepad = window.gamepad(port as u32);
        // The keyboard is the first port's, with the gamepad's buttons when there is one.
        if port == 0 {
            let mut state = gamepad.unwrap_or_default();
            state.buttons |= window.keyboard();
            return Some(state);
        }
        gamepad
    }
}

impl Audio for Shared {
    fn play(&mut self, samples: &[[i16; 2]], rate: u32) {
        let mut window = self.0.borrow_mut();
        if samples.is_empty() {
            return;
        }
        if window.wave_rate != rate {
            window.close_wave();
            let format = WaveFormat { tag: 1, channels: 2, rate, bytes_per_second: rate * 4, block_align: 4, bits: 16, extra: 0 };
            let mut device = 0;
            // SAFETY: the format is a local the call reads; the mapper picks the device.
            if unsafe { waveOutOpen(&raw mut device, u32::MAX, &raw const format, 0, 0, 0) } != 0 {
                return;
            }
            window.wave = device;
            window.wave_rate = rate;
        }
        // The samples of a frame last as long as the frame: a program may turn from one television
        // system to the other.
        window.frame_time = Duration::from_nanos(1_000_000_000 * samples.len() as u64 / u64::from(rate));
        let size = size_of::<WaveHeader>() as u32;
        // The buffers the device finished are taken back.
        while window.queued.front().is_some_and(|b| b.header.flags & WAVE_DONE != 0) {
            if let Some(mut done) = window.queued.pop_front() {
                // SAFETY: the device is done with the buffer.
                unsafe {
                    waveOutUnprepareHeader(window.wave, &raw mut *done.header, size);
                }
            }
        }
        if window.queued.len() >= QUEUED_MOST {
            return;
        }
        // At the start, or run dry, the device is given silence to be ahead by.
        if window.queued.is_empty() {
            for _ in 1..QUEUED_AIM {
                window.queue(vec![0; samples.len() * 2]);
            }
        }
        window.frame_time = paced(window.frame_time, window.queued.len());
        window.queue(samples.iter().flatten().copied().collect());
    }
}

/// The time of a frame of `time` with `queued` frames of sound at the device: a five hundredth
/// longer for each more than [`QUEUED_AIM`] less the one about to be queued, shorter for each
/// less, at most a hundredth.
fn paced(time: Duration, queued: usize) -> Duration {
    let over = (queued as f64 + 1.0 - QUEUED_AIM as f64).clamp(-5.0, 5.0);
    time.mul_f64(1.0 + over / 500.0)
}

impl Window {
    /// Hands the device the samples, a left and a right in turn.
    fn queue(&mut self, mut flat: Vec<i16>) {
        let size = size_of::<WaveHeader>() as u32;
        let mut header = Box::new(WaveHeader {
            data: flat.as_mut_ptr().cast(),
            length: (flat.len() * 2) as u32,
            recorded: 0,
            user: 0,
            flags: 0,
            loops: 0,
            next: std::ptr::null_mut(),
            reserved: 0,
        });
        // SAFETY: the header and the samples stay where they are, in the queue, until the device
        // marks the header done.
        let written =
            unsafe { waveOutPrepareHeader(self.wave, &raw mut *header, size) == 0 && waveOutWrite(self.wave, &raw mut *header, size) == 0 };
        if written {
            self.queued.push_back(Queued { header, _samples: flat });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fit;

    #[test]
    fn a_picture_keeps_the_shape_it_has_on_its_console() {
        assert_eq!(fit((1920, 1080), (320, 240)), (240, 0, 1440, 1080));
        assert_eq!(fit((1920, 1080), (640, 240)), (240, 0, 1440, 1080));
        assert_eq!(fit((900, 1000), (256, 240)), (0, 162, 900, 675));
        assert_eq!(fit((960, 544), (480, 272)), (0, 0, 960, 544));
    }
}
