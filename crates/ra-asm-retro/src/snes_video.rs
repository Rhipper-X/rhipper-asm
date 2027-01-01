//! The Super Nintendo's picture: up to four planes of tiles in eight modes, one of them a plane that
//! is turned and scaled, 128 sprites, two windows, and two screens that are added or taken from each
//! other. A line is drawn at once, with the registers as they are then. The modes with 512 dots are
//! drawn with their pairs mixed.

pub const WIDTH: usize = 256;

#[derive(Debug, Clone, Copy, Default)]
struct Plane {
    /// Where its map is, in words, and how many screens it has.
    map: u16,
    wide: bool,
    high: bool,
    tiles: u16,
    across: u16,
    down: u16,
    large: bool,
}

/// A dot of a layer: the colour with the top bit set, its priority; zero is nothing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Dot {
    colour: u16,
    front: u8,
    /// A sprite whose colours take no part in the sums.
    plain: bool,
}

const THERE: u16 = 0x8000;
const SPRITES: usize = 4;
const BACK: usize = 5;

type Line = [Dot; WIDTH];

pub struct Video {
    pub memory: Vec<u16>,
    colours: [u16; 256],
    sprites: [u8; 0x220],
    regs: [u8; 0x40],
    planes: [Plane; 4],
    /// What was written to a register that takes two writes.
    before: u8,
    before_across: u8,
    seven_before: u8,
    seven: [i16; 6],
    seven_across: i16,
    seven_down: i16,
    address: u16,
    ahead: u16,
    colour_at: u8,
    colour_low: Option<u8>,
    sprite_at: u16,
    sprite_low: u8,
    fixed: [u8; 3],
    /// Where the beam is when it is asked, and which half comes next.
    pub latched: [u16; 2],
    latch_high: [bool; 2],
    pub latched_now: bool,
    colour_read: bool,
    pub over: u8,
    pub height: usize,
    pub pixels: Vec<u32>,
}

/// The layers of the modes from the front to the back, each with its priority.
const S: usize = SPRITES;
const ORDERS: [&[(usize, u8)]; 5] = [
    &[(S, 3), (0, 1), (1, 1), (S, 2), (0, 0), (1, 0), (S, 1), (2, 1), (3, 1), (S, 0), (2, 0), (3, 0)],
    &[(S, 3), (0, 1), (1, 1), (S, 2), (0, 0), (1, 0), (S, 1), (2, 1), (S, 0), (2, 0)],
    &[(2, 1), (S, 3), (0, 1), (1, 1), (S, 2), (0, 0), (1, 0), (S, 1), (S, 0), (2, 0)],
    &[(S, 3), (0, 1), (S, 2), (1, 1), (S, 1), (0, 0), (S, 0), (1, 0)],
    &[(S, 3), (S, 2), (1, 1), (S, 1), (0, 0), (S, 0), (1, 0)],
];

/// The bits of a dot in each plane, by the mode.
const DEPTHS: [[u8; 4]; 8] =
    [[2, 2, 2, 2], [4, 4, 2, 0], [4, 4, 0, 0], [8, 4, 0, 0], [8, 2, 0, 0], [4, 2, 0, 0], [4, 0, 0, 0], [8, 8, 0, 0]];

impl Default for Video {
    fn default() -> Self {
        Self::new()
    }
}

impl Video {
    pub fn new() -> Self {
        let mut regs = [0; 0x40];
        regs[0] = 0x80;
        Self {
            memory: vec![0; 0x8000],
            colours: [0; 256],
            sprites: [0; 0x220],
            regs,
            planes: [Plane::default(); 4],
            before: 0,
            before_across: 0,
            seven_before: 0,
            seven: [0; 6],
            seven_across: 0,
            seven_down: 0,
            address: 0,
            ahead: 0,
            colour_at: 0,
            colour_low: None,
            sprite_at: 0,
            sprite_low: 0,
            fixed: [0; 3],
            latched: [0; 2],
            latch_high: [false; 2],
            latched_now: false,
            colour_read: false,
            over: 0,
            height: 224,
            pixels: vec![0; WIDTH * 239],
        }
    }

    fn mode(&self) -> usize {
        usize::from(self.regs[5] & 7)
    }

    pub fn tall(&self) -> bool {
        self.regs[0x33] & 4 != 0
    }

    fn dark(&self) -> bool {
        self.regs[0] & 0x80 != 0
    }

    /// The start of the time without a picture.
    pub fn blank(&mut self) {
        if !self.dark() {
            self.sprite_at = (u16::from(self.regs[2]) | u16::from(self.regs[3] & 1) << 8) << 1;
        }
    }

    fn word_at(&self) -> usize {
        let a = self.address;
        // A plane's bytes in the order of the picture.
        let turned = match self.regs[0x15] >> 2 & 3 {
            0 => a,
            1 => a & 0xff00 | (a & 0x1f) << 3 | a >> 5 & 7,
            2 => a & 0xfe00 | (a & 0x3f) << 3 | a >> 6 & 7,
            _ => a & 0xfc00 | (a & 0x7f) << 3 | a >> 7 & 7,
        };
        usize::from(turned & 0x7fff)
    }

    fn advance(&mut self, high: bool) {
        if high == (self.regs[0x15] & 0x80 != 0) {
            self.address = self.address.wrapping_add([1, 32, 128, 128][usize::from(self.regs[0x15] & 3)]);
        }
    }

    pub fn write(&mut self, reg: u8, value: u8) {
        self.regs[usize::from(reg & 0x3f)] = value;
        let word = u16::from_le_bytes([self.before, value]);
        match reg {
            0x02 | 0x03 => self.sprite_at = (u16::from(self.regs[2]) | u16::from(self.regs[3] & 1) << 8) << 1,
            0x04 => {
                let at = usize::from(self.sprite_at);
                if at >= 0x200 {
                    self.sprites[0x200 | at & 0x1f] = value;
                } else if at & 1 == 0 {
                    self.sprite_low = value;
                } else {
                    (self.sprites[at - 1], self.sprites[at]) = (self.sprite_low, value);
                }
                self.sprite_at = (self.sprite_at + 1) & 0x3ff;
            }
            0x05 => (0..4).for_each(|n| self.planes[n].large = value >> (4 + n) & 1 != 0),
            0x07..=0x0a => {
                let plane = &mut self.planes[usize::from(reg - 7)];
                plane.map = u16::from(value & 0x7c) << 8;
                (plane.wide, plane.high) = (value & 1 != 0, value & 2 != 0);
            }
            0x0b | 0x0c => {
                let n = usize::from(reg - 0x0b) * 2;
                self.planes[n].tiles = u16::from(value & 7) << 12;
                self.planes[n + 1].tiles = u16::from(value >> 4 & 7) << 12;
            }
            0x0d..=0x14 => {
                if reg == 0x0d {
                    self.seven_across = u16::from_le_bytes([self.seven_before, value]) as i16;
                    self.seven_before = value;
                } else if reg == 0x0e {
                    self.seven_down = u16::from_le_bytes([self.seven_before, value]) as i16;
                    self.seven_before = value;
                }
                let plane = &mut self.planes[usize::from(reg - 0x0d) / 2];
                if reg & 1 != 0 {
                    plane.across = (u16::from(value) << 8 | u16::from(self.before & !7) | u16::from(self.before_across & 7)) & 0x3ff;
                    self.before_across = value;
                } else {
                    plane.down = word & 0x3ff;
                }
                self.before = value;
            }
            0x16 => {
                self.address = self.address & 0xff00 | u16::from(value);
                self.ahead = self.memory[self.word_at()];
            }
            0x17 => {
                self.address = self.address & 0xff | u16::from(value) << 8;
                self.ahead = self.memory[self.word_at()];
            }
            0x18 | 0x19 => {
                let at = self.word_at();
                let high = reg == 0x19;
                self.memory[at] =
                    if high { self.memory[at] & 0xff | u16::from(value) << 8 } else { self.memory[at] & 0xff00 | u16::from(value) };
                self.advance(high);
            }
            0x1b..=0x20 => {
                self.seven[usize::from(reg - 0x1b)] = u16::from_le_bytes([self.seven_before, value]) as i16;
                self.seven_before = value;
            }
            0x21 => {
                self.colour_at = value;
                self.colour_low = None;
                self.colour_read = false;
            }
            0x22 => match self.colour_low.take() {
                None => self.colour_low = Some(value),
                Some(low) => {
                    self.colours[usize::from(self.colour_at)] = u16::from_le_bytes([low, value & 0x7f]);
                    self.colour_at = self.colour_at.wrapping_add(1);
                }
            },
            0x32 => {
                for (n, level) in self.fixed.iter_mut().enumerate() {
                    if value >> (5 + n) & 1 != 0 {
                        *level = value & 31;
                    }
                }
            }
            _ => {}
        }
    }

    pub fn read(&mut self, reg: u8, open: u8) -> u8 {
        match reg {
            0x34..=0x36 => {
                let product = i32::from(self.seven[0]) * i32::from((self.seven[1] >> 8) as i8);
                product.to_le_bytes()[usize::from(reg - 0x34)]
            }
            0x38 => {
                let at = usize::from(self.sprite_at);
                self.sprite_at = (self.sprite_at + 1) & 0x3ff;
                self.sprites[if at >= 0x200 { 0x200 | at & 0x1f } else { at }]
            }
            0x39 | 0x3a => {
                let high = reg == 0x3a;
                let value = self.ahead.to_le_bytes()[usize::from(high)];
                if high == (self.regs[0x15] & 0x80 != 0) {
                    self.ahead = self.memory[self.word_at()];
                }
                self.advance(high);
                value
            }
            0x3b => {
                let value = self.colours[usize::from(self.colour_at)].to_le_bytes()[usize::from(self.colour_read)];
                if self.colour_read {
                    self.colour_at = self.colour_at.wrapping_add(1);
                }
                self.colour_read = !self.colour_read;
                value
            }
            0x3c | 0x3d => {
                let n = usize::from(reg - 0x3c);
                self.latch_high[n] = !self.latch_high[n];
                if self.latch_high[n] { self.latched[n] as u8 } else { (self.latched[n] >> 8) as u8 & 1 | open & 0xfe }
            }
            0x3e => self.over | 1,
            0x3f => {
                self.latch_high = [false; 2];
                let latched = std::mem::take(&mut self.latched_now);
                u8::from(latched) << 6 | 3
            }
            _ => open,
        }
    }

    /// The colour of a plane's dot in its palette.
    fn colour(&self, mode: usize, plane: usize, palette: u16, dot: u8) -> u16 {
        let depth = DEPTHS[mode][plane];
        if depth == 8 && self.regs[0x30] & 1 != 0 {
            // The dot is the colour itself.
            let (dot, more) = (u16::from(dot), palette);
            return THERE | (dot & 7) << 2 | (more & 1) << 1 | (dot & 0x38) << 4 | (more & 2) << 5 | (dot & 0xc0) << 7 | (more & 4) << 10;
        }
        let first = match depth {
            2 => palette * 4 + if mode == 0 { plane as u16 * 32 } else { 0 },
            4 => palette * 16,
            _ => 0,
        };
        THERE | self.colours[usize::from(first + u16::from(dot)) & 0xff]
    }

    /// The bits of eight dots of a tile's row, the left one highest in each byte.
    fn row(&self, at: usize, depth: u8) -> u64 {
        (0..usize::from(depth / 2)).fold(0, |all, n| all | u64::from(self.memory[(at + n * 8) & 0x7fff]) << (16 * n))
    }

    fn entry(&self, plane: Plane, x: u16, y: u16, wide_tiles: bool) -> u16 {
        let (sx, sy) = (if wide_tiles { 4 } else { 3 }, if plane.large { 4 } else { 3 });
        let (column, line) = (x >> sx, y >> sy);
        let mut at = plane.map + (line & 31) * 32 + (column & 31);
        if plane.wide && column & 32 != 0 {
            at += 0x400;
        }
        if plane.high && line & 32 != 0 {
            at += if plane.wide { 0x800 } else { 0x400 };
        }
        self.memory[usize::from(at & 0x7fff)]
    }

    fn plane(&self, n: usize, y: usize, out: &mut Line) {
        let mode = self.mode();
        let depth = DEPTHS[mode][n];
        let plane = self.planes[n];
        let double = matches!(mode, 5 | 6);
        let block = if self.regs[6] >> n & 1 != 0 { usize::from(self.regs[6] >> 4) + 1 } else { 1 };
        let line = (y - y % block) as u16 + 1;
        let moved = matches!(mode, 2 | 4 | 6);
        let mut last = (usize::MAX, 0u16, 0u16, 0u64);
        for x in 0..WIDTH {
            let from = x - x % block;
            let (mut across, mut down) = (plane.across, plane.down);
            let column = (from as u16 + (across & 7)) >> 3;
            if moved && column > 0 {
                // The third plane's map has where each column of the others is.
                let third = self.planes[2];
                let at = (third.across & !7).wrapping_add((column - 1) * 8);
                let first = self.entry(third, at, third.down, third.large);
                let mask = 0x2000 << n;
                if mode == 4 {
                    if first & mask != 0 {
                        if first & 0x8000 != 0 { down = first & 0x3ff } else { across = first & 0x3f8 | across & 7 }
                    }
                } else {
                    if first & mask != 0 {
                        across = first & 0x3f8 | across & 7;
                    }
                    let second = self.entry(third, at, third.down + 8, third.large);
                    if second & mask != 0 {
                        down = second & 0x3ff;
                    }
                }
            }
            let tx = if double { (from as u16 + across) * 2 } else { from as u16 + across };
            let ty = line + down;
            let key = usize::from(tx >> 3) << 16 | usize::from(ty);
            if key != last.0 {
                let wide = plane.large || double;
                let entry = self.entry(plane, tx, ty, wide);
                let mut tile = entry & 0x3ff;
                let (over, turned) = (entry & 0x4000 != 0, entry & 0x8000 != 0);
                if wide && (tx & 8 != 0) != over {
                    tile += 1;
                }
                if plane.large && (ty & 8 != 0) != turned {
                    tile += 16;
                }
                let row = if turned { 7 - (ty & 7) } else { ty & 7 };
                let at = usize::from(plane.tiles) + usize::from(tile & 0x3ff) * usize::from(depth) * 4 + usize::from(row);
                last = (key, entry, 0, self.row(at, depth));
            }
            let (_, entry, _, bits) = last;
            let bit = if entry & 0x4000 != 0 { tx & 7 } else { 7 - (tx & 7) };
            let dot_at = |bit: u16| (0..depth).fold(0u8, |dot, p| dot | ((bits >> (8 * u16::from(p) + bit) & 1) as u8) << p);
            let mut dot = dot_at(bit);
            if double && dot == 0 {
                // The other half of the pair, if this one has nothing.
                dot = dot_at(bit ^ 1);
            }
            if dot != 0 {
                out[x] = Dot { colour: self.colour(mode, n, entry >> 10 & 7, dot), front: (entry >> 13 & 1) as u8, plain: false };
            }
        }
    }

    /// The seventh mode's plane.
    fn turned(&self, y: usize, out: &mut [Line; 6]) {
        let [a, b, c, d, cx, cy] = self.seven.map(i32::from);
        let thirteen = |v: i32| v << 19 >> 19;
        let (cx, cy) = (thirteen(cx), thirteen(cy));
        let near = |v: i32| if v & 0x2000 != 0 { v | !0x3ff } else { v & 0x3ff };
        let across = near(thirteen(i32::from(self.seven_across)) - cx);
        let down = near(thirteen(i32::from(self.seven_down)) - cy);
        let how = self.regs[0x1a];
        let block = if self.regs[6] & 1 != 0 { usize::from(self.regs[6] >> 4) + 1 } else { 1 };
        let line = (y - y % block) as i32 + 1;
        let line = if how & 2 != 0 { 255 - line } else { line };
        let start_x = (a * across & !63) + (b * down & !63) + (b * line & !63) + (cx << 8);
        let start_y = (c * across & !63) + (d * down & !63) + (d * line & !63) + (cy << 8);
        let second = self.regs[0x33] & 0x40 != 0;
        for x in 0..WIDTH {
            let from = (x - x % block) as i32;
            let from = if how & 1 != 0 { 255 - from } else { from };
            let (px, py) = ((start_x + a * from) >> 8, (start_y + c * from) >> 8);
            let outside = (px | py) & !0x3ff != 0;
            let tile = if outside && how >> 6 == 3 {
                0
            } else if outside && how >> 6 == 2 {
                continue;
            } else {
                self.memory[((py >> 3 & 127) * 128 + (px >> 3 & 127)) as usize] & 0xff
            };
            let dot = (self.memory[usize::from(tile) * 64 + ((py & 7) * 8 + (px & 7)) as usize] >> 8) as u8;
            if dot != 0 {
                out[0][x] = Dot { colour: self.colour(7, 0, 0, dot), front: 0, plain: false };
            }
            if second && dot & 0x7f != 0 {
                out[1][x] = Dot { colour: THERE | self.colours[usize::from(dot & 0x7f)], front: dot >> 7, plain: false };
            }
        }
    }

    fn sprites(&mut self, y: usize, out: &mut Line) {
        const SIZES: [[(usize, usize); 2]; 8] = [
            [(8, 8), (16, 16)],
            [(8, 8), (32, 32)],
            [(8, 8), (64, 64)],
            [(16, 16), (32, 32)],
            [(16, 16), (64, 64)],
            [(32, 32), (64, 64)],
            [(16, 32), (32, 64)],
            [(16, 32), (32, 32)],
        ];
        let sizes = SIZES[usize::from(self.regs[1] >> 5)];
        let base = usize::from(self.regs[1] & 7) << 13;
        let gap = (usize::from(self.regs[1] >> 3 & 3) + 1) << 12;
        let first = if self.regs[3] & 0x80 != 0 { usize::from(self.sprite_at >> 2) & 127 } else { 0 };
        let (mut count, mut tiles) = (0, 0);
        for i in 0..128 {
            let n = (first + i) & 127;
            let more = self.sprites[0x200 + n / 4] >> (n % 4 * 2);
            let [side, top, tile, how] = [0, 1, 2, 3].map(|b| self.sprites[n * 4 + b]);
            let (w, h) = sizes[usize::from(more >> 1 & 1)];
            let mut row = (y + 256 - usize::from(top)) & 255;
            let left = i32::from(side) - i32::from(more & 1) * 256;
            if row >= h || left <= -(w as i32) && left != -256 {
                continue;
            }
            count += 1;
            if count > 32 {
                self.over |= 0x40;
                break;
            }
            if how & 0x80 != 0 {
                row = h - 1 - row;
            }
            for part in 0..w / 8 {
                let x = left + part as i32 * 8;
                if x <= -8 || x >= 256 {
                    continue;
                }
                tiles += 1;
                if tiles > 34 {
                    self.over |= 0x80;
                    return;
                }
                let column = if how & 0x40 != 0 { w / 8 - 1 - part } else { part };
                let number = (usize::from(tile) & 0xf0).wrapping_add(row / 8 * 16) & 0xf0 | (usize::from(tile) + column) & 15;
                let at = base + number * 16 + if how & 1 != 0 { gap } else { 0 } + row % 8;
                let bits = self.row(at, 4);
                for i in 0..8 {
                    let Some(x) = usize::try_from(x + i).ok().filter(|x| *x < WIDTH && out[*x].colour == 0) else { continue };
                    let bit = if how & 0x40 != 0 { i } else { 7 - i } as u32;
                    let dot = (0..4).fold(0, |dot, p| dot | (bits >> (8 * p + bit) & 1) << p) as usize;
                    if dot != 0 {
                        let palette = usize::from(how >> 1 & 7);
                        let colour = THERE | self.colours[128 + palette * 16 + dot];
                        out[x] = Dot { colour, front: how >> 4 & 3, plain: palette < 4 };
                    }
                }
            }
        }
    }

    /// Whether the windows cover a dot for a layer; the sixth is that of the sums.
    fn windows(&self, layer: usize) -> [bool; WIDTH] {
        let four = self.regs[0x23 + layer / 2] >> (layer % 2 * 4);
        let logic = if layer < 4 { self.regs[0x2a] >> (layer * 2) } else { self.regs[0x2b] >> ((layer - 4) * 2) } & 3;
        let [l1, r1, l2, r2] = [0x26, 0x27, 0x28, 0x29].map(|r| usize::from(self.regs[r]));
        std::array::from_fn(|x| {
            let one = (l1..=r1).contains(&x) != (four & 1 != 0);
            let two = (l2..=r2).contains(&x) != (four & 4 != 0);
            match (four & 2 != 0, four & 8 != 0) {
                (false, false) => false,
                (true, false) => one,
                (false, true) => two,
                _ => match logic {
                    0 => one || two,
                    1 => one && two,
                    2 => one != two,
                    _ => one == two,
                },
            }
        })
    }

    pub fn draw(&mut self, y: usize) {
        if self.dark() {
            self.pixels[y * WIDTH..][..WIDTH].fill(0);
            return;
        }
        let mode = self.mode();
        let mut layers = [[Dot::default(); WIDTH]; 6];
        let used = self.regs[0x2c] | self.regs[0x2d];
        if mode == 7 {
            self.turned(y, &mut layers);
        } else {
            for n in 0..4 {
                if used >> n & 1 != 0 && DEPTHS[mode][n] > 0 {
                    self.plane(n, y, &mut layers[n]);
                }
            }
        }
        self.sprites(y, &mut layers[SPRITES]);
        let order = match mode {
            0 => ORDERS[0],
            1 if self.regs[5] & 8 != 0 => ORDERS[2],
            1 => ORDERS[1],
            7 => ORDERS[4],
            _ => ORDERS[3],
        };
        let windows: [[bool; WIDTH]; 5] = std::array::from_fn(|n| self.windows(n));
        let sums = self.windows(5);
        let screen = |shown: u8, cut: u8, x: usize| -> (u16, usize, bool) {
            for (layer, front) in order {
                let dot = layers[*layer][x];
                if dot.colour != 0 && dot.front == *front && shown >> layer & 1 != 0 && !(cut >> layer & 1 != 0 && windows[*layer][x]) {
                    return (dot.colour, *layer, dot.plain);
                }
            }
            (0, BACK, false)
        };
        let (choice, how) = (self.regs[0x30], self.regs[0x31]);
        let fixed = u16::from(self.fixed[0]) | u16::from(self.fixed[1]) << 5 | u16::from(self.fixed[2]) << 10;
        let bright = u32::from(self.regs[0] & 15);
        let doubled = matches!(mode, 5 | 6) || self.regs[0x33] & 8 != 0;
        for x in 0..WIDTH {
            let (colour, layer, plain) = screen(self.regs[0x2c], self.regs[0x2e], x);
            let mut colour = if layer == BACK { self.colours[0] } else { colour & 0x7fff };
            let black = match choice >> 6 {
                0 => false,
                1 => !sums[x],
                2 => sums[x],
                _ => true,
            };
            if black {
                colour = 0;
            }
            let sum = match choice >> 4 & 3 {
                0 => true,
                1 => sums[x],
                2 => !sums[x],
                _ => false,
            };
            if sum && how >> layer & 1 != 0 && !plain {
                let (mut other, mut half) = (fixed, how & 0x40 != 0 && !black);
                if choice & 2 != 0 {
                    let (sub, of, _) = screen(self.regs[0x2d], self.regs[0x2f], x);
                    if of == BACK {
                        half = false;
                    } else {
                        other = sub & 0x7fff;
                    }
                }
                colour = mixed(colour, other, how & 0x80 != 0, half);
            } else if doubled {
                let (sub, of, _) = screen(self.regs[0x2d], self.regs[0x2f], x);
                colour = mixed(colour, if of == BACK { self.colours[0] } else { sub & 0x7fff }, false, true);
            }
            let level = |shift: u32| (u32::from(colour) >> shift & 31) * bright * 255 / (31 * 15);
            self.pixels[y * WIDTH + x] = level(0) << 16 | level(5) << 8 | level(10);
        }
    }
}

/// One colour and another, or the one without the other.
fn mixed(one: u16, other: u16, minus: bool, half: bool) -> u16 {
    [0, 5, 10].iter().fold(0, |all, shift| {
        let (a, b) = (i32::from(one >> shift & 31), i32::from(other >> shift & 31));
        let v = if minus { (a - b).max(0) } else { a + b };
        let v = if half { v >> 1 } else { v };
        all | (v.min(31) as u16) << shift
    })
}
