//! The Mega Drive's picture chip: two planes of tiles that scroll, a window in place of the first,
//! 80 sprites, four palettes of 16 colours, and copying that it does itself.
//!
//! A line is drawn at once as its registers are when it starts. The picture of both fields as one
//! (interlace mode 2) is not here, and a line is 320 or 256 dots by what the frame's last line had.

pub const WIDTH: usize = 320;
pub const HEIGHT: usize = 240;
/// The clocks of the console's crystal in a line.
pub const LINE: u32 = 3420;

/// The fifteen levels a colour's three bits have: as they are, in shadow and lit.
const LEVELS: [u32; 15] = [0, 29, 52, 70, 87, 101, 116, 130, 144, 158, 172, 187, 206, 228, 255];

/// A dot of a layer: the colour in the low four bits, the palette above, and above that whether
/// the tile is before the others.
const FIRST: u8 = 0x40;

#[derive(Debug, Clone)]
pub struct Video {
    pub reg: [u8; 24],
    vram: Vec<u8>,
    cram: [u16; 64],
    vsram: [u16; 40],
    /// What the two words to the control port said: what is accessed, and where.
    code: u8,
    address: u16,
    second: bool,
    /// The next word of data is what the memory is filled with.
    fills: bool,
    line: usize,
    counter: u8,
    vertical: bool,
    horizontal: bool,
    overflow: bool,
    collision: bool,
    pub pal: bool,
    pub pixels: Vec<u32>,
}

impl Video {
    pub fn new(pal: bool) -> Self {
        Self {
            reg: [0; 24],
            vram: vec![0; 0x1_0000],
            cram: [0; 64],
            vsram: [0; 40],
            code: 0,
            address: 0,
            second: false,
            fills: false,
            line: 0,
            counter: 0,
            vertical: false,
            horizontal: false,
            overflow: false,
            collision: false,
            pal,
            pixels: vec![0; WIDTH * HEIGHT],
        }
    }

    pub fn width(&self) -> usize {
        if self.reg[12] & 0x81 != 0 { 320 } else { 256 }
    }

    pub fn height(&self) -> usize {
        if self.pal && self.reg[1] & 8 != 0 { 240 } else { 224 }
    }

    pub fn lines(&self) -> usize {
        if self.pal { 313 } else { 262 }
    }

    fn word(&self, at: usize) -> u16 {
        u16::from_be_bytes([self.vram[at & 0xffff], self.vram[(at + 1) & 0xffff]])
    }

    fn length(&self) -> u32 {
        match u32::from(self.reg[19]) | u32::from(self.reg[20]) << 8 {
            0 => 0x1_0000,
            n => n,
        }
    }

    /// A word to the control port. It may ask for words of the console's memory: from where, and
    /// how many, each of which then goes to [`Video::data`].
    pub fn control(&mut self, word: u16) -> Option<(u32, u32)> {
        if !self.second {
            self.code = self.code & 0x3c | (word >> 14) as u8;
            self.address = self.address & 0xc000 | word & 0x3fff;
            if word & 0xc000 == 0x8000 {
                let n = usize::from(word >> 8 & 0x1f);
                // The older console's mode has the first eleven alone.
                if n < if self.reg[1] & 4 != 0 { 24 } else { 11 } {
                    self.reg[n] = word as u8;
                }
                return None;
            }
            self.second = true;
            return None;
        }
        self.second = false;
        self.code = self.code & 3 | (word >> 2) as u8 & 0x3c;
        self.address = self.address & 0x3fff | word << 14;
        if self.code & 0x20 == 0 || self.reg[1] & 0x10 == 0 {
            return None;
        }
        match self.reg[23] >> 6 {
            2 => self.fills = true,
            3 => {
                let mut from = usize::from(self.reg[21]) | usize::from(self.reg[22]) << 8;
                for _ in 0..self.length() {
                    self.vram[usize::from(self.address)] = self.vram[from & 0xffff];
                    from += 1;
                    self.address = self.address.wrapping_add(self.reg[15].into());
                }
                self.moved(from as u32);
            }
            _ => {
                let from = u32::from(self.reg[21]) | u32::from(self.reg[22]) << 8 | u32::from(self.reg[23] & 0x7f) << 16;
                let count = self.length();
                self.moved(from + count);
                return Some((from << 1, count));
            }
        }
        None
    }

    /// The copy's registers after it: nothing is left, and the source is past it.
    fn moved(&mut self, from: u32) {
        (self.reg[19], self.reg[20]) = (0, 0);
        (self.reg[21], self.reg[22]) = (from as u8, (from >> 8) as u8);
    }

    /// A word to the data port.
    pub fn data(&mut self, word: u16) {
        self.second = false;
        let at = usize::from(self.address);
        match self.code & 15 {
            1 => {
                self.vram[at] = (word >> 8) as u8;
                self.vram[at ^ 1] = word as u8;
            }
            3 => self.cram[at >> 1 & 63] = word & 0xeee,
            5 if at >> 1 & 63 < 40 => self.vsram[at >> 1 & 63] = word & 0x7ff,
            _ => {}
        }
        self.address = self.address.wrapping_add(self.reg[15].into());
        if std::mem::take(&mut self.fills) {
            for _ in 0..self.length() {
                self.vram[usize::from(self.address ^ 1)] = (word >> 8) as u8;
                self.address = self.address.wrapping_add(self.reg[15].into());
            }
            (self.reg[19], self.reg[20]) = (0, 0);
        }
    }

    pub fn read_data(&mut self) -> u16 {
        self.second = false;
        let at = usize::from(self.address);
        let word = match self.code & 15 {
            0 => self.word(at & 0xfffe),
            8 => self.cram[at >> 1 & 63],
            4 => self.vsram.get(at >> 1 & 63).copied().unwrap_or(0),
            _ => 0,
        };
        self.address = self.address.wrapping_add(self.reg[15].into());
        word
    }

    /// The status, `clock` clocks into the line.
    pub fn status(&mut self, clock: u32) -> u16 {
        self.second = false;
        let blank = self.line >= self.height() || self.reg[1] & 0x40 == 0;
        let between = !(LINE / 40..LINE * 33 / 40).contains(&clock);
        let status = 0x3600
            | u16::from(self.vertical) << 7
            | u16::from(self.overflow) << 6
            | u16::from(self.collision) << 5
            | u16::from(blank) << 3
            | u16::from(between) << 2
            | u16::from(self.pal);
        (self.overflow, self.collision) = (false, false);
        status
    }

    /// The line and the dot the beam is at, as the chip counts them: both leap back near their end.
    pub fn counters(&self, clock: u32) -> u16 {
        let line = self.line as u16;
        let (last, back) = match (self.pal, self.height()) {
            (false, _) => (0xea, 6),
            (true, 224) => (0x102, 0x39),
            _ => (0x10a, 0x39),
        };
        let line = if line > last { line - back } else { line };
        let dot = (clock * 0xd4 / LINE) as u16;
        let dot = if dot > 0xb6 { dot + 0x2d } else { dot };
        (line & 0xff) << 8 | dot & 0xff
    }

    /// A line starts: it is drawn, and the interrupts of the line before it are asked for.
    pub fn begin(&mut self, line: usize) {
        self.line = line;
        let height = self.height();
        if line < height {
            self.draw(line);
        }
        if line <= height {
            if self.counter == 0 {
                self.counter = self.reg[10];
                self.horizontal = true;
            } else {
                self.counter -= 1;
            }
        } else {
            self.counter = self.reg[10];
        }
        if line == height {
            self.vertical = true;
        }
    }

    /// The level of the interrupt it asks for.
    pub fn level(&self) -> u8 {
        if self.vertical && self.reg[1] & 0x20 != 0 {
            6
        } else if self.horizontal && self.reg[0] & 0x10 != 0 {
            4
        } else {
            0
        }
    }

    pub fn taken(&mut self, level: u8) {
        match level {
            6 => self.vertical = false,
            4 => self.horizontal = false,
            _ => {}
        }
    }

    /// A dot of a tile by the word that names it, with the palette and whether it is first.
    fn dot(&self, entry: u16, x: usize, y: usize) -> u8 {
        let x = if entry & 0x800 != 0 { 7 - x } else { x };
        let y = if entry & 0x1000 != 0 { 7 - y } else { y };
        self.of_tile(usize::from(entry & 0x7ff), x, y) | (entry >> 9) as u8 & 0x70
    }

    fn of_tile(&self, tile: usize, x: usize, y: usize) -> u8 {
        let byte = self.vram[(tile * 32 + y * 4 + x / 2) & 0xffff];
        if x & 1 == 0 { byte >> 4 } else { byte & 15 }
    }

    fn colour(&self, index: u8, light: usize) -> u32 {
        let c = usize::from(self.cram[usize::from(index & 0x3f)]);
        let level = |v: usize| LEVELS[[v, v * 2, v + 7][light]];
        level(c >> 1 & 7) << 16 | level(c >> 5 & 7) << 8 | level(c >> 9 & 7)
    }

    fn sprites(&mut self, y: usize, width: usize, out: &mut [u8; WIDTH]) {
        let wide = width == 320;
        let table = usize::from(self.reg[5] & if wide { 0x7e } else { 0x7f }) << 9;
        let (most, on_line, mut dots) = if wide { (80, 20, 320) } else { (64, 16, 256) };
        let (mut link, mut count, mut any) = (0, 0, false);
        for _ in 0..most {
            let at = table + link * 8;
            let top = i32::from(self.word(at) & 0x3ff) - 128;
            let size = self.vram[(at + 2) & 0xffff];
            let (across, down) = (i32::from(size >> 2 & 3) + 1, i32::from(size & 3) + 1);
            let row = y as i32 - top;
            if (0..down * 8).contains(&row) {
                count += 1;
                if count > on_line {
                    self.overflow = true;
                    break;
                }
                let entry = self.word(at + 4);
                let left = i32::from(self.word(at + 6) & 0x1ff) - 128;
                // One at the very left hides those after it, if it is not the line's first.
                if left == -128 && any {
                    break;
                }
                any |= left != -128;
                let row = if entry & 0x1000 != 0 { down * 8 - 1 - row } else { row };
                for dot in 0..across * 8 {
                    if dots == 0 {
                        self.overflow = true;
                        return;
                    }
                    dots -= 1;
                    let x = left + dot;
                    if !(0..width as i32).contains(&x) {
                        continue;
                    }
                    let column = if entry & 0x800 != 0 { across * 8 - 1 - dot } else { dot };
                    let tile = usize::from(entry & 0x7ff) + (column / 8 * down + row / 8) as usize;
                    let colour = self.of_tile(tile, column as usize & 7, row as usize & 7);
                    if colour == 0 {
                        continue;
                    }
                    if out[x as usize] & 15 != 0 {
                        self.collision = true;
                    } else {
                        out[x as usize] = colour | (entry >> 9) as u8 & 0x70;
                    }
                }
            }
            link = usize::from(self.vram[(at + 3) & 0xffff] & 0x7f);
            if link == 0 || link >= most {
                break;
            }
        }
    }

    fn draw(&mut self, y: usize) {
        let width = self.width();
        let back = self.reg[7] & 0x3f;
        if self.reg[1] & 0x40 == 0 {
            let colour = self.colour(back, 1);
            self.pixels[y * WIDTH..][..WIDTH].fill(colour);
            return;
        }
        let mut sprites = [0u8; WIDTH];
        self.sprites(y, width, &mut sprites);
        let size = |bits: u8| [32usize, 64, 32, 128][usize::from(bits & 3)];
        let (across, down) = (size(self.reg[16]), size(self.reg[16] >> 4));
        let names = [usize::from(self.reg[2] & 0x38) << 10, usize::from(self.reg[4] & 7) << 13];
        let (window, window_across) =
            if width == 320 { (usize::from(self.reg[3] & 0x3c) << 10, 64) } else { (usize::from(self.reg[3] & 0x3e) << 10, 32) };
        // How far the planes are moved: for all of the picture, for eight lines or for this one.
        let moved = (usize::from(self.reg[13] & 0x3f) << 10)
            + 4 * match self.reg[11] & 3 {
                0 => 0,
                1 => y & 7,
                2 => y & !7,
                _ => y,
            };
        let sideways = [usize::from(self.word(moved) & 0x3ff), usize::from(self.word(moved + 2) & 0x3ff)];
        let (window_down, window_right) = (usize::from(self.reg[18] & 0x1f) * 8, usize::from(self.reg[17] & 0x1f) * 16);
        let in_rows = if self.reg[18] & 0x80 != 0 { y >= window_down } else { y < window_down };
        let lights = self.reg[12] & 8 != 0;
        for x in 0..width {
            let plane = |n: usize| {
                let up = usize::from(self.vsram[if self.reg[11] & 4 != 0 { (x >> 4) * 2 + n } else { n }]);
                let (px, py) = (x.wrapping_sub(sideways[n]) & (across * 8 - 1), (y + up) & (down * 8 - 1));
                self.dot(self.word(names[n] + 2 * ((py >> 3) * across + (px >> 3))), px & 7, py & 7)
            };
            let in_window = in_rows || if self.reg[17] & 0x80 != 0 { x >= window_right } else { x < window_right };
            let a =
                if in_window { self.dot(self.word(window + 2 * ((y >> 3) * window_across + (x >> 3))), x & 7, y & 7) } else { plane(0) };
            let b = plane(1);
            let s = sprites[x];
            let solid = |dot: u8| dot & 15 != 0;
            let first = |dot: u8| dot & FIRST != 0;
            let mut under = back;
            for dot in [b, a] {
                if solid(dot) && !first(dot) {
                    under = dot;
                }
            }
            for dot in [b, a] {
                if solid(dot) && first(dot) {
                    under = dot;
                }
            }
            let over = |dot: u8| solid(dot) && first(dot);
            let wins = solid(s) && (first(s) || !over(a) && !over(b));
            // With lights, what no tile before the others covers is in shadow, and two of the
            // sprites' colours are no dots but light and shadow on what is under them.
            let base = usize::from(!lights || first(a) || first(b));
            let (dot, light) = match (wins, lights, s & 0x3f) {
                (false, ..) => (under, base),
                (true, true, 0x3e) => (under, base + 1),
                (true, true, 0x3f) => (under, 0),
                (true, true, _) if !first(s) && s & 15 != 14 => (s, base),
                (true, ..) => (s, 1),
            };
            let dot = if x < 8 && self.reg[0] & 0x20 != 0 { back } else { dot };
            self.pixels[y * WIDTH + x] = self.colour(dot, light);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A chip with the display on, one tile of colour 1 and a palette whose colour 1 is red.
    fn chip() -> Video {
        let mut video = Video::new(false);
        for (register, value) in [(1, 0x44), (2, 0x30), (4, 7), (12, 0x81), (15, 2), (16, 1), (13, 0x3c), (5, 0x6c)] {
            video.control(0x8000 | register << 8 | value);
        }
        // The tile at 0x20, the colour, and the tile's name at the first plane's start.
        for (first, second, words) in [(0x4020, 0, vec![0x1111; 16]), (0xc002, 0, vec![0x00e]), (0x4000, 3, vec![0x0001])] {
            video.control(first);
            video.control(second);
            for word in words {
                video.data(word);
            }
        }
        video
    }

    #[test]
    fn a_tile_is_where_its_plane_has_it() {
        let mut video = chip();
        video.begin(0);
        assert_eq!((video.pixels[0], video.pixels[7], video.pixels[8]), (0xff_0000, 0xff_0000, 0));
    }

    #[test]
    fn the_chip_fills_and_copies_by_itself() {
        let mut video = chip();
        for (register, value) in [(1, 0x54), (15, 1), (19, 4), (20, 0), (23, 0x80)] {
            video.control(0x8000 | register << 8 | value);
        }
        video.control(0x4100);
        assert_eq!(video.control(0x0080), None);
        video.data(0xab00);
        assert_eq!(video.vram[0x100..0x106], [0xab, 0, 0xab, 0xab, 0, 0xab]);
        // From the console's memory: it is asked for, twice the address the registers have.
        for (register, value) in [(19, 2), (21, 0x34), (22, 0x12), (23, 0x7f)] {
            video.control(0x8000 | register << 8 | value);
        }
        video.control(0x4200);
        assert_eq!(video.control(0x0080), Some((0xfe_2468, 2)));
    }

    #[test]
    fn the_end_of_the_picture_asks_for_an_interrupt() {
        let mut video = chip();
        video.control(0x8164);
        (0..224).for_each(|line| video.begin(line));
        assert_eq!(video.level(), 0);
        video.begin(224);
        assert_eq!((video.level(), video.status(0) & 0x88), (6, 0x88));
        video.taken(6);
        assert_eq!(video.level(), 0);
    }
}
