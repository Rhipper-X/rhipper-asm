//! The picture of the Game Boy Advance: four layers of tiles, of which two can be turned and
//! stretched or be one bitmap, 128 sprites that can be turned too, two windows and one in the
//! shape of sprites, and two layers mixed or a layer made brighter or darker.
//!
//! A line is drawn at once from what the registers say when it ends. Not here: the mosaic, and the
//! limit on how many sprites a line has time for.

pub const WIDTH: usize = 240;
pub const HEIGHT: usize = 160;

/// No dot of a layer.
const CLEAR: u16 = 0x8000;

/// A dot of the sprites' line.
#[derive(Debug, Clone, Copy)]
struct Dot {
    color: u16,
    priority: u8,
    /// It is mixed with what is under it, whatever the layers are set to.
    mixes: bool,
    /// A sprite that is a window is here.
    window: bool,
}

/// What a layer that can be turned is made of.
#[derive(Debug, Clone, Copy)]
enum Plane {
    Tiles,
    /// One picture of so many dots, each a color or a number of one, from a place in the memory.
    Colors(usize, usize),
    Numbers(usize),
}

pub struct Video {
    pub palette: Vec<u8>,
    pub vram: Vec<u8>,
    pub oam: Vec<u8>,
    pub pixels: Vec<u32>,
    /// Where in each of the two layers that can be turned the next line starts.
    pub starts: [[i32; 2]; 2],
}

impl Default for Video {
    fn default() -> Self {
        Self { palette: vec![0; 0x400], vram: vec![0; 0x1_8000], oam: vec![0; 0x400], pixels: vec![0; WIDTH * HEIGHT], starts: [[0; 2]; 2] }
    }
}

/// Whether a place is between the two ends a window's register has, which may go around the edge.
fn within(range: u16, at: usize) -> bool {
    let (from, to) = (usize::from(range >> 8), usize::from(range & 0xff));
    if from <= to { (from..to).contains(&at) } else { at >= from || at < to }
}

fn rgb(color: u16) -> u32 {
    let wide = |five: u16| u32::from(five & 31) << 3 | u32::from(five & 31) >> 2;
    wide(color) << 16 | wide(color >> 5) << 8 | wide(color >> 10)
}

/// Two colors, each by so many sixteenths.
fn mixed(top: u16, under: u16, by: (u16, u16)) -> u16 {
    let one = |shift: u16| ((top >> shift & 31) * by.0 + (under >> shift & 31) * by.1 >> 4).min(31) << shift;
    one(0) | one(5) | one(10)
}

impl Video {
    fn color(&self, number: usize) -> u16 {
        u16::from_le_bytes([self.palette[number * 2], self.palette[number * 2 + 1]]) & 0x7fff
    }

    fn pair(&self, at: usize) -> u16 {
        u16::from_le_bytes([self.vram[at], self.vram[at + 1]])
    }

    /// A layer that can be turned starts again where its registers say.
    pub fn restart(&mut self, io: &[u16], which: usize) {
        let at = 0x14 + which * 8;
        let point = |at: usize| ((u32::from(io[at + 1]) << 16 | u32::from(io[at])) << 4) as i32 >> 4;
        self.starts[which] = [point(at), point(at + 2)];
    }

    /// A line of a layer of tiles.
    fn tiles(&self, io: &[u16], n: usize, y: usize, out: &mut [u16; WIDTH]) {
        let control = io[4 + n];
        let (across, down) = (usize::from(io[8 + n * 2] & 0x1ff), usize::from(io[9 + n * 2] & 0x1ff));
        let tiles = usize::from(control >> 2 & 3) * 0x4000;
        let maps = usize::from(control >> 8 & 31) * 0x800;
        let (wide, tall) = (control & 0x4000 != 0, control & 0x8000 != 0);
        let sy = (y + down) & if tall { 511 } else { 255 };
        for (x, dot) in out.iter_mut().enumerate() {
            let sx = (x + across) & if wide { 511 } else { 255 };
            let map = match (wide, tall) {
                (true, true) => (sx >> 8) + (sy >> 8) * 2,
                (true, false) => sx >> 8,
                (false, true) => sy >> 8,
                _ => 0,
            };
            let entry = self.pair(maps + map * 0x800 + ((sy & 255) / 8 * 32 + (sx & 255) / 8) * 2);
            let tile = usize::from(entry & 0x3ff);
            let px = if entry & 0x400 != 0 { 7 - (sx & 7) } else { sx & 7 };
            let py = if entry & 0x800 != 0 { 7 - (sy & 7) } else { sy & 7 };
            let number = if control & 0x80 != 0 {
                let at = tiles + tile * 64 + py * 8 + px;
                if at < 0x1_0000 { usize::from(self.vram[at]) } else { 0 }
            } else {
                let at = tiles + tile * 32 + py * 4 + px / 2;
                let four = if at < 0x1_0000 { usize::from(self.vram[at] >> (px & 1) * 4 & 15) } else { 0 };
                if four == 0 { 0 } else { usize::from(entry >> 12) * 16 + four }
            };
            if number != 0 {
                *dot = self.color(number);
            }
        }
    }

    /// A line of a layer that can be turned.
    fn turned(&self, io: &[u16], n: usize, plane: Plane, out: &mut [u16; WIDTH]) {
        let control = io[4 + n];
        let which = n - 2;
        let (right, down) = (i32::from(io[0x10 + which * 8] as i16), i32::from(io[0x12 + which * 8] as i16));
        let [mut x, mut y] = self.starts[which];
        let tiles = usize::from(control >> 2 & 3) * 0x4000;
        let maps = usize::from(control >> 8 & 31) * 0x800;
        let size = 128usize << (control >> 14);
        let (width, height, around) = match plane {
            Plane::Tiles => (size, size, control & 0x2000 != 0),
            Plane::Colors(160, _) => (160, 128, false),
            _ => (WIDTH, HEIGHT, false),
        };
        for dot in out.iter_mut() {
            let (mut px, mut py) = ((x >> 8) as isize, (y >> 8) as isize);
            x += right;
            y += down;
            if around {
                (px, py) = (px.rem_euclid(width as isize), py.rem_euclid(height as isize));
            } else if px < 0 || py < 0 || px >= width as isize || py >= height as isize {
                continue;
            }
            let (px, py) = (px as usize, py as usize);
            match plane {
                Plane::Tiles => {
                    let tile = usize::from(self.vram[(maps + py / 8 * (size / 8) + px / 8) & 0xffff]);
                    let number = self.vram[(tiles + tile * 64 + (py & 7) * 8 + (px & 7)) & 0xffff];
                    if number != 0 {
                        *dot = self.color(usize::from(number));
                    }
                }
                Plane::Colors(width, from) => *dot = self.pair(from + (py * width + px) * 2) & 0x7fff,
                Plane::Numbers(from) => {
                    let number = self.vram[from + py * WIDTH + px];
                    if number != 0 {
                        *dot = self.color(usize::from(number));
                    }
                }
            }
        }
    }

    /// The sprites of a line. The first of two in one place is the one that is seen.
    fn sprites(&self, io: &[u16], y: usize, out: &mut [Dot; WIDTH]) {
        const SIZES: [[(usize, usize); 4]; 3] =
            [[(8, 8), (16, 16), (32, 32), (64, 64)], [(16, 8), (32, 8), (32, 16), (64, 32)], [(8, 16), (8, 32), (16, 32), (32, 64)]];
        let oam = |at: usize| u16::from_le_bytes([self.oam[at], self.oam[at + 1]]);
        let bitmap = io[0] & 7 >= 3;
        let in_row = io[0] & 0x40 != 0;
        for n in 0..128 {
            let (first, second, third) = (oam(n * 8), oam(n * 8 + 2), oam(n * 8 + 4));
            let (turns, twice) = (first & 0x100 != 0, first & 0x200 != 0);
            let shape = usize::from(first >> 14);
            if !turns && twice || shape == 3 {
                continue;
            }
            let (width, height) = SIZES[shape][usize::from(second >> 14)];
            let (box_w, box_h) = if turns && twice { (width * 2, height * 2) } else { (width, height) };
            let sy = y.wrapping_sub(usize::from(first & 0xff)) & 0xff;
            if sy >= box_h {
                continue;
            }
            let kind = first >> 10 & 3;
            let wide = first & 0x2000 != 0;
            let tile = usize::from(third & 0x3ff);
            let priority = (third >> 10 & 3) as u8;
            let matrix = if turns {
                let group = usize::from(second >> 9 & 31) * 32;
                [6, 14, 22, 30].map(|at| i32::from(oam(group + at) as i16))
            } else {
                [0x100, 0, 0, 0x100]
            };
            for bx in 0..box_w {
                let x = (usize::from(second & 0x1ff) + bx) & 0x1ff;
                if x >= WIDTH {
                    continue;
                }
                let (tx, ty) = if turns {
                    let (cx, cy) = (bx as i32 - box_w as i32 / 2, sy as i32 - box_h as i32 / 2);
                    let tx = (matrix[0] * cx + matrix[1] * cy >> 8) + width as i32 / 2;
                    let ty = (matrix[2] * cx + matrix[3] * cy >> 8) + height as i32 / 2;
                    if tx < 0 || ty < 0 || tx >= width as i32 || ty >= height as i32 {
                        continue;
                    }
                    (tx as usize, ty as usize)
                } else {
                    (if second & 0x1000 != 0 { width - 1 - bx } else { bx }, if second & 0x2000 != 0 { height - 1 - sy } else { sy })
                };
                let step = if wide { 2 } else { 1 };
                let number =
                    if in_row { tile + (ty / 8 * (width / 8) + tx / 8) * step } else { tile + ty / 8 * 32 + tx / 8 * step } & 0x3ff;
                if bitmap && number < 512 {
                    continue;
                }
                let at = 0x1_0000 + number * 32;
                let color = if wide {
                    usize::from(self.vram[(at + (ty & 7) * 8 + (tx & 7)) & 0x1_7fff])
                } else {
                    let four = usize::from(self.vram[(at + (ty & 7) * 4 + (tx & 7) / 2) & 0x1_7fff] >> (tx & 1) * 4 & 15);
                    if four == 0 { 0 } else { usize::from(third >> 12) * 16 + four }
                };
                if color == 0 {
                    continue;
                }
                if kind == 2 {
                    out[x].window = true;
                } else if out[x].color == CLEAR || priority < out[x].priority {
                    out[x] = Dot { color: self.color(0x100 + color), priority, mixes: kind == 1, window: out[x].window };
                }
            }
        }
    }

    /// Draws a line of the picture from the registers as they are.
    pub fn line(&mut self, io: &[u16], y: usize) {
        let display = io[0];
        let row = y * WIDTH;
        if display & 0x80 != 0 {
            self.pixels[row..row + WIDTH].fill(0x00ff_ffff);
            return;
        }
        let mut layers = [[CLEAR; WIDTH]; 4];
        let on = |n: usize| display >> (8 + n) & 1 != 0;
        let frame = if display & 0x10 != 0 { 0xa000 } else { 0 };
        let mut there = [false; 4];
        match display & 7 {
            0 => (0..4).for_each(|n| there[n] = on(n)),
            1 => (0..3).for_each(|n| there[n] = on(n)),
            2..=5 => (2..if display & 7 == 2 { 4 } else { 3 }).for_each(|n| there[n] = on(n)),
            _ => {}
        }
        for n in (0..4).filter(|n| there[*n]) {
            match (display & 7, n) {
                (0, _) | (1, 0 | 1) => self.tiles(io, n, y, &mut layers[n]),
                (1 | 2, _) => self.turned(io, n, Plane::Tiles, &mut layers[n]),
                (3, _) => self.turned(io, n, Plane::Colors(WIDTH, 0), &mut layers[n]),
                (4, _) => self.turned(io, n, Plane::Numbers(frame), &mut layers[n]),
                _ => self.turned(io, n, Plane::Colors(160, frame), &mut layers[n]),
            }
        }
        for which in 0..2 {
            self.starts[which][0] += i32::from(io[0x11 + which * 8] as i16);
            self.starts[which][1] += i32::from(io[0x13 + which * 8] as i16);
        }
        let mut sprites = [Dot { color: CLEAR, priority: 4, mixes: false, window: false }; WIDTH];
        if display & 0x1000 != 0 {
            self.sprites(io, y, &mut sprites);
        }
        // The layers from the front to the back.
        let priority = |n: usize| (io[4 + n] & 3) as u8;
        let mut order: Vec<usize> = (0..4).filter(|n| there[*n]).collect();
        order.sort_by_key(|n| (priority(*n), *n));
        let windows = display >> 13;
        let down = [windows & 1 != 0 && within(io[0x22], y), windows & 2 != 0 && within(io[0x23], y)];
        let (inside, outside) = (io[0x24], io[0x25]);
        let (control, by) = (io[0x28], ((io[0x29] & 31).min(16), (io[0x29] >> 8 & 31).min(16)));
        let fade = (io[0x2a] & 31).min(16);
        let backdrop = self.color(0);
        for x in 0..WIDTH {
            let sprite = sprites[x];
            let shown = match windows {
                0 => 0x3f,
                _ if down[0] && within(io[0x20], x) => inside & 0x3f,
                _ if down[1] && within(io[0x21], x) => inside >> 8 & 0x3f,
                _ if windows & 4 != 0 && sprite.window => outside >> 8 & 0x3f,
                _ => outside & 0x3f,
            };
            let mut found = [(backdrop, 5usize); 2];
            let mut count = 0;
            let mut sprite_left = shown & 0x10 != 0 && sprite.color != CLEAR;
            for n in &order {
                if sprite_left && sprite.priority <= priority(*n) && count < 2 {
                    found[count] = (sprite.color, 4);
                    count += 1;
                    sprite_left = false;
                }
                if count < 2 && shown >> n & 1 != 0 && layers[*n][x] != CLEAR {
                    found[count] = (layers[*n][x], *n);
                    count += 1;
                }
            }
            if sprite_left && count < 2 {
                found[count] = (sprite.color, 4);
            }
            let [(top, layer), (under, below)] = found;
            let (first, second) = (control >> layer & 1 != 0, control >> (8 + below) & 1 != 0);
            let color = match control >> 6 & 3 {
                _ if shown & 0x20 == 0 => top,
                _ if layer == 4 && sprite.mixes && second => mixed(top, under, by),
                1 if first && second => mixed(top, under, by),
                2 if first => mixed(top, 0x7fff, (16 - fade, fade)),
                3 if first => mixed(top, 0, (16 - fade, fade)),
                _ => top,
            };
            self.pixels[row + x] = rgb(color);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(bytes: &mut [u8], at: usize, value: u16) {
        bytes[at..at + 2].copy_from_slice(&value.to_le_bytes());
    }

    #[test]
    fn a_tile_a_sprite_and_a_window() {
        let mut video = Video::default();
        let mut io = vec![0u16; 0x200];
        // The first layer of tiles and the sprites; tile 1 is all of color 1, which is red.
        (io[0], io[4]) = (0x1100, 0x0100);
        video.vram[32..64].fill(0x11);
        set(&mut video.vram, 0x800, 1);
        set(&mut video.palette, 2, 0x001f);
        set(&mut video.palette, 0x202, 0x7c00);
        // A sprite of eight dots at 4, 0 with the same tile, which is blue there.
        video.vram[0x1_0000 + 32..0x1_0000 + 64].fill(0x11);
        set(&mut video.oam, 0, 0);
        set(&mut video.oam, 2, 4);
        set(&mut video.oam, 4, 1);
        (1..128).for_each(|n| set(&mut video.oam, n * 8, 0x200));
        video.line(&io, 0);
        assert_eq!(video.pixels[..13], [0xff_0000, 0xff_0000, 0xff_0000, 0xff_0000, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0]);
        // A window over the first two dots that has the layer and no sprites; outside it nothing.
        io[0] |= 0x2000;
        (io[0x20], io[0x22], io[0x24], io[0x25]) = (0x0006, 0x00a0, 0x0001, 0x0010);
        video.line(&io, 0);
        assert_eq!(video.pixels[..8], [0xff_0000, 0xff_0000, 0xff_0000, 0xff_0000, 0xff_0000, 0xff_0000, 0xff, 0xff]);
    }

    #[test]
    fn two_layers_are_mixed_and_a_bitmap_is_turned() {
        let mut video = Video::default();
        let mut io = vec![0u16; 0x200];
        // A bitmap of colors whose dot at 2, 1 is green, drawn twice as large.
        io[0] = 0x0403;
        set(&mut video.vram, (240 + 2) * 2, 0x03e0);
        (io[0x10], io[0x13]) = (0x80, 0x80);
        video.line(&io, 0);
        video.line(&io, 1);
        video.line(&io, 2);
        assert_eq!(video.pixels[2 * WIDTH + 3..2 * WIDTH + 7], [0, 0x00ff00, 0x00ff00, 0]);
        // Half of it and half of the white behind it.
        set(&mut video.palette, 0, 0x7fff);
        video.restart(&io, 0);
        (io[0x28], io[0x29]) = (0x2044, 0x0808);
        (0..3).for_each(|y| video.line(&io, y));
        assert_eq!(video.pixels[2 * WIDTH + 4], 0x7bff7b);
    }
}
