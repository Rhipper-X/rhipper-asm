//! The PlayStation 2's graphics synthesizer: four megabytes of local memory that hold the frame
//! buffers, the depth buffers and the textures, the general registers a program reaches through
//! the GIF's packets, and the privileged ones at its own addresses, which say what the television
//! shows. A vertex written to `XYZ2` kicks the drawing of the primitive `PRIM` names once enough
//! of them are there; each pixel goes through the scissor, the alpha test, the depth test and the
//! blend to the frame buffer. It is rendered in software, by `draw`,
//! in the order the packets arrive.
//!
//! The local memory has the hardware's own order of pages, blocks and columns, which `layout` knows.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

use super::beside::Beside;
use super::draw::{self, Draw, MEMORY, PAGE, Pages, Queue, Shade, Texels, Vertex, Wrap};
use super::layout::{self, PSMCT16, PSMCT16S, PSMCT24, PSMT4, PSMT4HH, PSMT4HL, PSMT8, PSMT8H, PSMZ16, PSMZ16S, PSMZ24, bits_of};
use super::meters;
use crate::host::Frame;
use crate::raster::Rect;
use crate::{meter, profile};

/// The general registers by their addresses in a GIF packet.
mod reg {
    pub(super) const PRIM: u8 = 0x00;
    pub(super) const RGBAQ: u8 = 0x01;
    pub(super) const ST: u8 = 0x02;
    pub(super) const UV: u8 = 0x03;
    pub(super) const XYZF2: u8 = 0x04;
    pub(super) const XYZ2: u8 = 0x05;
    pub(super) const TEX0: u8 = 0x06;
    pub(super) const CLAMP: u8 = 0x08;
    pub(super) const FOG: u8 = 0x0a;
    pub(super) const TEX1: u8 = 0x14;
    pub(super) const TEX2: u8 = 0x16;
    pub(super) const TEXCLUT: u8 = 0x1c;
    pub(super) const FOGCOL: u8 = 0x3d;
    pub(super) const PABE: u8 = 0x49;
    pub(super) const XYZF3: u8 = 0x0c;
    pub(super) const XYZ3: u8 = 0x0d;
    pub(super) const A_D: u8 = 0x0e;
    pub(super) const XYOFFSET: u8 = 0x18;
    pub(super) const PRMODECONT: u8 = 0x1a;
    pub(super) const PRMODE: u8 = 0x1b;
    pub(super) const TEXA: u8 = 0x3b;
    pub(super) const SCISSOR: u8 = 0x40;
    pub(super) const ALPHA: u8 = 0x42;
    pub(super) const COLCLAMP: u8 = 0x46;
    pub(super) const TEST: u8 = 0x47;
    pub(super) const FBA: u8 = 0x4a;
    pub(super) const FRAME: u8 = 0x4c;
    pub(super) const ZBUF: u8 = 0x4e;
    pub(super) const BITBLTBUF: u8 = 0x50;
    pub(super) const TRXPOS: u8 = 0x51;
    pub(super) const TRXREG: u8 = 0x52;
    pub(super) const TRXDIR: u8 = 0x53;
    pub(super) const HWREG: u8 = 0x54;
    pub(super) const SIGNAL: u8 = 0x60;
    pub(super) const FINISH: u8 = 0x61;
}

/// The privileged registers by their offsets from `0x12000000`.
pub const PMODE: u64 = 0x00;
pub const SMODE2: u64 = 0x20;
pub const DISPFB1: u64 = 0x70;
pub const DISPLAY1: u64 = 0x80;
pub const DISPFB2: u64 = 0x90;
pub const DISPLAY2: u64 = 0xa0;
pub const BGCOLOR: u64 = 0xe0;
pub const CSR: u64 = 0x1000;
pub const IMR: u64 = 0x1010;

/// The status register's events: a `SIGNAL` and a `FINISH` written, the vertical blank.
pub const CSR_SIGNAL: u64 = 1 << 0;
pub const CSR_FINISH: u64 = 1 << 1;
pub const CSR_VSINT: u64 = 1 << 3;
/// The field an interlaced screen shows.
const CSR_FIELD: u64 = 1 << 13;

/// A read circuit: its buffer, where in it the picture starts, and where on the screen it is.
struct Circuit {
    base: usize,
    stride: usize,
    format: u32,
    from: (usize, usize),
    at: (usize, usize),
    size: (usize, usize),
}

/// The two drawing environments a primitive picks between.
#[derive(Debug, Clone, Copy, Default)]
struct Context {
    frame: u64,
    zbuf: u64,
    tex0: u64,
    tex1: u64,
    wrap: u64,
    offset: u64,
    scissor: u64,
    alpha: u64,
    test: u64,
    fba: u64,
}

/// A host-to-local transfer in flight: where its next pixel goes.
#[derive(Debug, Clone, Copy)]
struct Transfer {
    base: usize,
    width: usize,
    format: u32,
    x: usize,
    y: usize,
    columns: usize,
    rows: usize,
    at: usize,
}

/// The texels of a tile of a decoded texture, across and down.
const TILE: (usize, usize) = (64, 32);

/// The tiles a thread decodes at a time.
const TOGETHER: usize = 3;

/// The most texels the decoded textures have among them.
const DECODED: usize = 32 << 20;

/// The most textures' room kept for the next one that is written to while a draw waits for it.
const SPARES: usize = 16;

/// A texture as colours, each tile decoded once a primitive reaches it, for as long as nothing is
/// written to the pages it is in.
struct Texture {
    texels: Texels,
    ready: Vec<bool>,
    pages: Pages,
    /// The draw it was last known good at.
    stamp: u64,
}

/// What a decoded texture is told by: `TEX0`, `TEXA`, the lookup table's contents and its extent.
type Key = [u64; 4];

/// A quick mix of a [`Key`], which is looked up for every primitive.
#[derive(Default)]
struct Mix(u64);

impl std::hash::Hasher for Mix {
    fn write(&mut self, bytes: &[u8]) {
        bytes.iter().for_each(|byte| self.write_u64(u64::from(*byte)));
    }

    fn write_u64(&mut self, value: u64) {
        self.0 = (self.0.rotate_left(23) ^ value).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }

    fn finish(&self) -> u64 {
        self.0 ^ self.0 >> 32
    }
}

type Textures = std::collections::HashMap<Key, Box<Texture>, std::hash::BuildHasherDefault<Mix>>;

pub struct Gs {
    memory: Arc<draw::Memory>,
    /// The primitives that wait to be drawn.
    waiting: Queue,
    /// Those that are being drawn.
    beside: Beside,
    /// The draws so far, and the one that last wrote to each page.
    now: u64,
    written: Vec<u64>,
    textures: Textures,
    /// Texels a waiting draw read last.
    spares: Vec<Arc<Vec<AtomicU32>>>,
    /// The texels of all the textures, and what tells one lookup table from another.
    decoded: usize,
    /// The last two pictures of an interlaced screen, the newer first, and their fields.
    fields: [Option<(bool, Frame)>; 2],
    clut_mark: u64,
    /// The privileged registers, by offset.
    privileged: std::collections::BTreeMap<u64, u64>,
    pub csr: u64,
    pub imr: u64,
    contexts: [Context; 2],
    prim: u64,
    prmode: u64,
    /// `PRIM`'s attributes hold (1) or `PRMODE`'s do (0).
    prmodecont: u64,
    rgbaq: u64,
    st: u64,
    uv: u64,
    texa: u64,
    /// The fog's share of the next vertex, and its colour.
    fog: u64,
    fogcol: u64,
    /// A pixel whose alpha has no top bit is not blended.
    pabe: bool,
    texclut: u64,
    /// The lookup table's own memory, 512 entries of 16 bits or 256 of 32, and the two addresses
    /// a program may have it remember.
    clut: Vec<[u8; 4]>,
    clut_from: [u64; 2],
    colclamp: u64,
    bitbltbuf: u64,
    trxpos: u64,
    trxreg: u64,
    /// The vertices of the primitive being assembled, and how many of them it has so far.
    queue: [Vertex; 3],
    queued: usize,
    /// What the last primitive was drawn by, and the attributes it had; nothing once a register it
    /// was made of is written.
    shaded: Option<(u64, Shade)>,
    /// The primitives and the pixels drawn.
    pub drawn: [u64; 2],
    transfer: Option<Transfer>,
    /// The bytes of a pixel whose rest is still to come.
    split: Vec<u8>,
    /// The GIF tag being worked through: its loops left, its registers, and where in them.
    tag: Option<Tag>,
    /// The third path's, whose packets can stop halfway while others pass.
    third: Option<Tag>,
}

#[derive(Debug, Clone, Copy)]
struct Tag {
    loops: u32,
    format: u32,
    registers: u64,
    count: u32,
    at: u32,
    end: bool,
}

impl Default for Gs {
    fn default() -> Self {
        Self::new()
    }
}

pub(super) fn field(value: u64, low: u32, bits: u32) -> u64 {
    (value >> low) & ((1 << bits) - 1)
}

/// Whether two colours are as good as the same.
fn near(a: u32, b: u32) -> bool {
    a == b || [0, 8, 16].iter().all(|shift| (a >> shift & 0xff).abs_diff(b >> shift & 0xff) < 12)
}

/// `color` with each part of it held to what is between those of `a` and `b`.
fn between(color: u32, a: u32, b: u32) -> u32 {
    [0, 8, 16].iter().fold(0, |out, shift| {
        let part = |of: u32| of >> shift & 0xff;
        out | part(color).clamp(part(a).min(part(b)), part(a).max(part(b))) << shift
    })
}

impl Gs {
    pub fn new() -> Self {
        Self {
            memory: Arc::new(draw::Memory::new()),
            waiting: Queue::default(),
            beside: Beside::default(),
            now: 1,
            written: vec![0; MEMORY / 8192],
            textures: Textures::default(),
            spares: Vec::new(),
            decoded: 0,
            fields: [None, None],
            clut_mark: 0,
            privileged: std::collections::BTreeMap::new(),
            // The FIFO empty, the revision and the identifier of the chip.
            csr: 0x551b_4000,
            imr: 0x7f00,
            contexts: [Context::default(); 2],
            prim: 0,
            prmode: 0,
            prmodecont: 1,
            rgbaq: 0,
            st: 0,
            uv: 0,
            texa: 0,
            fog: 0,
            fogcol: 0,
            pabe: false,
            texclut: 0,
            clut: vec![[0; 4]; 512],
            clut_from: [0; 2],
            colclamp: 1,
            bitbltbuf: 0,
            trxpos: 0,
            trxreg: 0,
            queue: [Vertex::default(); 3],
            queued: 0,
            shaded: None,
            drawn: [0; 2],
            transfer: None,
            split: Vec::new(),
            tag: None,
            third: None,
        }
    }

    // region The privileged registers

    pub fn read(&self, offset: u64) -> u64 {
        match offset & !0xf {
            CSR => self.csr,
            IMR => self.imr,
            other => self.privileged.get(&other).copied().unwrap_or(0),
        }
    }

    pub fn write(&mut self, offset: u64, value: u64) {
        match offset & !0xf {
            CSR => {
                // A one acknowledges an event; the reset bit clears the chip's state.
                self.csr &= !(value & 0x1f);
                if value & 0x200 != 0 {
                    self.flush();
                    let memory = self.memory.clone();
                    *self = Self { memory, ..Self::new() };
                }
            }
            IMR => self.imr = value & 0x7f00,
            other => {
                self.privileged.insert(other, value);
            }
        }
    }

    /// The vertical blank: the status register's event, and the field that alternates.
    pub fn vblank(&mut self) {
        self.hand_over();
        self.csr |= CSR_VSINT;
        self.csr ^= CSR_FIELD;
    }

    /// Whether an event the interrupt mask lets through is pending.
    pub fn interrupt(&self) -> bool {
        (self.csr & 0x1f) & !(self.imr >> 8) != 0
    }

    /// One read circuit: its buffer, the place and the size of its picture on the screen in pixels.
    fn circuit(&self, second: bool) -> Option<Circuit> {
        if self.read(PMODE) & if second { 2 } else { 1 } == 0 {
            return None;
        }
        let (dispfb, display) = if second { (self.read(DISPFB2), self.read(DISPLAY2)) } else { (self.read(DISPFB1), self.read(DISPLAY1)) };
        if display == 0 {
            return None;
        }
        let across = field(display, 23, 4) as usize + 1;
        // An interlaced display that reads every line in both fields shows each of them twice.
        let twice = if self.read(SMODE2) & 3 == 3 { 2 } else { 1 };
        let down = (field(display, 27, 2) as usize + 1) * twice;
        Some(Circuit {
            base: field(dispfb, 0, 9) as usize * 8192,
            stride: field(dispfb, 9, 6) as usize * 64,
            format: field(dispfb, 15, 5) as u32,
            from: (field(dispfb, 32, 11) as usize, field(dispfb, 43, 11) as usize),
            at: (field(display, 0, 12) as usize / across, field(display, 12, 11) as usize / down),
            size: ((field(display, 32, 12) as usize + 1) / across, (field(display, 44, 11) as usize + 1) / down),
        })
    }

    /// Has the memory as it is once everything so far is drawn.
    pub(super) fn flush(&mut self) {
        if self.waiting.is_empty() && self.beside.is_done() {
            return;
        }
        let started = profile::start();
        self.beside.settle();
        let drawn = self.waiting.flush(&self.memory) + self.beside.drawn();
        profile::end(profile::Part::Draw, started);
        self.count(drawn);
    }

    /// Has what waits drawn while the console runs on.
    fn hand_over(&mut self) {
        if self.waiting.is_empty() {
            return;
        }
        if self.beside.is_done() && self.waiting.is_small() {
            self.flush();
            return;
        }
        let started = profile::start();
        self.beside.give(&mut self.waiting, &self.memory);
        let drawn = self.beside.drawn();
        profile::end(profile::Part::Draw, started);
        self.count(drawn);
    }

    fn count(&mut self, drawn: u64) {
        self.drawn[1] += drawn;
        meter::add(meters::PIXELS, drawn);
    }

    /// Has `pages` as they are once everything so far is drawn.
    fn settle(&mut self, pages: &Pages) {
        if self.waiting.pending.meets(pages) || self.beside.meets(pages) {
            self.flush();
        }
    }

    /// As [`Self::settle`], for one page.
    fn settle_page(&mut self, page: usize) {
        if self.waiting.pending.holds(page) || self.beside.holds(page) {
            self.flush();
        }
    }

    /// The pages the television's picture is read from.
    fn shown(&self) -> Pages {
        let mut pages = Pages::default();
        for circuit in [self.circuit(false), self.circuit(true)].into_iter().flatten() {
            let lines = circuit.from.1..circuit.from.1 + circuit.size.1;
            for y in lines.clone().step_by(8).chain(lines.last()) {
                for x in (circuit.from.0..circuit.from.0 + circuit.size.0 + 63).step_by(64) {
                    pages.add(layout::place(circuit.format, circuit.base, circuit.stride, x, y).0 % MEMORY / PAGE);
                }
            }
        }
        pages
    }

    /// The picture as a person sees it on the television. An interlaced screen whose fields a
    /// program draws one by one shows every other line at a time, half a line apart: its picture is
    /// the lines of the last two fields, but where something moved between them: there a line of
    /// the older is held to what is between its neighbours of the newer. Called at the blank.
    pub fn screen(&mut self) -> Frame {
        self.settle(&self.shown());
        let started = profile::start();
        let screen = self.picture();
        profile::end(profile::Part::Show, started);
        screen
    }

    fn picture(&mut self) -> Frame {
        let frame = self.frame();
        if self.read(SMODE2) & 3 != 3 {
            self.fields = [None, None];
            return frame;
        }
        // The blank that ended this field has the register at the next one's already.
        let odd = self.csr & CSR_FIELD == 0;
        let (width, height) = (frame.width as usize, frame.height as usize);
        let [last, before] = &self.fields;
        let same =
            |held: &Option<(bool, Frame)>, of: bool| held.as_ref().is_some_and(|(o, f)| *o == of && f.pixels.len() == frame.pixels.len());
        let woven = same(last, !odd) && same(before, odd);
        let mut out = Frame::new(width as u32, height as u32 * 2);
        let line = |y: usize| y * width..(y + 1) * width;
        draw::share_rows(&mut out.pixels, 2 * width, &|y, pair| {
            let (first, second) = pair.split_at_mut(width);
            let (own, other) = if odd { (second, first) } else { (first, second) };
            own.copy_from_slice(&frame.pixels[line(y)]);
            // The lines of this field above and below the other's line.
            let (above, below) = if odd { (y.saturating_sub(1), y) } else { (y, (y + 1).min(height - 1)) };
            // A row that is the same as two fields ago all along needs no look at each pixel.
            let unmoved = |y: usize| before.as_ref().is_some_and(|(_, f)| f.pixels[line(y)] == frame.pixels[line(y)]);
            if let Some((_, last)) = last
                && woven
                && unmoved(above)
                && unmoved(below)
            {
                other.copy_from_slice(&last.pixels[line(y)]);
                return;
            }
            for (x, out) in other.iter_mut().enumerate() {
                let (a, b) = (frame.pixels[above * width + x], frame.pixels[below * width + x]);
                let still = |y: usize, now: u32| before.as_ref().is_some_and(|(_, f)| near(f.pixels[y * width + x], now));
                *out = match last {
                    Some((_, last)) if woven && still(above, a) && still(below, b) => last.pixels[y * width + x],
                    Some((_, last)) if woven => between(last.pixels[y * width + x], a, b),
                    _ => (a & b) + ((a ^ b) >> 1 & 0x7f_7f7f),
                };
            }
        });
        self.fields.swap(0, 1);
        self.fields[0] = Some((odd, frame));
        out
    }

    /// The picture of one field: what the two read circuits show, the first mixed over the
    /// second; a black one before a program set them up.
    pub fn frame(&self) -> Frame {
        let circuits = [self.circuit(false), self.circuit(true)];
        let edges = |pick: fn(&Circuit) -> (usize, usize)| circuits.iter().flatten().map(pick);
        let left = edges(|c| c.at).map(|(x, _)| x).min().unwrap_or(0);
        let top = edges(|c| c.at).map(|(_, y)| y).min().unwrap_or(0);
        let width = edges(|c| (c.at.0 + c.size.0, 0)).map(|(x, _)| x).max().unwrap_or(0) - left;
        let height = edges(|c| (0, c.at.1 + c.size.1)).map(|(_, y)| y).max().unwrap_or(0) - top;
        if width == 0 || height == 0 || width > 1024 || height > 1100 {
            return Frame::new(640, 448);
        }
        let pmode = self.read(PMODE);
        let background = self.read(BGCOLOR) as u32 & 0xff_ffff;
        let mut frame = Frame::new(width as u32, height as u32);
        draw::share_rows(&mut frame.pixels, width, &|y, line| {
            let rows = circuits.each_ref().map(|circuit| {
                let c = circuit.as_ref()?;
                let y = (y + top).checked_sub(c.at.1).filter(|y| *y < c.size.1)?;
                Some(layout::row(c.format, c.base, c.stride, c.from.1 + y))
            });
            // Puts a circuit's part of the row into `line`, each pixel made of its colour and what is
            // there.
            let show = |n: usize, line: &mut [u32], mix: &dyn Fn(&mut [u32], &[u32])| {
                let (Some(c), Some(row)) = (&circuits[n], &rows[n]) else { return };
                let mask = u32::MAX >> (32 - bits_of(c.format));
                let mut colours = [0; 1024];
                let colours = &mut colours[..c.size.0];
                for (x, colour) in colours.iter_mut().enumerate() {
                    let (at, half) = row.at(c.from.0 + x);
                    let value = self.memory.word(at) >> (8 * (at & 3) + if half { 4 } else { 0 });
                    *colour = draw::widened(value & mask, c.format);
                }
                let first = c.at.0 - left;
                mix(&mut line[first..first + c.size.0], colours);
            };
            let whole = |line: &mut [u32], colours: &[u32]| line.copy_from_slice(colours);
            line.fill(background);
            if pmode & 0x80 == 0 {
                show(1, line, &whole);
            }
            let fixed = (pmode & 0x20 != 0).then(|| field(pmode, 8, 8) as u32);
            // Nothing under it, or nothing of that seen: the first circuit as it is.
            if circuits[1].is_none() && pmode & 0x80 == 0 || fixed == Some(255) {
                show(0, line, &whole);
            } else {
                show(0, line, &|line, colours| {
                    for (under, over) in line.iter_mut().zip(colours) {
                        let alpha = fixed.unwrap_or((over >> 24) * 2).min(255);
                        let part = |shift: u32| ((over >> shift & 0xff) * alpha + (*under >> shift & 0xff) * (255 - alpha)) / 255;
                        *under = part(0) | part(8) << 8 | part(16) << 16;
                    }
                });
            }
            for pixel in line {
                *pixel = (*pixel & 0xff) << 16 | *pixel & 0xff00 | *pixel >> 16 & 0xff;
            }
        });
        frame
    }

    // endregion

    // region The local memory

    /// The bits a pixel at (`x`, `y`) of a buffer has, and storing them but for those `keep` names.
    #[inline]
    fn raw(&self, format: u32, base: usize, stride: usize, x: usize, y: usize) -> u32 {
        let (at, high) = layout::place(format, base, stride, x, y);
        let value = self.memory.word(at) >> (8 * (at & 3) + if high { 4 } else { 0 });
        value & (u32::MAX >> (32 - bits_of(format)))
    }

    #[inline]
    #[allow(clippy::too_many_arguments)]
    fn set_raw(&mut self, format: u32, base: usize, stride: usize, x: usize, y: usize, value: u32, keep: u32) {
        let (at, high) = layout::place(format, base, stride, x, y);
        let shift = 8 * (at & 3) + if high { 4 } else { 0 };
        self.written[at % MEMORY / PAGE] = self.now;
        self.memory.set_word(at, value << shift, (u32::MAX >> (32 - bits_of(format)) & !keep) << shift);
    }

    /// The pixel at (`x`, `y`) of the buffer at the byte `base`, `stride` pixels wide, as red,
    /// green, blue and alpha; an index as red alone.
    #[inline]
    fn pixel(&self, base: usize, stride: usize, format: u32, x: usize, y: usize) -> [u8; 4] {
        draw::widened(self.raw(format, base, stride, x, y), format).to_le_bytes()
    }

    /// Takes the lookup table `TEX0` names into the table's memory, when it says to.
    fn load_clut(&mut self, tex0: u64) {
        let from = field(tex0, 37, 14);
        let load = match field(tex0, 61, 3) {
            1 => true,
            how @ (2 | 3) => {
                self.clut_from[how as usize - 2] = from;
                true
            }
            how @ (4 | 5) => std::mem::replace(&mut self.clut_from[how as usize - 4], from) != from,
            _ => false,
        };
        let count = match bits_of(field(tex0, 20, 6) as u32) {
            8 => 256,
            4 => 16,
            _ => return,
        };
        if !load {
            return;
        }
        let (base, format) = (from as usize * 256, field(tex0, 51, 4) as u32);
        // A table some primitive that waits draws, or a line that may be anywhere.
        if field(tex0, 55, 1) != 0 {
            self.flush();
        }
        self.settle_page(from as usize / 32);
        let start = field(tex0, 56, 5) as usize * 16;
        for index in 0..count {
            let entry = if field(tex0, 55, 1) != 0 {
                // A line of a buffer, from a place of its own.
                let x = field(self.texclut, 6, 6) as usize * 16 + index;
                self.pixel(base, field(self.texclut, 0, 6) as usize * 64, PSMCT16, x, field(self.texclut, 12, 10) as usize)
            } else if count == 256 {
                // Sixteen by sixteen, the bits 3 and 4 of the index exchanged.
                let index = (index & 0xe7) | (index & 0x08) << 1 | (index & 0x10) >> 1;
                self.pixel(base, 64, format, index % 16, index / 16)
            } else {
                self.pixel(base, 64, format, index % 8, index / 8)
            };
            let entries = if bits_of(format) == 16 { 512 } else { 256 };
            self.clut[(start + index) % entries] = entry;
        }
        // The same table loaded again leaves the textures through it good.
        self.clut_mark = self
            .clut
            .iter()
            .fold(0xcbf2_9ce4_8422_2325, |mark, entry| (mark ^ u64::from(u32::from_le_bytes(*entry))).wrapping_mul(0x100_0000_01b3));
    }

    /// Whole pixels of `BITS` for a transfer, along the rows of its rectangle.
    fn image_rows<const BITS: usize>(&mut self, transfer: &mut Transfer, bytes: &[u8]) {
        let total = transfer.columns * transfer.rows;
        let mask = u32::MAX >> (32 - BITS);
        let (count, mut n, mut last) = (bytes.len() * 8 / BITS, 0, usize::MAX);
        while n < count && transfer.at < total {
            let (column, line) = (transfer.at % transfer.columns, transfer.at / transfer.columns);
            let row = layout::row(transfer.format, transfer.base, transfer.width, (transfer.y + line) & 0x7ff);
            let run = (count - n).min(transfer.columns - column);
            for k in 0..run {
                let (at, high) = row.at((transfer.x + column + k) & 0x7ff);
                let page = at % MEMORY / PAGE;
                if page != last {
                    self.settle_page(page);
                    self.written[page] = self.now;
                    last = page;
                }
                let from = (n + k) * BITS;
                let value = match BITS {
                    4 | 8 => u32::from(bytes[from / 8]) >> (from & 4),
                    16 => u32::from(u16::from_le_bytes([bytes[from / 8], bytes[from / 8 + 1]])),
                    _ => u32::from_le_bytes([bytes[from / 8], bytes[from / 8 + 1], bytes[from / 8 + 2], bytes[from / 8 + 3]]),
                };
                let shift = 8 * (at & 3) + if high { 4 } else { 0 };
                self.memory.set_word(at, (value & mask) << shift, mask << shift);
            }
            n += run;
            transfer.at += run;
        }
    }

    /// Image data to the transfer in flight: as many pixels as the format puts in it.
    fn image(&mut self, bytes: &[u8]) {
        let Some(mut transfer) = self.transfer else { return };
        let bits = bits_of(transfer.format);
        let total = transfer.columns * transfer.rows;
        if bits != 24 {
            match bits {
                4 => self.image_rows::<4>(&mut transfer, bytes),
                8 => self.image_rows::<8>(&mut transfer, bytes),
                16 => self.image_rows::<16>(&mut transfer, bytes),
                _ => self.image_rows::<32>(&mut transfer, bytes),
            }
            self.transfer = (transfer.at < total).then_some(transfer);
            return;
        }
        let mut bit = 0;
        self.split.extend_from_slice(bytes);
        let bytes = std::mem::take(&mut self.split);
        while bit + bits <= bytes.len() * 8 && transfer.at < total {
            let (x, y) = (transfer.x + transfer.at % transfer.columns, transfer.y + transfer.at / transfer.columns);
            let (x, y) = (x & 0x7ff, y & 0x7ff);
            let page = layout::place(transfer.format, transfer.base, transfer.width, x, y).0 % MEMORY / PAGE;
            self.settle_page(page);
            let value = bytes[bit / 8..(bit + bits).div_ceil(8)].iter().rev().fold(0, |value, byte| value << 8 | u32::from(*byte));
            self.set_raw(transfer.format, transfer.base, transfer.width, x, y, value >> (bit % 8), 0);
            bit += bits;
            transfer.at += 1;
        }
        // A pixel of three bytes may go on in the next word.
        if transfer.at < total {
            self.split = bytes[bit / 8..].to_vec();
        }
        self.transfer = (transfer.at < total).then_some(transfer);
    }

    // endregion

    // region The GIF

    /// A quadword of a GIF path: a tag, or the data the tag in flight says it is.
    pub fn gif(&mut self, low: u64, high: u64) {
        let Some(mut tag) = self.tag.filter(|t| t.loops > 0) else {
            let loops = field(low, 0, 15) as u32;
            let count = field(low, 60, 4) as u32;
            let tag = Tag {
                loops,
                format: field(low, 58, 2) as u32,
                registers: high,
                count: if count == 0 { 16 } else { count },
                at: 0,
                end: low & 0x8000 != 0,
            };
            // The tag's own PRIM, when it carries one and there is data for it.
            if low & (1 << 46) != 0 && tag.format == 0 && loops > 0 {
                self.register(reg::PRIM, field(low, 47, 11));
            }
            self.tag = Some(tag);
            return;
        };
        let register = |tag: &Tag| ((tag.registers >> (4 * tag.at)) & 0xf) as u8;
        let step = |tag: &mut Tag| {
            tag.at += 1;
            if tag.at == tag.count {
                tag.at = 0;
                tag.loops -= 1;
            }
        };
        match tag.format {
            0 => {
                self.packed(register(&tag), low, high);
                step(&mut tag);
            }
            1 => {
                for half in [low, high] {
                    if tag.loops > 0 {
                        self.register(register(&tag), half);
                        step(&mut tag);
                    }
                }
            }
            _ => {
                self.image(&(u128::from(low) | u128::from(high) << 64).to_le_bytes());
                tag.loops -= 1;
            }
        }
        self.tag = Some(tag);
    }

    /// A quadword of the third path, as [`Self::gif`].
    pub fn third(&mut self, low: u64, high: u64) {
        std::mem::swap(&mut self.tag, &mut self.third);
        self.gif(low, high);
        std::mem::swap(&mut self.tag, &mut self.third);
    }

    /// Quadwords of a GIF path, four words each.
    pub fn gif_all(&mut self, words: &[u32]) {
        let mut left = words;
        while let [a, b, c, d, rest @ ..] = left {
            if let Some(tag) = self.tag.as_mut().filter(|tag| tag.loops > 0 && tag.format >= 2) {
                // Nothing but image data for so many.
                let mut bytes = [0; 1024];
                let count = (tag.loops as usize).min(left.len() / 4).min(bytes.len() / 16);
                tag.loops -= count as u32;
                let (data, rest) = left.split_at(4 * count);
                for (bytes, word) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(data) {
                    *bytes = word.to_le_bytes();
                }
                self.image(&bytes[..16 * count]);
                left = rest;
                continue;
            }
            self.gif(u64::from(*a) | u64::from(*b) << 32, u64::from(*c) | u64::from(*d) << 32);
            left = rest;
        }
    }

    /// Quadwords of the third path, as [`Self::gif_all`].
    pub fn third_all(&mut self, words: &[u32]) {
        std::mem::swap(&mut self.tag, &mut self.third);
        self.gif_all(words);
        std::mem::swap(&mut self.tag, &mut self.third);
    }

    /// Whether the third path is between two packets.
    pub fn third_idle(&self) -> bool {
        self.third.is_none_or(|t| t.loops == 0 && t.end)
    }

    /// Drops the packets in flight: the next quadword is a tag.
    pub fn forget(&mut self) {
        (self.tag, self.third) = (None, None);
    }

    /// Whether the path's packet ended: its last tag had the end bit and its data is through.
    pub fn idle(&self) -> bool {
        self.tag.is_none_or(|t| t.loops == 0 && t.end)
    }

    /// A register in the packed form of a GIF packet: each has its own layout in the quadword.
    fn packed(&mut self, register: u8, low: u64, high: u64) {
        match register {
            reg::RGBAQ => {
                let q = self.rgbaq & 0xffff_ffff_0000_0000;
                self.rgbaq = q | field(low, 0, 8) | field(low, 32, 8) << 8 | field(high, 0, 8) << 16 | field(high, 32, 8) << 24;
            }
            reg::ST => {
                self.st = low;
                self.rgbaq = (self.rgbaq & 0xffff_ffff) | (high & 0xffff_ffff) << 32;
            }
            reg::UV => self.uv = field(low, 0, 14) | field(low, 32, 14) << 16,
            reg::XYZF2 => {
                let value = field(low, 0, 16) | field(low, 32, 16) << 16 | field(high, 4, 24) << 32 | field(high, 36, 8) << 56;
                self.register(if high & (1 << 47) != 0 { reg::XYZF3 } else { reg::XYZF2 }, value);
            }
            reg::XYZ2 => {
                let value = field(low, 0, 16) | field(low, 32, 16) << 16 | field(high, 0, 32) << 32;
                self.register(if high & (1 << 47) != 0 { reg::XYZ3 } else { reg::XYZ2 }, value);
            }
            reg::A_D => self.register(high as u8, low),
            reg::FOG => self.fog = field(high, 36, 8),
            0x0f => {}
            other => self.register(other, low),
        }
    }

    /// A write of a general register.
    pub fn register(&mut self, register: u8, value: u64) {
        // The registers of the two contexts sit side by side.
        let context = |r: u8, first: u8| usize::from(r - first);
        // All but a vertex's own, and the attributes, which are looked at by themselves.
        if !matches!(
            register,
            reg::PRIM | reg::RGBAQ | reg::ST | reg::UV | reg::XYZF2 | reg::XYZ2 | reg::XYZF3 | reg::XYZ3 | reg::FOG | reg::HWREG
        ) {
            self.shaded = None;
        }
        match register {
            reg::PRIM => {
                self.prim = value;
                self.queued = 0;
            }
            reg::RGBAQ => self.rgbaq = value,
            reg::ST => self.st = value,
            reg::UV => self.uv = value,
            reg::XYZF2 | reg::XYZ2 | reg::XYZF3 | reg::XYZ3 => {
                let depth = if matches!(register, reg::XYZF2 | reg::XYZF3) { field(value, 32, 24) } else { field(value, 32, 32) };
                if matches!(register, reg::XYZF2 | reg::XYZF3) {
                    self.fog = field(value, 56, 8);
                }
                self.vertex(
                    field(value, 0, 16) as i32,
                    field(value, 16, 16) as i32,
                    depth as u32,
                    matches!(register, reg::XYZF2 | reg::XYZ2),
                );
            }
            reg::TEX0 | 0x07 => {
                self.contexts[context(register, reg::TEX0)].tex0 = value;
                self.load_clut(value);
            }
            reg::TEX2 | 0x17 => {
                // The texture's format and its table, the rest as it was.
                const PART: u64 = 0x3f << 20 | !0 << 37;
                let held = &mut self.contexts[context(register, reg::TEX2)].tex0;
                *held = *held & !PART | value & PART;
                let whole = *held;
                self.load_clut(whole);
            }
            reg::CLAMP | 0x09 => self.contexts[context(register, reg::CLAMP)].wrap = value,
            reg::TEX1 | 0x15 => self.contexts[context(register, reg::TEX1)].tex1 = value,
            reg::TEXCLUT => self.texclut = value,
            reg::FOG => self.fog = field(value, 56, 8),
            reg::FOGCOL => self.fogcol = value,
            reg::PABE => self.pabe = value & 1 != 0,
            reg::XYOFFSET | 0x19 => self.contexts[context(register, reg::XYOFFSET)].offset = value,
            reg::PRMODECONT => self.prmodecont = value & 1,
            reg::PRMODE => self.prmode = value,
            reg::TEXA => self.texa = value,
            reg::SCISSOR | 0x41 => self.contexts[context(register, reg::SCISSOR)].scissor = value,
            reg::ALPHA | 0x43 => self.contexts[context(register, reg::ALPHA)].alpha = value,
            reg::COLCLAMP => self.colclamp = value & 1,
            reg::TEST | 0x48 => self.contexts[context(register, reg::TEST)].test = value,
            reg::FBA | 0x4b => self.contexts[context(register, reg::FBA)].fba = value,
            reg::FRAME | 0x4d => self.contexts[context(register, reg::FRAME)].frame = value,
            reg::ZBUF | 0x4f => self.contexts[context(register, reg::ZBUF)].zbuf = value,
            reg::BITBLTBUF => self.bitbltbuf = value,
            reg::TRXPOS => self.trxpos = value,
            reg::TRXREG => self.trxreg = value,
            reg::TRXDIR => self.start_transfer(value & 3),
            reg::HWREG => self.image(&value.to_le_bytes()),
            reg::SIGNAL => self.csr |= CSR_SIGNAL,
            reg::FINISH => self.csr |= CSR_FINISH,
            _ => {}
        }
    }

    fn start_transfer(&mut self, direction: u64) {
        self.split.clear();
        if direction == 2 {
            self.flush();
        }
        let (columns, rows) = (field(self.trxreg, 0, 12) as usize, field(self.trxreg, 32, 12) as usize);
        match direction {
            // From the host: the image data that follows fills the rectangle.
            0 => {
                self.transfer = Some(Transfer {
                    base: field(self.bitbltbuf, 32, 14) as usize * 256,
                    width: (field(self.bitbltbuf, 48, 6) as usize * 64).max(1),
                    format: field(self.bitbltbuf, 56, 6) as u32,
                    x: field(self.trxpos, 32, 11) as usize,
                    y: field(self.trxpos, 48, 11) as usize,
                    columns,
                    rows,
                    at: 0,
                })
                .filter(|t| t.columns * t.rows > 0);
            }
            // Within the local memory: the rectangle copied at once, pixel for pixel.
            2 => {
                let (source, source_width, format) = (
                    field(self.bitbltbuf, 0, 14) as usize * 256,
                    field(self.bitbltbuf, 16, 6) as usize * 64,
                    field(self.bitbltbuf, 24, 6) as u32,
                );
                let target_format = field(self.bitbltbuf, 56, 6) as u32;
                let (target, target_width) = (field(self.bitbltbuf, 32, 14) as usize * 256, field(self.bitbltbuf, 48, 6) as usize * 64);
                let (sx, sy) = (field(self.trxpos, 0, 11) as usize, field(self.trxpos, 16, 11) as usize);
                let (dx, dy) = (field(self.trxpos, 32, 11) as usize, field(self.trxpos, 48, 11) as usize);
                if columns * rows == 0 {
                    return;
                }
                let memory = &self.memory;
                let mut pixels = vec![0; columns * rows];
                draw::share_rows(&mut pixels, columns, &|y, pixels| {
                    let row = layout::row(format, source, source_width, sy + y);
                    let mask = u32::MAX >> (32 - bits_of(format));
                    for (x, pixel) in pixels.iter_mut().enumerate() {
                        let (at, high) = row.at(sx + x);
                        *pixel = draw::widened(memory.word(at) >> (8 * (at & 3) + if high { 4 } else { 0 }) & mask, format);
                    }
                });
                let bits = bits_of(target_format);
                let store = |y: usize| {
                    let row = layout::row(target_format, target, target_width, dy + y);
                    for (x, pixel) in pixels[y * columns..][..columns].iter().enumerate() {
                        let (at, high) = row.at(dx + x);
                        let shift = 8 * (at & 3) + if high { 4 } else { 0 };
                        let value = if bits == 16 { draw::narrowed(*pixel) } else { *pixel };
                        memory.set_word(at, value << shift, u32::MAX >> (32 - bits) << shift);
                    }
                };
                // No two rows share a word where a pixel is two bytes or more, and none goes on in
                // the next where it fits the buffer.
                if bits >= 16 && dx + columns <= target_width {
                    const ROWS: usize = 16;
                    draw::share(rows.div_ceil(ROWS), &|part| (part * ROWS..rows.min((part + 1) * ROWS)).for_each(store));
                } else {
                    (0..rows).for_each(store);
                }
                for y in 0..rows {
                    let row = layout::row(target_format, target, target_width, dy + y);
                    // No page is less than 64 pixels wide.
                    for x in (0..columns).step_by(64).chain([columns - 1]) {
                        self.written[row.at(dx + x).0 % MEMORY / PAGE] = self.now;
                    }
                }
            }
            _ => self.transfer = None,
        }
    }

    // endregion

    // region Drawing

    /// The attributes of the primitive being drawn: `PRIM`'s, or `PRMODE`'s under `PRIM`'s type.
    fn attributes(&self) -> u64 {
        if self.prmodecont == 1 { self.prim } else { (self.prim & 7) | (self.prmode & !7) }
    }

    /// A vertex written: it joins the primitive, which is drawn once it is whole when the write
    /// is a drawing kick.
    fn vertex(&mut self, x: i32, y: i32, z: u32, kick: bool) {
        let attributes = self.attributes();
        let context = self.contexts[field(attributes, 9, 1) as usize];
        let rgba = [0, 8, 16, 24].map(|low| field(self.rgbaq, low, 8) as i32);
        let q = f32::from_bits((self.rgbaq >> 32) as u32);
        let vertex = Vertex {
            x: x - field(context.offset, 0, 16) as i32,
            y: y - field(context.offset, 32, 16) as i32,
            z,
            rgba,
            uv: [field(self.uv, 0, 14) as f32 / 16.0, field(self.uv, 16, 14) as f32 / 16.0],
            stq: [f32::from_bits(self.st as u32), f32::from_bits((self.st >> 32) as u32), if q == 0.0 { 1.0 } else { q }],
            fog: self.fog as i32,
        };
        self.queue[self.queued] = vertex;
        self.queued += 1;
        let kind = attributes & 7;
        let needed = match kind {
            0 => 1,
            1 | 2 | 6 => 2,
            _ => 3,
        };
        if self.queued < needed {
            return;
        }
        let vertices = self.queue;
        // What the next primitive keeps of this one: nothing, the last vertex of a line strip,
        // the last two of a triangle strip, the first and the last of a fan.
        let kept: &[usize] = match kind {
            2 => &[1],
            4 => &[1, 2],
            5 => &[0, 2],
            _ => &[],
        };
        self.queued = kept.len();
        for (to, from) in kept.iter().enumerate() {
            self.queue[to] = vertices[*from];
        }
        if !kick {
            return;
        }
        self.drawn[0] += 1;
        meter::add(meters::PRIMITIVES, 1);
        // What the last one was drawn by, unless a register of it was written since.
        let shade = match &self.shaded {
            Some((of, shade)) if *of == attributes => shade.clone(),
            _ => {
                let shade = self.shade(attributes, &context);
                self.shaded = Some((attributes, shade.clone()));
                shade
            }
        };
        let mut draw = Draw::new(kind, vertices, shade);
        if draw.is_empty() {
            return;
        }
        if self.waiting.is_large() || self.waiting.turns_away(&draw) {
            self.hand_over();
        }
        self.now += 1;
        if draw.shade.textured {
            draw.texels = Some(self.texels(&draw, context.tex0));
        }
        let written = draw.written();
        for page in written.iter().flat_map(Pages::iter) {
            self.written[page] = self.now;
        }
        self.waiting.push(draw, &written);
    }

    fn shade(&self, attributes: u64, context: &Context) -> Shade {
        let scissor = context.scissor;
        let stride = (field(context.frame, 16, 6) as usize * 64).max(1);
        let texture = (1 << field(context.tex0, 26, 4).min(10), 1 << field(context.tex0, 30, 4).min(10));
        let fog = self.fogcol.to_le_bytes();
        let wrap = context.wrap;
        Shade {
            gouraud: attributes & (1 << 3) != 0,
            textured: attributes & (1 << 4) != 0,
            blend: attributes & (1 << 6) != 0,
            fixed_uv: attributes & (1 << 8) != 0,
            scissor: Rect::new(
                field(scissor, 0, 11) as i32,
                field(scissor, 32, 11) as i32,
                field(scissor, 16, 11) as i32 + 1,
                field(scissor, 48, 11) as i32 + 1,
            ),
            frame: (field(context.frame, 0, 9) as usize * PAGE, stride, field(context.frame, 24, 6) as u32),
            mask: field(context.frame, 32, 32) as u32,
            depth: (field(context.zbuf, 0, 9) as usize * PAGE, stride, 0x30 | field(context.zbuf, 24, 4) as u32),
            keep_depth: context.zbuf & (1 << 32) != 0,
            fog: attributes & (1 << 5) != 0,
            fog_colour: [0, 1, 2].map(|n| i32::from(fog[n])),
            smooth: context.tex1 & (1 << 5) != 0,
            wrap: [
                Wrap::new(field(wrap, 0, 2), texture.0, field(wrap, 4, 10), field(wrap, 14, 10)),
                Wrap::new(field(wrap, 2, 2), texture.1, field(wrap, 24, 10), field(wrap, 34, 10)),
            ],
            pabe: self.pabe,
            texture,
            function: field(context.tex0, 35, 2),
            texture_alpha: context.tex0 & (1 << 34) != 0,
            test: context.test,
            alpha: context.alpha,
            clamp: self.colclamp != 0,
            set_alpha: context.fba & 1 != 0,
        }
    }

    /// The texture of a primitive, with every texel the primitive may reach decoded.
    fn texels(&mut self, draw: &Draw, tex0: u64) -> Texels {
        let format = field(tex0, 20, 6) as u32;
        let indexed = matches!(format, PSMT8 | PSMT4 | PSMT8H | PSMT4HL | PSMT4HH);
        let wrap = draw.shade.wrap;
        let (width, height) = (wrap[0].extent(), wrap[1].extent());
        let (across, down) = (width.div_ceil(TILE.0), height.div_ceil(TILE.1));
        // The function and the table's loading are no part of what a texel is, nor is the
        // table's place once its contents are known.
        let key = [
            tex0 & !(3 << 35 | 0x3fff << 37 | 7 << 61),
            self.texa,
            if indexed { self.clut_mark } else { 0 },
            width as u64 | (height as u64) << 32,
        ];
        let size = across * down * TILE.0 * TILE.1;
        // What was read by nothing but a draw that is done serves again, whatever is in it: a tile
        // is decoded before it is read.
        let spares = &mut self.spares;
        let mut blank = || -> Arc<Vec<AtomicU32>> {
            match spares.iter().position(|spare| spare.len() == size && Arc::strong_count(spare) == 1) {
                Some(n) => {
                    // After whatever the thread that let go of it read.
                    std::sync::atomic::fence(std::sync::atomic::Ordering::Acquire);
                    spares.swap_remove(n)
                }
                None => Arc::new((0..size).map(|_| AtomicU32::new(0)).collect()),
            }
        };
        let mut texture = self.textures.remove(&key).unwrap_or_else(|| {
            let (base, stride) = (field(tex0, 0, 14) as usize * 256, field(tex0, 14, 6) as usize * 64);
            // The corners of every block of the texture's say which pages it is in.
            let mut pages = Pages::default();
            for y in (0..height).step_by(8) {
                for x in (0..width).step_by(8) {
                    pages.add(layout::place(format, base, stride, x, y).0 % MEMORY / PAGE);
                }
            }
            self.decoded += across * down * TILE.0 * TILE.1;
            Box::new(Texture {
                texels: Texels { colours: blank(), across: across * TILE.0 },
                ready: vec![false; across * down],
                pages,
                stamp: self.now,
            })
        });
        if texture.pages.iter().any(|page| self.written[page] >= texture.stamp) {
            texture.ready.fill(false);
            // What waits still reads the texture as it was.
            if Arc::strong_count(&texture.texels.colours) > 1 {
                let held = std::mem::replace(&mut texture.texels.colours, blank());
                if self.spares.len() >= SPARES {
                    self.spares.remove(0);
                }
                self.spares.push(held);
            }
        }
        texture.stamp = self.now;
        let [low, high] = draw.corners().unwrap_or([[f64::NAN; 2]; 2]);
        let [columns, rows] = [0, 1].map(|n| wrap[n].reach(low[n], high[n]));
        let mut tiles = Vec::new();
        for (left, top) in columns.iter().flat_map(|c| rows.iter().map(move |r| (c, r))) {
            if left.is_empty() || top.is_empty() {
                continue;
            }
            for tile_y in top.start / TILE.1..=(top.end - 1) / TILE.1 {
                for tile_x in left.start / TILE.0..=(left.end - 1) / TILE.0 {
                    if std::mem::replace(&mut texture.ready[tile_y * across + tile_x], true) {
                        continue;
                    }
                    tiles.push((tile_x, tile_y));
                }
            }
        }
        if !tiles.is_empty() {
            self.settle(&texture.pages);
            let started = profile::start();
            let palette = if indexed { self.palette(tex0) } else { Vec::new() };
            // A few at a time: one alone is done before another thread would have it.
            draw::share(tiles.len().div_ceil(TOGETHER), &|part| {
                for &(tile_x, tile_y) in tiles.iter().skip(part * TOGETHER).take(TOGETHER) {
                    let across = tile_x * TILE.0..((tile_x + 1) * TILE.0).min(width);
                    for y in tile_y * TILE.1..((tile_y + 1) * TILE.1).min(height) {
                        let row = y * texture.texels.across;
                        self.decode(tex0, &palette, across.clone(), y, &texture.texels.colours[row + across.start..row + across.end]);
                    }
                }
            });
            profile::end(profile::Part::Decode, started);
        }
        if self.decoded > DECODED {
            self.textures.clear();
            self.decoded = texture.texels.colours.len();
        }
        let texels = texture.texels.clone();
        self.textures.insert(key, texture);
        texels
    }

    /// What makes a texel's colour of one held in `format`: a format without alpha takes it from
    /// `TEXA`, one value, or two by the pixel's own bit; and black may be nothing at all.
    fn alpha(&self, format: u32) -> impl Fn(u32) -> u32 + use<> {
        let (clear, low, high) =
            (field(self.texa, 15, 1) != 0, (field(self.texa, 0, 8) as u32) << 24, (field(self.texa, 32, 8) as u32) << 24);
        let (none, bit) = (matches!(format, PSMCT24 | PSMZ24), matches!(format, PSMCT16 | PSMCT16S | PSMZ16 | PSMZ16S));
        move |colour| {
            let rgb = colour & 0xff_ffff;
            if bit && colour >> 24 != 0 {
                rgb | high
            } else if none || bit {
                if clear && rgb == 0 { 0 } else { rgb | low }
            } else {
                colour
            }
        }
    }

    /// The colour of each index of a texture through the lookup table.
    fn palette(&self, tex0: u64) -> Vec<u32> {
        let held = field(tex0, 51, 4) as u32;
        let entries = if bits_of(held) == 16 { 512 } else { 256 };
        let first = field(tex0, 56, 5) as usize * 16;
        let whole = self.alpha(held);
        let indices = 1 << bits_of(field(tex0, 20, 6) as u32);
        (0..indices).map(|index| whole(u32::from_le_bytes(self.clut[(first + index) % entries]))).collect()
    }

    /// The colours of the texels `across` of the row `y` as the memory has them, by the `palette`
    /// where the texture has one.
    fn decode(&self, tex0: u64, palette: &[u32], across: std::ops::Range<usize>, y: usize, into: &[AtomicU32]) {
        let (base, stride, format) = (field(tex0, 0, 14) as usize * 256, field(tex0, 14, 6) as usize * 64, field(tex0, 20, 6) as u32);
        let row = layout::row(format, base, stride, y);
        let mask = u32::MAX >> (32 - bits_of(format));
        let raw = |x: usize| {
            let (at, half) = row.at(x);
            self.memory.word(at) >> (8 * (at & 3) + if half { 4 } else { 0 }) & mask
        };
        if !palette.is_empty() {
            for (x, texel) in across.zip(into) {
                texel.store(palette[raw(x) as usize], Relaxed);
            }
        } else {
            let whole = self.alpha(format);
            for (x, texel) in across.zip(into) {
                texel.store(whole(draw::widened(raw(x), format)), Relaxed);
            }
        }
    }
    // endregion
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A GS showing 640 by 448 from a 32-bit frame buffer at the start of its memory, with the
    /// scissor the whole of it and no offset.
    fn gs() -> Gs {
        let mut gs = Gs::new();
        gs.write(PMODE, 1);
        gs.write(DISPFB1, 10 << 9);
        gs.write(DISPLAY1, (639 << 32) | (447 << 44));
        gs.register(reg::FRAME, 10 << 16);
        gs.register(reg::SCISSOR, (639 << 16) | (447 << 48));
        gs.register(reg::TEST, 0);
        gs
    }

    fn xyz(x: u64, y: u64) -> u64 {
        (x << 4) | (y << 4) << 16
    }

    fn at(gs: &mut Gs, x: usize, y: usize) -> u32 {
        gs.flush();
        gs.frame().pixels[y * 640 + x]
    }

    #[test]
    fn a_sprite_fills_between_its_corners_in_the_last_colour() {
        let mut gs = gs();
        gs.register(reg::PRIM, 6);
        gs.register(reg::RGBAQ, 0x8000_00ff);
        gs.register(reg::XYZ2, xyz(10, 20));
        gs.register(reg::RGBAQ, 0x80ff_0000);
        gs.register(reg::XYZ2, xyz(14, 22));
        assert_eq!(at(&mut gs, 10, 20), 0x0000_00ff, "blue: the second corner's colour");
        assert_eq!(at(&mut gs, 13, 21), 0x0000_00ff);
        assert_eq!((at(&mut gs, 14, 20), at(&mut gs, 10, 22), at(&mut gs, 9, 20)), (0, 0, 0), "the right and bottom edges are outside");
    }

    #[test]
    fn a_shaded_triangle_through_a_packed_gif_packet() {
        let mut gs = gs();
        // One loop of PRIM, then three of RGBAQ and XYZ2: a tag each, as a library writes them.
        gs.gif(1 | 0x8000 | (1 << 60), u64::from(reg::A_D));
        gs.gif(3 | 8, u64::from(reg::PRIM));
        gs.gif(3 | 0x8000 | (2 << 60), u64::from(reg::RGBAQ) | u64::from(reg::XYZ2) << 4);
        for (colour, (x, y)) in [(0xffu64, (0u64, 0u64)), (0xff << 32, (64, 0)), (0, (0, 64))] {
            let (red, green) = (colour & 0xff, colour >> 32);
            gs.gif(red | green << 32, if colour == 0 { 0xff } else { 0 });
            gs.gif((x << 4) | (y << 4) << 32, 0);
        }
        assert!(gs.idle());
        assert_eq!(at(&mut gs, 0, 0), 0x00ff_0000, "red at the first corner");
        let middle = at(&mut gs, 32, 0);
        assert_eq!((middle >> 16, (middle >> 8) & 0xff), (127, 127), "half red, half green along the top");
        assert_eq!(at(&mut gs, 40, 40), 0, "outside the triangle");
    }

    #[test]
    fn a_strip_draws_a_triangle_a_vertex_after_the_first_two() {
        let mut gs = gs();
        gs.register(reg::PRIM, 4);
        gs.register(reg::RGBAQ, 0x8000_ff00);
        for (x, y) in [(0, 0), (8, 0), (0, 8), (8, 8)] {
            gs.register(reg::XYZ2, xyz(x, y));
        }
        assert_eq!((at(&mut gs, 1, 1), at(&mut gs, 6, 6)), (0x0000_ff00, 0x0000_ff00), "both halves of the square");
        assert_eq!(at(&mut gs, 8, 8), 0);
    }

    #[test]
    fn an_image_transfer_fills_a_texture_a_sprite_then_samples() {
        let mut gs = gs();
        // A 2 by 2 texture of 32 bits at block 0x2000: red, green, blue, white.
        gs.register(reg::BITBLTBUF, 0x2000 << 32 | 1 << 48);
        gs.register(reg::TRXPOS, 0);
        gs.register(reg::TRXREG, 2 | 2 << 32);
        gs.register(reg::TRXDIR, 0);
        gs.gif(1 | 0x8000 | (2 << 58), 0);
        gs.gif(0x8000_ff00_8000_00ff, 0x80ff_ffff_80ff_0000);
        assert!(gs.transfer.is_none(), "the transfer took its four pixels");
        // Decal, with the texture's alpha, 2 by 2 texels, stretched over four pixels.
        gs.register(reg::TEX0, 0x2000 | 1 << 14 | 1 << 26 | 1 << 30 | 1 << 34 | 1 << 35);
        gs.register(reg::PRIM, 6 | 1 << 4 | 1 << 8);
        gs.register(reg::RGBAQ, 0x8080_8080);
        gs.register(reg::UV, 0);
        gs.register(reg::XYZ2, xyz(100, 100));
        gs.register(reg::UV, (2 << 4) | (2 << 4) << 16);
        gs.register(reg::XYZ2, xyz(104, 104));
        assert_eq!(
            [at(&mut gs, 100, 100), at(&mut gs, 103, 100), at(&mut gs, 100, 103), at(&mut gs, 103, 103)],
            [0x00ff_0000, 0x0000_ff00, 0x0000_00ff, 0x00ff_ffff]
        );
    }

    /// A rectangle copied onto a part of itself is what it was before, in any format, and in
    /// another one has that one's pixels.
    #[test]
    fn a_rectangle_is_copied_within_the_memory() {
        for format in [0, u64::from(PSMCT16), u64::from(PSMT8), u64::from(PSMT4)] {
            let mut gs = gs();
            let bits = bits_of(format as u32);
            let value = |x: usize, y: usize| (x * 7 + y * 31) as u32 & (u32::MAX >> (32 - bits));
            for (x, y) in (0..40).flat_map(|y| (0..70).map(move |x| (x, y))) {
                gs.set_raw(format as u32, 0x10_0000, 128, x, y, value(x, y), 0);
            }
            gs.register(reg::BITBLTBUF, (0x1000 | 2 << 16 | format << 24) * (1 | 1 << 32));
            gs.register(reg::TRXPOS, 3 << 32 | 2 << 48);
            gs.register(reg::TRXREG, 70 | 40 << 32);
            gs.register(reg::TRXDIR, 2);
            for (x, y) in (0..40).flat_map(|y| (0..70).map(move |x| (x, y))) {
                assert_eq!(gs.raw(format as u32, 0x10_0000, 128, x + 3, y + 2), value(x, y), "{format:#x} at {x}, {y}");
            }
            assert_eq!(gs.raw(format as u32, 0x10_0000, 128, 1, 1), value(1, 1));
        }
        let mut gs = gs();
        gs.set_raw(0, 0x10_0000, 64, 0, 0, 0x80f8_00f8, 0);
        gs.register(reg::BITBLTBUF, 0x1000 | 1 << 16 | (0x2000 | 1 << 16 | u64::from(PSMCT16) << 24) << 32);
        gs.register(reg::TRXPOS, 0);
        gs.register(reg::TRXREG, 1 | 1 << 32);
        gs.register(reg::TRXDIR, 2);
        assert_eq!(gs.raw(PSMCT16, 0x20_0000, 64, 0, 0), 0xfc1f);
    }

    #[test]
    fn a_texture_written_again_is_read_again() {
        let mut gs = gs();
        gs.register(reg::TEX0, 0x2000 | 1 << 14 | 1 << 34 | 1 << 35);
        for (n, colour) in [0x8000_00ff, 0x8000_ff00].into_iter().enumerate() {
            gs.register(reg::BITBLTBUF, 0x2000 << 32 | 1 << 48);
            gs.register(reg::TRXREG, 1 | 1 << 32);
            gs.register(reg::TRXDIR, 0);
            gs.register(reg::HWREG, colour);
            gs.register(reg::PRIM, 6 | 1 << 4 | 1 << 8);
            gs.register(reg::XYZ2, xyz(n as u64, 0));
            gs.register(reg::XYZ2, xyz(n as u64 + 1, 1));
        }
        assert_eq!((at(&mut gs, 0, 0), at(&mut gs, 1, 0)), (0x00ff_0000, 0x0000_ff00));
    }

    #[test]
    fn the_depth_test_keeps_the_nearer_pixel_and_blending_averages() {
        let mut gs = gs();
        gs.register(reg::ZBUF, 0x100);
        // The depth test on, greater or equal.
        gs.register(reg::TEST, 1 << 16 | 2 << 17);
        gs.register(reg::PRIM, 6);
        gs.register(reg::RGBAQ, 0x8000_00ff);
        gs.register(reg::XYZ2, xyz(0, 0) | 5 << 32);
        gs.register(reg::XYZ2, xyz(4, 4) | 5 << 32);
        gs.register(reg::RGBAQ, 0x8000_ff00);
        gs.register(reg::XYZ2, xyz(2, 0) | 3 << 32);
        gs.register(reg::XYZ2, xyz(6, 4) | 3 << 32);
        assert_eq!((at(&mut gs, 3, 0), at(&mut gs, 5, 0)), (0x00ff_0000, 0x0000_ff00), "the farther sprite shows only beside the nearer");
        // Half of the source over half of the destination: (Cs - Cd) * 0x40 / 0x80 + Cd.
        gs.register(reg::TEST, 0);
        gs.register(reg::ALPHA, 1 << 2 | 2 << 4 | 1 << 6 | 0x40 << 32);
        gs.register(reg::PRIM, 6 | 1 << 6);
        gs.register(reg::RGBAQ, 0x80ff_0000);
        gs.register(reg::XYZ2, xyz(0, 0));
        gs.register(reg::XYZ2, xyz(1, 1));
        assert_eq!(at(&mut gs, 0, 0), 0x007f_007f, "half red, half blue");
    }

    #[test]
    fn a_large_picture_drawn_by_many_threads_is_one_drawn_by_one() {
        let picture = |alone: bool| {
            let mut gs = gs();
            gs.register(reg::ZBUF, 0x100);
            gs.register(reg::TEST, 1 << 16 | 2 << 17);
            gs.register(reg::ALPHA, 1 << 2 | 1 << 6);
            gs.register(reg::PRIM, 3 | 1 << 3 | 1 << 6);
            for n in 0..90u64 {
                gs.register(reg::RGBAQ, n * 0x0002_0503 % 0x7f_ffff | 0x5000_0000);
                gs.register(reg::XYZ2, xyz(n * 197 % 640, n * 89 % 448) | (n * 31 % 50) << 32);
                if alone && n % 3 == 2 {
                    gs.flush();
                }
            }
            gs.flush();
            gs.frame().pixels
        };
        assert!(picture(false) == picture(true));
    }

    #[test]
    fn two_fields_make_a_still_picture() {
        let mut gs = gs();
        gs.write(SMODE2, 3);
        let mut shown = Vec::new();
        for _ in 0..4 {
            // Each field has a line of its own of a picture whose third line alone is lit.
            let odd = gs.read(CSR) & CSR_FIELD != 0;
            gs.register(reg::PRIM, 6);
            gs.register(reg::RGBAQ, if odd { 0x8000_0000 } else { 0x8000_00ff });
            gs.register(reg::XYZ2, xyz(0, 1));
            gs.register(reg::XYZ2, xyz(640, 2));
            gs.vblank();
            shown.push(gs.screen());
        }
        assert_eq!((shown[3].width, shown[3].height), (640, 448));
        assert!(shown[2].pixels == shown[3].pixels, "nothing moves from one field to the next");
        assert_eq!([1, 2, 3].map(|y| shown[3].pixels[y * 640]), [0, 0xff_0000, 0]);
    }

    #[test]
    fn the_status_register_takes_events_and_gives_them_up_to_a_one() {
        let mut gs = gs();
        gs.register(reg::FINISH, 0);
        gs.vblank();
        assert_eq!(gs.read(CSR) & 0xf, CSR_FINISH | CSR_VSINT);
        assert!(!gs.interrupt(), "every event is masked at first");
        gs.write(IMR, 0x7700);
        assert!(gs.interrupt());
        gs.write(CSR, CSR_VSINT);
        assert_eq!(gs.read(CSR) & 0xf, CSR_FINISH);
    }
}
