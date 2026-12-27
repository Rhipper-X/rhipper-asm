//! The graphics synthesizer's drawing on the host's graphics processor, by compute shaders over a
//! copy of the local memory (`gpu/draw.wgsl`).
//!
//! Primitives join a batch for as long as they draw to the same two buffers and none reads what
//! another writes. A batch is binned into tiles, each of which a workgroup draws in the
//! primitives' order, so blending is the synthesizer's own arithmetic and nothing depends on what
//! the host's blending units can do. Batches gather into submissions, which the processor works
//! through while the console runs on.
//!
//! Each page of the memory is newer here, newer there or the same. The console's writes go to the
//! host's copy, and to the other before a batch has to do with the page; where the page's rest is
//! newer there, only the bits written go. The console waits for the processor only to read a page
//! that was drawn to.
//!
//! The picture may be finer than the console's. Every batch is then drawn a second time into a copy
//! of the memory with a word for each part of a pixel, which the television's picture is made of and
//! the console never sees. Only pages that were drawn to are in it: a texture the console wrote has
//! the texels it has.

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;

use super::draw::{self, Draw, MEMORY, Memory, PAGE, Pages};
use super::gs::field;
use super::layout;
use super::television::{Picture, Registers, Television};
use crate::host::Frame;
use crate::profile;
use crate::raster::Rect;
use crate::vulkan::{Buffer, Commands, Device, Kernel, Use};

/// A tile's pixels across and down, as a power of two.
const TILE: u32 = 3;
/// A page's words.
const WORDS: usize = PAGE / 4;
/// The submissions that may be on their way at once.
const SLOTS: usize = 3;
/// The bytes a submission has room for, and those from which it is given.
const ROOM: usize = 32 << 20;
const ENOUGH: usize = 12 << 20;
/// The primitives that are worth a submission of their own.
const WORTH: usize = 256;
/// The tiles' parts a batch may have.
const PARTS: usize = 1 << 20;
/// What a part of a buffer starts at a multiple of.
const ALIGN: usize = 256;

/// A tile of a batch, as the shader has it.
#[repr(C)]
#[derive(Clone, Copy)]
struct Tile {
    at: [u32; 2],
    first: u32,
    count: u32,
    frame: u32,
    frame_format: u32,
    depth: u32,
    depth_format: u32,
    stride: u32,
    pad: [u32; 3],
}

/// A primitive, as the shader has it.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Shape {
    edge: [i32; 3],
    state: u32,
    edge_x: [i32; 3],
    kind: u32,
    edge_y: [i32; 3],
    /// What is below each edge's value, for the parts of a pixel.
    rest: u32,
    /// The depth and its steps, of 64 bits in two halves.
    z: [[u32; 2]; 3],
    origin: [i32; 2],
    texture: [[u32; 4]; 3],
    rgba: [f32; 4],
    rgba_x: [f32; 4],
    rgba_y: [f32; 4],
    bounds: [i32; 4],
    extent: [i32; 4],
    line: [i32; 4],
    fog: [f32; 4],
}

const TRIANGLE: u32 = 1;
const LINE: u32 = 2;
/// Beside the kind: its texture is in perspective.
const PERSPECTIVE: u32 = 4;

/// What primitives share, as the shader has it.
#[repr(C)]
#[derive(Clone, Copy)]
struct State {
    wrap: [[i32; 4]; 2],
    fog: [i32; 4],
    flags: u32,
    test: u32,
    alpha: u32,
    fixed_alpha: i32,
    mask: u32,
    texture: u32,
    texture_stride: u32,
    texture_format: u32,
    function: u32,
    palette: u32,
    alpha_low: u32,
    alpha_high: u32,
}

/// The state's flag that has its texture read as it was before the batch.
const FROM_BEFORE: u32 = 1024;
/// The one that has finer texels read, of a texture that was drawn.
const FINE: u32 = 2048;

/// The bytes of values without padding.
fn bytes_of<T: Copy>(values: &[T]) -> &[u8] {
    // SAFETY: the types given here are numbers from end to end.
    unsafe { std::slice::from_raw_parts(values.as_ptr().cast(), size_of_val(values)) }
}

/// What a primitive's texels are made by.
pub(super) struct Paint {
    pub(super) tex0: u64,
    /// The colours of its indices, for a texture that has a table.
    pub(super) palette: Vec<u32>,
    /// `TEXA`: the two values, and whether black is nothing.
    pub(super) alpha: [u32; 2],
    pub(super) clear: bool,
}

/// What the graphics processor is to do, in order; parts of the submission's data by their place.
enum Step {
    /// Pages the host has whole, so many from one on.
    Pages(usize, usize),
    /// Pages the host has bits of.
    Patches(usize, usize),
    /// Pages the finer copy is to have as they are.
    Spread(usize, usize),
    /// Pages to keep as they are now.
    Before(Pages),
    Tiles(usize, usize),
}

/// A submission's data.
#[derive(Default)]
struct Work {
    steps: Vec<Step>,
    tiles: Vec<Tile>,
    list: Vec<u32>,
    shapes: Vec<Shape>,
    states: Vec<State>,
    palettes: Vec<u32>,
    /// Whole pages, and which each is.
    pages: Vec<u32>,
    numbers: Vec<usize>,
    /// A page's number, its words and their masks, one after the other.
    patches: Vec<u32>,
    /// The pages for the finer copy.
    spread: Vec<u32>,
}

impl Work {
    fn size(&self) -> usize {
        size_of_val(&*self.tiles)
            + size_of_val(&*self.shapes)
            + size_of_val(&*self.states)
            + 4 * (self.list.len() + self.palettes.len() + self.pages.len() + self.patches.len())
    }

    fn clear(&mut self) {
        self.steps.clear();
        self.tiles.clear();
        self.list.clear();
        self.shapes.clear();
        self.states.clear();
        self.palettes.clear();
        self.pages.clear();
        self.numbers.clear();
        self.patches.clear();
        self.spread.clear();
    }
}

type Target = (usize, usize, u32);

/// The batch primitives join.
#[derive(Default)]
struct Batch {
    target: Option<(Target, Target)>,
    /// The pages read as textures or depths, those drawn to as a frame or as depths, and those
    /// read as they were before.
    reads: Pages,
    frames: Pages,
    depths: Pages,
    before: Pages,
    /// The pages whose finer texels are read.
    fine: Pages,
    /// The tile and the primitive of each part.
    parts: Vec<(u32, u32)>,
}

impl Batch {
    fn writes(&self) -> Pages {
        let mut pages = self.frames;
        pages.join(&self.depths);
        pages
    }

    fn uses(&self, page: usize) -> bool {
        self.reads.holds(page) || self.frames.holds(page) || self.depths.holds(page)
    }
}

struct Slot {
    commands: Commands,
    upload: Buffer,
}

/// What draws a picture finer than the console's.
struct Finer {
    /// The parts of a pixel across and down.
    scale: usize,
    draw: Kernel,
    spread: Kernel,
    show: Kernel,
    /// The memory with a word for each part, and pages of it as they were before a batch.
    memory: Buffer,
    before: Buffer,
    /// The pages that are as the memory has them or finer, and those that were drawn to since the
    /// console wrote them.
    holds: Pages,
    drawn: Pages,
}

impl Finer {
    fn new(device: &Arc<Device>, scale: usize) -> Result<Self, String> {
        let size = MEMORY * scale * scale;
        Ok(Self {
            scale,
            draw: Kernel::new(device, include_bytes!(concat!(env!("OUT_DIR"), "/fine.spv")), 9)?,
            spread: Kernel::new(device, include_bytes!(concat!(env!("OUT_DIR"), "/spread.spv")), 3)?,
            show: Kernel::new(device, include_bytes!(concat!(env!("OUT_DIR"), "/show.spv")), 4)?,
            memory: Buffer::new(device, size, Use::Shaders)?,
            before: Buffer::new(device, size, Use::Shaders)?,
            holds: Pages::default(),
            drawn: Pages::default(),
        })
    }

    /// Has those of `pages` that are not in the copy go there.
    fn take(&mut self, pages: &Pages, work: &mut Work) {
        let first = work.spread.len();
        work.spread.extend(pages.iter().filter(|page| !self.holds.holds(*page)).map(|page| page as u32));
        if work.spread.len() > first {
            work.steps.push(Step::Spread(first, work.spread.len() - first));
            self.holds.join(pages);
        }
    }
}

pub(super) struct Renderer {
    // What the commands use goes after them.
    shots: Shots,
    slots: Vec<Slot>,
    at: usize,
    draw: Kernel,
    patch: Kernel,
    /// The local memory, and pages of it as they were before a batch.
    memory: Buffer,
    before: Buffer,
    finer: Option<Finer>,
    places: Buffer,
    data: Buffer,
    download: Buffer,
    device: Arc<Device>,
    work: Work,
    batch: Batch,
    /// The pages that are newer there, those the host wrote to since they were last given, and
    /// which bits of them where both hold.
    newer: Pages,
    dirty: Pages,
    pub(super) masks: Memory,
    /// Whether what primitives are drawn by changed since the last state was made, by one that was
    /// drawn here or not.
    pub(super) changed: bool,
    /// The pages of textures by their buffer and size.
    reaches: HashMap<[u64; 2], Pages, std::hash::BuildHasherDefault<super::gs::Mix>>,
    /// The parts of each tile of a batch, while they are put in order.
    counts: Vec<u32>,
    /// The pixels of the primitives' bounds, about.
    pub(super) drawn: u64,
}

/// The renderer's work cannot go on, nor can the memory it has be had back.
fn sound<T>(result: Result<T, String>) -> T {
    result.unwrap_or_else(|why| panic!("the Vulkan renderer: {why}"))
}

impl Renderer {
    /// One whose picture has `scale` pixels for each of the console's across and down, or fewer
    /// where there is no room for as many.
    pub(super) fn new(scale: u32) -> Result<Self, String> {
        let device = Device::open()?;
        let finer = (1..=scale.clamp(1, 8).ilog2()).rev().find_map(|by| Finer::new(&device, 1 << by).ok());
        let draw = Kernel::new(&device, include_bytes!(concat!(env!("OUT_DIR"), "/draw.spv")), 8)?;
        let patch = Kernel::new(&device, include_bytes!(concat!(env!("OUT_DIR"), "/patch.spv")), 2)?;
        let table = layout::table();
        let places = Buffer::new(&device, 4 * table.len(), Use::Shaders)?;
        let slot = || Ok::<_, String>(Slot { commands: Commands::new(&device)?, upload: Buffer::new(&device, ROOM, Use::Upload)? });
        let mut slots = (0..SLOTS).map(|_| slot()).collect::<Result<Vec<_>, _>>()?;
        let first = &mut slots[0];
        first.upload.write(0, bytes_of(&table));
        first.commands.begin()?;
        first.commands.copy(&first.upload, &places, &[(0, 0, 4 * table.len())]);
        first.commands.barrier();
        first.commands.give()?;
        first.commands.wait()?;
        // The host has all of it at first.
        let mut dirty = Pages::default();
        (0..MEMORY / PAGE).for_each(|page| dirty.add(page));
        Ok(Self {
            shots: Shots::new(&device)?,
            slots,
            at: 0,
            draw,
            patch,
            memory: Buffer::new(&device, MEMORY, Use::Shaders)?,
            before: Buffer::new(&device, MEMORY, Use::Shaders)?,
            finer,
            places,
            data: Buffer::new(&device, ROOM, Use::Shaders)?,
            download: Buffer::new(&device, MEMORY, Use::Download)?,
            device,
            work: Work::default(),
            batch: Batch::default(),
            newer: Pages::default(),
            dirty,
            masks: Memory::new(),
            changed: true,
            reaches: HashMap::default(),
            counts: vec![0; 1 << 16],
            drawn: 0,
        })
    }

    /// The graphics processor's name.
    pub(super) fn name(&self) -> &str {
        &self.device.name
    }

    /// The pixels of the picture for each of the console's across and down.
    pub(super) fn scale(&self) -> usize {
        self.finer.as_ref().map_or(1, |finer| finer.scale)
    }

    pub(super) fn is_finer(&self) -> bool {
        self.finer.is_some()
    }

    // region The memory's two copies

    /// Before the host writes to `page`: whether it is to say in `masks` which bits.
    pub(super) fn write(&mut self, page: usize, memory: &Memory) -> bool {
        if self.batch.uses(page) {
            self.close(memory);
        }
        self.dirty.add(page);
        let shared = self.newer.holds(page);
        if !shared && let Some(finer) = &mut self.finer {
            finer.drawn.remove(page);
        }
        shared
    }

    /// Whether the host wrote every bit of `page` since it was last given.
    fn is_whole(&self, page: usize) -> bool {
        self.dirty.holds(page) && (0..WORDS).all(|n| self.masks.word(page * PAGE + 4 * n) == u32::MAX)
    }

    /// Has the pages the host wrote anew since they were drawn to be the host's alone.
    fn disown(&mut self, pages: &Pages) {
        for page in pages.iter().filter(|page| self.newer.holds(*page)).collect::<Vec<_>>() {
            if self.is_whole(page) {
                (0..WORDS).for_each(|n| self.masks.set_word(page * PAGE + 4 * n, 0, u32::MAX));
                self.newer.remove(page);
                if let Some(finer) = &mut self.finer {
                    finer.drawn.remove(page);
                }
            }
        }
    }

    /// Has the host's copy of `pages` as it is once everything so far is drawn.
    pub(super) fn fetch(&mut self, pages: &Pages, memory: &Memory) {
        if !(self.newer.meets(pages) || self.batch.writes().meets(pages)) {
            return;
        }
        self.close(memory);
        let wanted: Vec<usize> = pages.iter().filter(|page| self.newer.holds(*page)).collect();
        self.submit(&wanted);
        sound(self.slots[self.at].commands.wait());
        for page in wanted {
            let first = page * PAGE;
            let written = self.dirty.holds(page);
            for (n, word) in self.download.words(first, WORDS).iter().enumerate() {
                let at = first + 4 * n;
                let own = if written { self.masks.word(at) } else { 0 };
                memory.set_word(at, *word, !own);
                if own != 0 {
                    self.masks.set_word(at, 0, u32::MAX);
                }
            }
            self.newer.remove(page);
        }
    }

    /// As [`Self::fetch`], for all of it.
    pub(super) fn fetch_all(&mut self, memory: &Memory) {
        let mut all = self.newer;
        all.join(&self.batch.writes());
        self.fetch(&all, memory);
    }

    // endregion

    // region Primitives

    /// Has `draw` drawn, but for one that is the software renderer's; `written` are its pages.
    pub(super) fn draw(&mut self, draw: &Draw, written: &[Pages; 2], tex0: u64, paint: impl FnOnce() -> Paint, memory: &Memory) -> bool {
        let shade = &draw.shade;
        let depths = if shade.reaches_depth() { draw.pages(shade.depth) } else { Pages::default() };
        if draw.bounds.right as usize > shade.frame.1 || written[0].meets(&depths) {
            return false;
        }
        let Some(mut shape) = shape(draw) else { return true };
        let target = (shade.frame, shade.depth);
        let batch = &self.batch;
        if batch.target.is_some_and(|held| held != target)
            || batch.parts.len() >= PARTS
            || written.iter().any(|pages| batch.reads.meets(pages))
            || batch.frames.meets(&depths)
            || batch.depths.meets(&written[0])
        {
            self.close(memory);
        }
        if self.work.size() + 4 * self.batch.parts.len() > ENOUGH {
            self.close(memory);
            self.submit(&[]);
        } else if self.batch.target.is_none() && self.work.shapes.len() >= WORTH && self.slots[self.at].commands.is_done() {
            // It has nothing to do: it need not wait for the blank.
            self.submit(&[]);
        }
        let (mut before, mut fine) = (false, false);
        if shade.textured {
            let texture = self.texture(draw, tex0);
            if self.finer.as_ref().is_some_and(|finer| finer.drawn.meets(&texture)) {
                self.disown(&texture);
            }
            let mut own = written[0];
            own.join(&written[1]);
            let writes = self.batch.writes();
            if texture.meets(&writes) || texture.meets(&own) {
                // The whole texture may, the part the primitive reads may not.
                let part = part(draw, tex0);
                if part.meets(&writes) {
                    self.close(memory);
                }
                before = part.meets(&own);
                if before {
                    self.batch.before.join(&part);
                }
                self.batch.reads.join(&part);
                if before {
                    // What the batch draws there is not what the texture is.
                    own.iter().for_each(|page| self.batch.reads.remove(page));
                    part.iter().filter(|page| !own.holds(*page)).for_each(|page| self.batch.reads.add(page));
                }
            } else {
                self.batch.reads.join(&texture);
            }
            if let Some(finer) = &self.finer
                && (before || finer.drawn.meets(&texture))
            {
                let part = part(draw, tex0);
                fine = before || part.meets(&finer.drawn);
                if fine {
                    self.batch.fine.join(&part);
                }
            }
        }
        let ways = u32::from(before) * FROM_BEFORE | u32::from(fine) * FINE;
        let held = self.work.states.last().filter(|_| !self.changed).is_some_and(|state| state.flags & (FROM_BEFORE | FINE) == ways);
        if !held {
            self.state(draw, ways, paint());
            self.changed = false;
        }
        shape.state = self.work.states.len() as u32 - 1;
        self.batch.target = Some(target);
        self.batch.frames.join(&written[0]);
        self.batch.depths.join(&written[1]);
        if shade.reaches_depth() && shade.keep_depth {
            self.batch.reads.join(&depths);
        }
        let area = i64::from(shape.bounds[2] - shape.bounds[0]).max(0) * i64::from(shape.bounds[3] - shape.bounds[1]).max(0);
        self.drawn += area as u64 / if shape.kind & TRIANGLE != 0 { 2 } else { 1 };
        self.bin(&shape, draw.reach, self.work.shapes.len() as u32);
        self.work.shapes.push(shape);
        true
    }

    /// Every page the primitive's texture is in.
    fn texture(&mut self, draw: &Draw, tex0: u64) -> Pages {
        let (width, height) = (draw.shade.wrap[0].extent(), draw.shade.wrap[1].extent());
        let key = [tex0 & 0x3ff_ffff & !(0x3f << 26), width as u64 | (height as u64) << 32];
        *self.reaches.entry(key).or_insert_with(|| within(tex0, 0..width, 0..height))
    }

    /// Adds the state `draw` is drawn by; `ways` are the flags of how its texture is read.
    fn state(&mut self, draw: &Draw, ways: u32, paint: Paint) {
        let shade = &draw.shade;
        let palette = if paint.palette.is_empty() {
            u32::MAX
        } else {
            // The last one's again, more often than not.
            let (held, count) = (&self.work.palettes, paint.palette.len());
            match held.len().checked_sub(count).filter(|first| held[*first..] == paint.palette) {
                Some(first) => first as u32,
                None => {
                    self.work.palettes.extend_from_slice(&paint.palette);
                    (self.work.palettes.len() - count) as u32
                }
            }
        };
        let flags = [
            shade.blend,
            shade.textured,
            shade.smooth,
            shade.fog,
            shade.texture_alpha,
            shade.clamp,
            shade.set_alpha,
            shade.pabe,
            shade.keep_depth,
            paint.clear,
        ];
        self.work.states.push(State {
            wrap: shade.wrap.map(|wrap| [wrap.and, wrap.or, wrap.low, wrap.high]),
            fog: [shade.fog_colour[0], shade.fog_colour[1], shade.fog_colour[2], 0],
            flags: flags.iter().enumerate().fold(ways, |all, (n, flag)| all | u32::from(*flag) << n),
            test: shade.test as u32,
            alpha: shade.alpha as u32,
            fixed_alpha: field(shade.alpha, 32, 8) as i32,
            mask: shade.mask,
            texture: field(paint.tex0, 0, 14) as u32 * 256,
            texture_stride: field(paint.tex0, 14, 6) as u32 * 64,
            texture_format: field(paint.tex0, 20, 6) as u32,
            function: shade.function as u32,
            palette,
            alpha_low: paint.alpha[0],
            alpha_high: paint.alpha[1],
        });
    }

    /// Adds the primitive to the tiles of its `reach` that it may have a pixel in.
    fn bin(&mut self, shape: &Shape, reach: Rect, number: u32) {
        let Rect { left, top, right, bottom } = reach;
        let size = 1 << TILE;
        // The last part of a tile is nearly a pixel after its last pixel, and an edge's value may
        // be made less by one.
        let (last, less) = if self.finer.is_some() { (size, 1) } else { (size - 1, 0) };
        let (columns, rows) = (left >> TILE..=(right - 1) >> TILE, top >> TILE..=(bottom - 1) >> TILE);
        // One of a few tiles is in most of them.
        let edges = shape.kind & TRIANGLE != 0 && (right - left > 2 * size || bottom - top > 2 * size);
        for y in rows {
            for x in columns.clone() {
                let outside = |n: usize| {
                    let (across, down) = (i64::from(shape.edge_x[n]), i64::from(shape.edge_y[n]));
                    let gone = [(x << TILE) - shape.bounds[0], (y << TILE) - shape.bounds[1]].map(i64::from);
                    let at = i64::from(shape.edge[n]) + gone[0] * across + gone[1] * down;
                    at + less + i64::from(last) * (across.max(0) + down.max(0)) < 0
                };
                if !(edges && (outside(0) || outside(1) || outside(2))) {
                    self.batch.parts.push(((y << 8 | x) as u32, number));
                }
            }
        }
    }

    // endregion

    // region What the graphics processor is given

    /// Ends the batch: what the host has of its pages goes first, then its tiles.
    fn close(&mut self, memory: &Memory) {
        let batch = std::mem::take(&mut self.batch);
        let Some((frame, depth)) = batch.target else { return };
        self.give_pages(|page| batch.uses(page) || batch.before.holds(page), memory);
        let work = &mut self.work;
        if let Some(finer) = &mut self.finer {
            let mut pages = batch.writes();
            finer.drawn.join(&pages);
            pages.join(&batch.fine);
            finer.take(&pages, work);
        }
        if batch.before != Pages::default() {
            work.steps.push(Step::Before(batch.before));
        }
        self.newer.join(&batch.writes());
        self.give_tiles(batch, frame, depth);
    }

    /// Has what the host wrote to those of the pages that are `wanted` go there.
    fn give_pages(&mut self, wanted: impl Fn(usize) -> bool, memory: &Memory) {
        let work = &mut self.work;
        let (first_page, first_patch) = (work.numbers.len(), work.patches.len() / PATCH);
        for page in self.dirty.iter().filter(|page| wanted(*page)).collect::<Vec<_>>() {
            let words = (0..WORDS).map(|n| memory.word(page * PAGE + 4 * n));
            if self.newer.holds(page) {
                work.patches.push(page as u32);
                work.patches.extend(words);
                work.patches.extend((0..WORDS).map(|n| self.masks.word(page * PAGE + 4 * n)));
                (0..WORDS).for_each(|n| self.masks.set_word(page * PAGE + 4 * n, 0, u32::MAX));
            } else {
                work.numbers.push(page);
                work.pages.extend(words);
                if let Some(finer) = &mut self.finer {
                    finer.holds.remove(page);
                    finer.drawn.remove(page);
                }
            }
            self.dirty.remove(page);
        }
        if work.numbers.len() > first_page {
            work.steps.push(Step::Pages(first_page, work.numbers.len() - first_page));
        }
        if work.patches.len() / PATCH > first_patch {
            work.steps.push(Step::Patches(first_patch, work.patches.len() / PATCH - first_patch));
        }
    }

    /// The batch's parts by tile, each tile's in the primitives' order.
    fn give_tiles(&mut self, batch: Batch, frame: Target, depth: Target) {
        let work = &mut self.work;
        let first_tile = work.tiles.len();
        let mut order = Vec::new();
        for (tile, _) in &batch.parts {
            let count = &mut self.counts[*tile as usize];
            if *count == 0 {
                order.push(*tile);
            }
            *count += 1;
        }
        order.sort_unstable();
        let mut first = work.list.len() as u32;
        for tile in order {
            let count = std::mem::replace(&mut self.counts[tile as usize], first);
            work.tiles.push(Tile {
                at: [(tile & 0xff) << TILE, tile >> 8 << TILE],
                first,
                count,
                frame: frame.0 as u32,
                frame_format: frame.2,
                depth: depth.0 as u32,
                depth_format: depth.2,
                stride: frame.1 as u32,
                pad: [0; 3],
            });
            first += count;
        }
        work.list.resize(first as usize, 0);
        for (tile, number) in &batch.parts {
            let at = &mut self.counts[*tile as usize];
            work.list[*at as usize] = *number;
            *at += 1;
        }
        work.tiles[first_tile..].iter().for_each(|tile| self.counts[(tile.at[1] >> TILE << 8 | tile.at[0] >> TILE) as usize] = 0);
        work.steps.push(Step::Tiles(first_tile, work.tiles.len() - first_tile));
        // Its room is the next one's.
        self.batch.parts = batch.parts;
        self.batch.parts.clear();
    }

    /// Gives what there is to the graphics processor, which works on it while the console runs.
    pub(super) fn hand_over(&mut self, memory: &Memory) {
        self.close(memory);
        if !self.work.steps.is_empty() {
            self.submit(&[]);
        }
    }

    /// The television's picture of what is drawn so far, which its thread makes once `pages` are
    /// there; the console runs on.
    pub(super) fn show(&mut self, pages: &Pages, registers: Registers, television: Arc<Mutex<Television>>, memory: &Memory) -> Picture {
        self.close(memory);
        // What the host has newer goes there, so that all of the picture comes from one place.
        if self.finer.is_some() {
            self.disown(pages);
        }
        self.give_pages(|page| pages.holds(page), memory);
        // One that nothing was drawn for, such as a film's, has nothing finer.
        let screen = self.finer.as_mut().filter(|finer| finer.drawn.meets(pages)).and_then(|finer| {
            let screen = registers.screen(finer.scale as u32)?;
            finer.take(pages, &mut self.work);
            Some(screen)
        });
        if !self.work.steps.is_empty() {
            self.submit(&[]);
        }
        let mut shot = self.shots.next();
        let size = match (&self.finer, screen) {
            (Some(finer), Some((size, words))) => {
                let size = size.map(|pixels| pixels * finer.scale as u32);
                sound(shot.fine(&self.device, finer, &self.places, size, &words));
                Some(size)
            }
            _ => {
                let copies: Vec<_> = pages.iter().map(|page| (page * PAGE, page * PAGE, PAGE)).collect();
                sound(shot.whole(&self.memory, &copies));
                None
            }
        };
        let (to, from) = channel();
        self.shots.develop(Wanted { shot, size, registers, television, to });
        Picture::Coming(Mutex::new(from))
    }

    /// Gives the closed batches, and has the pages `wanted` copied for the host after them.
    fn submit(&mut self, wanted: &[usize]) {
        sound(self.try_submit(wanted));
        self.work.clear();
    }

    fn try_submit(&mut self, wanted: &[usize]) -> Result<(), String> {
        self.at = (self.at + 1) % SLOTS;
        let Slot { commands, upload } = &mut self.slots[self.at];
        commands.begin()?;
        let work = &self.work;
        // The data's parts one after the other, none empty.
        let mut end = 0;
        let mut put = |bytes: &[u8]| {
            let first = end;
            assert!(first + bytes.len() + ALIGN <= ROOM, "a submission has room for its data");
            upload.write(first, bytes);
            end = (first + bytes.len().max(16)).next_multiple_of(ALIGN);
            (first, bytes.len().max(16))
        };
        let parts = [
            put(bytes_of(&work.tiles)),
            put(bytes_of(&work.list)),
            put(bytes_of(&work.shapes)),
            put(bytes_of(&work.states)),
            put(bytes_of(&work.palettes)),
            put(bytes_of(&work.patches)),
            put(bytes_of(&work.spread)),
        ];
        // The pages are copied from where the host wrote them.
        let (pages, _) = put(bytes_of(&work.pages));
        // The last submission may still read what is there.
        commands.barrier();
        commands.copy(upload, &self.data, &[(0, 0, pages)]);
        let part = |n: usize| (&self.data, parts[n].0, parts[n].1);
        let own = [whole(&self.places), part(0), part(1), part(2), part(3), part(4)];
        let all = |memory, before| [&[whole(memory)][..], &own, &[whole(before)]].concat();
        let draw = commands.bind(&self.draw, &all(&self.memory, &self.before))?;
        let patch = commands.bind(&self.patch, &[whole(&self.memory), part(5)])?;
        // The same for the finer copy.
        let finer = match &self.finer {
            Some(finer) => {
                let mut parts = all(&finer.memory, &finer.before);
                parts.push(whole(&self.memory));
                let draw = commands.bind(&finer.draw, &parts)?;
                let patch = commands.bind(&self.patch, &[whole(&finer.memory), part(5)])?;
                let spread = commands.bind(&finer.spread, &[whole(&finer.memory), whole(&self.memory), part(6)])?;
                Some((finer, draw, patch, spread, finer.scale * finer.scale))
            }
            None => None,
        };
        for step in &work.steps {
            commands.barrier();
            match step {
                Step::Pages(first, count) => {
                    let copies: Vec<_> = (*first..first + count).map(|n| (pages + n * PAGE, work.numbers[n] * PAGE, PAGE)).collect();
                    commands.copy(upload, &self.memory, &copies);
                }
                Step::Patches(first, count) => {
                    commands.run(&self.patch, patch, 8 * *first as u32, 8 * *count as u32);
                    if let Some((_, _, patch, ..)) = finer {
                        commands.run(&self.patch, patch, 8 * *first as u32, 8 * *count as u32);
                    }
                }
                Step::Spread(first, count) => {
                    if let Some((finer, _, _, spread, _)) = finer {
                        commands.run(&finer.spread, spread, 8 * *first as u32, 8 * *count as u32);
                    }
                }
                Step::Before(kept) => {
                    let copies = |parts: usize| -> Vec<_> {
                        kept.iter().map(|page| (page * PAGE * parts, page * PAGE * parts, PAGE * parts)).collect()
                    };
                    commands.copy(&self.memory, &self.before, &copies(1));
                    if let Some((finer, .., parts)) = finer {
                        commands.copy(&finer.memory, &finer.before, &copies(parts));
                    }
                }
                Step::Tiles(first, count) => {
                    commands.run(&self.draw, draw, *first as u32, *count as u32);
                    // It reads nothing of the memory that the other writes.
                    if let Some((finer, draw, .., parts)) = finer {
                        commands.run_times(&finer.draw, draw, *first as u32, *count as u32, parts as u32);
                    }
                }
            }
        }
        commands.barrier();
        let copies: Vec<_> = wanted.iter().map(|page| (page * PAGE, page * PAGE, PAGE)).collect();
        commands.copy(&self.memory, &self.download, &copies);
        commands.give()
    }

    // endregion
}

// region Pictures

/// The pictures that may be on their way at once.
const PICTURES: usize = 3;

/// The memory as it was at a blank, once the graphics processor is done with the commands, or the
/// picture it made of the finer copy.
struct Shot {
    commands: Commands,
    memory: Buffer,
    fine: Option<Print>,
}

/// Where a finer picture is made.
struct Print {
    /// What it is made by.
    screen: Buffer,
    /// Where the graphics processor has it, and where the host does.
    there: Buffer,
    here: Buffer,
}

fn whole(buffer: &Buffer) -> (&Buffer, usize, usize) {
    (buffer, 0, buffer.size)
}

impl Shot {
    /// Takes parts of the memory.
    fn whole(&mut self, memory: &Buffer, parts: &[(usize, usize, usize)]) -> Result<(), String> {
        self.commands.begin()?;
        self.commands.barrier();
        self.commands.copy(memory, &self.memory, parts);
        self.commands.give()
    }

    /// Has the picture made of the finer copy, `size` pixels of it, by the words for the shader.
    fn fine(&mut self, device: &Arc<Device>, finer: &Finer, places: &Buffer, size: [u32; 2], screen: &[u32; 32]) -> Result<(), String> {
        let bytes = 4 * size[0] as usize * size[1] as usize;
        // Nothing uses the last one any more: the shot came back.
        if self.fine.as_ref().is_none_or(|print| print.here.size < bytes) {
            self.fine = None;
            self.fine = Some(Print {
                screen: Buffer::new(device, size_of_val(screen), Use::Upload)?,
                there: Buffer::new(device, bytes, Use::Shaders)?,
                here: Buffer::new(device, bytes, Use::Download)?,
            });
        }
        let Some(print) = &mut self.fine else { return Ok(()) };
        print.screen.write(0, bytes_of(screen));
        self.commands.begin()?;
        self.commands.barrier();
        let set = self.commands.bind(&finer.show, &[whole(&finer.memory), whole(places), whole(&print.screen), whole(&print.there)])?;
        self.commands.run_times(&finer.show, set, 0, size[0].div_ceil(8), size[1].div_ceil(8));
        self.commands.barrier();
        self.commands.copy(&print.there, &print.here, &[(0, 0, bytes)]);
        self.commands.give()
    }
}

/// A picture to be made: of what, and who waits for it.
struct Wanted {
    shot: Shot,
    /// The pixels of one that is made already.
    size: Option<[u32; 2]>,
    registers: Registers,
    television: Arc<Mutex<Television>>,
    to: Sender<Frame>,
}

/// The thread that makes the pictures, and the shots it is not at.
struct Shots {
    /// Nothing once the renderer goes.
    give: Option<Sender<Wanted>>,
    back: Mutex<Receiver<Shot>>,
    thread: Option<JoinHandle<()>>,
}

impl Shots {
    fn new(device: &Arc<Device>) -> Result<Self, String> {
        let (give, wanted) = channel::<Wanted>();
        let (done, back) = channel();
        for _ in 0..PICTURES {
            let shot = Shot { commands: Commands::new(device)?, memory: Buffer::new(device, MEMORY, Use::Download)?, fine: None };
            done.send(shot).map_err(|_| "no room for a picture".to_string())?;
        }
        let work = move || {
            crate::thread::ahead();
            while let Ok(Wanted { mut shot, size, registers, television, to }) = wanted.recv() {
                sound(shot.commands.wait());
                let started = profile::start();
                let mut television = television.lock().unwrap_or_else(PoisonError::into_inner);
                let picture = if let (Some([width, height]), Some(print)) = (size, &shot.fine) {
                    television.forget();
                    let across = width as usize;
                    let words = print.here.words(0, across * height as usize);
                    let mut frame = Frame::new(width, height);
                    draw::share_rows(&mut frame.pixels, across, &|y, row| row.copy_from_slice(&words[y * across..(y + 1) * across]));
                    frame
                } else {
                    let words = shot.memory.words(0, MEMORY / 4);
                    television.picture(&registers, |at| words[at / 4 % (MEMORY / 4)])
                };
                profile::end(profile::Part::Show, started);
                // Nobody may wait for it any more, nor need the shot again.
                let _ = to.send(picture);
                let _ = done.send(shot);
            }
        };
        let thread = std::thread::Builder::new().name("pictures".into()).spawn(work).map_err(|why| format!("no thread: {why}"))?;
        Ok(Self { give: Some(give), back: Mutex::new(back), thread: Some(thread) })
    }

    /// A shot that is done with: waits for one when all are on their way.
    fn next(&mut self) -> Shot {
        let back = self.back.get_mut().unwrap_or_else(PoisonError::into_inner);
        back.recv().expect("the thread that makes the pictures is there")
    }

    fn develop(&mut self, wanted: Wanted) {
        let given = self.give.as_ref().is_some_and(|give| give.send(wanted).is_ok());
        assert!(given, "the thread that makes the pictures is gone");
    }
}

impl Drop for Shots {
    fn drop(&mut self) {
        // The thread ends with its last picture, and with it the last use of the memory.
        self.give = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

// endregion

/// A patch's words: the page's number, its words, their masks.
const PATCH: usize = 1 + 2 * WORDS;

/// The pages of the texels in `across` and `down`.
fn within(tex0: u64, across: std::ops::Range<usize>, down: std::ops::Range<usize>) -> Pages {
    let (base, stride, format) = (field(tex0, 0, 14) as usize * 256, field(tex0, 14, 6) as usize * 64, field(tex0, 20, 6) as u32);
    let mut pages = Pages::default();
    // No block is smaller than eight by eight.
    for y in (down.start & !7..down.end).step_by(8) {
        let row = layout::row(format, base, stride, y);
        for x in (across.start & !7..across.end).step_by(8) {
            pages.add(row.at(x).0 % MEMORY / PAGE);
        }
    }
    pages
}

/// The pages of the part of its texture that a primitive may read.
fn part(draw: &Draw, tex0: u64) -> Pages {
    let [low, high] = draw.corners().unwrap_or([[f64::NAN; 2]; 2]);
    let [columns, rows] = [0, 1].map(|n| draw.shade.wrap[n].reach(low[n], high[n]));
    let mut pages = Pages::default();
    for across in &columns {
        for down in &rows {
            pages.join(&within(tex0, across.clone(), down.clone()));
        }
    }
    pages
}

/// A primitive for the shader: what covers a pixel, and each value where it starts with what a
/// pixel across and down adds; nothing for one without pixels.
fn shape(draw: &Draw) -> Option<Shape> {
    let ([a, b, c], shade) = (&draw.v, &draw.shade);
    let bounds = draw.bounds;
    let sides = |of: Rect| [of.left, of.top, of.right, of.bottom];
    let mut out = Shape { bounds: sides(bounds), extent: sides(draw.extent()), origin: [a.x, a.y], ..Shape::default() };
    let colour = |v: &super::draw::Vertex| v.rgba.map(|c| c as f32);
    // Its bits past the 64 say nothing of a depth the primitive has.
    let fixed = |z: f64| {
        let z = (z * f64::from(1 << 28)).round() as i128 as u64;
        [z as u32, (z >> 32) as u32]
    };
    // Coordinates that go straight: each at the first pixel and what one across and down adds.
    let straight = |s: [f64; 3], t: [f64; 3]| {
        // A hair over, for what a texel's edge falls short by.
        let [[a, b], [c, d], [e, f]] = [s[0] + 1.0 / f64::from(1 << 26), s[1], s[2]].map(fixed);
        let [[g, h], [i, j], [k, l]] = [t[0] + 1.0 / f64::from(1 << 26), t[1], t[2]].map(fixed);
        [[a, b, c, d], [e, f, g, h], [i, j, k, l]]
    };
    match draw.kind {
        0 => {
            let [u, v] = draw.texel(a);
            out.texture = straight([u, 0.0, 0.0], [v, 0.0, 0.0]);
            out.z[0] = fixed(f64::from(a.z));
            (out.rgba, out.fog[0]) = (colour(a), a.fog as f32);
        }
        1 | 2 => {
            // The values go with how far along the line a pixel is.
            let (from, to) = (draw.texel(a), draw.texel(b));
            out.kind = LINE;
            out.line = [a.x >> 4, a.y >> 4, b.x >> 4, b.y >> 4];
            let steps = f64::from((out.line[2] - out.line[0]).abs().max((out.line[3] - out.line[1]).abs()).max(1));
            let [s, t] = [0, 1].map(|n| [from[n], (to[n] - from[n]) / steps, 0.0]);
            out.texture = straight(s, t);
            out.z = [fixed(f64::from(a.z)), fixed((f64::from(b.z) - f64::from(a.z)) / steps), [0; 2]];
            out.fog = [a.fog as f32, (b.fog - a.fog) as f32, 0.0, 0.0];
            out.rgba = colour(b);
            if shade.gouraud {
                (out.rgba, out.rgba_x) = (colour(a), std::array::from_fn(|n| (b.rgba[n] - a.rgba[n]) as f32));
            }
        }
        6 => {
            let (from, to) = (draw.texel(a), draw.texel(b));
            // The bounds are its pixels.
            let slope = |n: usize, span: i32| if span == 0 { 0.0 } else { (to[n] - from[n]) * 16.0 / f64::from(span) };
            let (across, down) = (slope(0, b.x - a.x), slope(1, b.y - a.y));
            let first =
                [from[0] + f64::from(bounds.left * 16 - a.x) / 16.0 * across, from[1] + f64::from(bounds.top * 16 - a.y) / 16.0 * down];
            out.texture = straight([first[0], across, 0.0], [first[1], 0.0, down]);
            (out.z[0], out.rgba, out.fog[0]) = (fixed(f64::from(b.z)), colour(b), b.fog as f32);
        }
        _ => {
            let p = [a, b, c].map(|v| (i64::from(v.x), i64::from(v.y)));
            let area = (p[1].0 - p[0].0) * (p[2].1 - p[0].1) - (p[1].1 - p[0].1) * (p[2].0 - p[0].0);
            if area == 0 {
                return None;
            }
            out.kind = TRIANGLE;
            // Each edge with the inside on its positive side; one that is neither a top edge nor a
            // left one does not have the pixels exactly on it.
            let wound = if area > 0 { p } else { [p[0], p[2], p[1]] };
            for (n, (a, b)) in [(wound[1], wound[2]), (wound[2], wound[0]), (wound[0], wound[1])].into_iter().enumerate() {
                let (dx, dy) = (b.0 - a.0, b.1 - a.1);
                let owns = dy < 0 || (dy == 0 && dx > 0);
                let at = (i64::from(bounds.left) << 4, i64::from(bounds.top) << 4);
                // A pixel adds sixteen times a whole number, so the rest below sixteen decides
                // nothing but for its parts; nor does more than all the pixels add, which stays
                // below 2^30.
                let here = dx * (at.1 - a.1) - dy * (at.0 - a.0);
                out.edge[n] = ((here - i64::from(!owns)) >> 4).clamp(-(1 << 30), 1 << 30) as i32;
                out.rest |= ((here & 15) as u32 | u32::from(!owns) << 4) << (5 * n);
                (out.edge_x[n], out.edge_y[n]) = (-dy as i32, dx as i32);
            }
            // The weights of the second and the third vertex a pixel across and down.
            let one = 16.0 / area as f64;
            let across = [(p[2].1 - p[0].1) as f64 * one, (p[0].1 - p[1].1) as f64 * one];
            let down = [(p[0].0 - p[2].0) as f64 * one, (p[1].0 - p[0].0) as f64 * one];
            let plane = |of: [f64; 3]| {
                let (second, third) = (of[1] - of[0], of[2] - of[0]);
                [of[0], second * across[0] + third * across[1], second * down[0] + third * down[1], 0.0]
            };
            // From the bounds' first pixel on, not from the first vertex.
            let from_first = |[at, x, y, _]: [f64; 4]| {
                [at + f64::from(bounds.left * 16 - a.x) / 16.0 * x + f64::from(bounds.top * 16 - a.y) / 16.0 * y, x, y]
            };
            out.z = from_first(plane([a, b, c].map(|v| f64::from(v.z)))).map(fixed);
            if shade.textured {
                let size = [shade.texture.0 as f64, shade.texture.1 as f64, 1.0];
                let stq = [a, b, c].map(|v| {
                    if shade.fixed_uv {
                        [f64::from(v.uv[0]), f64::from(v.uv[1]), 1.0]
                    } else {
                        [0, 1, 2].map(|n| f64::from(v.stq[n]) * size[n])
                    }
                });
                let q = stq[0][2];
                if q != 0.0 && stq.iter().all(|at| at[2] == q) {
                    // The same distance all over is none.
                    let [s, t] = [0, 1].map(|n| from_first(plane(stq.map(|at| at[n] / q))));
                    out.texture = straight(s, t);
                } else {
                    out.kind |= PERSPECTIVE;
                    out.texture = [0, 1, 2].map(|n| plane(stq.map(|at| at[n])).map(|v| (v as f32).to_bits()));
                }
            }
            if shade.fog {
                out.fog = plane([a, b, c].map(|v| f64::from(v.fog))).map(|v| v as f32);
            }
            out.rgba = colour(c);
            if shade.gouraud {
                for n in 0..4 {
                    let [at, x, y, _] = plane([a, b, c].map(|v| f64::from(v.rgba[n])));
                    // A hair over, for what a whole number falls short by.
                    (out.rgba[n], out.rgba_x[n], out.rgba_y[n]) = (at as f32 + 1.0 / 512.0, x as f32, y as f32);
                }
            }
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shader_has_the_hosts_layouts() {
        assert_eq!((size_of::<Tile>(), size_of::<Shape>(), size_of::<State>()), (48, 240, 96));
        assert_eq!((std::mem::offset_of!(Shape, z), std::mem::offset_of!(Shape, texture)), (48, 80));
    }
}
