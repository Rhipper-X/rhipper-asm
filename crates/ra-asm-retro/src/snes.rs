//! The Super Nintendo: a 65816 with 128 KB of memory, eight channels that copy, the picture chips
//! and the sound unit. Cartridges of the two plain maps are known, and the SuperFX in one.

use ra_asm_platform::host::Frame;
use ra_asm_platform::pad;
use ra_asm_platform::play::Whole;

use crate::code::{Program, Region, Seed, Seen};
use crate::snes_sound::{CLOCK as SOUND_CLOCK, Unit};
use crate::snes_video::{Video, WIDTH};
use crate::sound::RATE;
use crate::superfx::SuperFx;
use crate::trace::{Origin, Trace};
use crate::w65816::{Bus, Core, Vector, length, table};
use crate::{Beside, Machine, spc700};

/// The clocks of a second and of a line, and the lines of a picture.
const CLOCK: u64 = 21_477_272;
const LINE: u32 = 1364;
const LINES: u16 = 262;
/// Where in a line the memory is refreshed, and where the picture of it is over.
const REFRESH: u32 = 538;
const DRAWN: u32 = 1104;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Map {
    Low,
    High,
    /// The SuperFX's, which has both.
    Fx,
}

/// What a channel that copies has for its registers, and how far it is with a table.
#[derive(Debug, Clone, Copy, Default)]
struct Channel {
    regs: [u8; 16],
    done: bool,
    now: bool,
}

impl Channel {
    fn pair(&self, at: usize) -> u16 {
        u16::from_le_bytes([self.regs[at], self.regs[at + 1]])
    }

    fn set_pair(&mut self, at: usize, value: u16) {
        self.regs[at..at + 2].copy_from_slice(&value.to_le_bytes());
    }

    /// The registers the bytes of a turn go to, from the one it has.
    fn pattern(&self) -> &'static [u8] {
        [&[0][..], &[0, 1], &[0, 0], &[0, 0, 1, 1], &[0, 1, 2, 3], &[0, 1, 0, 1], &[0, 0], &[0, 0, 1, 1]][usize::from(self.regs[0] & 7)]
    }
}

struct Board {
    rom: Vec<u8>,
    map: Map,
    memory: Vec<u8>,
    kept: Vec<u8>,
    video: Video,
    unit: Unit,
    fx: Option<SuperFx>,
    channels: [Channel; 8],
    tables: u8,
    clock: u64,
    /// Where the beam is, and the next place in the line where something happens.
    across: u32,
    line: u16,
    next: u32,
    frames: u64,
    drawn: bool,
    refreshed: bool,
    enabled: u8,
    /// Where the timer asks, in dots and lines.
    timer: [u16; 2],
    timer_due: bool,
    timer_asks: bool,
    blanked: bool,
    urgent: bool,
    fast: bool,
    window_at: u32,
    factor: u8,
    dividend: u16,
    quotient: u16,
    product: u16,
    pads: [u16; 2],
    read_pads: [u16; 2],
    shifted: [u32; 2],
    strobe: bool,
    open: u8,
    tracing: bool,
    /// The places of the instruction that runs: its bytes are no copy of anything.
    code: std::ops::Range<u32>,
    origin: Origin,
}

/// A place of a ROM whose size is no power of two: its smaller part is there several times.
fn mirrored(at: usize, size: usize) -> usize {
    let whole = size.next_power_of_two();
    let at = at % whole;
    if at < size { at } else { whole / 2 + mirrored(at - whole / 2, size - whole / 2) }
}

impl Board {
    /// The place in the ROM of an address.
    fn place(&self, at: u32) -> Option<usize> {
        let (bank, low) = ((at >> 16) as usize & 0x7f, at as usize & 0xffff);
        let place = match self.map {
            _ if bank >= 0x7e || bank < 0x40 && low < 0x8000 => return None,
            Map::Low if (0x70..0x7e).contains(&bank) && low < 0x8000 && !self.kept.is_empty() => return None,
            Map::Low => bank << 15 | low & 0x7fff,
            Map::High => (bank & 0x3f) << 16 | low,
            Map::Fx if bank < 0x40 => bank << 15 | low & 0x7fff,
            Map::Fx if bank < 0x60 => (bank & 0x1f) << 16 | low,
            Map::Fx => return None,
        };
        Some(mirrored(place, self.rom.len()))
    }

    /// The place of an address in the console's own memory.
    fn within(at: u32) -> Option<usize> {
        match at >> 16 {
            0x7e | 0x7f => Some(at as usize & 0x1_ffff),
            bank if bank & 0x40 == 0 && at & 0xffff < 0x2000 => Some(at as usize & 0x1fff),
            _ => None,
        }
    }

    /// The same in the cartridge's.
    fn saved(&self, at: u32) -> Option<usize> {
        let (bank, low) = ((at >> 16) as usize & 0x7f, at as usize & 0xffff);
        if self.kept.is_empty() {
            return None;
        }
        let place = match self.map {
            Map::Low if (0x70..0x7e).contains(&bank) && low < 0x8000 => (bank - 0x70) << 15 | low,
            Map::High if (0x20..0x40).contains(&bank) && (0x6000..0x8000).contains(&low) => (bank - 0x20) << 13 | low - 0x6000,
            _ => return None,
        };
        Some(place % self.kept.len())
    }

    fn fx_memory(&self, at: u32) -> Option<usize> {
        let fx = self.fx.as_ref()?;
        let (bank, low) = ((at >> 16) as usize & 0x7f, at as usize & 0xffff);
        match bank {
            0x70 | 0x71 => Some(((bank & 1) << 16 | low) % fx.ram.len()),
            0..0x40 if (0x6000..0x8000).contains(&low) => Some(low - 0x6000),
            _ => None,
        }
    }

    fn speed(&self, at: u32) -> u32 {
        let low = at & 0xffff;
        match at >> 16 & 0xff {
            bank if bank & 0x40 == 0 && low < 0x8000 => match low {
                0..0x2000 | 0x6000.. => 8,
                0x4000..0x4200 => 12,
                _ => 6,
            },
            bank if bank >= 0x80 && self.fast => 6,
            _ => 8,
        }
    }

    fn sound(&mut self) {
        self.unit.run((u128::from(self.clock) * SOUND_CLOCK as u128 / u128::from(CLOCK)) as u64);
    }

    fn tick(&mut self, clocks: u32) {
        self.clock += u64::from(clocks);
        self.across += clocks;
        if let Some(fx) = self.fx.as_mut().filter(|f| f.runs()) {
            fx.run(clocks, &self.rom);
        }
        while self.across >= self.next {
            self.event();
        }
    }

    /// Where in the line the timer asks, if it does in this one.
    fn timer_at(&self) -> Option<u32> {
        match self.enabled >> 4 & 3 {
            0 => None,
            1 => Some(u32::from(self.timer[0]) * 4 + 14),
            2 => (self.line == self.timer[1]).then_some(10),
            _ => (self.line == self.timer[1]).then_some(u32::from(self.timer[0]) * 4 + 14),
        }
        .filter(|at| *at < LINE)
    }

    fn settle(&mut self) {
        let timer = self.timer_at().filter(|_| !self.timer_due).unwrap_or(LINE);
        let drawn = if self.drawn { LINE } else { DRAWN };
        let refresh = if self.refreshed { LINE } else { REFRESH };
        self.next = timer.min(drawn).min(refresh);
    }

    fn event(&mut self) {
        if !self.timer_due && self.timer_at().is_some_and(|at| self.across >= at) {
            self.timer_due = true;
            self.timer_asks = true;
        } else if !self.refreshed && self.across >= REFRESH {
            self.refreshed = true;
            self.clock += 40;
            self.across += 40;
        } else if !self.drawn && self.across >= DRAWN {
            self.drawn = true;
            self.settle();
            let height = self.video.height as u16;
            if (1..=height).contains(&self.line) {
                self.video.draw(usize::from(self.line) - 1);
            }
            if self.line <= height {
                self.table_line();
            }
        } else if self.across >= LINE {
            self.across -= LINE;
            self.line += 1;
            (self.drawn, self.refreshed, self.timer_due) = (false, false, false);
            if self.line == LINES {
                self.line = 0;
                self.frames += 1;
                self.blanked = false;
                self.video.over = 0;
                self.video.height = if self.video.tall() { 239 } else { 224 };
                self.settle();
                self.table_start();
            } else if usize::from(self.line) == self.video.height + 1 {
                self.video.blank();
                self.blanked = true;
                self.urgent |= self.enabled & 0x80 != 0;
                if self.enabled & 1 != 0 {
                    self.read_pads = self.pads;
                }
            }
        }
        self.settle();
    }

    /// The tables that change registers between the lines start.
    fn table_start(&mut self) {
        for n in 0..8 {
            // One that is turned on further down goes on with the registers it has then.
            (self.channels[n].done, self.channels[n].now) = (false, false);
            if self.tables >> n & 1 != 0 {
                let start = self.channels[n].pair(2);
                self.channels[n].set_pair(8, start);
                self.table_entry(n);
                self.tick(8);
            }
        }
    }

    fn table_byte(&mut self, n: usize) -> u8 {
        let at = self.channels[n].pair(8);
        self.channels[n].set_pair(8, at.wrapping_add(1));
        self.get(u32::from(self.channels[n].regs[4]) << 16 | u32::from(at))
    }

    fn table_entry(&mut self, n: usize) {
        let count = self.table_byte(n);
        self.channels[n].regs[10] = count;
        self.channels[n].done = count == 0;
        self.channels[n].now = true;
        if self.channels[n].regs[0] & 0x40 != 0 {
            let low = self.table_byte(n);
            let pair = u16::from_le_bytes([low, self.table_byte(n)]);
            self.channels[n].set_pair(5, pair);
        }
    }

    fn table_line(&mut self) {
        for n in 0..8 {
            if self.channels[n].done || self.tables >> n & 1 == 0 {
                continue;
            }
            if self.channels[n].now {
                let c = self.channels[n];
                for more in c.pattern() {
                    let from = if c.regs[0] & 0x40 != 0 {
                        let at = self.channels[n].pair(5);
                        self.channels[n].set_pair(5, at.wrapping_add(1));
                        u32::from(c.regs[7]) << 16 | u32::from(at)
                    } else {
                        let at = self.channels[n].pair(8);
                        self.channels[n].set_pair(8, at.wrapping_add(1));
                        u32::from(c.regs[4]) << 16 | u32::from(at)
                    };
                    let port = 0x2100 | u32::from(c.regs[1].wrapping_add(*more));
                    self.move_byte(from, port, c.regs[0] & 0x80 != 0);
                }
            }
            let count = self.channels[n].regs[10].wrapping_sub(1);
            self.channels[n].regs[10] = count;
            self.channels[n].now = count & 0x80 != 0;
            if count & 0x7f == 0 {
                self.table_entry(n);
            }
            self.tick(8);
        }
    }

    fn move_byte(&mut self, at: u32, port: u32, back: bool) {
        self.tick(8);
        if back {
            let value = self.get(port);
            self.put(at, value, None);
        } else {
            let value = self.get(at);
            let from = if self.tracing { self.place(at).or_else(|| Self::within(at).and_then(|a| self.origin.of(a))) } else { None };
            self.put(port, value, from);
        }
    }

    /// Copies all at once.
    fn copy(&mut self, which: u8) {
        for n in (0..8).filter(|n| which >> n & 1 != 0) {
            self.tick(8);
            let pattern = self.channels[n].pattern();
            let how = self.channels[n].regs[0];
            for turn in 0.. {
                let c = self.channels[n];
                let at = u32::from(c.regs[4]) << 16 | u32::from(c.pair(2));
                let port = 0x2100 | u32::from(c.regs[1].wrapping_add(pattern[turn % pattern.len()]));
                self.move_byte(at, port, how & 0x80 != 0);
                let c = &mut self.channels[n];
                if how & 8 == 0 {
                    c.set_pair(2, c.pair(2).wrapping_add(if how & 0x10 != 0 { 0xffff } else { 1 }));
                }
                c.set_pair(5, c.pair(5).wrapping_sub(1));
                if c.pair(5) == 0 {
                    break;
                }
            }
        }
    }

    /// What is at an address, without the time it takes.
    fn get(&mut self, at: u32) -> u8 {
        if let Some(at) = Self::within(at) {
            return self.memory[at];
        }
        if let Some(place) = self.place(at) {
            if self.fx.as_ref().is_some_and(SuperFx::has_rom) {
                // The ROM is taken; a vector is one of these then.
                return [0, 1, 0, 1, 4, 1, 0, 1, 0, 1, 8, 1, 0, 1, 12, 1][at as usize & 15];
            }
            return self.rom[place];
        }
        if let Some(at) = self.saved(at) {
            return self.kept[at];
        }
        if let (Some(at), Some(fx)) = (self.fx_memory(at), &self.fx) {
            return fx.ram[at];
        }
        if at >> 16 & 0x40 != 0 {
            return self.open;
        }
        let low = at as u16;
        match low {
            0x2137 => {
                self.latch();
                self.open
            }
            0x2134..=0x213f => {
                let value = self.video.read(low as u8, self.open);
                // Which field it is, of two.
                if low == 0x213f { value | (self.frames as u8 & 1) << 7 } else { value }
            }
            0x2140..0x2180 => {
                self.sound();
                self.unit.out[usize::from(low & 3)]
            }
            0x2180 => {
                let value = self.memory[self.window_at as usize];
                self.window_at = (self.window_at + 1) & 0x1_ffff;
                value
            }
            0x3000..0x3300 => self.fx.as_mut().map_or(self.open, |fx| fx.read(low)),
            0x4016 | 0x4017 => {
                let n = usize::from(low & 1);
                let bit = self.shifted[n] >> 31;
                if !self.strobe {
                    self.shifted[n] = self.shifted[n] << 1 | 1;
                }
                self.open & 0xfc | bit as u8 | if n == 1 { 0x1c } else { 0 }
            }
            0x4210 => u8::from(std::mem::take(&mut self.blanked)) << 7 | self.open & 0x70 | 2,
            0x4211 => u8::from(std::mem::take(&mut self.timer_asks)) << 7 | self.open & 0x7f,
            0x4212 => {
                let blank = usize::from(self.line) > self.video.height;
                let busy = blank && usize::from(self.line) <= self.video.height + 3 && self.enabled & 1 != 0;
                let between = self.across < 4 || self.across >= 1096;
                u8::from(blank) << 7 | u8::from(between) << 6 | u8::from(busy) | self.open & 0x3e
            }
            0x4213 => 0xff,
            0x4214 | 0x4215 => self.quotient.to_le_bytes()[usize::from(low & 1)],
            0x4216 | 0x4217 => self.product.to_le_bytes()[usize::from(low & 1)],
            0x4218..=0x421b => self.read_pads[usize::from(low - 0x4218) / 2].to_le_bytes()[usize::from(low & 1)],
            0x421c..=0x421f => 0,
            0x4300..0x4380 => self.channels[usize::from(low >> 4 & 7)].regs[usize::from(low & 15)],
            _ => self.open,
        }
    }

    fn latch(&mut self) {
        self.video.latched = [(self.across / 4) as u16, self.line];
        self.video.latched_now = true;
    }

    /// `from` is the place in the ROM of a byte that a channel copies.
    fn put(&mut self, at: u32, value: u8, from: Option<usize>) {
        if let Some(at) = Self::within(at) {
            self.memory[at] = value;
            if self.tracing {
                self.origin.write(at, value);
            }
            return;
        }
        if let Some(at) = self.saved(at) {
            self.kept[at] = value;
            return;
        }
        if let (Some(at), Some(fx)) = (self.fx_memory(at), &mut self.fx) {
            fx.ram[at] = value;
            return;
        }
        if at >> 16 & 0x40 != 0 {
            return;
        }
        let low = at as u16;
        match low {
            0x2100..=0x2133 => self.video.write(low as u8, value),
            0x2140..0x2180 => {
                self.sound();
                self.unit.into[usize::from(low & 3)] = value;
            }
            0x2180 => {
                let at = self.window_at as usize;
                self.memory[at] = value;
                if self.tracing {
                    match from {
                        Some(_) => self.origin.set(at, from),
                        None => self.origin.write(at, value),
                    }
                }
                self.window_at = (self.window_at + 1) & 0x1_ffff;
            }
            0x2181 => self.window_at = self.window_at & 0x1_ff00 | u32::from(value),
            0x2182 => self.window_at = self.window_at & 0x1_00ff | u32::from(value) << 8,
            0x2183 => self.window_at = self.window_at & 0xffff | u32::from(value & 1) << 16,
            0x3000..0x3300 => {
                if let Some(fx) = &mut self.fx {
                    fx.write(low, value, &self.rom);
                }
            }
            0x4016 => {
                self.strobe = value & 1 != 0;
                if self.strobe {
                    self.shifted = self.pads.map(|p| u32::from(p) << 16 | 0xffff);
                }
            }
            0x4200 => {
                // Turned on after the picture has ended, it asks at once.
                self.urgent |= value & 0x80 != 0 && self.enabled & 0x80 == 0 && self.blanked;
                self.enabled = value;
                if value & 0x30 == 0 {
                    self.timer_asks = false;
                }
                self.timer_moved();
            }
            0x4201 if value & 0x80 == 0 => self.latch(),
            0x4202 => self.factor = value,
            0x4203 => {
                self.product = u16::from(self.factor) * u16::from(value);
                self.quotient = u16::from(value);
            }
            0x4204 => self.dividend = self.dividend & 0xff00 | u16::from(value),
            0x4205 => self.dividend = self.dividend & 0xff | u16::from(value) << 8,
            0x4206 => {
                let by = u16::from(value);
                self.quotient = self.dividend.checked_div(by).unwrap_or(0xffff);
                self.product = self.dividend.checked_rem(by).unwrap_or(self.dividend);
            }
            0x4207..=0x420a => {
                let n = usize::from(low - 0x4207);
                let mut pair = self.timer[n / 2].to_le_bytes();
                pair[n % 2] = if n % 2 == 1 { value & 1 } else { value };
                self.timer[n / 2] = u16::from_le_bytes(pair);
                self.timer_moved();
            }
            0x420b => self.copy(value),
            0x420c => self.tables = value,
            0x420d => self.fast = value & 1 != 0,
            0x4300..0x4380 => self.channels[usize::from(low >> 4 & 7)].regs[usize::from(low & 15)] = value,
            _ => {}
        }
    }

    /// A timer that was put behind the beam waits for the next time round.
    fn timer_moved(&mut self) {
        self.timer_due = self.timer_at().is_some_and(|at| self.across >= at);
        self.settle();
    }
}

impl Bus for Board {
    fn read(&mut self, at: u32) -> u8 {
        self.tick(self.speed(at));
        let value = self.get(at);
        self.open = value;
        if self.tracing && !self.code.contains(&at) {
            let from = self.place(at).or_else(|| Self::within(at).and_then(|a| self.origin.of(a)));
            if let Some(place) = from {
                self.origin.read(place, value);
                self.unit.origin.read(place, value);
            }
        }
        value
    }

    fn write(&mut self, at: u32, value: u8) {
        self.tick(self.speed(at));
        self.open = value;
        self.put(at, value, None);
    }

    fn idle(&mut self) {
        self.tick(6);
    }
}

pub struct Snes {
    core: Core,
    board: Board,
    trace: Trace,
    header: usize,
}

/// How much what is at a place is like a header.
fn likely(rom: &[u8], at: usize) -> i32 {
    let Some(h) = rom.get(at..at + 0x40) else { return -1 };
    let word = |i: usize| u16::from_le_bytes([h[i], h[i + 1]]);
    let sums = word(0x1c) ^ word(0x1e) == 0xffff && word(0x1c) != 0;
    let map = h[0x15] & 0xe0 == 0x20 && (h[0x15] & 1 != 0) == (at > 0x8000);
    let text = h[..0x15].iter().all(|b| (0x20..0x7f).contains(b));
    if word(0x3c) < 0x8000 {
        return -1;
    }
    i32::from(sums) * 4 + i32::from(map) * 2 + i32::from(text)
}

fn header(rom: &[u8]) -> usize {
    if likely(rom, 0xffc0) > likely(rom, 0x7fc0) { 0xffc0 } else { 0x7fc0 }
}

impl Snes {
    pub fn new(rom: Vec<u8>, beside: Beside) -> Result<Self, String> {
        if rom.len() % 0x8000 == 512 {
            return Err("the ROM has a copier's header of 512 bytes before it; take that off".to_owned());
        }
        let header = header(&rom);
        if likely(&rom, header) < 0 {
            return Err(format!("{} bytes without a start are no ROM of this console", rom.len()));
        }
        let (chip, size) = (rom[header + 0x16], rom[header + 0x18]);
        let fx = (0x13..=0x1a).contains(&chip) && rom[header + 0x15] & 15 == 0;
        let memory = |size: usize| beside.save.clone().filter(|s| s.len() == size).unwrap_or_else(|| vec![0; size]);
        let kept = if fx || size == 0 { Vec::new() } else { memory(0x400 << size.min(8)) };
        let map = match (fx, header) {
            (true, _) => Map::Fx,
            (_, 0xffc0) => Map::High,
            _ => Map::Low,
        };
        let mut board = Board {
            rom,
            map,
            memory: vec![0x55; 0x2_0000],
            kept,
            video: Video::new(),
            unit: Unit::new(),
            fx: fx.then(|| SuperFx::new(memory(0x1_0000))),
            channels: [Channel { regs: [0xff; 16], ..Channel::default() }; 8],
            tables: 0,
            clock: 0,
            across: 0,
            line: 0,
            next: REFRESH,
            frames: 0,
            drawn: false,
            refreshed: false,
            enabled: 0,
            timer: [0x1ff; 2],
            timer_due: false,
            timer_asks: false,
            blanked: false,
            urgent: false,
            fast: false,
            window_at: 0,
            factor: 0xff,
            dividend: 0xffff,
            quotient: 0,
            product: 0,
            pads: [0; 2],
            read_pads: [0; 2],
            shifted: [0; 2],
            strobe: false,
            open: 0,
            tracing: false,
            code: 0..0,
            origin: Origin::new(0x2_0000),
        };
        let mut core = Core::default();
        core.reset(&mut board);
        Ok(Self { core, board, trace: Trace::default(), header })
    }

    fn step(&mut self) {
        let board = &mut self.board;
        if std::mem::take(&mut board.urgent) {
            self.trace.cut();
            self.core.interrupt(board, Vector::Nmi);
            return;
        }
        if board.timer_asks || board.fx.as_ref().is_some_and(SuperFx::asks) {
            self.core.waiting = false;
            if self.core.p & 4 == 0 {
                self.trace.cut();
                self.core.interrupt(board, Vector::Irq);
                return;
            }
        }
        if self.trace.on() && !self.core.waiting && !self.core.stopped {
            let at = self.core.at();
            let (place, opcode) = match Board::within(at) {
                Some(a) => (board.origin.around(a), board.memory[a]),
                None => {
                    let place = board.place(at);
                    (place, place.map_or(0, |p| board.rom[p]))
                }
            };
            board.code = at..at + length(opcode, self.core.mode()) as u32;
            match place {
                Some(place) => self.trace.note(place, at, self.core.mode()),
                None => {
                    self.trace.note_outside(at);
                    self.trace.cut();
                }
            }
        }
        self.core.step(board);
    }

    /// The parts of the ROM that run somewhere else: where they start, how long they are, their
    /// address there and the processor.
    fn copied(&self) -> Vec<(usize, usize, u32, usize)> {
        let rom = &self.board.rom;
        let mut out: Vec<(usize, usize, u32, usize)> = Vec::new();
        let here = self.trace.ran().filter(|(_, at, _)| Board::within(*at).is_some());
        let here = here.map(|(place, at, mode)| (place, at, length(rom[place], mode), 0));
        let there = self.board.unit.trace.ran().map(|(place, at, _)| (place, at, spc700::length(rom[place]), 1));
        for (cpu, all) in [(0, here.collect::<Vec<_>>()), (1, there.collect())] {
            let first = out.len();
            for (place, at, len, _) in all {
                match out[first..].last_mut() {
                    // What lies between two parts of a piece is its own, if it is not too much.
                    Some((start, size, base, _)) if at.wrapping_sub(*base) as usize == place - *start && place < *start + *size + 0x400 => {
                        *size = (place + len - *start).max(*size);
                    }
                    _ => out.push((place, len, at, cpu)),
                }
            }
        }
        // As far as the copy goes, for what did not run.
        for (start, size, base, cpu) in &mut out {
            let origin = if *cpu == 0 { &self.board.origin } else { &self.board.unit.origin };
            let same = |away: i64| {
                let at = if *cpu == 0 { Board::within(*base).map(|a| a as i64) } else { Some(i64::from(*base)) };
                let of = at.and_then(|at| usize::try_from(at + away).ok()).and_then(|at| origin.of(at));
                of.is_some_and(|p| p as i64 == *start as i64 + away)
            };
            let before = (1..0x1000i64).take_while(|n| same(-n)).count();
            let after = (*size as i64..0x8000).take_while(|n| same(*n)).count();
            (*start, *base, *size) = (*start - before, *base - before as u32, *size + before + after);
        }
        // A few instructions are what a packed program has as it is, between its marks.
        out.retain(|(_, size, ..)| *size >= 48);
        out.sort_unstable();
        let mut end = 0;
        out.retain_mut(|(start, size, base, _)| {
            let over = end.max(*start) - *start;
            if over >= *size {
                return false;
            }
            (*start, *base, *size) = (*start + over, *base + over as u32, *size - over);
            end = *start + *size;
            true
        });
        out
    }

    /// The banks, as the program mostly sees them.
    fn banks(&self) -> Vec<(usize, usize, u32)> {
        let rom = &self.board.rom;
        let half = 0x8000;
        let plain = |n: usize| match self.board.map {
            Map::High => 0xc0_0000 + (n * half) as u32,
            _ => (n as u32) << 16 | 0x8000,
        };
        // Which of the two times it is there, where the bank itself never ran.
        let fast = rom[self.header + 0x15] & 0x10 != 0;
        let mut out: Vec<(usize, usize, u32)> = Vec::new();
        for n in 0..rom.len().div_ceil(half) {
            let (at, len) = (n * half, half.min(rom.len() - n * half));
            let ran = self.trace.base_where(at, len, |address| Board::within(address).is_none()).map(|b| b & 0xff_8000);
            let base = ran.unwrap_or(plain(n) | if fast && n < 0x80 { 0x80_0000 } else { 0 });
            match out.last_mut() {
                // Two halves that are seen as one.
                Some((_, size, before)) if self.board.map == Map::High && n % 2 == 1 && base == *before + half as u32 => *size += len,
                _ => out.push((at, len, base)),
            }
        }
        out
    }
}

impl Whole for Snes {
    fn frame(&mut self) -> bool {
        self.board.tracing = self.trace.on();
        if self.trace.on() && !self.board.unit.trace.on() {
            self.board.unit.trace.start(self.board.rom.len());
        }
        let frame = self.board.frames;
        while self.board.frames == frame {
            self.step();
        }
        self.board.sound();
        true
    }

    fn picture(&self) -> Frame {
        let height = self.board.video.height;
        Frame { width: WIDTH as u32, height: height as u32, pixels: self.board.video.pixels[..WIDTH * height].to_vec() }
    }

    fn sound(&mut self) -> (Vec<[i16; 2]>, u32) {
        (self.board.unit.mixer.take(), RATE)
    }

    /// The buttons lie as on the pad.
    fn hold(&mut self, port: usize, state: pad::State) {
        let order = [
            pad::R1,
            pad::L1,
            pad::TRIANGLE,
            pad::CIRCLE,
            pad::RIGHT,
            pad::LEFT,
            pad::DOWN,
            pad::UP,
            pad::START,
            pad::SELECT,
            pad::SQUARE,
            pad::CROSS,
        ];
        if let Some(pad) = self.board.pads.get_mut(port) {
            *pad = order.iter().enumerate().fold(0, |all, (i, button)| all | u16::from(state.buttons & button != 0) << (i + 4));
        }
    }
}

#[rustfmt::skip]
const NAMES: &[(&str, &str)] = &[
    ("INIDISP", "B8(0x2100)"), ("OBSEL", "B8(0x2101)"), ("OAMADD", "B16(0x2102)"), ("OAMADDL", "B8(0x2102)"),
    ("OAMADDH", "B8(0x2103)"), ("OAMDATA", "B8(0x2104)"), ("BGMODE", "B8(0x2105)"), ("MOSAIC", "B8(0x2106)"),
    ("BG1SC", "B8(0x2107)"), ("BG2SC", "B8(0x2108)"), ("BG3SC", "B8(0x2109)"), ("BG4SC", "B8(0x210a)"),
    ("BG12NBA", "B8(0x210b)"), ("BG34NBA", "B8(0x210c)"), ("BG1HOFS", "B8(0x210d)"), ("BG1VOFS", "B8(0x210e)"),
    ("BG2HOFS", "B8(0x210f)"), ("BG2VOFS", "B8(0x2110)"), ("BG3HOFS", "B8(0x2111)"), ("BG3VOFS", "B8(0x2112)"),
    ("BG4HOFS", "B8(0x2113)"), ("BG4VOFS", "B8(0x2114)"), ("VMAIN", "B8(0x2115)"), ("VMADD", "B16(0x2116)"),
    ("VMADDL", "B8(0x2116)"), ("VMADDH", "B8(0x2117)"), ("VMDATA", "B16(0x2118)"), ("VMDATAL", "B8(0x2118)"),
    ("VMDATAH", "B8(0x2119)"), ("M7SEL", "B8(0x211a)"), ("M7A", "B8(0x211b)"), ("M7B", "B8(0x211c)"),
    ("M7C", "B8(0x211d)"), ("M7D", "B8(0x211e)"), ("M7X", "B8(0x211f)"), ("M7Y", "B8(0x2120)"),
    ("CGADD", "B8(0x2121)"), ("CGDATA", "B8(0x2122)"), ("W12SEL", "B8(0x2123)"), ("W34SEL", "B8(0x2124)"),
    ("WOBJSEL", "B8(0x2125)"), ("WH0", "B8(0x2126)"), ("WH1", "B8(0x2127)"), ("WH2", "B8(0x2128)"),
    ("WH3", "B8(0x2129)"), ("WBGLOG", "B8(0x212a)"), ("WOBJLOG", "B8(0x212b)"), ("TM", "B8(0x212c)"),
    ("TS", "B8(0x212d)"), ("TMW", "B8(0x212e)"), ("TSW", "B8(0x212f)"), ("CGWSEL", "B8(0x2130)"),
    ("CGADSUB", "B8(0x2131)"), ("COLDATA", "B8(0x2132)"), ("SETINI", "B8(0x2133)"), ("MPYL", "B8(0x2134)"),
    ("MPYM", "B8(0x2135)"), ("MPYH", "B8(0x2136)"), ("SLHV", "B8(0x2137)"), ("OPHCT", "B8(0x213c)"),
    ("OPVCT", "B8(0x213d)"), ("STAT77", "B8(0x213e)"), ("STAT78", "B8(0x213f)"), ("APUIO0", "B8(0x2140)"),
    ("APUIO1", "B8(0x2141)"), ("APUIO2", "B8(0x2142)"), ("APUIO3", "B8(0x2143)"), ("APUIO01", "B16(0x2140)"),
    ("APUIO23", "B16(0x2142)"), ("WMDATA", "B8(0x2180)"), ("WMADD", "B16(0x2181)"), ("WMADDL", "B8(0x2181)"),
    ("WMADDM", "B8(0x2182)"), ("WMADDH", "B8(0x2183)"), ("JOYSER0", "B8(0x4016)"), ("JOYSER1", "B8(0x4017)"),
    ("NMITIMEN", "B8(0x4200)"), ("WRIO", "B8(0x4201)"), ("WRMPYA", "B8(0x4202)"), ("WRMPYB", "B8(0x4203)"),
    ("WRDIV", "B16(0x4204)"), ("WRDIVL", "B8(0x4204)"), ("WRDIVH", "B8(0x4205)"), ("WRDIVB", "B8(0x4206)"),
    ("HTIMEL", "B8(0x4207)"), ("HTIMEH", "B8(0x4208)"), ("VTIMEL", "B8(0x4209)"), ("VTIMEH", "B8(0x420a)"),
    ("MDMAEN", "B8(0x420b)"), ("HDMAEN", "B8(0x420c)"), ("MEMSEL", "B8(0x420d)"), ("RDNMI", "B8(0x4210)"),
    ("TIMEUP", "B8(0x4211)"), ("HVBJOY", "B8(0x4212)"), ("RDDIV", "B16(0x4214)"), ("RDMPY", "B16(0x4216)"),
    ("RDMPYL", "B8(0x4216)"), ("RDMPYH", "B8(0x4217)"), ("JOY1", "B16(0x4218)"), ("JOY1L", "B8(0x4218)"),
    ("JOY1H", "B8(0x4219)"), ("JOY2", "B16(0x421a)"),
];

impl Machine for Snes {
    fn console(&self) -> &'static str {
        "snes"
    }

    fn about(&self) -> Vec<(&'static str, String)> {
        let h = &self.board.rom[self.header..self.header + 0x40];
        let chip = match h[0x16] {
            0..=2 => "none".to_owned(),
            _ if self.board.fx.is_some() => "SuperFX".to_owned(),
            other => format!("{other:#04x}, which is not here"),
        };
        vec![
            ("processors", "65816, SPC700".to_owned()),
            ("title", String::from_utf8_lossy(&h[..0x15]).trim().to_owned()),
            ("map", format!("{:?}, {}", self.board.map, if h[0x15] & 0x10 != 0 { "fast" } else { "slow" })),
            ("chip", chip),
            ("memory", format!("{} bytes", self.board.kept.len())),
            ("checksum", format!("{:#06x}", u16::from_le_bytes([h[0x1e], h[0x1f]]))),
        ]
    }

    fn trace(&mut self) -> &mut Trace {
        &mut self.trace
    }

    fn kept(&self) -> Option<Vec<u8>> {
        match &self.board.fx {
            Some(fx) => Some(fx.ram.clone()),
            None => (!self.board.kept.is_empty()).then(|| self.board.kept.clone()),
        }
    }

    fn program(&self) -> Program {
        let mut regions = Vec::new();
        let copied = self.copied();
        for (at, len, base) in self.banks() {
            let end = at + len;
            let mut from = at;
            let bank = |from: usize, to: usize| Region {
                name: format!(
                    "bank{:02x}{}",
                    base >> 16,
                    if from == at { String::new() } else { format!("_{:04x}", (base as usize + from - at) & 0xffff) }
                ),
                at: from,
                len: to - from,
                base: base + (from - at) as u32,
                cpu: Some(0),
                always: true,
            };
            for (start, size, address, cpu) in &copied {
                // One that goes on in the next bank is cut there, as the banks are.
                let (s, e) = ((*start).max(at), (start + size).min(end));
                if s >= e {
                    continue;
                }
                if s > from {
                    regions.push(bank(from, s));
                }
                let name = format!("{}_{s:x}", if *cpu == 1 { "sound" } else { "memory" });
                regions.push(Region { name, at: s, len: e - s, base: address + (s - start) as u32, cpu: Some(*cpu), always: false });
                from = e;
            }
            if from < end {
                regions.push(bank(from, end));
            }
        }
        let vector = |at: usize| {
            let at = self.header + at;
            self.board.place(u32::from(u16::from_le_bytes([self.board.rom[at], self.board.rom[at + 1]])))
        };
        let mut seeds: Vec<Seed> = Vec::new();
        for (name, at) in [("start", 0x3c), ("nmi", 0x2a), ("irq", 0x2e), ("cop", 0x24), ("brk", 0x26)] {
            let Some(place) = vector(at).filter(|p| at == 0x3c || self.trace.has(*p)) else { continue };
            if seeds.iter().all(|s| s.at != place) {
                seeds.push(Seed { at: place, mode: 3, name: Some(name.to_owned()) });
            }
        }
        let rom = self.board.rom.clone();
        let mut program = Program { cpus: vec![table(), spc700::table()], rom, regions, seeds, seen: Seen::default(), names: NAMES };
        for (cpu, trace) in [(0, &self.trace), (1, &self.board.unit.trace)] {
            let seen = trace.seen(&program);
            let ours = |place: &usize| program.regions[program.region(*place)].cpu == Some(cpu);
            let ran: Vec<_> = seen.ran.into_iter().filter(|(at, _)| ours(at)).collect();
            let went: Vec<_> = seen.went.into_iter().filter(|(at, to)| ours(at) && to.iter().all(&ours)).collect();
            program.seen.ran.extend(ran);
            program.seen.went.extend(went);
        }
        program
    }
}

/// The sum in the header, and its complement.
pub fn mend(rom: &mut [u8]) {
    let at = header(rom) + 0x1c;
    if rom.len() < 0x8000 {
        return;
    }
    rom[at..at + 4].copy_from_slice(&[0xff, 0xff, 0, 0]);
    let whole = rom.len().next_power_of_two();
    let sum = (0..whole).fold(0u16, |sum, i| sum.wrapping_add(u16::from(rom[mirrored(i, rom.len())])));
    rom[at..at + 2].copy_from_slice(&(!sum).to_le_bytes());
    rom[at + 2..at + 4].copy_from_slice(&sum.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rom_of_an_odd_size_is_there_again() {
        // Three parts of four: the last one is there twice.
        assert_eq!([0, 2, 3, 4, 6].map(|i| mirrored(i, 3)), [0, 2, 2, 0, 2]);
        // Two and a half: the half is there four times.
        assert_eq!([8, 9, 10, 11, 12, 15].map(|i| mirrored(i, 10)), [8, 9, 8, 9, 8, 9]);
    }

    #[test]
    fn the_sound_unit_takes_a_program() {
        // Its own ROM's rules: the two bytes it starts with, then an address, bytes, and a start.
        let mut unit = Unit::new();
        unit.run(3000);
        assert_eq!(unit.out[..2], [0xaa, 0xbb]);
        let mut now = 3000;
        let mut say = |unit: &mut Unit, all: [u8; 4]| {
            unit.into = all;
            now += 200;
            unit.run(now);
            unit.out
        };
        say(&mut unit, [0xcc, 1, 0, 3]);
        // MOV 0xf4, #0x5a and a jump to itself.
        for (n, byte) in [0x8f, 0x5a, 0xf4, 0x2f, 0xfe].into_iter().enumerate() {
            assert_eq!(say(&mut unit, [n as u8, byte, 0, 3])[0], n as u8);
        }
        assert_eq!(say(&mut unit, [6, 0, 0, 3])[0], 0x5a);
    }
}
