//! The plain data of the SDK: errors, capability bits, and the records a console fills in.
//!
//! Every record that crosses the C ABI is `#[repr(C)]`, is made of fixed-width fields laid out so
//! that no padding falls between them, and has a twin of the same name in `include/ra_sdk.h`.
//! A value a C caller could get wrong, a pixel format or a device's kind, is a number with named
//! constants and never a Rust enum inside such a record.
//!
//! Multi-byte data a program hands over or gets back, pixels and sound samples, is in the
//! machine's own byte order; [`caps::BIG_ENDIAN`] says which that is.

use core::fmt;

/// What went wrong. Over the C ABI an error is the negative of its number; zero is success.
#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Error {
    /// The console does not have this capability at all.
    Unsupported = 1,
    /// No console is installed behind the C ABI yet.
    NotInstalled = 2,
    /// An argument is out of range, null, or not text.
    InvalidArgument = 3,
    /// No such file, device, region or port.
    NotFound = 4,
    /// The port or slot exists and nothing is plugged into it.
    NotConnected = 5,
    /// The handle is not one the console gave out, or is closed.
    BadHandle = 6,
    /// The thing is in use and cannot be had now.
    Busy = 7,
    /// Out of memory, or out of handles.
    NoMemory = 8,
    /// The device is full.
    NoSpace = 9,
    /// The device or file cannot be written.
    ReadOnly = 10,
    /// The thing to create is already there.
    Exists = 11,
    /// A name does not fit the record it goes into.
    TooLong = 12,
    /// The wait ended before the thing waited for happened.
    TimedOut = 13,
    /// The device failed.
    Io = 14,
}

/// The result of every call of the SDK.
pub type Result<T> = core::result::Result<T, Error>;

impl Error {
    /// Every error, in the order of its number.
    pub const ALL: [Error; 14] = [
        Error::Unsupported,
        Error::NotInstalled,
        Error::InvalidArgument,
        Error::NotFound,
        Error::NotConnected,
        Error::BadHandle,
        Error::Busy,
        Error::NoMemory,
        Error::NoSpace,
        Error::ReadOnly,
        Error::Exists,
        Error::TooLong,
        Error::TimedOut,
        Error::Io,
    ];

    /// The status the C ABI returns for this error: its number, negative.
    pub const fn code(self) -> i32 {
        -(self as i32)
    }

    /// The error of a negative status. A negative status this version does not know is
    /// [`Error::Io`], so that a newer console's error is still an error.
    pub fn from_code(code: i32) -> Option<Error> {
        if code >= 0 {
            return None;
        }
        Some(Error::ALL.into_iter().find(|e| e.code() == code).unwrap_or(Error::Io))
    }

    /// The name the header gives the error's status.
    pub const fn name(self) -> &'static str {
        match self {
            Error::Unsupported => "RA_SDK_UNSUPPORTED",
            Error::NotInstalled => "RA_SDK_NOT_INSTALLED",
            Error::InvalidArgument => "RA_SDK_INVALID_ARGUMENT",
            Error::NotFound => "RA_SDK_NOT_FOUND",
            Error::NotConnected => "RA_SDK_NOT_CONNECTED",
            Error::BadHandle => "RA_SDK_BAD_HANDLE",
            Error::Busy => "RA_SDK_BUSY",
            Error::NoMemory => "RA_SDK_NO_MEMORY",
            Error::NoSpace => "RA_SDK_NO_SPACE",
            Error::ReadOnly => "RA_SDK_READ_ONLY",
            Error::Exists => "RA_SDK_EXISTS",
            Error::TooLong => "RA_SDK_TOO_LONG",
            Error::TimedOut => "RA_SDK_TIMED_OUT",
            Error::Io => "RA_SDK_IO",
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Error::Unsupported => "the console does not have this capability",
            Error::NotInstalled => "no console is installed",
            Error::InvalidArgument => "an argument is not valid",
            Error::NotFound => "not found",
            Error::NotConnected => "nothing is connected",
            Error::BadHandle => "the handle is not open",
            Error::Busy => "in use",
            Error::NoMemory => "out of memory",
            Error::NoSpace => "the device is full",
            Error::ReadOnly => "cannot be written",
            Error::Exists => "already exists",
            Error::TooLong => "the name is too long",
            Error::TimedOut => "timed out",
            Error::Io => "the device failed",
        })
    }
}

impl core::error::Error for Error {}

/// A status of the C ABI as a result: the value when it is zero or more, the error when negative.
pub fn status(code: i32) -> Result<i32> {
    match Error::from_code(code) {
        Some(error) => Err(error),
        None => Ok(code),
    }
}

/// The capability bits of [`Info::caps`]. A console sets the bit of what it has; a call into a
/// capability whose bit is clear returns [`Error::Unsupported`].
pub mod caps {
    /// The memory map and the allocator's region.
    pub const MEMORY: u32 = 1 << 0;
    /// The monotonic clock.
    pub const CLOCK: u32 = 1 << 1;
    /// A sleep that gives the time away instead of spinning.
    pub const SLEEP: u32 = 1 << 2;
    /// Threads, a mutex and an event, at least as cooperative stand-ins.
    pub const THREADS: u32 = 1 << 3;
    /// The threads are switched by a timer; clear, they run until they yield or wait.
    pub const PREEMPTIVE: u32 = 1 << 4;
    /// Files on at least one device.
    pub const FILES: u32 = 1 << 5;
    /// A frame to draw into.
    pub const FRAME: u32 = 1 << 6;
    /// The vertical blank can be waited for and counted.
    pub const VBLANK: u32 = 1 << 7;
    /// The frame can be indexed, with a palette.
    pub const PALETTE: u32 = 1 << 8;
    /// The sound stream.
    pub const SOUND: u32 = 1 << 9;
    /// Controller ports.
    pub const INPUT: u32 = 1 << 10;
    /// The text log goes somewhere.
    pub const LOG: u32 = 1 << 11;
    /// The machine is big-endian.
    pub const BIG_ENDIAN: u32 = 1 << 12;
    /// An operating system runs under the SDK; clear, the SDK is on the bare machine.
    pub const KERNEL: u32 = 1 << 13;
}

/// What the console is.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Info {
    /// The console's short name, padded with zero bytes.
    pub name: [u8; 16],
    /// The [`caps`] bits.
    pub caps: u32,
    /// The processors a program's threads run on.
    pub cpus: u32,
    /// The controller ports; [`Info::pad_ports`] of them can be read.
    pub pad_ports: u32,
    /// Zero.
    pub reserved: u32,
    /// The main memory, in bytes.
    pub ram_bytes: u64,
}

impl Info {
    /// A console of this name with nothing else: no capability, one processor, no memory.
    pub fn named(name: &str) -> Info {
        Info { name: padded(name), caps: 0, cpus: 1, pad_ports: 0, reserved: 0, ram_bytes: 0 }
    }

    /// The name as text.
    pub fn name(&self) -> &str {
        unpadded(&self.name)
    }

    /// Whether every bit of `caps` is set.
    pub const fn has(&self, caps: u32) -> bool {
        self.caps & caps == caps
    }
}

/// A span of the machine's address space.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Region {
    /// The address of the first byte.
    pub base: usize,
    /// The bytes in it.
    pub len: usize,
}

/// What a [`MemoryRegion`] holds.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemoryKind(pub u32);

impl MemoryKind {
    /// The main memory.
    pub const MAIN: MemoryKind = MemoryKind(0);
    /// Memory the video hardware reads.
    pub const VIDEO: MemoryKind = MemoryKind(1);
    /// Memory the sound hardware reads.
    pub const SOUND: MemoryKind = MemoryKind(2);
    /// The cartridge or the boot ROM; read only.
    pub const ROM: MemoryKind = MemoryKind(3);
    /// Memory an expansion added.
    pub const EXPANSION: MemoryKind = MemoryKind(4);
}

/// One region of the memory map.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemoryRegion {
    /// Where it is.
    pub region: Region,
    /// What it holds.
    pub kind: MemoryKind,
    /// Zero.
    pub reserved: u32,
}

/// The kind of a device that holds files.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DeviceKind(pub u32);

impl DeviceKind {
    /// The disc in the drive.
    pub const DISC: DeviceKind = DeviceKind(0);
    /// The cartridge's own file system.
    pub const CART: DeviceKind = DeviceKind(1);
    /// A memory card or a controller's pack.
    pub const CARD: DeviceKind = DeviceKind(2);
    /// The development machine at the other end of a link.
    pub const HOST: DeviceKind = DeviceKind(3);
    /// A disk of the console's own.
    pub const DISK: DeviceKind = DeviceKind(4);
}

/// The bits of [`Device::flags`].
pub mod device {
    /// The medium is in: a disc in the drive, a card in the slot.
    pub const PRESENT: u32 = 1 << 0;
    /// Nothing on the device can be written.
    pub const READ_ONLY: u32 = 1 << 1;
    /// The medium can be taken out while the program runs.
    pub const REMOVABLE: u32 = 1 << 2;
}

/// A device that holds files. Its name is the part of a path before `:/`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Device {
    /// The device's name, padded with zero bytes.
    pub name: [u8; 8],
    /// What it is.
    pub kind: DeviceKind,
    /// The [`device`] bits.
    pub flags: u32,
    /// The bytes it holds, zero when unknown.
    pub total_bytes: u64,
    /// The bytes still free, zero when unknown or read only.
    pub free_bytes: u64,
}

impl Device {
    /// The name as text.
    pub fn name(&self) -> &str {
        unpadded(&self.name)
    }
}

/// The bits of a file's open mode.
pub mod open {
    /// The file is read.
    pub const READ: u32 = 1 << 0;
    /// The file is written.
    pub const WRITE: u32 = 1 << 1;
    /// The file is made when it is not there.
    pub const CREATE: u32 = 1 << 2;
    /// The file is emptied.
    pub const TRUNCATE: u32 = 1 << 3;
    /// Every write goes to the end.
    pub const APPEND: u32 = 1 << 4;
    /// Every bit this version knows.
    pub const ALL: u32 = READ | WRITE | CREATE | TRUNCATE | APPEND;
}

/// Where a seek counts from.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Whence {
    /// The start of the file.
    Start = 0,
    /// The current position.
    Current = 1,
    /// The end of the file.
    End = 2,
}

impl Whence {
    /// The whence of its number.
    pub const fn from_u32(value: u32) -> Option<Whence> {
        match value {
            0 => Some(Whence::Start),
            1 => Some(Whence::Current),
            2 => Some(Whence::End),
            _ => None,
        }
    }
}

/// The bit of [`DirEntry::flags`] that says the entry is a directory.
pub const ENTRY_DIRECTORY: u32 = 1 << 0;

/// The bytes a directory entry's name can have.
pub const NAME_MAX: usize = 128;

/// One name in a directory.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DirEntry {
    /// The name's bytes; [`DirEntry::name_len`] of them count.
    pub name: [u8; NAME_MAX],
    /// The bytes of the name.
    pub name_len: u32,
    /// [`ENTRY_DIRECTORY`] or zero.
    pub flags: u32,
    /// The file's size in bytes; zero for a directory.
    pub size: u64,
}

impl DirEntry {
    /// An entry of this name, or [`Error::TooLong`].
    pub fn new(name: &str, size: u64, directory: bool) -> Result<DirEntry> {
        if name.len() > NAME_MAX {
            return Err(Error::TooLong);
        }
        let mut entry = DirEntry::default();
        entry.name[..name.len()].copy_from_slice(name.as_bytes());
        entry.name_len = name.len() as u32;
        entry.flags = if directory { ENTRY_DIRECTORY } else { 0 };
        entry.size = size;
        Ok(entry)
    }

    /// The name as text; empty when its bytes are not text.
    pub fn name(&self) -> &str {
        let len = (self.name_len as usize).min(NAME_MAX);
        core::str::from_utf8(&self.name[..len]).unwrap_or("")
    }

    /// Whether the entry is a directory.
    pub const fn is_directory(&self) -> bool {
        self.flags & ENTRY_DIRECTORY != 0
    }
}

impl Default for DirEntry {
    fn default() -> DirEntry {
        DirEntry { name: [0; NAME_MAX], name_len: 0, flags: 0, size: 0 }
    }
}

/// How a pixel of the frame is stored. A pixel wider than a byte is one word in the machine's own
/// byte order, and the names read from the word's top bit down.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PixelFormat(pub u32);

impl PixelFormat {
    /// 16 bits: five of red, six of green, five of blue.
    pub const RGB565: PixelFormat = PixelFormat(0);
    /// 16 bits: five each of red, green and blue, then one of alpha.
    pub const RGBA5551: PixelFormat = PixelFormat(1);
    /// 16 bits: one of alpha, then five each of red, green and blue.
    pub const ARGB1555: PixelFormat = PixelFormat(2);
    /// 32 bits: eight each of red, green, blue and alpha.
    pub const RGBA8888: PixelFormat = PixelFormat(3);
    /// 32 bits: eight each of alpha, red, green and blue.
    pub const ARGB8888: PixelFormat = PixelFormat(4);
    /// 8 bits: an index into the palette.
    pub const INDEXED8: PixelFormat = PixelFormat(5);

    /// The bytes of one pixel, or `None` for a format this version does not know.
    pub const fn bytes(self) -> Option<u32> {
        match self.0 {
            0..=2 => Some(2),
            3 | 4 => Some(4),
            5 => Some(1),
            _ => None,
        }
    }
}

/// The frame a program draws into.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameInfo {
    /// Pixels across.
    pub width: u32,
    /// Pixels down.
    pub height: u32,
    /// Bytes from one row's start to the next row's.
    pub stride: u32,
    /// How a pixel is stored.
    pub format: PixelFormat,
    /// Frames a second, in thousandths: 59940, 50000.
    pub refresh_mhz: u32,
    /// Zero.
    pub reserved: u32,
}

impl FrameInfo {
    /// The bytes of the whole frame.
    pub const fn bytes(&self) -> usize {
        self.stride as usize * self.height as usize
    }
}

/// The sound stream as the console opened it. Samples are signed 16-bit in the machine's own
/// byte order, the channels of one moment side by side.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SoundFormat {
    /// Samples a second, for each channel.
    pub rate: u32,
    /// One or two.
    pub channels: u32,
    /// The samples the stream holds before a push comes back short.
    pub capacity: u32,
    /// Zero.
    pub reserved: u32,
}

/// The bits of [`PadState::buttons`] and [`PadInfo::buttons`]. The four face buttons are named
/// by where they sit; the second set of directions is for a pad that has one in place of a
/// second stick.
pub mod button {
    /// The direction pad, up.
    pub const UP: u32 = 1 << 0;
    /// The direction pad, down.
    pub const DOWN: u32 = 1 << 1;
    /// The direction pad, left.
    pub const LEFT: u32 = 1 << 2;
    /// The direction pad, right.
    pub const RIGHT: u32 = 1 << 3;
    /// The lower face button.
    pub const SOUTH: u32 = 1 << 4;
    /// The right face button.
    pub const EAST: u32 = 1 << 5;
    /// The left face button.
    pub const WEST: u32 = 1 << 6;
    /// The upper face button.
    pub const NORTH: u32 = 1 << 7;
    /// The left shoulder.
    pub const L1: u32 = 1 << 8;
    /// The right shoulder.
    pub const R1: u32 = 1 << 9;
    /// The left trigger, as a button.
    pub const L2: u32 = 1 << 10;
    /// The right trigger, as a button.
    pub const R2: u32 = 1 << 11;
    /// The left stick pressed in.
    pub const L3: u32 = 1 << 12;
    /// The right stick pressed in.
    pub const R3: u32 = 1 << 13;
    /// The start button.
    pub const START: u32 = 1 << 14;
    /// The select button.
    pub const SELECT: u32 = 1 << 15;
    /// The second set of directions, up.
    pub const AUX_UP: u32 = 1 << 16;
    /// The second set of directions, down.
    pub const AUX_DOWN: u32 = 1 << 17;
    /// The second set of directions, left.
    pub const AUX_LEFT: u32 = 1 << 18;
    /// The second set of directions, right.
    pub const AUX_RIGHT: u32 = 1 << 19;
    /// The trigger under the pad, where it has one.
    pub const UNDER: u32 = 1 << 20;
}

/// The bits of [`PadInfo::axes`].
pub mod axis {
    /// The left stick: `lx` and `ly`.
    pub const LEFT_STICK: u32 = 1 << 0;
    /// The right stick: `rx` and `ry`.
    pub const RIGHT_STICK: u32 = 1 << 1;
    /// The triggers by how far they are pulled: `lt` and `rt`.
    pub const TRIGGERS: u32 = 1 << 2;
}

/// What the controller in a port has.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PadInfo {
    /// The [`button`] bits the pad can report.
    pub buttons: u32,
    /// The [`axis`] bits the pad can report.
    pub axes: u32,
}

/// A controller at one moment. A stick runs from -32768 to 32767, right and down positive; a
/// trigger from 0 to 255. What the pad lacks reads as zero.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PadState {
    /// The [`button`] bits held down.
    pub buttons: u32,
    /// The left stick, across.
    pub lx: i16,
    /// The left stick, down.
    pub ly: i16,
    /// The right stick, across.
    pub rx: i16,
    /// The right stick, down.
    pub ry: i16,
    /// The left trigger.
    pub lt: u8,
    /// The right trigger.
    pub rt: u8,
    /// Zero.
    pub reserved: u16,
}

impl PadState {
    /// Whether every one of `buttons` is held.
    pub const fn held(&self, buttons: u32) -> bool {
        self.buttons & buttons == buttons
    }
}

/// How much a line of the log matters.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum LogLevel {
    /// Something failed.
    Error = 0,
    /// Something is off and the program goes on.
    Warn = 1,
    /// What the program is doing.
    Info = 2,
    /// Detail for whoever debugs it.
    Debug = 3,
}

impl LogLevel {
    /// The level of its number; a number past the last is [`LogLevel::Debug`].
    pub const fn from_u32(value: u32) -> LogLevel {
        match value {
            0 => LogLevel::Error,
            1 => LogLevel::Warn,
            2 => LogLevel::Info,
            _ => LogLevel::Debug,
        }
    }
}

/// The bits of an event's creation.
pub mod event {
    /// The event stays set until it is reset; clear, one wait takes it.
    pub const MANUAL: u32 = 1 << 0;
    /// The event starts set.
    pub const SET: u32 = 1 << 1;
    /// Every bit this version knows.
    pub const ALL: u32 = MANUAL | SET;
}

/// The timeout of a wait that never gives up.
pub const FOREVER: u64 = u64::MAX;

/// An open file.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct File(pub u32);

/// An open directory.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Dir(pub u32);

/// A thread. The thread the program started on is [`Thread::MAIN`].
#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Thread(pub u32);

impl Thread {
    /// The thread the program started on.
    pub const MAIN: Thread = Thread(0);
}

/// A mutex. It is not recursive: a thread that locks it twice waits for itself.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Mutex(pub u32);

/// An event threads wait on.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Event(pub u32);

/// What a new thread runs: a C function of one word.
pub type ThreadEntry = extern "C" fn(arg: usize);

/// A name as a record's fixed field, cut to fit and padded with zero bytes.
pub fn padded<const N: usize>(name: &str) -> [u8; N] {
    let mut out = [0; N];
    let mut len = name.len().min(N);
    while !name.is_char_boundary(len) {
        len -= 1;
    }
    out[..len].copy_from_slice(&name.as_bytes()[..len]);
    out
}

/// A record's fixed name field as text, up to its first zero byte.
fn unpadded(name: &[u8]) -> &str {
    let len = name.iter().position(|&b| b == 0).unwrap_or(name.len());
    core::str::from_utf8(&name[..len]).unwrap_or("")
}
