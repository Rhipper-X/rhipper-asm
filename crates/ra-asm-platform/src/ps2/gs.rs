//! The PlayStation 2's graphics synthesizer: four megabytes of local memory that hold the frame
//! buffers, the depth buffers and the textures, the general registers a program reaches through
//! the GIF's packets, and the privileged ones at its own addresses, which say what the television
//! shows. A vertex written to `XYZ2` kicks the drawing of the primitive `PRIM` names once enough
//! of them are there; each pixel goes through the scissor, the alpha test, the depth test and the
//! blend to the frame buffer. It is rendered in software, by `draw`, or by the host's graphics
//! processor, by `gpu`, in the order the packets arrive.
//!
//! The local memory has the hardware's own order of pages, blocks and columns, which `layout` knows.

use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError};

use super::beside::Beside;
use super::draw::{self, Draw, MEMORY, PAGE, Pages, Queue, Shade, Texels, Vertex, Wrap};
use super::gpu::{Paint, Renderer};
use super::layout::{self, PSMCT16, PSMCT16S, PSMCT24, PSMT4, PSMT4HH, PSMT4HL, PSMT8, PSMT8H, PSMZ16, PSMZ16S, PSMZ24, bits_of};
use super::meters;
use super::television::{Picture, Registers, Television};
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
}

/// Those that are only an event for the console, which `front` answers.
pub(super) const SIGNAL: u8 = 0x60;
pub(super) const FINISH: u8 = 0x61;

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
pub(super) const CSR_FIELD: u64 = 1 << 13;
/// The status register at first: the FIFO empty, the revision and the identifier of the chip.
pub(super) const FRESH: u64 = 0x551b_4000;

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
pub(super) struct Mix(u64);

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

pub struct Chip {
    memory: Arc<draw::Memory>,
    /// The renderer on the host's graphics processor, where it draws.
    gpu: Option<Box<Renderer>>,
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
    television: Arc<Mutex<Television>>,
    clut_mark: u64,
    /// The privileged registers.
    registers: Registers,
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
}

impl Default for Chip {
    fn default() -> Self {
        Self::new()
    }
}

pub(super) fn field(value: u64, low: u32, bits: u32) -> u64 {
    (value >> low) & ((1 << bits) - 1)
}

/// Whether a texture of `format` is of indices into the lookup table.
fn indexed(format: u32) -> bool {
    matches!(format, PSMT8 | PSMT4 | PSMT8H | PSMT4HL | PSMT4HH)
}

impl Chip {
    pub fn new() -> Self {
        Self {
            memory: Arc::new(draw::Memory::new()),
            gpu: None,
            waiting: Queue::default(),
            beside: Beside::default(),
            now: 1,
            written: vec![0; MEMORY / 8192],
            textures: Textures::default(),
            spares: Vec::new(),
            decoded: 0,
            television: Arc::default(),
            clut_mark: 0,
            registers: Registers::default(),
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

    /// Has the host's graphics processor draw from here on, and says which that is. The picture has
    /// `scale` pixels for each of the console's across and down (1, 2, 4 or 8, or the next less);
    /// what the console reads back stays as it is.
    ///
    /// # Errors
    ///
    /// Why there is none that can: the software renderer goes on.
    pub fn accelerate(&mut self, scale: u32) -> Result<String, String> {
        self.flush();
        let gpu = Renderer::new(scale)?;
        let name = gpu.name().to_string();
        self.gpu = Some(Box::new(gpu));
        Ok(name)
    }

    // region The privileged registers

    pub fn read(&self, offset: u64) -> u64 {
        self.registers.read(offset)
    }

    pub fn write(&mut self, offset: u64, value: u64) {
        match offset & !0xf {
            CSR => {
                // The reset bit clears the chip's state.
                if value & 0x200 != 0 {
                    self.flush();
                    let (memory, gpu) = (self.memory.clone(), self.gpu.take());
                    *self = Self { memory, gpu, ..Self::new() };
                }
            }
            other => {
                self.registers.others.insert(other, value);
            }
        }
    }

    /// The vertical blank: the field that alternates.
    pub fn vblank(&mut self) {
        self.hand_over();
        self.registers.csr ^= CSR_FIELD;
    }

    /// Has the memory as it is once everything so far is drawn.
    pub(super) fn flush(&mut self) {
        if let Some(gpu) = &mut self.gpu {
            gpu.fetch_all(&self.memory);
        }
        self.flush_host();
    }

    /// Has what waits for the software renderer drawn.
    fn flush_host(&mut self) {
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
        if let Some(gpu) = &mut self.gpu {
            gpu.hand_over(&self.memory);
            meter::add(meters::THERE, gpu.scale() as u64);
            let drawn = std::mem::take(&mut gpu.drawn);
            self.count(drawn);
            return;
        }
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
        if let Some(gpu) = &mut self.gpu {
            gpu.fetch(pages, &self.memory);
        }
        if self.waiting.pending.meets(pages) || self.beside.meets(pages) {
            self.flush();
        }
    }

    /// As [`Self::settle`], for one page.
    fn settle_page(&mut self, page: usize) {
        let mut pages = Pages::default();
        pages.add(page);
        self.settle(&pages);
    }

    /// Has `page` ready to be written to, and says whether the graphics processor has the rest of
    /// it, so that it needs to be told which bits are.
    fn open_page(&mut self, page: usize) -> bool {
        self.written[page] = self.now;
        match &mut self.gpu {
            Some(gpu) => gpu.write(page, &self.memory),
            None => {
                self.settle_page(page);
                false
            }
        }
    }

    /// Stores the bits of `mask` in the word the byte `at` is in, of a page opened for it;
    /// `shared` is what [`Self::open_page`] said.
    #[inline]
    fn store(&self, at: usize, value: u32, mask: u32, shared: bool) {
        self.memory.set_word(at, value, mask);
        if shared && let Some(gpu) = &self.gpu {
            gpu.masks.set_word(at, u32::MAX, mask);
        }
    }

    /// The picture as a person sees it on the television. Called at the blank.
    pub fn screen(&mut self) -> Frame {
        self.show().take()
    }

    /// As [`Self::screen`], or that picture once it is there: the graphics processor's are made
    /// while the next one is drawn.
    pub(super) fn show(&mut self) -> Picture {
        let pages = self.registers.shown();
        if self.gpu.is_some() {
            self.flush_host();
        }
        if let Some(gpu) = &mut self.gpu {
            return gpu.show(&pages, self.registers.clone(), self.television.clone(), &self.memory);
        }
        self.settle(&pages);
        let started = profile::start();
        let mut television = self.television.lock().unwrap_or_else(PoisonError::into_inner);
        let screen = television.picture(&self.registers, |at| self.memory.word(at));
        profile::end(profile::Part::Show, started);
        Picture::Made(screen)
    }

    /// The picture of one field.
    pub fn frame(&self) -> Frame {
        self.registers.frame(|at| self.memory.word(at))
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
        let shared = self.open_page(at % MEMORY / PAGE);
        self.store(at, value << shift, (u32::MAX >> (32 - bits_of(format)) & !keep) << shift, shared);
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
        let (count, mut n, mut last, mut shared) = (bytes.len() * 8 / BITS, 0, usize::MAX, false);
        while n < count && transfer.at < total {
            let (column, line) = (transfer.at % transfer.columns, transfer.at / transfer.columns);
            let row = layout::row(transfer.format, transfer.base, transfer.width, (transfer.y + line) & 0x7ff);
            let run = (count - n).min(transfer.columns - column);
            for k in 0..run {
                let (at, high) = row.at((transfer.x + column + k) & 0x7ff);
                let page = at % MEMORY / PAGE;
                if page != last {
                    shared = self.open_page(page);
                    last = page;
                }
                let from = (n + k) * BITS;
                let value = match BITS {
                    4 | 8 => u32::from(bytes[from / 8]) >> (from & 4),
                    16 => u32::from(u16::from_le_bytes([bytes[from / 8], bytes[from / 8 + 1]])),
                    _ => u32::from_le_bytes([bytes[from / 8], bytes[from / 8 + 1], bytes[from / 8 + 2], bytes[from / 8 + 3]]),
                };
                let shift = 8 * (at & 3) + if high { 4 } else { 0 };
                self.store(at, (value & mask) << shift, mask << shift, shared);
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
            let tag = Tag { loops, format: field(low, 58, 2) as u32, registers: high, count: if count == 0 { 16 } else { count }, at: 0 };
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

    /// Drops the packets in flight: the next quadword is a tag.
    pub fn forget(&mut self) {
        (self.tag, self.third) = (None, None);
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
            _ => {}
        }
    }

    fn start_transfer(&mut self, direction: u64) {
        self.split.clear();
        if direction == 2 {
            self.flush_host();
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
                if self.gpu.is_some() {
                    // No block is smaller than eight by eight, and a rectangle may start within one.
                    let rows_of = |from: usize| (from & !7..from + rows).step_by(8);
                    let mut read = Pages::default();
                    for y in rows_of(sy) {
                        let row = layout::row(format, source, source_width, y);
                        (sx & !7..sx + columns).step_by(8).for_each(|x| read.add(row.at(x).0 % MEMORY / PAGE));
                    }
                    let mut write = Pages::default();
                    for y in rows_of(dy) {
                        let row = layout::row(target_format, target, target_width, y);
                        (dx & !7..dx + columns).step_by(8).for_each(|x| write.add(row.at(x).0 % MEMORY / PAGE));
                    }
                    read.join(&write);
                    self.settle(&read);
                    write.iter().for_each(|page| _ = self.open_page(page));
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
        let same = matches!(&self.shaded, Some((of, _)) if *of == attributes);
        let shade = match &self.shaded {
            Some((of, shade)) if *of == attributes => shade.clone(),
            _ => {
                let shade = self.shade(attributes, &context);
                self.shaded = Some((attributes, shade.clone()));
                shade
            }
        };
        // Before a primitive without a pixel is passed over: the next one may be drawn as it was.
        if let Some(gpu) = self.gpu.as_mut().filter(|_| !same) {
            gpu.changed = true;
        }
        let mut draw = Draw::new(kind, vertices, shade);
        if self.gpu.as_ref().is_some_and(|gpu| gpu.is_finer()) {
            draw.widen();
        }
        if draw.is_empty() {
            return;
        }
        if self.gpu.is_some() {
            self.vertex_there(draw, context.tex0);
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

    /// Has the graphics processor draw a primitive, or the software renderer one that is not for it.
    fn vertex_there(&mut self, mut draw: Draw, tex0: u64) {
        let written = draw.written();
        self.now += 1;
        let mut gpu = self.gpu.take().expect("it draws there");
        let paint = || Paint {
            tex0,
            palette: if draw.shade.textured && indexed(field(tex0, 20, 6) as u32) { self.palette(tex0) } else { Vec::new() },
            alpha: [field(self.texa, 0, 8) as u32, field(self.texa, 32, 8) as u32].map(|alpha| alpha << 24),
            clear: field(self.texa, 15, 1) != 0,
        };
        // One with parts of pixels alone is nothing to the software renderer.
        let taken = gpu.draw(&draw, &written, tex0, paint, &self.memory) || draw.bounds.is_empty();
        if !taken {
            let mut pages = written[0];
            pages.join(&written[1]);
            pages.join(&draw.pages(draw.shade.depth));
            gpu.fetch(&pages, &self.memory);
            written.iter().flat_map(Pages::iter).for_each(|page| _ = gpu.write(page, &self.memory));
        }
        self.gpu = Some(gpu);
        if !taken {
            if draw.shade.textured {
                draw.texels = Some(self.texels(&draw, tex0));
            }
            self.waiting.push(draw, &written);
            self.flush_host();
        }
        for page in written.iter().flat_map(Pages::iter) {
            self.written[page] = self.now;
        }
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
        let indexed = indexed(format);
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
    fn gs() -> Chip {
        let mut gs = Chip::new();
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

    fn at(gs: &mut Chip, x: usize, y: usize) -> u32 {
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
        assert!(gs.tag.is_some_and(|tag| tag.loops == 0));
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

    /// Has the television show the buffer at the page `page`, 256 pixels wide and `height` high.
    fn show(gs: &mut Chip, page: u64, format: u32, height: u64) {
        gs.write(PMODE, 0xff21);
        gs.write(DISPFB1, page | 4 << 9 | u64::from(format) << 15);
        gs.write(DISPLAY1, 255 << 32 | (height - 1) << 44);
    }

    /// A chip that draws finer, or nothing without a graphics processor.
    fn finer(scale: u32) -> Option<Chip> {
        let mut gs = gs();
        gs.accelerate(scale).inspect_err(|why| eprintln!("not compared: {why}")).ok()?;
        Some(gs)
    }

    #[test]
    fn a_finer_picture_has_finer_edges_and_those_of_what_was_drawn_before() {
        let Some(mut gs) = finer(4) else { return };
        gs.register(reg::SCISSOR, (255 << 16) | (63 << 48));
        gs.register(reg::FRAME, 4 << 16);
        gs.register(reg::TEST, 1 << 16 | 1 << 17);
        gs.register(reg::ZBUF, 0x80 | 1 << 32);
        // A triangle whose long side goes down a pixel every four, in white.
        gs.register(reg::PRIM, 3);
        gs.register(reg::RGBAQ, 0x80ff_ffff);
        for (x, y) in [(0, 0), (256, 0), (0, 64)] {
            gs.register(reg::XYZ2, xyz(x, y));
        }
        show(&mut gs, 0, 0, 64);
        let first = gs.screen();
        assert_eq!((first.width, first.height), (1024, 256));
        for y in 0..256 {
            // The side is at 4 * (256 - y) of the picture's own pixels, which are not on it.
            let lit = first.pixels[y * 1024..(y + 1) * 1024].iter().filter(|pixel| **pixel != 0).count();
            assert_eq!(lit, 4 * (256 - y), "row {y}");
        }
        // The same picture drawn to another buffer, from the middles of its texels.
        for smooth in [0, 1] {
            gs.register(reg::FRAME, 0x40 | 4 << 16);
            gs.register(reg::TEX0, 4 << 14 | 8 << 26 | 6 << 30 | 1 << 35);
            gs.register(reg::TEX1, smooth << 5);
            gs.register(reg::CLAMP, 5);
            gs.register(reg::PRIM, 6 | 1 << 4 | 1 << 8);
            gs.register(reg::UV, 8 | 8 << 16);
            gs.register(reg::XYZ2, xyz(0, 0));
            gs.register(reg::UV, (256 * 16 + 8) | (64 * 16 + 8) << 16);
            gs.register(reg::XYZ2, xyz(256, 64));
            show(&mut gs, 0x40, 0, 64);
            assert!(gs.screen() == first, "smooth: {smooth}");
        }
    }

    #[test]
    fn what_the_console_writes_over_a_finer_picture_is_as_it_wrote_it() {
        let Some(mut gs) = finer(2) else { return };
        gs.register(reg::SCISSOR, (255 << 16) | (63 << 48));
        gs.register(reg::FRAME, 4 << 16);
        gs.register(reg::PRIM, 6);
        gs.register(reg::RGBAQ, 0x8000_00ff);
        gs.register(reg::XYZ2, xyz(0, 0));
        gs.register(reg::XYZ2, xyz(256, 64));
        gs.vblank();
        // A pixel in the drawn picture, then all of it.
        gs.set_raw(0, 0, 256, 3, 1, 0x8000_ff00, 0);
        show(&mut gs, 0, 0, 64);
        let some = gs.screen();
        assert_eq!((some.width, some.pixels[2 * 512 + 5]), (512, 0xff_0000));
        assert_eq!([(6, 2), (7, 2), (6, 3), (7, 3)].map(|(x, y)| some.pixels[y * 512 + x]), [0xff00; 4]);
        for n in 0..256 * 64 {
            gs.set_raw(0, 0, 256, n % 256, n / 256, 0x80ff_0000, 0);
        }
        let all = gs.screen();
        assert_eq!((all.width, all.pixels.iter().all(|pixel| *pixel == 0xff)), (256, true));
    }

    /// The same primitives by both renderers, in every format and with every blend: how many of
    /// the frame's pixels are not the same, and of how many. A finer picture has each of the
    /// console's pixels where it starts.
    fn apart(frame: u32, texture: u32, seed: u32, scale: u32) -> Option<(usize, usize)> {
        // Three vertices anywhere, `off` to the right.
        let three = |gs: &mut Chip, any: &mut dyn FnMut(u64) -> u64, off: u64| {
            for _ in 0..3 {
                gs.register(reg::RGBAQ, any(1 << 24) | any(256) << 24 | u64::from((1.0 + any(4) as f32).to_bits()) << 32);
                let share = |n: u64| u64::from((n as f32 / 32.0).to_bits());
                gs.register(reg::ST, share(any(100)) | share(any(100)) << 32);
                gs.register(reg::UV, any(1200) | any(1200) << 16);
                gs.register(reg::XYZF2, (off + any(260 * 16)) | any(260 * 16) << 16 | any(5000) << 32 | any(256) << 56);
            }
        };
        let picture = |there: bool| {
            let mut gs = gs();
            if there && let Err(why) = gs.accelerate(scale) {
                eprintln!("not compared: {why}");
                return None;
            }
            let mut state = seed;
            let mut any = |below: u64| {
                state = state.wrapping_mul(0x0019_660d).wrapping_add(0x3c6e_f35f);
                u64::from(state >> 8) % below
            };
            // A texture of 64 by 64 at the block 0x2000 and its table at 0x2400, of noise.
            for y in 0..64 {
                for x in 0..64 {
                    gs.set_raw(texture, 0x20_0000, 64, x, y, (any(1 << 24) as u32).wrapping_mul(0x101), 0);
                }
            }
            for n in 0..256 {
                gs.set_raw(0, 0x24_0000, 64, n % 16, n / 16, any(1 << 24) as u32 | (any(0x81) as u32) << 24, 0);
            }
            gs.register(reg::FRAME, 4 << 16 | u64::from(frame) << 24);
            gs.register(reg::ZBUF, 0x80 | if bits_of(frame) == 16 { 2 << 24 } else { 0 });
            gs.register(reg::SCISSOR, (255 << 16) | (255 << 48));
            gs.register(reg::TEXA, 0x80 << 32 | 0x40 | 1 << 15);
            for _ in 0..150 {
                // Some are drawn as the last one was, which may have been off the screen.
                let (new, off) = (any(3) != 0, if any(4) == 0 { 300 * 16 } else { 0 });
                if !new {
                    three(&mut gs, &mut any, off);
                    continue;
                }
                gs.register(
                    reg::TEX0,
                    0x2000 | 1 << 14 | u64::from(texture) << 20 | 6 << 26 | 6 << 30 | any(8) << 34 | 0x2400 << 37 | 1 << 61,
                );
                gs.register(reg::TEX1, any(2) << 5);
                gs.register(reg::CLAMP, any(16) | 5 << 4 | 40 << 14 | 9 << 24 | 50 << 34);
                gs.register(reg::ALPHA, any(3) | any(3) << 2 | any(3) << 4 | any(3) << 6 | any(256) << 32);
                gs.register(reg::COLCLAMP, any(2));
                gs.register(reg::PABE, u64::from(any(8) == 0));
                gs.register(reg::FBA, u64::from(any(8) == 0));
                // One in a few with the alpha test, and with the destination's.
                let tests = if any(3) == 0 { 1 | any(8) << 1 | any(256) << 4 | any(4) << 12 } else { 0 };
                gs.register(reg::TEST, tests | u64::from(any(6) == 0) << 14 | any(2) << 15 | 1 << 16 | (1 + any(3)) << 17);
                gs.register(reg::FRAME, 4 << 16 | u64::from(frame) << 24 | if any(5) == 0 { 0xff_00ff << 32 } else { 0 });
                gs.register(reg::FOGCOL, any(1 << 24));
                // Shading, a texture, fog, blending and the kind of coordinates.
                gs.register(reg::PRIM, [0, 1, 3, 3, 3, 6, 6][any(7) as usize] | any(64) << 3 & !(1 << 7) | any(2) << 8);
                three(&mut gs, &mut any, off);
            }
            show(&mut gs, 0, frame, 256);
            let fine = gs.screen();
            gs.flush();
            if there && scale > 1 {
                let scale = scale as usize;
                assert_eq!(fine.width as usize, 256 * scale);
                let own = gs.frame().pixels;
                let other = (0..256 * 256).filter(|n| fine.pixels[(n / 256 * 256 * scale + n % 256) * scale] != own[*n]).count();
                assert_eq!(other, 0, "pixels of the finer picture, frame {frame:#x}, texture {texture:#x}");
            }
            let of = |base: usize, format: u32| -> Vec<u32> {
                (0..256 * 256).map(|n| draw::widened(gs.raw(format, base, 256, n % 256, n / 256), format)).collect()
            };
            Some(of(0, frame))
        };
        let (here, there) = (picture(false)?, picture(true)?);
        Some((here.iter().zip(&there).filter(|(a, b)| a != b).count(), here.len()))
    }

    #[test]
    fn the_graphics_processor_draws_what_the_host_does() {
        let mut worst = Vec::new();
        let frames = [0, PSMCT24, PSMCT16, PSMCT16S].into_iter().cycle();
        let scales = [1, 4, 1, 2, 4, 1, 8, 2];
        for ((frame, texture), scale) in frames.zip([0, PSMCT24, PSMCT16, PSMT8, PSMT4, PSMT8H, PSMT4HL, PSMT4HH]).zip(scales) {
            let Some((apart, of)) = apart(frame, texture, texture * 77 + 1, scale) else { return };
            worst.push((apart * 1000 / of, frame, texture, scale));
        }
        worst.sort_unstable();
        assert!(worst.last().is_some_and(|(apart, ..)| *apart < 10), "pixels in a thousand, frame, texture, scale: {worst:?}");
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
}
