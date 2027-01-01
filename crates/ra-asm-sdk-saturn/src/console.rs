//! The Saturn as the SDK's [`Console`], over the access layer.
//!
//! What it has, and how:
//!
//! - Memory: the map's regions, and the heap the program names in its [`Config`].
//! - Time: the master SH-2's free-running timer, counting every 128th cycle of the system
//!   clock. The counter is 16 bits and goes round in under a third of a second, so the console
//!   adds up what it has counted each time it is called; when more than a few vertical blanks
//!   have gone by since the last call it counts those instead.
//! - The vertical blank: counted by [`Saturn::vblank`], which the program's handler of the
//!   interrupt calls, or, when [`Config::vblank_interrupt`] is clear, by watching the video
//!   chip's status each time the console is called.
//! - A frame: the program draws into a buffer of its own memory, 320 by 224, and a present
//!   copies it to a bitmap screen of the second video chip. The pixels are
//!   [`PixelFormat::ARGB1555`], turned into the chip's own order on the way, or
//!   [`PixelFormat::INDEXED8`] with a palette in the colour memory.
//! - Controllers: the two ports, read through the system manager on each call.
//! - Sound: one or two slots of the sound chip loop over a ring in the sound memory, at 44 100
//!   samples a second, and a push writes into the ring ahead of them. The 68000 is held in
//!   reset. Where the slots are in the ring is worked out from the time, and held to the chip's
//!   own coarse report of it.
//! - The log: the console has nowhere to send text, so lines go into a ring of the program's
//!   memory, which a debugger, or the program itself with [`Saturn::log_tail`], can read.
//!
//! What it does not have: threads, a sleep, and files. Reading a disc through the CD block is
//! not done here, so every file call is [`Error::Unsupported`].

use core::sync::atomic::{AtomicU32, Ordering};

use ra_asm_sdk::{
    Console, Error, FrameInfo, Info, LogLevel, MemoryKind, MemoryRegion, PadInfo, PadState, PixelFormat, Region, Result, SoundFormat, axis,
    button, caps,
};

use crate::bus::Bus;
use crate::lock::Lock;
use crate::sh2::frt;
use crate::{map, scsp, smpc, vdp2};

/// The pixels across the frame.
pub const WIDTH: u32 = 320;
/// The pixels down the frame.
pub const HEIGHT: u32 = 224;
/// The pixels across the bitmap the frame is copied into.
const BITMAP_WIDTH: u32 = 512;
/// The samples a second the sound plays at.
pub const SOUND_RATE: u32 = scsp::BASE_RATE;
/// How far ahead of the slots, in samples, writing starts when nothing is queued.
const LEAD: u32 = 256;
/// The vertical blanks between two calls from which on the timer is taken to have gone round.
const LONG_GAP: u32 = 12;
/// The cycles of the system clock for one count of the timer.
const DIVIDER: frt::Divider = frt::Divider::By128;

/// Where in the sound memory the sound's ring is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SoundRing {
    /// The ring's offset in the sound memory, even. The ring of the left channel is here and
    /// the right one's follows it, so four bytes a sample are used.
    pub offset: u32,
    /// The samples of one channel's ring: a multiple of 4096, up to 61 440.
    pub samples: u32,
}

impl SoundRing {
    /// Whether the ring is one the sound chip can loop over and the sound memory holds.
    const fn fits(self) -> bool {
        self.offset.is_multiple_of(2)
            && self.samples.is_multiple_of(4096)
            && self.samples >= 4096
            && self.samples <= 0xf000
            && self.offset as u64 + self.samples as u64 * 4 <= map::SOUND_RAM_SIZE as u64
    }
}

/// What the program gives the console to work with.
#[derive(Debug)]
pub struct Config<'a> {
    /// The buffer the program draws into: 143 360 bytes for 16-bit pixels, half that for
    /// 8-bit ones only, or empty for no frame.
    pub back: &'a mut [u8],
    /// The ring the log's lines go into, or empty for no log.
    pub log: &'a mut [u8],
    /// The memory the program's allocator may have.
    pub heap: Region,
    /// The system clock in hertz; see [`map::CLOCK_NTSC_320`].
    pub clock_hz: u32,
    /// The frames a second, in thousandths.
    pub refresh_mhz: u32,
    /// The program handles the interrupt of the vertical blank and calls [`Saturn::vblank`]
    /// from it. Clear, the console watches for the blank itself each time it is called, and
    /// misses one when it is not called for a whole frame.
    pub vblank_interrupt: bool,
    /// The sound's ring, or nothing for no sound.
    pub sound: Option<SoundRing>,
    /// How many times a device's register is read before the console gives up on it.
    pub patience: u32,
}

impl<'a> Config<'a> {
    /// The settings of an NTSC console showing 320 pixels across, with a frame and a log, no
    /// heap, no sound, and the vertical blank watched for.
    pub fn ntsc(back: &'a mut [u8], log: &'a mut [u8]) -> Self {
        Self {
            back,
            log,
            heap: Region::default(),
            clock_hz: map::CLOCK_NTSC_320,
            refresh_mhz: 59_826,
            vblank_interrupt: false,
            sound: None,
            patience: 1 << 22,
        }
    }
}

/// The time, as the console has counted it.
#[derive(Debug, Default)]
struct Clock {
    /// The timer's counter at the last look.
    last: u16,
    /// The counts so far.
    ticks: u64,
    /// The vertical blanks at the last look.
    frames: u32,
    /// Whether the video chip was in its vertical blank at the last look.
    in_vblank: bool,
}

/// The open sound stream.
#[derive(Debug)]
struct Sound {
    /// One or two.
    channels: u32,
    /// Where in the ring the next sample is written.
    write: u32,
    /// The samples of one channel written and not yet played.
    queued: u32,
    /// How far ahead of the slots the next sample is written: the queue and the silence
    /// before it.
    ahead: u32,
    /// The samples the slots have played since they started.
    played: i64,
    /// The timer's counts when the slots started.
    started: u64,
    /// What the chip's report has moved the count of played samples by.
    correction: i64,
}

/// The hardware and what the console knows of its state.
#[derive(Debug)]
struct Hw<B> {
    bus: B,
    clock: Clock,
    frame: Option<FrameInfo>,
    sound: Option<Sound>,
}

/// The log's ring.
#[derive(Debug)]
struct Ring<'a> {
    bytes: &'a mut [u8],
    /// Where the next byte goes.
    at: usize,
    /// The bytes written so far.
    written: u64,
}

impl Ring<'_> {
    fn push(&mut self, text: &[u8]) {
        for byte in text {
            self.bytes[self.at] = *byte;
            self.at = (self.at + 1) % self.bytes.len();
        }
        self.written += text.len() as u64;
    }
}

/// The Saturn.
#[derive(Debug)]
pub struct Saturn<'a, B> {
    hw: Lock<Hw<B>>,
    back: Lock<&'a mut [u8]>,
    log: Lock<Ring<'a>>,
    frames: AtomicU32,
    back_len: usize,
    has_log: bool,
    heap: Region,
    clock_hz: u32,
    refresh_mhz: u32,
    vblank_interrupt: bool,
    ring: Option<SoundRing>,
    patience: u32,
}

/// The frame of a format, when the back buffer holds it.
fn frame_of(format: PixelFormat, refresh_mhz: u32, back_len: usize) -> Result<FrameInfo> {
    if format != PixelFormat::ARGB1555 && format != PixelFormat::INDEXED8 {
        return Err(Error::Unsupported);
    }
    let stride = WIDTH * format.bytes().unwrap_or(1);
    let info = FrameInfo { width: WIDTH, height: HEIGHT, stride, format, refresh_mhz, reserved: 0 };
    if info.bytes() > back_len { Err(Error::NoMemory) } else { Ok(info) }
}

impl<'a, B: Bus> Saturn<'a, B> {
    /// The console over `bus`. Nothing is written to the hardware until [`Saturn::start`].
    pub fn new(bus: B, config: Config<'a>) -> Self {
        let Config { back, log, heap, clock_hz, refresh_mhz, vblank_interrupt, sound, patience } = config;
        Self {
            hw: Lock::new(Hw { bus, clock: Clock::default(), frame: None, sound: None }),
            back_len: back.len(),
            has_log: !log.is_empty(),
            back: Lock::new(back),
            log: Lock::new(Ring { bytes: log, at: 0, written: 0 }),
            frames: AtomicU32::new(0),
            heap,
            clock_hz: clock_hz.max(1),
            refresh_mhz: refresh_mhz.max(1),
            vblank_interrupt,
            ring: sound.filter(|ring| ring.fits()),
            patience,
        }
    }

    /// Sets the hardware up: the timer from zero, the frame in the widest format the back
    /// buffer holds, and for sound the 68000 held and the chip's volume up.
    pub fn start(&self) -> Result<()> {
        self.hw.with(|hw| {
            frt::start(&mut hw.bus, DIVIDER);
            hw.clock = Clock::default();
            if self.ring.is_some() {
                smpc::command(&mut hw.bus, smpc::SOUND_OFF, self.patience).map_err(|_| Error::Io)?;
                scsp::start(&mut hw.bus);
            }
            let frame = frame_of(PixelFormat::ARGB1555, self.refresh_mhz, self.back_len)
                .or_else(|_| frame_of(PixelFormat::INDEXED8, self.refresh_mhz, self.back_len));
            if let Ok(frame) = frame {
                Self::show(hw, frame);
            }
            Ok(())
        })
    }

    /// Counts one vertical blank. The program's handler of the interrupt calls it; it takes no
    /// lock and touches no hardware.
    pub fn vblank(&self) {
        self.frames.fetch_add(1, Ordering::Relaxed);
    }

    /// Runs `f` on the bus, with the console's hardware held meanwhile: the way to the access
    /// layer for what the console does not cover.
    pub fn bus<R>(&self, f: impl FnOnce(&mut B) -> R) -> R {
        self.hw.with(|hw| f(&mut hw.bus))
    }

    /// The bus back, the console given up.
    pub fn into_bus(self) -> B {
        self.hw.into_inner().bus
    }

    /// Copies the latest bytes of the log into `out`, oldest first, and says how many.
    pub fn log_tail(&self, out: &mut [u8]) -> usize {
        self.log.with(|ring| {
            let size = ring.bytes.len();
            let count = out.len().min(size).min(usize::try_from(ring.written).unwrap_or(usize::MAX));
            for (i, byte) in out[..count].iter_mut().enumerate() {
                *byte = ring.bytes[(ring.at + size - count + i) % size];
            }
            count
        })
    }

    /// Puts the video chip in the mode of `frame`.
    fn show(hw: &mut Hw<B>, frame: FrameInfo) {
        let colours = if frame.format == PixelFormat::INDEXED8 { vdp2::Colours::C256 } else { vdp2::Colours::Rgb555 };
        vdp2::show_bitmap(&mut hw.bus, colours);
        hw.frame = Some(frame);
    }

    /// Looks at the hardware's clocks: counts a vertical blank that began, when the console
    /// watches for them, and adds up the timer.
    fn tick(&self, hw: &mut Hw<B>) {
        if !self.vblank_interrupt {
            let now = vdp2::in_vblank(&mut hw.bus);
            if now && !hw.clock.in_vblank {
                self.vblank();
            }
            hw.clock.in_vblank = now;
        }
        let frames = self.frames.load(Ordering::Relaxed);
        let count = frt::count(&mut hw.bus);
        let gap = frames.wrapping_sub(hw.clock.frames);
        hw.clock.ticks += if gap >= LONG_GAP {
            u64::from(gap) * u64::from(self.clock_hz / DIVIDER.cycles()) * 1000 / u64::from(self.refresh_mhz)
        } else {
            u64::from(count.wrapping_sub(hw.clock.last))
        };
        (hw.clock.last, hw.clock.frames) = (count, frames);
    }

    /// Brings the sound's state up to now: what the slots have played since the last look is
    /// taken off the queue and made silent, so that a ring that runs dry plays nothing.
    fn sound_update(&self, hw: &mut Hw<B>) {
        self.tick(hw);
        let (Some(ring), Some(sound)) = (self.ring, hw.sound.as_mut()) else { return };
        let size = i64::from(ring.samples);
        let by_time = u128::from(hw.clock.ticks - sound.started) * u128::from(DIVIDER.cycles() * SOUND_RATE) / u128::from(self.clock_hz);
        let mut played = by_time as i64 + sound.correction;
        // The chip says which 4096 samples of the ring the slot is in. When the count by time
        // is outside them it is moved to their nearer edge.
        let at = played.rem_euclid(size);
        let window = i64::from(scsp::position(&mut hw.bus, 0)) % size;
        if at & !0xfff != window {
            let ahead = (window - at).rem_euclid(size);
            let behind = (at - (window + 0xfff)).rem_euclid(size);
            let moved = if ahead <= behind { ahead } else { -behind };
            sound.correction += moved;
            played += moved;
        }
        let played = played.max(sound.played);
        let passed = (played - sound.played).min(size) as u32;
        for i in 0..passed {
            let sample = ((sound.played + i64::from(i)).rem_euclid(size)) as u32;
            Self::put(&mut hw.bus, ring, sound.channels, sample, [0, 0]);
        }
        sound.played = played;
        if sound.queued == 0 || passed >= sound.ahead {
            sound.queued = 0;
            sound.ahead = LEAD;
            sound.write = ((played + i64::from(LEAD)).rem_euclid(size)) as u32;
        } else {
            sound.ahead -= passed;
            sound.queued = sound.queued.min(sound.ahead);
        }
    }

    /// Writes one moment of sound at `sample` of the ring.
    fn put(bus: &mut B, ring: SoundRing, channels: u32, sample: u32, values: [i16; 2]) {
        let left = map::SOUND_RAM + ring.offset + 2 * sample;
        bus.write16(left, values[0] as u16);
        if channels == 2 {
            bus.write16(left + 2 * ring.samples, values[1] as u16);
        }
    }

    /// The samples of one channel the stream holds.
    fn sound_room(ring: SoundRing) -> u32 {
        ring.samples - 2 * LEAD
    }

    /// The controller in `port`.
    fn pad(&self, port: u32) -> Result<smpc::Pad> {
        if port >= 2 {
            return Err(Error::NotFound);
        }
        let answer = self.hw.with(|hw| smpc::read_ports(&mut hw.bus, self.patience)).map_err(|_| Error::Io)?;
        smpc::ports(&answer)[port as usize].ok_or(Error::NotConnected)
    }
}

/// The SDK's buttons of the manager's: A, B and C are the lower row, left to right, so B is
/// the lower face button; X, Y and Z are the upper row, of which Y is the upper face button and
/// X and Z stand in as the two triggers.
const BUTTONS: [(u16, u32); 13] = [
    (smpc::button::UP, button::UP),
    (smpc::button::DOWN, button::DOWN),
    (smpc::button::LEFT, button::LEFT),
    (smpc::button::RIGHT, button::RIGHT),
    (smpc::button::A, button::WEST),
    (smpc::button::B, button::SOUTH),
    (smpc::button::C, button::EAST),
    (smpc::button::X, button::L2),
    (smpc::button::Y, button::NORTH),
    (smpc::button::Z, button::R2),
    (smpc::button::L, button::L1),
    (smpc::button::R, button::R1),
    (smpc::button::START, button::START),
];

/// The SDK's buttons for the manager's.
fn buttons(held: u16) -> u32 {
    BUTTONS.iter().filter(|(theirs, _)| held & theirs != 0).fold(0, |all, (_, ours)| all | ours)
}

/// A stick's byte, 128 the middle, as the SDK's axis.
fn stick(byte: u8) -> i16 {
    (i16::from(byte) - 128) << 8
}

impl<B: Bus + Send> Console for Saturn<'_, B> {
    fn info(&self) -> Info {
        let mut info = Info::named("saturn");
        info.caps = caps::MEMORY | caps::CLOCK | caps::VBLANK | caps::INPUT | caps::BIG_ENDIAN;
        if frame_of(PixelFormat::INDEXED8, self.refresh_mhz, self.back_len).is_ok() {
            info.caps |= caps::FRAME | caps::PALETTE;
        }
        if self.ring.is_some() {
            info.caps |= caps::SOUND;
        }
        if self.has_log {
            info.caps |= caps::LOG;
        }
        info.pad_ports = 2;
        info.ram_bytes = u64::from(map::HIGH_RAM_SIZE + map::LOW_RAM_SIZE);
        info
    }

    fn memory_region(&self, index: u32) -> Result<MemoryRegion> {
        let (base, len, kind) = match index {
            0 => (map::HIGH_RAM, map::HIGH_RAM_SIZE, MemoryKind::MAIN),
            1 => (map::LOW_RAM, map::LOW_RAM_SIZE, MemoryKind::MAIN),
            2 => (map::VDP2_VRAM, map::VDP2_VRAM_SIZE, MemoryKind::VIDEO),
            3 => (map::VDP1_VRAM, map::VDP1_VRAM_SIZE, MemoryKind::VIDEO),
            4 => (map::SOUND_RAM, map::SOUND_RAM_SIZE, MemoryKind::SOUND),
            5 => (map::BOOT_ROM, map::BOOT_ROM_SIZE, MemoryKind::ROM),
            _ => return Err(Error::NotFound),
        };
        Ok(MemoryRegion { region: Region { base: base as usize, len: len as usize }, kind, reserved: 0 })
    }

    fn heap(&self) -> Result<Region> {
        Ok(self.heap)
    }

    fn clock_us(&self) -> Result<u64> {
        self.hw.with(|hw| {
            self.tick(hw);
            Ok((u128::from(hw.clock.ticks) * u128::from(DIVIDER.cycles()) * 1_000_000 / u128::from(self.clock_hz)) as u64)
        })
    }

    fn frame_count(&self) -> Result<u64> {
        self.hw.with(|hw| self.tick(hw));
        Ok(u64::from(self.frames.load(Ordering::Relaxed)))
    }

    fn frame_info(&self) -> Result<FrameInfo> {
        self.hw.with(|hw| hw.frame).ok_or(Error::Unsupported)
    }

    fn frame_set_mode(&self, width: u32, height: u32, format: PixelFormat) -> Result<FrameInfo> {
        if (width, height) != (WIDTH, HEIGHT) {
            return Err(Error::Unsupported);
        }
        let frame = frame_of(format, self.refresh_mhz, self.back_len)?;
        self.hw.with(|hw| Self::show(hw, frame));
        Ok(frame)
    }

    fn frame_set_palette(&self, colors: &[u32]) -> Result<()> {
        if self.frame_info()?.format != PixelFormat::INDEXED8 {
            return Err(Error::Unsupported);
        }
        if colors.len() > 256 {
            return Err(Error::InvalidArgument);
        }
        self.hw.with(|hw| {
            for (i, color) in colors.iter().enumerate() {
                let entry = vdp2::colour((color >> 19 & 31) as u16, (color >> 11 & 31) as u16, (color >> 3 & 31) as u16);
                vdp2::set_colours(&mut hw.bus, i as u32, &[entry]);
            }
        });
        Ok(())
    }

    fn frame_draw(&self, draw: &mut dyn FnMut(&mut [u8])) -> Result<()> {
        let frame = self.frame_info()?;
        self.back.with(|back| draw(&mut back[..frame.bytes()]));
        Ok(())
    }

    fn frame_present(&self) -> Result<()> {
        let frame = self.frame_info()?;
        self.back.with(|back| {
            self.hw.with(|hw| {
                let rows = back[..frame.bytes()].chunks_exact(frame.stride as usize);
                for (y, row) in rows.enumerate() {
                    let line = map::VDP2_VRAM + y as u32 * BITMAP_WIDTH * (frame.stride / WIDTH);
                    if frame.format == PixelFormat::INDEXED8 {
                        for (x, four) in row.as_chunks::<4>().0.iter().enumerate() {
                            hw.bus.write32(line + 4 * x as u32, u32::from_be_bytes(*four));
                        }
                    } else {
                        for (x, two) in row.as_chunks::<2>().0.iter().enumerate() {
                            // Red and blue change places, and the top bit says the pixel is a colour.
                            let pixel = u16::from_be_bytes(*two);
                            let theirs = 0x8000 | (pixel & 0x001f) << 10 | (pixel & 0x03e0) | (pixel >> 10 & 0x001f);
                            hw.bus.write16(line + 2 * x as u32, theirs);
                        }
                    }
                }
            });
        });
        Ok(())
    }

    fn frame_wait_vblank(&self) -> Result<()> {
        self.hw.with(|hw| {
            self.tick(hw);
            let before = self.frames.load(Ordering::Relaxed);
            for _ in 0..self.patience {
                self.tick(hw);
                if self.frames.load(Ordering::Relaxed) != before {
                    return Ok(());
                }
            }
            Err(Error::TimedOut)
        })
    }

    fn sound_open(&self, _rate: u32, channels: u32) -> Result<SoundFormat> {
        let ring = self.ring.ok_or(Error::Unsupported)?;
        if channels == 0 {
            return Err(Error::InvalidArgument);
        }
        let channels = channels.min(2);
        self.hw.with(|hw| {
            if hw.sound.is_some() {
                return Err(Error::Busy);
            }
            for sample in 0..ring.samples {
                Self::put(&mut hw.bus, ring, channels, sample, [0, 0]);
            }
            for channel in 0..channels {
                let voice = scsp::Voice {
                    address: ring.offset + channel * 2 * ring.samples,
                    loop_start: 0,
                    loop_end: ring.samples as u16,
                    looping: scsp::Loop::Forward,
                    eight_bit: false,
                    pitch: scsp::pitch(SOUND_RATE),
                    level: 7,
                    pan: [[scsp::PAN_MIDDLE, scsp::PAN_MIDDLE], [scsp::PAN_LEFT, scsp::PAN_RIGHT]][channels as usize - 1][channel as usize],
                };
                scsp::play(&mut hw.bus, channel, &voice);
            }
            self.tick(hw);
            hw.sound = Some(Sound { channels, write: LEAD, queued: 0, ahead: LEAD, played: 0, started: hw.clock.ticks, correction: 0 });
            Ok(SoundFormat { rate: SOUND_RATE, channels, capacity: Self::sound_room(ring) * channels, reserved: 0 })
        })
    }

    fn sound_push(&self, samples: &[i16]) -> Result<usize> {
        let ring = self.ring.ok_or(Error::Unsupported)?;
        self.hw.with(|hw| {
            self.sound_update(hw);
            let sound = hw.sound.as_mut().ok_or(Error::BadHandle)?;
            let room = Self::sound_room(ring) - sound.queued;
            let moments = samples.chunks_exact(sound.channels as usize).take(room as usize);
            let mut taken = 0;
            for moment in moments {
                let values = [moment[0], moment[moment.len() - 1]];
                Self::put(&mut hw.bus, ring, sound.channels, (sound.write + taken) % ring.samples, values);
                taken += 1;
            }
            sound.write = (sound.write + taken) % ring.samples;
            sound.queued += taken;
            sound.ahead += taken;
            Ok((taken * sound.channels) as usize)
        })
    }

    fn sound_queued(&self) -> Result<usize> {
        self.ring.ok_or(Error::Unsupported)?;
        self.hw.with(|hw| {
            self.sound_update(hw);
            let sound = hw.sound.as_ref().ok_or(Error::BadHandle)?;
            Ok((sound.queued * sound.channels) as usize)
        })
    }

    fn sound_close(&self) -> Result<()> {
        self.ring.ok_or(Error::Unsupported)?;
        self.hw.with(|hw| {
            let sound = hw.sound.take().ok_or(Error::BadHandle)?;
            for channel in 0..sound.channels {
                scsp::stop(&mut hw.bus, channel);
            }
            Ok(())
        })
    }

    fn pad_info(&self, port: u32) -> Result<PadInfo> {
        let digital = BUTTONS.iter().fold(0, |all, (_, ours)| all | ours);
        Ok(match self.pad(port)?.kind {
            smpc::Kind::Digital => PadInfo { buttons: digital, axes: 0 },
            smpc::Kind::Analog => PadInfo { buttons: digital, axes: axis::LEFT_STICK | axis::TRIGGERS },
        })
    }

    fn pad_read(&self, port: u32) -> Result<PadState> {
        let pad = self.pad(port)?;
        let mut state = PadState { buttons: buttons(pad.buttons), ..PadState::default() };
        if pad.kind == smpc::Kind::Analog {
            (state.lx, state.ly, state.lt, state.rt) = (stick(pad.x), stick(pad.y), pad.left, pad.right);
        }
        Ok(state)
    }

    fn log(&self, level: LogLevel, text: &str) -> Result<()> {
        if !self.has_log {
            return Err(Error::Unsupported);
        }
        let mark: &[u8] = match level {
            LogLevel::Error => b"E ",
            LogLevel::Warn => b"W ",
            LogLevel::Info => b"I ",
            LogLevel::Debug => b"D ",
        };
        self.log.with(|ring| {
            ring.push(mark);
            ring.push(text.as_bytes());
            ring.push(b"\n");
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::vec;
    use std::vec::Vec;

    use super::*;
    use crate::fake::{Access, Fake, w8, w16, w32};

    /// Plays the system manager: a command ends at once.
    fn manager(bus: &mut Fake, access: Access) {
        if access.address == smpc::COMREG {
            bus.set8(smpc::SF, 0);
        }
    }

    fn fake() -> Fake {
        let mut bus = Fake::new();
        bus.on_write(manager);
        bus
    }

    /// A configuration for tests: little patience, so a wait that fails fails soon.
    fn config<'a>(back: &'a mut [u8], log: &'a mut [u8]) -> Config<'a> {
        Config { patience: 8, ..Config::ntsc(back, log) }
    }

    const RING: SoundRing = SoundRing { offset: 0x1000, samples: 8192 };

    /// The timer's counts after which `samples` samples have played.
    fn counts_for(samples: u64) -> u16 {
        (samples * u64::from(map::CLOCK_NTSC_320)).div_ceil(128 * 44_100) as u16
    }

    #[test]
    fn the_console_says_what_it_has() {
        let (mut back, mut log) = (vec![0; 143_360], vec![0; 64]);
        let heap = Region { base: 0x0608_0000, len: 0x8_0000 };
        let saturn = Saturn::new(fake(), Config { heap, sound: Some(RING), ..config(&mut back, &mut log) });
        let info = saturn.info();
        assert_eq!(info.name(), "saturn");
        assert!(info.has(caps::MEMORY | caps::CLOCK | caps::FRAME | caps::VBLANK | caps::PALETTE | caps::SOUND | caps::INPUT | caps::LOG));
        assert!(info.has(caps::BIG_ENDIAN) && !info.has(caps::FILES) && !info.has(caps::THREADS) && !info.has(caps::SLEEP));
        assert_eq!((info.pad_ports, info.ram_bytes, info.cpus), (2, 0x20_0000, 1));
        assert_eq!(saturn.heap(), Ok(heap));
        let first = saturn.memory_region(0).unwrap();
        assert_eq!((first.region, first.kind), (Region { base: 0x0600_0000, len: 0x10_0000 }, MemoryKind::MAIN));
        assert_eq!(saturn.memory_region(4).unwrap().kind, MemoryKind::SOUND);
        assert_eq!(saturn.memory_region(6), Err(Error::NotFound));
        assert_eq!(saturn.file_open("cd:/a", 1), Err(Error::Unsupported));
        assert_eq!(saturn.sleep_us(1), Err(Error::Unsupported));

        let bare = Saturn::new(fake(), Config { sound: Some(SoundRing { offset: 1, samples: 8192 }), ..config(&mut [], &mut []) });
        assert_eq!(bare.info().caps, caps::MEMORY | caps::CLOCK | caps::VBLANK | caps::INPUT | caps::BIG_ENDIAN);
        assert_eq!(bare.start(), Ok(()));
        assert_eq!(bare.frame_info(), Err(Error::Unsupported));
        assert_eq!(bare.sound_open(44_100, 2), Err(Error::Unsupported), "a ring at an odd offset is no ring");
        assert_eq!(bare.log(LogLevel::Info, "x"), Err(Error::Unsupported));
    }

    #[test]
    fn starting_sets_the_timer_the_sound_and_the_frame() {
        let (mut back, mut log) = (vec![0; 143_360], vec![0; 64]);
        let saturn = Saturn::new(fake(), Config { sound: Some(RING), ..config(&mut back, &mut log) });
        assert_eq!(saturn.start(), Ok(()));
        let frame = saturn.frame_info().unwrap();
        assert_eq!((frame.width, frame.height, frame.stride, frame.format), (320, 224, 640, PixelFormat::ARGB1555));
        assert_eq!(frame.refresh_mhz, 59_826);
        let writes = saturn.into_bus().writes();
        assert_eq!(
            writes[..8],
            [
                w8(0xffff_fe10, 1),
                w8(0xffff_fe16, 2),
                w8(0xffff_fe12, 0),
                w8(0xffff_fe13, 0),
                w8(0x0010_0063, 1),
                w8(0x0010_001f, 0x07),
                w16(0x05b0_0400, 0x020f),
                w16(0x05f8_0000, 0),
            ]
        );
        assert!(writes.contains(&w16(0x05f8_0028, 0x0032)));
        assert_eq!(writes.last(), Some(&w16(0x05f8_0000, 0x8000)));

        let (mut small, mut log) = (vec![0; 71_680], vec![0; 8]);
        let saturn = Saturn::new(fake(), config(&mut small, &mut log));
        saturn.start().unwrap();
        assert_eq!(saturn.frame_info().unwrap().format, PixelFormat::INDEXED8, "the buffer holds 8-bit pixels only");
        assert_eq!(saturn.frame_set_mode(320, 224, PixelFormat::ARGB1555), Err(Error::NoMemory));

        let mut dead = Fake::new();
        dead.set8(smpc::SF, 1);
        let (mut back, mut log) = (vec![0; 8], vec![0; 8]);
        let saturn = Saturn::new(dead, Config { sound: Some(RING), ..config(&mut back, &mut log) });
        assert_eq!(saturn.start(), Err(Error::Io), "the manager never takes the command");
    }

    #[test]
    fn the_clock_adds_up_the_timer_through_its_wrap() {
        let saturn = Saturn::new(fake(), config(&mut [], &mut []));
        saturn.start().unwrap();
        assert_eq!(saturn.clock_us(), Ok(0));
        saturn.bus(|bus| bus.set16(frt::FRC_H, 0x1000));
        assert_eq!(saturn.clock_us(), Ok(0x1000 * 128_000_000 / 26_874_100));
        assert_eq!(saturn.clock_us(), Ok(19_509));
        saturn.bus(|bus| bus.set16(frt::FRC_H, 0x0800));
        assert_eq!(saturn.clock_us(), Ok((0x1000 + 0xf800) * 128_000_000 / 26_874_100), "the counter went round once");
    }

    #[test]
    fn a_long_gap_is_counted_in_vertical_blanks() {
        let saturn = Saturn::new(fake(), Config { vblank_interrupt: true, ..config(&mut [], &mut []) });
        saturn.start().unwrap();
        for _ in 0..30 {
            saturn.vblank();
        }
        saturn.bus(|bus| bus.set16(frt::FRC_H, 0x0123));
        // 30 frames of 59.826 a second: the timer's counts in them, and those as microseconds.
        let counts = 30 * u64::from(26_874_100_u32 / 128) * 1000 / 59_826;
        assert_eq!(saturn.clock_us(), Ok(counts * 128_000_000 / 26_874_100));
        assert_eq!(saturn.clock_us().unwrap() / 1000, 501);
        assert_eq!(saturn.frame_count(), Ok(30));
        assert_eq!(saturn.bus(|bus| bus.reads(vdp2::TVSTAT)), 0, "the video chip is not watched");
    }

    #[test]
    fn vertical_blanks_are_counted_as_they_begin_and_waited_for() {
        let saturn = Saturn::new(fake(), config(&mut [], &mut []));
        saturn.start().unwrap();
        saturn.bus(|bus| {
            for status in [0, 8, 8, 0, 8] {
                bus.reply(vdp2::TVSTAT, status);
            }
        });
        let counts: Vec<u64> = (0..5).map(|_| saturn.frame_count().unwrap()).collect();
        assert_eq!(counts, [0, 1, 1, 1, 2]);
        saturn.bus(|bus| {
            for status in [8, 8, 0, 0, 8] {
                bus.reply(vdp2::TVSTAT, status);
            }
        });
        assert_eq!(saturn.frame_wait_vblank(), Ok(()));
        assert_eq!(saturn.frame_count(), Ok(3), "a blank already on is not the next one");
        assert_eq!(saturn.frame_wait_vblank(), Err(Error::TimedOut), "the status never changes again");

        let handled = Saturn::new(fake(), Config { vblank_interrupt: true, ..config(&mut [], &mut []) });
        assert_eq!(handled.frame_wait_vblank(), Err(Error::TimedOut));
        handled.vblank();
        assert_eq!(handled.frame_count(), Ok(1));
    }

    #[test]
    fn a_frame_of_colours_is_drawn_and_copied_in_the_chips_order() {
        let (mut back, mut log) = (vec![0; 143_360], vec![0; 8]);
        let saturn = Saturn::new(fake(), config(&mut back, &mut log));
        saturn.start().unwrap();
        saturn
            .frame_draw(&mut |pixels| {
                assert_eq!(pixels.len(), 143_360);
                pixels[..2].copy_from_slice(&0x001f_u16.to_be_bytes());
                pixels[2..4].copy_from_slice(&0x7c00_u16.to_be_bytes());
                pixels[143_358..].copy_from_slice(&0x03e5_u16.to_be_bytes());
            })
            .unwrap();
        saturn.bus(Fake::clear_log);
        saturn.frame_present().unwrap();
        let bus = saturn.into_bus();
        assert_eq!(bus.writes().len(), 320 * 224);
        assert_eq!(bus.writes()[..3], [w16(0x05e0_0000, 0xfc00), w16(0x05e0_0002, 0x801f), w16(0x05e0_0004, 0x8000)]);
        assert_eq!(bus.get16(0x05e0_0000 + 223 * 1024 + 319 * 2), 0x97e0);
    }

    #[test]
    fn an_indexed_frame_has_a_palette_and_is_copied_as_it_is() {
        let (mut back, mut log) = (vec![0; 143_360], vec![0; 8]);
        let saturn = Saturn::new(fake(), config(&mut back, &mut log));
        saturn.start().unwrap();
        assert_eq!(saturn.frame_set_palette(&[0]), Err(Error::Unsupported), "the frame is not indexed");
        assert_eq!(saturn.frame_set_mode(640, 480, PixelFormat::INDEXED8), Err(Error::Unsupported));
        assert_eq!(saturn.frame_set_mode(320, 224, PixelFormat::RGB565), Err(Error::Unsupported));
        let frame = saturn.frame_set_mode(320, 224, PixelFormat::INDEXED8).unwrap();
        assert_eq!((frame.stride, frame.bytes()), (320, 71_680));
        saturn.bus(Fake::clear_log);
        saturn.frame_set_palette(&[0x00ff_0000, 0x0000_ff00, 0x0000_00ff, 0x0080_4020]).unwrap();
        assert!(saturn.bus(|bus| bus.wrote(&[
            w16(0x05f0_0000, 0x001f),
            w16(0x05f0_0002, 0x03e0),
            w16(0x05f0_0004, 0x7c00),
            w16(0x05f0_0006, 0x1110)
        ])));
        assert_eq!(saturn.frame_set_palette(&[0; 257]), Err(Error::InvalidArgument));
        saturn
            .frame_draw(&mut |pixels| {
                pixels[..4].copy_from_slice(&[1, 2, 3, 4]);
                pixels[71_679] = 9;
            })
            .unwrap();
        saturn.bus(Fake::clear_log);
        saturn.frame_present().unwrap();
        let bus = saturn.into_bus();
        assert_eq!(bus.writes().len(), 80 * 224);
        assert_eq!(bus.writes()[0], w32(0x05e0_0000, 0x0102_0304));
        assert_eq!(bus.get8(0x05e0_0000 + 223 * 512 + 319), 9);
    }

    #[test]
    fn the_controllers_are_read_through_the_manager() {
        let saturn = Saturn::new(fake(), config(&mut [], &mut []));
        saturn.bus(|bus| {
            // Port 1: a controller with a stick, left and down, A and the left shoulder held.
            // Port 2: nothing.
            for (n, byte) in [0xf1, 0x16, 0xfb, 0xf7, 0x00, 0xff, 0x40, 0xc0, 0xf0].into_iter().enumerate() {
                bus.set8(smpc::oreg(n as u32), byte);
            }
        });
        let info = saturn.pad_info(0).unwrap();
        assert_eq!(info.axes, axis::LEFT_STICK | axis::TRIGGERS);
        assert!(info.buttons & button::START != 0 && info.buttons & button::SELECT == 0);
        let state = saturn.pad_read(0).unwrap();
        assert_eq!(state.buttons, button::WEST | button::L1);
        assert_eq!((state.lx, state.ly, state.lt, state.rt), (-32768, 32512, 0xc0, 0x40));
        assert_eq!(saturn.pad_read(1), Err(Error::NotConnected));
        assert_eq!(saturn.pad_read(2), Err(Error::NotFound));
        saturn.bus(|bus| {
            for (n, byte) in [0xf1, 0x02, 0xff, 0xff, 0xf1, 0x02, 0x6f, 0xaf].into_iter().enumerate() {
                bus.set8(smpc::oreg(n as u32), byte);
            }
        });
        assert_eq!(saturn.pad_info(1), Ok(PadInfo { buttons: saturn.pad_info(0).unwrap().buttons, axes: 0 }));
        assert_eq!(saturn.pad_read(0), Ok(PadState::default()));
        let held = button::RIGHT | button::UP | button::L2 | button::R2;
        assert_eq!(saturn.pad_read(1), Ok(PadState { buttons: held, ..PadState::default() }));
    }

    #[test]
    fn sound_is_written_ahead_of_the_slots_and_drains_with_time() {
        let saturn = Saturn::new(fake(), Config { sound: Some(RING), ..config(&mut [], &mut []) });
        saturn.start().unwrap();
        assert_eq!(saturn.sound_queued(), Err(Error::BadHandle));
        assert_eq!(saturn.sound_open(48_000, 0), Err(Error::InvalidArgument));
        saturn.bus(Fake::clear_log);
        let format = saturn.sound_open(48_000, 2).unwrap();
        assert_eq!(format, SoundFormat { rate: 44_100, channels: 2, capacity: (8192 - 512) * 2, reserved: 0 });
        assert_eq!(saturn.sound_open(44_100, 2), Err(Error::Busy));
        saturn.bus(|bus| {
            let writes = bus.writes();
            assert_eq!(writes.len(), 2 * 8192 + 2 * 12, "the rings are made silent and two slots set");
            assert_eq!(writes[2 * 8192 + 11], w16(0x05b0_0000, 0x1820), "the left slot's key");
            assert_eq!(writes[2 * 8192 + 10], w16(0x05b0_0016, 0xff00));
            assert_eq!(writes[2 * 8192 + 12], w16(0x05b0_0022, 0x5000), "the right ring follows the left");
            assert_eq!(writes[2 * 8192 + 14], w16(0x05b0_0026, 0x2000));
            assert_eq!(writes[2 * 8192 + 22], w16(0x05b0_0036, 0xef00));
            bus.clear_log();
        });

        assert_eq!(saturn.sound_push(&[1, -1, 2, -2, 3]), Ok(4), "half a moment is not taken");
        assert_eq!(saturn.sound_queued(), Ok(4));
        saturn.bus(|bus| {
            let written: Vec<Access> = bus.writes().into_iter().filter(|access| access.address < map::SCSP).collect();
            let left = 0x05a0_1000 + 2 * 256;
            assert_eq!(written, [w16(left, 1), w16(left + 0x4000, 0xffff), w16(left + 2, 2), w16(left + 0x4002, 0xfffe)]);
        });

        // One sample's time on: one of the two queued moments has played, and is silent again.
        saturn.bus(|bus| bus.set16(frt::FRC_H, counts_for(257)));
        assert_eq!(saturn.sound_queued(), Ok(2));
        assert_eq!(saturn.bus(|bus| (bus.get16(0x05a0_1200), bus.get16(0x05a0_1202))), (0, 2));

        // The stream runs dry: nothing is queued, and the next push starts ahead of the slots.
        saturn.bus(|bus| bus.set16(frt::FRC_H, counts_for(1000)));
        assert_eq!(saturn.sound_queued(), Ok(0));
        assert_eq!(saturn.bus(|bus| bus.get16(0x05a0_1202)), 0);
        assert_eq!(saturn.sound_push(&[7, 8]), Ok(2));
        assert_eq!(saturn.bus(|bus| (bus.get16(0x05a0_1000 + 2 * 1256), bus.get16(0x05a0_5000 + 2 * 1256))), (7, 8));

        // The stream takes no more than it holds.
        let many = vec![5_i16; 2 * 8192];
        assert_eq!(saturn.sound_push(&many), Ok(2 * (8192 - 512 - 1)));
        assert_eq!(saturn.sound_push(&many), Ok(0));
        assert_eq!(saturn.sound_queued(), Ok(2 * (8192 - 512)));

        saturn.bus(Fake::clear_log);
        assert_eq!(saturn.sound_close(), Ok(()));
        assert!(saturn.bus(|bus| bus.wrote(&[w16(0x05b0_0000, 0x1020), w16(0x05b0_0020, 0x1020)])));
        assert_eq!(saturn.sound_close(), Err(Error::BadHandle));
    }

    #[test]
    fn the_count_of_played_samples_is_held_to_the_chips_report() {
        let saturn = Saturn::new(fake(), Config { sound: Some(RING), ..config(&mut [], &mut []) });
        saturn.start().unwrap();
        assert_eq!(saturn.sound_open(44_100, 1).unwrap().capacity, 8192 - 512);
        let mono = vec![3_i16; 5000];
        assert_eq!(saturn.sound_push(&mono), Ok(5000));
        // The time says `samples` have played, and the chip that the slot is in the second 4096
        // samples of the ring.
        let at = |samples: u64| {
            saturn.bus(|bus| {
                bus.set16(frt::FRC_H, counts_for(samples));
                bus.reply(scsp::MONITOR, 1 << 7);
            });
        };
        // By the time 4000 samples have played: the count is moved on to where the chip is.
        at(4000);
        assert_eq!(saturn.sound_queued(), Ok(5000 - (4096 - 256)));
        // 200 samples later by the time, the count has moved on by as many.
        at(4200);
        let queued = saturn.sound_queued().unwrap();
        assert!((959..=961).contains(&queued), "{queued}");
        // The time runs past what the chip reports: the count waits at the end of that.
        at(9000);
        assert_eq!(saturn.sound_queued(), Ok(0));
        at(9000);
        assert_eq!(saturn.sound_push(&[1]), Ok(1));
        assert_eq!(saturn.bus(|bus| bus.get16(0x05a0_1000 + 2 * (8191 + 256 - 8192))), 1);
    }

    #[test]
    fn the_log_is_a_ring_of_lines() {
        let (mut back, mut log) = (vec![0; 0], vec![0; 16]);
        let saturn = Saturn::new(fake(), config(&mut back, &mut log));
        let mut out = [0; 32];
        assert_eq!(saturn.log_tail(&mut out), 0);
        saturn.log(LogLevel::Info, "hello").unwrap();
        let count = saturn.log_tail(&mut out);
        assert_eq!(&out[..count], b"I hello\n");
        saturn.log(LogLevel::Error, "it broke").unwrap();
        let count = saturn.log_tail(&mut out);
        assert_eq!(&out[..count], b"ello\nE it broke\n", "the ring keeps the latest bytes");
        let mut short = [0; 4];
        assert_eq!(saturn.log_tail(&mut short), 4);
        assert_eq!(&short, b"oke\n");
        {
            use core::fmt::Write;
            write!(ra_asm_sdk::Log::new(&saturn, LogLevel::Debug), "n={}", 7).unwrap();
        }
        let count = saturn.log_tail(&mut out);
        assert!(out[..count].ends_with(b"D n=7\n"));
    }
}
