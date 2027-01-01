//! The whole console, run from its firmware's own start-up program: the processor, its memories, the
//! flash with the firmware's files on it, and the devices behind the registers. A user program's
//! console is [`super::Psp`], which answers the kernel's calls itself; here the kernel is the one
//! that answers.
//!
//! The first two stages of a cold start are in the processor's ROM and in the flash's boot blocks,
//! encrypted for the console they are in. This starts one stage later, where a restart of the
//! kernel does too: at `reboot.bin`, which finds the start-up list on the flash, reads the
//! modules it names and enters the first.

use std::collections::BTreeMap;

use super::allegrex::{Allegrex, Bus};
use super::disc::Disc;
use super::dma::{CHANNELS, Copier, Dma, Way};
use super::ge::{Engine, Reach};
use super::kirk::Kirk;
use super::nand::{self, Nand};
use super::plain;
use super::small::{Drive, Pins, SlowBus, Timers};
use super::sound::Sound;
use super::stick::Stick;
use super::syscon::Syscon;

/// The processor's cycles in a microsecond, at the clock it starts with.
const MICROSECOND: u64 = 222;
/// What the start-up program is handed.
const HANDED: u32 = 0x8840_0040;
const MODULES: u32 = 0x8840_0840;
const PARAMETERS: u32 = 0x8841_c840;
const PROTECTED: u32 = 0x8841_cbc0;
const OPTIONS: u32 = 0x8841_f000;
const TEXT: u32 = 0x8841_f100;
const MODE: u32 = 0x8841_f200;
/// The kind of start that is the menu shell's, which the later kernels start it by.
const SHELL: u32 = 0x210;

const RAM: usize = 32 << 20;
const VRAM: usize = 2 << 20;
const SCRATCHPAD: usize = 16 << 10;
/// The memory at the reset vector, once the ROM is out of the way.
const VECTORS: usize = 64 << 10;

/// The cycles an instruction takes, with what it waits for its memory, on the whole.
const EACH: u64 = 2;
/// The cycles between two looks at the devices, and between two while the processor waits.
const LOOK: u64 = 64;
const WAIT: u64 = 512;

/// The processor's cycles in a second.
const SECOND: u64 = MICROSECOND * 1_000_000;
/// How long the system controller takes to answer.
const ANSWER: u64 = 150 * MICROSECOND;

/// The display's lines in a frame, and the cycles of a line and of a frame.
const LINES: u64 = 286;
const LINE: u64 = SECOND * 1001 / 60_000 / LINES;
const FRAME: u64 = LINE * LINES;

/// The count of lines as it was at the last sync, which comes after the blank's third line; the
/// line now is never the marked one. The kernel tells from the two how far the blank is.
fn mark(lines: u32) -> u32 {
    let since = (lines.wrapping_add(LINES as u32 - 4)) % LINES as u32 + 1;
    lines.wrapping_sub(since)
}

/// The interrupt controller's lines.
pub mod line {
    pub const PINS: u32 = 4;
    pub const DISC: u32 = 5;
    pub const DRIVE: u32 = 6;
    pub const STICK: u32 = 7;
    pub const SOUND: u32 = 10;
    pub const I2C: u32 = 12;
    pub const TIMER: u32 = 15;
    pub const THREAD: u32 = 19;
    pub const NAND: u32 = 20;
    pub const COPIER: u32 = 21;
    pub const DMA: u32 = 22;
    pub const KIRK: u32 = 24;
    pub const GE: u32 = 25;
    pub const BLANK: u32 = 30;
    pub const MEDIA: u32 = 31;
}

/// The pins to and from the system controller.
const TO_SYSCON: u32 = 3;
const FROM_SYSCON: u32 = 4;
/// The memory stick slot's switch, and what it saw since it was last told: a stick put in, and one
/// taken out. Those two are the interrupt lines 60 and 61.
const SWITCH: u32 = 0x100;
const PUT_IN: u32 = 0x200;
const TAKEN_OUT: u32 = 0x400;
/// The pin that says the disc drive is there.
const DRIVE_THERE: u32 = 24;

/// What a register no device here has was used for.
#[derive(Debug, Clone, Copy)]
pub struct Touch {
    pub times: u64,
    /// The code that used it first, and the last value written.
    pub by: u32,
    pub value: u32,
}

/// The microsecond counter threads are switched by.
#[derive(Default)]
struct Timer {
    base: u32,
    since: u64,
    compare: u32,
    rung: bool,
}

pub struct Hardware {
    pub ram: Vec<u8>,
    pub vram: Vec<u8>,
    scratchpad: Vec<u8>,
    vectors: Vec<u8>,
    pub nand: Nand,
    pub kirk: Kirk,
    pub syscon: Syscon,
    pins: Pins,
    timers: Timers,
    bus: SlowBus,
    dma: Dma,
    pub copier: Copier,
    drive: Drive,
    disc: Disc,
    pub sound: Sound,
    pub stick: Stick,
    slot: u32,
    pub ge: Engine,
    /// The lines the controller keeps up until it is told: the blank's and the media processor's.
    latched: u32,
    /// When the media processor is done with what it was asked.
    media_at: Option<u64>,
    /// What it was asked, for a report: the command, how often, and what it was handed last.
    pub asked: BTreeMap<u32, (u64, [u32; 8])>,
    /// The blanks so far and when the next one is.
    pub blanks: u64,
    blank_at: u64,
    /// When the system controller's answer is there.
    answer_at: Option<u64>,
    /// Registers that keep what is written to them, for want of a device.
    kept: BTreeMap<u32, u32>,
    pub loads: BTreeMap<u32, Touch>,
    pub stores: BTreeMap<u32, Touch>,
    /// What the kernel printed on its serial port.
    pub text: Vec<u8>,
    raised: [u32; 3],
    masks: [u32; 3],
    line: bool,
    timer: Timer,
    pub cycles: u64,
    /// The instruction that is running, for the lists above.
    pc: u32,
}

impl Hardware {
    fn memory(&mut self, at: u32) -> Option<&mut [u8]> {
        let at = at as usize;
        Some(match at {
            0x0800_0000..0x0a00_0000 => &mut self.ram[at - 0x0800_0000..],
            0x0400_0000..0x0480_0000 => &mut self.vram[at & (VRAM - 1)..],
            0x0001_0000..0x0001_4000 => &mut self.scratchpad[at & (SCRATCHPAD - 1)..],
            0x1fc0_0000..0x1fc1_0000 => &mut self.vectors[at & (VECTORS - 1)..],
            0x1ff0_0000..0x1ff0_0200 => &mut self.nand.page[at & 0x1ff..],
            0x1ff0_0800..0x1ff0_0804 => &mut self.nand.spare[at & 3..],
            0x1ff0_0900..0x1ff0_090c => &mut self.nand.spare[4 + (at & 15)..],
            _ => return None,
        })
    }

    /// The word of memory at an address, without asking a device.
    pub fn peek(&mut self, at: u32) -> u32 {
        self.memory(at & 0x1fff_fffc).map_or(0, |from| u32::from_le_bytes([from[0], from[1], from[2], from[3]]))
    }

    fn time(&self) -> u32 {
        self.timer.base.wrapping_add(((self.cycles - self.timer.since) / MICROSECOND) as u32)
    }

    /// Works out which lines are up. A device's line is its own until the kernel sees to the device;
    /// two are kept by the controller, until it is told.
    fn settle(&mut self) {
        let mut lines = self.latched | self.timers.asking() << line::TIMER;
        for (up, number) in [
            (self.nand.line(), line::NAND),
            (self.pins.line(), line::PINS),
            (self.kirk.line(), line::KIRK),
            (self.bus.line(), line::I2C),
            (self.ge.line(), line::GE),
            (self.sound.line(), line::SOUND),
            (self.drive.line(), line::DRIVE),
            (self.disc.line(), line::DISC),
            (self.stick.line(), line::STICK),
            (self.copier.line(), line::COPIER),
            (self.dma.line(0), line::DMA),
            (self.dma.line(1), line::DMA + 1),
            (self.timer.rung, line::THREAD),
        ] {
            lines |= u32::from(up) << number;
        }
        self.raised[0] = lines;
        self.raised[1] = (self.slot & (PUT_IN | TAKEN_OUT)) >> 9 << 28;
        self.line = self.raised.iter().zip(self.masks).any(|(raised, mask)| raised & mask != 0);
    }

    /// Does what the media processor was asked in the memory it shares: the command, eight words, and
    /// a place for the answer. Its own program is not run, so it plays and shows nothing.
    fn answer(&mut self) {
        let word = |at: usize| u32::from_le_bytes([0, 1, 2, 3].map(|n| self.vectors[at + n]));
        let (command, handed) = (word(0x600), std::array::from_fn(|n| word(0x608 + 4 * n)));
        let asked = self.asked.entry(command).or_insert((0, handed));
        *asked = (asked.0 + 1, handed);
        self.vectors[0x628..0x62c].copy_from_slice(&[0; 4]);
    }

    /// Moves what the memory controllers' channels can move now.
    fn transfer(&mut self) {
        for n in 0..CHANNELS {
            // A chain is as long as the kernel makes it, or a ring: some blocks each time.
            for _ in 0..16 {
                let channel = self.dma.channels[n];
                if !channel.runs() {
                    break;
                }
                let ready = match channel.way() {
                    Way::Within => u32::MAX,
                    Way::ToDevice => self.ready(channel.to),
                    Way::FromDevice => self.ready(channel.from),
                };
                let count = channel.left().min(ready);
                let (size, _) = channel.units();
                let mut now = channel;
                for _ in 0..count {
                    let value = self.load(now.from & 0x1fff_ffff, size);
                    self.store(now.to & 0x1fff_ffff, size, value);
                    now.pass(1);
                }
                self.dma.channels[n] = now;
                if now.left() != 0 {
                    break;
                }
                if let Some(next) = self.dma.finish(n) {
                    let [from, to, after, control] = [0, 4, 8, 12].map(|at| self.peek(next + at));
                    let channel = &mut self.dma.channels[n];
                    (channel.from, channel.to, channel.next, channel.control) = (from, to, after, control);
                }
            }
        }
        self.settle();
    }

    /// Copies what a channel of the third controller, and the chain after it, name.
    fn copy(&mut self, n: usize) {
        let mut bytes = 0;
        loop {
            let channel = self.copier.channels[n];
            let size = Copier::bytes(&channel) as usize;
            bytes += size as u32;
            let from = self.memory(channel.from & 0x1fff_ffff).and_then(|from| from.get(..size)).map(<[u8]>::to_vec);
            if let (Some(from), Some(to)) = (from, self.memory(channel.to & 0x1fff_ffff).and_then(|to| to.get_mut(..size))) {
                to.copy_from_slice(&from);
            }
            let next = channel.next & !3;
            if next == 0 {
                break;
            }
            let [from, to, after, control] = [0, 4, 8, 12].map(|at| self.peek(next + at));
            let channel = &mut self.copier.channels[n];
            (channel.from, channel.to, channel.next, channel.control) = (from, to, after, control);
        }
        self.copier.takes(n, bytes, self.cycles);
    }

    /// The picture the display shows, a word for each pixel, red in the low byte; nothing while it is
    /// off.
    pub fn picture(&self) -> Option<Vec<u32>> {
        let [at, format, _, row, switches] = self.copier.picture;
        if switches & 1 == 0 {
            return None;
        }
        let at = at & 0x1fff_ffff;
        let memory =
            if at >= 0x0800_0000 { self.ram.get(at as usize - 0x0800_0000..)? } else { self.vram.get(at as usize & (VRAM - 1)..)? };
        // The controller's numbers of the formats start with the one of 32 bits.
        let format = (format & 3).wrapping_sub(1) & 3;
        let bytes = if format == 3 { 4 } else { 2 };
        let mut out = Vec::with_capacity((super::WIDTH * super::HEIGHT) as usize);
        for y in 0..super::HEIGHT as usize {
            for x in 0..super::WIDTH as usize {
                let pixel = memory.get((y * row as usize + x) * bytes..)?.get(..bytes)?;
                let pixel = pixel.iter().rev().fold(0, |sum, byte| sum << 8 | u32::from(*byte));
                out.push(super::pixels::widened(pixel, format) | 0xff00_0000);
            }
        }
        Some(out)
    }

    /// The units a device's register can take, or can give.
    fn ready(&self, at: u32) -> u32 {
        match at & 0x1fff_ffff {
            at @ 0x1e00_0000..0x1e00_0100 => self.sound.ready(at & 0xff),
            at @ 0x1d20_0000..0x1d20_0100 => self.stick.ready(at & 0xff),
            _ => u32::MAX,
        }
    }

    /// Lets the devices catch up with the clock.
    fn tick(&mut self) {
        if !self.timer.rung && self.time().wrapping_sub(self.timer.compare) < 1 << 31 {
            self.timer.rung = true;
            self.settle();
        }
        if self.timers.tick(self.cycles, SECOND) {
            self.settle();
        }
        if self.sound.tick(self.cycles, SECOND) {
            self.settle();
        }
        if self.dma.busy() {
            self.transfer();
        }
        if self.ge.tick(self.cycles) {
            self.settle();
        }
        if self.copier.tick(self.cycles) {
            self.settle();
        }
        if self.cycles >= self.blank_at {
            self.blank_at += FRAME;
            self.blanks += 1;
            if self.blanks.is_multiple_of(60) {
                self.syscon.clock = self.syscon.clock.wrapping_add(1);
            }
            self.latched |= 1 << line::BLANK;
            self.settle();
        }
        if self.media_at.is_some_and(|at| at <= self.cycles) {
            self.media_at = None;
            self.answer();
            self.latched |= 1 << line::MEDIA;
            self.settle();
        }
        if self.answer_at.is_some_and(|at| at <= self.cycles) {
            self.answer_at = None;
            self.pins.set(FROM_SYSCON, false);
            self.pins.set(FROM_SYSCON, true);
            self.settle();
        }
    }

    fn register(&mut self, at: u32) -> u32 {
        match at {
            0x1c30_0000..0x1c30_0030 => {
                let n = (at >> 4 & 3) as usize;
                match at & 15 {
                    0 => self.raised[n] & self.masks[n],
                    4 => self.raised[n],
                    8 => self.masks[n],
                    _ => 0,
                }
            }
            0x1c50_0000..0x1c50_0200 => {
                let value = self.timers.load(at & 0xfff, self.cycles, SECOND);
                self.settle();
                value
            }
            0x1c10_0080 => self.slot,
            0x1c60_0000 => self.time(),
            0x1c60_0004 => self.timer.compare,
            0x1d10_1000..0x1d10_1304 => self.nand.load(at & 0xfff),
            0x1de0_0000..0x1de0_0100 => self.kirk.load(at & 0xff),
            0x1c80_0000..0x1c80_0200 => self.copier.load(at & 0x1ff),
            0x1c90_0000..0x1c90_0200 => self.dma.load(0, at & 0x1ff),
            0x1ca0_0000..0x1ca0_0200 => self.dma.load(1, at & 0x1ff),
            0x1d40_0000..0x1d40_1000 => self.ge.load(at & 0xfff),
            0x1df0_0000..0x1df0_0100 => self.drive.load(at & 0xff),
            0x1e00_0000..0x1e00_0100 => self.sound.load(at & 0xff),
            // The queues of the main memory are written out as soon as they are asked to be.
            0x1d00_0004 => self.kept.get(&at).map_or(0, |value| value & !15),
            // The video memory's reset, and the settings of the bus, are done when they are asked for.
            0x1d50_0010 => self.kept.get(&at).map_or(0, |value| value & !1),
            0x1e20_0000..0x1e20_0030 => self.bus.load(at & 0xff),
            0x1e24_0000..0x1e24_0050 => self.pins.load(at & 0xff),
            0x1e58_0000..0x1e58_0030 => self.syscon.load(at & 0xff),
            // The display's lines since the start, and those until the last blank.
            0x1e74_0004 => (self.cycles / LINE) as u32,
            0x1e74_0008 => mark((self.cycles / LINE) as u32),
            0x1e74_0020 => 0,
            // The serial port: nothing received, room to send.
            0x1e4c_0018 => 0x90,
            _ => {
                let value = self.kept.get(&at).copied().unwrap_or(0);
                let touch = self.loads.entry(at).or_insert(Touch { times: 0, by: self.pc, value });
                touch.times += 1;
                value
            }
        }
    }

    fn set_register(&mut self, at: u32, value: u32) {
        match at {
            0x1c30_0000..0x1c30_0030 => {
                let n = (at >> 4 & 3) as usize;
                match at & 15 {
                    0 if n == 0 => self.latched &= !value,
                    8 => self.masks[n] = value,
                    _ => {}
                }
                self.settle();
            }
            0x1c50_0000..0x1c50_0200 => {
                self.timers.store(at & 0xfff, value, self.cycles);
                self.settle();
            }
            0x1c60_0000 => {
                (self.timer.base, self.timer.since, self.timer.rung) = (value, self.cycles, false);
                self.settle();
            }
            0x1c60_0004 => {
                (self.timer.compare, self.timer.rung) = (value, false);
                self.settle();
            }
            0x1d10_1000..0x1d10_1304 => {
                self.nand.store(at & 0xfff, value);
                self.settle();
            }
            // The media processor is asked for by this, and let out of its reset by that.
            0x1c10_0080 => {
                self.slot &= !(value & (PUT_IN | TAKEN_OUT));
                self.settle();
            }
            0x1c10_0044 => self.media_at = Some(self.cycles + ANSWER),
            0x1c10_004c => {
                const MEDIA: u32 = 4;
                const GRAPHICS: u32 = 8;
                let old = self.kept.insert(at, value).unwrap_or(0);
                if old & !value & GRAPHICS != 0 {
                    self.ge.reset();
                    self.settle();
                }
                if old & !value & MEDIA != 0 {
                    // It says it is up where the kernel wrote that it is not.
                    self.vectors[0x700..0x704].copy_from_slice(&(-4i32).to_le_bytes());
                }
            }
            0x1de0_0000..0x1de0_0100 => {
                self.kirk.store(at & 0xff, value, &mut self.ram);
                self.settle();
            }
            0x1c80_0000..0x1c80_0200 => {
                if let Some(n) = self.copier.store(at & 0x1ff, value) {
                    self.copy(n);
                }
                self.settle();
            }
            0x1c90_0000..0x1c90_0200 | 0x1ca0_0000..0x1ca0_0200 => {
                self.dma.store(usize::from(at >= 0x1ca0_0000), at & 0x1ff, value);
                self.settle();
            }
            0x1df0_0000..0x1df0_0100 => {
                self.drive.store(at & 0xff, value);
                self.settle();
            }
            0x1e00_0000..0x1e00_0100 => {
                self.sound.store(at & 0xff, value);
                self.settle();
            }
            0x1d40_0000..0x1d40_1000 => {
                self.ge.store(at & 0xfff, value, self.cycles, &mut Reach { ram: &mut self.ram, vram: &mut self.vram });
                self.settle();
            }
            0x1e20_0000..0x1e20_0030 => {
                self.bus.store(at & 0xff, value);
                self.settle();
            }
            0x1e24_0000..0x1e24_0050 => {
                if self.pins.store(at & 0xff, value) & 1 << TO_SYSCON != 0 && self.syscon.signalled() {
                    self.answer_at = Some(self.cycles + ANSWER);
                }
                self.settle();
            }
            0x1e58_0000..0x1e58_0030 => self.syscon.store(at & 0xff, value),
            0x1e4c_0000 => self.text.push(value as u8),
            _ => {
                self.kept.insert(at, value);
                let touch = self.stores.entry(at).or_insert(Touch { times: 0, by: self.pc, value });
                touch.times += 1;
                touch.value = value;
            }
        }
    }
}

impl Bus for Hardware {
    #[inline]
    fn load(&mut self, at: u32, size: u32) -> u32 {
        // Nearly all of them are the memory's.
        let place = at.wrapping_sub(0x0800_0000) as usize;
        if let Some(four) = self.ram.get(place & !3..).and_then(<[u8]>::first_chunk) {
            return u32::from_le_bytes(*four) >> (8 * (at & 3)) & u32::MAX >> (32 - 8 * size);
        }
        if let Some(from) = self.memory(at) {
            return match size {
                1 => u32::from(from[0]),
                2 => u32::from(u16::from_le_bytes([from[0], from[1]])),
                _ => u32::from_le_bytes([from[0], from[1], from[2], from[3]]),
            };
        }
        if at >> 8 == 0x1d_2000 {
            let value = self.stick.load(at & 0xff, size);
            self.settle();
            return value;
        }
        if at >> 4 == 0x1d7_0000 {
            let value = self.disc.load(at & 15, size);
            self.settle();
            return value;
        }
        self.register(at & !3) >> (8 * (at & 3)) & u32::MAX >> (32 - 8 * size)
    }

    #[inline]
    fn store(&mut self, at: u32, size: u32, value: u32) {
        if let Some(to) = self.memory(at) {
            to[..size as usize].copy_from_slice(&value.to_le_bytes()[..size as usize]);
        } else if at >> 8 == 0x1d_2000 {
            self.stick.store(at & 0xff, size, value);
            self.settle();
        } else if at >> 4 == 0x1d7_0000 {
            self.disc.store(at & 15, size, value);
            self.settle();
        } else {
            self.set_register(at & !3, value << (8 * (at & 3)));
        }
    }

    #[inline]
    fn line(&self) -> bool {
        self.line
    }
}

/// Where the start-up program is linked to be, which moved between revisions. Every one starts by
/// setting its stack and going to an address of its own (`lui v0; addiu v0; jr v0`), within the
/// 64 KB it starts with.
fn linked_at(stage: &[u8]) -> Result<u32, String> {
    let word = |n: usize| stage.get(4 * n..4 * n + 4).map(|word| u32::from_le_bytes(word.try_into().unwrap()));
    match (word(10), word(11), word(12)) {
        (Some(high), Some(low), Some(0x0040_0008)) if high >> 16 == 0x3c02 && low >> 16 == 0x2442 => Ok(high << 16),
        _ => Err("the start-up program does not start as one does".to_owned()),
    }
}

pub struct Machine {
    pub core: Allegrex,
    pub hardware: Hardware,
    /// The start-up program. A restart decrypts it from the flash, whose files are decrypted here:
    /// it is put in place when the kernel goes to it.
    stage: Vec<u8>,
    /// Where that is.
    stage_at: u32,
}

impl Machine {
    /// A console whose flash holds `files` (a partition, a path in it, the bytes), about to run the
    /// start-up program `stage` with the start-up list at `list`.
    pub fn new(stage: &[u8], files: &[(usize, String, Vec<u8>)], list: &str) -> Result<Self, String> {
        let stage_at = linked_at(stage)?;
        let mut stage = stage.to_vec();
        // The revisions that start by a table are those that hold a file's header against it.
        let headers = list.ends_with(".bin");
        if headers {
            plain::start_plain(&mut stage)?;
        }
        let stage = stage.as_slice();
        let mut files = files.to_vec();
        plain::tell_version(&mut files);
        for (_, path, bytes) in &mut files {
            let loader = path.ends_with("kd/loadcore.prx");
            if headers {
                if loader {
                    plain::unwrap_files(bytes)?;
                }
                if bytes.starts_with(b"\x7fELF") {
                    *bytes = plain::wrapped(path, bytes).ok_or_else(|| format!("{path} is not a whole module"))?;
                }
            } else {
                if loader {
                    plain::take_plain_files(bytes);
                }
                plain::trust(path, bytes);
            }
        }
        let files = files.as_slice();
        let mut hardware = Hardware {
            ram: vec![0; RAM],
            vram: vec![0; VRAM],
            scratchpad: vec![0; SCRATCHPAD],
            vectors: vec![0; VECTORS],
            nand: Nand::new(files, nand::scrambling(stage)?)?,
            kirk: Kirk::default(),
            syscon: Syscon::new(0),
            pins: Pins::default(),
            timers: Timers::default(),
            bus: SlowBus::default(),
            dma: Dma::default(),
            copier: Copier::default(),
            drive: Drive::default(),
            disc: Disc::default(),
            sound: Sound::default(),
            stick: Stick::default(),
            slot: 0,
            ge: Engine::default(),
            latched: 0,
            media_at: None,
            asked: BTreeMap::new(),
            blanks: 0,
            blank_at: FRAME,
            answer_at: None,
            // The processor's version and the size of its memory; the version of the drive's bridge.
            kept: BTreeMap::from([(0x1c10_0040, 0x1400_0001), (0x1d60_0000, 0x0001_0033)]),
            loads: BTreeMap::new(),
            stores: BTreeMap::new(),
            text: Vec::new(),
            raised: [0; 3],
            masks: [0; 3],
            line: false,
            timer: Timer { compare: u32::MAX, rung: true, ..Timer::default() },
            cycles: 0,
            pc: 0,
        };
        hardware.pins.set(DRIVE_THERE, true);
        let mut put = |at: u32, bytes: &[u8]| {
            let at = (at & 0x1fff_ffff) as usize - 0x0800_0000;
            hardware.ram[at..at + bytes.len()].copy_from_slice(bytes);
        };
        put(stage_at, stage);
        put(TEXT, list.as_bytes());
        put(MODE, b"vsh");
        // What the kernel that asked for the restart leaves: where the memory is and how large, the
        // tables of the modules to load, and none of them loaded yet. The last is where what the
        // later start-up programs read ends, which they put after the first 16 MB.
        for (at, value) in [
            (0, 0x8800_0000),
            (4, RAM as u32),
            (0x10, MODULES),
            (0x14, PROTECTED),
            (0x20, PARAMETERS),
            (0x24, u32::MAX),
            (0x28, u32::MAX),
            (0x48, 0x8800_0000 + RAM as u32),
        ] {
            put(HANDED + at, &value.to_le_bytes());
        }
        // How it is to start: these options' size, what for (the menu shell), the list's path, and
        // that it is to be used.
        for (at, value) in [(0, 0x24), (0xc, MODE), (0x18, TEXT), (0x20, 0x1_0000)] {
            put(OPTIONS + at, &u32::to_le_bytes(value));
        }
        let mut core = Allegrex::new(stage_at);
        core.cop0[12] = 0x400;
        core.r[4..7].copy_from_slice(&[HANDED, OPTIONS, SHELL]);
        core.r[29] = 0x88ff_ff00;
        Ok(Self { core, hardware, stage: stage.to_vec(), stage_at })
    }

    /// Puts a memory stick with this image in the slot.
    pub fn insert(&mut self, image: Vec<u8>) {
        self.hardware.stick.insert(image);
        self.hardware.syscon.card = true;
        self.hardware.slot = SWITCH | PUT_IN;
        self.hardware.settle();
    }

    /// Takes the memory stick out, and gives its image back.
    pub fn remove(&mut self) -> Vec<u8> {
        let image = self.hardware.stick.image().to_vec();
        self.hardware.stick.insert(Vec::new());
        self.hardware.syscon.card = false;
        self.hardware.slot = TAKEN_OUT;
        self.hardware.settle();
        image
    }

    #[inline]
    pub fn step(&mut self) {
        if self.core.pc & 0x1fff_ffff == self.stage_at & 0x1fff_ffff {
            let at = (self.stage_at & 0x1fff_ffff) as usize - 0x0800_0000;
            self.hardware.ram[at..at + self.stage.len()].copy_from_slice(&self.stage);
        }
        self.hardware.pc = self.core.pc;
        self.hardware.cycles += EACH;
        if self.core.halted && !self.core.woken(&self.hardware) {
            // Nothing happens until a device asks for something.
            let on = WAIT - self.hardware.cycles % WAIT;
            self.hardware.cycles += on;
            self.core.pass((on / EACH) as u32);
        }
        if self.hardware.cycles.is_multiple_of(LOOK) {
            self.hardware.tick();
        }
        self.core.step(&mut self.hardware);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_line_of_a_blank_is_line_nought() {
        // The kernel's own sum.
        let line = |lines: u32| (lines.wrapping_sub(mark(lines)) - 1 + 4) % LINES as u32;
        for lines in [LINES as u32, 7 * LINES as u32 + 3, 7 * LINES as u32 + 4, 9 * LINES as u32 - 1] {
            assert_eq!(line(lines), lines % LINES as u32);
        }
    }
}
