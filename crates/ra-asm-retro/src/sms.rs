//! The Master System and the Game Gear: a Z80, the picture chip Sega made of the TMS9918, an
//! SN76489, 8 KB of memory, and a cartridge whose three parts are chosen at the end of the memory.
//! A program starts without the console's own ROM, as on a console that has none.

use ra_asm_platform::host::Frame;
use ra_asm_platform::pad;
use ra_asm_platform::play::Whole;

use crate::code::{Program, Region, Seed, Seen};
use crate::psg::{Noise, Psg};
use crate::sound::{Mixer, RATE};
use crate::trace::Trace;
use crate::vdp::{CLOCKS, HEIGHT, Kind, LINES, Vdp, WIDTH};
use crate::z80::{Bus, Core, table};
use crate::{Beside, Machine};

const CLOCK: f64 = 3_579_545.0;
const BANK: usize = 0x4000;
/// What of the picture the Game Gear's screen shows.
const SMALL: (usize, usize, usize, usize) = (48, 24, 160, 144);

struct Board {
    gear: bool,
    rom: Vec<u8>,
    memory: Vec<u8>,
    /// The cartridge's own memory.
    kept: Vec<u8>,
    kept_used: bool,
    /// What is chosen: how the cartridge's memory is seen, and the three banks.
    chosen: [u8; 4],
    video: Vdp,
    sound: Psg,
    /// What the pads' two ports give, and the start button.
    pads: [u8; 2],
    start: bool,
    pause: bool,
    /// The port that says which way the pads' lines go.
    lines: u8,
    clocks: u32,
    /// The program runs in the memory; and it switched between the console's ROM and the slots from
    /// there, which only the console's ROM does: then the image is that, and the slots are empty.
    in_memory: bool,
    inside: bool,
    off: bool,
}

impl Board {
    fn place(&self, at: usize) -> usize {
        // The first kilobyte has the interrupts and stays.
        let bank = if at < 0x400 { 0 } else { usize::from(self.chosen[1 + at / BANK]) };
        (bank * BANK + at % BANK) % self.rom.len()
    }
}

impl Bus for Board {
    fn read(&mut self, at: u16) -> u8 {
        let low = usize::from(at);
        match at {
            0x8000..0xc000 if self.chosen[0] & 8 != 0 => self.kept[usize::from(self.chosen[0] >> 2 & 1) * BANK + low % BANK],
            0..0xc000 if self.off => 0xff,
            0..0xc000 => self.rom[self.place(low)],
            _ => self.memory[low & 0x1fff],
        }
    }

    fn write(&mut self, at: u16, value: u8) {
        let low = usize::from(at);
        match at {
            0x8000..0xc000 if self.chosen[0] & 8 != 0 => {
                self.kept_used = true;
                self.kept[usize::from(self.chosen[0] >> 2 & 1) * BANK + low % BANK] = value;
            }
            0..0xc000 => {}
            _ => {
                self.memory[low & 0x1fff] = value;
                if at >= 0xfffc {
                    self.chosen[low & 3] = value;
                }
            }
        }
    }

    fn input(&mut self, port: u16) -> u8 {
        let port = port as u8;
        match port {
            0 if self.gear => (if self.start { 0x40 } else { 0xc0 }) & 0xdf,
            1..7 if self.gear => 0xff,
            0x40..0x80 if port & 1 == 0 => self.video.counter(),
            0x40..0x80 => (self.clocks * 3 / 4) as u8,
            0x80..0xc0 if port & 1 == 0 => self.video.read_data(),
            0x80..0xc0 => self.video.read_status(),
            0xc0.. if port & 1 == 0 => self.pads[0],
            // The two lines at the top come back as the console drives them.
            0xc0.. => self.pads[1] & 0x3f | (self.lines & 0x20) << 1 | self.lines & 0x80,
            _ => 0xff,
        }
    }

    fn output(&mut self, port: u16, value: u8) {
        let port = port as u8;
        match port {
            6 if self.gear => self.sound.sides = value,
            0x3e => {
                self.inside |= self.in_memory;
                self.off = self.inside && value & 8 != 0;
            }
            0x3f => self.lines = value,
            0x40..0x80 => self.sound.write(value),
            0x80..0xc0 if port & 1 == 0 => self.video.write_data(value),
            0x80..0xc0 => self.video.write_control(value),
            _ => {}
        }
    }

    fn asked(&mut self) -> bool {
        self.video.asks()
    }

    fn urgent(&mut self) -> bool {
        std::mem::take(&mut self.pause)
    }
}

pub struct Master {
    core: Core,
    board: Board,
    mixer: Mixer,
    sound_left: u32,
    trace: Trace,
}

impl Master {
    pub fn new(rom: Vec<u8>, beside: Beside, gear: bool) -> Result<Self, String> {
        if rom.len() % BANK == 512 {
            return Err("the ROM has a copier's header of 512 bytes before it; take that off".to_owned());
        }
        if rom.len() < 0x400 {
            return Err(format!("{} bytes are no ROM of this console", rom.len()));
        }
        let board = Board {
            gear,
            rom,
            memory: vec![0; 0x2000],
            kept: beside.save.filter(|s| s.len() == 0x8000).unwrap_or_else(|| vec![0; 0x8000]),
            kept_used: false,
            chosen: [0, 0, 1, 2],
            video: Vdp::new(if gear { Kind::Gear } else { Kind::Master }),
            sound: Psg::new(Noise::Sixteen),
            pads: [0xff; 2],
            start: false,
            pause: false,
            lines: 0xff,
            clocks: 0,
            in_memory: false,
            inside: false,
            off: false,
        };
        Ok(Self {
            core: Core { sp: 0xdff0, how: 1, ..Core::default() },
            board,
            mixer: Mixer::new(CLOCK / 16.0),
            sound_left: 0,
            trace: Trace::default(),
        })
    }

    fn step(&mut self) {
        self.board.in_memory = self.core.pc >= 0xc000;
        if self.trace.on() && !self.core.halted {
            let pc = self.core.pc;
            if self.board.pause || self.core.enabled && !self.core.held && self.board.asked() {
                self.trace.cut();
            } else if pc < 0xc000 && !(pc >= 0x8000 && self.board.chosen[0] & 8 != 0) {
                self.trace.note(self.board.place(usize::from(pc)), u32::from(pc), 0);
            } else {
                self.trace.note_outside(u32::from(pc));
                self.trace.cut();
            }
        }
        let clocks = self.core.step(&mut self.board);
        self.board.clocks += clocks;
        self.sound_left += clocks;
        while self.sound_left >= 16 {
            self.sound_left -= 16;
            let level = self.board.sound.tick();
            self.mixer.add(level, 1.0);
        }
    }

    /// Where the ROM says what it is, if it does.
    fn header(&self) -> Option<&[u8]> {
        [0x7ff0, 0x3ff0, 0x1ff0].iter().find_map(|at| self.board.rom.get(*at..*at + 16)).filter(|h| h.starts_with(b"TMR SEGA"))
    }
}

impl Whole for Master {
    fn frame(&mut self) -> bool {
        for _ in 0..LINES {
            while self.board.clocks < CLOCKS {
                self.step();
            }
            self.board.clocks -= CLOCKS;
            self.board.video.next_line();
        }
        true
    }

    fn picture(&self) -> Frame {
        let pixels = &self.board.video.pixels;
        if !self.board.gear {
            return Frame { width: WIDTH as u32, height: HEIGHT as u32, pixels: pixels.clone() };
        }
        let (left, top, w, h) = SMALL;
        let pixels = (0..4 * w * h).map(|i| pixels[(top + i / (2 * w) / 2) * WIDTH + left + i % (2 * w) / 2]).collect();
        Frame { width: 2 * w as u32, height: 2 * h as u32, pixels }
    }

    fn sound(&mut self) -> (Vec<[i16; 2]>, u32) {
        (self.mixer.take(), RATE)
    }

    fn hold(&mut self, port: usize, state: pad::State) {
        let order = [pad::UP, pad::DOWN, pad::LEFT, pad::RIGHT, pad::CROSS | pad::SQUARE, pad::CIRCLE];
        let keys = order.iter().enumerate().fold(0u16, |all, (i, button)| all | u16::from(state.buttons & button != 0) << i);
        // The second pad's first two ways are at the top of the first port.
        let both = u16::from_le_bytes(self.board.pads);
        let both = match port {
            0 => both | 0x3f,
            1 => both | 0xfc0,
            _ => return,
        };
        let both = both & !(keys << (6 * port));
        self.board.pads = both.to_le_bytes();
        if port == 0 {
            let start = state.buttons & pad::START != 0;
            self.board.pause |= start && !self.board.start && !self.board.gear;
            self.board.start = start;
        }
    }
}

impl Machine for Master {
    fn console(&self) -> &'static str {
        if self.board.gear { "gg" } else { "sms" }
    }

    fn about(&self) -> Vec<(&'static str, String)> {
        let mut about = vec![("processor", "Z80".to_owned())];
        match self.header() {
            Some(h) => {
                about.push(("product", format!("{:02x}{:02x}{:x}", h[13], h[12], h[14] >> 4)));
                about.push(("checksum", format!("{:#06x}", u16::from_le_bytes([h[10], h[11]]))));
            }
            None => about.push(("header", "none".to_owned())),
        }
        about
    }

    fn trace(&mut self) -> &mut Trace {
        &mut self.trace
    }

    fn kept(&self) -> Option<Vec<u8>> {
        self.board.kept_used.then(|| self.board.kept.clone())
    }

    fn program(&self) -> Program {
        let rom = &self.board.rom;
        let regions = (0..rom.len().div_ceil(BANK))
            .map(|n| {
                let (at, len) = (n * BANK, BANK.min(rom.len() - n * BANK));
                let base = match n {
                    0 => 0,
                    _ => self.trace.base(at, len).map_or(if n == 1 { 0x4000 } else { 0x8000 }, |b| b & 0xc000),
                };
                Region { name: format!("bank{n:02x}"), at, len, base, cpu: Some(0), always: n == 0 || rom.len() <= 3 * BANK }
            })
            .collect();
        let mut seeds = vec![Seed { at: 0, mode: 0, name: Some("start".to_owned()) }];
        seeds.extend([("irq", 0x38), ("pause", 0x66)].iter().filter(|(_, at)| self.trace.has(*at)).map(|(name, at)| Seed {
            at: *at,
            mode: 0,
            name: Some((*name).to_owned()),
        }));
        let mut program = Program { cpus: vec![table()], rom: rom.clone(), regions, seeds, seen: Seen::default(), names: &[] };
        program.seen = self.trace.seen(&program);
        program
    }
}

/// The sum in the header, which the export consoles' own ROM looks at.
pub fn mend(rom: &mut [u8]) {
    let Some(at) = [0x7ff0, 0x3ff0, 0x1ff0].into_iter().find(|at| rom.get(*at..*at + 8) == Some(b"TMR SEGA")) else { return };
    let more = match rom[at + 15] & 15 {
        0xe => 0x1_0000,
        0xf => 0x2_0000,
        0 => 0x4_0000,
        _ => 0,
    };
    let end = if more == 0 { at } else { 0x7ff0 };
    let sum = |bytes: &[u8]| bytes.iter().fold(0u16, |sum, b| sum.wrapping_add(u16::from(*b)));
    let mut all = sum(&rom[..end]);
    if more > 0 {
        let Some(rest) = rom.get(0x8000..more) else { return };
        all = all.wrapping_add(sum(rest));
    }
    rom[at + 10..at + 12].copy_from_slice(&all.to_le_bytes());
}
