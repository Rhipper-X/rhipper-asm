//! The NES: a 6502 without decimal mode, a picture chip (PPU) with its own bus to the cartridge,
//! the sound channels beside the processor, and the cartridges' bank chips.

use ra_asm_platform::host::Frame;
use ra_asm_platform::pad;
use ra_asm_platform::play::Whole;

use crate::code::{Program, Region, Seed};
use crate::m6502::{Bus, Core, Kind, table};
use crate::sound::{Mixer, RATE};
use crate::trace::Trace;
use crate::{Beside, Machine};

const CLOCK: f64 = 1_789_773.0;

/// What the television makes of the PPU's 64 colours.
#[rustfmt::skip]
const COLOURS: [u32; 64] = [
    0x626262, 0x001fb2, 0x2404c8, 0x5200b2, 0x730076, 0x800024, 0x730b00, 0x522800,
    0x244400, 0x005700, 0x005c00, 0x005324, 0x003c76, 0x000000, 0x000000, 0x000000,
    0xababab, 0x0d57ff, 0x4b30ff, 0x8a13ff, 0xbc08d6, 0xd21269, 0xc72e00, 0x9d5400,
    0x607b00, 0x209800, 0x00a300, 0x009942, 0x007db4, 0x000000, 0x000000, 0x000000,
    0xffffff, 0x53aeff, 0x9085ff, 0xd365ff, 0xff57ff, 0xff5dcf, 0xff7757, 0xfa9e00,
    0xbdc700, 0x7ae700, 0x43f611, 0x26ef7e, 0x2cd5f6, 0x4e4e4e, 0x000000, 0x000000,
    0xffffff, 0xb6e1ff, 0xced1ff, 0xe9c3ff, 0xffbcff, 0xffbdf4, 0xffc6c3, 0xffd59a,
    0xe9e681, 0xcef481, 0xb6fb9a, 0xa9fac3, 0xa9f0f4, 0xb8b8b8, 0x000000, 0x000000,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mirror {
    Rows,
    Columns,
    Low,
    High,
    Four,
}

/// The cartridge: its ROMs and the chip that says which of them are where.
struct Cartridge {
    chip: u16,
    prg: Vec<u8>,
    chr: Vec<u8>,
    chr_ram: bool,
    ram: Vec<u8>,
    battery: bool,
    /// Where each 8 KB from `8000` and each 1 KB of the PPU's patterns is.
    prg_at: [usize; 4],
    chr_at: [usize; 8],
    mirror: Mirror,
    /// The registers of the chip, whatever they are there.
    regs: [u8; 16],
    shift: u8,
    counter: u8,
    reload: bool,
    irq: bool,
    /// When the PPU's address line 12 was last high, in its dots.
    high_since: u64,
    latch: [bool; 2],
}

impl Cartridge {
    fn new(rom: &[u8], save: Option<Vec<u8>>) -> Result<Self, String> {
        if rom.get(..4) != Some(b"NES\x1a") || rom.len() < 16 {
            return Err("this is no NES ROM with a header".to_owned());
        }
        let trainer = if rom[6] & 4 != 0 { 512 } else { 0 };
        let prg = usize::from(rom[4]) * 0x4000;
        let chr = usize::from(rom[5]) * 0x2000;
        let start = 16 + trainer;
        if rom.len() < start + prg + chr || prg == 0 {
            return Err(format!("the header says {} bytes, and the file has {}", start + prg + chr, rom.len()));
        }
        let old = rom[12..16].iter().any(|b| *b != 0) && rom[7] & 0xc != 8;
        let chip = u16::from(rom[6] >> 4) | if old { 0 } else { u16::from(rom[7] & 0xf0) };
        if ![0, 1, 2, 3, 4, 7, 9, 11, 34, 66, 71].contains(&chip) {
            return Err(format!("the bank chip of this cartridge (mapper {chip}) is not modelled"));
        }
        let mirror = match (rom[6] & 8 != 0, rom[6] & 1 != 0) {
            (true, _) => Mirror::Four,
            (_, true) => Mirror::Columns,
            _ => Mirror::Rows,
        };
        let mut ram = save.unwrap_or_default();
        ram.resize(0x2000, 0);
        let mut cartridge = Self {
            chip,
            prg: rom[start..start + prg].to_vec(),
            chr: if chr == 0 { vec![0; 0x2000] } else { rom[start + prg..start + prg + chr].to_vec() },
            chr_ram: chr == 0,
            ram,
            battery: rom[6] & 2 != 0,
            prg_at: [0; 4],
            chr_at: [0; 8],
            mirror,
            regs: [0; 16],
            shift: 0x10,
            counter: 0,
            reload: false,
            irq: false,
            high_since: 0,
            latch: [false; 2],
        };
        match chip {
            1 => cartridge.regs[0] = 0xc,
            4 => cartridge.regs[..8].copy_from_slice(&[0, 2, 4, 5, 6, 7, 0, 1]),
            _ => {}
        }
        cartridge.map();
        Ok(cartridge)
    }

    /// Works out where everything is from the chip's registers.
    fn map(&mut self) {
        let r = self.regs;
        let n = |v: u8| usize::from(v);
        let (prgs, chrs) = (self.prg.len() / 0x2000, self.chr.len() / 0x400);
        let mut prg = [0, 1, prgs - 2, prgs - 1];
        let mut chr = [0, 1, 2, 3, 4, 5, 6, 7];
        let wide = |chr: &mut [usize; 8], bank: usize| (0..8).for_each(|i| chr[i] = bank * 8 + i);
        match self.chip {
            1 => {
                let high = n(r[1] & 0x10) * 2;
                let bank = n(r[3] & 0xf) * 2;
                prg = match r[0] >> 2 & 3 {
                    0 | 1 => [bank & !3, bank & !3 | 1, bank & !3 | 2, bank & !3 | 3],
                    2 => [0, 1, bank, bank + 1],
                    _ => [bank, bank + 1, (prgs - 2) & 0x1f, (prgs - 1) & 0x1f],
                }
                .map(|p| p + if prgs > 32 { high } else { 0 });
                let (low, up) = if r[0] & 0x10 == 0 { (n(r[1]) & !1, n(r[1]) | 1) } else { (n(r[1]), n(r[2])) };
                for i in 0..4 {
                    chr[i] = low * 4 + i;
                    chr[i + 4] = up * 4 + i;
                }
                self.mirror = [Mirror::Low, Mirror::High, Mirror::Columns, Mirror::Rows][n(r[0] & 3)];
            }
            2 | 71 => (prg[0], prg[1]) = (n(r[0]) * 2, n(r[0]) * 2 + 1),
            3 => wide(&mut chr, n(r[0])),
            4 => {
                let (a, b) = (n(r[6]), n(r[7]));
                prg = if r[8] & 0x40 == 0 { [a, b, prgs - 2, prgs - 1] } else { [prgs - 2, b, a, prgs - 1] };
                let two = |v: u8| [n(v & !1), n(v | 1)];
                let ([a, b], [c, d]) = (two(r[0]), two(r[1]));
                chr = [a, b, c, d, n(r[2]), n(r[3]), n(r[4]), n(r[5])];
                if r[8] & 0x80 != 0 {
                    chr.rotate_left(4);
                }
                if self.mirror != Mirror::Four {
                    self.mirror = if r[9] & 1 == 0 { Mirror::Columns } else { Mirror::Rows };
                }
            }
            7 => {
                prg = std::array::from_fn(|i| n(r[0] & 0xf) * 4 + i);
                self.mirror = if r[0] & 0x10 == 0 { Mirror::Low } else { Mirror::High };
            }
            9 => {
                prg = [n(r[0] & 0xf), prgs - 3, prgs - 2, prgs - 1];
                for i in 0..4 {
                    chr[i] = n(r[1 + usize::from(self.latch[0])]) * 4 + i;
                    chr[i + 4] = n(r[3 + usize::from(self.latch[1])]) * 4 + i;
                }
                self.mirror = if r[5] & 1 == 0 { Mirror::Columns } else { Mirror::Rows };
            }
            11 => {
                prg = std::array::from_fn(|i| n(r[0] & 3) * 4 + i);
                wide(&mut chr, n(r[0] >> 4));
            }
            34 => prg = std::array::from_fn(|i| n(r[0]) * 4 + i),
            66 => {
                prg = std::array::from_fn(|i| n(r[0] >> 4 & 3) * 4 + i);
                wide(&mut chr, n(r[0] & 3));
            }
            _ => {
                if prgs == 2 {
                    prg = [0, 1, 0, 1];
                }
            }
        }
        self.prg_at = prg.map(|p| p % prgs * 0x2000);
        self.chr_at = chr.map(|c| c % chrs * 0x400);
    }

    fn write(&mut self, at: u16, value: u8) {
        if at < 0x8000 {
            self.ram[usize::from(at & 0x1fff)] = value;
            return;
        }
        match self.chip {
            1 => {
                if value & 0x80 != 0 {
                    self.shift = 0x10;
                    self.regs[0] |= 0xc;
                } else {
                    let full = self.shift & 1 != 0;
                    self.shift = self.shift >> 1 | (value & 1) << 4;
                    if full {
                        self.regs[usize::from(at >> 13 & 3)] = self.shift;
                        self.shift = 0x10;
                    }
                }
            }
            4 => match at & 0xe001 {
                0x8000 => self.regs[8] = value,
                0x8001 => self.regs[usize::from(self.regs[8] & 7)] = value,
                0xa000 => self.regs[9] = value,
                0xc000 => self.regs[10] = value,
                0xc001 => {
                    self.reload = true;
                    self.counter = 0;
                }
                0xe000 => {
                    self.regs[11] = 0;
                    self.irq = false;
                }
                0xe001 => self.regs[11] = 1,
                _ => {}
            },
            9 => {
                if at >= 0xa000 {
                    self.regs[usize::from((at >> 12) - 0xa)] = value;
                }
            }
            71 => {
                if at >= 0xc000 {
                    self.regs[0] = value;
                }
            }
            _ => self.regs[0] = value,
        }
        self.map();
    }

    /// The PPU puts an address on its bus.
    fn watch(&mut self, at: u16, dot: u64) {
        match self.chip {
            4 => {
                if at & 0x1000 == 0 {
                    return;
                }
                // The line has to have been low for a while.
                let rose = dot.wrapping_sub(self.high_since) > 10;
                self.high_since = dot;
                if rose {
                    if self.counter == 0 || self.reload {
                        self.counter = self.regs[10];
                        self.reload = false;
                    } else {
                        self.counter -= 1;
                    }
                    if self.counter == 0 && self.regs[11] != 0 {
                        self.irq = true;
                    }
                }
            }
            9 => {
                let side = usize::from(at >> 12 & 1);
                match at & 0xff8 {
                    0xfd8 => self.latch[side] = false,
                    0xfe8 => self.latch[side] = true,
                    _ => return,
                }
                self.map();
            }
            _ => {}
        }
    }

    fn table_at(&self, at: u16) -> usize {
        let (page, place) = (usize::from(at >> 10 & 3), usize::from(at & 0x3ff));
        let page = match self.mirror {
            Mirror::Rows => page >> 1,
            Mirror::Columns => page & 1,
            Mirror::Low => 0,
            Mirror::High => 1,
            Mirror::Four => page,
        };
        page * 0x400 + place
    }

    fn pattern_at(&self, at: u16) -> usize {
        self.chr_at[usize::from(at >> 10 & 7)] + usize::from(at & 0x3ff)
    }
}

#[derive(Clone, Copy, Default)]
struct Sprite {
    low: u8,
    high: u8,
    attributes: u8,
    x: u8,
    first: bool,
}

struct Ppu {
    tables: [u8; 0x1000],
    palette: [u8; 32],
    oam: [u8; 256],
    oam_at: u8,
    ctrl: u8,
    mask: u8,
    status: u8,
    v: u16,
    t: u16,
    fine_x: u8,
    second: bool,
    buffer: u8,
    bus: u8,
    dot: u16,
    line: u16,
    odd: bool,
    now: u64,
    next: [u8; 4],
    patterns: [u16; 2],
    attributes: [u16; 2],
    /// The sprites' pixels of the line, and the sprites of the next.
    front: [u8; 256],
    later: Vec<Sprite>,
    nmi_line: bool,
    nmi: bool,
    pixels: Vec<u32>,
    done: bool,
}

impl Ppu {
    fn new() -> Self {
        Self {
            tables: [0; 0x1000],
            palette: [0; 32],
            oam: [0; 256],
            oam_at: 0,
            ctrl: 0,
            mask: 0,
            status: 0,
            v: 0,
            t: 0,
            fine_x: 0,
            second: false,
            buffer: 0,
            bus: 0,
            dot: 0,
            line: 0,
            odd: false,
            now: 0,
            next: [0; 4],
            patterns: [0; 2],
            attributes: [0; 2],
            front: [0; 256],
            later: Vec::new(),
            nmi_line: false,
            nmi: false,
            pixels: vec![0; 256 * 240],
            done: false,
        }
    }

    fn read(&mut self, cart: &mut Cartridge, at: u16) -> u8 {
        let at = at & 0x3fff;
        cart.watch(at, self.now);
        match at {
            0..0x2000 => cart.chr[cart.pattern_at(at)],
            _ => self.tables[cart.table_at(at)],
        }
    }

    fn colour_at(at: u16) -> usize {
        let at = usize::from(at & 0x1f);
        if at & 0x13 == 0x10 { at & 0xf } else { at }
    }

    fn write_memory(&mut self, cart: &mut Cartridge, value: u8) {
        let at = self.v & 0x3fff;
        cart.watch(at, self.now);
        match at {
            0..0x2000 => {
                if cart.chr_ram {
                    let at = cart.pattern_at(at);
                    cart.chr[at] = value;
                }
            }
            0x2000..0x3f00 => self.tables[cart.table_at(at)] = value,
            _ => self.palette[Self::colour_at(at)] = value & 0x3f,
        }
    }

    fn drawing(&self) -> bool {
        self.mask & 0x18 != 0 && (self.line < 240 || self.line == 261)
    }

    fn step_address(&mut self, cart: &mut Cartridge) {
        if self.drawing() {
            self.next_column();
            self.next_row();
        } else {
            self.v = self.v.wrapping_add(if self.ctrl & 4 == 0 { 1 } else { 32 }) & 0x7fff;
            cart.watch(self.v & 0x3fff, self.now);
        }
    }

    fn register_read(&mut self, cart: &mut Cartridge, at: u16) -> u8 {
        match at & 7 {
            2 => {
                self.bus = self.status & 0xe0 | self.bus & 0x1f;
                // Read as the picture ends, the flag is not seen and does not come.
                if self.line == 241 && self.dot == 1 {
                    self.bus &= 0x7f;
                }
                self.status &= 0x7f;
                self.second = false;
                self.nmi_changed();
            }
            4 => self.bus = self.oam[usize::from(self.oam_at)],
            7 => {
                let at = self.v & 0x3fff;
                let under = self.read(cart, at);
                self.bus = if at >= 0x3f00 { self.palette[Self::colour_at(at)] | self.bus & 0xc0 } else { self.buffer };
                self.buffer = under;
                self.step_address(cart);
            }
            _ => {}
        }
        self.bus
    }

    fn register_write(&mut self, cart: &mut Cartridge, at: u16, value: u8) {
        self.bus = value;
        match at & 7 {
            0 => {
                self.ctrl = value;
                self.t = self.t & 0x73ff | u16::from(value & 3) << 10;
                self.nmi_changed();
            }
            1 => self.mask = value,
            3 => self.oam_at = value,
            4 => {
                let kept = if self.oam_at & 3 == 2 { value & 0xe3 } else { value };
                self.oam[usize::from(self.oam_at)] = kept;
                self.oam_at = self.oam_at.wrapping_add(1);
            }
            5 => {
                if self.second {
                    self.t = self.t & 0x0c1f | u16::from(value & 7) << 12 | u16::from(value >> 3) << 5;
                } else {
                    self.t = self.t & 0x7fe0 | u16::from(value >> 3);
                    self.fine_x = value & 7;
                }
                self.second = !self.second;
            }
            6 => {
                if self.second {
                    self.t = self.t & 0x7f00 | u16::from(value);
                    self.v = self.t;
                    cart.watch(self.v & 0x3fff, self.now);
                } else {
                    self.t = self.t & 0xff | u16::from(value & 0x3f) << 8;
                }
                self.second = !self.second;
            }
            7 => {
                self.write_memory(cart, value);
                self.step_address(cart);
            }
            _ => {}
        }
    }

    fn nmi_changed(&mut self) {
        let line = self.ctrl & self.status & 0x80 != 0;
        self.nmi |= line && !self.nmi_line;
        self.nmi_line = line;
    }

    fn next_column(&mut self) {
        if self.v & 0x1f == 31 {
            self.v = self.v & !0x1f ^ 0x400;
        } else {
            self.v += 1;
        }
    }

    fn next_row(&mut self) {
        if self.v & 0x7000 != 0x7000 {
            self.v += 0x1000;
            return;
        }
        self.v &= 0xfff;
        match self.v >> 5 & 0x1f {
            29 => self.v = self.v & !0x3e0 ^ 0x800,
            31 => self.v &= !0x3e0,
            _ => self.v += 0x20,
        }
    }

    /// One of the eight dots in which the next eight pixels of the background are read.
    fn fetch(&mut self, cart: &mut Cartridge) {
        let row = self.v >> 12 & 7;
        let pattern = |n: u8| u16::from(n) << 4 | row;
        let half = u16::from(self.ctrl & 0x10) << 8;
        match self.dot & 7 {
            1 => {
                for i in 0..2 {
                    self.patterns[i] = self.patterns[i] & 0xff00 | u16::from(self.next[2 + i]);
                    self.attributes[i] = self.attributes[i] & 0xff00 | if self.next[1] >> i & 1 != 0 { 0xff } else { 0 };
                }
                self.next[0] = self.read(cart, 0x2000 | self.v & 0xfff);
            }
            3 => {
                let all = self.read(cart, 0x23c0 | self.v & 0xc00 | self.v >> 4 & 0x38 | self.v >> 2 & 7);
                self.next[1] = all >> (self.v >> 4 & 4 | self.v & 2) & 3;
            }
            5 => self.next[2] = self.read(cart, half | pattern(self.next[0])),
            7 => self.next[3] = self.read(cart, half | pattern(self.next[0]) | 8),
            0 => self.next_column(),
            _ => {}
        }
    }

    /// Finds the sprites of the next line.
    fn find_sprites(&mut self) {
        self.later.clear();
        let tall = if self.ctrl & 0x20 != 0 { 16 } else { 8 };
        for n in 0..64 {
            let y = u16::from(self.oam[n * 4]);
            if self.line < 240 && self.line >= y && self.line < y + tall {
                if self.later.len() == 8 {
                    self.status |= 0x20;
                    break;
                }
                self.later.push(Sprite { low: n as u8, first: n == 0, ..Sprite::default() });
            }
        }
    }

    /// Reads the patterns of one of the eight sprites; the places of those there are not are read
    /// all the same.
    fn fetch_sprite(&mut self, cart: &mut Cartridge, slot: usize) {
        let Some(mut sprite) = self.later.get(slot).copied() else {
            let half = if self.ctrl & 0x20 != 0 { 0x1000 } else { u16::from(self.ctrl & 8) << 9 };
            self.read(cart, half | 0xff0);
            return;
        };
        let entry = usize::from(sprite.low) * 4;
        let [y, tile, attributes, x] = [0, 1, 2, 3].map(|i| self.oam[entry + i]);
        let mut row = self.line.wrapping_sub(u16::from(y)) & 15;
        let tall = self.ctrl & 0x20 != 0;
        if attributes & 0x80 != 0 {
            row = if tall { 15 - row } else { 7 - (row & 7) };
        }
        let at = if tall {
            u16::from(tile & 1) << 12 | u16::from(tile & 0xfe) << 4 | (row & 8) << 1 | row & 7
        } else {
            u16::from(self.ctrl & 8) << 9 | u16::from(tile) << 4 | row
        };
        (sprite.low, sprite.high) = (self.read(cart, at), self.read(cart, at | 8));
        if attributes & 0x40 != 0 {
            (sprite.low, sprite.high) = (sprite.low.reverse_bits(), sprite.high.reverse_bits());
        }
        (sprite.attributes, sprite.x) = (attributes, x);
        self.later[slot] = sprite;
    }

    /// Lays the sprites of the next line beside each other: the first of them at a pixel counts,
    /// even one that is behind the background.
    fn lay_sprites(&mut self) {
        self.front = [0; 256];
        for sprite in self.later.drain(..).rev() {
            for away in 0..8 {
                let colour = sprite.low >> (7 - away) & 1 | (sprite.high >> (7 - away) & 1) << 1;
                if colour != 0
                    && let Some(pixel) = self.front.get_mut(usize::from(sprite.x) + away)
                {
                    *pixel = 0x10 | (sprite.attributes & 3) << 2 | colour | sprite.attributes & 0x20 | u8::from(sprite.first) << 6;
                }
            }
        }
    }

    fn pixel(&mut self) {
        let x = self.dot - 1;
        let mut back = 0;
        if self.mask & 8 != 0 && (x >= 8 || self.mask & 2 != 0) {
            let shift = 15 - u32::from(self.fine_x);
            let bit = |v: u16| (v >> shift & 1) as u8;
            back = bit(self.patterns[0]) | bit(self.patterns[1]) << 1;
            if back != 0 {
                back |= bit(self.attributes[0]) << 2 | bit(self.attributes[1]) << 3;
            }
        }
        let mut colour = back;
        if self.mask & 0x10 != 0 && (x >= 8 || self.mask & 4 != 0) {
            let front = self.front[usize::from(x)];
            if front & 0x40 != 0 && back != 0 && x != 255 {
                self.status |= 0x40;
            }
            if front != 0 && (back == 0 || front & 0x20 == 0) {
                colour = front & 0x1f;
            }
        }
        let mut colour = self.palette[Self::colour_at(u16::from(colour))];
        if self.mask & 0x18 == 0 && self.v & 0x3f00 == 0x3f00 {
            colour = self.palette[Self::colour_at(self.v)];
        }
        if self.mask & 1 != 0 {
            colour &= 0x30;
        }
        let mut shown = COLOURS[usize::from(colour & 0x3f)];
        if self.mask & 0xe0 != 0 {
            // Each of the three bits darkens the other two colours.
            for (bit, shift) in [(0x20, 16), (0x40, 8), (0x80, 0)] {
                if self.mask & (0xe0 & !bit) != 0 {
                    let part = shown >> shift & 0xff;
                    shown = shown & !(0xff << shift) | part * 13 / 16 << shift;
                }
            }
        }
        self.pixels[usize::from(self.line) * 256 + usize::from(x)] = shown;
    }

    fn step(&mut self, cart: &mut Cartridge) {
        self.now += 1;
        self.dot += 1;
        if self.dot == 341 || self.dot == 340 && self.line == 261 && self.odd && self.mask & 0x18 != 0 {
            self.dot = 0;
            self.line += 1;
            if self.line == 262 {
                self.line = 0;
                self.odd = !self.odd;
            }
        }
        match (self.line, self.dot) {
            (241, 1) => {
                self.status |= 0x80;
                self.nmi_changed();
                self.done = true;
            }
            (261, 1) => {
                self.status &= 0x1f;
                self.nmi_changed();
            }
            _ => {}
        }
        if self.line < 240 && (1..=256).contains(&self.dot) {
            self.pixel();
        }
        if !self.drawing() {
            if self.dot == 257 {
                self.front = [0; 256];
                self.later.clear();
            }
            return;
        }
        if matches!(self.dot, 1..=256 | 321..=336) {
            self.patterns = [self.patterns[0] << 1, self.patterns[1] << 1];
            self.attributes = [self.attributes[0] << 1, self.attributes[1] << 1];
            self.fetch(cart);
        }
        match self.dot {
            // The registers take the bytes before the shift of their first pixel.
            256 => self.next_row(),
            257 => {
                self.v = self.v & !0x41f | self.t & 0x41f;
                self.find_sprites();
            }
            260..=320 if self.dot & 7 == 4 => self.fetch_sprite(cart, usize::from(self.dot - 260) / 8),
            280..=304 if self.line == 261 => self.v = self.v & 0x41f | self.t & !0x41f & 0x7fff,
            337 | 339 => {
                if self.dot == 337 {
                    for i in 0..2 {
                        self.patterns[i] = self.patterns[i] & 0xff00 | u16::from(self.next[2 + i]);
                        self.attributes[i] = self.attributes[i] & 0xff00 | if self.next[1] >> i & 1 != 0 { 0xff } else { 0 };
                    }
                    self.lay_sprites();
                }
                self.read(cart, 0x2000 | self.v & 0xfff);
            }
            _ => {}
        }
    }
}

const LENGTHS: [u8; 32] =
    [10, 254, 20, 2, 40, 4, 80, 6, 160, 8, 60, 10, 14, 12, 26, 14, 12, 16, 24, 18, 48, 20, 96, 22, 192, 24, 72, 26, 16, 28, 32, 30];
const NOISE: [u16; 16] = [4, 8, 16, 32, 64, 96, 128, 160, 202, 254, 380, 508, 762, 1016, 2034, 4068];
const DELTA: [u16; 16] = [428, 380, 340, 320, 286, 254, 226, 214, 190, 160, 142, 128, 106, 84, 72, 54];

/// A square, triangle or noise channel.
#[derive(Debug, Clone, Copy, Default)]
struct Channel {
    regs: [u8; 4],
    on: bool,
    length: u8,
    period: u16,
    timer: u16,
    step: u8,
    decay: u8,
    divider: u8,
    start: bool,
    sweep: u8,
    sweep_start: bool,
    linear: u8,
}

impl Channel {
    fn envelope(&mut self) {
        if self.start {
            self.start = false;
            self.decay = 15;
            self.divider = self.regs[0] & 15;
        } else if self.divider == 0 {
            self.divider = self.regs[0] & 15;
            if self.decay > 0 {
                self.decay -= 1;
            } else if self.regs[0] & 0x20 != 0 {
                self.decay = 15;
            }
        } else {
            self.divider -= 1;
        }
    }

    fn volume(&self) -> u8 {
        if self.length == 0 {
            0
        } else if self.regs[0] & 0x10 != 0 {
            self.regs[0] & 15
        } else {
            self.decay
        }
    }

    fn swept(&self, ones: bool) -> u16 {
        let change = self.period >> (self.regs[1] & 7);
        if self.regs[1] & 8 == 0 { self.period + change } else { self.period.saturating_sub(change + u16::from(ones)) }
    }
}

struct Apu {
    squares: [Channel; 2],
    triangle: Channel,
    noise: Channel,
    random: u16,
    /// The channel that plays samples from the memory.
    delta: [u8; 4],
    delta_timer: u16,
    delta_at: u16,
    delta_left: u16,
    delta_byte: Option<u8>,
    delta_shift: u8,
    delta_bits: u8,
    delta_quiet: bool,
    delta_irq: bool,
    level: u8,
    frame: u32,
    five: bool,
    hold_irq: bool,
    frame_irq: bool,
    odd: bool,
    mixer: Mixer,
}

impl Apu {
    fn new() -> Self {
        Self {
            squares: [Channel::default(); 2],
            triangle: Channel::default(),
            noise: Channel { period: NOISE[0], ..Channel::default() },
            random: 1,
            delta: [0; 4],
            delta_timer: DELTA[0],
            delta_at: 0xc000,
            delta_left: 0,
            delta_byte: None,
            delta_shift: 0,
            delta_bits: 8,
            delta_quiet: true,
            delta_irq: false,
            level: 0,
            frame: 0,
            five: false,
            hold_irq: false,
            frame_irq: false,
            odd: false,
            mixer: Mixer::new(CLOCK / 4.0),
        }
    }

    fn write(&mut self, at: u16, value: u8) {
        let reg = usize::from(at & 3);
        match at {
            0x4000..=0x400f => {
                let c = match at >> 2 & 3 {
                    0 => &mut self.squares[0],
                    1 => &mut self.squares[1],
                    2 => &mut self.triangle,
                    _ => &mut self.noise,
                };
                c.regs[reg] = value;
                match reg {
                    1 => c.sweep_start = true,
                    2 if at == 0x400e => c.period = NOISE[usize::from(value & 15)],
                    2 => c.period = c.period & 0x700 | u16::from(value),
                    3 => {
                        if at != 0x400f {
                            c.period = c.period & 0xff | u16::from(value & 7) << 8;
                        }
                        if c.on {
                            c.length = LENGTHS[usize::from(value >> 3)];
                        }
                        c.start = true;
                        if at < 0x4008 {
                            c.step = 0;
                        }
                    }
                    _ => {}
                }
            }
            0x4010..=0x4013 => {
                self.delta[reg] = value;
                if reg == 0 && value & 0x80 == 0 {
                    self.delta_irq = false;
                }
                if reg == 1 {
                    self.level = value & 0x7f;
                }
            }
            0x4015 => {
                let all = self.squares.iter_mut().chain([&mut self.triangle, &mut self.noise]);
                for (i, c) in all.enumerate() {
                    c.on = value >> i & 1 != 0;
                    if !c.on {
                        c.length = 0;
                    }
                }
                self.delta_irq = false;
                if value & 0x10 == 0 {
                    self.delta_left = 0;
                } else if self.delta_left == 0 {
                    self.restart();
                }
            }
            0x4017 => {
                self.five = value & 0x80 != 0;
                self.hold_irq = value & 0x40 != 0;
                if self.hold_irq {
                    self.frame_irq = false;
                }
                self.frame = 0;
                if self.five {
                    self.quarter();
                    self.half();
                }
            }
            _ => {}
        }
    }

    fn restart(&mut self) {
        self.delta_at = 0xc000 | u16::from(self.delta[2]) << 6;
        self.delta_left = u16::from(self.delta[3]) << 4 | 1;
    }

    fn status(&mut self) -> u8 {
        let mut out = u8::from(self.delta_left > 0) << 4 | u8::from(self.frame_irq) << 6 | u8::from(self.delta_irq) << 7;
        for (i, c) in [&self.squares[0], &self.squares[1], &self.triangle, &self.noise].into_iter().enumerate() {
            out |= u8::from(c.length > 0) << i;
        }
        self.frame_irq = false;
        out
    }

    fn quarter(&mut self) {
        self.squares.iter_mut().for_each(Channel::envelope);
        self.noise.envelope();
        let t = &mut self.triangle;
        if t.start {
            t.linear = t.regs[0] & 0x7f;
        } else if t.linear > 0 {
            t.linear -= 1;
        }
        if t.regs[0] & 0x80 == 0 {
            t.start = false;
        }
    }

    fn half(&mut self) {
        for (i, c) in self.squares.iter_mut().enumerate() {
            if c.length > 0 && c.regs[0] & 0x20 == 0 {
                c.length -= 1;
            }
            let to = c.swept(i == 0);
            if c.sweep == 0 && c.regs[1] & 0x80 != 0 && c.regs[1] & 7 != 0 && c.period >= 8 && to < 0x800 {
                c.period = to;
            }
            if c.sweep == 0 || c.sweep_start {
                c.sweep = c.regs[1] >> 4 & 7;
                c.sweep_start = false;
            } else {
                c.sweep -= 1;
            }
        }
        if self.triangle.length > 0 && self.triangle.regs[0] & 0x80 == 0 {
            self.triangle.length -= 1;
        }
        if self.noise.length > 0 && self.noise.regs[0] & 0x20 == 0 {
            self.noise.length -= 1;
        }
    }

    /// A cycle of the processor. Gives the address of a byte of the samples when one is needed.
    fn step(&mut self) -> Option<u16> {
        self.frame += 1;
        match (self.frame, self.five) {
            (7457 | 22371, _) => self.quarter(),
            (14913, _) | (29829, false) | (37281, true) => {
                self.quarter();
                self.half();
                if self.frame == 29829 {
                    self.frame_irq |= !self.hold_irq;
                    self.frame = 0;
                } else if self.frame == 37281 {
                    self.frame = 0;
                }
            }
            _ => {}
        }
        self.odd = !self.odd;
        if self.odd {
            for c in &mut self.squares {
                if c.timer == 0 {
                    c.timer = c.period;
                    c.step = c.step.wrapping_sub(1) & 7;
                } else {
                    c.timer -= 1;
                }
            }
        }
        if self.triangle.timer == 0 {
            self.triangle.timer = self.triangle.period;
            // Too high to hear: the channel would only hiss.
            if self.triangle.length > 0 && self.triangle.linear > 0 && self.triangle.period > 1 {
                self.triangle.step = self.triangle.step.wrapping_add(1) & 31;
            }
        } else {
            self.triangle.timer -= 1;
        }
        if self.noise.timer <= 1 {
            self.noise.timer = self.noise.period;
            let other = if self.noise.regs[2] & 0x80 != 0 { 6 } else { 1 };
            let bit = (self.random ^ self.random >> other) & 1;
            self.random = self.random >> 1 | bit << 14;
        } else {
            self.noise.timer -= 1;
        }
        if self.delta_timer <= 1 {
            self.delta_timer = DELTA[usize::from(self.delta[0] & 15)];
            if !self.delta_quiet {
                if self.delta_shift & 1 != 0 && self.level <= 125 {
                    self.level += 2;
                } else if self.delta_shift & 1 == 0 && self.level >= 2 {
                    self.level -= 2;
                }
            }
            self.delta_shift >>= 1;
            self.delta_bits -= 1;
            if self.delta_bits == 0 {
                self.delta_bits = 8;
                self.delta_quiet = self.delta_byte.is_none();
                self.delta_shift = self.delta_byte.take().unwrap_or(0);
            }
        } else {
            self.delta_timer -= 1;
        }
        // Its fastest channel changes every other cycle, and that is far above what is heard.
        if self.frame & 3 == 0 {
            self.mix();
        }
        (self.delta_byte.is_none() && self.delta_left > 0).then_some(self.delta_at)
    }

    fn sample(&mut self, value: u8) {
        self.delta_byte = Some(value);
        self.delta_at = self.delta_at.wrapping_add(1) | 0x8000;
        self.delta_left -= 1;
        if self.delta_left == 0 {
            if self.delta[0] & 0x40 != 0 {
                self.restart();
            } else {
                self.delta_irq |= self.delta[0] & 0x80 != 0;
            }
        }
    }

    fn mix(&mut self) {
        const DUTY: [u8; 4] = [0b0100_0000, 0b0110_0000, 0b0111_1000, 0b1001_1111];
        let mut squares = 0;
        for (i, c) in self.squares.iter().enumerate() {
            let quiet = c.period < 8 || c.swept(i == 0) > 0x7ff && c.regs[1] & 8 == 0;
            if !quiet && DUTY[usize::from(c.regs[0] >> 6)] >> (7 - c.step) & 1 != 0 {
                squares += c.volume();
            }
        }
        let step = self.triangle.step;
        let triangle = if step < 16 { 15 - step } else { step - 16 };
        let noise = if self.random & 1 == 0 { self.noise.volume() } else { 0 };
        let square = if squares == 0 { 0.0 } else { 95.88 / (8128.0 / f32::from(squares) + 100.0) };
        let rest = f32::from(triangle) / 8227.0 + f32::from(noise) / 12241.0 + f32::from(self.level) / 22638.0;
        let rest = if rest == 0.0 { 0.0 } else { 159.79 / (1.0 / rest + 100.0) };
        self.mixer.add([(square + rest) * 0.9; 2], 1.0);
    }
}

/// Everything the processor is wired to.
struct Board {
    ram: [u8; 0x800],
    cart: Cartridge,
    ppu: Ppu,
    apu: Apu,
    pads: [u8; 2],
    shift: [u8; 2],
    strobe: bool,
    open: u8,
    sprites: Option<u8>,
}

impl Board {
    fn tick(&mut self) {
        for _ in 0..3 {
            self.ppu.step(&mut self.cart);
        }
        if let Some(at) = self.apu.step() {
            let value = self.look(at);
            self.apu.sample(value);
        }
    }

    /// A byte of the cartridge, read by nobody.
    fn look(&self, at: u16) -> u8 {
        match at {
            0..0x2000 => self.ram[usize::from(at & 0x7ff)],
            0x6000..0x8000 => self.cart.ram[usize::from(at & 0x1fff)],
            0x8000.. => self.cart.prg[self.cart.prg_at[usize::from(at >> 13 & 3)] + usize::from(at & 0x1fff)],
            _ => 0,
        }
    }
}

impl Bus for Board {
    fn read(&mut self, at: u16) -> u8 {
        self.tick();
        self.open = match at {
            0x2000..0x4000 => self.ppu.register_read(&mut self.cart, at),
            0x4015 => self.apu.status() | self.open & 0x20,
            0x4016 | 0x4017 => {
                let port = usize::from(at & 1);
                if self.strobe {
                    self.shift[port] = self.pads[port];
                }
                let bit = self.shift[port] & 1;
                self.shift[port] = self.shift[port] >> 1 | 0x80;
                self.open & 0xe0 | bit
            }
            0..0x2000 | 0x6000.. => self.look(at),
            _ => self.open,
        };
        self.open
    }

    fn write(&mut self, at: u16, value: u8) {
        self.tick();
        self.open = value;
        match at {
            0..0x2000 => self.ram[usize::from(at & 0x7ff)] = value,
            0x2000..0x4000 => self.ppu.register_write(&mut self.cart, at, value),
            0x4014 => self.sprites = Some(value),
            0x4016 => {
                if self.strobe && value & 1 == 0 {
                    self.shift = self.pads;
                }
                self.strobe = value & 1 != 0;
            }
            0x4000..0x4018 => self.apu.write(at, value),
            0x6000.. => self.cart.write(at, value),
            _ => {}
        }
    }
}

/// The console.
pub struct Nes {
    core: Core,
    board: Board,
    rom: Vec<u8>,
    trace: Trace,
}

impl Nes {
    pub fn new(rom: Vec<u8>, beside: Beside) -> Result<Self, String> {
        let board = Board {
            ram: [0; 0x800],
            cart: Cartridge::new(&rom, beside.save)?,
            ppu: Ppu::new(),
            apu: Apu::new(),
            pads: [0; 2],
            shift: [0; 2],
            strobe: false,
            open: 0,
            sprites: None,
        };
        let mut nes = Self { core: Core::new(Kind::Nmos), board, rom, trace: Trace::default() };
        nes.core.decimal = false;
        nes.core.reset(&mut nes.board);
        Ok(nes)
    }

    fn prg_start(&self) -> usize {
        16 + if self.rom[6] & 4 != 0 { 512 } else { 0 }
    }

    /// How large the pieces are in which the cartridge's chip moves the program.
    fn bank(&self) -> usize {
        match self.board.cart.chip {
            4 | 9 => 0x2000,
            1 | 2 | 71 => 0x4000.min(self.board.cart.prg.len()),
            _ => 0x8000.min(self.board.cart.prg.len()),
        }
    }

    fn step(&mut self) {
        let board = &mut self.board;
        self.core.nmi |= std::mem::take(&mut board.ppu.nmi);
        self.core.irq = board.cart.irq || board.apu.frame_irq || board.apu.delta_irq;
        if self.trace.on() {
            if self.core.nmi || self.core.irq {
                self.trace.cut();
            } else {
                let pc = self.core.pc;
                if pc >= 0x8000 {
                    let place = 16 + board.cart.prg_at[usize::from(pc >> 13 & 3)] + usize::from(pc & 0x1fff);
                    self.trace.note(place, u32::from(pc), 0);
                }
            }
        }
        self.core.step(board);
        if let Some(page) = board.sprites.take() {
            board.read(self.core.pc);
            for low in 0..=255 {
                let value = board.read(u16::from(page) << 8 | low);
                board.write(0x2004, value);
            }
        }
    }
}

impl Whole for Nes {
    fn frame(&mut self) -> bool {
        self.board.ppu.done = false;
        // A processor that stopped leaves the picture chip running.
        while !self.board.ppu.done {
            self.step();
        }
        !self.core.stuck
    }

    fn picture(&self) -> Frame {
        Frame { width: 256, height: 240, pixels: self.board.ppu.pixels.clone() }
    }

    fn sound(&mut self) -> (Vec<[i16; 2]>, u32) {
        (self.board.apu.mixer.take(), RATE)
    }

    fn hold(&mut self, port: usize, state: pad::State) {
        let order = [pad::CROSS, pad::SQUARE | pad::CIRCLE, pad::SELECT, pad::START, pad::UP, pad::DOWN, pad::LEFT, pad::RIGHT];
        let down = order.iter().enumerate().fold(0, |all, (i, button)| all | u8::from(state.buttons & button != 0) << i);
        if let Some(pad) = self.board.pads.get_mut(port) {
            // The pad's cross cannot be pressed on both sides.
            *pad = if down & 0xc0 == 0xc0 { down & 0x3f } else { down };
        }
    }
}

const NAMES: &[(&str, &str)] = &[
    ("PPU_CTRL", "U8(0x2000)"),
    ("PPU_MASK", "U8(0x2001)"),
    ("PPU_STATUS", "U8(0x2002)"),
    ("OAM_ADDR", "U8(0x2003)"),
    ("OAM_DATA", "U8(0x2004)"),
    ("PPU_SCROLL", "U8(0x2005)"),
    ("PPU_ADDR", "U8(0x2006)"),
    ("PPU_DATA", "U8(0x2007)"),
    ("SQUARE1_VOLUME", "U8(0x4000)"),
    ("SQUARE1_SWEEP", "U8(0x4001)"),
    ("SQUARE1_LOW", "U8(0x4002)"),
    ("SQUARE1_HIGH", "U8(0x4003)"),
    ("SQUARE2_VOLUME", "U8(0x4004)"),
    ("SQUARE2_SWEEP", "U8(0x4005)"),
    ("SQUARE2_LOW", "U8(0x4006)"),
    ("SQUARE2_HIGH", "U8(0x4007)"),
    ("TRIANGLE_LINEAR", "U8(0x4008)"),
    ("TRIANGLE_LOW", "U8(0x400a)"),
    ("TRIANGLE_HIGH", "U8(0x400b)"),
    ("NOISE_VOLUME", "U8(0x400c)"),
    ("NOISE_PERIOD", "U8(0x400e)"),
    ("NOISE_LENGTH", "U8(0x400f)"),
    ("DMC_RATE", "U8(0x4010)"),
    ("DMC_LEVEL", "U8(0x4011)"),
    ("DMC_START", "U8(0x4012)"),
    ("DMC_LENGTH", "U8(0x4013)"),
    ("OAM_DMA", "U8(0x4014)"),
    ("SOUND_ON", "U8(0x4015)"),
    ("JOY1", "U8(0x4016)"),
    ("JOY2", "U8(0x4017)"),
];

impl Machine for Nes {
    fn console(&self) -> &'static str {
        "nes"
    }

    fn about(&self) -> Vec<(&'static str, String)> {
        let cart = &self.board.cart;
        vec![
            ("processor", "6502".to_owned()),
            ("program", format!("{} KB", cart.prg.len() / 1024)),
            ("patterns", if cart.chr_ram { "RAM".to_owned() } else { format!("{} KB", cart.chr.len() / 1024) }),
            ("bank chip", format!("mapper {}", cart.chip)),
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
        let (start, bank) = (self.prg_start(), self.bank());
        let prg = self.board.cart.prg.len();
        let mut regions = vec![Region { name: "header".to_owned(), at: 0, len: start, base: 0, cpu: None, always: false }];
        let count = prg / bank;
        for i in 0..count {
            let at = start + i * bank;
            let last = i + 1 == count;
            let base = if last { 0x1_0000 - bank as u32 } else { self.trace.base(at, bank).unwrap_or(0x8000) };
            regions.push(Region { name: format!("prg{i:02x}"), at, len: bank, base, cpu: Some(0), always: last });
        }
        // The one before the last is where it is for good with some of the chips.
        if count > 2 && self.board.cart.chip == 4 {
            let second = &mut regions[count - 1];
            second.always = matches!(second.base, 0xc000);
        }
        let rest = start + prg;
        if rest < self.rom.len() {
            regions.push(Region { name: "chr".to_owned(), at: rest, len: self.rom.len() - rest, base: 0, cpu: None, always: false });
        }
        let end = start + prg;
        let mut seeds = Vec::new();
        for (name, at) in [("nmi", end - 6), ("reset", end - 4), ("irq", end - 2)] {
            let address = u32::from(u16::from_le_bytes([self.rom[at], self.rom[at + 1]]));
            if let Some(at) = regions[count].place(address) {
                seeds.push(Seed { at, mode: 0, name: Some(name.to_owned()) });
            }
        }
        seeds.dedup_by_key(|s| s.at);
        let mut program = Program {
            cpus: vec![table(Kind::Nmos)],
            rom: self.rom.clone(),
            regions,
            seeds,
            seen: crate::code::Seen::default(),
            names: NAMES,
        };
        program.seen = self.trace.seen(&program);
        program
    }
}
