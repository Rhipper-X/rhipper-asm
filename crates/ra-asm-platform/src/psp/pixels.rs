//! What the PSP's graphics engine does to pixels: shapes filled in sixteenths of a pixel, images
//! read through palettes and compressed blocks, and the tests and the blending before a write.

use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::atomic::{AtomicU32, AtomicU64};

use super::ge::{Memory, Reach, float, op};
use crate::ps2::draw::share;

/// The rows a thread takes at a time, and the pixels that are not worth waking the others for.
const BAND: i32 = 16;
const SMALL: i64 = 4096;

/// A pixel of 16 bits as one of 32: red in the low byte, alpha in the high one.
pub fn widened(pixel: u32, format: u32) -> u32 {
    let five = |x: u32| (x & 31) << 3 | (x & 31) >> 2;
    match format {
        0 => five(pixel) | ((pixel >> 5 & 63) << 2 | (pixel >> 9 & 3)) << 8 | five(pixel >> 11) << 16 | 0xff00_0000,
        1 => five(pixel) | five(pixel >> 5) << 8 | five(pixel >> 10) << 16 | (pixel >> 15 & 1) * 0xff00_0000,
        2 => (0..4).fold(0, |sum, n| sum | (pixel >> (4 * n) & 15) * 17 << (8 * n)),
        _ => pixel,
    }
}

/// The other way: a pixel of 32 bits as its format keeps it.
pub fn narrowed(pixel: u32, format: u32) -> u32 {
    let [r, g, b, a] = pixel.to_le_bytes().map(u32::from);
    match format {
        0 => r >> 3 | g >> 2 << 5 | b >> 3 << 11,
        1 => r >> 3 | g >> 3 << 5 | b >> 3 << 10 | a >> 7 << 15,
        2 => r >> 4 | g >> 4 << 4 | b >> 4 << 8 | a >> 4 << 12,
        _ => pixel,
    }
}

/// A vertex on the screen.
#[derive(Debug, Clone, Copy, Default)]
pub struct Corner {
    /// Sixteenths of a pixel.
    pub x: i32,
    pub y: i32,
    pub z: f32,
    /// One over the distance.
    pub part: f32,
    pub color: [f32; 4],
    pub shine: [f32; 3],
    /// Divided by the distance, as is the one in its third place.
    pub texture: [f32; 3],
    pub fog: f32,
}

/// The values that are interpolated.
const VALUES: usize = 12;

impl Corner {
    #[inline]
    fn values(&self) -> [f32; VALUES] {
        let ([r, g, b, a], [x, y, z], [u, v, q]) = (self.color, self.shine, self.texture);
        [r, g, b, a, x, y, z, self.z, u, v, q, self.fog]
    }

    #[inline]
    fn of([r, g, b, a, x, y, z, depth, u, v, q, fog]: [f32; VALUES]) -> Self {
        // A step too far at an edge must not leave what a colour can be.
        let color = [r, g, b, a].map(|x| x.clamp(0.0, 255.0));
        Self { z: depth.clamp(0.0, 65535.0), color, shine: [x, y, z], texture: [u, v, q], fog, ..Self::default() }
    }
}

type Color = [i32; 4];

fn data(state: &[u32; 256], op: usize) -> u32 {
    state[op] & 0xff_ffff
}

/// The image a drawing takes its colours from.
#[derive(Debug, Clone, Copy)]
pub struct Image {
    pub at: u32,
    /// The pixels from one row to the next, and those of the image itself.
    pub row: u32,
    pub wide: u32,
    pub high: u32,
    pub format: u32,
    woven: bool,
    palette: u32,
    clamps: [bool; 2],
    smooth: bool,
}

impl Image {
    pub fn new(state: &[u32; 256]) -> Option<Self> {
        if data(state, op::TEXTURING) & 1 == 0 {
            return None;
        }
        let (wide, size) = (data(state, op::IMAGE_WIDTH), data(state, op::IMAGE_SIZE));
        let (wrap, filter) = (data(state, op::WRAP), data(state, op::FILTER));
        Some(Self {
            at: data(state, op::IMAGE) & 0xff_fff0 | (wide & 0xf_0000) << 8,
            row: wide & 0x7ff,
            wide: 1 << (size & 15).min(9),
            high: 1 << (size >> 8 & 15).min(9),
            format: data(state, op::IMAGE_FORMAT) & 15,
            woven: data(state, op::IMAGE_MODE) & 1 != 0,
            palette: data(state, op::PALETTE_FORMAT),
            clamps: [wrap & 1 != 0, wrap >> 8 & 1 != 0],
            smooth: filter >> 8 & 1 != 0,
        })
    }

    /// One pixel of the image.
    pub fn texel(&self, x: u32, y: u32, palette: &[u8; 1024], memory: Memory) -> u32 {
        if self.format >= 8 {
            return self.packed(x, y, memory);
        }
        let bits = [16, 16, 16, 32, 4, 8, 16, 32][self.format as usize];
        let (row, byte) = (self.row * bits / 8, x * bits / 8);
        let offset = if self.woven {
            // Blocks of sixteen bytes by eight rows.
            ((y / 8) * (row / 16) + byte / 16) * 128 + (y % 8) * 16 + byte % 16
        } else {
            y * row + byte
        };
        let at = self.at + offset;
        let word = memory.word(at) >> (8 * (at & 3));
        let raw = match bits {
            4 => word >> (4 * (x & 1)) & 15,
            8 => word & 0xff,
            16 => word & 0xffff,
            _ => word,
        };
        if self.format < 4 {
            return widened(raw, self.format);
        }
        let entry = (raw >> (self.palette >> 2 & 31) & (self.palette >> 8 & 0xff) | (self.palette >> 16 & 31) << 4) as usize;
        match self.palette & 3 {
            3 => {
                let at = (entry & 0xff) * 4;
                u32::from_le_bytes([palette[at], palette[at + 1], palette[at + 2], palette[at + 3]])
            }
            format => {
                let at = (entry & 0x1ff) * 2;
                widened(u32::from(u16::from_le_bytes([palette[at], palette[at + 1]])), format)
            }
        }
    }

    /// One pixel of an image packed in blocks of four by four.
    fn packed(&self, x: u32, y: u32, memory: Memory) -> u32 {
        let size = if self.format == 8 { 8 } else { 16 };
        let at = self.at + (y / 4 * (self.row / 4) + x / 4) * size;
        let mut block = [0; 16];
        for (n, four) in block.chunks_exact_mut(4).take(size as usize / 4).enumerate() {
            four.copy_from_slice(&memory.word(at + 4 * n as u32).to_le_bytes());
        }
        let half = |at: usize| u32::from(u16::from_le_bytes([block[at], block[at + 1]]));
        let (first, second) = (half(4), half(6));
        // Red is in the high bits here.
        let turned = |c: u32| widened(c >> 11 | c & 0x7e0 | (c & 31) << 11, 0).to_le_bytes().map(u32::from);
        let (a, b) = (turned(first), turned(second));
        let which = block[(y & 3) as usize] >> (2 * (x & 3)) & 3;
        let solid = self.format != 8 || first > second;
        let mix = |from: u32, to: u32, by: u32| [0, 1, 2].map(|n| (a[n] * from + b[n] * to) / by);
        let color = match which {
            0 => mix(1, 0, 1),
            1 => mix(0, 1, 1),
            2 if solid => mix(2, 1, 3),
            2 => mix(1, 1, 2),
            _ if solid => mix(1, 2, 3),
            _ => return 0,
        };
        let alpha = match self.format {
            8 => 255,
            9 => (half(8 + 2 * (y & 3) as usize) >> (4 * (x & 3)) & 15) * 17,
            _ => {
                let bits = (0..6).fold(0u64, |sum, n| sum | u64::from(block[8 + n]) << (8 * n));
                let (a, b) = (u32::from(block[14]), u32::from(block[15]));
                match (bits >> (3 * (4 * (y & 3) + (x & 3))) & 7) as u32 {
                    0 => a,
                    1 => b,
                    n if a > b => (a * (8 - n) + b * (n - 1)) / 7,
                    6 => 0,
                    7 => 255,
                    n => (a * (6 - n) + b * (n - 1)) / 5,
                }
            }
        };
        color[0] | color[1] << 8 | color[2] << 16 | alpha << 24
    }

    /// The colour at a place in the image, in its pixels.
    #[inline]
    fn sample(&self, u: f32, v: f32, texel: impl Fn(u32, u32) -> u32) -> Color {
        let held = |at: i32, size: u32, clamps: bool| if clamps { at.clamp(0, size as i32 - 1) as u32 } else { at as u32 & (size - 1) };
        let near = |x: i32, y: i32| texel(held(x, self.wide, self.clamps[0]), held(y, self.high, self.clamps[1]));
        if !self.smooth {
            return four(near(below(u), below(v)));
        }
        // Between four pixels, in sixteenths.
        let (u, v) = (below((u - 0.5) * 16.0), below((v - 0.5) * 16.0));
        let (x, y, right, down) = (u >> 4, v >> 4, (u & 15) as u32, (v & 15) as u32);
        if right | down == 0 {
            return four(near(x, y));
        }
        // Two colours at a time, each with room for its product: the weights are 256 in all.
        let weighed = [
            (near(x, y), (16 - right) * (16 - down)),
            (near(x + 1, y), right * (16 - down)),
            (near(x, y + 1), (16 - right) * down),
            (near(x + 1, y + 1), right * down),
        ];
        let (even, odd) = weighed.iter().fold((0u32, 0u32), |(even, odd), (color, weight)| {
            (even.wrapping_add((color & 0xff_00ff) * weight), odd.wrapping_add((color >> 8 & 0xff_00ff) * weight))
        });
        four(even >> 8 & 0xff_00ff | odd & 0xff00_ff00)
    }
}

#[derive(Clone, Copy)]
enum Shape {
    Point(Corner),
    Line([Corner; 2]),
    Sprite([Corner; 2]),
    Triangle([Corner; 3]),
}

/// Everything a drawing's pixels go through, read from the state once.
#[derive(Clone)]
pub struct Painter {
    /// What is to be painted yet, and the pixels of the boxes around it.
    shapes: Vec<Shape>,
    area: i64,
    pub image: Option<Image>,
    /// All of the image's pixels, where that is less work than to look each up.
    read_before: Option<Arc<[u32]>>,
    pub palette: [u8; 1024],
    pub painted: u64,
    /// The coordinates are the screen's own.
    flat: bool,
    /// The bits of what is cleared: colour, alpha, depth.
    clear: Option<u32>,
    frame: usize,
    frame_row: usize,
    format: u32,
    depth: usize,
    depth_row: usize,
    /// The first and last column and row drawn in.
    bounds: [i32; 4],
    smooth: bool,
    function: u32,
    environment: Color,
    fog: Option<Color>,
    depths: [f32; 2],
    color_test: Option<[u32; 3]>,
    alpha_test: Option<u32>,
    stencil: Option<(u32, u32)>,
    depth_test: Option<u32>,
    depth_kept: bool,
    blend: Option<u32>,
    fixed: [Color; 2],
    dither: Option<[u32; 4]>,
    logic: Option<u32>,
    /// The bits of the frame that stay.
    kept: u32,
}

/// The whole number at or below one.
#[inline]
fn below(x: f32) -> i32 {
    let near = x as i32;
    near - i32::from(near as f32 > x)
}

/// A product of two parts of 255 as one, to the nearest.
#[inline]
fn part(x: i32) -> i32 {
    let x = x + 128;
    (x + (x >> 8)) >> 8
}

#[inline]
fn four(color: u32) -> Color {
    color.to_le_bytes().map(i32::from)
}

/// The eight comparisons, by their number.
fn holds<T: PartialOrd>(function: u32, a: T, b: T) -> bool {
    match function & 7 {
        0 => false,
        1 => true,
        2 => a == b,
        3 => a != b,
        4 => a < b,
        5 => a <= b,
        6 => a > b,
        _ => a >= b,
    }
}

impl Painter {
    pub fn new(state: &[u32; 256], flat: bool) -> Self {
        let data = |op: usize| data(state, op);
        let on = |op: usize| data(op) & 1 != 0;
        let clear = on(op::CLEAR).then(|| data(op::CLEAR) >> 8 & 7);
        let two = |op: usize| [(data(op) & 0x3ff) as i32, (data(op) >> 10 & 0x3ff) as i32];
        let (from, to, last) = (two(op::SCISSOR), two(op::SCISSOR + 1), two(op::REGION + 1));
        Self {
            shapes: Vec::new(),
            area: 0,
            image: if clear.is_some() { None } else { Image::new(state) },
            read_before: None,
            palette: [0; 1024],
            painted: 0,
            flat,
            clear,
            frame: (data(op::FRAME) & 0x1f_fff0) as usize,
            frame_row: (data(op::FRAME_WIDTH) & 0x7fc) as usize,
            format: data(op::PIXEL) & 3,
            depth: (data(op::DEPTH) & 0x1f_fff0) as usize,
            depth_row: (data(op::DEPTH_WIDTH) & 0x7fc) as usize,
            bounds: [from[0], from[1], to[0].min(last[0]), to[1].min(last[1])],
            smooth: on(op::SHADING),
            function: data(op::FUNCTION),
            environment: four(data(op::ENVIRONMENT)),
            fog: (on(op::FOGGING) && !flat && clear.is_none()).then(|| four(data(op::FOG_COLOR))),
            depths: [data(op::DEPTH_LEAST) & 0xffff, data(op::DEPTH_MOST) & 0xffff].map(|x| x as f32),
            color_test: on(op::COLOR_TESTING).then(|| [op::COLOR_TEST, op::COLOR_WANTED, op::COLOR_MASK].map(data)),
            alpha_test: on(op::ALPHA_TESTING).then(|| data(op::ALPHA_TEST)),
            stencil: on(op::STENCIL_TESTING).then(|| (data(op::STENCIL_TEST), data(op::STENCIL_DOES))),
            depth_test: on(op::DEPTH_TESTING).then(|| data(op::DEPTH_TEST) & 7),
            depth_kept: on(op::DEPTH_KEPT),
            blend: on(op::BLENDING).then(|| data(op::BLEND)),
            fixed: [four(data(op::BLEND_FIXED)), four(data(op::BLEND_FIXED + 1))],
            dither: on(op::DITHERING).then(|| std::array::from_fn(|n| data(op::DITHER + n))),
            logic: on(op::LOGIC).then(|| data(op::LOGIC_OP) & 15),
            kept: data(op::KEPT) | (data(op::KEPT_ALPHA) & 0xff) << 24,
        }
    }

    pub fn clears(&self) -> bool {
        self.clear.is_some()
    }

    /// The first and the last pixel whose middle is from one coordinate up to another.
    fn span(from: i32, to: i32, least: i32, most: i32) -> (i32, i32) {
        (((from + 7) >> 4).max(least), ((to + 7) >> 4).min(most + 1))
    }

    fn push(&mut self, shape: Shape, corners: &[Corner]) {
        let across = |of: fn(&Corner) -> i32, most: i32| {
            let (from, to) = corners.iter().fold((i32::MAX, i32::MIN), |(from, to), corner| (from.min(of(corner)), to.max(of(corner))));
            i64::from((to.min(most * 16) - from.max(0)).max(16) / 16)
        };
        self.area += across(|corner| corner.x, self.bounds[2] + 1) * across(|corner| corner.y, self.bounds[3] + 1);
        self.shapes.push(shape);
    }

    pub fn point(&mut self, a: &Corner) {
        self.push(Shape::Point(*a), &[*a]);
    }

    pub fn line(&mut self, a: &Corner, b: &Corner) {
        self.push(Shape::Line([*a, *b]), &[*a, *b]);
    }

    /// A rectangle between two corners, with the colour and the depth of the second.
    pub fn sprite(&mut self, a: &Corner, b: &Corner) {
        self.push(Shape::Sprite([*a, *b]), &[*a, *b]);
    }

    pub fn triangle(&mut self, corners: &[Corner; 3]) {
        self.push(Shape::Triangle(*corners), corners);
    }

    /// Whether a pixel may be read where another row's is written: then the rows go in their order.
    fn tangled(&self) -> bool {
        let rows = self.bounds[3] as usize + 1;
        let bytes = if self.format == 3 { 4 } else { 2 };
        let frame = self.frame..self.frame + self.frame_row * bytes * rows;
        let depth = self.depth..self.depth + self.depth_row * 2 * rows;
        let meet = |a: &std::ops::Range<usize>, b: &std::ops::Range<usize>| a.start < b.end && b.start < a.end;
        let deep = self.clear.map_or(self.depth_test.is_some(), |what| what & 4 != 0);
        // What is past a buffer's width is in the place of rows further down.
        let wide = self.bounds[2] as usize >= self.frame_row || deep && self.bounds[2] as usize >= self.depth_row;
        let read = self.image.filter(|image| image.at >> 24 & 0x1f == 4).is_some_and(|image| {
            let start = (image.at & 0x1f_ffff) as usize;
            let image = start..start + (image.row.max(image.wide) * image.high * 4) as usize;
            meet(&image, &frame) || deep && meet(&image, &depth)
        });
        wide || read || deep && meet(&frame, &depth)
    }

    /// Paints what was given, each row by one thread.
    pub fn finish(&mut self, reach: &mut Reach) {
        let shapes = std::mem::take(&mut self.shapes);
        let memory = reach.shared();
        if self.area < SMALL || self.tangled() {
            shapes.iter().for_each(|shape| self.paint(shape, memory));
            return;
        }
        // One between pixels looks four up for each it paints.
        self.read_before =
            self.image.filter(|image| i64::from(image.wide * image.high) < self.area * if image.smooth { 4 } else { 1 }).map(|image| {
                (0..image.high)
                    .flat_map(|y| (0..image.wide).map(move |x| (x, y)))
                    .map(|(x, y)| image.texel(x, y, &self.palette, memory))
                    .collect()
            });
        let [_, top, _, bottom] = self.bounds;
        let painted = AtomicU64::new(0);
        let whole: &Self = self;
        share((bottom / BAND - top / BAND + 1).max(0) as usize, &|band| {
            let mut painter = whole.clone();
            let from = (top / BAND + band as i32) * BAND;
            (painter.bounds[1], painter.bounds[3]) = (top.max(from), bottom.min(from + BAND - 1));
            painter.painted = 0;
            shapes.iter().for_each(|shape| painter.paint(shape, memory));
            painted.fetch_add(painter.painted, Relaxed);
        });
        self.painted += painted.into_inner();
    }

    fn paint(&mut self, shape: &Shape, memory: Memory) {
        match shape {
            Shape::Point(a) => self.paint_point(a, memory),
            Shape::Line([a, b]) => self.paint_line(a, b, memory),
            Shape::Sprite([a, b]) => self.paint_sprite(a, b, memory),
            Shape::Triangle(corners) => self.paint_triangle(corners, memory),
        }
    }

    fn paint_point(&mut self, a: &Corner, memory: Memory) {
        self.pixel(a.x >> 4, a.y >> 4, a, memory);
    }

    fn paint_line(&mut self, a: &Corner, b: &Corner, memory: Memory) {
        let steps = ((b.x - a.x).abs().max((b.y - a.y).abs()) / 16).max(1);
        if steps > 1 << 14 {
            return;
        }
        let flat = if self.smooth { None } else { Some(b) };
        for n in 0..steps {
            let t = n as f32 / steps as f32;
            let mut at = Self::mixed([a, b], [1.0 - t, t], flat);
            at.x = a.x + ((b.x - a.x) as f32 * t) as i32;
            at.y = a.y + ((b.y - a.y) as f32 * t) as i32;
            self.pixel(at.x >> 4, at.y >> 4, &at, memory);
        }
    }

    /// What is interpolated, by the weight of each corner; the colours are one corner's when flat.
    #[inline]
    fn mixed<const N: usize>(corners: [&Corner; N], weights: [f32; N], flat: Option<&Corner>) -> Corner {
        let mut out = Corner::default();
        for (corner, weight) in corners.iter().zip(weights) {
            out.z += corner.z * weight;
            out.fog += corner.fog * weight;
            (0..3).for_each(|n| out.texture[n] += corner.texture[n] * weight);
            if flat.is_none() {
                (0..4).for_each(|n| out.color[n] += corner.color[n] * weight);
                (0..3).for_each(|n| out.shine[n] += corner.shine[n] * weight);
            }
        }
        if let Some(flat) = flat {
            (out.color, out.shine) = (flat.color, flat.shine);
        }
        out
    }

    fn paint_sprite(&mut self, a: &Corner, b: &Corner, memory: Memory) {
        let (left, right) = Self::span(a.x.min(b.x), a.x.max(b.x), self.bounds[0], self.bounds[2]);
        let (top, bottom) = Self::span(a.y.min(b.y), a.y.max(b.y), self.bounds[1], self.bounds[3]);
        let part = |c: &Corner| [c.texture[0] / c.texture[2], c.texture[1] / c.texture[2]];
        let (from, to) = (part(a), part(b));
        // Corners given up one diagonal and not the other turn the image by a quarter.
        let turned = (a.x < b.x) != (a.y < b.y);
        let (wide, high) = ((b.x - a.x) as f32, (b.y - a.y) as f32);
        for y in top..bottom {
            let down = (y * 16 + 8 - a.y) as f32 / high;
            for x in left..right {
                let across = (x * 16 + 8 - a.x) as f32 / wide;
                let (by_u, by_v) = if turned { (down, across) } else { (across, down) };
                let at = Corner { texture: [from[0] + (to[0] - from[0]) * by_u, from[1] + (to[1] - from[1]) * by_v, 1.0], ..*b };
                self.pixel(x, y, &at, memory);
            }
        }
    }

    fn paint_triangle(&mut self, corners: &[Corner; 3], memory: Memory) {
        let [a, mut b, mut c] = [&corners[0], &corners[1], &corners[2]];
        let cross =
            |a: &Corner, b: &Corner, x: i32, y: i32| i64::from(b.x - a.x) * i64::from(y - a.y) - i64::from(b.y - a.y) * i64::from(x - a.x);
        let mut area = cross(a, b, c.x, c.y);
        if area == 0 {
            return;
        }
        if area < 0 {
            (b, c, area) = (c, b, -area);
        }
        let flat = if self.smooth { None } else { Some(&corners[2]) };
        let (xs, ys) = ([a.x, b.x, c.x], [a.y, b.y, c.y]);
        let least = |of: [i32; 3]| of[0].min(of[1]).min(of[2]);
        let most = |of: [i32; 3]| of[0].max(of[1]).max(of[2]);
        let (left, right) = Self::span(least(xs), most(xs) + 1, self.bounds[0], self.bounds[2]);
        let (top, bottom) = Self::span(least(ys), most(ys) + 1, self.bounds[1], self.bounds[3]);
        // An edge's own pixels are inside only on the top and the left.
        let sides = [(b, c), (c, a), (a, b)];
        let edge = sides.map(|(a, b)| if b.y < a.y || b.y == a.y && b.x > a.x { 0 } else { 1i64 });
        let across = sides.map(|(a, b)| -16 * i64::from(b.y - a.y));
        // Each value along a row is a line's: what it is at the row's start, and a pixel's step.
        let parts = [a, b, c].map(Corner::values);
        let along = |weights: [i64; 3]| -> [f32; VALUES] {
            let weights = weights.map(|w| w as f32 / area as f32);
            std::array::from_fn(|n| parts[0][n] * weights[0] + parts[1][n] * weights[1] + parts[2][n] * weights[2])
        };
        let step = along(across);
        for y in top..bottom {
            let mut at = sides.map(|(a, b)| cross(a, b, left * 16 + 8, y * 16 + 8));
            let start = along(at);
            let mut inside = false;
            for x in left..right {
                if (0..3).all(|n| at[n] >= edge[n]) {
                    inside = true;
                    let on = (x - left) as f32;
                    let mut mixed = Corner::of(std::array::from_fn(|n| start[n] + step[n] * on));
                    if let Some(flat) = flat {
                        (mixed.color, mixed.shine) = (flat.color, flat.shine);
                    }
                    self.pixel(x, y, &mixed, memory);
                } else if inside {
                    break;
                }
                (0..3).for_each(|n| at[n] += across[n]);
            }
        }
    }

    /// The colour of a pixel before the tests.
    fn shaded(&self, at: &Corner, memory: Memory) -> Color {
        let own = at.color.map(|x| x as i32);
        let mut out = own;
        if let Some(image) = &self.image {
            let (mut u, mut v) = (at.texture[0] / at.texture[2], at.texture[1] / at.texture[2]);
            if !self.flat {
                (u, v) = (u * image.wide as f32, v * image.high as f32);
            }
            let there = match &self.read_before {
                Some(texels) => image.sample(u, v, |x, y| texels[(y * image.wide + x) as usize]),
                None => image.sample(u, v, |x, y| image.texel(x, y, &self.palette, memory)),
            };
            let alpha = self.function >> 8 & 1 != 0;
            out = match self.function & 7 {
                0 => std::array::from_fn(|n| part(there[n] * own[n])),
                1 if alpha => std::array::from_fn(|n| (own[n] * (255 - there[3]) + there[n] * there[3]) / 255),
                1 | 3 => there,
                2 => std::array::from_fn(|n| (own[n] * (255 - there[n]) + self.environment[n] * there[n]) / 255),
                _ => std::array::from_fn(|n| there[n] + own[n]),
            };
            out[3] = own[3];
            if alpha {
                out[3] = match self.function & 7 {
                    1 => own[3],
                    3 => there[3],
                    _ => part(there[3] * own[3]),
                };
            }
        }
        let twice = if self.function >> 16 & 1 != 0 { 2 } else { 1 };
        for n in 0..3 {
            out[n] = (out[n] * twice + at.shine[n] as i32).clamp(0, 255);
            if let Some(fog) = &self.fog {
                out[n] = (out[n] as f32 * at.fog + fog[n] as f32 * (1.0 - at.fog)) as i32;
            }
        }
        out
    }

    fn pixel(&mut self, x: i32, y: i32, at: &Corner, memory: Memory) {
        let [left, top, right, bottom] = self.bounds;
        if x < left || x > right || y < top || y > bottom {
            return;
        }
        if !self.flat && self.clear.is_none() && (at.z < self.depths[0] || at.z > self.depths[1]) {
            return;
        }
        self.painted += 1;
        let (x, y) = (x as usize, y as usize);
        let bytes = if self.format == 3 { 4 } else { 2 };
        let place = (self.frame + (y * self.frame_row + x) * bytes) & 0x1f_ffff;
        let deep = (self.depth + (y * self.depth_row + x) * 2) & 0x1f_ffff;
        let depth = at.z as u16;
        if let Some(what) = self.clear {
            let color = u32::from_le_bytes(at.color.map(|x| x as u8));
            let kept = if what & 1 == 0 { 0xff_ffff } else { 0 } | if what & 2 == 0 { 0xff00_0000 } else { 0 };
            if kept != u32::MAX {
                let old = if kept == 0 { 0 } else { self.read(place, memory) };
                self.write(place, color & !kept | old & kept, memory);
            }
            if what & 4 != 0 {
                put(memory.vram, deep, depth);
            }
            return;
        }
        let mut color = self.shaded(at, memory);
        if let Some([function, wanted, mask]) = self.color_test {
            let packed = u32::from_le_bytes(color.map(|x| x as u8)) & mask;
            if !holds(function & 3, packed, wanted & mask) {
                return;
            }
        }
        if let Some(test) = self.alpha_test {
            let mask = test >> 16 & 0xff;
            if !holds(test, color[3] as u32 & mask, test >> 8 & 0xff & mask) {
                return;
            }
        }
        let old = self.read(place, memory);
        let there = four(old);
        let mut stencil = old >> 24;
        if let Some((test, does)) = self.stencil {
            let (wanted, mask) = (test >> 8 & 0xff, test >> 16 & 0xff);
            let after = |what: u32| match what & 7 {
                1 => 0,
                2 => wanted,
                3 => !stencil & 0xff,
                4 => (stencil + 1).min(255),
                5 => stencil.saturating_sub(1),
                _ => stencil,
            };
            let near = self.depth_test.is_none_or(|test| holds(test, depth, get(memory.vram, deep)));
            if !holds(test, wanted & mask, stencil & mask) {
                self.write(place, old & (0xff_ffff | self.kept) | after(does) << 24 & !self.kept, memory);
                return;
            }
            if !near {
                self.write(place, old & (0xff_ffff | self.kept) | after(does >> 8) << 24 & !self.kept, memory);
                return;
            }
            stencil = after(does >> 16);
        } else if self.depth_test.is_some_and(|test| !holds(test, depth, get(memory.vram, deep))) {
            return;
        }
        if self.depth_test.is_some() && !self.depth_kept {
            put(memory.vram, deep, depth);
        }
        if let Some(blend) = self.blend {
            color = self.blended(blend, color, there);
        }
        if let Some(dither) = &self.dither {
            // A signed number of four bits for each place in a square of four.
            let by = ((dither[y & 3] >> (4 * (x & 3)) & 15) as i32) << 28 >> 28;
            (0..3).for_each(|n| color[n] = (color[n] + by).clamp(0, 255));
        }
        let mut out = u32::from_le_bytes([color[0] as u8, color[1] as u8, color[2] as u8, stencil as u8]);
        if let Some(logic) = self.logic {
            let done = match logic {
                0 => 0,
                1 => out & old,
                2 => out & !old,
                3 => out,
                4 => !out & old,
                5 => old,
                6 => out ^ old,
                7 => out | old,
                8 => !(out | old),
                9 => !(out ^ old),
                10 => !old,
                11 => out | !old,
                12 => !out,
                13 => !out | old,
                14 => !(out & old),
                _ => u32::MAX,
            };
            out = done & 0xff_ffff | out & 0xff00_0000;
        }
        self.write(place, out & !self.kept | old & self.kept, memory);
    }

    fn blended(&self, blend: u32, ours: Color, there: Color) -> Color {
        let factor = |which: u32, other: Color, fixed: Color| match which & 15 {
            0 => other,
            1 => other.map(|x| 255 - x),
            2 => [ours[3]; 4],
            3 => [255 - ours[3]; 4],
            4 => [there[3]; 4],
            5 => [255 - there[3]; 4],
            6 => [(2 * ours[3]).min(255); 4],
            7 => [255 - (2 * ours[3]).min(255); 4],
            8 => [(2 * there[3]).min(255); 4],
            9 => [255 - (2 * there[3]).min(255); 4],
            _ => fixed,
        };
        let by = |color: Color, factor: Color| -> Color { std::array::from_fn(|n| part(color[n] * factor[n])) };
        let (a, b) = (by(ours, factor(blend, there, self.fixed[0])), by(there, factor(blend >> 4, ours, self.fixed[1])));
        let mut out: Color = match blend >> 8 & 7 {
            0 => std::array::from_fn(|n| a[n] + b[n]),
            1 => std::array::from_fn(|n| a[n] - b[n]),
            2 => std::array::from_fn(|n| b[n] - a[n]),
            3 => std::array::from_fn(|n| ours[n].min(there[n])),
            4 => std::array::from_fn(|n| ours[n].max(there[n])),
            _ => std::array::from_fn(|n| (ours[n] - there[n]).abs()),
        };
        out = out.map(|x| x.clamp(0, 255));
        out[3] = ours[3];
        out
    }

    fn read(&self, place: usize, memory: Memory) -> u32 {
        match self.format {
            3 => memory.vram.get(place / 4).map_or(0, |word| word.load(Relaxed)),
            // A frame without alpha has none to test.
            0 => widened(u32::from(get(memory.vram, place)), 0) & 0xff_ffff,
            format => widened(u32::from(get(memory.vram, place)), format),
        }
    }

    fn write(&self, place: usize, color: u32, memory: Memory) {
        if self.format == 3 {
            if let Some(there) = memory.vram.get(place / 4) {
                there.store(color, Relaxed);
            }
        } else {
            put(memory.vram, place, narrowed(color, self.format) as u16);
        }
    }
}

fn get(vram: &[AtomicU32], at: usize) -> u16 {
    vram.get(at / 4).map_or(0, |word| (word.load(Relaxed) >> (8 * (at & 2))) as u16)
}

/// Stores half a word; a row's two halves of one are one thread's.
fn put(vram: &[AtomicU32], at: usize, value: u16) {
    if let Some(there) = vram.get(at / 4) {
        let by = 8 * (at & 2);
        there.store(there.load(Relaxed) & !(0xffff << by) | u32::from(value) << by, Relaxed);
    }
}

/// The level of detail a state asks for by itself, for a report.
pub fn slope(state: &[u32; 256]) -> f32 {
    float(data(state, op::LEVEL_SLOPE))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pixel_survives_its_format_and_back() {
        for format in 0..3 {
            for pixel in 0..=0xffff {
                assert_eq!(narrowed(widened(pixel, format), format), pixel);
            }
        }
    }

    #[test]
    fn two_triangles_share_an_edge_without_a_gap_or_an_overlap() {
        let mut state = [0; 256];
        state[op::FRAME_WIDTH] = 64;
        state[op::PIXEL] = 3;
        state[op::SCISSOR + 1] = 63 << 10 | 63;
        state[op::REGION + 1] = 63 << 10 | 63;
        state[op::BLENDING] = 1;
        // Ours and what was there, both whole: a pixel drawn twice is twice as bright.
        state[op::BLEND] = 10 << 4 | 10;
        state[op::BLEND_FIXED] = 0xff_ffff;
        state[op::BLEND_FIXED + 1] = 0xff_ffff;
        let corner = |x: i32, y: i32| Corner { x, y, color: [10.0, 0.0, 0.0, 255.0], texture: [0.0, 0.0, 1.0], ..Corner::default() };
        let mut vram = vec![0; 64 * 64 * 4];
        let mut reach = Reach { ram: &mut [], vram: &mut vram };
        let mut painter = Painter::new(&state, true);
        let [a, b, c, d] = [corner(35, 20), corner(700, 90), corner(60, 650), corner(803, 777)];
        painter.triangle(&[a, b, c]);
        painter.triangle(&[b, d, c]);
        painter.finish(&mut reach);
        let painted = painter.painted;
        let bright: Vec<u8> = vram.iter().step_by(4).copied().filter(|x| *x != 0).collect();
        assert!(bright.iter().all(|x| *x == 10));
        assert_eq!(bright.len() as u64, painted);
        assert!(painted > 1000);
    }

    #[test]
    fn many_threads_paint_what_one_does() {
        let mut state = [0; 256];
        state[op::FRAME_WIDTH] = 512;
        state[op::PIXEL] = 1;
        state[op::SCISSOR + 1] = 271 << 10 | 479;
        state[op::REGION + 1] = 271 << 10 | 479;
        state[op::SHADING] = 1;
        let corner =
            |x: i32, y: i32, red: f32| Corner { x, y, color: [red, 90.0, 200.0, 255.0], texture: [0.0, 0.0, 1.0], ..Corner::default() };
        let corners = [corner(3, 5, 0.0), corner(7600, 900, 255.0), corner(500, 4300, 128.0)];
        let paint = |alone: bool| {
            let mut vram = vec![0; 512 * 272 * 2];
            let mut reach = Reach { ram: &mut [], vram: &mut vram };
            let mut painter = Painter::new(&state, true);
            painter.triangle(&corners);
            if alone {
                painter.area = 0;
            }
            painter.finish(&mut reach);
            (painter.painted, vram)
        };
        assert!(paint(true) == paint(false));
        assert!(paint(false).0 > 50_000);
    }
}
