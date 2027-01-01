//! The Game Boy Advance: an ARM7TDMI, 288 KB of memory, a picture chip, four timers, four copiers,
//! the four voices of the Game Boy and two that play samples. The cartridge is at the addresses
//! from 0x08000000 as it is in the file, and keeps its scores in a memory, a flash chip or a
//! small serial one.
//!
//! The console has a ROM of its own that a cartridge calls. With that ROM beside it a cartridge
//! runs on it; without, the machine answers the calls most cartridges make itself, and says in
//! [`Machine::about`] that it does. Not here: the cable to other consoles, the clock and the other
//! things a few cartridges have on their pins, and the picture's mosaic.

use std::collections::VecDeque;

use ra_asm_platform::host::Frame;
use ra_asm_platform::pad;
use ra_asm_platform::play::Whole;

use crate::arm::{self, Core};
use crate::code::{Program, Region, Seed, Seen};
use crate::gb::Sound as Voices;
use crate::gba_video::{HEIGHT, Video, WIDTH};
use crate::sound::{Mixer, RATE};
use crate::trace::{Origin, Trace};
use crate::{Beside, Machine};

/// The clocks of a line, of the part of it that is drawn, and the lines of a picture.
const LINE: u32 = 1232;
const DRAWN: u32 = 960;
const LINES: u32 = 228;

/// The registers that are used by name here, as places in the list of them.
mod reg {
    pub(super) const STATUS: usize = 0x004 / 2;
    pub(super) const SOUND: usize = 0x082 / 2;
    pub(super) const ENABLED: usize = 0x200 / 2;
    pub(super) const ASKED: usize = 0x202 / 2;
    pub(super) const MASTER: usize = 0x208 / 2;
}

fn le(bytes: &[u8], at: usize, size: u8) -> u32 {
    (0..usize::from(size)).fold(0, |value, n| value | u32::from(bytes[at + n]) << (n * 8))
}

fn set_le(bytes: &mut [u8], at: usize, size: u8, value: u32) {
    (0..usize::from(size)).for_each(|n| bytes[at + n] = (value >> (n * 8)) as u8);
}

/// A flash chip of 64 KB, or of two halves that size.
struct Flash {
    data: Vec<u8>,
    /// How far into the three writes that a command begins with.
    state: u8,
    names: bool,
    erases: bool,
    writes: bool,
    picks: bool,
    half: usize,
}

impl Flash {
    fn read(&self, at: usize) -> u8 {
        let large = self.data.len() > 0x1_0000;
        match at {
            0 if self.names => {
                if large {
                    0x62
                } else {
                    0x32
                }
            }
            1 if self.names => {
                if large {
                    0x13
                } else {
                    0x1b
                }
            }
            _ => self.data[self.half + at],
        }
    }

    fn write(&mut self, at: usize, value: u8) {
        if std::mem::take(&mut self.writes) {
            self.data[self.half + at] = value;
            return;
        }
        if std::mem::take(&mut self.picks) && at == 0 {
            self.half = usize::from(value & 1) * 0x1_0000 % self.data.len();
            return;
        }
        match (self.state, at, value) {
            (0, 0x5555, 0xaa) => self.state = 1,
            (1, 0x2aaa, 0x55) => self.state = 2,
            (2, 0x5555, command) => {
                self.state = 0;
                match command {
                    0x90 => self.names = true,
                    0xf0 => self.names = false,
                    0x80 => self.erases = true,
                    0x10 if self.erases => {
                        self.data.fill(0xff);
                        self.erases = false;
                    }
                    0xa0 => self.writes = true,
                    0xb0 => self.picks = self.data.len() > 0x1_0000,
                    _ => {}
                }
            }
            (2, _, 0x30) if self.erases => {
                let from = self.half + (at & 0xf000);
                self.data[from..from + 0x1000].fill(0xff);
                (self.erases, self.state) = (false, 0);
            }
            _ => {
                self.state = 0;
                self.names &= value != 0xf0;
            }
        }
    }
}

/// A memory that is read and written a bit at a time, eight bytes to an address.
struct Serial {
    data: Vec<u8>,
    /// How many bits an address has: 6, or 14 in the larger one.
    width: usize,
    given: Vec<u8>,
    out: VecDeque<u8>,
}

impl Serial {
    fn write(&mut self, bit: u8) {
        self.given.push(bit & 1);
        let address = |bits: &[u8]| bits.iter().fold(0usize, |all, bit| all << 1 | usize::from(*bit)) * 8 % 0x2000;
        match self.given[..] {
            [0, ..] => self.given.clear(),
            [1, 1, ref rest @ ..] if rest.len() == self.width + 1 => {
                let from = address(&rest[..self.width]);
                self.out = (0..4).map(|_| 0).chain((0..64).map(|n| self.data[from + n / 8] >> (7 - n % 8) & 1)).collect();
                self.given.clear();
            }
            [1, 0, ref rest @ ..] if rest.len() == self.width + 65 => {
                let from = address(&rest[..self.width]);
                for (n, eight) in rest[self.width..self.width + 64].chunks(8).enumerate() {
                    self.data[from + n] = eight.iter().fold(0, |all, bit| all << 1 | bit);
                }
                self.out = VecDeque::new();
                self.given.clear();
            }
            _ => {}
        }
    }

    fn read(&mut self) -> u8 {
        self.out.pop_front().unwrap_or(1)
    }
}

/// What the cartridge keeps while the console is off.
enum Keeps {
    Memory(Vec<u8>),
    Flash(Flash),
    Serial(Serial),
}

impl Keeps {
    /// A cartridge says what it has by the name of the library that it uses for it.
    fn of(rom: &[u8], saved: Option<&[u8]>) -> (Self, &'static str) {
        let has = |name: &[u8]| rom.windows(name.len()).any(|bytes| bytes == name);
        let with = |size: usize, fill: u8| saved.filter(|s| s.len() == size).map_or_else(|| vec![fill; size], <[u8]>::to_vec);
        let flash =
            |size: usize| Flash { data: with(size, 0xff), state: 0, names: false, erases: false, writes: false, picks: false, half: 0 };
        if has(b"EEPROM_V") {
            (Self::Serial(Serial { data: with(0x2000, 0xff), width: 0, given: Vec::new(), out: VecDeque::new() }), "a serial memory")
        } else if has(b"FLASH1M_V") {
            (Self::Flash(flash(0x2_0000)), "a flash chip of 128 KB")
        } else if has(b"FLASH_V") || has(b"FLASH512_V") {
            (Self::Flash(flash(0x1_0000)), "a flash chip of 64 KB")
        } else if has(b"SRAM_V") || has(b"SRAM_F_V") {
            (Self::Memory(with(0x8000, 0xff)), "a memory of 32 KB")
        } else {
            (Self::Memory(with(0x8000, 0xff)), "nothing that it names")
        }
    }

    fn data(&self) -> &[u8] {
        match self {
            Self::Memory(data) | Self::Flash(Flash { data, .. }) | Self::Serial(Serial { data, .. }) => data,
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct Timer {
    reload: u16,
    count: u32,
    control: u16,
    /// The clocks that are not yet a step of it.
    below: u32,
}

#[derive(Debug, Clone, Copy, Default)]
struct Copier {
    from: u32,
    to: u32,
    count: u32,
    on: bool,
}

struct Board {
    bios: Vec<u8>,
    /// The console's ROM is not there, and the machine answers for it.
    own: bool,
    rom: Vec<u8>,
    slow: Vec<u8>,
    fast: Vec<u8>,
    io: Vec<u16>,
    video: Video,
    keeps: Keeps,
    kept_used: bool,
    keys: u16,
    /// The clock in the line, the line, and that the last line is done.
    dot: u32,
    line: u32,
    done: bool,
    timers: [Timer; 4],
    copiers: [Copier; 4],
    voices: Voices,
    /// The samples that wait for each of the two players, and the one each plays.
    samples: [VecDeque<i8>; 2],
    level: [i8; 2],
    mixer: Mixer,
    sound_left: u32,
    beat_left: u32,
    /// What the console's ROM gives to a program that reads it from outside.
    last: u32,
    inside: bool,
    /// A call that waits for an interrupt was begun.
    waiting: bool,
    halt: bool,
    /// The program stopped the console with nothing to wake it.
    off: bool,
    /// What the program wrote to an emulator's log and nobody has taken yet.
    text: String,
    tracing: bool,
    origins: [Origin; 2],
}

/// The sound registers that are the Game Boy's, as that console numbers them.
fn voice_register(at: u32) -> Option<u8> {
    Some(match at {
        0x60 => 0x10,
        0x62..0x66 => (at - 0x62 + 0x11) as u8,
        0x68 | 0x69 => (at - 0x68 + 0x16) as u8,
        0x6c | 0x6d => (at - 0x6c + 0x18) as u8,
        0x70 => 0x1a,
        0x72..0x76 => (at - 0x72 + 0x1b) as u8,
        0x78 | 0x79 => (at - 0x78 + 0x20) as u8,
        0x7c | 0x7d => (at - 0x7c + 0x22) as u8,
        0x80 | 0x81 => (at - 0x80 + 0x24) as u8,
        0x84 => 0x26,
        0x90..0xa0 => (at - 0x90 + 0x30) as u8,
        _ => return None,
    })
}

impl Board {
    fn ask(&mut self, what: usize) {
        self.io[reg::ASKED] |= 1 << what;
    }

    fn place(&self, at: u32) -> Option<usize> {
        let place = (at & 0x1ff_ffff) as usize;
        ((8..14).contains(&(at >> 24)) && place < self.rom.len()).then_some(place)
    }

    /// The place in the ROM of what is at an address of one of the two memories.
    fn origin(&self, at: u32, around: bool) -> Option<usize> {
        let (origin, at) = match at >> 24 {
            2 => (&self.origins[0], at as usize & 0x3_ffff),
            3 => (&self.origins[1], at as usize & 0x7fff),
            _ => return None,
        };
        if around { origin.around(at) } else { origin.of(at) }
    }

    fn vram(at: u32) -> usize {
        let at = at as usize & 0x1_ffff;
        if at >= 0x1_8000 { at - 0x8000 } else { at }
    }

    /// What is at an address, for a program that reads it.
    fn get(&mut self, at: u32, size: u8) -> u32 {
        let value = match at >> 24 {
            0 if at < 0x4000 => {
                if self.inside {
                    self.last = le(&self.bios, at as usize & !3, 4);
                }
                return self.last >> ((at & 3) * 8) & (u32::MAX >> (32 - u32::from(size) * 8));
            }
            2 => le(&self.slow, at as usize & 0x3_ffff, size),
            3 => le(&self.fast, at as usize & 0x7fff, size),
            4 => return self.io_get(at & 0xff_ffff, size),
            5 => return le(&self.video.palette, at as usize & 0x3ff, size),
            6 => return le(&self.video.vram, Self::vram(at), size),
            7 => return le(&self.video.oam, at as usize & 0x3ff, size),
            13 if matches!(self.keeps, Keeps::Serial(_)) => {
                let Keeps::Serial(serial) = &mut self.keeps else { return 1 };
                return u32::from(serial.read());
            }
            8..14 => match self.place(at) {
                Some(place) if place + usize::from(size) <= self.rom.len() => le(&self.rom, place, size),
                // Past its end a cartridge gives the address back.
                _ => return (at >> 1 & 0xffff | (at >> 1).wrapping_add(1) << 16) & (u32::MAX >> (32 - u32::from(size) * 8)),
            },
            14 | 15 => {
                let byte = match &self.keeps {
                    Keeps::Memory(data) => data[at as usize & 0x7fff],
                    Keeps::Flash(flash) => flash.read(at as usize & 0xffff),
                    Keeps::Serial(_) => 0xff,
                };
                return u32::from(byte) * 0x0101_0101 & (u32::MAX >> (32 - u32::from(size) * 8));
            }
            _ => return 0,
        };
        if self.tracing {
            // What is read may be a program on its way to one of the memories.
            for n in 0..u32::from(size) {
                let place = self.place(at + n).or_else(|| self.origin(at + n, false));
                if let Some(place) = place {
                    let byte = (value >> (n * 8)) as u8;
                    self.origins.iter_mut().for_each(|origin| origin.read(place, byte));
                }
            }
        }
        value
    }

    fn put(&mut self, at: u32, size: u8, value: u32) {
        // A byte to the picture's memories is written twice, as half a word.
        let (wide, twice) = (size.max(2), if size == 1 { value & 0xff | value << 8 } else { value });
        match at >> 24 {
            2 | 3 => {
                let (memory, which, mask) = if at >> 24 == 2 { (&mut self.slow, 0, 0x3_ffff) } else { (&mut self.fast, 1, 0x7fff) };
                let at = at as usize & mask;
                set_le(memory, at, size, value);
                if self.tracing {
                    (0..usize::from(size)).for_each(|n| self.origins[which].write(at + n, (value >> (n * 8)) as u8));
                }
            }
            4 => self.io_put(at & 0xff_ffff, size, value),
            5 => set_le(&mut self.video.palette, at as usize & 0x3ff & !usize::from(wide - 1), wide, twice),
            6 => set_le(&mut self.video.vram, Self::vram(at) & !usize::from(wide - 1), wide, twice),
            7 if size > 1 => set_le(&mut self.video.oam, at as usize & 0x3ff, size, value),
            13 => {
                if let Keeps::Serial(serial) = &mut self.keeps {
                    serial.write(value as u8);
                    self.kept_used = true;
                }
            }
            14 | 15 => {
                self.kept_used = true;
                match &mut self.keeps {
                    Keeps::Memory(data) => data[at as usize & 0x7fff] = value as u8,
                    Keeps::Flash(flash) => flash.write(at as usize & 0xffff, value as u8),
                    Keeps::Serial(_) => {}
                }
            }
            _ => {}
        }
    }

    fn io_get(&mut self, at: u32, size: u8) -> u32 {
        if at >= 0x400 {
            return 0;
        }
        let one = |board: &Self, at: u32| -> u32 {
            match at {
                0x006 => board.line,
                0x084 => u32::from(board.voices.read(0x26)) & 0x8f,
                0x100 | 0x104 | 0x108 | 0x10c => board.timers[(at as usize - 0x100) / 4].count & 0xffff,
                0x130 => u32::from(!board.keys & 0x3ff),
                _ => u32::from(board.io[at as usize / 2]),
            }
        };
        match size {
            1 => one(self, at & !1) >> ((at & 1) * 8) & 0xff,
            2 => one(self, at),
            _ => one(self, at) | one(self, at + 2) << 16,
        }
    }

    fn io_put(&mut self, at: u32, size: u8, value: u32) {
        if at >= 0x400 {
            return;
        }
        match size {
            4 => {
                self.io_put(at, 2, value & 0xffff);
                self.io_put(at + 2, 2, value >> 16);
            }
            2 if voice_register(at).is_some() || voice_register(at + 1).is_some() => {
                self.io_put(at, 1, value & 0xff);
                self.io_put(at + 1, 1, value >> 8);
            }
            2 => self.io_put_pair(at, value as u16),
            _ => {
                let (pair, shift) = (at as usize / 2, (at & 1) * 8);
                let merged = self.io[pair] & !(0xff << shift) | (value as u16 & 0xff) << shift;
                match (voice_register(at), at) {
                    (Some(register), _) => {
                        self.voices.write(register, value as u8);
                        self.io[pair] = merged;
                    }
                    // A bit that is written is taken back, and the other byte is none.
                    (_, 0x202 | 0x203) => self.io_put_pair(at & !1, (value as u16 & 0xff) << shift),
                    (_, 0x300) => self.io[pair] = merged,
                    (_, 0x301) => self.halt = true,
                    _ => self.io_put_pair(at & !1, merged),
                }
            }
        }
    }

    fn io_put_pair(&mut self, at: u32, value: u16) {
        let pair = at as usize / 2;
        match at {
            0x004 => self.io[pair] = self.io[pair] & 7 | value & 0xfff8,
            0x006 | 0x130 => {}
            0x028..0x030 | 0x038..0x040 => {
                self.io[pair] = value;
                self.video.restart(&self.io, usize::from(at >= 0x038));
            }
            0x082 => {
                self.io[pair] = value & !0x8800;
                for n in (0..2).filter(|n| value >> (11 + n * 4) & 1 != 0) {
                    self.samples[n].clear();
                }
            }
            0x0a0..0x0a8 => {
                let samples = &mut self.samples[usize::from(at >= 0x0a4)];
                if samples.len() <= 30 {
                    samples.extend(value.to_le_bytes().map(|b| b as i8));
                }
            }
            0x0ba | 0x0c6 | 0x0d2 | 0x0de => {
                let n = (at as usize - 0xba) / 12;
                let was = std::mem::replace(&mut self.io[pair], value);
                if value & 0x8000 == 0 {
                    self.copiers[n].on = false;
                } else if was & 0x8000 == 0 {
                    let long = |at: usize| u32::from(self.io[at]) | u32::from(self.io[at + 1]) << 16;
                    self.copiers[n] = Copier { from: long(pair - 5), to: long(pair - 3), count: self.copy_count(n), on: true };
                    if value >> 12 & 3 == 0 {
                        self.copy(n);
                    }
                }
            }
            0x100..0x110 => {
                let timer = &mut self.timers[(at as usize - 0x100) / 4];
                if at & 2 == 0 {
                    timer.reload = value;
                } else {
                    if value & 0x80 != 0 && timer.control & 0x80 == 0 {
                        (timer.count, timer.below) = (u32::from(timer.reload), 0);
                    }
                    timer.control = value;
                }
                self.io[pair] = value;
            }
            0x128 => {
                // Nothing is at the other end of the cable, and what is sent is gone at once.
                self.io[pair] = value & !0x80;
                if value & 0x4080 == 0x4080 {
                    self.ask(7);
                }
            }
            0x202 => self.io[pair] &= !value,
            0x300 => {
                self.io[pair] = value & 0xff;
                self.halt = true;
            }
            _ => self.io[pair] = value,
        }
    }

    fn copy_count(&self, n: usize) -> u32 {
        match (self.io[(0xb8 + n * 12) / 2], n) {
            (0, 3) => 0x1_0000,
            (0, _) => 0x4000,
            (count, 3) => u32::from(count),
            (count, _) => u32::from(count & 0x3fff),
        }
    }

    /// One of the four copiers does what it is set to.
    fn copy(&mut self, n: usize) {
        let pair = (0xba + n * 12) / 2;
        let control = self.io[pair];
        let timing = control >> 12 & 3;
        let sound = timing == 3 && (n == 1 || n == 2);
        if timing == 3 && !sound {
            return;
        }
        let size: u8 = if sound || control & 0x400 != 0 { 4 } else { 2 };
        let count = if sound { 4 } else { self.copiers[n].count };
        let step = |how: u16| match how {
            0 | 3 => u32::from(size),
            1 => u32::from(size).wrapping_neg(),
            _ => 0,
        };
        let (from_step, to_step) = (step(control >> 7 & 3), if sound { 0 } else { step(control >> 5 & 3) });
        let mask = !(u32::from(size) - 1);
        // The serial memory says how large it is by how many bits a program sends it.
        if let Keeps::Serial(serial) = &mut self.keeps
            && n == 3
            && self.copiers[n].to >> 24 == 13
        {
            match count {
                9 | 73 => serial.width = 6,
                17 | 81 => serial.width = 14,
                _ => {}
            }
        }
        for _ in 0..count {
            let copier = self.copiers[n];
            let value = self.get(copier.from & mask, size);
            self.put(copier.to & mask, size, value);
            self.copiers[n].from = copier.from.wrapping_add(from_step);
            self.copiers[n].to = copier.to.wrapping_add(to_step);
        }
        if control & 0x4000 != 0 {
            self.ask(8 + n);
        }
        if control & 0x200 != 0 && timing != 0 {
            self.copiers[n].count = self.copy_count(n);
            if control >> 5 & 3 == 3 {
                self.copiers[n].to = u32::from(self.io[pair - 3]) | u32::from(self.io[pair - 2]) << 16;
            }
        } else {
            self.io[pair] &= 0x7fff;
            self.copiers[n].on = false;
        }
    }

    fn copy_all(&mut self, timing: u16) {
        for n in 0..4 {
            if self.copiers[n].on && self.io[(0xba + n * 12) / 2] >> 12 & 3 == timing {
                self.copy(n);
            }
        }
    }

    fn clock_timers(&mut self, clocks: u32) {
        let mut over = [0u32; 4];
        for n in 0..4 {
            let timer = &mut self.timers[n];
            if timer.control & 0x80 == 0 {
                continue;
            }
            let steps = if n > 0 && timer.control & 4 != 0 {
                over[n - 1]
            } else {
                let shift = [0, 6, 8, 10][usize::from(timer.control & 3)];
                timer.below += clocks;
                let steps = timer.below >> shift;
                timer.below &= (1 << shift) - 1;
                steps
            };
            timer.count += steps;
            while timer.count >= 0x1_0000 {
                timer.count -= 0x1_0000 - u32::from(timer.reload);
                over[n] += 1;
            }
            if over[n] > 0 && timer.control & 0x40 != 0 {
                self.ask(3 + n);
            }
        }
        // The first two timers say when the next sample is played.
        for player in 0..2 {
            let timer = usize::from(self.io[reg::SOUND] >> (10 + player * 4) & 1);
            for _ in 0..over[timer] {
                if let Some(sample) = self.samples[player].pop_front() {
                    self.level[player] = sample;
                }
                if self.samples[player].len() <= 16 {
                    let port = 0x0400_00a0 + player as u32 * 4;
                    let fills =
                        (1..3).find(|n| self.copiers[*n].on && self.io[(0xba + n * 12) / 2] >> 12 & 3 == 3 && self.copiers[*n].to == port);
                    if let Some(n) = fills {
                        self.copy(n);
                    }
                }
            }
        }
    }

    fn clock_sound(&mut self, clocks: u32) {
        self.sound_left += clocks;
        while self.sound_left >= 16 {
            self.sound_left -= 16;
            self.beat_left += 16;
            if self.beat_left >= 32768 {
                self.beat_left -= 32768;
                self.voices.beat();
            }
            let how = self.io[reg::SOUND];
            let voices = self.voices.levels().map(|level| level * [0.25, 0.5, 1.0, 0.0][usize::from(how & 3)]);
            let mut both = voices;
            for n in 0..2 {
                let level = f32::from(self.level[n]) / 256.0 * if how >> (2 + n) & 1 != 0 { 1.0 } else { 0.5 };
                if how >> (9 + n * 4) & 1 != 0 {
                    both[0] += level;
                }
                if how >> (8 + n * 4) & 1 != 0 {
                    both[1] += level;
                }
            }
            self.mixer.add(both, 1.0);
        }
    }

    /// Time goes by: the timers, the sound and the picture.
    fn advance(&mut self, clocks: u32) {
        self.clock_timers(clocks);
        self.clock_sound(clocks);
        let before = self.dot;
        self.dot += clocks;
        if before < DRAWN && self.dot >= DRAWN {
            if self.line < HEIGHT as u32 {
                self.video.line(&self.io, self.line as usize);
                self.copy_all(2);
            }
            self.io[reg::STATUS] |= 2;
            if self.io[reg::STATUS] & 0x10 != 0 {
                self.ask(1);
            }
        }
        if self.dot >= LINE {
            self.dot -= LINE;
            self.io[reg::STATUS] &= !2;
            self.line += 1;
            if self.line == HEIGHT as u32 {
                self.io[reg::STATUS] |= 1;
                if self.io[reg::STATUS] & 8 != 0 {
                    self.ask(0);
                }
                self.copy_all(1);
            } else if self.line == LINES - 1 {
                self.io[reg::STATUS] &= !1;
            } else if self.line == LINES {
                self.line = 0;
                self.done = true;
                (0..2).for_each(|which| self.video.restart(&self.io, which));
            }
            let same = u32::from(self.io[reg::STATUS] >> 8) == self.line;
            self.io[reg::STATUS] = self.io[reg::STATUS] & !4 | u16::from(same) << 2;
            if same && self.io[reg::STATUS] & 0x20 != 0 {
                self.ask(2);
            }
        }
    }

    /// What the console's ROM does for a call, where that ROM is not there.
    fn answer(&mut self, core: &mut Core, number: u8) {
        let again = |core: &mut Core| {
            core.r[15] = core.r[15].wrapping_sub(if core.thumb() { 2 } else { 4 });
            core.halted = true;
        };
        let [first, second, third, fourth] = [core.r[0], core.r[1], core.r[2], core.r[3]];
        match number {
            1 => {
                for (bit, memory) in [&mut self.slow, &mut self.fast, &mut self.video.palette, &mut self.video.vram, &mut self.video.oam]
                    .into_iter()
                    .enumerate()
                {
                    if first >> bit & 1 != 0 {
                        // The top of the fast memory is the stacks and what the system keeps.
                        let end = if bit == 1 { 0x7e00 } else { memory.len() };
                        memory[..end].fill(0);
                    }
                }
            }
            2 => core.halted = true,
            3 => {
                // Stopped, and off for good if nothing is let wake it.
                core.halted = true;
                self.off = self.io[reg::ENABLED] == 0;
            }
            4 | 5 => {
                // Until one of the interrupts asked for has been: its handler says so in the memory.
                let (fresh, which) = if number == 5 { (true, 1) } else { (first != 0, second & 0x3fff) };
                let seen = le(&self.fast, 0x7ff8, 2);
                if !self.waiting {
                    self.waiting = true;
                    if fresh {
                        set_le(&mut self.fast, 0x7ff8, 2, seen & !which);
                    }
                    self.io[reg::MASTER] = 1;
                    again(core);
                } else if seen & which != 0 {
                    set_le(&mut self.fast, 0x7ff8, 2, seen & !which);
                    self.waiting = false;
                } else {
                    again(core);
                }
            }
            6 | 7 => {
                let (whole, by) = if number == 6 { (first as i32, second as i32) } else { (second as i32, first as i32) };
                if by != 0 {
                    let parts = whole.wrapping_div(by);
                    core.r[0] = parts as u32;
                    core.r[1] = whole.wrapping_rem(by) as u32;
                    core.r[3] = parts.unsigned_abs();
                }
            }
            8 => core.r[0] = u32::from(first.isqrt() as u16),
            // The sum of the console's ROM, which a cartridge may ask for.
            13 => core.r[0] = 0xbaae_187f,
            16 => {
                // Fields of a few bits each made wider, with a number added to them.
                let (count, from_bits, to_bits) = (self.get(third, 2), self.get(third + 2, 1), self.get(third + 3, 1));
                let how = self.get(third + 4, 4);
                let (mut word, mut bits, mut to) = (0u32, 0, second & !3);
                for n in 0..count {
                    let byte = self.get(first.wrapping_add(n), 1);
                    for shift in (0..8).step_by(from_bits.clamp(1, 8) as usize) {
                        let mut field = byte >> shift & ((1 << from_bits.min(8)) - 1);
                        if field != 0 || how >> 31 != 0 {
                            field = field.wrapping_add(how & 0x7fff_ffff);
                        }
                        word |= field.checked_shl(bits).unwrap_or(0);
                        bits += to_bits.max(1);
                        if bits >= 32 {
                            self.put(to, 4, word);
                            (word, bits, to) = (0, 0, to.wrapping_add(4));
                        }
                    }
                }
            }
            31 => {
                // The rate a sample is played at for a key of the music.
                let rate = f64::from(self.get(first.wrapping_add(4), 4));
                let below = (180.0 - f64::from(second as u8) - f64::from(third as u8) / 256.0) / 12.0;
                core.r[0] = (rate / below.exp2()) as u32;
            }
            11 | 12 => {
                // A copy or a fill, of words or of halves.
                let size: u8 = if number == 12 || third >> 26 & 1 != 0 { 4 } else { 2 };
                let count = if number == 12 { (third & 0x1f_ffff).next_multiple_of(8) } else { third & 0x1f_ffff };
                let mask = !(u32::from(size) - 1);
                let mut value = self.get(first & mask, size);
                for n in 0..count {
                    if third >> 24 & 1 == 0 {
                        value = self.get((first & mask).wrapping_add(n * u32::from(size)), size);
                    }
                    self.put((second & mask).wrapping_add(n * u32::from(size)), size, value);
                }
            }
            14 | 15 => {
                // The four numbers that turn and stretch a layer or a sprite.
                let angle = |board: &mut Self, at: u32| f64::from(board.get(at, 2) >> 8) / 128.0 * std::f64::consts::PI;
                let short = |board: &mut Self, at: u32| f64::from(board.get(at, 2) as u16 as i16);
                for n in 0..third {
                    if number == 14 {
                        let from = first.wrapping_add(n * 20);
                        let (sx, sy, turn) = (short(self, from + 12), short(self, from + 14), angle(self, from + 16));
                        let matrix = [sx * turn.cos(), -sx * turn.sin(), sy * turn.sin(), sy * turn.cos()];
                        let (cx, cy) = (f64::from(self.get(from, 4) as i32), f64::from(self.get(from + 4, 4) as i32));
                        let (dx, dy) = (short(self, from + 8), short(self, from + 10));
                        let to = second.wrapping_add(n * 16);
                        (0..4).for_each(|k| self.put(to + k as u32 * 2, 2, matrix[k] as i32 as u32 & 0xffff));
                        self.put(to + 8, 4, (cx - (matrix[0] * dx + matrix[1] * dy)) as i32 as u32);
                        self.put(to + 12, 4, (cy - (matrix[2] * dx + matrix[3] * dy)) as i32 as u32);
                    } else {
                        let from = first.wrapping_add(n * 8);
                        let (sx, sy, turn) = (short(self, from), short(self, from + 2), angle(self, from + 4));
                        let matrix = [sx * turn.cos(), -sx * turn.sin(), sy * turn.sin(), sy * turn.cos()];
                        let to = second.wrapping_add(n * fourth * 4);
                        (0..4).for_each(|k| self.put(to + k as u32 * fourth, 2, matrix[k] as i32 as u32 & 0xffff));
                    }
                }
            }
            17 | 18 | 20 | 21 => {
                // Packed data: bytes that are repeated, or pieces of what came before.
                let size = (self.get(first & !3, 4) >> 8) as usize;
                let mut from = first.wrapping_add(4);
                let mut next = |board: &mut Self| {
                    from = from.wrapping_add(1);
                    board.get(from.wrapping_sub(1), 1) as u8
                };
                let mut out: Vec<u8> = Vec::with_capacity(size);
                while out.len() < size {
                    let flags = next(self);
                    if number >= 20 {
                        let count = usize::from(flags & 0x7f) + if flags & 0x80 != 0 { 3 } else { 1 };
                        let same = if flags & 0x80 != 0 { Some(next(self)) } else { None };
                        (0..count).for_each(|_| out.push(same.unwrap_or_else(|| next(self))));
                        continue;
                    }
                    for bit in (0..8).rev() {
                        if out.len() >= size {
                            break;
                        }
                        if flags >> bit & 1 == 0 {
                            out.push(next(self));
                            continue;
                        }
                        let pair = [next(self), next(self)];
                        let back = (usize::from(pair[0] & 15) << 8 | usize::from(pair[1])) + 1;
                        for _ in 0..usize::from(pair[0] >> 4) + 3 {
                            out.push(if back <= out.len() { out[out.len() - back] } else { 0 });
                        }
                    }
                }
                out.truncate(size);
                if number == 17 || number == 20 {
                    out.iter().enumerate().for_each(|(n, byte)| self.put(second.wrapping_add(n as u32), 1, u32::from(*byte)));
                } else {
                    out.chunks(2).enumerate().for_each(|(n, two)| {
                        self.put(
                            (second & !1).wrapping_add(n as u32 * 2),
                            2,
                            u32::from(two[0]) | u32::from(two.get(1).copied().unwrap_or(0)) << 8,
                        );
                    });
                }
            }
            _ => {}
        }
    }
}

impl arm::Bus for Board {
    fn read(&mut self, at: u32, size: u8) -> u32 {
        self.get(at, size)
    }

    fn write(&mut self, at: u32, size: u8, value: u32) {
        self.put(at, size, value);
    }

    fn fetch(&mut self, at: u32, size: u8) -> u32 {
        match at >> 24 {
            0 if at < 0x4000 => {
                self.last = le(&self.bios, at as usize, size);
                self.last
            }
            2 => le(&self.slow, at as usize & 0x3_ffff, size),
            3 => le(&self.fast, at as usize & 0x7fff, size),
            _ => match self.place(at) {
                Some(place) if place + usize::from(size) <= self.rom.len() => le(&self.rom, place, size),
                _ => self.get(at, size),
            },
        }
    }

    fn clocks(&mut self, at: u32, size: u8) -> u32 {
        match (at >> 24, size) {
            (2, 4) => 6,
            (2, _) => 3,
            (8..14, 4) => 5,
            (8..14, _) => 3,
            _ => 1,
        }
    }

    fn pending(&mut self) -> bool {
        self.io[reg::ENABLED] & self.io[reg::ASKED] & 0x3fff != 0
    }

    fn asked(&mut self) -> bool {
        self.io[reg::MASTER] & 1 != 0 && self.io[reg::ENABLED] & self.io[reg::ASKED] & 0x3fff != 0
    }

    fn call(&mut self, core: &mut Core, number: u8) -> bool {
        // No call of the console: emulators take it for a line of text for their log, the text
        // the first register points at.
        if number == 0xff {
            let text: Vec<u8> = (0..1 << 16).map(|n| self.get(core.r[0].wrapping_add(n), 1) as u8).take_while(|b| *b != 0).collect();
            self.text.push_str(&String::from_utf8_lossy(&text));
            return true;
        }
        if self.own {
            self.answer(core, number);
        }
        self.own
    }
}

/// What stands in for the console's ROM where an interrupt goes: it keeps the registers a
/// handler may change, calls the handler whose address the program left at the top of the fast
/// memory, and goes back.
const INTERRUPT: [u32; 6] = [0xe92d_500f, 0xe3a0_0301, 0xe28f_e000, 0xe510_f004, 0xe8bd_500f, 0xe25e_f004];

pub struct Advance {
    core: Core,
    board: Board,
    trace: Trace,
    keeps: &'static str,
}

fn text(rom: &[u8], from: usize, to: usize) -> String {
    rom[from..to]
        .iter()
        .take_while(|b| **b != 0)
        .map(|b| if b.is_ascii_graphic() { *b as char } else { ' ' })
        .collect::<String>()
        .trim()
        .to_owned()
}

fn checksum(rom: &[u8]) -> u8 {
    rom[0xa0..0xbd].iter().fold(0u8, |sum, byte| sum.wrapping_sub(*byte)).wrapping_sub(0x19)
}

/// The sum in the header, without which the console does not start a cartridge.
pub fn mend(rom: &mut [u8]) {
    if rom.len() >= 0xc0 {
        rom[0xbd] = checksum(rom);
    }
}

impl Advance {
    pub fn new(rom: Vec<u8>, beside: Beside) -> Result<Self, String> {
        if rom.len() < 0xc0 || rom[0xb2] != 0x96 {
            return Err("the ROM does not say that it is of this console".to_owned());
        }
        if rom.len() > 0x200_0000 {
            return Err(format!("{} bytes are more than a cartridge of this console has", rom.len()));
        }
        let (keeps, named) = Keeps::of(&rom, beside.save.as_deref());
        let mut core = Core::default();
        let mut io = vec![0u16; 0x200];
        // Nothing is turned or stretched until a program says so.
        for at in [0x10, 0x13, 0x18, 0x1b] {
            io[at] = 0x100;
        }
        let own = beside.bios.as_ref().is_none_or(|bios| bios.len() != 0x4000);
        let mut bios = beside.bios.filter(|_| !own).unwrap_or_else(|| vec![0; 0x4000]);
        if own {
            for (n, word) in INTERRUPT.iter().enumerate() {
                bios[0x18 + n * 4..0x1c + n * 4].copy_from_slice(&word.to_le_bytes());
            }
            // As the console's ROM leaves it: the stacks, and the program's own mode.
            core.cpsr = 0x1f;
            core.r[13] = 0x0300_7f00;
            core.set_stack(0x12, 0x0300_7fa0);
            core.set_stack(0x13, 0x0300_7fe0);
            core.r[15] = 0x0800_0000;
            io[0x300 / 2] = 1;
            io[0x088 / 2] = 0x200;
        }
        let board = Board {
            bios,
            own,
            rom,
            slow: vec![0; 0x4_0000],
            fast: vec![0; 0x8000],
            io,
            video: Video::default(),
            keeps,
            kept_used: false,
            keys: 0,
            dot: 0,
            line: 0,
            done: false,
            timers: [Timer::default(); 4],
            copiers: [Copier::default(); 4],
            voices: Voices::new(),
            samples: [VecDeque::new(), VecDeque::new()],
            level: [0; 2],
            mixer: Mixer::new(1_048_576.0),
            sound_left: 0,
            beat_left: 0,
            last: 0,
            inside: false,
            waiting: false,
            halt: false,
            off: false,
            text: String::new(),
            tracing: false,
            origins: [Origin::new(0x4_0000), Origin::new(0x8000)],
        };
        Ok(Self { core, board, trace: Trace::default(), keeps: named })
    }

    /// The place in the ROM of an instruction at an address.
    fn place(&self, at: u32) -> Option<usize> {
        self.board.place(at).or_else(|| self.board.origin(at, true))
    }

    fn step(&mut self) {
        let pc = self.core.r[15];
        self.board.inside = pc < 0x4000;
        if self.trace.on() {
            if arm::Bus::asked(&mut self.board) && self.core.cpsr & 0x80 == 0 {
                self.trace.cut();
            } else if !self.core.halted {
                if let Some(place) = self.place(pc) {
                    let address = if pc >> 24 >= 8 { 0x0800_0000 | place as u32 } else { pc };
                    self.trace.note(place, address, u8::from(self.core.thumb()));
                } else {
                    if pc >= 0x4000 {
                        self.trace.note_outside(pc);
                    }
                    self.trace.cut();
                }
            }
        }
        let clocks = self.core.step(&mut self.board);
        if std::mem::take(&mut self.board.halt) {
            self.core.halted = true;
        }
        self.board.advance(if self.core.halted { 16 } else { clocks });
    }

    /// The parts of the ROM that run in one of the memories: where each starts, how long it is,
    /// and its address there.
    fn copied(&self) -> Vec<(usize, usize, u32)> {
        let rom = &self.board.rom;
        let table = arm::table();
        let mut out: Vec<(usize, usize, u32)> = Vec::new();
        for (place, at, mode) in self.trace.ran().filter(|(_, at, _)| at >> 24 < 8) {
            let len = table.isa.read(&rom[place..(place + 8).min(rom.len())], at, mode, 0).map_or(2, |i| i.len);
            match out.last_mut() {
                // What lies between two parts of a piece is its own, if it is not too much.
                Some((start, size, base)) if at.wrapping_sub(*base) as usize == place - *start && place < *start + *size + 0x400 => {
                    *size = (place + len - *start).max(*size);
                }
                _ => out.push((place, len, at)),
            }
        }
        // As far as the copy goes, for what did not run.
        for (start, size, base) in &mut out {
            let same = |away: i64| {
                let at = u32::try_from(i64::from(*base) + away).ok().filter(|at| at >> 24 == *base >> 24);
                at.and_then(|at| self.board.origin(at, false)).is_some_and(|p| p as i64 == *start as i64 + away)
            };
            let before = (1..0x1000i64).take_while(|n| same(-n)).count() & !3;
            let after = (*size as i64..0x8000).take_while(|n| same(*n)).count();
            (*start, *base, *size) = (*start - before, *base - before as u32, *size + before + after);
        }
        out.retain(|(_, size, _)| *size >= 48);
        out.sort_unstable();
        let mut end = 0;
        out.retain_mut(|(start, size, base)| {
            // Whole words, so that what follows a part is where its instructions can be.
            let over = (end.max(*start) - *start).next_multiple_of(4);
            if over >= *size {
                return false;
            }
            (*start, *base, *size) = (*start + over, *base + over as u32, *size - over);
            end = *start + *size;
            true
        });
        out
    }
}

impl Whole for Advance {
    fn frame(&mut self) -> bool {
        self.board.tracing = self.trace.on();
        self.board.done = false;
        while !self.board.done && !self.board.off {
            self.step();
        }
        // The log is the console's text, as an emulator would show it.
        if !self.board.text.is_empty() {
            use std::io::Write;
            let text = std::mem::take(&mut self.board.text);
            let _ = std::io::stdout().write_all(text.as_bytes());
        }
        !self.board.off
    }

    fn picture(&self) -> Frame {
        Frame { width: WIDTH as u32, height: HEIGHT as u32, pixels: self.board.video.pixels.clone() }
    }

    fn sound(&mut self) -> (Vec<[i16; 2]>, u32) {
        (self.board.mixer.take(), RATE)
    }

    fn hold(&mut self, port: usize, state: pad::State) {
        if port != 0 {
            return;
        }
        let order =
            [pad::CROSS, pad::SQUARE | pad::CIRCLE, pad::SELECT, pad::START, pad::RIGHT, pad::LEFT, pad::UP, pad::DOWN, pad::R1, pad::L1];
        self.board.keys = order.iter().enumerate().fold(0, |all, (i, button)| all | u16::from(state.buttons & button != 0) << i);
    }
}

impl Machine for Advance {
    fn console(&self) -> &'static str {
        "gba"
    }

    fn about(&self) -> Vec<(&'static str, String)> {
        let rom = &self.board.rom;
        let sum = rom[0xbd];
        vec![
            ("processor", "ARM7TDMI".to_owned()),
            ("name", text(rom, 0xa0, 0xac)),
            ("product", text(rom, 0xac, 0xb0)),
            ("maker", text(rom, 0xb0, 0xb2)),
            ("version", rom[0xbc].to_string()),
            ("checksum", format!("{sum:#04x}, {}", if sum == checksum(rom) { "which it is" } else { "which it is not" })),
            ("keeps", self.keeps.to_owned()),
            ("system", if self.board.own { "the machine answers the calls itself" } else { "the console's own ROM" }.to_owned()),
        ]
    }

    fn trace(&mut self) -> &mut Trace {
        &mut self.trace
    }

    fn kept(&self) -> Option<Vec<u8>> {
        self.board.kept_used.then(|| self.board.keeps.data().to_vec())
    }

    fn program(&self) -> Program {
        let rom = &self.board.rom;
        let mut regions = Vec::new();
        let mut from = 0;
        let cart = |from: usize, to: usize| Region {
            name: if from == 0 { "cart".to_owned() } else { format!("cart_{from:06x}") },
            at: from,
            len: to - from,
            base: 0x0800_0000 + from as u32,
            cpu: Some(0),
            always: true,
        };
        for (start, size, address) in self.copied() {
            if start > from {
                regions.push(cart(from, start));
            }
            regions.push(Region { name: format!("memory_{start:x}"), at: start, len: size, base: address, cpu: Some(0), always: false });
            from = start + size;
        }
        if from < rom.len() {
            regions.push(cart(from, rom.len()));
        }
        let mut seeds = vec![Seed { at: 0, mode: 0, name: Some("start".to_owned()) }];
        // The handler of the interrupts, which the program names in the memory.
        let handler = le(&self.board.fast, 0x7ffc, 4);
        if let Some(place) = self.place(handler & !1).filter(|place| *place != 0 && self.trace.has(*place)) {
            seeds.push(Seed { at: place, mode: (handler & 1) as u8, name: Some("interrupt".to_owned()) });
        }
        let mut program = Program { cpus: vec![arm::table()], rom: rom.clone(), regions, seeds, seen: Seen::default(), names: &[] };
        program.seen = self.trace.seen(&program);
        program
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A cartridge whose program is the words given, after a header.
    fn rom(program: &[u32]) -> Vec<u8> {
        let mut rom = vec![0; 0x200];
        rom[..4].copy_from_slice(&0xea00_002eu32.to_le_bytes());
        rom[0xb2] = 0x96;
        for (n, word) in program.iter().enumerate() {
            rom[0xc0 + n * 4..0xc4 + n * 4].copy_from_slice(&word.to_le_bytes());
        }
        mend(&mut rom);
        rom
    }

    #[test]
    fn a_program_draws_a_dot_and_waits_for_the_picture() {
        // The third kind of picture with its layer on; a red dot; the interrupt of the picture's
        // end is let in, with a handler that says it was; then the call that waits for it.
        let program = [
            0xe3a0_0301, // r0 = 0x04000000
            0xe59f_1034, // r1 = M32(literals)
            0xe1c0_10b0, // SET16(r0, r1)
            0xe3a0_2406, // r2 = 0x06000000
            0xe3a0_101f, // r1 = 0x1f
            0xe1c2_10b0, // SET16(r2, r1)
            0xe3a0_1008, // r1 = 8
            0xe1c0_10b4, // SET16(r0 + 4, r1)
            0xe3a0_1001, // r1 = 1
            0xe280_2c02, // r2 = r0 + 0x200
            0xe1c2_10b0, // SET16(r2, r1)
            0xe1c2_10b8, // SET16(r2 + 8, r1)
            0xe59f_100c, // r1 = M32(literals + 4)
            0xe500_1004, // SET32(r0 - 4, r1)
            0xef05_0000, // SWI(5)
            0xeaff_fffe, // for (;;) {}
            0x0000_0403,
            0x0800_0108,
            // The handler: says in the register and in the memory that the interrupt was.
            0xe3a0_1001, // r1 = 1
            0xe280_2c02, // r2 = r0 + 0x200
            0xe1c2_10b2, // SET16(r2 + 2, r1)
            0xe500_1008, // SET32(r0 - 8, r1)
            0xe12f_ff1e, // RETURN()
        ];
        let mut machine = Advance::new(rom(&program), Beside::default()).unwrap();
        machine.trace.start(0x200);
        assert!(machine.frame());
        assert_eq!(machine.picture().pixels[..2], [0xff_0000, 0]);
        assert_eq!((machine.core.r[15], machine.board.waiting), (0x0800_00fc, false), "past the call, at the loop");
        let program = machine.program();
        assert!(program.seeds.iter().any(|s| s.at == 0x108 && s.name.as_deref() == Some("interrupt")));
        assert!(program.seen.ran.contains_key(&0xc0) && program.seen.ran.contains_key(&0x108));

        // As C and back it is the same cartridge, and with the color changed its dot is green.
        let out = std::env::temp_dir().join(format!("ra-asm-retro-{}-gba", std::process::id()));
        let _ = std::fs::remove_dir_all(&out);
        std::fs::create_dir_all(&out).unwrap();
        let summary = crate::code::decompile(&program, "gba", &out).unwrap();
        assert_eq!((summary.kept, summary.raw, summary.ran, summary.ran_in_functions), (0, 0, 88, 88));
        let tables = [arm::table()];
        assert!(crate::code::rebuild(&out, &tables).unwrap().1 == program.rom, "it is another ROM");
        let text = std::fs::read_to_string(out.join("cart.c")).unwrap();
        assert!(text.contains("r1 = 0x0000001f;") && text.contains("SWI(0x050000);"), "{text}");
        std::fs::write(out.join("cart.c"), text.replace("r1 = 0x0000001f;", "r1 = 0x000003e0;")).unwrap();
        let (_, mut changed, report) = crate::code::rebuild(&out, &tables).unwrap();
        assert_eq!(report.moved.len(), 0);
        mend(&mut changed);
        let mut machine = Advance::new(changed, Beside::default()).unwrap();
        assert!(machine.frame());
        assert_eq!(machine.picture().pixels[..2], [0x00_ff00, 0]);

        // With a statement more the function is too long for its place, and runs from another.
        std::fs::write(out.join("cart.c"), text.replace("r1 = 0x0000001f;", "r1 = 0x0000001f;\n    r1 = (r1 << 0x05);")).unwrap();
        let (_, mut moved, report) = crate::code::rebuild(&out, &tables).unwrap();
        let _ = std::fs::remove_dir_all(&out);
        assert_eq!(report.moved.len(), 1, "{text}");
        mend(&mut moved);
        let mut machine = Advance::new(moved, Beside::default()).unwrap();
        assert!(machine.frame());
        assert_eq!(machine.picture().pixels[..2], [0x00_ff00, 0]);
    }

    /// The repository's own cartridge, which prints by the log an emulator keeps and ends by the
    /// console's Stop: what it says here is what the same program says everywhere else.
    #[test]
    fn the_cartridge_of_the_test_programs_says_its_text() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata");
        let rom = std::fs::read(root.join("bin/gba.gba")).unwrap();
        let expected = std::fs::read_to_string(root.join("expected/thumb1.txt")).unwrap();
        let mut machine = Advance::new(rom, Beside::default()).unwrap();
        for _ in 0..50_000_000 {
            if machine.board.off {
                break;
            }
            machine.step();
        }
        assert!(machine.board.off, "it did not stop");
        assert_eq!(machine.board.text.replace("\r\n", "\n"), expected.replace("\r\n", "\n"));
    }

    #[test]
    fn a_timer_counts_and_a_copier_copies() {
        let mut machine = Advance::new(rom(&[0xeaff_fffe]), Beside::default()).unwrap();
        let board = &mut machine.board;
        // Every 64 clocks, from 0xfff0, with an interrupt when it is over.
        board.put(0x0400_0100, 4, 0x00c1_fff0);
        board.advance(64 * 15);
        assert_eq!((board.get(0x0400_0100, 2), board.io[reg::ASKED] & 8), (0xffff, 0));
        board.advance(64);
        assert_eq!((board.get(0x0400_0100, 2), board.io[reg::ASKED] & 8), (0xfff0, 8));
        // Four halves from the cartridge to the slow memory, at once.
        board.put(0x0400_00d4, 4, 0x0800_00a0);
        board.put(0x0400_00d8, 4, 0x0200_0010);
        board.put(0x0400_00dc, 4, 0x8000_0004);
        assert_eq!(board.slow[0x10..0x18], board.rom[0xa0..0xa8]);
        assert_eq!(board.get(0x0400_00de, 2) & 0x8000, 0, "it is off when it is done");
    }

    #[test]
    fn the_cartridge_keeps_what_is_written_to_it() {
        let mut flash = Flash { data: vec![0xff; 0x1_0000], state: 0, names: false, erases: false, writes: false, picks: false, half: 0 };
        for (at, value) in [(0x5555, 0xaa), (0x2aaa, 0x55), (0x5555, 0xa0), (0x1234, 0x42), (0x5555, 0xaa), (0x2aaa, 0x55), (0x5555, 0x90)]
        {
            flash.write(at, value);
        }
        assert_eq!((flash.data[0x1234], flash.read(0), flash.read(1)), (0x42, 0x32, 0x1b));
        let mut serial = Serial { data: vec![0; 0x2000], width: 6, given: Vec::new(), out: VecDeque::new() };
        // A write of address 2, then a read of it.
        let bits = |value: u64, count: usize| (0..count).rev().map(move |n| (value >> n & 1) as u8);
        [1, 0].into_iter().chain(bits(2, 6)).chain(bits(0x0123_4567_89ab_cdef, 64)).chain([0]).for_each(|bit| serial.write(bit));
        assert_eq!(serial.data[16..24], [0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef]);
        [1, 1].into_iter().chain(bits(2, 6)).chain([0]).for_each(|bit| serial.write(bit));
        let read: Vec<u8> = (0..68).map(|_| serial.read()).collect();
        assert_eq!(read[4..12], [0, 0, 0, 0, 0, 0, 0, 1]);
        assert_eq!(read[60..68], [1, 1, 1, 0, 1, 1, 1, 1]);
    }

    #[test]
    fn the_sum_is_mended() {
        let mut rom = rom(&[]);
        rom[0xa0] = b'A';
        assert_ne!(rom[0xbd], checksum(&rom));
        mend(&mut rom);
        assert_eq!(rom[0xbd], checksum(&rom));
    }
}
