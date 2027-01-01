//! The console as programs see it: [`ra_asm_sdk::Console`] over a [`Bus`].
//!
//! [`Psx`] takes the machine over and polls it. It lets no interrupt through the interrupt
//! controller and installs no handler, so it needs no assembly and runs the same over the
//! console's bus, a fake one and the emulated machine. What that costs is said at each part:
//!
//! - **Memory.** The map's three regions, and the heap the program's start code hands in.
//! - **Time.** Root counter 1 counts scanlines from the first vertical blank on. Its sixteen
//!   bits go round in a little over four seconds, so some call of the console must come at
//!   least that often; every call that reads the time folds the counter into a count of 64
//!   bits. The clock's step is a scanline, 64 microseconds. The frame count is that count in
//!   frames. There is no sleep that gives the time away ([`Error::Unsupported`]); waiting for
//!   the vertical blank polls the interrupt controller's latch.
//! - **The frame.** The video memory is not in the address space, so the program draws into
//!   pixels of its own in the RAM ([`Config::pixels`]) and [`Console::frame_present`] loads
//!   them into the video memory through the GPU's port, then shows them. The formats are the
//!   three of sixteen bits; each pixel is turned into the GPU's own order on the way. A frame
//!   of one field's height has two buffers in the video memory and is swapped; an interlaced
//!   frame has one and is loaded where it is shown. No palette.
//! - **Sound.** The sound unit plays only its own ADPCM, so pushed samples are encoded, 28 to
//!   a block, into a ring in the sound memory that one voice a channel plays. Samples short of
//!   a block wait for the next push. How far the voices are is worked out from the clock, the
//!   two being one crystal. When the ring runs dry the voices stay on a silent block and the
//!   next push starts them again.
//! - **Controllers.** The two ports, polled through the serial port: the digital pad and the
//!   analog pad. Another device in a port is [`Error::Unsupported`].
//! - **Files.** One device, `cdrom`, read only: the disc's ISO 9660 directories, read sector by
//!   sector through the CD-ROM controller at double speed. Memory cards have no files here;
//!   [`crate::sio`] reads and writes their sectors.
//! - **The log.** A development board's terminal port, where one answers; a retail console has
//!   none, and then the log is [`Error::Unsupported`] and its capability bit is clear.
//! - **Threads.** None.
//!
//! One call runs at a time. A call made while another is inside, from an interrupt handler of
//! the program's or from the function [`Console::frame_draw`] calls, returns [`Error::Busy`].

use core::cell::UnsafeCell;
use core::ops::{Deref, DerefMut};

use ra_asm_sdk::{
    Console, Device, DeviceKind, Dir, DirEntry, Error, File, FrameInfo, Info, LogLevel, MemoryKind, MemoryRegion, PadInfo, PadState,
    PixelFormat, Region, Result, SoundFormat, Whence, axis, button, caps, device, open,
};

use crate::bus::Bus;
use crate::gpu::{self, gp0, gp1};
use crate::irq::{self, Interrupts};
use crate::iso::{self, Record};
use crate::map::{self, Video};
use crate::sio::{self, pad};
use crate::spu::{self, History};
use crate::{cdrom, timer};

/// The television system a console is built for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum System {
    /// The American and Japanese system: 240 lines a field.
    Ntsc,
    /// The European system: 256 lines a field.
    Pal,
}

impl System {
    /// The system's timing.
    pub const fn video(self) -> Video {
        match self {
            System::Ntsc => Video::NTSC,
            System::Pal => Video::PAL,
        }
    }

    /// The lines of a frame that is not interlaced; an interlaced one has twice as many.
    pub const fn field_lines(self) -> u32 {
        match self {
            System::Ntsc => 240,
            System::Pal => 256,
        }
    }

    /// The scanlines the picture starts and ends at.
    const fn vertical_range(self) -> (u32, u32) {
        match self {
            System::Ntsc => (0x10, 0x100),
            System::Pal => (0x23, 0x123),
        }
    }
}

/// How long the console waits for each device, in reads of its status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Polls {
    /// For the GPU to be ready for a command.
    pub gpu: u32,
    /// For a vertical blank.
    pub vblank: u32,
    /// For the sound unit to take a transfer.
    pub spu: u32,
    /// For each answer of the CD-ROM controller: a seek across the disc takes a second.
    pub cdrom: u32,
    /// For the controller port.
    pub pad: sio::Patience,
}

impl Polls {
    /// Enough for the console.
    pub const USUAL: Self = Self { gpu: 1 << 20, vblank: 1 << 21, spu: 1 << 12, cdrom: 1 << 23, pad: sio::Patience::USUAL };
}

/// What a console is made from.
#[derive(Debug)]
pub struct Config<'a> {
    /// The television system.
    pub system: System,
    /// The memory the program may give to its allocator, which only its start code knows; an
    /// empty region leaves [`Console::heap`] unsupported.
    pub heap: Region,
    /// The pixels the program draws into, in the RAM: at least two bytes for each pixel of the
    /// largest frame it will ask for.
    pub pixels: &'a mut [u8],
    /// The first frame's width: 256, 320, 368, 512 or 640.
    pub width: u32,
    /// The first frame's height: the system's field lines, or twice that for an interlaced frame.
    pub height: u32,
    /// The first frame's format: one of the three of sixteen bits.
    pub format: PixelFormat,
    /// How long to wait for each device.
    pub polls: Polls,
}

/// The root counter that counts scanlines.
const LINE_TIMER: u32 = 1;
/// The row of the video memory the second buffer of a swapped frame starts at.
const BUFFER_Y: u32 = 256;
/// Where the sound stream's rings start in the sound memory, past the capture buffers.
const RING_AT: u32 = spu::CAPTURE_SIZE + 0x10;
/// The blocks of one channel's ring.
const RING_BLOCKS: u32 = 512;
/// The blocks of a ring that hold sound: one is the silent block after the sound, and one is
/// left between the voice and the writer.
const RING_ROOM: u64 = RING_BLOCKS as u64 - 2;
/// The files and the directories that can be open at a time.
const FILES: usize = 8;
const DIRS: usize = 4;
/// The name of the one device.
const DISC: &str = "cdrom";

/// One call at a time: a flag that is taken and given back.
#[cfg(target_has_atomic = "8")]
mod flag {
    use core::sync::atomic::{AtomicBool, Ordering};

    pub(super) struct Flag(AtomicBool);

    impl Flag {
        pub(super) const fn new() -> Self {
            Self(AtomicBool::new(false))
        }

        pub(super) fn take(&self) -> bool {
            !self.0.swap(true, Ordering::Acquire)
        }

        pub(super) fn give(&self) {
            self.0.store(false, Ordering::Release);
        }
    }
}

/// One call at a time, on a processor that has no atomic instructions: the console's own. It
/// is one processor, so the only other caller is an interrupt handler, which runs to its end
/// between two instructions of the call it interrupted: it finds the flag as that call left it
/// and leaves it as it found it.
#[cfg(not(target_has_atomic = "8"))]
mod flag {
    use core::cell::Cell;

    pub(super) struct Flag(Cell<bool>);

    // SAFETY: a target without atomics has one processor and no threads under this crate.
    unsafe impl Sync for Flag {}

    impl Flag {
        pub(super) const fn new() -> Self {
            Self(Cell::new(false))
        }

        pub(super) fn take(&self) -> bool {
            !self.0.replace(true)
        }

        pub(super) fn give(&self) {
            self.0.set(false);
        }
    }
}

/// The PlayStation, as [`Console`] over a bus.
pub struct Psx<'a, B: Bus> {
    busy: flag::Flag,
    info: Info,
    state: UnsafeCell<State<'a, B>>,
}

// SAFETY: the state is reached only through `hold`, which the flag lets one caller into at a time.
unsafe impl<B: Bus + Send> Sync for Psx<'_, B> {}

/// The state while one call holds it.
struct Held<'g, 'a, B: Bus>(&'g Psx<'a, B>);

impl<'a, B: Bus> Deref for Held<'_, 'a, B> {
    type Target = State<'a, B>;

    fn deref(&self) -> &State<'a, B> {
        // SAFETY: the flag is taken, so this is the only reference until the guard is dropped.
        unsafe { &*self.0.state.get() }
    }
}

impl<B: Bus> DerefMut for Held<'_, '_, B> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        // SAFETY: as `deref`.
        unsafe { &mut *self.0.state.get() }
    }
}

impl<B: Bus> Drop for Held<'_, '_, B> {
    fn drop(&mut self) {
        self.0.busy.give();
    }
}

/// A file or a directory that is open, and how far into it the program is.
#[derive(Debug, Clone, Copy)]
struct Open {
    record: Record,
    position: u64,
}

/// The sound stream.
struct Sound {
    channels: usize,
    pitch: u16,
    /// The block of the ring written next, and the blocks written since the voices started.
    write: u32,
    written: u64,
    /// The scanline the voices started at, while they play.
    started: Option<u64>,
    /// The samples short of a block, which wait for the rest of it.
    carry: [i16; 2 * spu::BLOCK_SAMPLES],
    carried: usize,
    history: [History; 2],
}

struct State<'a, B: Bus> {
    bus: B,
    system: System,
    polls: Polls,
    heap: Region,
    pixels: &'a mut [u8],
    frame: FrameInfo,
    interlaced: bool,
    /// The buffer of a swapped frame that is on screen.
    shown: u32,
    /// The scanlines since the console started, and the counter as it was last read.
    lines: u64,
    last: u16,
    sound: Option<Sound>,
    log: bool,
    /// Whether the drive was set up, the sector in `sector`, and what is open.
    drive: bool,
    cached: Option<u32>,
    sector: [u8; iso::SECTOR],
    files: [Option<Open>; FILES],
    dirs: [Option<Open>; DIRS],
}

impl<'a, B: Bus> Psx<'a, B> {
    /// Takes the machine over: every interrupt line held back at the controller, the GPU reset
    /// and showing a black frame of the size asked for, the scanline counter started at a
    /// vertical blank, the controller port set up. The sound unit and the drive are left until
    /// they are first used.
    pub fn new(mut bus: B, config: Config<'a>) -> Result<Self> {
        let Config { system, heap, pixels, width, height, format, polls } = config;
        irq::set_mask(&mut bus, Interrupts::NONE);
        let log = bus.read32(map::debug::TTY) == map::debug::IDENTIFIER;
        gpu::control(&mut bus, gp1::RESET);
        sio::reset(&mut bus);
        let mut state = State {
            bus,
            system,
            polls,
            heap,
            pixels,
            frame: FrameInfo::default(),
            interlaced: false,
            shown: 0,
            lines: 0,
            last: 0,
            sound: None,
            log,
            drive: false,
            cached: None,
            sector: [0; iso::SECTOR],
            files: [None; FILES],
            dirs: [None; DIRS],
        };
        state.set_mode(width, height, format)?;
        // The counter starts at a vertical blank, so that a frame's worth of lines ends at one.
        // A machine whose blank never comes counts from here.
        let _ = state.wait_vblank();
        timer::set(&mut state.bus, LINE_TIMER, timer::Mode::LINE_CLOCK, 0xffff);
        (state.lines, state.last) = (0, 0);
        let mut info = Info::named("psx");
        info.caps = caps::MEMORY | caps::CLOCK | caps::FILES | caps::FRAME | caps::VBLANK | caps::SOUND | caps::INPUT;
        if log {
            info.caps |= caps::LOG;
        }
        info.pad_ports = 2;
        info.ram_bytes = u64::from(map::RAM_SIZE);
        Ok(Self { busy: flag::Flag::new(), info, state: UnsafeCell::new(state) })
    }

    /// The bus, for the devices the trait does not reach; [`Error::Busy`] inside another call.
    pub fn with_bus<R>(&self, with: impl FnOnce(&mut B) -> R) -> Result<R> {
        Ok(with(&mut self.hold()?.bus))
    }

    /// Gives the bus back.
    pub fn into_bus(self) -> B {
        self.state.into_inner().bus
    }

    fn hold(&self) -> Result<Held<'_, 'a, B>> {
        if self.busy.take() { Ok(Held(self)) } else { Err(Error::Busy) }
    }
}

/// A pixel of one of the console's formats as the video memory holds it: red lowest.
fn pixel(format: PixelFormat, value: u16) -> u16 {
    let five = |shift: u32| (value >> shift) & 0x1f;
    let (red, green, blue) = match format {
        PixelFormat::RGB565 => (five(11), five(6), five(0)),
        PixelFormat::RGBA5551 => (five(11), five(6), five(1)),
        _ => (five(10), five(5), five(0)),
    };
    red | green << 5 | blue << 10
}

/// The controller's buttons as the SDK names them.
fn buttons(held: u16) -> u32 {
    const MAP: [(u16, u32); 16] = [
        (pad::button::SELECT, button::SELECT),
        (pad::button::L3, button::L3),
        (pad::button::R3, button::R3),
        (pad::button::START, button::START),
        (pad::button::UP, button::UP),
        (pad::button::RIGHT, button::RIGHT),
        (pad::button::DOWN, button::DOWN),
        (pad::button::LEFT, button::LEFT),
        (pad::button::L2, button::L2),
        (pad::button::R2, button::R2),
        (pad::button::L1, button::L1),
        (pad::button::R1, button::R1),
        (pad::button::TRIANGLE, button::NORTH),
        (pad::button::CIRCLE, button::EAST),
        (pad::button::CROSS, button::SOUTH),
        (pad::button::SQUARE, button::WEST),
    ];
    MAP.iter().filter(|(bit, _)| held & bit != 0).fold(0, |all, (_, named)| all | named)
}

/// A stick's byte, `80` at rest, as the SDK's range.
fn stick(value: u8) -> i16 {
    (i16::from(value) - 0x80) * 256
}

fn drive_error(failure: cdrom::Failure) -> Error {
    match failure {
        cdrom::Failure::Refused(_, cdrom::error::NOT_READY) => Error::NotConnected,
        _ => Error::Io,
    }
}

/// Where channel `channel`'s ring starts in the sound memory.
const fn ring(channel: usize) -> u32 {
    RING_AT + channel as u32 * RING_BLOCKS * spu::BLOCK as u32
}

impl Sound {
    /// The blocks the voices have left behind by scanline `lines`.
    fn played(&self, video: Video, lines: u64) -> u64 {
        let Some(started) = self.started else { return 0 };
        let samples = video.lines_to_samples(lines.saturating_sub(started)) * u64::from(self.pitch) / u64::from(spu::PITCH_UNITY);
        (samples / spu::BLOCK_SAMPLES as u64).min(self.written)
    }

    /// The samples pushed and not yet played.
    fn queued(&self, video: Video, lines: u64) -> usize {
        (self.written - self.played(video, lines)) as usize * spu::BLOCK_SAMPLES * self.channels + self.carried
    }

    /// Whether the voices ran out of sound: the clock says so, or a voice's loop start is the
    /// silent block it reached.
    fn dry(&self, bus: &mut impl Bus, video: Video, lines: u64) -> bool {
        self.started.is_some()
            && (self.played(video, lines) >= self.written
                || (0..self.channels)
                    .any(|channel| bus.read16(spu::voice(channel as u32, spu::voice::REPEAT)) != spu::address(ring(channel))))
    }

    fn mask(&self) -> u32 {
        (1 << self.channels) - 1
    }

    /// Stops the voices; the next block starts the ring again.
    fn stop(&mut self, bus: &mut impl Bus) {
        spu::key_off(bus, self.mask());
        (self.write, self.written, self.started) = (0, 0, None);
        self.history = [History::default(); 2];
    }

    /// Writes the carried block into each channel's ring.
    fn flush(&mut self, bus: &mut impl Bus, polls: u32) -> Result<()> {
        let flags = if self.write == RING_BLOCKS - 1 { spu::LOOP_END | spu::LOOP_REPEAT } else { 0 };
        for channel in 0..self.channels {
            let samples = core::array::from_fn(|i| self.carry[i * self.channels + channel]);
            let block = spu::encode(&samples, flags, &mut self.history[channel]);
            spu::write(bus, ring(channel) + self.write * spu::BLOCK as u32, &block, polls).map_err(|_| Error::Io)?;
        }
        self.write = (self.write + 1) % RING_BLOCKS;
        self.written += 1;
        self.carried = 0;
        Ok(())
    }

    /// Takes what fits of `samples`; how many it took, and whether it started the voices.
    fn push(&mut self, bus: &mut impl Bus, video: Video, lines: u64, polls: u32, samples: &[i16]) -> Result<(usize, bool)> {
        if self.dry(bus, video, lines) {
            self.stop(bus);
        }
        let mut free = RING_ROOM.saturating_sub(self.written - self.played(video, lines));
        let block = spu::BLOCK_SAMPLES * self.channels;
        let (mut taken, mut wrote) = (0, false);
        for moment in samples.chunks_exact(self.channels) {
            if self.carried == block {
                if free == 0 {
                    break;
                }
                self.flush(bus, polls)?;
                (free, wrote) = (free - 1, true);
            }
            self.carry[self.carried..self.carried + self.channels].copy_from_slice(moment);
            self.carried += self.channels;
            taken += self.channels;
        }
        if self.carried == block && free > 0 {
            self.flush(bus, polls)?;
            wrote = true;
        }
        if !wrote {
            return Ok((taken, false));
        }
        // The silent block a voice stays on when it gets past the sound: it loops to itself.
        let silent = spu::silence(spu::LOOP_START | spu::LOOP_END | spu::LOOP_REPEAT);
        for channel in 0..self.channels {
            spu::write(bus, ring(channel) + self.write * spu::BLOCK as u32, &silent, polls).map_err(|_| Error::Io)?;
        }
        if self.started.is_some() {
            return Ok((taken, false));
        }
        for channel in 0..self.channels {
            // One channel is heard on both sides, two on a side each.
            let (left, right) = match (self.channels, channel) {
                (1, _) => (spu::VOLUME_MAX, spu::VOLUME_MAX),
                (_, 0) => (spu::VOLUME_MAX, 0),
                _ => (0, spu::VOLUME_MAX),
            };
            spu::set_voice(bus, channel as u32, ring(channel), self.pitch, left, right);
            bus.write16(spu::voice(channel as u32, spu::voice::REPEAT), spu::address(ring(channel)));
        }
        spu::key_on(bus, self.mask());
        Ok((taken, true))
    }
}

impl<B: Bus> State<'_, B> {
    /// Folds the scanline counter into the count, and gives the count.
    fn tick(&mut self) -> u64 {
        let now = timer::read(&mut self.bus, LINE_TIMER);
        self.lines += u64::from(now.wrapping_sub(self.last));
        self.last = now;
        self.lines
    }

    fn video(&self) -> Video {
        self.system.video()
    }

    fn memory_region(index: u32) -> Result<MemoryRegion> {
        let (base, len, kind) = match index {
            0 => (map::kseg0(map::RAM), map::RAM_SIZE, MemoryKind::MAIN),
            1 => (map::SCRATCHPAD, map::SCRATCHPAD_SIZE, MemoryKind::MAIN),
            2 => (map::kseg1(map::ROM), map::ROM_SIZE, MemoryKind::ROM),
            _ => return Err(Error::NotFound),
        };
        Ok(MemoryRegion { region: Region { base: base as usize, len: len as usize }, kind, reserved: 0 })
    }

    fn wait_vblank(&mut self) -> Result<()> {
        irq::acknowledge(&mut self.bus, Interrupts::VBLANK);
        for _ in 0..self.polls.vblank {
            if irq::raised(&mut self.bus).contains(Interrupts::VBLANK) {
                self.tick();
                return Ok(());
            }
        }
        self.tick();
        Err(Error::TimedOut)
    }

    fn ready(&mut self) -> Result<()> {
        gpu::wait_ready(&mut self.bus, self.polls.gpu).map(|_| ()).map_err(|_| Error::Io)
    }

    fn set_mode(&mut self, width: u32, height: u32, format: PixelFormat) -> Result<FrameInfo> {
        let mut mode = match width {
            256 => gp1::WIDTH_256,
            320 => gp1::WIDTH_320,
            368 => gp1::WIDTH_368,
            512 => gp1::WIDTH_512,
            640 => gp1::WIDTH_640,
            _ => return Err(Error::Unsupported),
        };
        let field = self.system.field_lines();
        let interlaced = match height {
            lines if lines == field => false,
            lines if lines == field * 2 => true,
            _ => return Err(Error::Unsupported),
        };
        if !matches!(format, PixelFormat::RGB565 | PixelFormat::RGBA5551 | PixelFormat::ARGB1555) {
            return Err(Error::Unsupported);
        }
        let info = FrameInfo { width, height, stride: width * 2, format, refresh_mhz: self.video().refresh_mhz(), reserved: 0 };
        if self.pixels.len() < info.bytes() {
            return Err(Error::NoMemory);
        }
        if self.system == System::Pal {
            mode |= gp1::PAL;
        }
        if interlaced {
            mode |= gp1::HEIGHT_480 | gp1::INTERLACE;
        }
        let (top, bottom) = self.system.vertical_range();
        let bus = &mut self.bus;
        gpu::control(bus, gp1::display(false));
        gpu::control(bus, gp1::dma_direction(gp1::DMA_OFF));
        gpu::control(bus, gp1::display_mode(mode));
        gpu::control(bus, gp1::horizontal_range(0x260, 0xc60));
        gpu::control(bus, gp1::vertical_range(top, bottom));
        gpu::control(bus, gp1::display_start(0, 0));
        self.ready()?;
        let bus = &mut self.bus;
        gpu::send(
            bus,
            &[
                gp0::draw_mode(0, false, true),
                gp0::texture_window((0, 0), (0, 0)),
                gp0::area_top_left(0, 0),
                gp0::area_bottom_right(gpu::VRAM_WIDTH - 1, gpu::VRAM_HEIGHT - 1),
                gp0::offset(0, 0),
                gp0::mask(false, false),
            ],
        );
        // Both buffers black: the rows of the video memory under the frame's width.
        let across = width.next_multiple_of(16);
        for half in 0..2 {
            gpu::send(&mut self.bus, &gp0::fill(gpu::Rgb(0, 0, 0), 0, half * BUFFER_Y, across, BUFFER_Y));
            self.ready()?;
        }
        gpu::control(&mut self.bus, gp1::display(true));
        (self.frame, self.interlaced, self.shown) = (info, interlaced, 0);
        Ok(info)
    }

    fn present(&mut self) -> Result<()> {
        let info = self.frame;
        // An interlaced frame fills the video memory's height: it is loaded where it is shown.
        let buffer = if self.interlaced { 0 } else { 1 - self.shown };
        self.ready()?;
        let pixels = self.pixels[..info.bytes()].as_chunks::<2>().0.iter().map(|&bytes| pixel(info.format, u16::from_le_bytes(bytes)));
        gpu::load(&mut self.bus, 0, buffer * BUFFER_Y, info.width, info.height, pixels);
        self.ready()?;
        gpu::control(&mut self.bus, gp1::display_start(0, buffer * BUFFER_Y));
        self.shown = buffer;
        Ok(())
    }

    fn sound_open(&mut self, rate: u32, channels: u32) -> Result<SoundFormat> {
        if rate == 0 || !(1..=2).contains(&channels) {
            return Err(Error::InvalidArgument);
        }
        if self.sound.is_some() {
            return Err(Error::Busy);
        }
        let bus = &mut self.bus;
        spu::key_off(bus, (1 << spu::VOICES) - 1);
        for register in [spu::PITCH_MODULATION, spu::NOISE, spu::REVERB_ON, spu::REVERB_VOLUME] {
            bus.write16(register, 0);
            bus.write16(register + 2, 0);
        }
        bus.write16(spu::MAIN_VOLUME, spu::VOLUME_MAX);
        bus.write16(spu::MAIN_VOLUME + 2, spu::VOLUME_MAX);
        spu::set_control(bus, spu::Control::ENABLE | spu::Control::UNMUTE, self.polls.spu).map_err(|_| Error::Io)?;
        let pitch = spu::pitch(rate).max(1);
        let channels = channels as usize;
        self.sound = Some(Sound {
            channels,
            pitch,
            write: 0,
            written: 0,
            started: None,
            carry: [0; 2 * spu::BLOCK_SAMPLES],
            carried: 0,
            history: [History::default(); 2],
        });
        let capacity = RING_ROOM as u32 * spu::BLOCK_SAMPLES as u32 * channels as u32;
        Ok(SoundFormat { rate: spu::rate(pitch), channels: channels as u32, capacity, reserved: 0 })
    }

    fn sound_push(&mut self, samples: &[i16]) -> Result<usize> {
        let (lines, video, polls) = (self.tick(), self.video(), self.polls.spu);
        let sound = self.sound.as_mut().ok_or(Error::BadHandle)?;
        let (taken, started) = sound.push(&mut self.bus, video, lines, polls, samples)?;
        if started {
            let now = self.tick();
            if let Some(sound) = &mut self.sound {
                sound.started = Some(now);
            }
        }
        Ok(taken)
    }

    fn sound_queued(&mut self) -> Result<usize> {
        let (lines, video) = (self.tick(), self.video());
        Ok(self.sound.as_ref().ok_or(Error::BadHandle)?.queued(video, lines))
    }

    fn sound_close(&mut self) -> Result<()> {
        let mut sound = self.sound.take().ok_or(Error::BadHandle)?;
        sound.stop(&mut self.bus);
        Ok(())
    }

    fn pad(&mut self, port: u32) -> Result<(PadInfo, PadState)> {
        if port >= 2 {
            return Err(Error::NotFound);
        }
        let polled = sio::poll(&mut self.bus, port, self.polls.pad);
        // The port asked for its interrupt at each acknowledge; nothing takes it.
        irq::acknowledge(&mut self.bus, Interrupts::CONTROLLER);
        let report = polled.map_err(|failure| match failure {
            sio::Failure::Absent => Error::NotConnected,
            sio::Failure::Unexpected(_) => Error::Unsupported,
            _ => Error::Io,
        })?;
        let digital = button::UP
            | button::DOWN
            | button::LEFT
            | button::RIGHT
            | button::SOUTH
            | button::EAST
            | button::WEST
            | button::NORTH
            | button::L1
            | button::R1
            | button::L2
            | button::R2
            | button::START
            | button::SELECT;
        let held = buttons(report.buttons);
        match report.identifier {
            pad::DIGITAL => Ok((PadInfo { buttons: digital, axes: 0 }, PadState { buttons: held & digital, ..PadState::default() })),
            pad::ANALOG => {
                let [rx, ry, lx, ly] = report.sticks.map(stick);
                let info = PadInfo { buttons: digital | button::L3 | button::R3, axes: axis::LEFT_STICK | axis::RIGHT_STICK };
                Ok((info, PadState { buttons: held, lx, ly, rx, ry, ..PadState::default() }))
            }
            _ => Err(Error::Unsupported),
        }
    }

    fn log(&mut self, text: &str) -> Result<()> {
        if !self.log {
            return Err(Error::Unsupported);
        }
        for byte in text.bytes().chain(core::iter::once(b'\n')) {
            self.bus.write8(map::debug::TTY, byte);
        }
        Ok(())
    }

    // The drive.

    /// Sets the drive up, the first time and after a failure.
    fn drive(&mut self) -> Result<()> {
        if !self.drive {
            self.cached = None;
            cdrom::init(&mut self.bus, self.polls.cdrom).map_err(drive_error)?;
            self.drive = true;
        }
        Ok(())
    }

    /// Reads whole sectors from `lba` on.
    fn read(bus: &mut B, drive: &mut bool, polls: u32, lba: u32, into: &mut [u8]) -> Result<()> {
        cdrom::read(bus, lba, into, polls).map_err(|failure| {
            *drive = false;
            drive_error(failure)
        })
    }

    /// Makes `self.sector` sector `lba` of the disc.
    fn load(&mut self, lba: u32) -> Result<()> {
        if self.cached == Some(lba) {
            return Ok(());
        }
        self.drive()?;
        self.cached = None;
        Self::read(&mut self.bus, &mut self.drive, self.polls.cdrom, lba, &mut self.sector)?;
        self.cached = Some(lba);
        Ok(())
    }

    /// The record of `name` in the directory `within`.
    fn find(&mut self, within: Record, name: &str) -> Result<Record> {
        for sector in 0..within.size.div_ceil(iso::SECTOR as u32) {
            self.load(within.lba + sector)?;
            let mut offset = 0;
            while let Some((record, found, next)) = iso::at(&self.sector, offset) {
                if iso::named(found, name) {
                    return Ok(record);
                }
                offset = next;
            }
        }
        Err(Error::NotFound)
    }

    /// The record a path names.
    fn lookup(&mut self, path: &str) -> Result<Record> {
        let rest = path.strip_prefix(DISC).and_then(|rest| rest.strip_prefix(':')).ok_or(Error::NotFound)?;
        self.load(iso::VOLUME_SECTOR)?;
        let mut at = iso::root(&self.sector).ok_or(Error::Io)?;
        for part in rest.split('/').filter(|part| !part.is_empty()) {
            if !at.directory {
                return Err(Error::NotFound);
            }
            at = self.find(at, part)?;
        }
        Ok(at)
    }

    fn device(&mut self, index: u32) -> Result<Device> {
        if index != 0 {
            return Err(Error::NotFound);
        }
        let closed = self.drive().is_ok()
            && matches!(cdrom::ask(&mut self.bus, cdrom::command::GETSTAT, &[], self.polls.cdrom),
                Ok(answer) if answer.bytes().first().is_some_and(|stat| stat & cdrom::stat::OPEN == 0));
        let present = if closed { device::PRESENT } else { 0 };
        Ok(Device {
            name: ra_asm_sdk::types::padded(DISC),
            kind: DeviceKind::DISC,
            flags: present | device::READ_ONLY | device::REMOVABLE,
            total_bytes: 0,
            free_bytes: 0,
        })
    }

    fn file_open(&mut self, path: &str, mode: u32) -> Result<File> {
        if mode & !open::ALL != 0 || mode & open::READ == 0 {
            return Err(Error::InvalidArgument);
        }
        if mode != open::READ {
            return Err(Error::ReadOnly);
        }
        let slot = self.files.iter().position(Option::is_none).ok_or(Error::NoMemory)?;
        let record = self.lookup(path)?;
        if record.directory {
            return Err(Error::NotFound);
        }
        self.files[slot] = Some(Open { record, position: 0 });
        Ok(File(slot as u32))
    }

    fn file(&self, file: File) -> Result<Open> {
        self.files.get(file.0 as usize).copied().flatten().ok_or(Error::BadHandle)
    }

    fn file_read(&mut self, file: File, buf: &mut [u8]) -> Result<usize> {
        let mut open = self.file(file)?;
        let size = u64::from(open.record.size);
        let mut done = 0;
        while done < buf.len() && open.position < size {
            let lba = open.record.lba + (open.position / iso::SECTOR as u64) as u32;
            let within = (open.position % iso::SECTOR as u64) as usize;
            let left = (buf.len() - done).min(usize::try_from(size - open.position).unwrap_or(usize::MAX));
            let count = if within == 0 && left >= iso::SECTOR {
                // Whole sectors go straight to the program, in one read.
                let whole = left / iso::SECTOR * iso::SECTOR;
                self.drive()?;
                Self::read(&mut self.bus, &mut self.drive, self.polls.cdrom, lba, &mut buf[done..done + whole])?;
                whole
            } else {
                self.load(lba)?;
                let part = left.min(iso::SECTOR - within);
                buf[done..done + part].copy_from_slice(&self.sector[within..within + part]);
                part
            };
            done += count;
            open.position += count as u64;
        }
        self.files[file.0 as usize] = Some(open);
        Ok(done)
    }

    fn file_seek(&mut self, file: File, offset: i64, whence: Whence) -> Result<u64> {
        let mut open = self.file(file)?;
        let from = match whence {
            Whence::Start => 0,
            Whence::Current => open.position,
            Whence::End => u64::from(open.record.size),
        };
        open.position = from.checked_add_signed(offset).ok_or(Error::InvalidArgument)?;
        self.files[file.0 as usize] = Some(open);
        Ok(open.position)
    }

    fn file_close(&mut self, file: File) -> Result<()> {
        self.file(file)?;
        self.files[file.0 as usize] = None;
        Ok(())
    }

    fn dir_open(&mut self, path: &str) -> Result<Dir> {
        let slot = self.dirs.iter().position(Option::is_none).ok_or(Error::NoMemory)?;
        let record = self.lookup(path)?;
        if !record.directory {
            return Err(Error::NotFound);
        }
        self.dirs[slot] = Some(Open { record, position: 0 });
        Ok(Dir(slot as u32))
    }

    fn dir_read(&mut self, dir: Dir) -> Result<Option<DirEntry>> {
        let slot = dir.0 as usize;
        let mut open = self.dirs.get(slot).copied().flatten().ok_or(Error::BadHandle)?;
        let sector = iso::SECTOR as u64;
        while open.position < u64::from(open.record.size) {
            let within = (open.position % sector) as usize;
            self.load(open.record.lba + (open.position / sector) as u32)?;
            let Some((record, name, next)) = iso::at(&self.sector, within) else {
                // The rest of this sector is empty.
                open.position = (open.position / sector + 1) * sector;
                continue;
            };
            open.position += (next - within) as u64;
            if iso::special(name) {
                continue;
            }
            let Ok(name) = core::str::from_utf8(iso::plain(name)) else { continue };
            let entry = DirEntry::new(name, if record.directory { 0 } else { u64::from(record.size) }, record.directory);
            self.dirs[slot] = Some(open);
            return entry.map(Some);
        }
        self.dirs[slot] = Some(open);
        Ok(None)
    }

    fn dir_close(&mut self, dir: Dir) -> Result<()> {
        self.dirs.get_mut(dir.0 as usize).and_then(Option::take).map(|_| ()).ok_or(Error::BadHandle)
    }
}

impl<B: Bus + Send> Console for Psx<'_, B> {
    fn info(&self) -> Info {
        self.info
    }

    fn memory_region(&self, index: u32) -> Result<MemoryRegion> {
        self.hold().and_then(|_| State::<B>::memory_region(index))
    }

    fn heap(&self) -> Result<Region> {
        let heap = self.hold()?.heap;
        if heap.len == 0 { Err(Error::Unsupported) } else { Ok(heap) }
    }

    fn clock_us(&self) -> Result<u64> {
        let mut state = self.hold()?;
        let lines = state.tick();
        Ok(state.video().lines_to_us(lines))
    }

    fn frame_count(&self) -> Result<u64> {
        let mut state = self.hold()?;
        Ok(state.tick() / u64::from(state.video().lines))
    }

    fn device(&self, index: u32) -> Result<Device> {
        self.hold()?.device(index)
    }

    fn file_open(&self, path: &str, mode: u32) -> Result<File> {
        self.hold()?.file_open(path, mode)
    }

    fn file_read(&self, file: File, buf: &mut [u8]) -> Result<usize> {
        self.hold()?.file_read(file, buf)
    }

    fn file_write(&self, file: File, buf: &[u8]) -> Result<usize> {
        let _ = buf;
        self.hold()?.file(file)?;
        Err(Error::ReadOnly)
    }

    fn file_seek(&self, file: File, offset: i64, whence: Whence) -> Result<u64> {
        self.hold()?.file_seek(file, offset, whence)
    }

    fn file_size(&self, file: File) -> Result<u64> {
        Ok(u64::from(self.hold()?.file(file)?.record.size))
    }

    fn file_close(&self, file: File) -> Result<()> {
        self.hold()?.file_close(file)
    }

    fn file_remove(&self, path: &str) -> Result<()> {
        self.hold()?.lookup(path)?;
        Err(Error::ReadOnly)
    }

    fn dir_open(&self, path: &str) -> Result<Dir> {
        self.hold()?.dir_open(path)
    }

    fn dir_read(&self, dir: Dir) -> Result<Option<DirEntry>> {
        self.hold()?.dir_read(dir)
    }

    fn dir_close(&self, dir: Dir) -> Result<()> {
        self.hold()?.dir_close(dir)
    }

    fn frame_info(&self) -> Result<FrameInfo> {
        Ok(self.hold()?.frame)
    }

    fn frame_set_mode(&self, width: u32, height: u32, format: PixelFormat) -> Result<FrameInfo> {
        self.hold()?.set_mode(width, height, format)
    }

    fn frame_draw(&self, draw: &mut dyn FnMut(&mut [u8])) -> Result<()> {
        let mut state = self.hold()?;
        let bytes = state.frame.bytes();
        draw(&mut state.pixels[..bytes]);
        Ok(())
    }

    fn frame_present(&self) -> Result<()> {
        self.hold()?.present()
    }

    fn frame_wait_vblank(&self) -> Result<()> {
        self.hold()?.wait_vblank()
    }

    fn sound_open(&self, rate: u32, channels: u32) -> Result<SoundFormat> {
        self.hold()?.sound_open(rate, channels)
    }

    fn sound_push(&self, samples: &[i16]) -> Result<usize> {
        self.hold()?.sound_push(samples)
    }

    fn sound_queued(&self) -> Result<usize> {
        self.hold()?.sound_queued()
    }

    fn sound_close(&self) -> Result<()> {
        self.hold()?.sound_close()
    }

    fn pad_info(&self, port: u32) -> Result<PadInfo> {
        Ok(self.hold()?.pad(port)?.0)
    }

    fn pad_read(&self, port: u32) -> Result<PadState> {
        Ok(self.hold()?.pad(port)?.1)
    }

    fn log(&self, level: LogLevel, text: &str) -> Result<()> {
        let _ = level;
        self.hold()?.log(text)
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::vec;
    use std::vec::Vec;

    use super::*;
    use crate::fake::Fake;

    /// The cells the fake's devices keep their own state in.
    const GP0_WORDS: u32 = 0x7000;
    const PAD_AT: u32 = 0x7004;
    const PAD_SCRIPT: u32 = 0x7100;
    const PAD_LEN: u32 = 0x7008;
    const TTY_BYTES: u32 = 0x700c;
    const GP1_LAST: u32 = 0x7010;

    /// The devices a console needs to answer on the fake bus: a GPU that counts its words, a
    /// sound unit whose status shows its control, a terminal that counts its bytes, and a pad
    /// that answers each transfer with a script.
    fn devices(bus: &mut Fake, address: u32, value: u32) {
        if address == gpu::GP0 {
            bus.set(GP0_WORDS, bus.get(GP0_WORDS) + 1);
        } else if address == gpu::GP1 {
            // The setting is kept aside: the address reads as the status, which is ready.
            bus.set(GP1_LAST, value);
            bus.set(gpu::STATUS, gpu::Status::READY_FOR_COMMAND.0);
        } else if address == irq::STATUS {
            // A blank has always come by the next look.
            bus.set(irq::STATUS, Interrupts::VBLANK.0);
        } else if address == spu::CONTROL {
            bus.set(spu::STATUS, value & 0x3f);
        } else if address == map::debug::TTY {
            bus.set(TTY_BYTES, bus.get(TTY_BYTES) + 1);
        } else if address == sio::JOY.control() {
            if value & u32::from(sio::Control::SELECT.0) == 0 {
                bus.set(PAD_AT, 0);
            }
            bus.set(sio::JOY.status(), bus.get(sio::JOY.status()) & !sio::Status::IRQ.0);
        } else if address == sio::JOY.data() {
            let (at, len) = (bus.get(PAD_AT), bus.get(PAD_LEN));
            bus.set(PAD_AT, at + 1);
            bus.set(sio::JOY.data(), if at < len { bus.get(PAD_SCRIPT + at) } else { 0xff });
            let more = if at + 1 < len { sio::Status::IRQ.0 } else { 0 };
            bus.set(sio::JOY.status(), sio::Status::RX_READY.0 | more);
        }
    }

    const POLLS: Polls = Polls { gpu: 4, vblank: 4, spu: 4, cdrom: 4, pad: sio::Patience { byte: 4, acknowledge: 4 } };

    fn machine(debug: bool) -> Fake {
        let mut bus = Fake::new();
        bus.set(gpu::STATUS, gpu::Status::READY_FOR_COMMAND.0);
        bus.set(irq::STATUS, Interrupts::VBLANK.0);
        bus.set(map::debug::TTY, if debug { map::debug::IDENTIFIER } else { u32::MAX });
        bus.on_write(devices);
        bus
    }

    fn config(pixels: &mut [u8]) -> Config<'_> {
        Config {
            system: System::Ntsc,
            heap: Region { base: 0x8010_0000, len: 0x8_0000 },
            pixels,
            width: 320,
            height: 240,
            format: PixelFormat::RGB565,
            polls: POLLS,
        }
    }

    #[test]
    fn the_start_takes_the_machine_over_and_says_what_it_has() {
        let mut pixels = vec![0u8; 320 * 240 * 2];
        let psx = Psx::new(machine(false), config(&mut pixels)).unwrap();
        let info = psx.info();
        assert_eq!((info.name(), info.cpus, info.pad_ports, info.ram_bytes), ("psx", 1, 2, 0x20_0000));
        assert!(info.has(caps::MEMORY | caps::CLOCK | caps::FILES | caps::FRAME | caps::VBLANK | caps::SOUND | caps::INPUT));
        assert_eq!(info.caps & (caps::LOG | caps::SLEEP | caps::THREADS | caps::PALETTE | caps::BIG_ENDIAN | caps::KERNEL), 0);
        assert_eq!(psx.heap(), Ok(Region { base: 0x8010_0000, len: 0x8_0000 }));
        let regions: Vec<_> = (0..4).map(|index| psx.memory_region(index).map(|region| (region.region.base, region.kind))).collect();
        assert_eq!(
            regions,
            [
                Ok((0x8000_0000, MemoryKind::MAIN)),
                Ok((0x1f80_0000, MemoryKind::MAIN)),
                Ok((0xbfc0_0000, MemoryKind::ROM)),
                Err(Error::NotFound)
            ]
        );
        assert_eq!(psx.sleep_us(1), Err(Error::Unsupported));
        assert_eq!(psx.thread_yield(), Err(Error::Unsupported));
        assert_eq!(psx.log(LogLevel::Info, "hello"), Err(Error::Unsupported));
        let frame = psx.frame_info().unwrap();
        assert_eq!(
            (frame.width, frame.height, frame.stride, frame.format, frame.refresh_mhz),
            (320, 240, 640, PixelFormat::RGB565, 59_282)
        );

        let bus = psx.into_bus();
        let writes: Vec<_> = bus.writes().collect();
        assert_eq!(writes[0], (irq::MASK, 0), "no line is let through");
        assert!(writes.contains(&(gpu::GP1, gp1::RESET)));
        assert!(writes.contains(&(gpu::GP1, gp1::display_mode(gp1::WIDTH_320))));
        assert!(writes.contains(&(gpu::GP1, gp1::vertical_range(0x10, 0x100))));
        assert_eq!(writes[writes.len() - 2..], [(timer::target(1), 0xffff), (timer::mode(1), 0x100)]);
        let display_on = writes.iter().position(|write| *write == (gpu::GP1, gp1::display(true))).unwrap();
        let fills = writes[..display_on].iter().filter(|(at, word)| *at == gpu::GP0 && word >> 24 == 0x02).count();
        assert_eq!(fills, 2, "both buffers are cleared before the display goes on");
    }

    #[test]
    fn a_mode_the_gpu_has_not_is_refused_and_pixels_must_fit() {
        let mut pixels = vec![0u8; 320 * 240 * 2];
        let psx = Psx::new(machine(false), config(&mut pixels)).unwrap();
        assert_eq!(psx.frame_set_mode(300, 240, PixelFormat::RGB565), Err(Error::Unsupported));
        assert_eq!(psx.frame_set_mode(320, 200, PixelFormat::RGB565), Err(Error::Unsupported));
        assert_eq!(psx.frame_set_mode(320, 240, PixelFormat::RGBA8888), Err(Error::Unsupported));
        assert_eq!(psx.frame_set_mode(640, 480, PixelFormat::ARGB1555), Err(Error::NoMemory));
        assert_eq!(psx.frame_set_palette(&[0]), Err(Error::Unsupported));
        let frame = psx.frame_set_mode(256, 240, PixelFormat::ARGB1555).unwrap();
        assert_eq!((frame.width, frame.stride), (256, 512));
        let mut small = vec![0u8; 16];
        assert_eq!(Psx::new(machine(false), config(&mut small)).err(), Some(Error::NoMemory));
    }

    #[test]
    fn the_clock_counts_scanlines_past_the_counter_s_sixteen_bits() {
        let mut pixels = vec![0u8; 320 * 240 * 2];
        let psx = Psx::new(machine(false), config(&mut pixels)).unwrap();
        assert_eq!(psx.clock_us(), Ok(0));
        psx.with_bus(|bus| bus.set(timer::value(1), 263)).unwrap();
        assert_eq!(psx.frame_count(), Ok(1));
        assert_eq!(psx.clock_us(), Ok(571_312 * 1_000_000 / 33_868_800));
        // The counter went round: 0xfff0 lines on, then 0x20 more.
        psx.with_bus(|bus| bus.set(timer::value(1), 263 + 0xfff0)).unwrap();
        psx.clock_us().unwrap();
        psx.with_bus(|bus| bus.set(timer::value(1), 263 + 0x10)).unwrap();
        assert_eq!(psx.frame_count(), Ok((263 + 0x1_0010) / 263));
        assert_eq!(psx.frame_wait_vblank(), Ok(()));
        psx.with_bus(|bus| bus.on_write(|_, _, _| {})).unwrap();
        assert_eq!(psx.frame_wait_vblank(), Err(Error::TimedOut), "the latch was lowered and no blank came");
    }

    #[test]
    fn a_frame_is_loaded_into_the_hidden_buffer_and_then_shown() {
        let mut pixels = vec![0u8; 256 * 240 * 2];
        let mut config = config(&mut pixels);
        (config.width, config.format) = (256, PixelFormat::RGB565);
        let psx = Psx::new(machine(false), config).unwrap();
        psx.frame_draw(&mut |pixels| {
            assert_eq!(pixels.len(), 256 * 240 * 2);
            // Pure red, then pure blue, in five, six and five bits.
            pixels[..4].copy_from_slice(&[0x00, 0xf8, 0x1f, 0x00]);
            assert_eq!(psx.frame_present(), Err(Error::Busy), "the frame is the drawing function's");
        })
        .unwrap();
        psx.with_bus(|bus| {
            bus.clear_log();
            bus.set(GP0_WORDS, 0);
        })
        .unwrap();
        psx.with_bus(|bus| bus.record(false)).unwrap();
        psx.frame_present().unwrap();
        psx.frame_present().unwrap();
        let mut bus = psx.into_bus();
        assert_eq!(bus.get(GP0_WORDS), 2 * (3 + 256 * 240 / 2));
        assert_eq!(bus.get(GP1_LAST), gp1::display_start(0, 0), "the second frame went to the first buffer again");
        // The first words of a load, seen alone.
        bus.record(true);
        bus.clear_log();
        gpu::load(&mut bus, 0, 256, 2, 1, [pixel(PixelFormat::RGB565, 0xf800), pixel(PixelFormat::RGB565, 0x001f)]);
        assert_eq!(bus.written(gpu::GP0).last(), Some(0x7c00_001f));
        assert_eq!((pixel(PixelFormat::RGBA5551, 0xf801), pixel(PixelFormat::ARGB1555, 0xfc00)), (0x001f, 0x001f));
    }

    #[test]
    fn a_pad_is_polled_and_its_buttons_and_sticks_named() {
        let mut pixels = vec![0u8; 320 * 240 * 2];
        let mut bus = machine(false);
        let script = [0xff, pad::ANALOG, pad::READY, 0xef, 0xbf, 0xff, 0x80, 0x00, 0x80];
        for (at, byte) in (PAD_SCRIPT..).zip(script) {
            bus.set(at, u32::from(byte));
        }
        bus.set(PAD_LEN, script.len() as u32);
        let psx = Psx::new(bus, config(&mut pixels)).unwrap();
        let state = psx.pad_read(0).unwrap();
        assert_eq!(state.buttons, button::UP | button::SOUTH);
        assert_eq!((state.rx, state.ry, state.lx, state.ly), (32_512, 0, -32_768, 0));
        let info = psx.pad_info(0).unwrap();
        assert_eq!(info.axes, axis::LEFT_STICK | axis::RIGHT_STICK);
        assert!(info.buttons & button::L3 != 0);
        assert_eq!(psx.pad_read(2), Err(Error::NotFound));
        // A digital pad, then nothing, then a device that is no pad.
        psx.with_bus(|bus| bus.set(PAD_SCRIPT + 1, u32::from(pad::DIGITAL))).unwrap();
        psx.with_bus(|bus| bus.set(PAD_LEN, 5)).unwrap();
        assert_eq!(psx.pad_info(1).map(|info| info.axes), Ok(0));
        psx.with_bus(|bus| bus.set(PAD_LEN, 0)).unwrap();
        assert_eq!(psx.pad_read(0), Err(Error::NotConnected));
        psx.with_bus(|bus| bus.set(PAD_SCRIPT + 1, 0x12)).unwrap();
        psx.with_bus(|bus| bus.set(PAD_LEN, 7)).unwrap();
        assert_eq!(psx.pad_read(0), Err(Error::Unsupported));
    }

    #[test]
    fn sound_is_encoded_into_the_ring_and_the_clock_plays_it() {
        let mut pixels = vec![0u8; 320 * 240 * 2];
        let psx = Psx::new(machine(false), config(&mut pixels)).unwrap();
        assert_eq!(psx.sound_push(&[0; 4]), Err(Error::BadHandle));
        assert_eq!(psx.sound_open(0, 2), Err(Error::InvalidArgument));
        let format = psx.sound_open(22_050, 2).unwrap();
        assert_eq!((format.rate, format.channels, format.capacity), (22_050, 2, 510 * 28 * 2));
        assert_eq!(psx.sound_open(22_050, 2), Err(Error::Busy));
        // The voices' loop starts read back as the program left them.
        psx.with_bus(|bus| {
            bus.clear_log();
            bus.set(spu::voice(0, spu::voice::REPEAT), u32::from(spu::address(ring(0))));
            bus.set(spu::voice(1, spu::voice::REPEAT), u32::from(spu::address(ring(1))));
        })
        .unwrap();

        // Half a block waits; the other half and one moment more send the block and start the voices.
        assert_eq!(psx.sound_push(&[100; 28]), Ok(28));
        assert_eq!(psx.with_bus(|bus| bus.written(spu::TRANSFER_FIFO).count()), Ok(0));
        assert_eq!(psx.sound_push(&[100; 31]), Ok(30), "only whole moments go in");
        assert_eq!(psx.sound_queued(), Ok(58));
        psx.with_bus(|bus| {
            let addresses: Vec<_> = bus.written(spu::TRANSFER_ADDRESS).collect();
            assert_eq!(addresses, [0x202, 0x602, 0x204, 0x604], "a block a channel, then the silent block after each");
            assert_eq!(bus.written(spu::TRANSFER_FIFO).count(), 4 * 8);
            assert_eq!(bus.written(spu::voice(0, spu::voice::PITCH)).last(), Some(0x800));
            assert_eq!(bus.written(spu::voice(1, spu::voice::VOLUME_RIGHT)).last(), Some(0x3fff));
            assert_eq!(bus.written(spu::voice(1, spu::voice::VOLUME_LEFT)).last(), Some(0));
            assert_eq!(bus.written(spu::KEY_ON).last(), Some(3));
            bus.clear_log();
        })
        .unwrap();

        // A frame later the block is played: what is left is the moment that waits.
        psx.with_bus(|bus| bus.set(timer::value(1), 263)).unwrap();
        assert_eq!(psx.sound_queued(), Ok(2));
        // The ring was dry, so the next block starts the voices again from the ring's start.
        assert_eq!(psx.sound_push(&[100; 54]), Ok(54));
        psx.with_bus(|bus| {
            assert_eq!(bus.written(spu::KEY_OFF).next(), Some(3));
            assert_eq!(bus.written(spu::TRANSFER_ADDRESS).next(), Some(0x202));
            assert_eq!(bus.written(spu::KEY_ON).last(), Some(3));
        })
        .unwrap();
        assert_eq!(psx.sound_close(), Ok(()));
        assert_eq!(psx.sound_queued(), Err(Error::BadHandle));
    }

    #[test]
    fn a_full_ring_takes_no_more() {
        let mut pixels = vec![0u8; 320 * 240 * 2];
        let psx = Psx::new(machine(false), config(&mut pixels)).unwrap();
        let format = psx.sound_open(44_100, 1).unwrap();
        psx.with_bus(|bus| {
            bus.record(false);
            bus.set(spu::voice(0, spu::voice::REPEAT), u32::from(spu::address(ring(0))));
        })
        .unwrap();
        let samples = vec![0i16; format.capacity as usize + 1000];
        // The ring's blocks, and one block more that waits for room.
        assert_eq!(psx.sound_push(&samples), Ok(format.capacity as usize + 28));
        assert_eq!(psx.sound_push(&samples), Ok(0));
        assert_eq!(psx.sound_queued(), Ok(format.capacity as usize + 28));
    }

    #[test]
    fn the_log_goes_to_a_development_board_s_terminal() {
        let mut pixels = vec![0u8; 320 * 240 * 2];
        let psx = Psx::new(machine(true), config(&mut pixels)).unwrap();
        assert!(psx.info().has(caps::LOG));
        psx.log(LogLevel::Warn, "ready").unwrap();
        assert_eq!(psx.with_bus(|bus| bus.get(TTY_BYTES)), Ok(6));
    }

    #[test]
    fn a_silent_drive_is_an_error_and_the_disc_is_read_only() {
        let mut pixels = vec![0u8; 320 * 240 * 2];
        let psx = Psx::new(machine(false), config(&mut pixels)).unwrap();
        psx.with_bus(|bus| bus.record(false)).unwrap();
        assert_eq!(psx.file_open("cdrom:/A.TXT", open::READ), Err(Error::Io));
        assert_eq!(psx.file_open("mc0:/A.TXT", open::READ), Err(Error::NotFound));
        assert_eq!(psx.file_open("cdrom:/A.TXT", open::READ | open::WRITE), Err(Error::ReadOnly));
        assert_eq!(psx.file_open("cdrom:/A.TXT", open::WRITE), Err(Error::InvalidArgument));
        assert_eq!(psx.file_read(File(0), &mut [0; 4]), Err(Error::BadHandle));
        assert_eq!(psx.dir_close(Dir(9)), Err(Error::BadHandle));
        let disc = psx.device(0).unwrap();
        assert_eq!((disc.name(), disc.kind, disc.flags), ("cdrom", DeviceKind::DISC, device::READ_ONLY | device::REMOVABLE));
        assert_eq!(psx.device(1), Err(Error::NotFound));
    }
}
