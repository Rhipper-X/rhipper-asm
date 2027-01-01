//! The GameCube as the SDK's [`Console`], over the access layer.
//!
//! What it has, and how:
//!
//! - Memory: the main memory, and the heap the program names in its [`Config`].
//! - Time: the processor's time base, which counts a quarter of the bus clock and does not go
//!   round in the console's life.
//! - The vertical blank: counted by [`GameCube::vblank`], which the program's handler of the
//!   video interface's interrupt calls once a field, or, when [`Config::vblank_interrupt`] is
//!   clear, by looking at the display interrupts each time the console is called.
//! - A frame: the program draws into a buffer of its own memory, 640 by 480 in
//!   [`PixelFormat::RGB565`], [`PixelFormat::RGBA8888`] or [`PixelFormat::ARGB8888`], and a
//!   present converts it into the external frame buffer, two pixels to four bytes of luma and
//!   colour differences. The video mode is NTSC, interlaced; there is no other here.
//! - Controllers: the four ports, as the serial interface last polled them.
//! - Sound: the audio DMA loops over a ring in main memory at 32 000 or 48 000 samples a
//!   second, and a push writes into the ring ahead of it.
//! - The log: bytes through the serial adapter in a memory card slot, when the [`Config`] names
//!   the slot.
//!
//! What it does not have: threads, a sleep, and files.

use core::sync::atomic::{AtomicU32, Ordering};

use ra_asm_sdk::{
    Console, Error, FrameInfo, Info, LogLevel, MemoryKind, MemoryRegion, PadInfo, PadState, PixelFormat, Region, Result, SoundFormat, axis,
    button, caps,
};

use crate::bus::Bus;
use crate::lock::Lock;
use crate::{ai, dsp, exi, map, si, vi};

/// The video mode.
const MODE: vi::Mode = vi::NTSC_480I;
/// How far ahead of the audio DMA, in moments of sound, writing starts when nothing is queued.
const LEAD: u32 = 64;
/// The bytes of one moment of sound in the ring: the right sample and the left.
const MOMENT: u32 = 4;

/// Where in main memory the sound's ring is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SoundRing {
    /// The ring's physical address, a multiple of 32.
    pub address: u32,
    /// The ring's bytes: a multiple of 32, from 1024 up to 1 048 544. Four bytes are one moment
    /// of sound.
    pub bytes: u32,
}

impl SoundRing {
    /// Whether the ring is one the audio DMA can loop over and main memory holds.
    const fn fits(self) -> bool {
        self.address.is_multiple_of(dsp::BLOCK)
            && self.bytes.is_multiple_of(dsp::BLOCK)
            && self.bytes >= 1024
            && self.bytes / dsp::BLOCK <= 0x7fff
            && self.address as u64 + self.bytes as u64 <= map::MAIN_RAM_SIZE as u64
    }

    /// The moments of sound the ring holds.
    const fn moments(self) -> u32 {
        self.bytes / MOMENT
    }
}

/// What the program gives the console to work with.
#[derive(Debug)]
pub struct Config<'a> {
    /// The buffer the program draws into: 614 400 bytes for 16-bit pixels, twice that for
    /// 32-bit ones, or empty for no frame.
    pub back: &'a mut [u8],
    /// The physical address of the external frame buffer, a multiple of 32: 614 400 bytes of
    /// main memory the console writes and the video interface reads.
    pub frame_buffer: u32,
    /// The memory the program's allocator may have.
    pub heap: Region,
    /// The counts of the time base in a second; see [`map::TIME_BASE_HZ`].
    pub time_base_hz: u32,
    /// The program handles the video interface's interrupt and calls [`GameCube::vblank`] from
    /// it. Clear, the console looks for the vertical blank itself each time it is called.
    pub vblank_interrupt: bool,
    /// The sound's ring, or nothing for no sound.
    pub sound: Option<SoundRing>,
    /// The channel of the memory card slot the serial adapter is in, 0 for slot A and 1 for
    /// slot B, or nothing for no log.
    pub log_channel: Option<u32>,
    /// How many times a device's register is read before the console gives up on it.
    pub patience: u32,
}

impl<'a> Config<'a> {
    /// The settings of a console with a frame, no heap, no sound and no log, and the vertical
    /// blank looked for.
    pub fn new(back: &'a mut [u8], frame_buffer: u32) -> Self {
        Self {
            back,
            frame_buffer,
            heap: Region::default(),
            time_base_hz: map::TIME_BASE_HZ,
            vblank_interrupt: false,
            sound: None,
            log_channel: None,
            patience: 1 << 22,
        }
    }
}

/// The open sound stream.
#[derive(Debug)]
struct Sound {
    /// One or two, as the program pushes them.
    channels: u32,
    /// Where in the ring the next moment is written.
    write: u32,
    /// The moments written and not yet played.
    queued: u32,
    /// How far ahead of the DMA the next moment is written: the queue and the silence before
    /// it.
    ahead: u32,
    /// Where in the ring the DMA was at the last look.
    at: u32,
}

/// The hardware and what the console knows of its state.
#[derive(Debug)]
struct Hw<B> {
    bus: B,
    /// The time base when the console started.
    started: u64,
    frame: Option<FrameInfo>,
    sound: Option<Sound>,
}

/// The GameCube.
#[derive(Debug)]
pub struct GameCube<'a, B> {
    hw: Lock<Hw<B>>,
    back: Lock<&'a mut [u8]>,
    frames: AtomicU32,
    back_len: usize,
    frame_buffer: u32,
    heap: Region,
    time_base_hz: u32,
    vblank_interrupt: bool,
    ring: Option<SoundRing>,
    log_channel: Option<u32>,
    patience: u32,
}

/// The frame of a format, when the back buffer holds it.
fn frame_of(format: PixelFormat, back_len: usize) -> Result<FrameInfo> {
    if ![PixelFormat::RGB565, PixelFormat::RGBA8888, PixelFormat::ARGB8888].contains(&format) {
        return Err(Error::Unsupported);
    }
    let stride = MODE.width * format.bytes().unwrap_or(2);
    let info = FrameInfo { width: MODE.width, height: MODE.height, stride, format, refresh_mhz: MODE.refresh_mhz, reserved: 0 };
    if info.bytes() > back_len { Err(Error::NoMemory) } else { Ok(info) }
}

/// The five or six bits of a colour's part as eight.
const fn widen(value: u16, bits: u32) -> u8 {
    (value << (8 - bits) | value >> (2 * bits - 8)) as u8
}

/// One pixel of the back buffer as red, green and blue.
fn colour(format: PixelFormat, pixel: &[u8]) -> [u8; 3] {
    match format {
        PixelFormat::RGBA8888 => [pixel[0], pixel[1], pixel[2]],
        PixelFormat::ARGB8888 => [pixel[1], pixel[2], pixel[3]],
        _ => {
            let word = u16::from_be_bytes([pixel[0], pixel[1]]);
            [widen(word >> 11, 5), widen(word >> 5 & 63, 6), widen(word & 31, 5)]
        }
    }
}

impl<'a, B: Bus> GameCube<'a, B> {
    /// The console over `bus`. Nothing is written to the hardware until [`GameCube::start`].
    pub fn new(bus: B, config: Config<'a>) -> Self {
        let Config { back, frame_buffer, heap, time_base_hz, vblank_interrupt, sound, log_channel, patience } = config;
        Self {
            hw: Lock::new(Hw { bus, started: 0, frame: None, sound: None }),
            back_len: back.len(),
            back: Lock::new(back),
            frames: AtomicU32::new(0),
            frame_buffer,
            heap,
            time_base_hz: time_base_hz.max(1),
            vblank_interrupt,
            ring: sound.filter(|ring| ring.fits()),
            log_channel,
            patience,
        }
    }

    /// Sets the hardware up: the clock from zero, the video mode with the frame in 16-bit
    /// pixels when the back buffer holds them, and the controllers polled.
    pub fn start(&self) {
        self.hw.with(|hw| {
            hw.started = hw.bus.time_base();
            if let Ok(frame) = frame_of(PixelFormat::RGB565, self.back_len) {
                vi::set_mode(&mut hw.bus, &MODE, self.frame_buffer);
                hw.frame = Some(frame);
            }
            si::start(&mut hw.bus);
        });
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

    /// Counts the vertical blanks that have begun since the last look, when the console looks
    /// for them itself.
    fn tick(&self, hw: &mut Hw<B>) {
        if !self.vblank_interrupt {
            self.frames.fetch_add(vi::take_retraces(&mut hw.bus), Ordering::Relaxed);
        }
    }

    /// Brings the sound's state up to now: what the DMA has played since the last look is taken
    /// off the queue and made silent, so that a ring that runs dry plays nothing.
    fn sound_update(&self, hw: &mut Hw<B>) {
        let (Some(ring), Some(sound)) = (self.ring, hw.sound.as_mut()) else { return };
        let size = ring.moments();
        let left = dsp::blocks_left(&mut hw.bus) * dsp::BLOCK / MOMENT;
        let at = (size - left.min(size)) % size;
        let passed = (at + size - sound.at) % size;
        for i in 0..passed {
            hw.bus.write32(ring.address + MOMENT * ((sound.at + i) % size), 0);
        }
        sound.at = at;
        if sound.queued == 0 || passed >= sound.ahead {
            sound.queued = 0;
            sound.ahead = LEAD;
            sound.write = (at + LEAD) % size;
        } else {
            sound.ahead -= passed;
            sound.queued = sound.queued.min(sound.ahead);
        }
    }

    /// The moments of sound the stream holds.
    const fn sound_room(ring: SoundRing) -> u32 {
        ring.moments() - 2 * LEAD
    }

    /// The controller in `port`.
    fn pad(&self, port: u32) -> Result<si::Pad> {
        if port >= si::PORTS {
            return Err(Error::NotFound);
        }
        self.hw.with(|hw| si::read(&mut hw.bus, port)).ok_or(Error::NotConnected)
    }
}

/// The SDK's buttons of the controller's: A is the large lower button, B is left of it, X
/// right of it and Y above; the two triggers pressed all the way are the SDK's triggers as
/// buttons, and Z is the right shoulder.
const BUTTONS: [(u16, u32); 12] = [
    (si::button::UP, button::UP),
    (si::button::DOWN, button::DOWN),
    (si::button::LEFT, button::LEFT),
    (si::button::RIGHT, button::RIGHT),
    (si::button::A, button::SOUTH),
    (si::button::B, button::WEST),
    (si::button::X, button::EAST),
    (si::button::Y, button::NORTH),
    (si::button::L, button::L2),
    (si::button::R, button::R2),
    (si::button::Z, button::R1),
    (si::button::START, button::START),
];

/// A stick's byte, 128 the middle, as the SDK's axis; `up` turns over one that grows upward.
fn stick(byte: u8, up: bool) -> i16 {
    let value = (i32::from(byte) - 128) * 256;
    (if up { -value } else { value }).clamp(-32768, 32767) as i16
}

impl<B: Bus + Send> Console for GameCube<'_, B> {
    fn info(&self) -> Info {
        let mut info = Info::named("gamecube");
        info.caps = caps::MEMORY | caps::CLOCK | caps::VBLANK | caps::INPUT | caps::BIG_ENDIAN;
        if frame_of(PixelFormat::RGB565, self.back_len).is_ok() {
            info.caps |= caps::FRAME;
        }
        if self.ring.is_some() {
            info.caps |= caps::SOUND;
        }
        if self.log_channel.is_some() {
            info.caps |= caps::LOG;
        }
        info.pad_ports = si::PORTS;
        info.ram_bytes = u64::from(map::MAIN_RAM_SIZE);
        info
    }

    fn memory_region(&self, index: u32) -> Result<MemoryRegion> {
        if index != 0 {
            return Err(Error::NotFound);
        }
        let region = Region { base: map::cached(map::MAIN_RAM) as usize, len: map::MAIN_RAM_SIZE as usize };
        Ok(MemoryRegion { region, kind: MemoryKind::MAIN, reserved: 0 })
    }

    fn heap(&self) -> Result<Region> {
        Ok(self.heap)
    }

    fn clock_us(&self) -> Result<u64> {
        let counts = self.hw.with(|hw| hw.bus.time_base().saturating_sub(hw.started));
        Ok((u128::from(counts) * 1_000_000 / u128::from(self.time_base_hz)) as u64)
    }

    fn frame_count(&self) -> Result<u64> {
        self.hw.with(|hw| self.tick(hw));
        Ok(u64::from(self.frames.load(Ordering::Relaxed)))
    }

    fn frame_info(&self) -> Result<FrameInfo> {
        self.hw.with(|hw| hw.frame).ok_or(Error::Unsupported)
    }

    fn frame_set_mode(&self, width: u32, height: u32, format: PixelFormat) -> Result<FrameInfo> {
        if (width, height) != (MODE.width, MODE.height) {
            return Err(Error::Unsupported);
        }
        let frame = frame_of(format, self.back_len)?;
        self.hw.with(|hw| {
            if hw.frame.is_none() {
                vi::set_mode(&mut hw.bus, &MODE, self.frame_buffer);
            }
            hw.frame = Some(frame);
        });
        Ok(frame)
    }

    fn frame_draw(&self, draw: &mut dyn FnMut(&mut [u8])) -> Result<()> {
        let frame = self.frame_info()?;
        self.back.with(|back| draw(&mut back[..frame.bytes()]));
        Ok(())
    }

    fn frame_present(&self) -> Result<()> {
        let frame = self.frame_info()?;
        let pixel = (frame.stride / frame.width) as usize;
        self.back.with(|back| {
            self.hw.with(|hw| {
                let rows = back[..frame.bytes()].chunks_exact(frame.stride as usize);
                for (y, row) in rows.enumerate() {
                    let line = self.frame_buffer + y as u32 * frame.width * 2;
                    for (x, pair) in row.chunks_exact(2 * pixel).enumerate() {
                        let (left, right) = pair.split_at(pixel);
                        hw.bus.write32(line + 4 * x as u32, vi::yuyv(colour(frame.format, left), colour(frame.format, right)));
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

    fn sound_open(&self, rate: u32, channels: u32) -> Result<SoundFormat> {
        let ring = self.ring.ok_or(Error::Unsupported)?;
        if channels == 0 {
            return Err(Error::InvalidArgument);
        }
        let channels = channels.min(2);
        self.hw.with(|hw| {
            if hw.sound.is_some() {
                return Err(Error::Busy);
            }
            for moment in 0..ring.moments() {
                hw.bus.write32(ring.address + MOMENT * moment, 0);
            }
            let rate = ai::set_dma_rate(&mut hw.bus, rate);
            dsp::play(&mut hw.bus, ring.address, ring.bytes);
            hw.sound = Some(Sound { channels, write: LEAD, queued: 0, ahead: LEAD, at: 0 });
            Ok(SoundFormat { rate, channels, capacity: Self::sound_room(ring) * channels, reserved: 0 })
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
                // The right sample is first in memory; one channel goes to both sides.
                let (left, right) = (moment[0] as u16, moment[moment.len() - 1] as u16);
                let at = (sound.write + taken) % ring.moments();
                hw.bus.write32(ring.address + MOMENT * at, u32::from(right) << 16 | u32::from(left));
                taken += 1;
            }
            sound.write = (sound.write + taken) % ring.moments();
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
            hw.sound.take().ok_or(Error::BadHandle)?;
            dsp::stop(&mut hw.bus);
            Ok(())
        })
    }

    fn pad_info(&self, port: u32) -> Result<PadInfo> {
        self.pad(port)?;
        let buttons = BUTTONS.iter().fold(0, |all, (_, ours)| all | ours);
        Ok(PadInfo { buttons, axes: axis::LEFT_STICK | axis::RIGHT_STICK | axis::TRIGGERS })
    }

    fn pad_read(&self, port: u32) -> Result<PadState> {
        let pad = self.pad(port)?;
        Ok(PadState {
            buttons: BUTTONS.iter().filter(|(theirs, _)| pad.buttons & theirs != 0).fold(0, |all, (_, ours)| all | ours),
            lx: stick(pad.stick_x, false),
            ly: stick(pad.stick_y, true),
            rx: stick(pad.c_x, false),
            ry: stick(pad.c_y, true),
            lt: pad.left,
            rt: pad.right,
            reserved: 0,
        })
    }

    fn log(&self, level: LogLevel, text: &str) -> Result<()> {
        let channel = self.log_channel.ok_or(Error::Unsupported)?;
        let mark: &[u8] = match level {
            LogLevel::Error => b"E ",
            LogLevel::Warn => b"W ",
            LogLevel::Info => b"I ",
            LogLevel::Debug => b"D ",
        };
        self.hw.with(|hw| {
            for byte in mark.iter().chain(text.as_bytes()).chain(b"\n") {
                match exi::gecko::send(&mut hw.bus, channel, *byte, self.patience) {
                    Ok(true) => {}
                    Ok(false) => return Err(Error::NotConnected),
                    Err(_) => return Err(Error::Io),
                }
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use std::vec;
    use std::vec::Vec;

    use super::*;
    use crate::fake::{Access, Fake, w16, w32};

    const XFB: u32 = 0x0100_0000;
    const RING: SoundRing = SoundRing { address: 0x0020_0000, bytes: 0x2000 };

    /// A configuration for tests: little patience, so a wait that fails fails soon.
    fn config(back: &mut [u8]) -> Config<'_> {
        Config { patience: 8, ..Config::new(back, XFB) }
    }

    #[test]
    fn the_console_says_what_it_has() {
        let mut back = vec![0; 614_400];
        let heap = Region { base: 0x8040_0000, len: 0x40_0000 };
        let cube = GameCube::new(Fake::new(), Config { heap, sound: Some(RING), log_channel: Some(1), ..config(&mut back) });
        let info = cube.info();
        assert_eq!(info.name(), "gamecube");
        assert!(
            info.has(caps::MEMORY | caps::CLOCK | caps::FRAME | caps::VBLANK | caps::SOUND | caps::INPUT | caps::LOG | caps::BIG_ENDIAN)
        );
        assert!(!info.has(caps::PALETTE) && !info.has(caps::FILES) && !info.has(caps::THREADS));
        assert_eq!((info.pad_ports, info.ram_bytes), (4, 0x0180_0000));
        assert_eq!(cube.heap(), Ok(heap));
        assert_eq!(cube.memory_region(0).unwrap().region, Region { base: 0x8000_0000, len: 0x0180_0000 });
        assert_eq!(cube.memory_region(1), Err(Error::NotFound));
        assert_eq!(cube.frame_set_palette(&[0]), Err(Error::Unsupported));

        let bare = GameCube::new(Fake::new(), Config { sound: Some(SoundRing { address: 8, bytes: 0x2000 }), ..config(&mut []) });
        assert_eq!(bare.info().caps, caps::MEMORY | caps::CLOCK | caps::VBLANK | caps::INPUT | caps::BIG_ENDIAN);
        bare.start();
        assert_eq!(bare.frame_info(), Err(Error::Unsupported));
        assert_eq!(bare.frame_set_mode(640, 480, PixelFormat::RGB565), Err(Error::NoMemory));
        assert_eq!(bare.sound_open(48_000, 2), Err(Error::Unsupported), "a ring that is not on a block is no ring");
        assert_eq!(bare.log(LogLevel::Info, "x"), Err(Error::Unsupported));
    }

    #[test]
    fn starting_sets_the_video_mode_and_the_polling() {
        let mut back = vec![0; 614_400];
        let cube = GameCube::new(Fake::new(), config(&mut back));
        cube.start();
        let frame = cube.frame_info().unwrap();
        assert_eq!(
            (frame.width, frame.height, frame.stride, frame.format, frame.refresh_mhz),
            (640, 480, 1280, PixelFormat::RGB565, 59_940)
        );
        assert_eq!(cube.frame_set_mode(640, 480, PixelFormat::RGBA8888), Err(Error::NoMemory));
        assert_eq!(cube.frame_set_mode(320, 240, PixelFormat::RGB565), Err(Error::Unsupported));
        assert_eq!(cube.frame_set_mode(640, 480, PixelFormat::INDEXED8), Err(Error::Unsupported));
        let writes = cube.into_bus().writes();
        assert_eq!(writes.len(), 31 + 6);
        assert_eq!((writes[0], writes[7]), (w32(0x0c00_2000, 0x0f06_0001), w32(0x0c00_201c, 0x1008_0000)));
        assert_eq!(writes[31..33], [w32(0x0c00_6400, 0x0040_0300), w32(0x0c00_640c, 0x0040_0300)]);
        assert_eq!(writes[36], w32(0x0c00_6438, 0x8000_0000));
    }

    #[test]
    fn the_clock_is_the_time_base_since_the_start() {
        let mut bus = Fake::new();
        bus.time = 1_000_000;
        let cube = GameCube::new(bus, config(&mut []));
        cube.start();
        assert_eq!(cube.clock_us(), Ok(0));
        cube.bus(|bus| bus.time += 40_500_000);
        assert_eq!(cube.clock_us(), Ok(1_000_000));
        cube.bus(|bus| bus.time += 81);
        assert_eq!(cube.clock_us(), Ok(1_000_002));
        cube.bus(|bus| bus.time = 1_000_000 + 40_500_000 * 86_400 * 365);
        assert_eq!(cube.clock_us(), Ok(86_400 * 365 * 1_000_000), "a year on");
    }

    #[test]
    fn vertical_blanks_are_counted_from_the_display_interrupts_and_waited_for() {
        let cube = GameCube::new(Fake::new(), config(&mut []));
        cube.start();
        assert_eq!(cube.frame_count(), Ok(0));
        cube.bus(|bus| bus.set32(vi::DI0, 0x9107_01ae));
        assert_eq!(cube.frame_count(), Ok(1));
        assert_eq!(cube.frame_count(), Ok(1), "the interrupt was acknowledged");
        cube.bus(|bus| {
            bus.reply(vi::DI0 + 4, 0x1001_0001);
            bus.reply(vi::DI0 + 4, 0x1001_0001);
            bus.reply(vi::DI0 + 4, 0x9001_0001);
        });
        assert_eq!(cube.frame_wait_vblank(), Ok(()));
        assert_eq!(cube.frame_count(), Ok(2));
        assert_eq!(cube.frame_wait_vblank(), Err(Error::TimedOut));

        let handled = GameCube::new(Fake::new(), Config { vblank_interrupt: true, ..config(&mut []) });
        handled.bus(|bus| bus.set32(vi::DI0, 0x9107_01ae));
        assert_eq!(handled.frame_count(), Ok(0), "the handler counts, not the console");
        handled.vblank();
        assert_eq!(handled.frame_count(), Ok(1));
        assert_eq!(handled.into_bus().log().len(), 0);
    }

    #[test]
    fn a_frame_is_converted_two_pixels_at_a_time() {
        let mut back = vec![0; 614_400];
        let cube = GameCube::new(Fake::new(), config(&mut back));
        cube.start();
        cube.frame_draw(&mut |pixels| {
            assert_eq!(pixels.len(), 614_400);
            // White then black; red then blue; and the last pixel green.
            pixels[..4].copy_from_slice(&[0xff, 0xff, 0, 0]);
            pixels[4..8].copy_from_slice(&[0xf8, 0x00, 0x00, 0x1f]);
            pixels[614_398..].copy_from_slice(&[0x07, 0xe0]);
        })
        .unwrap();
        cube.bus(Fake::clear_log);
        cube.frame_present().unwrap();
        let bus = cube.into_bus();
        assert_eq!(bus.writes().len(), 320 * 480);
        assert_eq!(bus.writes()[..3], [w32(XFB, 0xeb80_1080), w32(XFB + 4, 0x52a5_29af), w32(XFB + 8, 0x1080_1080)]);
        assert_eq!(bus.get32(XFB + 479 * 1280 + 1276), 0x105b_9051, "black and green share their differences");
    }

    #[test]
    fn a_frame_of_32_bit_pixels_is_read_in_its_own_order() {
        let mut back = vec![0; 1_228_800];
        let cube = GameCube::new(Fake::new(), config(&mut back));
        cube.start();
        let frame = cube.frame_set_mode(640, 480, PixelFormat::RGBA8888).unwrap();
        assert_eq!((frame.stride, frame.bytes()), (2560, 1_228_800));
        cube.frame_draw(&mut |pixels| pixels[..8].copy_from_slice(&[255, 0, 0, 9, 0, 0, 255, 9])).unwrap();
        cube.frame_present().unwrap();
        assert_eq!(cube.bus(|bus| bus.get32(XFB)), 0x52a5_29af);
        cube.frame_set_mode(640, 480, PixelFormat::ARGB8888).unwrap();
        cube.frame_draw(&mut |pixels| pixels[..8].copy_from_slice(&[9, 255, 0, 0, 9, 0, 0, 255])).unwrap();
        cube.frame_present().unwrap();
        assert_eq!(cube.bus(|bus| bus.get32(XFB)), 0x52a5_29af);
        assert_eq!(cube.bus(|bus| bus.writes().iter().filter(|access| access.address == vi::VTR).count()), 1, "the mode is set once");
    }

    #[test]
    fn the_controllers_are_read_as_last_polled() {
        let cube = GameCube::new(Fake::new(), config(&mut []));
        cube.bus(|bus| {
            // Port 0: A, Z and left held, the stick up and left, the second stick right and down.
            bus.set32(si::IN_HIGH, 0x0111_00ff);
            bus.set32(si::IN_LOW, 0xff00_40c0);
            bus.set32(si::IN_HIGH + si::PORT, 0x8000_0000);
        });
        let info = cube.pad_info(0).unwrap();
        assert_eq!(info.axes, axis::LEFT_STICK | axis::RIGHT_STICK | axis::TRIGGERS);
        assert!(info.buttons & button::START != 0 && info.buttons & button::SELECT == 0);
        let state = cube.pad_read(0).unwrap();
        assert_eq!(state.buttons, button::SOUTH | button::R1 | button::LEFT);
        assert_eq!((state.lx, state.ly, state.rx, state.ry), (-32768, -32512, 32512, 32767));
        assert_eq!((state.lt, state.rt), (0x40, 0xc0));
        assert_eq!(cube.pad_read(1), Err(Error::NotConnected));
        assert_eq!(cube.pad_info(1), Err(Error::NotConnected));
        assert_eq!(cube.pad_read(4), Err(Error::NotFound));
        cube.bus(|bus| bus.set32(si::IN_HIGH + 3 * si::PORT, 0x0000_8080));
        cube.bus(|bus| bus.set32(si::IN_LOW + 3 * si::PORT, 0x8080_0000));
        assert_eq!(cube.pad_read(3), Ok(PadState::default()));
    }

    #[test]
    fn sound_is_written_ahead_of_the_dma_right_sample_first() {
        let cube = GameCube::new(Fake::new(), Config { sound: Some(RING), ..config(&mut []) });
        cube.start();
        assert_eq!(cube.sound_queued(), Err(Error::BadHandle));
        assert_eq!(cube.sound_open(44_100, 0), Err(Error::InvalidArgument));
        cube.bus(Fake::clear_log);
        let format = cube.sound_open(44_100, 2).unwrap();
        assert_eq!(format, SoundFormat { rate: 32_000, channels: 2, capacity: (2048 - 128) * 2, reserved: 0 });
        assert_eq!(cube.sound_open(44_100, 2), Err(Error::Busy));
        cube.bus(|bus| {
            let writes = bus.writes();
            assert_eq!(writes.len(), 2048 + 1 + 4, "the ring is made silent, the rate set and the DMA started");
            assert_eq!(writes[2048], w32(0x0c00_6c00, 0x40));
            assert_eq!(writes[2049..], [w16(0x0c00_5036, 0), w16(0x0c00_5030, 0x20), w16(0x0c00_5032, 0), w16(0x0c00_5036, 0x8100)]);
            bus.clear_log();
        });

        assert_eq!(cube.sound_push(&[1, -1, 2, -2, 3]), Ok(4), "half a moment is not taken");
        assert_eq!(cube.sound_queued(), Ok(4));
        cube.bus(|bus| {
            let written: Vec<Access> = bus.writes();
            assert_eq!(written, [w32(0x0020_0000 + 4 * 64, 0xffff_0001), w32(0x0020_0000 + 4 * 65, 0xfffe_0002)]);
        });

        // The DMA has nine blocks less to go: 72 moments in, eight past the first one queued.
        cube.bus(|bus| bus.set16(dsp::AUDIO_LEFT, 0x100 - 9));
        assert_eq!(cube.sound_queued(), Ok(0));
        assert_eq!(cube.bus(|bus| bus.get32(0x0020_0000 + 4 * 65)), 0, "what has played is silent again");
        assert_eq!(cube.sound_push(&[7, 8]), Ok(2));
        assert_eq!(cube.bus(|bus| bus.get32(0x0020_0000 + 4 * (72 + 64))), 0x0008_0007);

        // The stream takes no more than it holds, and drains as the DMA goes on.
        let many = vec![5_i16; 2 * 2048];
        assert_eq!(cube.sound_push(&many), Ok(2 * (2048 - 128 - 1)));
        assert_eq!(cube.sound_push(&many), Ok(0));
        cube.bus(|bus| bus.set16(dsp::AUDIO_LEFT, 0x100 - 19));
        assert_eq!(cube.sound_queued(), Ok(2 * (2048 - 128 - 16)), "80 moments on, 64 of them the silence before the queue");

        cube.bus(Fake::clear_log);
        assert_eq!(cube.sound_close(), Ok(()));
        assert!(cube.bus(|bus| bus.wrote(&[w16(0x0c00_5036, 0)])));
        assert_eq!(cube.sound_close(), Err(Error::BadHandle));
    }

    #[test]
    fn one_channel_goes_to_both_sides_and_the_ring_wraps() {
        let cube = GameCube::new(Fake::new(), Config { sound: Some(RING), ..config(&mut []) });
        assert_eq!(cube.sound_open(48_000, 1).unwrap(), SoundFormat { rate: 48_000, channels: 1, capacity: 2048 - 128, reserved: 0 });
        // The DMA is eight moments from the ring's end.
        cube.bus(|bus| bus.set16(dsp::AUDIO_LEFT, 1));
        let tone = vec![-2_i16; 100];
        assert_eq!(cube.sound_push(&tone), Ok(100));
        let bus = cube.into_bus();
        assert_eq!(bus.get32(0x0020_0000 + 4 * 2047), 0);
        assert_eq!(bus.get32(0x0020_0000 + 4 * (2040 + 64 - 2048)), 0xfffe_fffe);
        assert_eq!(bus.get32(0x0020_0000 + 4 * (2040 + 64 - 2048 + 99)), 0xfffe_fffe);
        assert_eq!(bus.get32(0x0020_0000 + 4 * (2040 + 64 - 2048 + 100)), 0);
    }

    /// Plays the serial adapter in slot B: every byte is taken.
    fn adapter(bus: &mut Fake, access: Access) {
        if access.address == exi::CR + exi::CHANNEL {
            bus.set32(access.address, 0);
            bus.set32(exi::DATA + exi::CHANNEL, exi::gecko::TAKEN);
        }
    }

    #[test]
    fn the_log_goes_out_a_byte_at_a_time() {
        let mut bus = Fake::new();
        bus.on_write(adapter);
        let cube = GameCube::new(bus, Config { log_channel: Some(1), ..config(&mut []) });
        assert_eq!(cube.log(LogLevel::Warn, "hi"), Ok(()));
        let sent: Vec<u8> = cube
            .bus(|bus| bus.writes())
            .into_iter()
            .filter(|access| access.address == exi::DATA + exi::CHANNEL)
            .map(|access| (access.value >> 20) as u8)
            .collect();
        assert_eq!(sent, b"W hi\n");

        let empty = GameCube::new(Fake::new(), Config { log_channel: Some(1), patience: 2, ..config(&mut []) });
        assert_eq!(empty.log(LogLevel::Info, "x"), Err(Error::Io), "the channel never ends the transfer");
        let mut bus = Fake::new();
        bus.on_write(|bus, access| {
            if access.address == exi::CR {
                bus.set32(access.address, 0);
                bus.set32(exi::DATA, 0);
            }
        });
        let unplugged = GameCube::new(bus, Config { log_channel: Some(0), ..config(&mut []) });
        assert_eq!(unplugged.log(LogLevel::Info, "x"), Err(Error::NotConnected));
    }
}
