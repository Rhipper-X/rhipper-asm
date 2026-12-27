//! The PlayStation's GPU: a megabyte of video memory, 1024 by 512 pixels of sixteen bits, and two
//! ports. `GP0` takes the drawing commands (fills, polygons, lines, rectangles, copies to, from
//! and within the video memory, and the drawing environment), `GP1` the display's (which part of
//! the video memory the television shows, and how). The commands are rendered here, in software,
//! as they arrive, or by the host's graphics processor to the same pixels ([`Gpu::accelerate`]);
//! the time each takes the console's GPU, by the pixels it touches, holds the status register's
//! ready bits down.

#[path = "gpu/renderer.rs"]
mod renderer;

use std::borrow::Cow;

use self::renderer::{Blocks, Primitive, Renderer};
use super::meters;
use crate::host::Frame;
use crate::meter;
use crate::raster::{self, Rect};

pub const VRAM_WIDTH: usize = 1024;
pub const VRAM_HEIGHT: usize = 512;

/// The offsets the GPU adds to a colour's channels before it drops their low bits, by the
/// pixel's place in a four by four tile.
const DITHER: [[i32; 4]; 4] = [[-4, 0, -3, 1], [2, -2, 3, -1], [-3, 1, -4, 0], [3, -1, 2, -2]];

/// The processor's cycles, in 128ths, a pixel of a primitive keeps the GPU busy for: as it is;
/// blended with what is behind it or checked against the mask, half as long again for the read of
/// the pixel behind; textured, by the texture's depth, for the read of the texel, which hides the
/// other. `gpu/bandwidth` on the console: a 320 by 240 rectangle takes 41280 cycles, 62200
/// blended, 82200 with a 4-bit texture, and a quad of a 15-bit one 216860. No program measures
/// the 8-bit depth: it is taken between the two.
const PIXEL: u64 = 68;
const BLENDED: u64 = 102;
const TEXEL: [u64; 4] = [136, 204, 360, 360];
/// A pixel of a fill, which writes a row sixteen at a time, and of a copy, read and written:
/// 6603 and 103890 cycles a 320 by 240 screen.
const FILL_PIXEL: u64 = 11;
const COPY_PIXEL: u64 = 174;
/// The processor's cycles, in sixteenths, the GPU takes to read a word of a copy to the processor
/// out of the video memory: 85630 for a 320 by 240 screen.
pub const READ_WORD: u64 = 36;
/// The processor's cycles, in sixteenths, the GPU takes to write a word of an image load into the
/// video memory: a sixteenth more than the bus takes to bring it, so the console asks for the next
/// block of the block mode later the larger the block (`dma/chopping`: ten cycles past a block's
/// words at one word a block, eleven at 16, twelve at 32, fifteen at 64 and eighteen at 128).
pub const LOAD_WORD: u64 = 18;

/// How many words each `GP0` command takes, its own word among them, by its first byte; the
/// copies and the polylines go on past theirs.
fn command_words(command: u8) -> usize {
    match command {
        0x02 => 3,
        0x20..=0x3f => {
            let vertices = if command & 0x08 != 0 { 4 } else { 3 };
            let per_vertex = 1 + usize::from(command & 0x04 != 0);
            let colours = if command & 0x10 != 0 { vertices - 1 } else { 0 };
            1 + vertices * per_vertex + colours
        }
        0x40..=0x5f => {
            if command & 0x10 != 0 {
                4
            } else {
                3
            }
        }
        0x60..=0x7f => 2 + usize::from(command & 0x04 != 0) + usize::from(command & 0x18 == 0),
        0x80..=0x9f => 4,
        0xa0..=0xdf => 3,
        _ => 1,
    }
}

/// A corner of a primitive: where, what colour, and which texel.
#[derive(Debug, Clone, Copy, Default)]
struct Vertex {
    x: i32,
    y: i32,
    rgb: [i32; 3],
    uv: [i32; 2],
}

/// How a primitive's pixels are made.
#[derive(Debug, Clone, Copy, Default)]
struct Shade {
    textured: bool,
    /// The texel's colour as it is, not multiplied by the primitive's.
    raw: bool,
    semi: bool,
    /// The colour varies over the primitive.
    shaded: bool,
    /// The GPU dithers the pixels while the drawing mode asks it to: a line's, a shaded
    /// polygon's and a polygon's whose texels the colour scales, never a rectangle's.
    dither: bool,
}

/// An attribute of a triangle's vertices as the GPU steps it over the pixels: 8.24 fixed point,
/// from the leftmost vertex's value and half a step, by slopes cut to twelve fraction bits. It
/// wraps where the hardware's does, past 255.
#[derive(Debug, Clone, Copy)]
struct Plane {
    origin: (i32, i32),
    at: u32,
    dx: u32,
    dy: u32,
}

impl Plane {
    /// The plane through `values` at the vertices `p`, whose doubled area is `denominator`, taken
    /// from the vertex `core`.
    fn new(p: [(i32, i32); 3], denominator: i64, core: usize, values: [i32; 3]) -> Self {
        let cross = |a: [i64; 3], b: [i64; 3]| (a[1] - a[0]) * (b[2] - b[1]) - (a[2] - a[1]) * (b[1] - b[0]);
        let (xs, ys, vs) = (p.map(|p| i64::from(p.0)), p.map(|p| i64::from(p.1)), values.map(i64::from));
        let slope = |numerator: i64| ((numerator * 4096 / denominator) as u32) << 12;
        Self { origin: p[core], at: ((values[core] as u32) << 24) + (1 << 23), dx: slope(cross(vs, ys)), dy: slope(cross(xs, vs)) }
    }

    /// The value at a pixel, whose top eight bits are the attribute's.
    fn raw(&self, x: i32, y: i32) -> u32 {
        let step = |slope: u32, by: i32| slope.wrapping_mul(by as u32);
        self.at.wrapping_add(step(self.dx, x - self.origin.0)).wrapping_add(step(self.dy, y - self.origin.1))
    }
}

/// Where a primitive's texels come from: the page and the depth of the drawing mode, through the
/// texture window.
#[derive(Debug, Clone, Copy)]
struct Texture {
    page: (usize, usize),
    depth: u32,
    /// The bits of each coordinate the window keeps, and those it sets.
    keep: [u32; 2],
    set: [u32; 2],
}

impl Texture {
    fn new(mode: u32, window: [u32; 4]) -> Self {
        Self {
            page: ((mode & 0xf) as usize * 64, ((mode >> 4) & 1) as usize * 256),
            depth: (mode >> 7) & 3,
            keep: [!(window[0] * 8), !(window[1] * 8)],
            set: [(window[2] & window[0]) * 8, (window[3] & window[1]) * 8],
        }
    }

    /// The texel at `uv`, for the two paletted depths through the palette cache.
    #[inline(always)]
    fn texel(&self, vram: &[u16; VRAM_WIDTH * VRAM_HEIGHT], palette: &[u16; 256], uv: [i32; 2]) -> u16 {
        let [u, v] = [0, 1].map(|n| ((uv[n] as u32 & self.keep[n]) | self.set[n]) as usize);
        let at = |x: usize| vram[((self.page.1 + v) & 0x1ff) * VRAM_WIDTH + ((self.page.0 + x) & 0x3ff)];
        match self.depth {
            0 => palette[usize::from((at(u / 4) >> ((u & 3) * 4)) & 0xf)],
            1 => palette[usize::from((at(u / 2) >> ((u & 1) * 8)) & 0xff)],
            _ => at(u),
        }
    }
}

/// A pixel of the video memory as a picture has it.
#[inline(always)]
fn wide(pixel: u16) -> u32 {
    let eight = |five: u32| five << 3 | five >> 2;
    let pixel = u32::from(pixel);
    eight(pixel & 0x1f) << 16 | eight(pixel >> 5 & 0x1f) << 8 | eight(pixel >> 10 & 0x1f)
}

/// What a pixel of a primitive stores, but for the mask bit the drawing sets: the texel or the
/// colour, modulated, dithered and blended with what is `behind` it; none for a clear texel.
#[inline(always)]
fn made<const TEXTURED: bool, const BEHIND: bool>(
    behind: u16,
    dither: i32,
    rgb: [i32; 3],
    texel: u16,
    shade: Shade,
    mode: u32,
) -> Option<u16> {
    let (mut colour, mut blend, mut mask) = ([0i32; 3], shade.semi, 0);
    if TEXTURED {
        if texel == 0 {
            return None;
        }
        mask = texel & 0x8000;
        blend = shade.semi && mask != 0;
        for (c, out) in colour.iter_mut().enumerate() {
            let five = i32::from((texel >> (5 * c)) & 0x1f);
            // The primitive's colour scales the texel's, 0x80 leaving it as it is.
            let eight = if shade.raw { five << 3 } else { (five * rgb[c]) >> 4 };
            *out = (eight + dither).clamp(0, 255) >> 3;
        }
    } else {
        for (c, out) in colour.iter_mut().enumerate() {
            *out = (rgb[c] + dither).clamp(0, 255) >> 3;
        }
    }
    if BEHIND && blend {
        for (c, out) in colour.iter_mut().enumerate() {
            let back = i32::from((behind >> (5 * c)) & 0x1f);
            *out = match (mode >> 5) & 3 {
                0 => (back + *out) / 2,
                1 => back + *out,
                2 => back - *out,
                _ => back + *out / 4,
            }
            .clamp(0, 31);
        }
    }
    Some((colour[0] | (colour[1] << 5) | (colour[2] << 10)) as u16 | mask)
}

/// A copy between the processor and the video memory in flight: the rectangle and the pixel the
/// next word goes to or comes from.
#[derive(Debug, Clone, Copy)]
struct Transfer {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    at: u32,
}

impl Transfer {
    fn new(xy: u32, wh: u32) -> Self {
        let size = |v: u32, mask: u32| ((v.wrapping_sub(1)) & mask) + 1;
        Self { x: xy & 0x3ff, y: (xy >> 16) & 0x1ff, width: size(wh & 0xffff, 0x3ff), height: size(wh >> 16, 0x1ff), at: 0 }
    }

    fn pixels(&self) -> u32 {
        self.width * self.height
    }

    /// The video memory index of the transfer's next pixel, which it moves past.
    fn next(&mut self) -> usize {
        let (dx, dy) = (self.at % self.width, self.at / self.width);
        self.at += 1;
        (((self.y + dy) & 0x1ff) as usize) * VRAM_WIDTH + ((self.x + dx) & 0x3ff) as usize
    }
}

/// The commands of the frame being drawn are printed ([`Gpu::trace_frame`]).
static FRAME_TRACE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub struct Gpu {
    pub vram: Vec<u16>,
    /// The drawing mode of `GP0(E1)`, as the status register's low bits hold it: the texture
    /// page, the blending, the texture's depth, dithering, drawing on the displayed lines.
    mode: u32,
    /// `GP1(09h)`: the texture disable bit of the drawing mode may be set. While it is not, a
    /// write of the mode clears that bit; turning it off leaves the bit as it was.
    texture_disable: bool,
    /// The texture window: the mask and the offset of each axis, in units of eight texels.
    window: [u32; 4],
    area: Rect,
    offset: (i32, i32),
    /// Draw with the mask bit set, and leave the pixels that have it alone.
    set_mask: bool,
    check_mask: bool,
    /// The display's side: off, where in the video memory it starts, its ranges and its mode.
    display_off: bool,
    display_start: (u32, u32),
    /// Where it started when [`Self::flipped`] was last asked.
    display_started: (u32, u32),
    horizontal: (u32, u32),
    vertical: (u32, u32),
    display_mode: u32,
    dma_direction: u32,
    interrupt: bool,
    /// The words of the command being received.
    fifo: Vec<u32>,
    load: Option<Transfer>,
    store: Option<Transfer>,
    /// A polyline in flight: its command, and the last vertex drawn to.
    polyline: Option<(u8, Vertex)>,
    read_latch: u32,
    /// The palette cache: the entries the last paletted primitive loaded, and from where and
    /// whether all 256 of them. A program that rewrites the palette's memory in between still
    /// draws with these until the place changes, an 8-bit texture needs more than a 4-bit one
    /// loaded, or `GP0(01h)` clears it.
    palette: [u16; 256],
    palette_from: Option<(u16, bool)>,
    /// The processor's cycles until the GPU has drawn the commands it took, and until the last of
    /// them that waits in its FIFO behind another starts: the ready bits 26 and 28 of `GPUSTAT`
    /// stay down until then. The commands' pixels are in the video memory as they arrive; only
    /// their time is the GPU's.
    busy: u64,
    queued: u64,
    /// The sixteenths of a cycle the image load's words written so far left over.
    written: u64,
    /// The pixels the command being drawn touched, which its time is counted by.
    drawn: u64,
    /// The host's graphics processor, where it draws: the video memory here is older than its own
    /// in places, which are brought up to date before they are read.
    host: Option<Box<Renderer>>,
    /// The pixels of the image load in flight that it was not given yet.
    loaded: Vec<u16>,
}

impl Default for Gpu {
    fn default() -> Self {
        Self::new()
    }
}

fn sext11(v: u32) -> i32 {
    ((v << 21) as i32) >> 21
}

fn rgb_of(word: u32) -> [i32; 3] {
    [(word & 0xff) as i32, ((word >> 8) & 0xff) as i32, ((word >> 16) & 0xff) as i32]
}

/// A 24-bit colour as the video memory's fifteen bits.
fn to15(rgb: [i32; 3]) -> u16 {
    ((rgb[0] >> 3) | ((rgb[1] >> 3) << 5) | ((rgb[2] >> 3) << 10)) as u16
}

impl Gpu {
    pub fn new() -> Self {
        Self {
            vram: vec![0; VRAM_WIDTH * VRAM_HEIGHT],
            mode: 0,
            texture_disable: false,
            window: [0; 4],
            area: Rect::new(0, 0, 0, 0),
            offset: (0, 0),
            set_mask: false,
            check_mask: false,
            display_off: true,
            display_start: (0, 0),
            display_started: (0, 0),
            horizontal: (0x200, 0xc00),
            vertical: (0x10, 0x100),
            display_mode: 0,
            dma_direction: 0,
            interrupt: false,
            fifo: Vec::new(),
            load: None,
            store: None,
            polyline: None,
            read_latch: 0,
            palette: [0; 256],
            palette_from: None,
            busy: 0,
            queued: 0,
            written: 0,
            drawn: 0,
            host: None,
            loaded: Vec::new(),
        }
    }

    /// Has the host's graphics processor draw from here on, and says which that is. With a `scale`
    /// of 2, 4, 6 or 8 the pictures have so many pixels for each of the console's across and down;
    /// what the console reads of its video memory stays its own.
    ///
    /// # Errors
    ///
    /// Why there is none that can: the software renderer goes on.
    pub fn accelerate(&mut self, scale: usize) -> Result<String, String> {
        self.fetch(None);
        let host = Renderer::new(&self.vram, scale)?;
        let name = host.name().to_string();
        self.host = Some(Box::new(host));
        Ok(name)
    }

    /// Brings the video memory here up to date with what the host's graphics processor drew, all
    /// of it or `blocks`.
    fn fetch(&mut self, blocks: Option<&Blocks>) {
        self.give_load();
        if let Some(host) = &mut self.host {
            match blocks {
                Some(blocks) => host.fetch(blocks, &mut self.vram),
                None => host.fetch_all(&mut self.vram),
            }
        }
    }

    /// The whole video memory, up to date.
    pub fn whole_memory(&mut self) -> &[u16] {
        self.fetch(None);
        &self.vram
    }

    /// Gives the host's graphics processor the pixels of the image load that came so far.
    fn give_load(&mut self) {
        if let (Some(host), Some(load), false) = (&mut self.host, &self.load, self.loaded.is_empty()) {
            let first = load.at as usize - self.loaded.len();
            let masks = Renderer::masks(self.set_mask, self.check_mask);
            host.load((load.x as i32, load.y as i32), (load.width as i32, load.height as i32), first, &self.loaded, masks);
        }
        self.loaded.clear();
    }

    /// Draws by `software` what the host's graphics processor does not, once what is in `needed`
    /// is here; `written` goes back to it.
    fn in_software(&mut self, needed: &Blocks, written: impl IntoIterator<Item = Rect>, software: impl FnOnce(&mut Self)) {
        let mut host = self.host.take();
        if let Some(host) = &mut host {
            host.fetch(needed, &mut self.vram);
        }
        software(self);
        if let Some(host) = &mut host {
            host.restore(written, &self.vram);
        }
        self.host = host;
    }

    /// Moves the GPU's work on by `cycles` of the processor's.
    pub fn advance(&mut self, cycles: u64) {
        meter::add(meters::DRAWING, self.busy.min(cycles));
        self.busy = self.busy.saturating_sub(cycles);
        self.queued = self.queued.saturating_sub(cycles);
    }

    /// Whether the display starts elsewhere than when this was last asked: the program shows
    /// another of its pictures.
    pub fn flipped(&mut self) -> bool {
        std::mem::replace(&mut self.display_started, self.display_start) != self.display_start
    }

    /// The cycles until the GPU has drawn all it took, when bit 26 rises unless a command still
    /// waits for its words.
    pub fn busy(&self) -> u64 {
        self.busy
    }

    /// The cycles until the last command in the FIFO starts and the FIFO is empty: when bit 28
    /// rises, and the DMA's next block or node may go.
    pub fn queued(&self) -> u64 {
        self.queued
    }

    /// Whether the next word written to `GP0` is pixels of an image load.
    pub fn loading(&self) -> bool {
        self.load.is_some()
    }

    /// `words` words of an image load taken, the first `from` cycles from now: the GPU writes them
    /// into the video memory one after the other from the first's arrival, or from the end of what
    /// it is still doing, and bit 26 stays down until it has. Their pixels are in the video memory
    /// as they arrive; only their time is the GPU's.
    pub fn write_load(&mut self, from: u64, words: u64) {
        if self.busy <= from {
            self.busy = from;
            self.written = 0;
        }
        self.written += words * LOAD_WORD;
        self.busy += self.written / 16;
        self.written %= 16;
    }

    /// The commands to come arrive `from` cycles from now: a GPU done before then starts them as
    /// they do.
    pub fn arrive(&mut self, from: u64) {
        self.busy = self.busy.max(from);
    }

    /// A command taken: it waits in the FIFO behind what the GPU is still drawing, then keeps it
    /// busy for `cycles`.
    fn take_on(&mut self, cycles: u64) {
        self.queued = self.busy;
        self.busy += cycles;
    }

    /// The processor's cycles, in 128ths, a pixel of a primitive takes.
    fn pixel_cost(&self, textured: bool, semi: bool) -> u64 {
        let read = if semi || self.check_mask { BLENDED } else { PIXEL };
        if textured { read.max(TEXEL[((self.mode >> 7) & 3) as usize]) } else { read }
    }

    /// The processor's cycles the command just drawn keeps the GPU busy for.
    fn cost(&self, command: u8, w: &[u32]) -> u64 {
        let per_pixel = match command {
            0x02 => {
                let width = (u64::from(w[2] & 0x3ff) + 0xf) & !0xf;
                return width * u64::from((w[2] >> 16) & 0x1ff) * FILL_PIXEL / 128;
            }
            0x80..=0x9f => return u64::from(Transfer::new(w[1], w[3]).pixels()) * COPY_PIXEL / 128,
            0x20..=0x7f => self.pixel_cost(matches!(command, 0x20..=0x3f | 0x60..=0x7f) && command & 0x04 != 0, command & 0x02 != 0),
            _ => return 0,
        };
        self.drawn * per_pixel / 128
    }

    /// Loads the palette at `clut` into the cache for a primitive about to be drawn, unless the
    /// cache already holds every entry the drawing mode's depth reads; a 15-bit texture leaves
    /// the cache as it is.
    fn load_palette(&mut self, clut: u16) {
        let depth = (self.mode >> 7) & 3;
        if depth >= 2 {
            return;
        }
        let eight = depth == 1;
        if let Some((from, all)) = self.palette_from
            && from == clut
            && (all || !eight)
        {
            return;
        }
        let (x, y) = (usize::from(clut & 0x3f) * 16, usize::from((clut >> 6) & 0x1ff));
        let entries = if eight { 256 } else { 16 };
        if self.host.is_some() {
            self.fetch(Some(&Blocks::of(renderer::wrapped(x as i32, y as i32, entries as i32, 1))));
            self.host.iter_mut().for_each(|host| host.palette = None);
        }
        for (i, entry) in self.palette.iter_mut().enumerate().take(entries) {
            *entry = self.vram[y * VRAM_WIDTH + ((x + i) & 0x3ff)];
        }
        self.palette_from = Some((clut, eight));
    }

    /// The bits of `bits` a write of the drawing mode takes: the texture disable bit only while
    /// `GP1(09h)` allows it, else the write clears it.
    fn page_bits(&self, bits: u32) -> u32 {
        if self.texture_disable { bits } else { bits & !0x800 }
    }

    /// Whether the GPU asked for its interrupt (`GP0(1F)`) since the last acknowledge.
    pub fn take_interrupt(&mut self) -> bool {
        std::mem::take(&mut self.interrupt)
    }

    /// The status register. `line` is the scanline the beam is on and `frame` the count of
    /// frames, which give the bit that tells the lines or the fields apart.
    pub fn status(&self, line: u32, frame: u64) -> u32 {
        let interlaced = self.display_mode & 0x24 == 0x24;
        let odd = if interlaced { frame & 1 == 1 } else { line & 1 == 1 };
        let in_blank = line >= 240;
        let mut status = self.mode & 0x7ff;
        status |= u32::from(self.set_mask) << 11;
        status |= u32::from(self.check_mask) << 12;
        // The field, which reads as set outside interlace.
        status |= u32::from(!interlaced || frame & 1 == 1) << 13;
        status |= (self.mode & 0x800) << 4;
        status |= (self.display_mode & 0x40) << 10;
        status |= (self.display_mode & 0x3f) << 17;
        status |= u32::from(self.display_off) << 23;
        status |= u32::from(self.interrupt) << 24;
        // Ready for a command: not drawing, and no command or image load waiting for its words.
        let command = self.fifo.first().map(|word| (word >> 24) as u8);
        let idle = self.busy == 0 && command.is_none() && self.polyline.is_none() && self.load.is_none();
        status |= u32::from(idle) << 26;
        status |= u32::from(self.store.is_some()) << 27;
        status |= u32::from(self.block_ready()) << 28;
        status |= self.dma_direction << 29;
        status |= u32::from(self.requests()) << 25;
        status |= u32::from(odd && !in_blank) << 31;
        status
    }

    /// Ready for a block by DMA: nothing waiting in the FIFO, and no polygon or line taking its
    /// vertices, which clear the bit from their first word on.
    fn block_ready(&self) -> bool {
        let command = self.fifo.first().map(|word| (word >> 24) as u8);
        let vertices = self.polyline.is_some() || matches!(command, Some(0x20..=0x5f));
        self.queued == 0 && !vertices
    }

    /// Whether the GPU asks the DMA for its words, bit 25 of the status register: always in the
    /// FIFO direction of `GP1(04h)`, as it is ready for a block in the direction to it, and as it
    /// has the video memory's words to give in the direction from it.
    pub fn requests(&self) -> bool {
        match self.dma_direction {
            1 => true,
            2 => self.block_ready(),
            3 => self.store.is_some(),
            _ => false,
        }
    }

    /// A word written to `GP1`.
    pub fn gp1(&mut self, word: u32) {
        match (word >> 24) & 0x3f {
            0x00 => {
                self.give_load();
                let (vram, mut host) = (std::mem::take(&mut self.vram), self.host.take());
                host.iter_mut().for_each(|host| host.palette = None);
                *self = Self { vram, host, ..Self::new() };
            }
            0x01 => {
                self.give_load();
                // The commands waiting are dropped; the one being drawn goes on.
                self.fifo.clear();
                self.load = None;
                self.store = None;
                self.polyline = None;
                self.queued = 0;
            }
            0x02 => self.interrupt = false,
            0x03 => self.display_off = word & 1 != 0,
            0x04 => self.dma_direction = word & 3,
            0x05 => self.display_start = (word & 0x3ff, (word >> 10) & 0x1ff),
            0x06 => self.horizontal = (word & 0xfff, (word >> 12) & 0xfff),
            0x07 => self.vertical = (word & 0x3ff, (word >> 10) & 0x3ff),
            0x08 => self.display_mode = word & 0xff,
            0x09 => self.texture_disable = word & 1 != 0,
            0x10..=0x1f => {
                self.read_latch = match word & 7 {
                    2 => self.window[0] | (self.window[1] << 5) | (self.window[2] << 10) | (self.window[3] << 15),
                    3 => (self.area.left as u32) | ((self.area.top as u32) << 10),
                    4 => ((self.area.right - 1) as u32 & 0x3ff) | (((self.area.bottom - 1) as u32 & 0x3ff) << 10),
                    5 => (self.offset.0 as u32 & 0x7ff) | ((self.offset.1 as u32 & 0x7ff) << 11),
                    // The GPU's version: the one of the later consoles.
                    7 => 2,
                    _ => self.read_latch,
                };
            }
            _ => {}
        }
    }

    /// A read of `GPUREAD`: the next word of a copy from the video memory, else the last answer.
    pub fn read(&mut self) -> u32 {
        let Some(mut transfer) = self.store else { return self.read_latch };
        if self.host.is_some() {
            let (x, y) = (transfer.x as i32, transfer.y as i32);
            self.fetch(Some(&Blocks::of(renderer::wrapped(x, y, transfer.width as i32, transfer.height as i32))));
        }
        let mut word = 0;
        for half in 0..2 {
            if transfer.at < transfer.pixels() {
                word |= u32::from(self.vram[transfer.next()]) << (16 * half);
            }
        }
        self.store = (transfer.at < transfer.pixels()).then_some(transfer);
        self.read_latch = word;
        word
    }

    /// A word written to `GP0`.
    pub fn gp0(&mut self, word: u32) {
        if let Some(mut transfer) = self.load {
            for half in 0..2 {
                if transfer.at < transfer.pixels() {
                    let at = transfer.next();
                    let pixel = (word >> (16 * half)) as u16;
                    if !(self.check_mask && self.vram[at] & 0x8000 != 0) {
                        self.vram[at] = pixel | (u16::from(self.set_mask) << 15);
                    }
                    if self.host.is_some() {
                        self.loaded.push(pixel);
                    }
                }
            }
            self.load = Some(transfer);
            if transfer.at >= transfer.pixels() {
                self.give_load();
                self.load = None;
            }
            return;
        }
        if let Some((command, last)) = self.polyline {
            if self.fifo.is_empty() && word & 0xf000_f000 == 0x5000_5000 {
                self.polyline = None;
                return;
            }
            self.fifo.push(word);
            let gouraud = command & 0x10 != 0;
            if self.fifo.len() == 1 + usize::from(gouraud) {
                let rgb = if gouraud { rgb_of(self.fifo[0]) } else { last.rgb };
                let next = self.vertex(*self.fifo.last().unwrap_or(&0), rgb, 0);
                self.fifo.clear();
                self.drawn = 0;
                self.draw_line(last, next, command & 0x02 != 0, gouraud);
                self.take_on(self.drawn * self.pixel_cost(false, command & 0x02 != 0) / 128);
                self.polyline = Some((command, next));
            }
            return;
        }
        self.fifo.push(word);
        let command = (self.fifo[0] >> 24) as u8;
        if self.fifo.len() == command_words(command) {
            let words = std::mem::take(&mut self.fifo);
            self.run(command, &words);
        }
    }

    fn vertex(&self, xy: u32, rgb: [i32; 3], uv: u32) -> Vertex {
        Vertex {
            x: sext11(xy) + self.offset.0,
            y: sext11(xy >> 16) + self.offset.1,
            rgb,
            uv: [(uv & 0xff) as i32, ((uv >> 8) & 0xff) as i32],
        }
    }

    /// Says whether the frames `RA_GPU_FRAME=<n>` names are being drawn: the commands of frame
    /// `n` and the one after it are printed, with no other tracing on.
    pub(super) fn trace_frame(frame: u64) {
        static FROM: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
        if let Some(from) = FROM.get_or_init(|| std::env::var("RA_GPU_FRAME").ok().and_then(|n| n.parse().ok())) {
            let on = frame >= *from && frame < from + 2;
            if on != FRAME_TRACE.swap(on, std::sync::atomic::Ordering::Relaxed) {
                eprintln!("gp0: frame {frame}, trace {}", if on { "on" } else { "off" });
            }
        }
    }

    fn run(&mut self, command: u8, w: &[u32]) {
        if FRAME_TRACE.load(std::sync::atomic::Ordering::Relaxed) || (crate::tracing() && std::env::var_os("RA_GPU_TRACE").is_some()) {
            let words: Vec<String> = w.iter().map(|word| format!("{word:08x}")).collect();
            eprintln!("gp0: {}", words.join(" "));
        }
        let started = crate::profile::start();
        let before = crate::profile::phase(4);
        self.drawn = 0;
        self.draw(command, w);
        if matches!(command, 0x20..=0x7f) {
            meter::add(meters::PRIMITIVES, 1);
            meter::add(meters::PIXELS, self.drawn);
        }
        self.take_on(self.cost(command, w));
        crate::profile::phase(before);
        crate::profile::end(crate::profile::Part::Draw, started);
    }

    fn draw(&mut self, command: u8, w: &[u32]) {
        match command {
            0x01 => self.palette_from = None,
            0x02 => self.fill(w[0], w[1], w[2]),
            0x1f => self.interrupt = true,
            0x20..=0x3f => self.polygon(command, w),
            0x40..=0x5f => {
                let gouraud = command & 0x10 != 0;
                let first = self.vertex(w[1], rgb_of(w[0]), 0);
                let second = if gouraud { self.vertex(w[3], rgb_of(w[2]), 0) } else { self.vertex(w[2], rgb_of(w[0]), 0) };
                self.draw_line(first, second, command & 0x02 != 0, gouraud);
                if command & 0x08 != 0 {
                    self.polyline = Some((command, second));
                }
            }
            0x60..=0x7f => self.rectangle(command, w),
            0x80..=0x9f => self.copy(w[1], w[2], w[3]),
            0xa0..=0xbf => self.load = Some(Transfer::new(w[1], w[2])),
            0xc0..=0xdf => self.store = Some(Transfer::new(w[1], w[2])),
            0xe1 => self.mode = (self.mode & !0x3fff) | (w[0] & self.page_bits(0x3fff)),
            0xe2 => self.window = [w[0] & 0x1f, (w[0] >> 5) & 0x1f, (w[0] >> 10) & 0x1f, (w[0] >> 15) & 0x1f],
            0xe3 => {
                self.area.left = (w[0] & 0x3ff) as i32;
                self.area.top = ((w[0] >> 10) & 0x1ff) as i32;
            }
            0xe4 => {
                self.area.right = (w[0] & 0x3ff) as i32 + 1;
                self.area.bottom = ((w[0] >> 10) & 0x1ff) as i32 + 1;
            }
            0xe5 => self.offset = (sext11(w[0]), sext11(w[0] >> 11)),
            0xe6 => {
                self.set_mask = w[0] & 1 != 0;
                self.check_mask = w[0] & 2 != 0;
            }
            _ => {}
        }
    }

    /// `GP0(02)`: a rectangle of one colour, whatever the drawing area and the mask say; its
    /// left edge and its width in steps of sixteen pixels.
    fn fill(&mut self, colour: u32, xy: u32, wh: u32) {
        let pixel = to15(rgb_of(colour));
        let (x, y) = ((xy & 0x3f0) as usize, ((xy >> 16) & 0x1ff) as usize);
        let (width, height) = ((((wh & 0x3ff) + 0xf) & !0xf) as usize, ((wh >> 16) & 0x1ff) as usize);
        if let Some(host) = &mut self.host {
            host.fill(rgb_of(colour), (x as i32, y as i32), (width as i32, height as i32));
            return;
        }
        for row in 0..height {
            for column in 0..width {
                self.vram[((y + row) & 0x1ff) * VRAM_WIDTH + ((x + column) & 0x3ff)] = pixel;
            }
        }
    }

    /// `GP0(80)`: a rectangle of the video memory copied to another place of it. The GPU reads a
    /// row into a buffer and writes it before it reads the next, so a copy one row down repeats
    /// its first row where the rows overlap, as the console's picture shows; a row wider than the
    /// buffer goes through it in pieces.
    fn copy(&mut self, from: u32, to: u32, wh: u32) {
        const BUFFER: u32 = 128;
        let (mut source, mut target) = (Transfer::new(from, wh), Transfer::new(to, wh));
        if let Some(host) = &mut self.host {
            let place = |of: &Transfer| (of.x as i32, of.y as i32);
            let size = (target.width as i32, target.height as i32);
            let masks = Renderer::masks(self.set_mask, self.check_mask);
            if let Err(needed) = host.copy(place(&source), place(&target), size, masks) {
                let (x, y) = place(&target);
                self.in_software(&needed, renderer::wrapped(x, y, size.0, size.1), |gpu| gpu.copy(from, to, wh));
            }
            return;
        }
        let mut buffer = [0u16; BUFFER as usize];
        while source.at < source.pixels() {
            let piece = &mut buffer[..(source.width - source.at % source.width).min(BUFFER) as usize];
            for pixel in piece.iter_mut() {
                *pixel = self.vram[source.next()];
            }
            for &pixel in piece.iter() {
                let at = target.next();
                if !(self.check_mask && self.vram[at] & 0x8000 != 0) {
                    self.vram[at] = pixel | (u16::from(self.set_mask) << 15);
                }
            }
        }
    }

    fn polygon(&mut self, command: u8, w: &[u32]) {
        let (gouraud, quad, textured) = (command & 0x10 != 0, command & 0x08 != 0, command & 0x04 != 0);
        let count = if quad { 4 } else { 3 };
        let mut vertices = [Vertex::default(); 4];
        let mut at = 0;
        let raw = textured && command & 0x01 != 0;
        // A raw texel is stored as it is, whatever the shading says.
        let dither = if textured { !raw } else { gouraud };
        let shade = Shade { textured, raw, semi: command & 0x02 != 0, shaded: gouraud, dither };
        let mut clut = 0;
        for (i, vertex) in vertices.iter_mut().enumerate().take(count) {
            let rgb = if i == 0 || gouraud {
                at += 1;
                rgb_of(w[at - 1])
            } else {
                rgb_of(w[0])
            };
            let xy = w[at];
            at += 1;
            let uv = if textured {
                at += 1;
                w[at - 1]
            } else {
                0
            };
            match i {
                0 => clut = (uv >> 16) as u16,
                // The second vertex's word carries the texture page: the drawing mode takes it.
                1 if textured => self.mode = (self.mode & !0x9ff) | ((uv >> 16) & self.page_bits(0x9ff)),
                _ => {}
            }
            *vertex = self.vertex(xy, rgb, uv);
        }
        if textured {
            self.load_palette(clut);
        }
        self.draw_triangle([vertices[0], vertices[1], vertices[2]], shade);
        if quad {
            self.draw_triangle([vertices[1], vertices[2], vertices[3]], shade);
        }
    }

    fn rectangle(&mut self, command: u8, w: &[u32]) {
        let textured = command & 0x04 != 0;
        let mut at = 2;
        let uv = if textured {
            at += 1;
            w[2]
        } else {
            0
        };
        let (width, height) = match (command >> 3) & 3 {
            0 => ((w[at] & 0x3ff) as i32, ((w[at] >> 16) & 0x1ff) as i32),
            1 => (1, 1),
            2 => (8, 8),
            _ => (16, 16),
        };
        let corner = self.vertex(w[1], rgb_of(w[0]), uv);
        let shade = Shade { textured, raw: textured && command & 0x01 != 0, semi: command & 0x02 != 0, shaded: false, dither: false };
        if textured {
            self.load_palette((uv >> 16) as u16);
        }
        // The flip bits of `GP0(E1)` turn a rectangle's texture, and no other primitive's: a
        // flipped axis counts its coordinate down, and across from the odd one of its pair.
        let (flip_x, flip_y) = (self.mode & 0x1000 != 0, self.mode & 0x2000 != 0);
        let (first_u, step_u) = if flip_x { (corner.uv[0] | 1, -1) } else { (corner.uv[0], 1) };
        let step_v = if flip_y { -1 } else { 1 };
        if self.host.is_some() {
            let origin = (corner.x, corner.y);
            let plane = |at: i32, dx: i32, dy: i32| {
                let [at, dx, dy] = [at, dx, dy].map(|v| (v as u32) << 24);
                Plane { origin, at, dx, dy }
            };
            let drawn = Rect::new(corner.x, corner.y, corner.x + width, corner.y + height).intersect(self.area);
            if drawn.is_empty() {
                return;
            }
            let ends = [(drawn.top, drawn.left, drawn.right), (drawn.bottom - 1, drawn.left, drawn.right)];
            let uv = [plane(first_u, step_u, 0), plane(corner.uv[1], 0, step_v)];
            let pixels = (drawn.right - drawn.left) as u64 * (drawn.bottom - drawn.top) as u64;
            if self.on_host(&ends, None, true, corner.rgb.map(|c| plane(c, 0, 0)), uv, shade, pixels, |gpu| gpu.rectangle(command, w)) {
                return;
            }
        }
        raster::rect(Rect::new(corner.x, corner.y, corner.x + width, corner.y + height), self.area, |x, y, u, v| {
            self.pixel(x, y, corner.rgb, [(first_u + step_u * u) & 0xff, (corner.uv[1] + step_v * v) & 0xff], shade);
        });
    }

    fn draw_triangle(&mut self, v: [Vertex; 3], shade: Shade) {
        // The GPU drops a primitive wider than the video memory or taller than it.
        let span = |f: fn(&Vertex) -> i32| v.iter().map(f).max().unwrap_or(0) - v.iter().map(f).min().unwrap_or(0);
        if span(|v| v.x) > 1023 || span(|v| v.y) > 511 {
            return;
        }
        let p = [(v[0].x, v[0].y), (v[1].x, v[1].y), (v[2].x, v[2].y)];
        // A triangle with no area draws nothing, whatever rows it spans.
        let denominator = i64::from(p[1].0 - p[0].0) * i64::from(p[2].1 - p[1].1) - i64::from(p[2].0 - p[1].0) * i64::from(p[1].1 - p[0].1);
        if denominator == 0 {
            return;
        }
        let core = raster::leftmost(p);
        let plane = |value: fn(&Vertex) -> i32| Plane::new(p, denominator, core, [value(&v[0]), value(&v[1]), value(&v[2])]);
        let rgb = [plane(|v| v.rgb[0]), plane(|v| v.rgb[1]), plane(|v| v.rgb[2])];
        let uv = [plane(|v| v.uv[0]), plane(|v| v.uv[1])];
        if self.host.is_some() {
            let mut rows = Vec::with_capacity(64);
            let mut pixels = 0;
            raster::rows(p, self.area, |y, from, to| {
                rows.push((y, from, to));
                pixels += (to - from) as u64;
            });
            let flat = v[0].rgb.map(|c| Plane { origin: p[core], at: (c as u32) << 24, dx: 0, dy: 0 });
            let rgb = if shade.shaded { rgb } else { flat };
            let corners = v.map(|corner| Vertex { rgb: if shade.shaded { corner.rgb } else { v[0].rgb }, ..corner });
            self.on_host(&rows, Some(corners), false, rgb, uv, shade, pixels, |gpu| gpu.draw_triangle(v, shade));
            return;
        }
        raster::rows(p, self.area, |y, from, to| self.row(y, from..to, &rgb, &uv, v[0].rgb, shade));
    }

    /// Has the host's graphics processor draw the `pixels` of a primitive that are in `rows`, or
    /// `software` do it where that is needed for its pixels to be the console's.
    #[allow(clippy::too_many_arguments)]
    fn on_host(
        &mut self,
        rows: &[(i32, i32, i32)],
        corners: Option<[Vertex; 3]>,
        whole: bool,
        rgb: [Plane; 3],
        uv: [Plane; 2],
        shade: Shade,
        pixels: u64,
        software: impl FnOnce(&mut Self),
    ) -> bool {
        let Some(host) = &mut self.host else { return false };
        let (mode, set_mask, check_mask, window) = (self.mode, self.set_mask, self.check_mask, self.window);
        let primitive = Primitive { rows, whole, rgb, uv, shade, mode, set_mask, check_mask, window, corners, area: self.area };
        match host.draw(&primitive, &self.palette) {
            Ok(()) => self.drawn += pixels,
            Err(needed) => {
                let bounds = primitive.bounds();
                self.in_software(&needed, [bounds], software);
            }
        }
        true
    }

    /// A row of a triangle: what [`Self::pixel`] stores for each of its pixels, with what stays
    /// the same over the row looked at once and the colour and the texel's place stepped.
    fn row(&mut self, y: i32, xs: std::ops::Range<i32>, rgb: &[Plane; 3], uv: &[Plane; 2], flat: [i32; 3], shade: Shade) {
        match (shade.textured, shade.shaded, shade.semi || self.check_mask) {
            (false, false, false) => self.row_of::<false, false, false>(y, xs, rgb, uv, flat, shade),
            (false, false, true) => self.row_of::<false, false, true>(y, xs, rgb, uv, flat, shade),
            (false, true, false) => self.row_of::<false, true, false>(y, xs, rgb, uv, flat, shade),
            (false, true, true) => self.row_of::<false, true, true>(y, xs, rgb, uv, flat, shade),
            (true, false, false) => self.row_of::<true, false, false>(y, xs, rgb, uv, flat, shade),
            (true, false, true) => self.row_of::<true, false, true>(y, xs, rgb, uv, flat, shade),
            (true, true, false) => self.row_of::<true, true, false>(y, xs, rgb, uv, flat, shade),
            (true, true, true) => self.row_of::<true, true, true>(y, xs, rgb, uv, flat, shade),
        }
    }

    /// [`Self::row`] for one kind of primitive: `TEXTURED`, its colour `SHADED`, and with a look
    /// at the pixel `BEHIND`, which only a blend or the mask's check needs.
    fn row_of<const TEXTURED: bool, const SHADED: bool, const BEHIND: bool>(
        &mut self,
        y: i32,
        xs: std::ops::Range<i32>,
        rgb: &[Plane; 3],
        uv: &[Plane; 2],
        flat: [i32; 3],
        shade: Shade,
    ) {
        self.drawn += xs.len() as u64;
        let dithers = if self.mode & 0x200 != 0 && shade.dither { DITHER[(y & 3) as usize] } else { [0; 4] };
        let source = Texture::new(self.mode, self.window);
        let (check_mask, set_mask, mode) = (self.check_mask, u16::from(self.set_mask) << 15, self.mode);
        let palette = &self.palette;
        let Ok(vram) = <&mut [u16; VRAM_WIDTH * VRAM_HEIGHT]>::try_from(self.vram.as_mut_slice()) else { return };
        let start = (y as usize & 0x1ff) * VRAM_WIDTH;
        let mut colours = rgb.map(|plane| plane.raw(xs.start, y));
        let mut texels = uv.map(|plane| plane.raw(xs.start, y));
        for x in xs {
            let colour = if SHADED { colours.map(|c| (c >> 24) as i32) } else { flat };
            let place = texels.map(|c| (c >> 24) as i32);
            if SHADED {
                for (c, plane) in colours.iter_mut().zip(rgb) {
                    *c = c.wrapping_add(plane.dx);
                }
            }
            if TEXTURED {
                for (c, plane) in texels.iter_mut().zip(uv) {
                    *c = c.wrapping_add(plane.dx);
                }
            }
            let at = start + (x as usize & 0x3ff);
            let behind = if BEHIND { vram[at] } else { 0 };
            if check_mask && behind & 0x8000 != 0 {
                continue;
            }
            let texel = if TEXTURED { source.texel(vram, palette, place) } else { 0 };
            if let Some(pixel) = made::<TEXTURED, BEHIND>(behind, dithers[(x & 3) as usize], colour, texel, shade, mode) {
                vram[at] = pixel | set_mask;
            }
        }
    }

    /// A line as the GPU steps it: from its left end, in 32.32 fixed point along both axes and
    /// in 20.12 along the colours, both ends drawn.
    fn draw_line(&mut self, a: Vertex, b: Vertex, semi: bool, gouraud: bool) {
        let (width, height) = ((a.x - b.x).abs(), (a.y - b.y).abs());
        if width > 1023 || height > 511 {
            return;
        }
        let steps = width.max(height);
        let (a, b) = if a.x >= b.x && steps > 0 { (b, a) } else { (a, b) };
        // A line dithers flat or shaded, as the console's picture shows.
        let shade = Shade { semi, shaded: gouraud, dither: true, ..Shade::default() };
        // Each axis's step rounds away from zero; a dot does not step.
        let step = |d: i32| {
            if steps == 0 {
                return 0;
            }
            let mut d = i64::from(d) << 32;
            if d < 0 {
                d -= i64::from(steps) - 1;
            } else if d > 0 {
                d += i64::from(steps) - 1;
            }
            d / i64::from(steps)
        };
        let (step_x, step_y) = (step(b.x - a.x), step(b.y - a.y));
        let step_rgb = [0, 1, 2].map(|c| if steps == 0 { 0 } else { ((b.rgb[c] - a.rgb[c]) << 12) / steps });
        let mut x = ((i64::from(a.x) << 32) | (1 << 31)) - 1024;
        let mut y = (i64::from(a.y) << 32) | (1 << 31);
        if step_y < 0 {
            y -= 1024;
        }
        let mut rgb = a.rgb.map(|c| (c << 12) | (1 << 11));
        let mut pixels = Vec::new();
        for _ in 0..=steps {
            let (px, py) = (((x >> 32) & 2047) as i32, ((y >> 32) & 2047) as i32);
            if self.area.holds(px, py) {
                pixels.push((px, py, if gouraud { rgb.map(|c| (c >> 12) & 0xff) } else { a.rgb }));
            }
            x += step_x;
            y += step_y;
            for (c, d) in rgb.iter_mut().zip(step_rgb) {
                *c = c.wrapping_add(d);
            }
        }
        if self.host.is_some() {
            let Some(&(first_x, first_y, _)) = pixels.first() else { return };
            // The colours go with the steps, one a pixel along the longer axis; where the line
            // starts is told from its first pixel that is drawn, for one that went round.
            let across = width >= height;
            let taken =
                (0..=steps).find(|n| if across { (a.x + n) & 2047 == first_x } else { (a.y + n * (b.y - a.y).signum()) & 2047 == first_y });
            let (taken, down) = (taken.unwrap_or(0), if b.y < a.y { -1 } else { 1 });
            let origin = if across { (first_x - taken, first_y) } else { (first_x, first_y - down * taken) };
            let planes = [0, 1, 2].map(|c| {
                if !gouraud {
                    return Plane { origin, at: (a.rgb[c] as u32) << 24, dx: 0, dy: 0 };
                }
                let (at, step) = ((((a.rgb[c] << 12) | (1 << 11)) as u32) << 12, (step_rgb[c] as u32) << 12);
                if across { Plane { origin, at, dx: step, dy: 0 } } else { Plane { origin, at, dx: 0, dy: step.wrapping_mul(down as u32) } }
            });
            let mut rows: Vec<(i32, i32, i32)> = Vec::new();
            for &(x, y, _) in &pixels {
                match rows.last_mut() {
                    Some(row) if row.0 == y => row.2 = x + 1,
                    _ => rows.push((y, x, x + 1)),
                }
            }
            let none = Plane { origin, at: 0, dx: 0, dy: 0 };
            self.on_host(&rows, None, false, planes, [none; 2], shade, pixels.len() as u64, |_| {});
            return;
        }
        for (x, y, rgb) in pixels {
            self.pixel(x, y, rgb, [0, 0], shade);
        }
    }

    /// One pixel of a primitive: the texel or the colour, modulated, dithered, blended with what
    /// the video memory holds, and stored under the mask.
    fn pixel(&mut self, x: i32, y: i32, rgb: [i32; 3], uv: [i32; 2], shade: Shade) {
        self.drawn += 1;
        let Ok(vram) = <&mut [u16; VRAM_WIDTH * VRAM_HEIGHT]>::try_from(self.vram.as_mut_slice()) else { return };
        let at = (y as usize & 0x1ff) * VRAM_WIDTH + (x as usize & 0x3ff);
        let behind = vram[at];
        if self.check_mask && behind & 0x8000 != 0 {
            return;
        }
        let dither = if self.mode & 0x200 != 0 && shade.dither { DITHER[(y & 3) as usize][(x & 3) as usize] } else { 0 };
        let pixel = if shade.textured {
            let texel = Texture::new(self.mode, self.window).texel(vram, &self.palette, uv);
            made::<true, true>(behind, dither, rgb, texel, shade, self.mode)
        } else {
            made::<false, true>(behind, dither, rgb, 0, shade, self.mode)
        };
        if let Some(pixel) = pixel {
            vram[at] = pixel | (u16::from(self.set_mask) << 15);
        }
    }

    /// The whole video memory as a picture, 1024 by 512: what a person looks at to see where a
    /// program keeps its textures and what it drew off the screen.
    pub fn video_memory(&mut self) -> Frame {
        self.fetch(None);
        let pixels = self.vram.iter().map(|&pixel| wide(pixel)).collect();
        Frame { width: VRAM_WIDTH as u32, height: VRAM_HEIGHT as u32, pixels }
    }

    /// The video clock's cycles in a dot of the display mode's width, the dot clock the first
    /// timer counts.
    pub fn dot_cycles(&self) -> u64 {
        if self.display_mode & 0x40 != 0 { 7 } else { [10, 8, 5, 4][(self.display_mode & 3) as usize] }
    }

    /// The size of the picture the display mode shows.
    pub fn resolution(&self) -> (u32, u32) {
        let width = if self.display_mode & 0x40 != 0 {
            368
        } else {
            match self.display_mode & 3 {
                0 => 256,
                1 => 320,
                2 => 512,
                _ => 640,
            }
        };
        let lines = self.vertical.1.saturating_sub(self.vertical.0);
        let lines = if lines == 0 || lines > 288 { 240 } else { lines };
        (width, if self.display_mode & 0x24 == 0x24 { lines * 2 } else { lines })
    }

    /// The picture the television shows: the part of the video memory the display starts at, in
    /// fifteen or twenty-four bits; black while the display is off. At 480 interlaced lines the
    /// video memory holds the two fields' lines by turns, so its rows in order are the fields woven.
    pub fn frame(&mut self) -> Cow<'_, Frame> {
        let (width, height) = self.resolution();
        let mut frame = Frame::new(width, height);
        if self.host.is_some() {
            meter::add(meters::THERE, 1);
        }
        if self.display_off {
            return Cow::Owned(frame);
        }
        // Three bytes to a pixel are nothing the GPU drew, and have no detail.
        if self.display_mode & 0x10 == 0 {
            self.give_load();
            let start = (usize::from(self.display_start.0 as u16), usize::from(self.display_start.1 as u16));
            let size = (width as usize, height as usize);
            if self.host.as_mut().is_some_and(|host| host.picture(start, size)) {
                return self.host.as_ref().and_then(|host| host.shown()).map_or(Cow::Owned(frame), Cow::Borrowed);
            }
        }
        if self.host.is_some() {
            let words = if self.display_mode & 0x10 != 0 { width * 3 / 2 + 1 } else { width };
            let (x, y) = (self.display_start.0 as i32, self.display_start.1 as i32);
            self.fetch(Some(&Blocks::of(renderer::wrapped(x, y, words as i32, height.min(VRAM_HEIGHT as u32) as i32))));
        }
        let (x0, y0) = (self.display_start.0 as usize, self.display_start.1 as usize);
        for y in 0..height as usize {
            let row = ((y0 + y) & 0x1ff) * VRAM_WIDTH;
            for x in 0..width as usize {
                frame.pixels[y * width as usize + x] = if self.display_mode & 0x10 != 0 {
                    // Three bytes to a pixel, laid over the sixteen-bit words.
                    let byte = |n: usize| {
                        let word = self.vram[row + ((x0 + n / 2) & 0x3ff)];
                        u32::from(if n & 1 == 0 { word & 0xff } else { word >> 8 })
                    };
                    byte(x * 3) << 16 | byte(x * 3 + 1) << 8 | byte(x * 3 + 2)
                } else {
                    wide(self.vram[row + ((x0 + x) & 0x3ff)])
                };
            }
        }
        Cow::Owned(frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A GPU with the display on at 320 by 240 and the whole of that as its drawing area.
    fn gpu() -> Gpu {
        let mut gpu = Gpu::new();
        for word in [0x0300_0000, 0x0800_0001, 0x0500_0000] {
            gpu.gp1(word);
        }
        gpu.gp0(0xe300_0000);
        gpu.gp0(0xe400_0000 | (239 << 10) | 319);
        gpu
    }

    fn at(gpu: &Gpu, x: usize, y: usize) -> u16 {
        gpu.vram[y * VRAM_WIDTH + x]
    }

    #[test]
    fn a_fill_ignores_the_drawing_area_and_rounds_to_sixteen() {
        let mut gpu = gpu();
        for word in [0x02ff_0000, 0x0004_0008, 0x0002_0011] {
            gpu.gp0(word);
        }
        // Blue, from x 0 (8 rounds down) for 32 pixels (17 rounds up), two rows from y 4.
        assert_eq!(at(&gpu, 0, 4), 0x7c00);
        assert_eq!(at(&gpu, 31, 5), 0x7c00);
        assert_eq!((at(&gpu, 32, 4), at(&gpu, 0, 6), at(&gpu, 0, 3)), (0, 0, 0));
    }

    /// Commands of every kind at random, to a GPU drawn in software and to one the host's graphics
    /// processor draws: every pixel, every word read back and the time taken are the same.
    #[test]
    fn the_graphics_processor_draws_the_same_pixels() {
        the_same_pixels(1);
    }

    /// Nor does the larger copy change any.
    #[test]
    fn a_scale_leaves_the_consoles_pixels_as_they_are() {
        the_same_pixels(2);
    }

    /// At four times the size: what has no edges but the pixels' own is each of its pixels as a
    /// block, a triangle's edge is finer, and a texture as large as the pixels is not blurred.
    #[test]
    fn a_scale_draws_finer_triangles_and_the_same_pixels_else() {
        let (mut soft, mut hard) = (gpu(), gpu());
        if let Err(why) = hard.accelerate(4) {
            eprintln!("not compared: {why}");
            return;
        }
        let mut both = |words: &[u32]| {
            for &word in words {
                soft.gp0(word);
                hard.gp0(word);
            }
            (soft.frame().into_owned(), hard.frame().into_owned())
        };
        let blocks = |small: &Frame, large: &Frame| {
            assert_eq!((large.width, large.height), (4 * small.width, 4 * small.height));
            (0..large.pixels.len()).all(|n| {
                let (x, y) = (n % large.width as usize, n / large.width as usize);
                large.pixels[n] == small.pixels[y / 4 * small.width as usize + x / 4]
            })
        };
        // An image of 16 by 16 beside the picture, a fill, and the image as a rectangle, flipped
        // and not, in a triangle pair, and copied; a line.
        let mut image = vec![0xe300_0000, 0xe400_0000 | 1023 | 511 << 10, 0xa000_0000, 640, 16 | 16 << 16];
        image.extend((0..128u32).map(|n| (n * 0x0123_0457) | 0x0421_0421));
        both(&image);
        both(&[0x0220_4060, 0, 64 | 32 << 16]);
        both(&[0xe100_0000 | 0x10a, 0x6500_0000, 8 | 8 << 16, 0, 16 | 16 << 16]);
        both(&[0xe100_0000 | 0x310a, 0x6500_0000, 40 | 8 << 16, 15, 16 | 16 << 16]);
        both(&[0x8000_0000, 640, 72 | 8 << 16, 16 | 16 << 16]);
        let (small, large) = both(&[0x4080_ff20, 100 | 10 << 16, 140 | 33 << 16]);
        assert!(blocks(&small, &large));
        let page = 0x10a << 16;
        let quad = [0x2d00_0000, 8 | 40 << 16, 0, 24 | 40 << 16, page | 16, 8 | 56 << 16, 16 << 8, 24 | 56 << 16, 16 << 8 | 16];
        let (small, large) = both(&quad);
        assert!(blocks(&small, &large), "a quad as large as its texture");
        let (small, large) = both(&[0x2000_00ff, 100 | 100 << 16, 140 | 100 << 16, 100 | 130 << 16]);
        let red = |frame: &Frame| frame.pixels.iter().filter(|pixel| **pixel == 0x00ff_0000).count();
        // Half of 40 by 30, and of 160 by 120, with the pixels its edge goes through.
        assert!((600..640).contains(&red(&small)) && (9600..9760).contains(&red(&large)), "{} and {}", red(&small), red(&large));
        assert!(!blocks(&small, &large));
    }

    fn the_same_pixels(scale: usize) {
        let (mut soft, mut hard) = (gpu(), gpu());
        if let Err(why) = hard.accelerate(scale) {
            eprintln!("not compared: {why}");
            return;
        }
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut random = move |below: u32| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 20) as u32 % below
        };
        for round in 0..400 {
            let mut words: Vec<u32> = Vec::new();
            for _ in 0..12 {
                // Small places and sizes more often than not, so that things meet.
                let mut place = || if random(4) == 0 { random(1 << 11) | random(1 << 11) << 16 } else { random(400) | random(300) << 16 };
                let places: [u32; 4] = std::array::from_fn(|_| place());
                let corner =
                    |n: usize| (places[0] & 0x3ff) + (places[n] & 0x3f) | ((places[0] >> 16 & 0x1ff) + (places[n] >> 16 & 0x3f)) << 16;
                let colour = random(1 << 24);
                match random(14) {
                    0 => words.push(0xe100_0000 | random(1 << 14)),
                    1 => words.push(0xe200_0000 | if random(2) == 0 { 0 } else { random(1 << 20) }),
                    2 => words.extend([
                        0xe300_0000 | random(200) | random(100) << 10,
                        0xe400_0000 | 200 + random(824) | (100 + random(412)) << 10,
                    ]),
                    3 => words.push(0xe500_0000 | if random(2) == 0 { 0 } else { random(1 << 22) }),
                    4 => words.push(0xe600_0000 | random(4)),
                    5 => words.extend([0x0200_0000 | colour, places[0], random(200) | random(100) << 16]),
                    6 => words.extend([0x8000_0000, places[0], places[1], 1 + random(150) | (1 + random(60)) << 16]),
                    7 => {
                        let (width, height) = (1 + random(70), 1 + random(20));
                        words.extend([0xa000_0000, places[0], width | height << 16]);
                        words.extend(
                            (0..(width * height).div_ceil(2))
                                .map(|_| random(u32::MAX) & if random(3) == 0 { 0xffff_0000 } else { u32::MAX }),
                        );
                    }
                    8 | 9 => {
                        let command = 0x20 + random(0x20);
                        let count = if command & 8 != 0 { 4 } else { 3 };
                        for n in 0..count {
                            if n == 0 {
                                words.push(command << 24 | colour);
                            } else if command & 0x10 != 0 {
                                words.push(random(1 << 24));
                            }
                            words.push(if random(8) == 0 || n == 0 { places[n] } else { corner(n) });
                            if command & 4 != 0 {
                                words.push(random(1 << 16) | (if n == 0 { random(1 << 15) } else { random(1 << 9) }) << 16);
                            }
                        }
                    }
                    10 | 11 => {
                        let command = 0x60 + random(0x20);
                        words.extend([command << 24 | colour, places[0]]);
                        if command & 4 != 0 {
                            words.push(random(1 << 16) | random(1 << 15) << 16);
                        }
                        if command & 0x18 == 0 {
                            words.push(random(120) | random(80) << 16);
                        }
                    }
                    12 => {
                        let command = 0x40 + (random(0x20) & 0x12);
                        words.extend([command << 24 | colour, places[0]]);
                        if command & 0x10 != 0 {
                            words.push(random(1 << 24));
                        }
                        words.push(places[1]);
                    }
                    _ => words.extend([0x4800_0000 | colour, places[0], places[1], places[2], 0x5555_5555]),
                }
            }
            // A picture is looked at in the middle of whatever is going on.
            let look = random(words.len() as u32) as usize;
            for (n, &word) in words.iter().enumerate() {
                soft.gp0(word);
                hard.gp0(word);
                if n == look && round % 4 == 0 {
                    let (soft, hard) = (soft.frame(), hard.frame());
                    assert!(scale > 1 || soft.pixels == hard.pixels, "the picture of round {round}");
                }
            }
            assert_eq!((soft.busy, soft.queued), (hard.busy, hard.queued), "the time of round {round}");
            if round % 8 == 3 {
                let (from, size) = (random(1 << 10) | random(1 << 9) << 16, 1 + random(64) | (1 + random(16)) << 16);
                for word in [0xc000_0000, from, size] {
                    soft.gp0(word);
                    hard.gp0(word);
                }
                while soft.store.is_some() {
                    assert_eq!(soft.read(), hard.read(), "what round {round} reads back");
                }
            }
            if round % 50 == 49 {
                for word in [if round % 100 == 99 { 0 } else { 0x0100_0000 }, 0x0300_0000, 0x0800_0000 | random(0x40)] {
                    soft.gp1(word);
                    hard.gp1(word);
                }
            }
            if round % 5 == 4 {
                let differ = |soft: &[u16], hard: &[u16]| soft.iter().zip(hard).position(|(a, b)| a != b);
                let at = differ(&soft.vram, hard.whole_memory());
                assert_eq!(at.map(|at| (at % VRAM_WIDTH, at / VRAM_WIDTH, soft.vram[at], hard.vram[at])), None, "after round {round}");
            }
        }
    }

    #[test]
    fn a_flat_triangle_fills_inside_the_drawing_area_with_the_offset() {
        let mut gpu = gpu();
        gpu.gp0(0xe500_0000 | (10 << 11) | 20);
        for word in [0x2000_00ff, 0x0000_0000, 0x0000_0008, 0x0008_0000] {
            gpu.gp0(word);
        }
        assert_eq!(at(&gpu, 20, 10), 0x001f, "the first vertex, moved by the offset");
        assert_eq!(at(&gpu, 26, 10), 0x001f);
        assert_eq!(at(&gpu, 28, 10), 0, "the right end is outside");
        assert_eq!(at(&gpu, 20, 18), 0, "the bottom end is outside");
        assert_eq!(at(&gpu, 19, 10), 0);
    }

    #[test]
    fn a_shaded_triangle_varies_between_its_corners() {
        let mut gpu = gpu();
        for word in [0x3000_00ff, 0x0000_0000, 0x0000_ff00, 0x0000_0040, 0x00ff_0000, 0x0040_0000] {
            gpu.gp0(word);
        }
        assert_eq!(at(&gpu, 0, 0), 0x001f, "red at the first corner");
        let middle = at(&gpu, 32, 0);
        // 255.5 less 32 steps of 255/64 is 128: the GPU starts half a step up.
        assert_eq!((middle & 0x1f, (middle >> 5) & 0x1f), (16, 16), "half red, half green along the top");
        assert_ne!(at(&gpu, 63, 0), 0, "the top row reaches the right vertex's column less one");
        assert_eq!(at(&gpu, 64, 0), 0);
    }

    /// A triangle's rows store what its pixels one at a time do, whatever the kind of primitive,
    /// the mode, the texture window and the mask.
    #[test]
    fn a_triangles_rows_are_its_pixels() {
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 16) as u32
        };
        let mut filled = Gpu::new();
        filled.vram.iter_mut().for_each(|word| *word = if next() & 3 == 0 { 0 } else { next() as u16 });
        filled.palette.iter_mut().for_each(|word| *word = if next() & 7 == 0 { 0 } else { next() as u16 });
        let (mut rows, mut pixels) = (Gpu::new(), Gpu::new());
        let mut stored = 0;
        for _ in 0..600 {
            let mode = next() & 0x7ff;
            let window = [next() & 0x1f, next() & 0x1f, next() & 0x1f, next() & 0x1f].map(|w| if next() & 1 == 0 { 0 } else { w });
            let (set_mask, check_mask) = (next() & 1 != 0, next() & 1 != 0);
            for gpu in [&mut rows, &mut pixels] {
                gpu.vram.copy_from_slice(&filled.vram);
                gpu.palette = filled.palette;
                (gpu.mode, gpu.window, gpu.set_mask, gpu.check_mask) = (mode, window, set_mask, check_mask);
                (gpu.area, gpu.drawn) = (Rect::new(16, 8, 300, 200), 0);
            }
            let v = [0; 3].map(|_| Vertex {
                x: (next() % 340) as i32 - 10,
                y: (next() % 240) as i32 - 10,
                rgb: [next(), next(), next()].map(|c| (c & 0xff) as i32),
                uv: [next(), next()].map(|c| (c & 0xff) as i32),
            });
            let [textured, raw, semi, shaded, dither] = [0; 5].map(|_| next() & 1 != 0);
            let shade = Shade { textured, raw, semi, shaded, dither };
            let p = v.map(|v| (v.x, v.y));
            let denominator =
                i64::from(p[1].0 - p[0].0) * i64::from(p[2].1 - p[1].1) - i64::from(p[2].0 - p[1].0) * i64::from(p[1].1 - p[0].1);
            if denominator == 0 {
                continue;
            }
            rows.draw_triangle(v, shade);
            let plane = |values: [i32; 3]| Plane::new(p, denominator, raster::leftmost(p), values);
            let rgb = [0, 1, 2].map(|c| plane(v.map(|v| v.rgb[c])));
            let uv = [0, 1].map(|c| plane(v.map(|v| v.uv[c])));
            raster::scanlines(p, pixels.area, |x, y| {
                let top = |plane: Plane| (plane.raw(x, y) >> 24) as i32;
                pixels.pixel(x, y, if shaded { rgb.map(top) } else { v[0].rgb }, uv.map(top), shade);
            });
            assert_eq!(rows.drawn, pixels.drawn);
            assert!(rows.vram == pixels.vram, "{shade:?}, mode {mode:#x}, window {window:?}, masks {set_mask} {check_mask}, {v:?}");
            stored += rows.drawn;
        }
        assert!(stored > 100_000, "the triangles have pixels: {stored}");
    }

    #[test]
    fn a_rectangle_is_never_dithered_and_a_flat_line_is() {
        let mut gpu = gpu();
        gpu.gp0(0xe100_0200);
        // A 15-bit texel of 16 in each channel at page (64, 0), scaled by 0x81: 16 * 129 >> 4 is
        // 129, which a dither of -4 would take down a step.
        for word in [0xa000_0000, 0x0000_0040, 0x0001_0001, 0x0000_4210] {
            gpu.gp0(word);
        }
        // Page (64, 0) at fifteen bits, dithered: a paletted depth would read palette entry 0.
        gpu.gp0(0xe100_0301);
        for word in [0x6481_8181, 0x0000_0000, 0x0000_0000, 0x0001_0001] {
            gpu.gp0(word);
        }
        assert_eq!(at(&gpu, 0, 0), 0x4210);
        gpu.gp0(0xe100_0200);
        for word in [0x4081_8181, 0x0000_0000, 0x0000_0001] {
            gpu.gp0(word);
        }
        assert_eq!(at(&gpu, 0, 0) & 0x1f, 15, "129 less 4 is 125, a step down");
    }

    #[test]
    fn a_line_steps_from_its_left_end() {
        let mut gpu = gpu();
        // From (4, 0) back to (0, 1): drawn from (0, 1), the half row falls at x 2.
        for word in [0x40ff_ffff, 0x0000_0004, 0x0001_0000] {
            gpu.gp0(word);
        }
        let row = |gpu: &Gpu, y: usize| (0..5).filter(|&x| at(gpu, x, y) != 0).collect::<Vec<_>>();
        assert_eq!((row(&gpu, 0), row(&gpu, 1)), (vec![2, 3, 4], vec![0, 1]));
    }

    #[test]
    fn a_copy_to_the_video_memory_then_back_gives_the_words() {
        let mut gpu = gpu();
        for word in [0xa000_0000, 0x0010_0020, 0x0002_0002, 0x2222_1111, 0x4444_3333] {
            gpu.gp0(word);
        }
        assert_eq!((at(&gpu, 32, 16), at(&gpu, 33, 16), at(&gpu, 32, 17), at(&gpu, 33, 17)), (0x1111, 0x2222, 0x3333, 0x4444));
        assert_eq!(gpu.status(0, 0) & (1 << 27), 0);
        for word in [0xc000_0000, 0x0010_0020, 0x0002_0002] {
            gpu.gp0(word);
        }
        assert_ne!(gpu.status(0, 0) & (1 << 27), 0, "ready to send");
        assert_eq!((gpu.read(), gpu.read()), (0x2222_1111, 0x4444_3333));
        assert_eq!(gpu.status(0, 0) & (1 << 27), 0);
    }

    #[test]
    fn an_image_load_is_not_ready_for_a_command_until_its_last_word() {
        let mut gpu = gpu();
        let bits = |gpu: &Gpu| ((gpu.status(0, 0) >> 26) & 1, (gpu.status(0, 0) >> 28) & 1);
        assert_eq!(bits(&gpu), (1, 1));
        for word in [0xa000_0000, 0x0010_0020, 0x0002_0002, 0x2222_1111] {
            gpu.gp0(word);
        }
        assert_eq!(bits(&gpu), (0, 1), "a word to come, which the DMA may still bring");
        gpu.gp0(0x4444_3333);
        assert_eq!(bits(&gpu), (1, 1));
    }

    #[test]
    fn a_rectangle_keeps_the_gpu_busy_by_its_pixels_and_the_next_command_waits() {
        let mut gpu = gpu();
        let bits = |gpu: &Gpu| ((gpu.status(0, 0) >> 26) & 1, (gpu.status(0, 0) >> 28) & 1);
        // 16 by 16 pixels at 68/128 of a cycle each.
        for word in [0x6000_00ff, 0x0000_0000, 0x0010_0010] {
            gpu.gp0(word);
        }
        assert_eq!(bits(&gpu), (0, 1), "drawing, its FIFO empty");
        assert_eq!(gpu.busy(), 136);
        gpu.gp0(0xe600_0000);
        assert_eq!(bits(&gpu), (0, 0), "a command waits behind the drawing");
        gpu.advance(135);
        assert_eq!(bits(&gpu), (0, 0));
        gpu.advance(1);
        assert_eq!(bits(&gpu), (1, 1));
        // Blended, half as long again; a polygon's first word clears bit 28 at once.
        for word in [0x6200_00ff, 0x0000_0000, 0x0010_0010] {
            gpu.gp0(word);
        }
        assert_eq!(gpu.busy(), 204);
        gpu.advance(204);
        gpu.gp0(0x2000_00ff);
        assert_eq!(bits(&gpu), (0, 0));
    }

    #[test]
    fn an_image_load_keeps_the_gpu_busy_past_a_fast_transfer() {
        let mut gpu = gpu();
        let ready = |gpu: &Gpu| (gpu.status(0, 0) >> 26) & 1;
        for word in [0xa000_0000, 0x0000_0000, 0x0010_0010] {
            gpu.gp0(word);
        }
        assert!(gpu.loading());
        for _ in 0..128 {
            gpu.gp0(0x1234_5678);
        }
        assert!(!gpu.loading());
        // 128 words come over the bus from now on in 136 cycles, the GPU writes them in 144.
        gpu.write_load(0, 128);
        gpu.advance(136);
        assert_eq!(ready(&gpu), 0, "still writing as the last word arrives");
        gpu.advance(8);
        assert_eq!(ready(&gpu), 1);
        // Words that come slower than the GPU writes them leave it a word's time behind.
        gpu.write_load(10, 1);
        assert_eq!(gpu.busy(), 11);
        gpu.write_load(20, 1);
        assert_eq!(gpu.busy(), 21);
    }

    #[test]
    fn a_copy_one_row_down_repeats_its_first_row() {
        let mut gpu = gpu();
        for word in [0xa000_0000, 0x0000_0010, 0x0002_0002, 0x0002_0001, 0x0004_0003] {
            gpu.gp0(word);
        }
        for word in [0x8000_0000, 0x0000_0010, 0x0001_0010, 0x0002_0002] {
            gpu.gp0(word);
        }
        assert_eq!((at(&gpu, 16, 1), at(&gpu, 17, 1)), (1, 2));
        assert_eq!((at(&gpu, 16, 2), at(&gpu, 17, 2)), (1, 2), "the second row read what the first wrote");
    }

    #[test]
    fn a_flipped_rectangle_counts_its_texture_down_from_the_odd_texel() {
        let mut gpu = gpu();
        // A 15-bit texture at page (64, 0): the texels 1, 2, 3, 4.
        for word in [0xa000_0000, 0x0000_0040, 0x0001_0004, 0x0002_0001, 0x0004_0003] {
            gpu.gp0(word);
        }
        gpu.gp0(0xe100_1101);
        for word in [0x6500_0000, 0x0008_0000, 0x0000_0002, 0x0001_0004] {
            gpu.gp0(word);
        }
        assert_eq!((at(&gpu, 0, 8), at(&gpu, 1, 8), at(&gpu, 2, 8), at(&gpu, 3, 8)), (4, 3, 2, 1));
    }

    #[test]
    fn a_textured_rectangle_reads_its_palette_and_skips_the_clear_texels() {
        let mut gpu = gpu();
        // A 4-bit texture at page (64, 0): the texels 1, 0, 2, 1 in one word; its palette at
        // (0, 480): index 1 is red with the mask bit, index 2 green.
        for word in [0xa000_0000, 0x0000_0040, 0x0001_0001, 0x0000_1201] {
            gpu.gp0(word);
        }
        for word in [0xa000_0000, 0x01e0_0000, 0x0001_0003, 0x801f_0000, 0x0000_03e0] {
            gpu.gp0(word);
        }
        gpu.gp0(0xe100_0001);
        let clut = (480 << 6) as u32;
        for word in [0x6580_8080, 0x0005_0005, clut << 16, 0x0001_0004] {
            gpu.gp0(word);
        }
        assert_eq!(at(&gpu, 5, 5), 0x801f);
        assert_eq!(at(&gpu, 6, 5), 0, "texel 0 is clear");
        assert_eq!(at(&gpu, 7, 5), 0x03e0);
        assert_eq!(at(&gpu, 8, 5), 0x801f);
        // Index 1 turns blue in the video memory: the cached palette still draws it red, until
        // `GP0(01h)` clears the cache.
        for word in [0xa000_0000, 0x01e0_0000, 0x0001_0002, 0x7c00_0000] {
            gpu.gp0(word);
        }
        for word in [0x6580_8080, 0x0006_0005, clut << 16, 0x0001_0004] {
            gpu.gp0(word);
        }
        assert_eq!(at(&gpu, 5, 6), 0x801f, "the cached palette");
        gpu.gp0(0x0100_0000);
        for word in [0x6580_8080, 0x0007_0005, clut << 16, 0x0001_0004] {
            gpu.gp0(word);
        }
        assert_eq!(at(&gpu, 5, 7), 0x7c00, "the palette loaded again");
    }

    #[test]
    fn half_transparency_averages_with_what_is_behind() {
        let mut gpu = gpu();
        for word in [0x0200_00ff, 0x0000_0000, 0x0010_0010] {
            gpu.gp0(word);
        }
        for word in [0x62ff_0000, 0x0000_0000, 0x0001_0001] {
            gpu.gp0(word);
        }
        assert_eq!(at(&gpu, 0, 0), (15 << 10) | 15, "half blue over half red");
        assert_eq!(at(&gpu, 1, 0), 0x001f);
    }

    #[test]
    fn a_polyline_runs_to_its_terminator() {
        let mut gpu = gpu();
        for word in [0x4800_ff00, 0x0000_0000, 0x0000_0003, 0x0003_0003, 0x5555_5555] {
            gpu.gp0(word);
        }
        assert_eq!((at(&gpu, 0, 0), at(&gpu, 3, 0), at(&gpu, 3, 3)), (0x03e0, 0x03e0, 0x03e0));
        // The next word is a command again.
        gpu.gp0(0xe100_0000);
        assert!(gpu.fifo.is_empty());
    }

    #[test]
    fn the_texture_disable_bit_is_written_only_while_allowed() {
        let mut gpu = gpu();
        let bit = |gpu: &Gpu| gpu.status(0, 0) & 0x87ff;
        gpu.gp0(0xe100_0fff);
        assert_eq!(bit(&gpu), 0x07ff, "not allowed: the write clears it");
        gpu.gp1(0x0900_0001);
        gpu.gp0(0xe100_0fff);
        assert_eq!(bit(&gpu), 0x87ff);
        gpu.gp1(0x0900_0000);
        assert_eq!(bit(&gpu), 0x87ff, "turning it off keeps the bit");
        gpu.gp0(0xe100_0000);
        assert_eq!(bit(&gpu), 0);
        // A textured polygon's page sets it the same way, and leaves the dithering and the
        // drawing on the displayed lines alone.
        let poly = |gpu: &mut Gpu, page: u32| {
            for word in [0x2c80_8080, 0, 0, 0x0020_0000, (page << 16) | 0xff00, 0x0000_0020, 0xff, 0x0020_0020, 0xffff] {
                gpu.gp0(word);
            }
        };
        poly(&mut gpu, 0xffff);
        assert_eq!(bit(&gpu), 0x01ff);
        gpu.gp1(0x0900_0001);
        poly(&mut gpu, 0xffff);
        assert_eq!(bit(&gpu), 0x81ff);
        gpu.gp0(0xe100_0fff);
        poly(&mut gpu, 0);
        assert_eq!(bit(&gpu), 0x0600);
    }

    #[test]
    fn the_frame_is_the_displayed_part_and_black_while_off() {
        let mut gpu = gpu();
        for word in [0x02ff_ffff, 0x0000_0000, 0x0001_0010] {
            gpu.gp0(word);
        }
        let frame = gpu.frame();
        assert_eq!((frame.width, frame.height), (320, 240));
        assert_eq!((frame.pixels[0], frame.pixels[16], frame.pixels[320]), (0x00ff_ffff, 0, 0));
        gpu.gp1(0x0300_0001);
        assert_eq!(gpu.frame().pixels[0], 0);
    }

    #[test]
    fn a_24_bit_frame_takes_three_bytes_a_pixel_from_the_display_start() {
        let mut gpu = gpu();
        // Two pixels at halfword 16 of row 0: (12, 34, 56) and (78, 9a, bc), red first, as the
        // halfwords 3412, 7856 and bc9a hold them.
        for word in [0xa000_0000, 0x0000_0010, 0x0001_0004, 0x7856_3412, 0x0000_bc9a] {
            gpu.gp0(word);
        }
        gpu.gp1(0x0500_0010);
        gpu.gp1(0x0800_0011);
        let frame = gpu.frame();
        assert_eq!((frame.width, frame.height), (320, 240));
        assert_eq!((frame.pixels[0], frame.pixels[1], frame.pixels[2]), (0x0012_3456, 0x0078_9abc, 0));
        // No channel is a five-bit one widened, whose low three bits repeat its high three.
        let widened = |c: u32| (c & 7) == (c >> 5);
        for pixel in [frame.pixels[0], frame.pixels[1]] {
            assert!([16u32, 8, 0].into_iter().all(|shift| !widened((pixel >> shift) & 0xff)), "{pixel:06x}");
        }
        // The same memory at fifteen bits: the halfword 3412 is red 18, green 0 and blue 13.
        gpu.gp1(0x0800_0001);
        assert_eq!(gpu.frame().pixels[0], 0x0094_006b);
    }

    #[test]
    fn an_interlaced_frame_weaves_its_two_fields() {
        let mut gpu = gpu();
        // The even field red, the odd one blue on its first line and green on its last.
        for (rgb, y) in [(0xff, 0), (0xff_0000, 1), (0xff00, 479)] {
            for word in [0x0200_0000 | rgb, y << 16, 0x0001_0010] {
                gpu.gp0(word);
            }
        }
        gpu.gp1(0x0800_0025);
        let frame = gpu.frame();
        assert_eq!((frame.width, frame.height), (320, 480));
        assert_eq!((frame.pixels[0], frame.pixels[320], frame.pixels[479 * 320]), (0x00ff_0000, 0x0000_00ff, 0x0000_ff00));
        assert_eq!(frame.pixels[640], 0, "row 2 is the even field's second line");
        // The 480 lines without interlace show a field's 240 of them, the video memory's in order.
        gpu.gp1(0x0800_0005);
        let frame = gpu.frame();
        assert_eq!((frame.height, frame.pixels[320]), (240, 0x0000_00ff));
    }
}
