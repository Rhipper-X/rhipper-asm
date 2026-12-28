//! The drawing of the graphics synthesizer's primitives, by as many threads as the host gives.
//!
//! Primitives wait in a queue for as long as they draw to the same buffers. A flush hands the
//! queue to the threads, each of which draws every primitive's part of the bands of rows it takes:
//! a pixel's writes stay in the primitives' order, since one thread has all of its row. A
//! texture is decoded before a primitive that reads it is queued, so a queue has to do with
//! nothing in the memory but its frame buffer and its depth buffer, and the console may run on
//! while it is drawn (`beside`).

use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Condvar, LazyLock, Mutex, PoisonError};

use super::gs::field;
use super::lanes;
use super::layout::{self, PSMCT16, PSMCT16S, PSMZ16, PSMZ16S, bits_of};
use crate::raster::{self, Rect};

pub(super) const MEMORY: usize = 4 << 20;
pub(super) const PAGE: usize = 8192;
/// The rows a thread takes at a time.
const BAND: i32 = 8;
/// A queue that covers fewer pixels is not worth waking the others for.
const SMALL: i64 = 4096;

/// A set of the local memory's pages.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Pages([u64; 8]);

impl Pages {
    pub(super) fn add(&mut self, page: usize) {
        self.0[page / 64 % 8] |= 1 << (page % 64);
    }

    pub(super) fn remove(&mut self, page: usize) {
        self.0[page / 64 % 8] &= !(1 << (page % 64));
    }

    pub(super) fn holds(&self, page: usize) -> bool {
        self.0[page / 64 % 8] >> (page % 64) & 1 != 0
    }

    pub(super) fn meets(&self, other: &Self) -> bool {
        self.0.iter().zip(other.0).any(|(a, b)| a & b != 0)
    }

    pub(super) fn join(&mut self, other: &Self) {
        self.0.iter_mut().zip(other.0).for_each(|(a, b)| *a |= b);
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        self.0.iter().enumerate().flat_map(|(n, &word)| {
            let mut left = word;
            std::iter::from_fn(move || {
                let page = (left != 0).then(|| n * 64 + left.trailing_zeros() as usize);
                left &= left.wrapping_sub(1);
                page
            })
        })
    }
}

/// The four megabytes, a word at a time.
pub(super) struct Memory(Vec<AtomicU32>);

impl Memory {
    pub(super) fn new() -> Self {
        Self((0..MEMORY / 4).map(|_| AtomicU32::new(0)).collect())
    }

    /// The word the byte `at` is in.
    #[inline]
    pub(super) fn word(&self, at: usize) -> u32 {
        self.0[at / 4 & (MEMORY / 4 - 1)].load(Relaxed)
    }

    /// Stores the bits of `mask` in the word the byte `at` is in.
    #[inline]
    pub(super) fn set_word(&self, at: usize, value: u32, mask: u32) {
        let held = &self.0[at / 4 & (MEMORY / 4 - 1)];
        held.store(held.load(Relaxed) & !mask | value & mask, Relaxed);
    }

    /// The sixteen words of the column the byte `at` is in.
    #[inline]
    pub(super) fn column(&self, at: usize) -> *mut u32 {
        let first = at / 64 * 16 & (MEMORY / 4 - 1);
        self.0[first..first + 16].as_ptr().cast_mut().cast()
    }
}

/// The pixels of one row of a buffer.
pub(super) struct Row {
    row: layout::Row,
    format: u32,
    /// The bits a pixel has.
    pub(super) mask: u32,
}

impl Row {
    pub(super) fn new(buffer: (usize, usize, u32), y: i32) -> Self {
        let bits = bits_of(buffer.2) as u32;
        Self { row: layout::row(buffer.2, buffer.0, buffer.1, y as usize), format: buffer.2, mask: u32::MAX >> (32 - bits) }
    }

    /// The byte the pixel `x` starts at.
    #[inline]
    pub(super) fn place(&self, x: usize) -> usize {
        self.row.at(x).0
    }

    #[inline]
    pub(super) fn get(&self, memory: &Memory, x: usize) -> u32 {
        let at = self.row.at(x).0;
        memory.word(at) >> (8 * (at & 3)) & self.mask
    }

    #[inline]
    pub(super) fn set(&self, memory: &Memory, x: usize, value: u32, keep: u32) {
        let at = self.row.at(x).0;
        let shift = 8 * (at & 3);
        memory.set_word(at, value << shift, (self.mask & !keep) << shift);
    }
}

pub(super) fn is_16(format: u32) -> bool {
    matches!(format, PSMCT16 | PSMCT16S | PSMZ16 | PSMZ16S)
}

/// A pixel's bits as a colour of a byte each.
#[inline]
pub(super) fn widened(raw: u32, format: u32) -> u32 {
    if is_16(format) {
        (raw & 0x1f) << 3 | (raw & 0x3e0) << 6 | (raw & 0x7c00) << 9 | (raw & 0x8000) << 16
    } else if bits_of(format) == 24 {
        raw | 0x8000_0000
    } else {
        raw
    }
}

/// A colour of a byte each as 16 bits.
#[inline]
pub(super) fn narrowed(value: u32) -> u32 {
    value >> 3 & 0x1f | value >> 6 & 0x3e0 | value >> 9 & 0x7c00 | value >> 16 & 0x8000
}

/// How a texture's coordinate along one axis becomes a texel's: round again, the edge, a
/// region's edge, or a pattern, each as the same four steps.
#[derive(Debug, Clone, Copy)]
pub(super) struct Wrap {
    pub(super) and: i32,
    pub(super) or: i32,
    pub(super) low: i32,
    pub(super) high: i32,
}

impl Wrap {
    /// By the mode, the texture's size and the two numbers of a region.
    pub(super) fn new(mode: u64, size: usize, low: u64, high: u64) -> Self {
        let (last, low, high) = (size as i32 - 1, low as i32, high as i32);
        match mode {
            0 => Self { and: last, or: 0, low: 0, high: last },
            1 => Self { and: -1, or: 0, low: 0, high: last },
            2 => Self { and: -1, or: 0, low, high: high.max(low) },
            _ => Self { and: low, or: high, low: 0, high: low | high },
        }
    }

    #[inline]
    fn of(self, at: i32) -> usize {
        (at & self.and | self.or).max(self.low).min(self.high) as usize
    }

    /// The texels there are along the axis.
    pub(super) fn extent(self) -> usize {
        self.high as usize + 1
    }

    /// The texels coordinates of `from` to `to` may be, as a range or, round the end, two.
    pub(super) fn reach(self, from: f64, to: f64) -> [std::ops::Range<usize>; 2] {
        let all = [0..self.extent(), 0..0];
        if !(from.abs() < 1e6 && to.abs() < 1e6) {
            return all;
        }
        let (from, to) = (from.floor() as i32 - 1, to.floor() as i32 + 1);
        if self.and == -1 {
            return [self.of(from)..self.of(to) + 1, 0..0];
        }
        if self.or != 0 || self.and != self.high || to - from >= self.high {
            return all;
        }
        let (from, to) = (self.of(from), self.of(to));
        if from <= to { [from..to + 1, 0..0] } else { [0..to + 1, from..self.extent()] }
    }
}

/// The texels of a texture as colours, `across` to a row.
#[derive(Clone)]
pub(super) struct Texels {
    pub(super) colours: Arc<Vec<AtomicU32>>,
    pub(super) across: usize,
}

impl Texels {
    #[inline]
    pub(super) fn at(&self, x: usize, y: usize) -> u32 {
        self.colours[y * self.across + x].load(Relaxed)
    }
}

/// A vertex as the kick took it: its place in sixteenths of a pixel, its depth, its colour and
/// its texture coordinates (in texels, or as `S`, `T` and `Q`).
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Vertex {
    pub(super) x: i32,
    pub(super) y: i32,
    pub(super) z: u32,
    pub(super) rgba: [i32; 4],
    pub(super) uv: [f32; 2],
    pub(super) stq: [f32; 3],
    pub(super) fog: i32,
}

/// What every pixel of one primitive shares: its attributes and its context, read once.
#[derive(Clone)]
pub(super) struct Shade {
    pub(super) gouraud: bool,
    pub(super) textured: bool,
    pub(super) blend: bool,
    pub(super) fixed_uv: bool,
    pub(super) scissor: Rect,
    /// The frame buffer's first byte, its width in pixels and its format; the write mask.
    pub(super) frame: (usize, usize, u32),
    pub(super) mask: u32,
    /// The depth buffer, as wide as the frame's, and whether writes to it are masked.
    pub(super) depth: (usize, usize, u32),
    pub(super) keep_depth: bool,
    pub(super) fog: bool,
    pub(super) fog_colour: [i32; 3],
    /// The texture is magnified smoothly, and what is past its edges.
    pub(super) smooth: bool,
    pub(super) wrap: [Wrap; 2],
    pub(super) pabe: bool,
    /// The texture's size, its function, and whether its alpha counts.
    pub(super) texture: (usize, usize),
    pub(super) function: u64,
    pub(super) texture_alpha: bool,
    pub(super) test: u64,
    pub(super) alpha: u64,
    pub(super) clamp: bool,
    pub(super) set_alpha: bool,
}

impl Shade {
    pub(super) fn tests_depth(&self) -> bool {
        self.test & (1 << 16) != 0
    }

    /// Whether the depth buffer is read or written: a test that passes everything and keeps
    /// nothing leaves it alone.
    pub(super) fn reaches_depth(&self) -> bool {
        self.tests_depth() && !(self.keep_depth && field(self.test, 17, 2) < 2)
    }
}

/// What is between the vertices of a primitive, in sixteenths of a pixel.
fn extent(kind: u64, v: &[Vertex; 3]) -> Rect {
    let used = match kind {
        0 => 1,
        1 | 2 | 6 => 2,
        _ => 3,
    };
    let all = |pick: fn(&Vertex) -> i32| {
        let all = v[..used].iter().map(pick);
        (all.clone().min().unwrap_or(0), all.max().unwrap_or(0))
    };
    let ((left, right), (top, bottom)) = (all(|v| v.x), all(|v| v.y));
    Rect::new(left, top, right, bottom)
}

/// A primitive to be drawn, of `PRIM`'s kinds.
#[derive(Clone)]
pub(super) struct Draw {
    pub(super) kind: u64,
    pub(super) v: [Vertex; 3],
    pub(super) shade: Shade,
    pub(super) texels: Option<Texels>,
    pub(super) bounds: Rect,
    /// The pixels it has a part of: the bounds, but for one that is drawn finer.
    pub(super) reach: Rect,
    /// Its pixels are drawn one at a time.
    pub(super) alone: bool,
}

impl Draw {
    pub(super) fn new(kind: u64, v: [Vertex; 3], shade: Shade) -> Self {
        let all = extent(kind, &v);
        // An area has the pixels whose corners are in it, those on its right and its bottom edge
        // left out: one as large as its buffer has nothing of what is after it.
        let edge = |at: i32| if kind > 2 { (at + 15) >> 4 } else { at >> 4 };
        let more = i32::from(kind <= 2);
        let bounds = Rect::new(edge(all.left), edge(all.top), edge(all.right) + more, edge(all.bottom) + more).intersect(shade.scissor);
        let alone = !lanes::takes(&shade);
        Self { kind, v, shade, texels: None, bounds, reach: bounds, alone }
    }

    /// Has the primitive reach the pixels it is over a part of, for one that is drawn finer.
    pub(super) fn widen(&mut self) {
        if self.kind > 2 {
            let all = extent(self.kind, &self.v);
            let up = |at: i32| (at + 15) >> 4;
            self.reach = Rect::new(all.left >> 4, all.top >> 4, up(all.right), up(all.bottom)).intersect(self.shade.scissor);
        }
    }

    /// Where the primitive's pixels are, in sixteenths of one.
    pub(super) fn extent(&self) -> Rect {
        let sixteenths = |of: Rect| Rect::new(of.left * 16, of.top * 16, of.right * 16, of.bottom * 16);
        if self.kind > 2 { extent(self.kind, &self.v).intersect(sixteenths(self.shade.scissor)) } else { sixteenths(self.bounds) }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.reach.is_empty()
    }

    /// The pages the primitive may write to: the frame buffer's and the depth buffer's.
    pub(super) fn written(&self) -> [Pages; 2] {
        let depth = self.shade.tests_depth() && !self.shade.keep_depth;
        [self.pages(self.shade.frame), if depth { self.pages(self.shade.depth) } else { Pages::default() }]
    }

    /// The pages of a buffer that the primitive reaches.
    pub(super) fn pages(&self, buffer: (usize, usize, u32)) -> Pages {
        let mut pages = Pages::default();
        let down = if is_16(buffer.2) { 64 } else { 32 };
        for y in self.reach.top / down..=(self.reach.bottom - 1) / down {
            for x in self.reach.left / 64..=(self.reach.right - 1) / 64 {
                pages.add(buffer.0 / PAGE + y as usize * (buffer.1 / 64).max(1) + x as usize);
            }
        }
        pages
    }

    /// Where on the texture the vertices are, in texels; nothing where one is behind the eye.
    pub(super) fn corners(&self) -> Option<[[f64; 2]; 2]> {
        let used = if self.kind == 6 || matches!(self.kind, 1 | 2) { 2 } else { 3 };
        let used = if self.kind == 0 { 1 } else { used };
        let (mut low, mut high) = ([f64::MAX; 2], [f64::MIN; 2]);
        for v in &self.v[..used] {
            if !self.shade.fixed_uv && v.stq[2] <= 0.0 {
                return None;
            }
            let at = self.texel(v);
            for n in 0..2 {
                low[n] = low[n].min(at[n]);
                high[n] = high[n].max(at[n]);
            }
        }
        Some([low, high])
    }

    /// A vertex's place on the texture, in texels.
    pub(super) fn texel(&self, v: &Vertex) -> [f64; 2] {
        if self.shade.fixed_uv {
            return v.uv.map(f64::from);
        }
        let size = [self.shade.texture.0 as f64, self.shade.texture.1 as f64];
        [0, 1].map(|n| f64::from(v.stq[n]) / f64::from(v.stq[2]) * size[n])
    }

    /// Draws the rows of `band`, and says how many pixels that was.
    pub(super) fn band(&self, memory: &Memory, band: Rect) -> u64 {
        let clip = self.bounds.intersect(band);
        if clip.is_empty() {
            return 0;
        }
        match (self.shade.textured && self.texels.is_some(), self.shade.smooth) {
            (false, _) => self.shape::<0>(memory, clip),
            (true, false) => self.shape::<1>(memory, clip),
            (true, true) => self.shape::<2>(memory, clip),
        }
    }

    fn shape<const TEXTURE: u8>(&self, memory: &Memory, clip: Rect) -> u64 {
        let [a, b, c] = &self.v;
        let mut drawn = 0;
        match self.kind {
            0 => {
                let (x, y) = (a.x >> 4, a.y >> 4);
                if clip.holds(x, y) {
                    let [u, v] = self.texel(a);
                    self.run::<TEXTURE>(memory, y, x..x + 1, &Span::flat(a, [u, v]));
                    drawn = 1;
                }
            }
            1 | 2 => {
                let (from, to) = (self.texel(a), self.texel(b));
                raster::line((a.x >> 4, a.y >> 4), (b.x >> 4, b.y >> 4), clip, |x, y, step, steps| {
                    let along = f64::from(step) / f64::from(steps.max(1));
                    let mixed = |a: f64, b: f64| a + (b - a) * along;
                    let mut span = Span::flat(b, [mixed(from[0], to[0]), mixed(from[1], to[1])]);
                    if self.shade.gouraud {
                        span.rgba = [0, 1, 2, 3].map(|n| mixed(f64::from(a.rgba[n]), f64::from(b.rgba[n])) as f32);
                    }
                    span.z = mixed(f64::from(a.z), f64::from(b.z));
                    span.fog = mixed(f64::from(a.fog), f64::from(b.fog)) as f32;
                    self.run::<TEXTURE>(memory, y, x..x + 1, &span);
                    drawn += 1;
                });
            }
            6 => {
                let (from, to) = (self.texel(a), self.texel(b));
                // A pixel is covered when its corner is inside, the right and bottom edges outside.
                let rect =
                    Rect::new((a.x.min(b.x) + 15) >> 4, (a.y.min(b.y) + 15) >> 4, (a.x.max(b.x) + 15) >> 4, (a.y.max(b.y) + 15) >> 4)
                        .intersect(clip);
                if rect.is_empty() {
                    return 0;
                }
                let slope = |n: usize, span: i32| if span == 0 { 0.0 } else { (to[n] - from[n]) * 16.0 / f64::from(span) };
                let (across, down) = (slope(0, b.x - a.x), slope(1, b.y - a.y));
                for y in rect.top..rect.bottom {
                    let u = from[0] + (f64::from(rect.left) - f64::from(a.x) / 16.0) * across;
                    let v = from[1] + (f64::from(y) - f64::from(a.y) / 16.0) * down;
                    let span = Span { d_stq: [across, 0.0, 0.0], ..Span::flat(b, [u, v]) };
                    self.run::<TEXTURE>(memory, y, rect.left..rect.right, &span);
                }
                drawn = ((rect.right - rect.left) * (rect.bottom - rect.top)) as u64;
            }
            _ => {
                let size = [self.shade.texture.0 as f64, self.shade.texture.1 as f64, 1.0];
                let stq = [a, b, c].map(|v| {
                    if self.shade.fixed_uv {
                        [f64::from(v.uv[0]), f64::from(v.uv[1]), 1.0]
                    } else {
                        [0, 1, 2].map(|n| f64::from(v.stq[n]) * size[n])
                    }
                });
                raster::spans([(a.x, a.y), (b.x, b.y), (c.x, c.y)], 4, clip, |y, row, weights, step| {
                    // Each value where the row starts and how much of it a pixel is, as differences
                    // from the first vertex's: one the vertices share stays exactly what it is.
                    let line = |of: [f64; 3]| {
                        let (one, two) = (of[1] - of[0], of[2] - of[0]);
                        let start = of[0] + (weights.w[1] as f64 * one + weights.w[2] as f64 * two) * weights.part;
                        (start, (step[1] as f64 * one + step[2] as f64 * two) * weights.part)
                    };
                    let mut span = Span::flat(c, [0.0; 2]);
                    if self.shade.gouraud {
                        for n in 0..4 {
                            let (at, d) = line([a, b, c].map(|v| f64::from(v.rgba[n])));
                            // A hair over, for what a whole number falls short by.
                            (span.rgba[n], span.d_rgba[n]) = (at as f32 + 1.0 / 512.0, d as f32);
                        }
                    }
                    (span.z, span.d_z) = line([a, b, c].map(|v| f64::from(v.z)));
                    if TEXTURE != 0 {
                        for n in 0..3 {
                            (span.stq[n], span.d_stq[n]) = line([stq[0][n], stq[1][n], stq[2][n]]);
                        }
                    }
                    if self.shade.fog {
                        let (at, d) = line([a, b, c].map(|v| f64::from(v.fog)));
                        (span.fog, span.d_fog) = (at as f32, d as f32);
                    }
                    drawn += row.len() as u64;
                    self.run::<TEXTURE>(memory, y, row, &span);
                });
            }
        }
        drawn
    }

    /// A row of pixels through the tests, the texture, the blend and the masks.
    fn run<const TEXTURE: u8>(&self, memory: &Memory, y: i32, across: std::ops::Range<i32>, span: &Span) {
        if !self.alone && across.len() > 2 {
            lanes::run::<TEXTURE>(self, memory, y, across, span);
            return;
        }
        let shade = &self.shade;
        let (frame, depth) = (Row::new(shade.frame, y), Row::new(shade.depth, y));
        let test = shade.test;
        let (alpha_test, date) = (test & 1 != 0, test & (1 << 14) != 0);
        let (reference, how) = (field(test, 4, 8) as i32, field(test, 1, 3));
        let depth_how = if shade.tests_depth() { field(test, 17, 2) } else { 1 };
        let write_z = shade.tests_depth() && !shade.keep_depth;
        let narrow = is_16(shade.frame.2);
        let whole = narrow || shade.mask == 0;
        let perspective = !shade.fixed_uv && self.kind != 6 && self.kind > 2;
        let flat = span.rgba.map(|c| c as i32);
        let (pick_a, pick_b, pick_c, pick_d) =
            (field(shade.alpha, 0, 2), field(shade.alpha, 2, 2), field(shade.alpha, 4, 2), field(shade.alpha, 6, 2));
        let fixed = field(shade.alpha, 32, 8) as i32;
        for (n, x) in across.enumerate() {
            let x = x as usize;
            let z = (span.z + n as f64 * span.d_z) as u32 & depth.mask;
            // A pixel the depth test turns away writes nothing whatever the other tests say.
            if match depth_how {
                0 => true,
                1 => false,
                2 => z < depth.get(memory, x),
                _ => z <= depth.get(memory, x),
            } {
                continue;
            }
            let part = n as f32;
            let rgba = if shade.gouraud { std::array::from_fn(|c| (span.rgba[c] + part * span.d_rgba[c]) as i32) } else { flat };
            let mut colour = rgba;
            if TEXTURE != 0
                && let Some(texels) = &self.texels
            {
                let part = n as f64;
                let mut at = [span.stq[0] + part * span.d_stq[0], span.stq[1] + part * span.d_stq[1]];
                if perspective {
                    let q = 1.0 / (span.stq[2] + part * span.d_stq[2]);
                    at = [at[0] * q, at[1] * q];
                }
                let texel = if TEXTURE == 2 { smooth(texels, shade.wrap, at) } else { nearest(texels, shade.wrap, at) };
                colour = shaded(shade, texel, rgba);
            }
            if shade.fog {
                let fog = (span.fog + part * span.d_fog) as i32;
                for c in 0..3 {
                    colour[c] = (colour[c] * fog + shade.fog_colour[c] * (256 - fog)) >> 8;
                }
            }
            // The alpha test: a failed one may still write the colour or the depth.
            let (mut write_colour, mut write_depth, mut keep) = (true, write_z, shade.mask);
            if alpha_test {
                let alpha = colour[3];
                let pass = match how {
                    0 => false,
                    1 => true,
                    2 => alpha < reference,
                    3 => alpha <= reference,
                    4 => alpha == reference,
                    5 => alpha >= reference,
                    6 => alpha > reference,
                    _ => alpha != reference,
                };
                if !pass {
                    match field(test, 12, 2) {
                        0 => continue,
                        1 => write_depth = false,
                        2 => write_colour = false,
                        _ => {
                            write_depth = false;
                            keep |= 0xff00_0000;
                        }
                    }
                }
            }
            let behind = if shade.blend || date { widened(frame.get(memory, x), shade.frame.2) } else { 0 };
            // The destination alpha test.
            if date && (behind >> 31 != 0) != (test & (1 << 15) != 0) {
                continue;
            }
            if write_depth {
                depth.set(memory, x, z, 0);
            }
            if !write_colour {
                continue;
            }
            if shade.blend && (!shade.pabe || colour[3] & 0x80 != 0) {
                // (A - B) * C / 128 + D, each of the source, the destination or nothing.
                let behind = behind.to_le_bytes().map(i32::from);
                let factor = match pick_c {
                    0 => colour[3],
                    1 => behind[3],
                    _ => fixed,
                };
                let none = [0; 4];
                let pick = |which: u64| match which {
                    0 => &colour,
                    1 => &behind,
                    _ => &none,
                };
                let (a, b, d) = (pick(pick_a), pick(pick_b), pick(pick_d));
                let mixed: [i32; 3] = std::array::from_fn(|c| (((a[c] - b[c]) * factor) >> 7) + d[c]);
                let mixed = if shade.clamp { mixed.map(|c| c.clamp(0, 255)) } else { mixed.map(|c| c & 0xff) };
                colour = [mixed[0], mixed[1], mixed[2], colour[3]];
            }
            let [r, g, b, a] = colour.map(|c| c.clamp(0, 255).cast_unsigned());
            let out = r | g << 8 | b << 16 | a << 24 | if shade.set_alpha { 0x8000_0000 } else { 0 };
            if narrow {
                frame.set(memory, x, narrowed(out), narrowed(keep));
            } else if whole && frame.format == 0 && keep == 0 {
                frame.set(memory, x, out, 0);
            } else {
                frame.set(memory, x, out, keep);
            }
        }
    }
}

/// The largest whole number not above `at`, which the processor has no instruction for on every
/// host.
#[inline(always)]
pub(super) fn floor(at: f64) -> i32 {
    // Held to what an `i32` has, which also makes a number of what is none.
    let at = at.max(f64::from(i32::MIN)).min(f64::from(i32::MAX));
    // SAFETY: it is in the range.
    let whole: i32 = unsafe { at.to_int_unchecked() };
    whole - i32::from(at < f64::from(whole))
}

#[inline]
fn nearest(texels: &Texels, wrap: [Wrap; 2], at: [f64; 2]) -> u32 {
    texels.at(wrap[0].of(floor(at[0])), wrap[1].of(floor(at[1])))
}

/// Four texels mixed by how near each is.
#[inline]
fn smooth(texels: &Texels, wrap: [Wrap; 2], at: [f64; 2]) -> u32 {
    // In sixteenths of a texel, whose middles are where the colours are whole.
    let [u, v] = at.map(|at| floor(at * 16.0).wrapping_sub(8));
    let (fu, fv) = ((u & 15).cast_unsigned(), (v & 15).cast_unsigned());
    let (left, right) = (wrap[0].of(u >> 4), wrap[0].of((u >> 4) + 1));
    let (top, bottom) = (wrap[1].of(v >> 4), wrap[1].of((v >> 4) + 1));
    let shares = [
        (texels.at(left, top), (16 - fu) * (16 - fv)),
        (texels.at(right, top), fu * (16 - fv)),
        (texels.at(left, bottom), (16 - fu) * fv),
        (texels.at(right, bottom), fu * fv),
    ];
    // Two colours to a word, sixteen bits each: the shares are 256 in all.
    let sum = |shift: u32| shares.iter().fold(0, |sum, (texel, share)| sum + (texel >> shift & 0xff_00ff) * share);
    sum(0) >> 8 & 0xff_00ff | sum(8) & 0xff00_ff00
}

/// The texture's colour with the primitive's, by the texture's function.
#[inline]
fn shaded(shade: &Shade, texel: u32, rgba: [i32; 4]) -> [i32; 4] {
    let texel = texel.to_le_bytes().map(i32::from);
    let modulated = |c: usize| (texel[c] * rgba[c]) >> 7;
    match shade.function {
        // Modulate, with the texture's alpha when the texture has one; decal.
        0 => [modulated(0), modulated(1), modulated(2), if shade.texture_alpha { modulated(3) } else { rgba[3] }],
        1 => [texel[0], texel[1], texel[2], if shade.texture_alpha { texel[3] } else { rgba[3] }],
        // The two highlights add the primitive's alpha to the modulated colour.
        how => {
            let alpha = if shade.texture_alpha { texel[3] + if how == 2 { rgba[3] } else { 0 } } else { rgba[3] };
            [modulated(0) + rgba[3], modulated(1) + rgba[3], modulated(2) + rgba[3], alpha]
        }
    }
    .map(|c| c.min(255))
}

/// The values a row of pixels starts with, and what each pixel adds.
pub(super) struct Span {
    pub(super) rgba: [f32; 4],
    pub(super) d_rgba: [f32; 4],
    pub(super) z: f64,
    pub(super) d_z: f64,
    /// The place on the texture in texels, times `Q` where the third is not one.
    pub(super) stq: [f64; 3],
    pub(super) d_stq: [f64; 3],
    pub(super) fog: f32,
    pub(super) d_fog: f32,
}

impl Span {
    /// One vertex's colour and depth all along.
    fn flat(v: &Vertex, uv: [f64; 2]) -> Self {
        Self {
            rgba: v.rgba.map(|c| c as f32),
            d_rgba: [0.0; 4],
            z: f64::from(v.z),
            d_z: 0.0,
            stq: [uv[0], uv[1], 1.0],
            d_stq: [0.0; 3],
            fog: v.fog as f32,
            d_fog: 0.0,
        }
    }
}

/// Work of so many parts, which threads take one after the other.
struct Job {
    part: *const (dyn Fn(usize) + Sync),
    parts: usize,
    next: AtomicUsize,
    done: AtomicUsize,
}

// SAFETY: what `part` points to may be called from any thread, and is there until every part is
// done: `Helpers::run` returns no sooner, and none is taken after the last.
unsafe impl Send for Job {}
// SAFETY: as above.
unsafe impl Sync for Job {}

impl Job {
    /// Does parts until none is left to take.
    fn work(&self) {
        loop {
            let part = self.next.fetch_add(1, Relaxed);
            if part >= self.parts {
                return;
            }
            // SAFETY: this part is not done, so the caller of `Helpers::run` still waits.
            unsafe { (*self.part)(part) };
            self.done.fetch_add(1, std::sync::atomic::Ordering::Release);
        }
    }
}

/// Does the `parts` parts of some work, by as many threads as help.
pub(super) fn share(parts: usize, part: &(dyn Fn(usize) + Sync)) {
    if parts < 2 || HELPERS.count == 0 {
        (0..parts).for_each(part);
    } else {
        HELPERS.run(parts, part);
    }
}

/// Has `row` fill every row of `pixels`, each of so many, by as many threads as help.
pub(super) fn share_rows(pixels: &mut [u32], across: usize, row: &(dyn Fn(usize, &mut [u32]) + Sync)) {
    const ROWS: usize = 16;
    let parts: Vec<_> = pixels.chunks_mut(across * ROWS).map(Mutex::new).collect();
    share(parts.len(), &|part| {
        let mut rows = parts[part].lock().unwrap_or_else(PoisonError::into_inner);
        rows.chunks_mut(across).enumerate().for_each(|(n, pixels)| row(part * ROWS + n, pixels));
    });
}

/// The threads that help, and the job they are to help with, counted so that each sees it once.
struct Helpers {
    job: Mutex<(u64, Option<Arc<Job>>)>,
    posted: AtomicU64,
    wake: Condvar,
    count: usize,
}

static HELPERS: LazyLock<&'static Helpers> = LazyLock::new(|| {
    // Half of what the host has, for the run's own thread and whatever else goes on.
    let count = std::thread::available_parallelism().map_or(1, |n| n.get() / 2).clamp(1, 8) - 1;
    let helpers: &'static Helpers =
        Box::leak(Box::new(Helpers { job: Mutex::new((0, None)), posted: AtomicU64::new(0), wake: Condvar::new(), count }));
    for n in 0..count {
        let _ = std::thread::Builder::new().name(format!("gs {n}")).spawn(move || helpers.help());
    }
    helpers
});

impl Helpers {
    fn help(&self) {
        crate::thread::ahead();
        let mut seen = 0;
        loop {
            // The next job is mostly close behind.
            for _ in 0..4000 {
                if self.posted.load(Relaxed) != seen {
                    break;
                }
                std::hint::spin_loop();
            }
            let mut held = self.job.lock().unwrap_or_else(PoisonError::into_inner);
            while held.0 == seen {
                held = self.wake.wait(held).unwrap_or_else(PoisonError::into_inner);
            }
            seen = held.0;
            let job = held.1.clone();
            drop(held);
            if let Some(job) = job {
                job.work();
            }
        }
    }

    fn run(&self, parts: usize, part: &(dyn Fn(usize) + Sync)) {
        // SAFETY: only the lifetime changes, and no part is called once this returns.
        let part = unsafe { std::mem::transmute::<&(dyn Fn(usize) + Sync), &'static (dyn Fn(usize) + Sync)>(part) };
        let job = Arc::new(Job { part, parts, next: AtomicUsize::new(0), done: AtomicUsize::new(0) });
        {
            let mut held = self.job.lock().unwrap_or_else(PoisonError::into_inner);
            *held = (held.0 + 1, Some(job.clone()));
            self.posted.store(held.0, Relaxed);
        }
        self.wake.notify_all();
        job.work();
        let mut spins = 0u32;
        while job.done.load(std::sync::atomic::Ordering::Acquire) < job.parts {
            spins += 1;
            if spins < 10_000 { std::hint::spin_loop() } else { std::thread::yield_now() }
        }
        self.job.lock().unwrap_or_else(PoisonError::into_inner).1 = None;
    }
}

/// The primitives that wait, which all draw to the same two buffers.
#[derive(Default)]
pub(super) struct Queue {
    draws: Vec<Draw>,
    /// The pages they write to, and those of the depths they read.
    pub(super) pending: Pages,
    /// Some pixel of one row may be in the place of another row's: one thread draws them all.
    alone: bool,
    area: i64,
}

impl Queue {
    /// Whether `draw` has to wait until what is queued is drawn.
    pub(super) fn turns_away(&self, draw: &Draw) -> bool {
        self.draws.len() >= 4096
            || self.draws.last().is_some_and(|last| (last.shade.frame, last.shade.depth) != (draw.shade.frame, draw.shade.depth))
    }

    pub(super) fn push(&mut self, draw: Draw, written: &[Pages; 2]) {
        let depth_read = draw.shade.reaches_depth() && draw.shade.depth.0 == draw.shade.frame.0;
        // What is past a buffer's width is in the place of rows further down.
        self.alone |= written[0].meets(&written[1]) || depth_read || draw.bounds.right as usize > draw.shade.frame.1;
        written.iter().for_each(|pages| self.pending.join(pages));
        if draw.shade.reaches_depth() && draw.shade.keep_depth {
            self.pending.join(&draw.pages(draw.shade.depth));
        }
        self.area += i64::from(draw.bounds.right - draw.bounds.left) * i64::from(draw.bounds.bottom - draw.bounds.top);
        self.draws.push(draw);
    }

    pub(super) fn is_empty(&self) -> bool {
        self.draws.is_empty()
    }

    /// Whether what waits is drawn sooner than another thread has it.
    pub(super) fn is_small(&self) -> bool {
        self.area < SMALL
    }

    /// Whether what waits is work enough to be begun, whatever else may come.
    pub(super) fn is_large(&self) -> bool {
        self.draws.len() >= 1024 || self.area >= 1 << 18
    }

    /// Draws all of them, and says how many pixels that was.
    pub(super) fn flush(&mut self, memory: &Arc<Memory>) -> u64 {
        if self.draws.is_empty() {
            return 0;
        }
        let Self { mut draws, alone, area, .. } = std::mem::take(self);
        let drawn = Self::draw(&draws, alone, area, memory);
        // Their room is the next ones'.
        draws.clear();
        self.draws = draws;
        drawn
    }

    fn draw(draws: &[Draw], alone: bool, area: i64, memory: &Arc<Memory>) -> u64 {
        if alone || area < SMALL || HELPERS.count == 0 {
            let all = Rect::new(0, 0, i32::MAX, i32::MAX);
            return draws.iter().map(|draw| draw.band(memory, all)).sum();
        }
        let top = draws.iter().map(|draw| draw.bounds.top).min().unwrap_or(0) / BAND * BAND;
        let bottom = draws.iter().map(|draw| draw.bounds.bottom).max().unwrap_or(0);
        let drawn = AtomicU64::new(0);
        share(((bottom - top) as usize).div_ceil(BAND as usize), &|band| {
            let top = top + band as i32 * BAND;
            let rows = Rect::new(0, top, i32::MAX, top + BAND);
            drawn.fetch_add(draws.iter().map(|draw| draw.band(memory, rows)).sum(), Relaxed);
        });
        drawn.load(Relaxed)
    }
}
