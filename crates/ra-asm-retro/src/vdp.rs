//! The TMS9918, which draws the ColecoVision's picture, and what Sega made of it for the Master
//! System and the Game Gear: a fourth mode with tiles of 16 colours, a scroll and more sprites.

pub const WIDTH: usize = 256;
pub const HEIGHT: usize = 192;
/// The lines of a picture, and the processor's clocks of a line.
pub const LINES: u32 = 262;
pub const CLOCKS: u32 = 228;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Tms,
    Master,
    /// With 4096 colours, of which a smaller screen shows the middle.
    Gear,
}

const COLOURS: [u32; 16] = [
    0x00_0000, 0x00_0000, 0x21_c842, 0x5e_dc78, 0x54_55ed, 0x7d_76fc, 0xd4_524d, 0x42_ebf5, 0xfc_5554, 0xff_7978, 0xd4_c154, 0xe6_ce80,
    0x21_b03b, 0xc9_5bba, 0xcc_cccc, 0xff_ffff,
];

pub struct Vdp {
    kind: Kind,
    pub memory: Vec<u8>,
    colours: [u8; 64],
    regs: [u8; 16],
    first: Option<u8>,
    at: u16,
    code: u8,
    ahead: u8,
    status: u8,
    /// The line drawn, and the lines until the interrupt of one.
    pub line: u32,
    until: u8,
    line_asked: bool,
    scroll_down: u8,
    latch: u8,
    pub pixels: Vec<u32>,
}

impl Vdp {
    pub fn new(kind: Kind) -> Self {
        Self {
            kind,
            memory: vec![0; 0x4000],
            colours: [0; 64],
            regs: [0; 16],
            first: None,
            at: 0,
            code: 0,
            ahead: 0,
            status: 0,
            line: 0,
            until: 0xff,
            line_asked: false,
            scroll_down: 0,
            latch: 0,
            pixels: vec![0; WIDTH * HEIGHT],
        }
    }

    /// Whether it asks for an interrupt.
    pub fn asks(&self) -> bool {
        self.status & 0x80 != 0 && self.regs[1] & 0x20 != 0 || self.line_asked && self.regs[0] & 0x10 != 0
    }

    pub fn read_status(&mut self) -> u8 {
        self.first = None;
        self.line_asked = false;
        std::mem::take(&mut self.status)
    }

    pub fn read_data(&mut self) -> u8 {
        self.first = None;
        let value = std::mem::replace(&mut self.ahead, self.memory[usize::from(self.at)]);
        self.at = (self.at + 1) & 0x3fff;
        value
    }

    pub fn write_data(&mut self, value: u8) {
        self.first = None;
        self.ahead = value;
        if self.code == 3 && self.kind != Kind::Tms {
            let at = usize::from(self.at);
            match self.kind {
                Kind::Gear if at & 1 == 0 => self.latch = value,
                Kind::Gear => (self.colours[at & 0x3e], self.colours[at & 0x3f]) = (self.latch, value),
                _ => self.colours[at & 0x1f] = value,
            }
        } else {
            self.memory[usize::from(self.at)] = value;
        }
        self.at = (self.at + 1) & 0x3fff;
    }

    pub fn write_control(&mut self, value: u8) {
        let Some(low) = self.first.take() else {
            self.first = Some(value);
            self.at = self.at & 0x3f00 | u16::from(value);
            return;
        };
        self.at = u16::from(value & 0x3f) << 8 | u16::from(low);
        self.code = value >> 6;
        match self.code {
            0 => {
                self.ahead = self.memory[usize::from(self.at)];
                self.at = (self.at + 1) & 0x3fff;
            }
            2 => self.regs[usize::from(value & if self.kind == Kind::Tms { 7 } else { 15 })] = low,
            _ => {}
        }
    }

    /// The line as the port of the light gun gives it.
    pub fn counter(&self) -> u8 {
        (if self.line > 0xda { self.line - 6 } else { self.line }) as u8
    }

    fn fixed(&self, colour: u8) -> u32 {
        COLOURS[usize::from(if colour == 0 { self.regs[7] & 15 } else { colour })]
    }

    fn colour(&self, n: usize) -> u32 {
        if self.kind == Kind::Gear {
            let c = u32::from(u16::from_le_bytes([self.colours[2 * n], self.colours[2 * n + 1]]));
            ((c & 15) << 16 | (c >> 4 & 15) << 8 | c >> 8 & 15) * 17
        } else {
            let c = u32::from(self.colours[n]);
            ((c & 3) << 16 | (c >> 2 & 3) << 8 | c >> 4 & 3) * 85
        }
    }

    /// The next line; what it draws is as the registers are now.
    pub fn next_line(&mut self) {
        let y = self.line as usize;
        let four = self.kind != Kind::Tms && self.regs[0] & 4 != 0;
        if y < HEIGHT {
            let mut out = [0u32; WIDTH];
            if self.regs[1] & 0x40 == 0 {
                out.fill(if four { self.colour(16 + usize::from(self.regs[7] & 15)) } else { self.fixed(0) });
            } else if four {
                self.mode_four(y, &mut out);
            } else {
                self.old_modes(y, &mut out);
            }
            self.pixels[y * WIDTH..][..WIDTH].copy_from_slice(&out);
        }
        if y <= HEIGHT {
            if self.until == 0 {
                self.until = self.regs[10];
                self.line_asked = true;
            } else {
                self.until -= 1;
            }
        } else {
            self.until = self.regs[10];
        }
        if y == HEIGHT {
            self.status |= 0x80;
        }
        self.line = (self.line + 1) % LINES;
        if self.line == 0 {
            self.scroll_down = self.regs[9];
        }
    }

    fn mode_four(&mut self, y: usize, out: &mut [u32; WIDTH]) {
        let names = usize::from(self.regs[2] & 0x0e) << 10;
        let across = if self.regs[0] & 0x40 != 0 && y < 16 { 0 } else { usize::from(self.regs[8]) };
        let mut front = [false; WIDTH];
        for x in 0..WIDTH {
            let down = if self.regs[0] & 0x80 != 0 && x >= 192 { 0 } else { usize::from(self.scroll_down) };
            let (tx, ty) = ((x + 256 - across) & 255, (y + down) % 224);
            let entry = names + ty / 8 * 64 + tx / 8 * 2;
            let how = usize::from(self.memory[entry]) | usize::from(self.memory[entry + 1]) << 8;
            let row = if how & 0x400 != 0 { 7 - ty % 8 } else { ty % 8 };
            let bit = if how & 0x200 != 0 { tx % 8 } else { 7 - tx % 8 };
            let dot = self.four_bits((how & 0x1ff) * 32 + row * 4, bit);
            front[x] = how & 0x1000 != 0 && dot != 0;
            out[x] = self.colour(if how & 0x800 != 0 { 16 } else { 0 } + dot);
        }
        let table = usize::from(self.regs[5] & 0x7e) << 7;
        let patterns = usize::from(self.regs[6] & 4) << 11;
        let tall = self.regs[1] & 2 != 0;
        let zoom = usize::from(self.regs[1] & 1);
        let high = if tall { 16 } else { 8 } << zoom;
        let mut taken = [false; WIDTH];
        let mut count = 0;
        for n in 0..64 {
            let top = usize::from(self.memory[table + n]);
            if top == 208 {
                break;
            }
            let row = (y + 255 - top) & 255;
            if row >= high {
                continue;
            }
            count += 1;
            if count > 8 {
                self.status |= 0x40;
                break;
            }
            let side = i32::from(self.memory[table + 128 + n * 2]) - if self.regs[0] & 8 != 0 { 8 } else { 0 };
            let tile = usize::from(self.memory[table + 129 + n * 2]) & if tall { 0xfe } else { 0xff };
            for i in 0..8usize << zoom {
                let Ok(x) = usize::try_from(side + i as i32) else { continue };
                let dot = self.four_bits(patterns + tile * 32 + (row >> zoom) * 4, 7 - (i >> zoom));
                if x >= WIDTH || dot == 0 {
                    continue;
                }
                if std::mem::replace(&mut taken[x], true) {
                    self.status |= 0x20;
                } else if !front[x] {
                    out[x] = self.colour(16 + dot);
                }
            }
        }
        if self.regs[0] & 0x20 != 0 {
            out[..8].fill(self.colour(16 + usize::from(self.regs[7] & 15)));
        }
    }

    fn four_bits(&self, at: usize, bit: usize) -> usize {
        (0..4).fold(0, |dot, plane| dot | usize::from(self.memory[(at + plane) & 0x3fff] >> bit & 1) << plane)
    }

    fn old_modes(&mut self, y: usize, out: &mut [u32; WIDTH]) {
        let names = usize::from(self.regs[2] & 15) << 10;
        let (colours, patterns) = (usize::from(self.regs[3]), usize::from(self.regs[4] & 7));
        let text = self.regs[1] & 0x10 != 0;
        let blocks = self.regs[1] & 8 != 0;
        let full = self.regs[0] & 2 != 0;
        let ink = self.regs[7] >> 4;
        for (x, out) in out.iter_mut().enumerate() {
            let colour = if text {
                match x.checked_sub(8).filter(|x| *x < 240) {
                    Some(x) => {
                        let tile = usize::from(self.memory[(names + y / 8 * 40 + x / 6) & 0x3fff]);
                        if self.memory[patterns << 11 | tile * 8 + y % 8] >> (7 - x % 6) & 1 != 0 { ink } else { 0 }
                    }
                    None => 0,
                }
            } else {
                let tile = usize::from(self.memory[names + y / 8 * 32 + x / 8]);
                if blocks {
                    let two = self.memory[patterns << 11 | tile * 8 + y / 4 % 8];
                    if x & 4 == 0 { two >> 4 } else { two & 15 }
                } else {
                    let (shape, both) = if full {
                        let at = y / 64 * 0x800 + tile * 8 + y % 8;
                        let shape = self.memory[(patterns & 4) << 11 | at & ((patterns & 3) << 11 | 0x7ff)];
                        (shape, self.memory[(colours & 0x80) << 6 | at & ((colours & 0x7f) << 6 | 0x3f)])
                    } else {
                        (self.memory[patterns << 11 | tile * 8 + y % 8], self.memory[colours << 6 | tile / 8])
                    };
                    if shape >> (7 - x % 8) & 1 != 0 { both >> 4 } else { both & 15 }
                }
            };
            *out = self.fixed(colour);
        }
        if text {
            return;
        }
        let table = usize::from(self.regs[5] & 0x7f) << 7;
        let patterns = usize::from(self.regs[6] & 7) << 11;
        let large = self.regs[1] & 2 != 0;
        let zoom = usize::from(self.regs[1] & 1);
        let size = if large { 16 } else { 8 };
        let mut taken = [false; WIDTH];
        let mut drawn = [false; WIDTH];
        let mut count = 0;
        for n in 0..32 {
            let [top, side, tile, how] = [0, 1, 2, 3].map(|i| self.memory[table + n * 4 + i]);
            if top == 208 {
                break;
            }
            let row = (y + 255 - usize::from(top)) & 255;
            if row >= size << zoom {
                continue;
            }
            count += 1;
            if count > 4 {
                if self.status & 0x40 == 0 {
                    self.status = self.status & 0xe0 | 0x40 | n as u8;
                }
                break;
            }
            let tile = usize::from(if large { tile & 0xfc } else { tile });
            let side = i32::from(side) - if how & 0x80 != 0 { 32 } else { 0 };
            for i in 0..size << zoom {
                let Some(x) = usize::try_from(side + i as i32).ok().filter(|x| *x < WIDTH) else { continue };
                let i = i >> zoom;
                let shape = self.memory[patterns + tile * 8 + (row >> zoom) + if i >= 8 { 16 } else { 0 }];
                if shape >> (7 - i % 8) & 1 == 0 {
                    continue;
                }
                if std::mem::replace(&mut taken[x], true) {
                    self.status |= 0x20;
                }
                if how & 15 != 0 && !std::mem::replace(&mut drawn[x], true) {
                    out[x] = COLOURS[usize::from(how & 15)];
                }
            }
        }
    }
}
