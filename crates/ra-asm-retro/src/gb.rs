//! The Game Boy and the Game Boy Color: an SM83, a picture chip that draws lines of tiles and ten
//! sprites on each, four voices, and a cartridge whose chip has the banks and sometimes a clock.
//! There is no boot ROM in it: a program starts with what the console's leaves behind.

use ra_asm_platform::host::Frame;
use ra_asm_platform::pad;
use ra_asm_platform::play::Whole;

use crate::code::{Program, Region, Seed, Seen};
use crate::sm83::{Bus, Core, table};
use crate::sound::{Mixer, RATE};
use crate::trace::Trace;
use crate::{Beside, Machine};

const WIDTH: usize = 160;
const HEIGHT: usize = 144;
/// The dots of a line and of a picture.
const LINE: u32 = 456;
const PICTURE: u64 = LINE as u64 * 154;

mod asks {
    pub(super) const BLANK: u8 = 1;
    pub(super) const STATUS: u8 = 2;
    pub(super) const TIMER: u8 = 4;
    pub(super) const SERIAL: u8 = 8;
    pub(super) const KEYS: u8 = 16;
}

/// The chip of a cartridge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Chip {
    None,
    One,
    Two,
    Three,
    Five,
}

struct Cartridge {
    rom: Vec<u8>,
    ram: Vec<u8>,
    chip: Chip,
    battery: bool,
    clock: bool,
    on: bool,
    low: usize,
    high: usize,
    second: bool,
    /// Where the two parts the processor sees are in the ROM, and the memory's.
    at: [usize; 2],
    ram_at: usize,
    /// The clock's registers, those that were held for reading, and the dots of this second.
    time: [u8; 5],
    held: [u8; 5],
    dots: u32,
}

impl Cartridge {
    fn new(rom: Vec<u8>, save: Option<Vec<u8>>) -> Result<Self, String> {
        if rom.len() < 0x8000 || !rom.len().is_multiple_of(0x4000) {
            return Err(format!("{} bytes are no whole number of its banks", rom.len()));
        }
        let kind = rom[0x147];
        let chip = match kind {
            0 | 8 | 9 => Chip::None,
            1..=3 => Chip::One,
            5 | 6 => Chip::Two,
            0x0f..=0x13 => Chip::Three,
            0x19..=0x1e => Chip::Five,
            _ => return Err(format!("the cartridge's chip {kind:#04x} is not modelled")),
        };
        let size = if chip == Chip::Two { 512 } else { [0, 0x800, 0x2000, 0x8000, 0x2_0000, 0x1_0000][usize::from(rom[0x149].min(5))] };
        let battery = matches!(kind, 3 | 6 | 9 | 0x0f | 0x10 | 0x13 | 0x1b | 0x1e);
        Ok(Self {
            ram: save.filter(|s| s.len() == size).unwrap_or_else(|| vec![0; size]),
            chip,
            battery,
            clock: matches!(kind, 0x0f | 0x10),
            on: chip == Chip::None,
            low: 1,
            high: 0,
            second: false,
            at: [0, 0x4000],
            ram_at: 0,
            time: [0; 5],
            held: [0; 5],
            dots: 0,
            rom,
        })
    }

    fn write(&mut self, at: u16, value: u8) {
        let v = usize::from(value);
        match (self.chip, at >> 13) {
            (Chip::None, _) => {}
            (Chip::Two, 0 | 1) => {
                if at & 0x100 == 0 {
                    self.on = value & 15 == 10;
                } else {
                    self.low = (v & 15).max(1);
                }
            }
            (_, 0) => self.on = value & 15 == 10,
            (Chip::One, 1) => self.low = (v & 31).max(1),
            (Chip::Three, 1) => self.low = (v & 127).max(1),
            (Chip::Five, 1) if at < 0x3000 => self.low = self.low & 0x100 | v,
            (Chip::Five, 1) => self.low = self.low & 0xff | (v & 1) << 8,
            (_, 2) => self.high = v & 15,
            (Chip::One, 3) => self.second = v & 1 != 0,
            (Chip::Three, 3) => self.held = self.time,
            _ => {}
        }
        let banks = self.rom.len() / 0x4000;
        let (first, low) = match self.chip {
            Chip::One => (if self.second { (self.high & 3) << 5 } else { 0 }, self.low | (self.high & 3) << 5),
            _ => (0, self.low),
        };
        self.at = [first % banks * 0x4000, low % banks * 0x4000];
        let ram_bank = match self.chip {
            Chip::One if !self.second => 0,
            Chip::One | Chip::Three => self.high & 3,
            Chip::Five => self.high,
            _ => 0,
        };
        self.ram_at = if self.ram.is_empty() { 0 } else { ram_bank * 0x2000 % self.ram.len() };
    }

    fn clock_register(&self) -> Option<usize> {
        (self.chip == Chip::Three && self.clock && self.high >= 8).then(|| (self.high - 8).min(4))
    }

    fn ram_read(&self, at: u16) -> u8 {
        if !self.on {
            return 0xff;
        }
        if let Some(n) = self.clock_register() {
            return self.held[n];
        }
        let place = self.ram_at + usize::from(at & 0x1fff);
        let high = if self.chip == Chip::Two { 0xf0 } else { 0 };
        if self.ram.is_empty() { 0xff } else { self.ram[place % self.ram.len()] | high }
    }

    fn ram_write(&mut self, at: u16, value: u8) {
        if !self.on {
            return;
        }
        if let Some(n) = self.clock_register() {
            self.time[n] = value;
            return;
        }
        let place = self.ram_at + usize::from(at & 0x1fff);
        if !self.ram.is_empty() {
            let size = self.ram.len();
            self.ram[place % size] = value;
        }
    }

    fn tick(&mut self, dots: u32) {
        self.dots += dots;
        if self.dots < 4_194_304 {
            return;
        }
        self.dots -= 4_194_304;
        if self.time[4] & 0x40 != 0 {
            return;
        }
        for (n, limit) in [(0, 60), (1, 60), (2, 24), (3, 0)] {
            self.time[n] = self.time[n].wrapping_add(1);
            if self.time[n] != limit {
                return;
            }
            self.time[n] = 0;
        }
        let day = self.time[4];
        self.time[4] = if day & 1 == 0 { day | 1 } else { day & !1 | 0x80 };
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct Voice {
    regs: [u8; 5],
    on: bool,
    left: u16,
    volume: u8,
    fade: u8,
    timer: i32,
    at: u8,
}

impl Voice {
    fn frequency(&self) -> u16 {
        u16::from(self.regs[4] & 7) << 8 | u16::from(self.regs[3])
    }
}

/// The four voices, which the console after this one has too.
pub(crate) struct Sound {
    /// The two tones, the wave and the noise.
    voices: [Voice; 4],
    wave: [u8; 16],
    random: u16,
    sweep: u8,
    sweep_on: bool,
    shadow: u16,
    volumes: u8,
    sides: u8,
    on: bool,
    step: u8,
    mixer: Mixer,
}

impl Sound {
    pub(crate) fn new() -> Self {
        Self {
            voices: [Voice::default(); 4],
            wave: [0; 16],
            random: 0x7fff,
            sweep: 0,
            sweep_on: false,
            shadow: 0,
            volumes: 0x77,
            sides: 0xf3,
            on: true,
            step: 0,
            mixer: Mixer::new(1_048_576.0),
        }
    }

    pub(crate) fn read(&self, at: u8) -> u8 {
        const HIDDEN: [u8; 20] =
            [0x80, 0x3f, 0, 0xff, 0xbf, 0xff, 0x3f, 0, 0xff, 0xbf, 0x7f, 0xff, 0x9f, 0xff, 0xbf, 0xff, 0xff, 0, 0, 0xbf];
        match at {
            0x10..0x24 => {
                let n = usize::from(at - 0x10);
                self.voices[n / 5].regs[n % 5] | HIDDEN[n]
            }
            0x24 => self.volumes,
            0x25 => self.sides,
            0x26 => self.voices.iter().enumerate().fold(u8::from(self.on) << 7 | 0x70, |all, (n, v)| all | u8::from(v.on) << n),
            0x30..0x40 => self.wave[usize::from(at & 15)],
            _ => 0xff,
        }
    }

    pub(crate) fn write(&mut self, at: u8, value: u8) {
        match at {
            0x30..0x40 => self.wave[usize::from(at & 15)] = value,
            0x26 => {
                self.on = value & 0x80 != 0;
                if !self.on {
                    self.voices = [Voice::default(); 4];
                    (self.volumes, self.sides) = (0, 0);
                }
            }
            _ if !self.on => {}
            0x24 => self.volumes = value,
            0x25 => self.sides = value,
            0x10..0x24 => {
                let (n, reg) = (usize::from(at - 0x10) / 5, usize::from(at - 0x10) % 5);
                let v = &mut self.voices[n];
                v.regs[reg] = value;
                match reg {
                    1 => v.left = if n == 2 { 256 - u16::from(value) } else { 64 - u16::from(value & 63) },
                    // A voice whose level cannot be anything but zero is off.
                    2 if n != 2 && value & 0xf8 == 0 => v.on = false,
                    0 if n == 2 && value & 0x80 == 0 => v.on = false,
                    4 if value & 0x80 != 0 => self.start(n),
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn period(&self, n: usize) -> i32 {
        let v = &self.voices[n];
        match n {
            3 => {
                let divide = i32::from(v.regs[3] & 7);
                (if divide == 0 { 8 } else { divide * 16 }) << (v.regs[3] >> 4)
            }
            2 => (2048 - i32::from(v.frequency())) * 2,
            _ => (2048 - i32::from(v.frequency())) * 4,
        }
    }

    fn start(&mut self, n: usize) {
        let period = self.period(n);
        let v = &mut self.voices[n];
        v.on = if n == 2 { v.regs[0] & 0x80 != 0 } else { v.regs[2] & 0xf8 != 0 };
        if v.left == 0 {
            v.left = if n == 2 { 256 } else { 64 };
        }
        v.volume = v.regs[2] >> 4;
        v.fade = v.regs[2] & 7;
        v.timer = period;
        match n {
            0 => {
                let how = v.regs[0];
                self.shadow = v.frequency();
                self.sweep = if how >> 4 & 7 == 0 { 8 } else { how >> 4 & 7 };
                self.sweep_on = how & 0x77 != 0;
                if how & 7 != 0 {
                    self.swept();
                }
            }
            2 => v.at = 0,
            3 => self.random = 0x7fff,
            _ => {}
        }
    }

    /// The first voice's next frequency; one that is too high ends it.
    fn swept(&mut self) -> u16 {
        let how = self.voices[0].regs[0];
        let by = self.shadow >> (how & 7);
        let next = if how & 8 != 0 { self.shadow.wrapping_sub(by) } else { self.shadow + by };
        if next > 2047 {
            self.voices[0].on = false;
        }
        next
    }

    /// The 512th part of a second.
    pub(crate) fn beat(&mut self) {
        self.step = (self.step + 1) & 7;
        if self.step & 1 == 0 {
            for v in &mut self.voices {
                if v.regs[4] & 0x40 != 0 && v.left > 0 {
                    v.left -= 1;
                    v.on &= v.left != 0;
                }
            }
        }
        if self.step & 3 == 2 && self.sweep_on && self.voices[0].on {
            self.sweep -= 1;
            if self.sweep == 0 {
                let how = self.voices[0].regs[0];
                self.sweep = if how >> 4 & 7 == 0 { 8 } else { how >> 4 & 7 };
                if how >> 4 & 7 != 0 {
                    let next = self.swept();
                    if next < 2048 && how & 7 != 0 {
                        self.shadow = next;
                        let v = &mut self.voices[0];
                        v.regs[3] = next as u8;
                        v.regs[4] = v.regs[4] & !7 | (next >> 8) as u8;
                        self.swept();
                    }
                }
            }
        }
        if self.step == 7 {
            for n in [0, 1, 3] {
                Self::fade(&mut self.voices[n]);
            }
        }
    }

    fn fade(v: &mut Voice) {
        if v.regs[2] & 7 == 0 {
            return;
        }
        v.fade = v.fade.saturating_sub(1);
        if v.fade == 0 {
            v.fade = v.regs[2] & 7;
            if v.regs[2] & 8 != 0 {
                v.volume = (v.volume + 1).min(15);
            } else {
                v.volume = v.volume.saturating_sub(1);
            }
        }
    }

    /// Four dots.
    fn tick(&mut self) {
        let both = self.levels();
        self.mixer.add(both, 1.0);
    }

    /// Goes on by four dots, and gives what is heard on each side.
    pub(crate) fn levels(&mut self) -> [f32; 2] {
        const DUTY: [u8; 4] = [0b0000_0001, 0b1000_0001, 0b1000_0111, 0b0111_1110];
        let mut both = [0.0f32; 2];
        for n in 0..4 {
            if !self.voices[n].on {
                continue;
            }
            let period = self.period(n);
            let v = &mut self.voices[n];
            v.timer -= 4;
            while v.timer <= 0 {
                v.timer += period;
                v.at = v.at.wrapping_add(1);
                if n == 3 {
                    let bit = (self.random ^ self.random >> 1) & 1;
                    self.random = self.random >> 1 | bit << 14;
                    if v.regs[3] & 8 != 0 {
                        self.random = self.random & !0x40 | bit << 6;
                    }
                }
            }
            let level = match n {
                0 | 1 => (DUTY[usize::from(v.regs[1] >> 6)] >> (7 - (v.at & 7)) & 1) * v.volume,
                2 => {
                    let two = self.wave[usize::from(v.at >> 1 & 15)];
                    let one = if v.at & 1 == 0 { two >> 4 } else { two & 15 };
                    match v.regs[2] >> 5 & 3 {
                        0 => 0,
                        shift => one >> (shift - 1),
                    }
                }
                _ => u8::from(self.random & 1 == 0) * v.volume,
            };
            for (side, out) in both.iter_mut().enumerate() {
                // The left is in the high half of both.
                let shift = 4 * (1 - side);
                if self.sides >> (shift + n) & 1 != 0 {
                    *out += f32::from(level) / 15.0 * f32::from((self.volumes >> shift & 7) + 1) / 8.0 * 0.22;
                }
            }
        }
        both
    }
}

struct Board {
    cart: Cartridge,
    colour: bool,
    video: [Vec<u8>; 2],
    video_bank: usize,
    work: Vec<u8>,
    work_bank: usize,
    sprites: [u8; 0xa0],
    high: [u8; 0x80],
    /// What was written to the registers that are no more than that.
    regs: [u8; 0x80],
    enable: u8,
    asked: u8,
    keys: u8,
    /// The counter that `DIV` is the top of.
    divider: u16,
    fast: bool,
    dots: u64,
    dot: u32,
    line: u8,
    /// The window's own line, once it began in this picture.
    window: Option<u8>,
    status_was: bool,
    drawn: bool,
    copied: bool,
    serial: u32,
    /// What a line at a time is copied by: from, to, and how many pieces are left.
    copy: Option<(u16, u16, u8)>,
    palettes: [[u8; 64]; 2],
    pixels: Vec<u32>,
    shown: Vec<u32>,
    sound: Sound,
    sound_left: u32,
}

mod reg {
    pub(super) const KEYS: usize = 0x00;
    pub(super) const SERIAL_CONTROL: usize = 0x02;
    pub(super) const TIMER: usize = 0x05;
    pub(super) const TIMER_AGAIN: usize = 0x06;
    pub(super) const TIMER_CONTROL: usize = 0x07;
    pub(super) const LCDC: usize = 0x40;
    pub(super) const STAT: usize = 0x41;
    pub(super) const SCY: usize = 0x42;
    pub(super) const SCX: usize = 0x43;
    pub(super) const LYC: usize = 0x45;
    pub(super) const BGP: usize = 0x47;
    pub(super) const WY: usize = 0x4a;
    pub(super) const WX: usize = 0x4b;
}

impl Board {
    /// A cycle of the processor: four of its clocks, which are two dots when it runs fast.
    fn tick(&mut self) {
        let dots = if self.fast { 2 } else { 4 };
        self.dots += u64::from(dots);
        let before = self.divider;
        self.divider = before.wrapping_add(4);
        self.fell(before, self.divider);
        if self.serial > 0 {
            self.serial -= 1;
            if self.serial == 0 {
                self.regs[0x01] = 0xff;
                self.regs[reg::SERIAL_CONTROL] &= 0x7f;
                self.asked |= asks::SERIAL;
            }
        }
        self.sound_left += dots;
        if self.sound_left >= 4 {
            self.sound_left -= 4;
            self.sound.tick();
        }
        self.cart.tick(dots);
        if self.regs[reg::LCDC] & 0x80 != 0 {
            self.picture(dots);
        }
    }

    /// What goes by the bits of the divider that became zero.
    fn fell(&mut self, before: u16, after: u16) {
        let fell = before & !after;
        let control = self.regs[reg::TIMER_CONTROL];
        if control & 4 != 0 && fell & [0x200, 8, 0x20, 0x80][usize::from(control & 3)] != 0 {
            let (next, over) = self.regs[reg::TIMER].overflowing_add(1);
            self.regs[reg::TIMER] = if over { self.regs[reg::TIMER_AGAIN] } else { next };
            if over {
                self.asked |= asks::TIMER;
            }
        }
        if fell & if self.fast { 0x2000 } else { 0x1000 } != 0 {
            self.sound.beat();
        }
    }

    fn mode(&self) -> u8 {
        match self.dot {
            _ if self.regs[reg::LCDC] & 0x80 == 0 => 0,
            _ if self.line >= 144 => 1,
            0..80 => 2,
            80..252 => 3,
            _ => 0,
        }
    }

    fn status(&mut self) {
        let how = self.regs[reg::STAT];
        let same = self.line == self.regs[reg::LYC];
        let on = how & 0x40 != 0 && same
            || match self.mode() {
                0 => how & 8 != 0,
                1 => how & 0x10 != 0,
                2 => how & 0x20 != 0,
                _ => false,
            };
        if on && !self.status_was {
            self.asked |= asks::STATUS;
        }
        self.status_was = on;
    }

    fn picture(&mut self, dots: u32) {
        self.dot += dots;
        if self.dot >= LINE {
            self.dot -= LINE;
            self.line += 1;
            (self.drawn, self.copied) = (false, false);
            if self.line == 144 {
                self.asked |= asks::BLANK;
                self.shown.clone_from(&self.pixels);
            } else if self.line == 154 {
                self.line = 0;
                self.window = None;
            }
        }
        if self.line < 144 {
            if !self.drawn && self.dot >= 92 {
                self.drawn = true;
                self.draw();
            }
            if !self.copied && self.dot >= 252 {
                self.copied = true;
                if let Some((from, to, left)) = self.copy {
                    self.copy_piece(from, to);
                    self.copy = (left > 0).then(|| (from.wrapping_add(16), to.wrapping_add(16), left.wrapping_sub(1)));
                }
            }
        }
        self.status();
    }

    fn copy_piece(&mut self, from: u16, to: u16) {
        for i in 0..16 {
            let value = self.look(from.wrapping_add(i));
            self.video[self.video_bank][usize::from(to.wrapping_add(i) & 0x1fff)] = value;
        }
    }

    fn rgb(&self, sprite: bool, palette: u8, dot: u8) -> u32 {
        if self.colour {
            let at = usize::from(palette * 8 + dot * 2);
            let c = u32::from(u16::from_le_bytes([self.palettes[usize::from(sprite)][at], self.palettes[usize::from(sprite)][at + 1]]));
            let level = |v: u32| (v & 31) * 255 / 31;
            level(c) << 16 | level(c >> 5) << 8 | level(c >> 10)
        } else {
            let shades = self.regs[if sprite { reg::BGP + 1 + usize::from(palette) } else { reg::BGP }];
            [0xf0_f0e0, 0xa8_b0a0, 0x58_6060, 0x10_1818][usize::from(shades >> (2 * dot) & 3)]
        }
    }

    fn draw(&mut self) {
        let control = self.regs[reg::LCDC];
        let y = self.line;
        let mut dots = [0u8; WIDTH];
        let mut front = [false; WIDTH];
        let mut out = [0u32; WIDTH];
        if self.window.is_none() && control & 0x20 != 0 && y >= self.regs[reg::WY] {
            self.window = Some(0);
        }
        let left = usize::from(self.regs[reg::WX]);
        let window = self.window.filter(|_| control & 0x20 != 0 && left <= 166);
        for x in 0..WIDTH {
            let inside = window.filter(|_| x + 7 >= left);
            let (map, tile_x, tile_y) = match inside {
                Some(line) => (control & 0x40, (x + 7 - left) as u8, line),
                None => (control & 8, (x as u8).wrapping_add(self.regs[reg::SCX]), y.wrapping_add(self.regs[reg::SCY])),
            };
            if !self.colour && control & 1 == 0 {
                out[x] = self.rgb(false, 0, 0);
                continue;
            }
            let entry = if map != 0 { 0x1c00 } else { 0x1800 } + usize::from(tile_y >> 3) * 32 + usize::from(tile_x >> 3);
            let tile = self.video[0][entry];
            let how = if self.colour { self.video[1][entry] } else { 0 };
            let row = usize::from(if how & 0x40 != 0 { 7 - (tile_y & 7) } else { tile_y & 7 });
            let at = if control & 0x10 != 0 { usize::from(tile) * 16 } else { (0x1000 + i32::from(tile as i8) * 16) as usize } + row * 2;
            let of = &self.video[usize::from(how >> 3 & 1)];
            let bit = if how & 0x20 != 0 { tile_x & 7 } else { 7 - (tile_x & 7) };
            let dot = of[at] >> bit & 1 | (of[at + 1] >> bit & 1) << 1;
            dots[x] = dot;
            front[x] = how & 0x80 != 0;
            out[x] = self.rgb(false, how & 7, dot);
        }
        if let (Some(line), Some(_)) = (&mut self.window, window) {
            *line += 1;
        }
        if control & 2 != 0 {
            let high = if control & 4 != 0 { 16 } else { 8 };
            let mut list: Vec<[u8; 4]> = self
                .sprites
                .chunks(4)
                .map(|s| [s[0], s[1], s[2], s[3]])
                .filter(|s| (i32::from(s[0]) - 16..i32::from(s[0]) - 16 + high).contains(&i32::from(y)))
                .take(10)
                .collect();
            if !self.colour {
                list.sort_by_key(|s| s[1]);
            }
            let mut taken = [false; WIDTH];
            for [top, side, tile, how] in list {
                let mut row = i32::from(y) + 16 - i32::from(top);
                if how & 0x40 != 0 {
                    row = high - 1 - row;
                }
                let tile = if high == 16 { tile & 0xfe } else { tile };
                let at = usize::from(tile) * 16 + row as usize * 2;
                let of = &self.video[if self.colour { usize::from(how >> 3 & 1) } else { 0 }];
                let (low, second) = (of[at], of[at + 1]);
                for i in 0..8usize {
                    let Some(x) = (usize::from(side) + i).checked_sub(8).filter(|x| *x < WIDTH && !taken[*x]) else { continue };
                    let bit = if how & 0x20 != 0 { i } else { 7 - i };
                    let dot = low >> bit & 1 | (second >> bit & 1) << 1;
                    if dot == 0 {
                        continue;
                    }
                    taken[x] = true;
                    let behind =
                        dots[x] != 0 && if self.colour { control & 1 != 0 && (how & 0x80 != 0 || front[x]) } else { how & 0x80 != 0 };
                    if !behind {
                        out[x] = self.rgb(true, if self.colour { how & 7 } else { how >> 4 & 1 }, dot);
                    }
                }
            }
        }
        self.pixels[usize::from(y) * WIDTH..][..WIDTH].copy_from_slice(&out);
    }

    /// A byte of the memory, read by nobody.
    fn look(&self, at: u16) -> u8 {
        let low = usize::from(at);
        match at {
            0..0x4000 => self.cart.rom[self.cart.at[0] + low],
            0x4000..0x8000 => self.cart.rom[self.cart.at[1] + (low & 0x3fff)],
            0x8000..0xa000 => self.video[self.video_bank][low & 0x1fff],
            0xa000..0xc000 => self.cart.ram_read(at),
            0xc000..0xd000 | 0xe000..0xf000 => self.work[low & 0xfff],
            0xd000..0xe000 | 0xf000..0xfe00 => self.work[self.work_bank * 0x1000 + (low & 0xfff)],
            0xfe00..0xfea0 => self.sprites[low - 0xfe00],
            0xff80..=0xfffe => self.high[low - 0xff80],
            _ => 0xff,
        }
    }

    fn device_read(&mut self, at: u8) -> u8 {
        let kept = self.regs[usize::from(at & 0x7f)];
        match at {
            0x00 => {
                let mut keys = 15;
                if kept & 0x10 == 0 {
                    keys &= !(self.keys & 15);
                }
                if kept & 0x20 == 0 {
                    keys &= !(self.keys >> 4);
                }
                0xc0 | kept & 0x30 | keys
            }
            0x02 => kept | 0x7e,
            0x04 => (self.divider >> 8) as u8,
            0x07 => kept | 0xf8,
            0x0f => self.asked | 0xe0,
            0x10..0x40 => self.sound.read(at),
            0x41 => {
                let on = self.regs[reg::LCDC] & 0x80 != 0;
                0x80 | kept & 0x78 | u8::from(on && self.line == self.regs[reg::LYC]) << 2 | self.mode()
            }
            0x44 => self.line,
            0x4d if self.colour => u8::from(self.fast) << 7 | 0x7e | kept & 1,
            0x4f if self.colour => 0xfe | self.video_bank as u8,
            0x55 if self.colour => self.copy.map_or(0xff, |(_, _, left)| left),
            0x69 | 0x6b if self.colour => {
                let at_colour = self.regs[usize::from(at) - 1];
                self.palettes[usize::from(at == 0x6b)][usize::from(at_colour & 63)]
            }
            0x70 if self.colour => 0xf8 | self.work_bank as u8,
            0x01 | 0x05 | 0x06 | 0x40..=0x4b | 0x68 | 0x6a | 0x6c => kept,
            _ => 0xff,
        }
    }

    fn device_write(&mut self, at: u8, value: u8) {
        let place = usize::from(at & 0x7f);
        match at {
            0x02 => {
                // Nobody is at the other end, who would have to give the clock where this one does not.
                self.serial = if value & 0x81 == 0x81 { 1024 } else { 0 };
                self.regs[place] = value;
            }
            0x04 => {
                let before = std::mem::take(&mut self.divider);
                self.fell(before, 0);
            }
            0x0f => self.asked = value & 31,
            0x10..0x40 => self.sound.write(at, value),
            0x40 => {
                let was = self.regs[place];
                self.regs[place] = value;
                if was & 0x80 != 0 && value & 0x80 == 0 {
                    (self.dot, self.line, self.window, self.drawn) = (0, 0, None, false);
                    let white = if self.colour { 0xff_ffff } else { 0xf0_f0e0 };
                    self.pixels.fill(white);
                    self.shown.fill(white);
                    self.status_was = false;
                }
            }
            0x44 => {}
            0x46 => {
                self.regs[place] = value;
                for i in 0..0xa0 {
                    self.sprites[usize::from(i)] = self.look(u16::from(value) << 8 | i);
                }
            }
            0x4f if self.colour => self.video_bank = usize::from(value & 1),
            0x55 if self.colour => {
                let word = |high: usize| u16::from_be_bytes([self.regs[high], self.regs[high + 1]]) & 0xfff0;
                let (from, to) = (word(0x51), word(0x53) & 0x1fff | 0x8000);
                if value & 0x80 != 0 {
                    self.copy = Some((from, to, value & 0x7f));
                } else if self.copy.take().is_none() {
                    for i in 0..=u16::from(value) {
                        self.copy_piece(from.wrapping_add(16 * i), to.wrapping_add(16 * i));
                        (0..if self.fast { 16 } else { 8 }).for_each(|_| self.tick());
                    }
                }
            }
            0x69 | 0x6b if self.colour => {
                let at_colour = self.regs[place - 1];
                self.palettes[usize::from(at == 0x6b)][usize::from(at_colour & 63)] = value;
                if at_colour & 0x80 != 0 {
                    self.regs[place - 1] = 0x80 | (at_colour + 1) & 63;
                }
            }
            0x70 if self.colour => self.work_bank = usize::from(value & 7).max(1),
            _ => self.regs[place] = value,
        }
    }
}

impl Bus for Board {
    fn read(&mut self, at: u16) -> u8 {
        self.tick();
        match at {
            0xff00..0xff80 => self.device_read(at as u8),
            0xffff => self.enable,
            _ => self.look(at),
        }
    }

    fn write(&mut self, at: u16, value: u8) {
        self.tick();
        let low = usize::from(at);
        match at {
            0..0x8000 => self.cart.write(at, value),
            0x8000..0xa000 => self.video[self.video_bank][low & 0x1fff] = value,
            0xa000..0xc000 => self.cart.ram_write(at, value),
            0xc000..0xd000 | 0xe000..0xf000 => self.work[low & 0xfff] = value,
            0xd000..0xe000 | 0xf000..0xfe00 => self.work[self.work_bank * 0x1000 + (low & 0xfff)] = value,
            0xfe00..0xfea0 => self.sprites[low - 0xfe00] = value,
            0xff00..0xff80 => self.device_write(at as u8, value),
            0xff80..0xffff => self.high[low - 0xff80] = value,
            0xffff => self.enable = value,
            _ => {}
        }
    }

    fn idle(&mut self) {
        self.tick();
    }

    fn asked(&mut self) -> u8 {
        self.asked & self.enable & 31
    }

    fn take(&mut self, bit: u8) {
        self.asked &= !(1 << bit);
    }

    fn stop(&mut self) {
        if self.colour && self.regs[0x4d] & 1 != 0 {
            self.regs[0x4d] = 0;
            self.fast = !self.fast;
        }
    }
}

/// The console.
pub struct GameBoy {
    core: Core,
    board: Board,
    until: u64,
    trace: Trace,
}

impl GameBoy {
    pub fn new(rom: Vec<u8>, beside: Beside) -> Result<Self, String> {
        let cart = Cartridge::new(rom, beside.save)?;
        let colour = cart.rom[0x143] & 0x80 != 0;
        let mut regs = [0; 0x80];
        regs[reg::KEYS] = 0x30;
        regs[reg::LCDC] = 0x91;
        regs[reg::BGP] = 0xfc;
        let board = Board {
            cart,
            colour,
            video: [vec![0; 0x2000], vec![0; 0x2000]],
            video_bank: 0,
            work: vec![0; 0x8000],
            work_bank: 1,
            sprites: [0; 0xa0],
            high: [0; 0x80],
            regs,
            enable: 0,
            asked: 1,
            keys: 0,
            divider: 0xabcc,
            fast: false,
            dots: 0,
            dot: 0,
            line: 0,
            window: None,
            status_was: false,
            drawn: false,
            copied: false,
            serial: 0,
            copy: None,
            palettes: [[0xff; 64]; 2],
            pixels: vec![0xff_ffff; WIDTH * HEIGHT],
            shown: vec![0xff_ffff; WIDTH * HEIGHT],
            sound: Sound::new(),
            sound_left: 0,
        };
        // What the console's own ROM leaves: by these a program knows which console it is in.
        let core = if colour {
            Core { a: 0x11, f: 0x80, r: [0, 0, 0xff, 0x56, 0, 0x0d], sp: 0xfffe, pc: 0x100, ..Core::default() }
        } else {
            Core { a: 0x01, f: 0xb0, r: [0, 0x13, 0, 0xd8, 0x01, 0x4d], sp: 0xfffe, pc: 0x100, ..Core::default() }
        };
        Ok(Self { core, board, until: 0, trace: Trace::default() })
    }

    fn step(&mut self) {
        if self.trace.on() && !self.core.halted {
            let pc = self.core.pc;
            let due = self.core.enabled && self.board.asked() != 0;
            if due {
                self.trace.cut();
            } else if pc < 0x8000 {
                let place = self.board.cart.at[usize::from(pc >> 14)] + usize::from(pc & 0x3fff);
                self.trace.note(place, u32::from(pc), 0);
            } else {
                self.trace.note_outside(u32::from(pc));
                self.trace.cut();
            }
        }
        self.core.step(&mut self.board);
    }
}

impl Whole for GameBoy {
    fn frame(&mut self) -> bool {
        self.until += PICTURE;
        while self.board.dots < self.until {
            self.step();
        }
        !self.core.stuck
    }

    fn picture(&self) -> Frame {
        // Twice as large: it is a small one.
        let (w, h) = (WIDTH as u32 * 2, HEIGHT as u32 * 2);
        let pixels = (0..w * h).map(|i| self.board.shown[(i / w / 2) as usize * WIDTH + (i % w / 2) as usize]).collect();
        Frame { width: w, height: h, pixels }
    }

    fn sound(&mut self) -> (Vec<[i16; 2]>, u32) {
        (self.board.sound.mixer.take(), RATE)
    }

    fn hold(&mut self, port: usize, state: pad::State) {
        if port != 0 {
            return;
        }
        let order = [pad::RIGHT, pad::LEFT, pad::UP, pad::DOWN, pad::CROSS, pad::SQUARE | pad::CIRCLE, pad::SELECT, pad::START];
        let keys = order.iter().enumerate().fold(0, |all, (i, button)| all | u8::from(state.buttons & button != 0) << i);
        if keys & !self.board.keys != 0 {
            self.board.asked |= asks::KEYS;
        }
        self.board.keys = keys;
    }
}

#[rustfmt::skip]
const NAMES: &[(&str, &str)] = &[
    ("rP1", "U8(0xff00)"), ("rSB", "U8(0xff01)"), ("rSC", "U8(0xff02)"), ("rDIV", "U8(0xff04)"),
    ("rTIMA", "U8(0xff05)"), ("rTMA", "U8(0xff06)"), ("rTAC", "U8(0xff07)"), ("rIF", "U8(0xff0f)"),
    ("rNR10", "U8(0xff10)"), ("rNR11", "U8(0xff11)"), ("rNR12", "U8(0xff12)"), ("rNR13", "U8(0xff13)"),
    ("rNR14", "U8(0xff14)"), ("rNR21", "U8(0xff16)"), ("rNR22", "U8(0xff17)"), ("rNR23", "U8(0xff18)"),
    ("rNR24", "U8(0xff19)"), ("rNR30", "U8(0xff1a)"), ("rNR31", "U8(0xff1b)"), ("rNR32", "U8(0xff1c)"),
    ("rNR33", "U8(0xff1d)"), ("rNR34", "U8(0xff1e)"), ("rNR41", "U8(0xff20)"), ("rNR42", "U8(0xff21)"),
    ("rNR43", "U8(0xff22)"), ("rNR44", "U8(0xff23)"), ("rNR50", "U8(0xff24)"), ("rNR51", "U8(0xff25)"),
    ("rNR52", "U8(0xff26)"), ("rLCDC", "U8(0xff40)"), ("rSTAT", "U8(0xff41)"), ("rSCY", "U8(0xff42)"),
    ("rSCX", "U8(0xff43)"), ("rLY", "U8(0xff44)"), ("rLYC", "U8(0xff45)"), ("rDMA", "U8(0xff46)"),
    ("rBGP", "U8(0xff47)"), ("rOBP0", "U8(0xff48)"), ("rOBP1", "U8(0xff49)"), ("rWY", "U8(0xff4a)"),
    ("rWX", "U8(0xff4b)"), ("rKEY1", "U8(0xff4d)"), ("rVBK", "U8(0xff4f)"), ("rHDMA1", "U8(0xff51)"),
    ("rHDMA2", "U8(0xff52)"), ("rHDMA3", "U8(0xff53)"), ("rHDMA4", "U8(0xff54)"), ("rHDMA5", "U8(0xff55)"),
    ("rRP", "U8(0xff56)"), ("rBCPS", "U8(0xff68)"), ("rBCPD", "U8(0xff69)"), ("rOCPS", "U8(0xff6a)"),
    ("rOCPD", "U8(0xff6b)"), ("rSVBK", "U8(0xff70)"), ("rIE", "U8(0xffff)"),
];

impl Machine for GameBoy {
    fn console(&self) -> &'static str {
        "gb"
    }

    fn about(&self) -> Vec<(&'static str, String)> {
        let cart = &self.board.cart;
        let title: String =
            cart.rom[0x134..0x143].iter().take_while(|b| **b != 0).map(|b| char::from(*b)).filter(char::is_ascii_graphic).collect();
        let chip = match cart.chip {
            Chip::None => "none",
            Chip::One => "MBC1",
            Chip::Two => "MBC2",
            Chip::Three if cart.clock => "MBC3 with a clock",
            Chip::Three => "MBC3",
            Chip::Five => "MBC5",
        };
        vec![
            ("title", title),
            ("processor", "SM83".to_owned()),
            ("console", if self.board.colour { "Game Boy Color" } else { "Game Boy" }.to_owned()),
            ("bank chip", chip.to_owned()),
            ("memory", format!("{} KB", cart.ram.len() / 1024)),
            ("battery", if cart.battery { "yes" } else { "no" }.to_owned()),
        ]
    }

    fn trace(&mut self) -> &mut Trace {
        &mut self.trace
    }

    fn kept(&self) -> Option<Vec<u8>> {
        self.board.cart.battery.then(|| self.board.cart.ram.clone())
    }

    fn program(&self) -> Program {
        let rom = &self.board.cart.rom;
        let regions = (0..rom.len() / 0x4000)
            .map(|bank| {
                let base = if bank == 0 { 0 } else { 0x4000 };
                Region { name: format!("bank{bank:02x}"), at: bank * 0x4000, len: 0x4000, base, cpu: Some(0), always: bank == 0 }
            })
            .collect();
        let known = [("vblank", 0x40), ("lcd", 0x48), ("timer", 0x50), ("serial", 0x58), ("joypad", 0x60)];
        let seeds = known
            .iter()
            .filter(|(_, at)| self.trace.has(*at))
            .chain(&[("start", 0x100)])
            .map(|(name, at)| Seed { at: *at, mode: 0, name: Some((*name).to_owned()) })
            .collect();
        let mut program = Program { cpus: vec![table()], rom: rom.clone(), regions, seeds, seen: Seen::default(), names: NAMES };
        program.seen = self.trace.seen(&program);
        program
    }
}

/// The two sums in the header.
pub fn mend(rom: &mut [u8]) {
    if rom.len() < 0x150 {
        return;
    }
    rom[0x14d] = rom[0x134..0x14d].iter().fold(0, |sum: u8, b| sum.wrapping_sub(*b).wrapping_sub(1));
    let all = rom.iter().enumerate().filter(|(i, _)| !matches!(i, 0x14e | 0x14f)).fold(0u16, |sum, (_, b)| sum.wrapping_add(u16::from(*b)));
    rom[0x14e..0x150].copy_from_slice(&all.to_be_bytes());
}
