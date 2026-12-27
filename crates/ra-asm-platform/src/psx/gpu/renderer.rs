//! The PlayStation's drawing on the host's graphics processor, by a compute shader over a copy of
//! the video memory (`gpu/pixels.wgsl`).
//!
//! Which pixels a primitive covers is worked out here, a row at a time, since the time it keeps the
//! console's GPU busy is counted by them; what each pixel becomes is the shader's. Everything that
//! writes to the video memory is a shape in the order it came: primitives, fills, copies and the
//! images the program loads, so the copy there always holds the whole of it. Shapes join a batch
//! for as long as none reads what another writes, and a workgroup draws a tile of the batch.
//!
//! The host's copy lags behind where something was drawn: [`Renderer::fetch`] brings a part of it
//! up to date before the console reads it.
//!
//! With a `scale`, every batch is drawn once more into a copy of the video memory that is so many
//! times as large (`gpu/detail.wgsl`), which [`Renderer::picture`] shows a part of. The console
//! never sees that one.

use std::sync::Arc;

use super::{Plane, Shade, Texture, VRAM_HEIGHT, VRAM_WIDTH, Vertex, wide};
use crate::host::Frame;
use crate::raster::Rect;
use crate::vulkan::{Buffer, Commands, Device, Kernel, Use};

/// A tile's pixels across and down, as a power of two, and the tiles in a row of the memory.
const TILE: i32 = 3;
const COLUMNS: usize = VRAM_WIDTH >> TILE;
const TILES: usize = COLUMNS * (VRAM_HEIGHT >> TILE);
/// The bytes of the video memory, and of a row of it.
const MEMORY: usize = 2 * VRAM_WIDTH * VRAM_HEIGHT;
const ROW: usize = 2 * VRAM_WIDTH;
/// The submissions that may be on their way at once.
const SLOTS: usize = 3;
/// The bytes a submission has room for, and those from which it is given.
const ROOM: usize = 16 << 20;
const ENOUGH: usize = 4 << 20;
/// The shapes that are worth a submission of their own.
const WORTH: usize = 256;
/// What a part of a buffer starts at a multiple of.
const ALIGN: usize = 256;

/// The flags of a shape, as the shader has them; the blending is in bits 8 and 9, the texture's
/// depth in bits 10 and 11.
const TEXTURED: u32 = 1;
const RAW: u32 = 2;
const SEMI: u32 = 4;
const DITHER: u32 = 8;
const SET_MASK: u32 = 16;
const CHECK_MASK: u32 = 32;
const LOAD: u32 = 64;
const COPY: u32 = 128;
/// Its corners are before its rows, for the larger copy.
const TRIANGLE: u32 = 4096;
const CORNERS: usize = 9;

/// The most pixels of the larger copy across one of the console's, and the largest picture.
const MOST: usize = 8;
const PICTURE: usize = 640 * 512;

/// The rows of a shape that has every pixel of its bounds.
const WHOLE: u32 = u32::MAX;

/// A tile of a batch, as the shader has it.
#[repr(C)]
#[derive(Clone, Copy)]
struct Tile {
    at: [u32; 2],
    first: u32,
    count: u32,
}

/// Something that writes pixels, as the shader has it.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Shape {
    bounds: [i32; 4],
    origin: [i32; 2],
    rows: u32,
    flags: u32,
    value: [u32; 4],
    value_x: [u32; 4],
    value_y: [u32; 4],
    v: [u32; 3],
    data: u32,
    page: [u32; 2],
    keep: u32,
    set: u32,
}

/// The bytes of values without padding.
fn bytes_of<T: Copy>(values: &[T]) -> &[u8] {
    // SAFETY: the types given here are numbers from end to end.
    unsafe { std::slice::from_raw_parts(values.as_ptr().cast(), size_of_val(values)) }
}

/// The parts of the rectangle at `x`, `y` once it goes round the memory's edges.
pub(super) fn wrapped(x: i32, y: i32, width: i32, height: i32) -> impl Iterator<Item = Rect> {
    let split = |at: i32, size: i32, whole: i32| {
        let at = at.rem_euclid(whole);
        let first = size.min(whole - at);
        [(at, at + first), (0, size - first)]
    };
    let (across, down) = (split(x, width, VRAM_WIDTH as i32), split(y, height, VRAM_HEIGHT as i32));
    down.into_iter()
        .flat_map(move |(top, bottom)| across.map(|(left, right)| Rect::new(left, top, right, bottom)))
        .filter(|rect| !rect.is_empty())
}

/// Parts of the video memory, by blocks of 32 by 8 pixels: a word a row of them.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Blocks([u32; VRAM_HEIGHT / 8]);

impl Default for Blocks {
    fn default() -> Self {
        Self([0; VRAM_HEIGHT / 8])
    }
}

impl Blocks {
    pub(super) fn of(rects: impl IntoIterator<Item = Rect>) -> Self {
        let mut blocks = Self::default();
        rects.into_iter().for_each(|rect| blocks.add(rect));
        blocks
    }

    /// Adds every block that has a pixel of `rect`, which lies in the memory.
    fn add(&mut self, rect: Rect) {
        if !rect.is_empty() {
            let columns = Self::columns(rect.left / 32, (rect.right + 31) / 32);
            self.0[rect.top as usize / 8..(rect.bottom as usize).div_ceil(8)].iter_mut().for_each(|row| *row |= columns);
        }
    }

    /// Takes away every block that is in `rect` whole.
    fn remove_within(&mut self, rect: Rect) {
        let (left, right) = ((rect.left + 31) / 32, rect.right / 32);
        let (top, bottom) = ((rect.top + 7) / 8, rect.bottom / 8);
        if left < right && top < bottom {
            let columns = Self::columns(left, right);
            self.0[top as usize..bottom as usize].iter_mut().for_each(|row| *row &= !columns);
        }
    }

    fn columns(from: i32, to: i32) -> u32 {
        (((1u64 << to) - 1) & !((1u64 << from) - 1)) as u32
    }

    fn meets(&self, other: &Self) -> bool {
        self.0.iter().zip(&other.0).any(|(a, b)| a & b != 0)
    }

    fn join(&mut self, other: &Self) {
        self.0.iter_mut().zip(&other.0).for_each(|(a, b)| *a |= b);
    }
}

/// A primitive: the pixels it covers and what each is made from.
pub(super) struct Primitive<'a> {
    /// Its rows, in any order: the row, its first pixel and the one after its last. None are empty.
    pub(super) rows: &'a [(i32, i32, i32)],
    /// It has every pixel between its first row and its last, which are all it names.
    pub(super) whole: bool,
    pub(super) rgb: [Plane; 3],
    pub(super) uv: [Plane; 2],
    pub(super) shade: Shade,
    /// The drawing mode, and how the mask is used.
    pub(super) mode: u32,
    pub(super) set_mask: bool,
    pub(super) check_mask: bool,
    pub(super) window: [u32; 4],
    /// A triangle's corners, and the drawing area its rows were cut to.
    pub(super) corners: Option<[Vertex; 3]>,
    pub(super) area: Rect,
}

impl Primitive<'_> {
    /// The part of the drawing area a triangle's corners span.
    fn span(&self, corners: &[Vertex; 3]) -> Rect {
        let ([a, b, c], area) = (corners, self.area);
        let least = |of: fn(&Vertex) -> i32| of(a).min(of(b)).min(of(c));
        let most = |of: fn(&Vertex) -> i32| of(a).max(of(b)).max(of(c));
        Rect::new(least(|v| v.x), least(|v| v.y), most(|v| v.x), most(|v| v.y)).intersect(area)
    }

    pub(super) fn bounds(&self) -> Rect {
        let first = Rect::new(i32::MAX, i32::MAX, i32::MIN, i32::MIN);
        self.rows
            .iter()
            .fold(first, |all, &(y, from, to)| Rect::new(all.left.min(from), all.top.min(y), all.right.max(to), all.bottom.max(y + 1)))
    }

    /// The lowest and the highest value a texture coordinate has on the primitive.
    fn reach(&self, plane: &Plane) -> (i32, i32) {
        let at = |x: i32, y: i32| {
            let step = |slope: u32, by: i32| i64::from(slope as i32) * i64::from(by);
            i64::from(plane.at) + step(plane.dx, x - plane.origin.0) + step(plane.dy, y - plane.origin.1)
        };
        // It goes evenly along a row, so a row's ends have its lowest and its highest.
        let ends = self.rows.iter().flat_map(|&(y, from, to)| [at(from, y), at(to - 1, y)]);
        let (low, high) = ends.fold((i64::MAX, i64::MIN), |(low, high), v| (low.min(v), high.max(v)));
        // One that goes round has all of them.
        if low < 0 || high >= 1 << 32 { (0, 255) } else { ((low >> 24) as i32, (high >> 24) as i32) }
    }

    /// Where in the memory the primitive's texels may be.
    fn texels(&self, texture: &Texture) -> impl Iterator<Item = Rect> + use<> {
        self.texels_in(texture, [self.reach(&self.uv[0]), self.reach(&self.uv[1])])
    }

    /// As [`Self::texels`], for all between a triangle's corners.
    fn texels_between(&self, texture: &Texture, corners: &[Vertex; 3]) -> impl Iterator<Item = Rect> + use<> {
        let reach = |n: usize| {
            let [a, b, c] = corners.map(|v| v.uv[n]);
            (a.min(b).min(c), a.max(b).max(c))
        };
        self.texels_in(texture, [reach(0), reach(1)])
    }

    fn texels_in(&self, texture: &Texture, reach: [(i32, i32); 2]) -> impl Iterator<Item = Rect> + use<> {
        let windowed = self.window[0] | self.window[1] != 0;
        let [(left, right), (top, bottom)] = if windowed { [(0, 255); 2] } else { reach };
        let shift = 2u32.saturating_sub(texture.depth);
        let (left, right) = (left >> shift, right >> shift);
        wrapped(texture.page.0 as i32 + left, texture.page.1 as i32 + top, right - left + 1, bottom - top + 1)
    }
}

/// The first column and the one after the last that a triangle has anything of between two rows,
/// edges and all: what the larger copy may draw there.
fn band(corners: &[(i32, i32); 3], top: i32, bottom: i32) -> (i32, i32) {
    let (mut low, mut high) = (f64::MAX, f64::MIN);
    let mut meet = |x: f64| (low, high) = (low.min(x), high.max(x));
    for (n, &a) in corners.iter().enumerate() {
        let b = corners[(n + 1) % 3];
        if (top..=bottom).contains(&a.1) {
            meet(f64::from(a.0));
        }
        for row in [top, bottom] {
            if (a.1 < row) != (b.1 < row) {
                meet(f64::from(a.0) + f64::from(b.0 - a.0) * f64::from(row - a.1) / f64::from(b.1 - a.1));
            }
        }
    }
    if low > high { (0, 0) } else { (low.floor() as i32, high.ceil() as i32 + 1) }
}

/// The larger copy of the video memory, and what draws it.
struct Detail {
    scale: usize,
    draw: Kernel,
    memory: Buffer,
    download: Buffer,
    /// The last picture, where in the video memory it is, and what was drawn since.
    shown: Frame,
    of: Option<[usize; 4]>,
    since: Blocks,
}

impl Detail {
    fn new(device: &Arc<Device>, scale: usize) -> Result<Self, String> {
        let area = scale * scale;
        Ok(Self {
            scale,
            draw: Kernel::new(device, include_bytes!(concat!(env!("OUT_DIR"), "/detail.spv")), 7)?,
            memory: Buffer::new(device, MEMORY * area, Use::Shaders)?,
            download: Buffer::new(device, 2 * PICTURE * area, Use::Download)?,
            shown: Frame::default(),
            of: None,
            since: Blocks::default(),
        })
    }
}

/// What a submission brings back for the host.
enum Wanted<'a> {
    Nothing,
    /// The rows of blocks of the video memory.
    Blocks(&'a Blocks),
    /// Parts of the larger copy: where from, where to, how many bytes.
    Picture(&'a [(usize, usize, usize)]),
}

/// A submission's data.
#[derive(Default)]
struct Work {
    /// The tiles of each batch: the first and how many.
    batches: Vec<(u32, u32)>,
    tiles: Vec<Tile>,
    list: Vec<u32>,
    shapes: Vec<Shape>,
    rows: Vec<u32>,
    /// The palettes and the loads' pixels, two to a word.
    data: Vec<u32>,
}

impl Work {
    fn size(&self) -> usize {
        size_of_val(&*self.tiles) + size_of_val(&*self.shapes) + 4 * (self.list.len() + self.rows.len() + self.data.len())
    }

    fn clear(&mut self) {
        self.batches.clear();
        self.tiles.clear();
        self.list.clear();
        self.shapes.clear();
        self.rows.clear();
        self.data.clear();
    }

    /// Adds `pixels` to the data: the first one's word.
    fn put(&mut self, pixels: impl ExactSizeIterator<Item = u16>) -> u32 {
        let first = self.data.len();
        self.data.resize(first + pixels.len().div_ceil(2), 0);
        for (n, pixel) in pixels.enumerate() {
            self.data[first + n / 2] |= u32::from(pixel) << (16 * (n & 1));
        }
        first as u32
    }
}

/// The shapes that are drawn at once.
#[derive(Default)]
struct Batch {
    reads: Blocks,
    writes: Blocks,
    /// The tile and the shape of each part.
    parts: Vec<(u32, u32)>,
}

struct Slot {
    commands: Commands,
    upload: Buffer,
}

pub(super) struct Renderer {
    // What the commands use goes after them.
    slots: Vec<Slot>,
    at: usize,
    draw: Kernel,
    memory: Buffer,
    data: Buffer,
    download: Buffer,
    detail: Option<Detail>,
    device: Arc<Device>,
    work: Work,
    batch: Batch,
    /// Where the host's copy of the video memory is older.
    newer: Blocks,
    /// The place of the palette cache's colours in the work, and how many of them are there.
    pub(super) palette: Option<(u32, usize)>,
    /// The parts of each tile of a batch, while they are put in order.
    counts: Vec<u32>,
}

/// The renderer's work cannot go on, nor can the memory it has be had back.
fn sound<T>(result: Result<T, String>) -> T {
    result.unwrap_or_else(|why| panic!("the Vulkan renderer: {why}"))
}

impl Renderer {
    /// A renderer whose video memory starts as `vram`, and that draws a copy `scale` times as large
    /// as well when that is more than one: an even number, up to [`MOST`].
    pub(super) fn new(vram: &[u16], scale: usize) -> Result<Self, String> {
        let device = Device::open()?;
        // A row of a picture starts at a whole word when the scale is even.
        let scale = scale.min(MOST) & !1;
        let detail = if scale > 1 { Some(Detail::new(&device, scale)?) } else { None };
        let slot = || Ok::<_, String>(Slot { commands: Commands::new(&device)?, upload: Buffer::new(&device, ROOM, Use::Upload)? });
        let mut renderer = Self {
            slots: (0..SLOTS).map(|_| slot()).collect::<Result<_, _>>()?,
            at: 0,
            draw: Kernel::new(&device, include_bytes!(concat!(env!("OUT_DIR"), "/pixels.spv")), 6)?,
            memory: Buffer::new(&device, MEMORY, Use::Shaders)?,
            data: Buffer::new(&device, ROOM, Use::Shaders)?,
            download: Buffer::new(&device, MEMORY, Use::Download)?,
            detail,
            device,
            work: Work::default(),
            batch: Batch::default(),
            newer: Blocks::default(),
            palette: None,
            counts: vec![0; TILES],
        };
        renderer.restore([Rect::new(0, 0, VRAM_WIDTH as i32, VRAM_HEIGHT as i32)], vram);
        Ok(renderer)
    }

    /// The graphics processor's name.
    pub(super) fn name(&self) -> &str {
        &self.device.name
    }

    // region Shapes

    /// Has the primitive drawn, but for one that reads what it writes, which only the console's
    /// own order gets right: `Err` with the parts of the memory the software renderer needs.
    pub(super) fn draw(&mut self, primitive: &Primitive, palette: &[u16; 256]) -> Result<(), Blocks> {
        let (shade, mode) = (primitive.shade, primitive.mode);
        let covered = primitive.bounds();
        // The larger copy has pixels of a triangle the console has none of.
        let corners = primitive.corners.as_ref().filter(|_| self.detail.is_some());
        let bounds = corners.map_or(covered, |corners| primitive.span(corners));
        if bounds.is_empty() {
            return Ok(());
        }
        let texture = Texture::new(mode, primitive.window);
        let mut reads = Blocks::default();
        let mut shape = Shape { bounds: [bounds.left, bounds.top, bounds.right, bounds.bottom], ..Shape::default() };
        shape.flags = [
            (shade.textured, TEXTURED),
            (shade.raw, RAW),
            (shade.semi, SEMI),
            (shade.dither && mode & 0x200 != 0, DITHER),
            (primitive.set_mask, SET_MASK),
            (primitive.check_mask, CHECK_MASK),
        ]
        .iter()
        .fold(((mode >> 5) & 3) << 8 | texture.depth << 10, |all, (on, flag)| if *on { all | flag } else { all });
        if shade.textured {
            // A word is written whole, so a texel beside a pixel is in its way as well.
            if !covered.is_empty() {
                let words = Rect::new(covered.left & !1, covered.top, (covered.right + 1) & !1, covered.bottom);
                let overlaps = primitive.texels(&texture).any(|part| !part.intersect(words).is_empty());
                reads = Blocks::of(primitive.texels(&texture));
                if overlaps {
                    reads.add(covered);
                    return Err(reads);
                }
            }
            if let Some(corners) = corners {
                reads.join(&Blocks::of(primitive.texels_between(&texture, corners)));
            }
        }
        self.make_room(&reads, &Blocks::of([bounds]));
        if shade.textured {
            if texture.depth < 2 {
                let wanted = if texture.depth == 0 { 16 } else { 256 };
                let held = self.palette.filter(|(_, count)| *count >= wanted);
                shape.data = held.unwrap_or_else(|| (self.work.put(palette[..wanted].iter().copied()), wanted)).0;
                self.palette = held.or(Some((shape.data, wanted)));
            }
            shape.page = [texture.page.0 as u32, texture.page.1 as u32];
            shape.keep = texture.keep[0] & 0xff | (texture.keep[1] & 0xff) << 8;
            shape.set = texture.set[0] & 0xff | (texture.set[1] & 0xff) << 8;
        }
        // Every plane starts from the same vertex.
        let ([r, g, b], [u, v]) = (primitive.rgb, primitive.uv);
        shape.origin = [r.origin.0, r.origin.1];
        shape.value = [r.at, g.at, b.at, u.at];
        shape.value_x = [r.dx, g.dx, b.dx, u.dx];
        shape.value_y = [r.dy, g.dy, b.dy, u.dy];
        shape.v = [v.at, v.dx, v.dy];
        shape.rows = WHOLE;
        if !primitive.whole {
            if let Some(corners) = corners {
                shape.flags |= TRIANGLE;
                for v in corners {
                    let place = v.x as u32 & 0xffff | (v.y as u32) << 16;
                    let rgb = v.rgb[0] as u32 | (v.rgb[1] as u32) << 8 | (v.rgb[2] as u32) << 16;
                    self.work.rows.extend([place, rgb, v.uv[0] as u32 | (v.uv[1] as u32) << 8]);
                }
            }
            let first = self.work.rows.len();
            self.work.rows.resize(first + (bounds.bottom - bounds.top) as usize, 0);
            for &(y, from, to) in primitive.rows {
                self.work.rows[first + (y - bounds.top) as usize] = from as u32 | (to as u32) << 16;
            }
            shape.rows = first as u32;
        }
        self.newer.add(covered);
        self.add(shape);
        Ok(())
    }

    /// Fills a rectangle, which may go round the memory's edges, with a colour.
    pub(super) fn fill(&mut self, rgb: [i32; 3], (x, y): (i32, i32), (width, height): (i32, i32)) {
        for rect in wrapped(x, y, width, height) {
            self.make_room(&Blocks::default(), &Blocks::of([rect]));
            let [r, g, b] = rgb.map(|c| (c as u32) << 24);
            self.newer.add(rect);
            self.add(Shape {
                bounds: [rect.left, rect.top, rect.right, rect.bottom],
                rows: WHOLE,
                value: [r, g, b, 0],
                ..Shape::default()
            });
        }
    }

    /// Copies a rectangle of the memory to another place of it, but for one that lies over itself:
    /// `Err` with the parts the software renderer needs.
    pub(super) fn copy(&mut self, from: (i32, i32), to: (i32, i32), (width, height): (i32, i32), masks: u32) -> Result<(), Blocks> {
        let parts = |(x, y): (i32, i32)| wrapped(x, y, width, height);
        let words = |rect: Rect| Rect::new(rect.left & !1, rect.top, (rect.right + 1) & !1, rect.bottom);
        let reads = Blocks::of(parts(from));
        if parts(to).any(|to| parts(from).any(|from| !words(to).intersect(from).is_empty())) {
            let mut both = reads;
            both.join(&Blocks::of(parts(to)));
            return Err(both);
        }
        for rect in parts(to) {
            self.make_room(&reads, &Blocks::of([rect]));
            self.newer.add(rect);
            self.add(Shape {
                bounds: [rect.left, rect.top, rect.right, rect.bottom],
                origin: [to.0, to.1],
                rows: WHOLE,
                flags: COPY | masks,
                value: [from.0 as u32, from.1 as u32, 0, 0],
                ..Shape::default()
            });
        }
        Ok(())
    }

    /// The flags of a copy or a load that sets the mask bit, and leaves pixels that have it.
    pub(super) fn masks(set: bool, check: bool) -> u32 {
        u32::from(set) * SET_MASK | u32::from(check) * CHECK_MASK
    }

    /// Pixels the program loads, which the host has in its copy already: the rectangle's from the
    /// pixel `first` of it on.
    pub(super) fn load(&mut self, (x, y): (i32, i32), (width, height): (i32, i32), first: usize, pixels: &[u16], masks: u32) {
        let (mut at, mut rest) = (first as i32, pixels);
        while !rest.is_empty() {
            // The rest of a row, or as many whole ones as there are.
            let (column, row) = (at % width, at / width);
            let whole = column == 0 && rest.len() as i32 >= width;
            let (across, down) =
                if whole { (width, (rest.len() as i32 / width).min(height - row)) } else { ((width - column).min(rest.len() as i32), 1) };
            let count = (across * down) as usize;
            self.block((x + column, y + row), (across, down), &rest[..count], masks);
            rest = &rest[count..];
            at += count as i32;
        }
    }

    fn block(&mut self, (x, y): (i32, i32), (width, height): (i32, i32), pixels: &[u16], masks: u32) {
        let mut data = None;
        for rect in wrapped(x, y, width, height) {
            let submitted = self.make_room(&Blocks::default(), &Blocks::of([rect]));
            if data.is_none() || submitted {
                data = Some(2 * self.work.put(pixels.iter().copied()));
            }
            if masks & CHECK_MASK == 0 {
                self.newer.remove_within(rect);
            }
            self.add(Shape {
                bounds: [rect.left, rect.top, rect.right, rect.bottom],
                origin: [x, y],
                rows: WHOLE,
                flags: LOAD | masks,
                value: [width as u32, 0, 0, 0],
                data: data.unwrap_or(0),
                ..Shape::default()
            });
        }
    }

    /// Gives parts of the memory as the host has them, which nothing here is newer than.
    pub(super) fn restore(&mut self, rects: impl IntoIterator<Item = Rect>, vram: &[u16]) {
        for rect in rects {
            let (left, right) = (rect.left as usize, rect.right as usize);
            let pixels: Vec<u16> = (rect.top as usize..rect.bottom as usize)
                .flat_map(|y| &vram[y * VRAM_WIDTH + left..y * VRAM_WIDTH + right])
                .copied()
                .collect();
            self.block((rect.left, rect.top), (rect.right - rect.left, rect.bottom - rect.top), &pixels, 0);
        }
    }

    /// Ends the batch where a shape cannot join it, and gives what there is once that is enough:
    /// whether it did.
    fn make_room(&mut self, reads: &Blocks, writes: &Blocks) -> bool {
        if self.batch.writes.meets(reads) || self.batch.reads.meets(writes) {
            self.close();
        }
        let enough = self.work.size() + 4 * self.batch.parts.len() > ENOUGH;
        // One that has nothing to do need not wait for the blank.
        let submitted = enough || self.work.shapes.len() >= WORTH && self.slots[self.at].commands.is_done();
        if submitted {
            self.submit(&Wanted::Nothing);
        }
        self.batch.reads.join(reads);
        self.batch.writes.join(writes);
        submitted
    }

    /// Adds the shape to the tiles it has pixels in.
    fn add(&mut self, shape: Shape) {
        let number = self.work.shapes.len() as u32;
        let [left, top, right, bottom] = shape.bounds;
        if let Some(detail) = &mut self.detail {
            detail.since.add(Rect::new(left, top, right, bottom));
        }
        let corners = (shape.flags & TRIANGLE != 0).then(|| {
            let words = &self.work.rows[shape.rows as usize - CORNERS..];
            [0, 3, 6].map(|n| (i32::from(words[n] as i16), words[n] as i32 >> 16))
        });
        for row in top >> TILE..=(bottom - 1) >> TILE {
            let (mut from, mut to) = (left, right);
            if let Some(corners) = &corners {
                let (low, high) = band(corners, (row << TILE).max(top), ((row + 1) << TILE).min(bottom));
                (from, to) = (low.max(left), high.min(right));
            } else if shape.rows != WHOLE {
                let part = (row << TILE).max(top) - top..((row + 1) << TILE).min(bottom) - top;
                let rows = &self.work.rows[shape.rows as usize + part.start as usize..shape.rows as usize + part.end as usize];
                let held = rows.iter().filter(|row| **row != 0);
                (from, to) = held.fold((right, left), |(from, to), row| (from.min((row & 0xffff) as i32), to.max((row >> 16) as i32)));
            }
            if from < to {
                let first = row as u32 * COLUMNS as u32;
                self.batch.parts.extend((from >> TILE..=(to - 1) >> TILE).map(|column| (first + column as u32, number)));
            }
        }
        self.work.shapes.push(shape);
    }

    // endregion

    // region What the graphics processor is given

    /// Ends the batch: its parts by tile, each tile's in the shapes' order.
    fn close(&mut self) {
        let mut batch = std::mem::take(&mut self.batch);
        let work = &mut self.work;
        let first_tile = work.tiles.len();
        for (tile, _) in &batch.parts {
            self.counts[*tile as usize] += 1;
        }
        let mut first = work.list.len() as u32;
        for (tile, count) in self.counts.iter_mut().enumerate().filter(|(_, count)| **count != 0) {
            let at = [(tile % COLUMNS) << TILE, tile / COLUMNS << TILE].map(|at| at as u32);
            work.tiles.push(Tile { at, first, count: *count });
            first += std::mem::replace(count, first);
        }
        work.list.resize(first as usize, 0);
        for (tile, number) in &batch.parts {
            let at = &mut self.counts[*tile as usize];
            work.list[*at as usize] = *number;
            *at += 1;
        }
        self.counts.fill(0);
        if work.tiles.len() > first_tile {
            work.batches.push((first_tile as u32, (work.tiles.len() - first_tile) as u32));
        }
        // Its room is the next one's.
        batch.parts.clear();
        self.batch.parts = batch.parts;
    }

    /// Brings the host's copy of `blocks` up to date with all that was drawn.
    pub(super) fn fetch(&mut self, blocks: &Blocks, vram: &mut [u16]) {
        if !self.newer.meets(blocks) {
            return;
        }
        let wanted = Blocks(std::array::from_fn(|n| self.newer.0[n] & blocks.0[n]));
        self.submit(&Wanted::Blocks(&wanted));
        sound(self.slots[self.at].commands.wait());
        for (row, columns) in wanted.0.iter().enumerate().filter(|(_, columns)| **columns != 0) {
            for y in 8 * row..8 * row + 8 {
                let words = self.download.words(y * ROW, ROW / 4);
                for column in (0..32).filter(|column| columns >> column & 1 != 0) {
                    let host = vram[y * VRAM_WIDTH + 32 * column..][..32].as_chunks_mut::<2>().0;
                    for (pair, word) in host.iter_mut().zip(&words[16 * column..]) {
                        *pair = [*word as u16, (word >> 16) as u16];
                    }
                }
            }
            self.newer.0[row] &= !columns;
        }
    }

    /// As [`Self::fetch`], for all of it.
    pub(super) fn fetch_all(&mut self, vram: &mut [u16]) {
        self.fetch(&Blocks([u32::MAX; VRAM_HEIGHT / 8]), vram);
    }

    /// What [`Self::picture`] had last.
    pub(super) fn shown(&self) -> Option<&Frame> {
        self.detail.as_ref().map(|detail| &detail.shown)
    }

    /// Has [`Self::shown`] be the part of the video memory at `x`, `y`, which may go round its edges,
    /// as the larger copy has it: whether there is one.
    pub(super) fn picture(&mut self, (x, y): (usize, usize), (width, height): (usize, usize)) -> bool {
        let Some(scale) = self.detail.as_ref().map(|detail| detail.scale) else { return false };
        let (across, down, stride) = (width * scale, height * scale, ROW * scale);
        if width * height > PICTURE || width > VRAM_WIDTH || height > VRAM_HEIGHT {
            return false;
        }
        // A program shows most of its pictures more than once.
        let of = Some([x, y, width, height]);
        let there = Blocks::of(wrapped(x as i32, y as i32, width as i32, height as i32));
        if self.detail.as_ref().is_some_and(|detail| detail.of == of && !detail.since.meets(&there)) {
            return true;
        }
        let mut parts = Vec::with_capacity(2 * down);
        for row in 0..down {
            let from = (y * scale + row) % (VRAM_HEIGHT * scale) * stride;
            let first = across.min((VRAM_WIDTH - x) * scale);
            parts.push((from + 2 * x * scale, 2 * row * across, 2 * first));
            if first < across {
                parts.push((from, 2 * (row * across + first), 2 * (across - first)));
            }
        }
        self.submit(&Wanted::Picture(&parts));
        sound(self.slots[self.at].commands.wait());
        let Some(detail) = &mut self.detail else { return false };
        (detail.of, detail.since) = (of, Blocks::default());
        (detail.shown.width, detail.shown.height) = (across as u32, down as u32);
        detail.shown.pixels.resize(across * down, 0);
        let words = detail.download.words(0, across * down / 2);
        for (pair, word) in detail.shown.pixels.as_chunks_mut::<2>().0.iter_mut().zip(words) {
            *pair = [wide(*word as u16), wide((word >> 16) as u16)];
        }
        true
    }

    /// Gives all there is, and has what is `wanted` copied for the host after it.
    fn submit(&mut self, wanted: &Wanted) {
        self.close();
        sound(self.try_submit(wanted));
        self.work.clear();
        self.palette = None;
    }

    fn try_submit(&mut self, wanted: &Wanted) -> Result<(), String> {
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
            end = (first + bytes.len().max(size_of::<Shape>())).next_multiple_of(ALIGN);
            (first, bytes.len().max(size_of::<Shape>()))
        };
        let parts = [
            put(bytes_of(&work.tiles)),
            put(bytes_of(&work.list)),
            put(bytes_of(&work.shapes)),
            put(bytes_of(&work.rows)),
            put(bytes_of(&work.data)),
        ];
        // The last submission may still read what is there.
        commands.barrier();
        commands.copy(upload, &self.data, &[(0, 0, end)]);
        let part = |n: usize| (&self.data, parts[n].0, parts[n].1);
        let set = commands.bind(&self.draw, &[(&self.memory, 0, MEMORY), part(0), part(1), part(2), part(3), part(4)])?;
        let detail = match &self.detail {
            Some(detail) => {
                let large = (&detail.memory, 0, detail.memory.size);
                let parts = [(&self.memory, 0, MEMORY), part(0), part(1), part(2), part(3), part(4), large];
                Some((detail, commands.bind(&detail.draw, &parts)?))
            }
            None => None,
        };
        for (first, count) in &work.batches {
            commands.barrier();
            commands.run(&self.draw, set, *first, *count);
            // What this one reads of the video memory nothing of the batch writes.
            if let Some((detail, set)) = detail {
                commands.run_times(&detail.draw, set, *first, *count, (detail.scale * detail.scale) as u32);
            }
        }
        match (wanted, &self.detail) {
            (Wanted::Blocks(blocks), _) => {
                commands.barrier();
                let rows = blocks.0.iter().enumerate().filter(|(_, row)| **row != 0);
                let copies: Vec<_> = rows.map(|(n, _)| (n * 8 * ROW, n * 8 * ROW, 8 * ROW)).collect();
                commands.copy(&self.memory, &self.download, &copies);
            }
            (Wanted::Picture(parts), Some(detail)) => {
                commands.barrier();
                commands.copy(&detail.memory, &detail.download, parts);
            }
            _ => {}
        }
        commands.give()
    }

    // endregion
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shader_has_the_hosts_layouts() {
        assert_eq!((size_of::<Tile>(), size_of::<Shape>()), (16, 112));
        assert_eq!((std::mem::offset_of!(Shape, value), std::mem::offset_of!(Shape, v), std::mem::offset_of!(Shape, page)), (32, 80, 96));
    }

    #[test]
    fn a_rectangle_past_the_edges_goes_round() {
        let parts: Vec<Rect> = wrapped(1020, 510, 8, 4).collect();
        assert_eq!(parts, [Rect::new(1020, 510, 1024, 512), Rect::new(0, 510, 4, 512), Rect::new(1020, 0, 1024, 2), Rect::new(0, 0, 4, 2)]);
    }

    #[test]
    fn a_band_of_a_triangle_is_as_wide_as_its_edges_are_there() {
        let corners = [(0, 0), (100, 0), (0, 100)];
        assert_eq!(band(&corners, 0, 8), (0, 101));
        assert_eq!(band(&corners, 48, 56), (0, 53));
        assert_eq!(band(&corners, 96, 100), (0, 5));
        assert_eq!(band(&corners, 104, 112), (0, 0));
    }

    #[test]
    fn only_blocks_covered_whole_are_taken_away() {
        let mut blocks = Blocks::of([Rect::new(0, 0, 96, 24)]);
        blocks.remove_within(Rect::new(16, 0, 96, 20));
        assert_eq!(blocks.0[..4], [0b001, 0b001, 0b111, 0]);
        assert_eq!(Blocks::of([Rect::new(992, 504, 1024, 512)]).0[63], 1 << 31);
    }
}
