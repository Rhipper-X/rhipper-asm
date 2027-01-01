// The console's name is a word of the text, not an item of the code.
#![allow(clippy::doc_markdown)]
//! This crate against the repository's own PlayStation: the emulated machine's devices are
//! driven through this crate's bus, with no BIOS and no program, and must answer as the
//! definitions and the access layer say. The machine's time goes on a little with each access
//! of the bus, as a console's does.

use std::fs;
use std::path::Path;

use ra_asm_platform::host::{Capture, File as HostFile, Storage};
use ra_asm_platform::psx::{Psx as Console, RAM};
use ra_asm_platform::{Host, Memory, Platform, Ram, pad as host_pad};
use ra_asm_sdk::{Console as _, DeviceKind, Error, PixelFormat, Region, Whence, axis, button, caps, device, open};
use ra_asm_sdk_psx::bus::{self, Bus};
use ra_asm_sdk_psx::console::{Config, Polls, Psx, System};
use ra_asm_sdk_psx::gpu::{self, Point, Rgb, gp0, gp1};
use ra_asm_sdk_psx::irq::{self, Interrupts};
use ra_asm_sdk_psx::{bios, cdrom, dma, iso, map, mdec, sio, spu, timer};

/// The machine as a bus.
struct Machine {
    console: Console,
    ram: Ram,
}

// SAFETY: a test drives its machine from the one thread that made it.
unsafe impl Send for Machine {}

impl Machine {
    fn new(host: Host) -> Self {
        Self { console: Console::new(host), ram: Ram::new(RAM, map::RAM_SIZE as usize) }
    }

    fn headless() -> (Self, Capture) {
        let capture = Capture::new();
        (Self::new(Host::headless(&capture)), capture)
    }

    /// Lets the machine's clock run on.
    fn pass(&mut self, cycles: u64) {
        self.console.advance(&mut self.ram, cycles).expect("the machine runs on");
    }

    fn read(&mut self, physical: u32, bits: u32) -> u32 {
        // A loop that polls takes about this long a turn.
        self.pass(16);
        if physical < map::RAM_SIZE {
            let mut bytes = [0; 4];
            assert!(self.ram.read(RAM + u64::from(physical), &mut bytes[..bits as usize / 8]));
            return u32::from_le_bytes(bytes);
        }
        self.console.read(&mut self.ram, u64::from(physical), bits) as u32
    }

    fn write(&mut self, physical: u32, bits: u32, value: u32) {
        self.pass(4);
        if physical < map::RAM_SIZE {
            assert!(self.ram.write(RAM + u64::from(physical), &value.to_le_bytes()[..bits as usize / 8]));
            return;
        }
        self.console.write(&mut self.ram, u64::from(physical), bits, u64::from(value));
    }
}

impl Bus for Machine {
    fn read8(&mut self, physical: u32) -> u8 {
        self.read(physical, 8) as u8
    }

    fn read16(&mut self, physical: u32) -> u16 {
        self.read(physical, 16) as u16
    }

    fn read32(&mut self, physical: u32) -> u32 {
        self.read(physical, 32)
    }

    fn write8(&mut self, physical: u32, value: u8) {
        self.write(physical, 8, u32::from(value));
    }

    fn write16(&mut self, physical: u32, value: u16) {
        self.write(physical, 16, u32::from(value));
    }

    fn write32(&mut self, physical: u32, value: u32) {
        self.write(physical, 32, value);
    }
}

/// A frame's cycles in turns of a polling loop, and to spare.
const FRAME: u32 = 100_000;
/// An answer of the drive's, in turns.
const DRIVE: u32 = 1 << 20;

// The devices, through the access layer.

#[test]
fn a_root_counter_counts_and_its_interrupt_is_raised_and_acknowledged() {
    let (mut bus, _) = Machine::headless();
    assert_eq!(irq::raised(&mut bus), Interrupts::NONE);
    let how = timer::Mode::EIGHTH_CLOCK | timer::Mode::RESET_AT_TARGET | timer::Mode::IRQ_AT_TARGET | timer::Mode::IRQ_REPEAT;
    timer::set(&mut bus, 2, how, 100);
    let first = timer::read(&mut bus, 2);
    let second = timer::read(&mut bus, 2);
    assert!(second > first, "the counter counts: {first} then {second}");
    bus::wait_set(&mut bus, irq::STATUS, irq::timer(2).0, 200).expect("the target is reached");
    let mode = timer::status(&mut bus, 2);
    assert!(mode.contains(timer::Mode::REACHED_TARGET));
    assert!(!timer::status(&mut bus, 2).contains(timer::Mode::REACHED_TARGET), "the flag clears when read");
    assert!(timer::read(&mut bus, 2) <= 100, "the target resets the counter");
    irq::acknowledge(&mut bus, irq::timer(2));
    assert!(!irq::raised(&mut bus).contains(irq::timer(2)));
    // The mask keeps what is written.
    irq::set_mask(&mut bus, Interrupts::VBLANK);
    irq::enable(&mut bus, Interrupts::CDROM);
    assert_eq!(irq::enabled(&mut bus), Interrupts::VBLANK | Interrupts::CDROM);
    irq::disable(&mut bus, Interrupts::VBLANK);
    assert_eq!(irq::enabled(&mut bus), Interrupts::CDROM);
}

#[test]
fn the_vertical_blank_comes_once_a_frame_and_counter_1_counts_its_lines() {
    let (mut bus, capture) = Machine::headless();
    bus::wait_set(&mut bus, irq::STATUS, Interrupts::VBLANK.0, FRAME).expect("a blank comes");
    timer::set(&mut bus, 1, timer::Mode::LINE_CLOCK, 0xffff);
    irq::acknowledge(&mut bus, Interrupts::VBLANK);
    assert!(!irq::raised(&mut bus).contains(Interrupts::VBLANK));
    bus::wait_set(&mut bus, irq::STATUS, Interrupts::VBLANK.0, FRAME).expect("the next blank comes");
    assert_eq!(u32::from(timer::read(&mut bus, 1)), map::Video::NTSC.lines);
    assert_eq!(capture.lock().frames, 2);
}

#[test]
fn the_gpu_answers_its_status_after_a_reset_and_each_setting() {
    let (mut bus, _) = Machine::headless();
    gpu::control(&mut bus, gp1::RESET);
    let status = gpu::status(&mut bus);
    assert!(status.contains(gpu::Status::READY_FOR_COMMAND | gpu::Status::READY_FOR_BLOCK | gpu::Status::DISPLAY_OFF | gpu::Status::FIELD));
    assert!(!status.intersects(gpu::Status::DMA_DIRECTION | gpu::Status::PAL | gpu::Status::INTERLACE | gpu::Status::WIDTH));
    gpu::control(&mut bus, gp1::display_mode(gp1::WIDTH_320 | gp1::PAL | gp1::HEIGHT_480 | gp1::INTERLACE));
    gpu::control(&mut bus, gp1::display(true));
    gpu::control(&mut bus, gp1::dma_direction(gp1::DMA_TO_GPU));
    let status = gpu::status(&mut bus);
    assert!(status.contains(gpu::Status::PAL | gpu::Status::HEIGHT_480 | gpu::Status::INTERLACE | gpu::Status::DMA_REQUEST));
    assert_eq!(status.0 & gpu::Status::WIDTH.0, gp1::WIDTH_320 << 17);
    assert_eq!(status.0 & gpu::Status::DMA_DIRECTION.0, gp1::DMA_TO_GPU << 29);
    assert!(!status.contains(gpu::Status::DISPLAY_OFF));
    gpu::control(&mut bus, gp1::display_mode(gp1::WIDTH_368));
    assert!(gpu::status(&mut bus).contains(gpu::Status::WIDTH_368));
    assert_eq!(gpu::info(&mut bus, gp1::INFO_VERSION), 2);
    // The drawing settings read back through the information command.
    gpu::send(&mut bus, &[gp0::area_top_left(8, 16), gp0::area_bottom_right(319, 239), gp0::offset(-4, 12), gp0::mask(true, true)]);
    assert_eq!(gpu::info(&mut bus, gp1::INFO_AREA_TOP_LEFT), 8 + (16 << 10));
    assert_eq!(gpu::info(&mut bus, gp1::INFO_AREA_BOTTOM_RIGHT), 319 + (239 << 10));
    assert_eq!(gpu::info(&mut bus, gp1::INFO_OFFSET), 0x7fc | 12 << 11);
    assert!(gpu::status(&mut bus).contains(gpu::Status::SET_MASK | gpu::Status::CHECK_MASK));
    gpu::send(&mut bus, &[gp0::draw_mode(gpu::page(5, true, 2, 1), true, true)]);
    assert_eq!(gpu::status(&mut bus).0 & 0x7ff, 0x5 | 0x10 | 2 << 5 | 1 << 7 | 1 << 9 | 1 << 10);
    // The interrupt a drawing command asks for, and its acknowledge.
    gpu::send(&mut bus, &[gp0::head(gp0::INTERRUPT, Rgb(0, 0, 0))]);
    assert!(gpu::status(&mut bus).contains(gpu::Status::INTERRUPT) || irq::raised(&mut bus).contains(Interrupts::GPU));
    gpu::control(&mut bus, gp1::ACKNOWLEDGE);
    assert!(!gpu::status(&mut bus).contains(gpu::Status::INTERRUPT));
}

/// The pixels of a rectangle of the video memory.
fn pixels(bus: &mut Machine, x: u32, y: u32, width: u32, height: u32) -> Vec<u16> {
    let mut out = Vec::new();
    gpu::wait_ready(bus, FRAME).expect("the GPU is done drawing");
    gpu::store(bus, x, y, width, height, FRAME, |pixel| out.push(pixel)).expect("the copy has words");
    out
}

#[test]
fn the_gpu_draws_the_packets_the_builders_make() {
    let (mut bus, _) = Machine::headless();
    gpu::control(&mut bus, gp1::RESET);
    gpu::send(&mut bus, &[gp0::area_top_left(0, 0), gp0::area_bottom_right(1023, 511), gp0::offset(0, 0)]);
    let (red, green, blue) = (Rgb(255, 0, 0), Rgb(0, 255, 0), Rgb(0, 0, 255));
    gpu::send(&mut bus, &gp0::fill(blue, 0, 0, 64, 64));
    assert_eq!(pixels(&mut bus, 0, 0, 3, 1), [blue.pixel(); 3]);
    assert_eq!(pixels(&mut bus, 64, 0, 1, 1), [0], "the fill ends at its width");
    // A rectangle, a triangle and a four-cornered polygon of one colour.
    gpu::send(&mut bus, &gp0::rectangle(red, Point(4, 4), 2, 2));
    assert_eq!(pixels(&mut bus, 3, 4, 4, 1), [blue.pixel(), red.pixel(), red.pixel(), blue.pixel()]);
    gpu::send(&mut bus, &gp0::triangle(green, [Point(16, 16), Point(32, 16), Point(16, 32)]));
    assert_eq!(pixels(&mut bus, 18, 18, 1, 1), [green.pixel()]);
    assert_eq!(pixels(&mut bus, 31, 31, 1, 1), [blue.pixel()], "outside the triangle's slope");
    gpu::send(&mut bus, &gp0::quad(red, [Point(40, 40), Point(48, 40), Point(40, 48), Point(48, 48)]));
    assert_eq!(pixels(&mut bus, 41, 41, 1, 1), [red.pixel()]);
    assert_eq!(pixels(&mut bus, 46, 46, 1, 1), [red.pixel()], "the second triangle of the four corners");
    // A shaded triangle is its corners' colours between them.
    gpu::send(&mut bus, &gp0::shaded_triangle([(red, Point(0, 100)), (red, Point(32, 100)), (red, Point(0, 132))]));
    assert_eq!(pixels(&mut bus, 4, 104, 1, 1), [red.pixel()]);
    gpu::send(
        &mut bus,
        &gp0::shaded_quad([(green, Point(0, 140)), (green, Point(8, 140)), (green, Point(0, 148)), (green, Point(8, 148))]),
    );
    assert_eq!(pixels(&mut bus, 6, 146, 1, 1), [green.pixel()]);
    // A line, and the offset that moves every corner.
    gpu::send(&mut bus, &[gp0::offset(100, 0)]);
    gpu::send(&mut bus, &gp0::line(green, Point(0, 60), Point(7, 60)));
    assert_eq!(pixels(&mut bus, 99, 60, 3, 1), [0, green.pixel(), green.pixel()]);
    gpu::send(&mut bus, &gp0::shaded_line((red, Point(0, 62)), (red, Point(7, 62))));
    assert_eq!(pixels(&mut bus, 103, 62, 1, 1), [red.pixel()]);
    gpu::send(&mut bus, &[gp0::offset(0, 0)]);
    // A load puts pixels in, a copy moves them, a store reads them back.
    gpu::load(&mut bus, 200, 200, 3, 2, [1, 2, 3, 4, 5, 6]);
    assert_eq!(pixels(&mut bus, 200, 200, 3, 2), [1, 2, 3, 4, 5, 6]);
    gpu::send(&mut bus, &gp0::copy((200, 200), (300, 300), 3, 2));
    assert_eq!(pixels(&mut bus, 300, 301, 3, 1), [4, 5, 6]);
    // A textured rectangle and polygon take the loaded pixels as fifteen-bit texels.
    gpu::load(&mut bus, 320, 0, 2, 2, [red.pixel(), green.pixel(), green.pixel(), red.pixel()]);
    gpu::send(&mut bus, &[gp0::draw_mode(gpu::page(5, false, 0, 2), false, true)]);
    let mut sprite = gp0::sprite(Rgb(0x80, 0x80, 0x80), Point(0, 80), gpu::Texel(0, 0), 0, 2, 2);
    sprite[0] |= u32::from(gp0::RAW) << 24;
    gpu::send(&mut bus, &sprite);
    assert_eq!(pixels(&mut bus, 0, 80, 2, 2), [red.pixel(), green.pixel(), green.pixel(), red.pixel()]);
    let page = gpu::page(5, false, 0, 2);
    let corners = [(Point(0, 90), gpu::Texel(0, 0)), (Point(8, 90), gpu::Texel(0, 0)), (Point(0, 98), gpu::Texel(0, 0))];
    let mut textured = gp0::textured_triangle(Rgb(0x80, 0x80, 0x80), corners, 0, page);
    textured[0] |= u32::from(gp0::RAW) << 24;
    gpu::send(&mut bus, &textured);
    assert_eq!(pixels(&mut bus, 2, 92, 1, 1), [red.pixel()]);
    let corners = [
        (Point(20, 90), gpu::Texel(1, 0)),
        (Point(28, 90), gpu::Texel(1, 0)),
        (Point(20, 98), gpu::Texel(1, 0)),
        (Point(28, 98), gpu::Texel(1, 0)),
    ];
    let mut textured = gp0::textured_quad(Rgb(0x80, 0x80, 0x80), corners, 0, page);
    textured[0] |= u32::from(gp0::RAW) << 24;
    gpu::send(&mut bus, &textured);
    assert_eq!(pixels(&mut bus, 26, 96, 1, 1), [green.pixel()]);
}

#[test]
fn the_dma_clears_an_ordering_table_and_sends_its_list_to_the_gpu() {
    let (mut bus, _) = Machine::headless();
    assert_eq!(bus.read32(dma::DPCR), dma::DPCR_RESET);
    gpu::control(&mut bus, gp1::RESET);
    dma::enable(&mut bus, dma::OTC);
    dma::enable(&mut bus, dma::GPU);
    assert_eq!(bus.read32(dma::DPCR), dma::DPCR_RESET | dma::enable_bit(dma::OTC) | dma::enable_bit(dma::GPU));
    // A table of eight entries from 0x100, cleared from its highest down.
    dma::clear_table(&mut bus, 0x11c, 8);
    dma::wait(&mut bus, dma::OTC, 1000).expect("the clear ends");
    assert_eq!(bus.read32(0x100), dma::LIST_END);
    assert_eq!((bus.read32(0x104), bus.read32(0x11c)), (0x100, 0x118));
    // A packet hung on the table's second entry: a fill.
    let fill = gp0::fill(Rgb(0, 255, 0), 0, 0, 16, 16);
    let next = bus_word(&mut bus, 0x104);
    bus.write32(0x200, dma::node(next, fill.len() as u8));
    for (at, word) in (0x204..).step_by(4).zip(fill) {
        bus.write32(at, word);
    }
    bus.write32(0x104, dma::node(0x200, 0));
    gpu::control(&mut bus, gp1::dma_direction(gp1::DMA_TO_GPU));
    bus.write32(dma::DICR, dma::Interrupt::MASTER_ENABLE.0 | dma::interrupt_enable(dma::GPU));
    dma::send_list(&mut bus, 0x11c);
    assert!(dma::busy(&mut bus, dma::GPU));
    dma::wait(&mut bus, dma::GPU, 10_000).expect("the list ends");
    assert_eq!(pixels(&mut bus, 0, 0, 1, 1), [Rgb(0, 255, 0).pixel()]);
    // The channel's end raised the DMA's interrupt through its flag.
    let flags = bus.read32(dma::DICR);
    assert_ne!(flags & dma::interrupt_flag(dma::GPU), 0);
    assert_ne!(flags & dma::Interrupt::MASTER_FLAG.0, 0);
    assert!(irq::raised(&mut bus).contains(Interrupts::DMA));
    dma::acknowledge(&mut bus, dma::GPU);
    assert_eq!(bus.read32(dma::DICR), dma::Interrupt::MASTER_ENABLE.0 | dma::interrupt_enable(dma::GPU));
}

fn bus_word(bus: &mut Machine, at: u32) -> u32 {
    bus.read32(at)
}

#[test]
fn the_sound_unit_plays_the_blocks_written_to_its_memory() {
    let (mut bus, capture) = Machine::headless();
    spu::set_control(&mut bus, spu::Control::ENABLE | spu::Control::UNMUTE, 8).unwrap();
    assert_eq!(spu::status(&mut bus).0 & spu::Status::MODE.0, 0);
    bus.write16(spu::MAIN_VOLUME, spu::VOLUME_MAX);
    bus.write16(spu::MAIN_VOLUME + 2, spu::VOLUME_MAX);
    // Three blocks of a steady level; the last is marked the end with no repeat, which stops the voice.
    let mut history = spu::History::default();
    let mut sound = Vec::new();
    for flags in [spu::LOOP_START, 0, spu::LOOP_END] {
        sound.extend_from_slice(&spu::encode(&[8000; spu::BLOCK_SAMPLES], flags, &mut history));
    }
    spu::write(&mut bus, 0x2000, &sound, 8).unwrap();
    assert_eq!(spu::control(&mut bus), spu::Control::ENABLE | spu::Control::UNMUTE);
    spu::set_voice(&mut bus, 3, 0x2000, spu::PITCH_UNITY, spu::VOLUME_MAX, 0);
    spu::key_on(&mut bus, 1 << 3);
    // Two frames on the voice has played the two blocks before the end and stopped at it.
    bus.pass(2 * map::Video::NTSC.frame_cycles());
    assert_eq!(spu::ended(&mut bus), 1 << 3);
    assert_eq!(bus.read16(spu::voice(3, spu::voice::REPEAT)), spu::address(0x2000), "the first block set the loop's start");
    assert_eq!(bus.read16(spu::voice(3, spu::voice::ENVELOPE)), 0);
    let kept = capture.lock();
    let loud = kept.samples.iter().filter(|sample| (7800..=8300).contains(&sample[0])).count();
    assert!((50..=56).contains(&loud), "{loud} samples came out at the level that went in");
    assert!(kept.samples.iter().all(|sample| sample[1] == 0), "the right volume is zero");
    assert_eq!(kept.rate, spu::RATE);
}

#[test]
fn a_block_decodes_here_as_the_machine_decodes_it() {
    let mut history = spu::History::default();
    let mut theirs = ra_asm_platform::adpcm::History::default();
    for block in 0..16i32 {
        let samples: [i16; spu::BLOCK_SAMPLES] = core::array::from_fn(|i| {
            let phase = (block * 28 + i as i32) % 50;
            ((if phase < 25 { phase } else { 50 - phase } - 12) * 1500) as i16
        });
        let encoded = spu::encode(&samples, 0, &mut history);
        let (decoded, _) = ra_asm_platform::adpcm::decode(&encoded, &mut theirs);
        assert_eq!((history.0, history.1), (theirs.0, theirs.1), "the encoder keeps the history a voice has");
        for (wanted, got) in samples.iter().zip(decoded) {
            assert!((i32::from(*wanted) - i32::from(got)).abs() <= 2048, "{wanted} came back {got}");
        }
    }
    assert_eq!(
        (spu::LOOP_END, spu::LOOP_REPEAT, spu::LOOP_START),
        (ra_asm_platform::adpcm::LOOP_END, ra_asm_platform::adpcm::LOOP_REPEAT, ra_asm_platform::adpcm::LOOP_START)
    );
}

#[test]
fn a_pad_answers_a_poll_through_the_controller_port() {
    let held = host_pad::State { buttons: host_pad::UP | host_pad::CROSS | host_pad::L3, ..host_pad::State::default() };
    let capture = Capture::new().press(0, 0, held);
    let mut bus = Machine::new(Host::headless(&capture));
    sio::reset(&mut bus);
    assert_eq!(bus.read16(sio::JOY.mode()), sio::JOY_MODE.0);
    let report = sio::poll(&mut bus, 0, sio::Patience::USUAL).unwrap();
    assert_eq!(report.identifier, sio::pad::DIGITAL);
    assert_eq!(report.buttons, sio::pad::button::UP | sio::pad::button::CROSS, "a digital pad has no stick buttons");
    assert!(irq::raised(&mut bus).contains(Interrupts::CONTROLLER), "each acknowledge asked for the interrupt");
    assert_eq!(sio::poll(&mut bus, 1, sio::Patience::USUAL), Err(sio::Failure::Absent));
    // The names of the buttons are the host's.
    let names = sio::pad::button::SELECT | sio::pad::button::START | sio::pad::button::TRIANGLE | sio::pad::button::SQUARE;
    assert_eq!(names, host_pad::SELECT | host_pad::START | host_pad::TRIANGLE | host_pad::SQUARE);
    assert_eq!(
        (sio::pad::DIGITAL, sio::pad::ANALOG, sio::pad::CONFIGURATION),
        (host_pad::DIGITAL, host_pad::ANALOG, host_pad::CONFIGURATION)
    );
}

/// A file of the host's that is a vector.
struct Kept(Vec<u8>, usize);

impl HostFile for Kept {
    fn read(&mut self, buf: &mut [u8]) -> usize {
        let count = buf.len().min(self.0.len().saturating_sub(self.1));
        buf[..count].copy_from_slice(&self.0[self.1..self.1 + count]);
        self.1 += count;
        count
    }

    fn write(&mut self, bytes: &[u8]) -> usize {
        let end = self.1 + bytes.len();
        if self.0.len() < end {
            self.0.resize(end, 0);
        }
        self.0[self.1..end].copy_from_slice(bytes);
        self.1 = end;
        bytes.len()
    }

    fn seek(&mut self, offset: u64) -> Option<u64> {
        self.1 = usize::try_from(offset).ok()?;
        Some(offset)
    }

    fn len(&mut self) -> u64 {
        self.0.len() as u64
    }
}

/// A host's storage made for a test: a disc of these sectors, and a new memory card in the
/// first slot.
struct Made {
    disc: Vec<u8>,
}

impl Storage for Made {
    fn open(&mut self, name: &str, _write: bool) -> Option<Box<dyn HostFile>> {
        name.starts_with("mc0:").then(|| Box::new(Kept(Vec::new(), 0)) as Box<dyn HostFile>)
    }

    fn sector(&mut self, lba: u32) -> Option<Vec<u8>> {
        let at = lba as usize * iso::SECTOR;
        self.disc.get(at..at + iso::SECTOR).map(<[u8]>::to_vec)
    }
}

fn with_storage(disc: Vec<u8>) -> (Machine, Capture) {
    let capture = Capture::new();
    let host = Host { storage: Box::new(Made { disc }), ..Host::headless(&capture) };
    (Machine::new(host), capture)
}

#[test]
fn a_memory_card_s_sectors_are_read_and_written() {
    let (mut bus, _) = with_storage(Vec::new());
    sio::reset(&mut bus);
    let mut sector = [0; sio::card::SECTOR];
    // A new card is formatted, and says nothing was written to it yet.
    let flag = sio::read_card(&mut bus, 0, 0, &mut sector, sio::Patience::USUAL).unwrap();
    assert_eq!(flag & sio::card::FLAG_FRESH, sio::card::FLAG_FRESH);
    assert_eq!(&sector[..2], b"MC");
    let written: [u8; sio::card::SECTOR] = core::array::from_fn(|i| i as u8 ^ 0x5a);
    sio::write_card(&mut bus, 0, 0x40, &written, sio::Patience::USUAL).unwrap();
    let flag = sio::read_card(&mut bus, 0, 0x40, &mut sector, sio::Patience::USUAL).unwrap();
    assert_eq!((flag & sio::card::FLAG_FRESH, sector), (0, written));
    assert_eq!(sio::read_card(&mut bus, 0, sio::card::SECTORS, &mut sector, sio::Patience::USUAL), Err(sio::Failure::Sector));
    assert_eq!(sio::write_card(&mut bus, 0, sio::card::SECTORS, &written, sio::Patience::USUAL), Err(sio::Failure::Sector));
    assert_eq!(sio::read_card(&mut bus, 1, 0, &mut sector, sio::Patience::USUAL), Err(sio::Failure::Absent));
    assert_eq!(usize::from(sio::card::SECTORS), ra_asm_platform::psx::card::SECTORS);
    assert_eq!(sio::card::SECTOR, ra_asm_platform::psx::card::SECTOR);
}

/// A directory record of `name`.
fn entry(name: &[u8], lba: u32, size: u32, directory: bool) -> Vec<u8> {
    let length = (33 + name.len() + 1) & !1;
    let mut bytes = vec![0u8; length];
    bytes[0] = length as u8;
    bytes[2..6].copy_from_slice(&lba.to_le_bytes());
    bytes[10..14].copy_from_slice(&size.to_le_bytes());
    bytes[25] = if directory { 2 } else { 0 };
    bytes[32] = name.len() as u8;
    bytes[33..33 + name.len()].copy_from_slice(name);
    bytes
}

/// The byte at `at` of the disc's first file.
fn hello(at: usize) -> u8 {
    (at % 251) as u8
}

const HELLO_SIZE: usize = 5000;

/// A small data disc: `HELLO.TXT` of 5000 bytes and the directory `DATA` with `DEEP.BIN` in it.
/// The root directory is two sectors, the second holding its last record.
fn disc() -> Vec<u8> {
    let mut disc = vec![0u8; 48 * iso::SECTOR];
    let mut put = |lba: usize, offset: usize, bytes: &[u8]| {
        let at = lba * iso::SECTOR + offset;
        disc[at..at + bytes.len()].copy_from_slice(bytes);
    };
    put(16, 0, &[1]);
    put(16, 1, b"CD001");
    put(16, 156, &entry(&[0], 20, 2 * iso::SECTOR as u32, true));
    let mut offset = 0;
    for record in [entry(&[0], 20, 4096, true), entry(&[1], 20, 4096, true), entry(b"HELLO.TXT;1", 30, HELLO_SIZE as u32, false)] {
        put(20, offset, &record);
        offset += record.len();
    }
    put(21, 0, &entry(b"DATA", 22, iso::SECTOR as u32, true));
    let mut offset = 0;
    for record in [entry(&[0], 22, 2048, true), entry(&[1], 20, 4096, true), entry(b"DEEP.BIN;1", 40, 10, false)] {
        put(22, offset, &record);
        offset += record.len();
    }
    let contents: Vec<u8> = (0..HELLO_SIZE).map(hello).collect();
    put(30, 0, &contents);
    put(40, 0, b"0123456789");
    disc
}

#[test]
fn the_drive_answers_commands_and_reads_sectors() {
    let (mut bus, _) = with_storage(disc());
    cdrom::init(&mut bus, DRIVE).unwrap();
    let stat = cdrom::ask(&mut bus, cdrom::command::GETSTAT, &[], DRIVE).unwrap();
    assert_eq!((stat.interrupt, stat.bytes()), (cdrom::interrupt::ACKNOWLEDGE, &[cdrom::stat::MOTOR][..]));
    let version = cdrom::ask(&mut bus, cdrom::command::TEST, &[0x20], DRIVE).unwrap();
    assert_eq!(version.bytes().len(), 4);
    cdrom::ask(&mut bus, cdrom::command::SETMODE, &[cdrom::mode::DOUBLE_SPEED | cdrom::mode::XA], DRIVE).unwrap();
    let mode = cdrom::ask(&mut bus, cdrom::command::GETPARAM, &[], DRIVE).unwrap();
    assert_eq!(mode.bytes()[1], cdrom::mode::DOUBLE_SPEED | cdrom::mode::XA);
    assert_eq!(
        cdrom::ask(&mut bus, 0x60, &[], DRIVE),
        Err(cdrom::Failure::Refused(cdrom::stat::MOTOR | cdrom::stat::ERROR, cdrom::error::COMMAND))
    );
    let tracks = cdrom::ask(&mut bus, cdrom::command::GETTN, &[], DRIVE).unwrap();
    assert_eq!(tracks.bytes()[1..], [1, 1]);
    let status = cdrom::status(&mut bus);
    assert!(
        status.contains(cdrom::Status::PARAMETERS_EMPTY) && !status.intersects(cdrom::Status::RESPONSE_READY | cdrom::Status::DATA_READY)
    );
    // Two sectors in one read: the volume descriptor is the first's start.
    let mut sectors = vec![0u8; 2 * cdrom::SECTOR];
    cdrom::read(&mut bus, iso::VOLUME_SECTOR, &mut sectors, DRIVE).unwrap();
    assert_eq!(&sectors[1..6], b"CD001");
    assert_eq!(iso::root(&sectors), Some(iso::Record { lba: 20, size: 4096, directory: true }));
    let mut file = vec![0u8; cdrom::SECTOR];
    cdrom::read(&mut bus, 31, &mut file, DRIVE).unwrap();
    assert!(file.iter().enumerate().all(|(i, &byte)| byte == hello(cdrom::SECTOR + i)));
    // The drive is paused after a read.
    let stat = cdrom::ask(&mut bus, cdrom::command::GETSTAT, &[], DRIVE).unwrap();
    assert_eq!(stat.bytes()[0] & (cdrom::stat::READING | cdrom::stat::MOTOR), cdrom::stat::MOTOR);
}

#[test]
fn a_drive_without_a_disc_refuses_a_read() {
    let (mut bus, _) = Machine::headless();
    cdrom::init(&mut bus, DRIVE).unwrap();
    let stat = cdrom::ask(&mut bus, cdrom::command::GETSTAT, &[], DRIVE).unwrap();
    assert_ne!(stat.bytes()[0] & cdrom::stat::OPEN, 0);
    let mut sector = vec![0u8; cdrom::SECTOR];
    assert!(matches!(cdrom::read(&mut bus, 16, &mut sector, DRIVE), Err(cdrom::Failure::Refused(_, cdrom::error::NOT_READY))));
}

#[test]
fn the_decoder_takes_a_command_and_says_so_in_its_status() {
    let (mut bus, _) = Machine::headless();
    mdec::reset(&mut bus, mdec::Control::ENABLE_IN_REQUEST | mdec::Control::ENABLE_OUT_REQUEST);
    let status = mdec::status(&mut bus);
    assert!(status.contains(mdec::Status::OUT_EMPTY) && !status.contains(mdec::Status::BUSY));
    mdec::send(&mut bus, &[mdec::decode(mdec::Depth::Color15, true, true, 4)]);
    let status = mdec::status(&mut bus);
    assert!(status.contains(mdec::Status::BUSY | mdec::Status::IN_REQUEST | mdec::Status::SIGNED | mdec::Status::SET_MASK));
    assert_eq!(status.0 & mdec::Status::DEPTH.0, (mdec::Depth::Color15 as u32) << 25);
    assert_eq!(status.0 & mdec::Status::REMAINING.0, 3);
    mdec::reset(&mut bus, mdec::Control::NONE);
    assert!(!mdec::status(&mut bus).contains(mdec::Status::BUSY));
    // A quantization table is taken whole and ends its command.
    mdec::send(&mut bus, &[mdec::quantization(true)]);
    for _ in 0..mdec::quantization_words(true) {
        assert!(mdec::status(&mut bus).contains(mdec::Status::BUSY));
        mdec::send(&mut bus, &[0x0202_0202]);
    }
    assert!(!mdec::status(&mut bus).contains(mdec::Status::BUSY));
}

#[test]
fn the_map_is_the_machine_s() {
    let (bus, _) = Machine::headless();
    let blocks = bus.console.blocks();
    let start = |name: &str| blocks.iter().find(|block| block.name == name).map(|block| block.start as u32);
    assert_eq!(start("joy"), Some(map::JOY));
    assert_eq!(start("sio"), Some(map::SIO));
    assert_eq!(start("irq"), Some(map::IRQ));
    assert_eq!(start("dma"), Some(map::DMA));
    assert_eq!(start("timer"), Some(map::TIMERS));
    assert_eq!(start("cdrom"), Some(map::CDROM));
    assert_eq!(start("gpu"), Some(map::GPU));
    assert_eq!(start("mdec"), Some(map::MDEC));
    assert_eq!(start("spu"), Some(map::SPU));
    assert_eq!(start("exp2"), Some(map::EXPANSION2));
    assert_eq!(ra_asm_platform::psx::PORTS as u32, map::PORTS);
    assert_eq!(ra_asm_platform::psx::CACHE_CONTROL as u32, map::CACHE_CONTROL);
    assert_eq!(ra_asm_platform::psx::EXPANSION3 as u32, map::EXPANSION3);
    assert_eq!(ra_asm_platform::psx::CLOCK as u32, map::CLOCK);
    assert_eq!(u64::from(map::kseg0(map::RAM)), RAM);
    assert_eq!(bus.console.fold(u64::from(map::kseg1(map::GPU))), Some(u64::from(map::GPU)));
    assert_eq!(bus.console.fold(u64::from(map::kseg0(map::SCRATCHPAD))), None, "the scratchpad is memory");
    assert_eq!(bus.console.stacks().map(|stacks| stacks.program as u32), Some(map::PROGRAM_STACK));
    let lines = ra_asm_platform::psx::irq::VBLANK
        | ra_asm_platform::psx::irq::GPU
        | ra_asm_platform::psx::irq::CDROM
        | ra_asm_platform::psx::irq::DMA
        | ra_asm_platform::psx::irq::TIMER0
        | ra_asm_platform::psx::irq::CONTROLLER
        | ra_asm_platform::psx::irq::SPU;
    let ours = Interrupts::VBLANK
        | Interrupts::GPU
        | Interrupts::CDROM
        | Interrupts::DMA
        | Interrupts::TIMER0
        | Interrupts::CONTROLLER
        | Interrupts::SPU;
    assert_eq!(lines, ours.0);
    assert_eq!(
        (gpu::VRAM_WIDTH as usize, gpu::VRAM_HEIGHT as usize),
        (ra_asm_platform::psx::gpu::VRAM_WIDTH, ra_asm_platform::psx::gpu::VRAM_HEIGHT)
    );
    assert_eq!(spu::RATE, ra_asm_platform::psx::spu::RATE);
}

/// The BIOS's functions as the repository's lift names them: the table, the number and the name
/// of each line of its list.
fn lifted() -> Vec<(u8, u8, String)> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../ra-asm-lift/src/raise/prototypes.rs");
    let text = fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    let mut functions = Vec::new();
    for line in text.lines().map(str::trim) {
        let Some(rest) = ["(0xa0, ", "(0xb0, ", "(0xc0, "].iter().find_map(|table| line.strip_prefix(table)) else { continue };
        let table = u8::from_str_radix(&line[3..5], 16).unwrap();
        let (number, rest) = rest.split_once(", ").expect("a number, then a name");
        let number = u8::from_str_radix(number.trim_start_matches("0x"), 16).unwrap();
        let name = rest.split(',').next().unwrap().trim();
        // The one name the lift keeps in a constant.
        let name = if name == "PSX_SETJMP" { "setjmp" } else { name.trim_matches('"') };
        functions.push((table, number, name.to_string()));
    }
    functions
}

#[test]
fn the_bios_tables_are_the_lift_s() {
    let lifted = lifted();
    assert!(lifted.len() > 100, "the lift's list was found");
    for (table, number, name) in &lifted {
        let ours = [bios::Table::A0, bios::Table::B0, bios::Table::C0].into_iter().find(|ours| ours.vector() == u32::from(*table)).unwrap();
        assert_eq!(ours.name(*number), Some(name.as_str()), "{table:#x}:{number:#x}");
    }
    assert_eq!(lifted.len(), bios::A0.len() + bios::B0.len() + bios::C0.len(), "and no function here is one the lift has not");
}

// The console trait, over the machine.

const HEAP: Region = Region { base: 0x8010_0000, len: 0x10_0000 };

fn config(pixels: &mut [u8], system: System, width: u32, height: u32, format: PixelFormat) -> Config<'_> {
    Config { system, heap: HEAP, pixels, width, height, format, polls: Polls::USUAL }
}

#[test]
fn the_console_counts_frames_and_time_with_the_machine() {
    let (bus, capture) = Machine::headless();
    let mut pixels = vec![0u8; 320 * 240 * 2];
    let psx = Psx::new(bus, config(&mut pixels, System::Ntsc, 320, 240, PixelFormat::RGB565)).unwrap();
    let info = psx.info();
    assert!(info.has(caps::CLOCK | caps::VBLANK | caps::FRAME | caps::LOG), "the machine has the debug ports");
    assert_eq!(psx.frame_count(), Ok(0));
    let shown = capture.lock().frames;
    for frame in 1..=5 {
        psx.frame_wait_vblank().unwrap();
        assert_eq!(psx.frame_count(), Ok(frame));
        assert_eq!(capture.lock().frames, shown + frame);
    }
    let us = psx.clock_us().unwrap();
    let five = 5 * map::Video::NTSC.frame_cycles() * 1_000_000 / u64::from(map::CLOCK);
    assert!((five..five + 200).contains(&us), "five frames are {five} microseconds, the clock says {us}");
    assert!(psx.clock_us().unwrap() >= us);
    psx.log(ra_asm_sdk::LogLevel::Info, "five frames").unwrap();
    assert_eq!(capture.lock().console, b"five frames\n");
    assert_eq!(psx.heap(), Ok(HEAP));
    // Nothing is let through to the processor.
    let bus = psx.into_bus();
    assert!(!bus.console.interrupt());
}

#[test]
fn a_frame_drawn_is_the_picture_the_machine_shows() {
    let (bus, capture) = Machine::headless();
    let mut pixels = vec![0u8; 640 * 480 * 2];
    let psx = Psx::new(bus, config(&mut pixels, System::Ntsc, 320, 240, PixelFormat::RGB565)).unwrap();
    psx.frame_wait_vblank().unwrap();
    {
        let kept = capture.lock();
        assert_eq!((kept.last.width, kept.last.height), (320, 240));
        assert!(kept.last.pixels.iter().all(|&pixel| pixel == 0), "the frame starts black");
    }
    let paint = |format: PixelFormat, width: usize, first: u16, rest: u16| {
        psx.frame_draw(&mut |pixels| {
            for (at, pixel) in pixels.as_chunks_mut::<2>().0.iter_mut().enumerate() {
                let value = if at % width == 0 { first } else { rest };
                pixel.copy_from_slice(&value.to_le_bytes());
            }
            assert_eq!(pixels.len(), psx_bytes(format, width));
        })
        .unwrap();
        psx.frame_present().unwrap();
        psx.frame_wait_vblank().unwrap();
        psx.frame_wait_vblank().unwrap();
    };
    // Red down the left edge, green elsewhere, in each format and through both buffers.
    for (format, red, green) in [
        (PixelFormat::RGB565, 0xf800, 0x07e0),
        (PixelFormat::RGBA5551, 0xf801, 0x07c1),
        (PixelFormat::ARGB1555, 0xfc00, 0x83e0),
        (PixelFormat::RGB565, 0xf800, 0x07e0),
    ] {
        psx.frame_set_mode(320, 240, format).unwrap();
        paint(format, 320, red, green);
        let kept = capture.lock();
        assert_eq!((kept.last.width, kept.last.height), (320, 240));
        assert_eq!(kept.last.pixels[..3], [0x00ff_0000, 0x0000_ff00, 0x0000_ff00], "{format:?}");
        assert_eq!(kept.last.pixels[320 * 239..320 * 239 + 2], [0x00ff_0000, 0x0000_ff00]);
        assert!(kept.last.pixels.chunks(320).all(|row| row[0] == 0x00ff_0000 && row[1..].iter().all(|&pixel| pixel == 0x0000_ff00)));
    }
    // An interlaced frame, which is loaded where it is shown.
    let info = psx.frame_set_mode(640, 480, PixelFormat::ARGB1555).unwrap();
    assert_eq!((info.stride, info.refresh_mhz), (1280, 59_282));
    paint(PixelFormat::ARGB1555, 640, 0x001f, 0x7fff);
    let kept = capture.lock();
    assert_eq!((kept.last.width, kept.last.height), (640, 480));
    assert!(kept.last.pixels.chunks(640).all(|row| row[0] == 0x0000_00ff && row[1..].iter().all(|&pixel| pixel == 0x00ff_ffff)));
}

fn psx_bytes(format: PixelFormat, width: usize) -> usize {
    let height = if width == 640 { 480 } else { 240 };
    width * height * format.bytes().unwrap() as usize
}

#[test]
fn a_european_console_shows_256_lines_at_its_own_rate() {
    let (bus, capture) = Machine::headless();
    let mut pixels = vec![0u8; 512 * 256 * 2];
    let ntsc_height = Psx::new(Machine::headless().0, config(&mut pixels, System::Pal, 320, 240, PixelFormat::RGB565)).err();
    assert_eq!(ntsc_height, Some(Error::Unsupported));
    let psx = Psx::new(bus, config(&mut pixels, System::Pal, 512, 256, PixelFormat::RGB565)).unwrap();
    assert_eq!(psx.frame_info().unwrap().refresh_mhz, 49_764);
    for frame in 1..=3 {
        psx.frame_wait_vblank().unwrap();
        assert_eq!(psx.frame_count(), Ok(frame));
    }
    let kept = capture.lock();
    assert_eq!((kept.last.width, kept.last.height), (512, 256));
}

#[test]
fn the_console_reads_the_pads_in_both_ports() {
    let first =
        host_pad::State { buttons: host_pad::LEFT | host_pad::SQUARE | host_pad::START | host_pad::R2, ..host_pad::State::default() };
    // The second pad has its mode button held, which turns its sticks on.
    let second = host_pad::State { buttons: host_pad::TRIANGLE | host_pad::R3, sticks: [0xff, 0x80, 0x00, 0x40], mode: true };
    let capture = Capture::new().press(0, 0, first).press(0, 1, second);
    let mut pixels = vec![0u8; 320 * 240 * 2];
    let psx = Psx::new(Machine::new(Host::headless(&capture)), config(&mut pixels, System::Ntsc, 320, 240, PixelFormat::RGB565)).unwrap();
    let state = psx.pad_read(0).unwrap();
    assert_eq!(state.buttons, button::LEFT | button::WEST | button::START | button::R2);
    assert_eq!((state.lx, state.ly, state.rx, state.ry), (0, 0, 0, 0));
    assert_eq!(psx.pad_info(0).unwrap().axes, 0);
    let state = psx.pad_read(1).unwrap();
    assert_eq!(state.buttons, button::NORTH | button::R3);
    assert_eq!((state.rx, state.ry, state.lx, state.ly), (32_512, 0, -32_768, -16_384));
    let info = psx.pad_info(1).unwrap();
    assert_eq!(info.axes, axis::LEFT_STICK | axis::RIGHT_STICK);
    assert_eq!(psx.pad_read(2), Err(Error::NotFound));
    assert_eq!(
        psx.with_bus(|bus| irq::raised(bus).contains(Interrupts::CONTROLLER)),
        Ok(false),
        "the port's interrupt is lowered after a poll"
    );
}

#[test]
fn an_empty_port_is_not_connected() {
    let (bus, _) = Machine::headless();
    let mut pixels = vec![0u8; 320 * 240 * 2];
    let psx = Psx::new(bus, config(&mut pixels, System::Ntsc, 320, 240, PixelFormat::RGB565)).unwrap();
    assert!(psx.pad_read(0).is_ok(), "the headless host has a pad in its first port");
    assert_eq!(psx.pad_read(1), Err(Error::NotConnected));
}

/// The loudest sample of each side.
fn peaks(samples: &[[i16; 2]]) -> (i32, i32) {
    samples.iter().fold((0, 0), |(left, right), sample| (left.max(i32::from(sample[0]).abs()), right.max(i32::from(sample[1]).abs())))
}

#[test]
fn pushed_sound_is_what_the_machine_plays() {
    let (bus, capture) = Machine::headless();
    let mut pixels = vec![0u8; 320 * 240 * 2];
    let psx = Psx::new(bus, config(&mut pixels, System::Ntsc, 320, 240, PixelFormat::RGB565)).unwrap();
    let format = psx.sound_open(44_100, 2).unwrap();
    assert_eq!((format.rate, format.channels), (44_100, 2));
    // A triangle wave of 100 samples a period on the left, a quarter as loud on the right.
    let wave = |at: usize| {
        let phase = (at % 100) as i32;
        ((if phase < 50 { phase } else { 100 - phase }) - 25) * 400
    };
    let mut at = 0;
    let mut frame = |psx: &Psx<'_, Machine>| {
        // What plays in a frame, and a little more, so the ring never runs dry.
        let samples: Vec<i16> = (at..at + 760).flat_map(|at| [wave(at) as i16, (wave(at) / 4) as i16]).collect();
        let taken = psx.sound_push(&samples).unwrap();
        assert_eq!(taken, samples.len());
        at += 760;
        psx.frame_wait_vblank().unwrap();
    };
    for _ in 0..12 {
        frame(&psx);
    }
    let queued = psx.sound_queued().unwrap();
    assert!((2 * 100..2 * 2400).contains(&queued), "what was pushed past what played waits: {queued}");
    {
        let mut kept = capture.lock();
        let heard = &kept.samples[kept.samples.len() - 4000..];
        let (left, right) = peaks(heard);
        assert!((8500..=10_500).contains(&left), "the left side peaks at {left}");
        assert!((2000..=2700).contains(&right), "the right side peaks at {right}");
        // The wave goes through zero twice a period: a ring played in order has about that many.
        let crossings = heard.windows(2).filter(|pair| (pair[0][0] < 0) != (pair[1][0] < 0)).count();
        assert!((70..=90).contains(&crossings), "4000 samples of the wave cross zero {crossings} times");
        kept.samples.clear();
    }
    // With nothing pushed the ring runs dry, and the voices are silent on their last block.
    for _ in 0..4 {
        psx.frame_wait_vblank().unwrap();
    }
    assert!(psx.sound_queued().unwrap() < 2 * 28);
    {
        let mut kept = capture.lock();
        let tail = &kept.samples[kept.samples.len() - 700..];
        assert_eq!(peaks(tail), (0, 0), "a dry ring is silent");
        kept.samples.clear();
    }
    // The next push starts them again.
    for _ in 0..4 {
        frame(&psx);
    }
    let (left, _) = peaks(&capture.lock().samples);
    assert!(left > 8500, "the sound came back, peaking at {left}");
    psx.sound_close().unwrap();
    capture.lock().samples.clear();
    psx.frame_wait_vblank().unwrap();
    psx.frame_wait_vblank().unwrap();
    let kept = capture.lock();
    assert_eq!(peaks(&kept.samples[kept.samples.len() - 700..]), (0, 0), "a closed stream is silent");
}

#[test]
fn a_slower_stream_of_one_channel_plays_on_both_sides_and_round_the_ring() {
    let (bus, capture) = Machine::headless();
    let mut pixels = vec![0u8; 320 * 240 * 2];
    let psx = Psx::new(bus, config(&mut pixels, System::Ntsc, 320, 240, PixelFormat::RGB565)).unwrap();
    let format = psx.sound_open(22_050, 1).unwrap();
    assert_eq!((format.rate, format.channels, format.capacity), (22_050, 1, 510 * 28));
    // More than the ring holds goes through it, so its end is passed and it starts over.
    let mut pushed = 0;
    let mut frames = 0;
    while pushed < 2 * format.capacity as usize {
        let samples = vec![6000i16; 400];
        pushed += psx.sound_push(&samples).unwrap();
        psx.frame_wait_vblank().unwrap();
        frames += 1;
        assert!(frames < 400, "the ring takes what plays");
        if frames == 20 {
            capture.lock().samples.clear();
        }
    }
    let kept = capture.lock();
    let steady = kept.samples.iter().filter(|sample| (5000..=6300).contains(&sample[0]) && sample[0] == sample[1]).count();
    assert!(steady * 100 >= kept.samples.len() * 99, "{steady} of {} samples are the level pushed, on both sides", kept.samples.len());
}

#[test]
fn the_console_finds_reads_and_lists_the_disc_s_files() {
    let (bus, _) = with_storage(disc());
    let mut pixels = vec![0u8; 320 * 240 * 2];
    let psx = Psx::new(bus, config(&mut pixels, System::Ntsc, 320, 240, PixelFormat::RGB565)).unwrap();
    let drive = psx.device(0).unwrap();
    assert_eq!((drive.name(), drive.kind), ("cdrom", DeviceKind::DISC));
    assert_eq!(drive.flags, device::PRESENT | device::READ_ONLY | device::REMOVABLE);
    assert_eq!(psx.device(1), Err(Error::NotFound));

    let file = psx.file_open("cdrom:/hello.txt", open::READ).unwrap();
    assert_eq!(psx.file_size(file), Ok(HELLO_SIZE as u64));
    // A few bytes, then across a sector's end, then whole sectors and the last part in one read.
    let mut few = [0u8; 100];
    assert_eq!(psx.file_read(file, &mut few), Ok(100));
    assert!(few.iter().enumerate().all(|(i, &byte)| byte == hello(i)));
    assert_eq!(psx.file_seek(file, 2000, Whence::Start), Ok(2000));
    assert_eq!(psx.file_read(file, &mut few), Ok(100));
    assert!(few.iter().enumerate().all(|(i, &byte)| byte == hello(2000 + i)));
    assert_eq!(psx.file_seek(file, 0, Whence::Start), Ok(0));
    let mut whole = vec![0u8; HELLO_SIZE + 500];
    assert_eq!(psx.file_read(file, &mut whole), Ok(HELLO_SIZE));
    assert!(whole[..HELLO_SIZE].iter().enumerate().all(|(i, &byte)| byte == hello(i)));
    assert_eq!(psx.file_read(file, &mut whole), Ok(0), "the end");
    assert_eq!(psx.file_seek(file, -10, Whence::End), Ok(HELLO_SIZE as u64 - 10));
    assert_eq!(psx.file_seek(file, 4, Whence::Current), Ok(HELLO_SIZE as u64 - 6));
    assert_eq!(psx.file_read(file, &mut few), Ok(6));
    assert_eq!(psx.file_seek(file, -1, Whence::Start), Err(Error::InvalidArgument));
    assert_eq!(psx.file_write(file, &[0]), Err(Error::ReadOnly));
    assert_eq!(psx.file_close(file), Ok(()));
    assert_eq!(psx.file_read(file, &mut few), Err(Error::BadHandle));

    let deep = psx.file_open("cdrom:/DATA/DEEP.BIN", open::READ).unwrap();
    let mut ten = [0u8; 32];
    assert_eq!(psx.file_read(deep, &mut ten), Ok(10));
    assert_eq!(&ten[..10], b"0123456789");
    assert_eq!(psx.file_open("cdrom:/DATA/NONE.BIN", open::READ), Err(Error::NotFound));
    assert_eq!(psx.file_open("cdrom:/HELLO.TXT/X", open::READ), Err(Error::NotFound));
    assert_eq!(psx.file_open("cdrom:/DATA", open::READ), Err(Error::NotFound), "a directory is no file");
    assert_eq!(psx.file_remove("cdrom:/HELLO.TXT"), Err(Error::ReadOnly));
    assert_eq!(psx.file_open("cdrom:/HELLO.TXT", open::READ | open::CREATE), Err(Error::ReadOnly));

    // The root's records are in two sectors.
    let root = psx.dir_open("cdrom:/").unwrap();
    let mut listed = Vec::new();
    while let Some(entry) = psx.dir_read(root).unwrap() {
        listed.push((entry.name().to_string(), entry.size, entry.is_directory()));
    }
    assert_eq!(listed, [("HELLO.TXT".to_string(), HELLO_SIZE as u64, false), ("DATA".to_string(), 0, true)]);
    assert_eq!(psx.dir_read(root), Ok(None));
    assert_eq!(psx.dir_close(root), Ok(()));
    assert_eq!(psx.dir_read(root), Err(Error::BadHandle));
    let data = psx.dir_open("cdrom:/data").unwrap();
    assert_eq!(psx.dir_read(data).unwrap().map(|entry| entry.name().to_string()), Some("DEEP.BIN".to_string()));
    assert_eq!(psx.dir_open("cdrom:/HELLO.TXT"), Err(Error::NotFound));
    // Every handle there is can be open, and no more.
    let files: Vec<_> = (0..8).map(|_| psx.file_open("cdrom:/HELLO.TXT", open::READ)).collect();
    assert!(files.iter().skip(1).take(6).all(Result::is_ok));
    assert_eq!(files[7], Err(Error::NoMemory), "DEEP.BIN is still open");
}

#[test]
fn a_console_without_a_disc_says_so() {
    let (bus, _) = Machine::headless();
    let mut pixels = vec![0u8; 320 * 240 * 2];
    let psx = Psx::new(bus, config(&mut pixels, System::Ntsc, 320, 240, PixelFormat::RGB565)).unwrap();
    assert_eq!(psx.device(0).unwrap().flags, device::READ_ONLY | device::REMOVABLE);
    assert_eq!(psx.file_open("cdrom:/HELLO.TXT", open::READ), Err(Error::NotConnected));
    assert_eq!(psx.dir_open("cdrom:/"), Err(Error::NotConnected));
}
