//! The chip's drawing on the host's graphics processor, with Vulkan.
//!
//! A picture that is drawn to is kept by the graphics processor, and so is a texture. A pixel's
//! program is made into a shader ([`super::shade`]), which is kept in a folder from one run to
//! the next, so a program met before costs nothing to meet again; the vertices are placed by the
//! host, as they are without this.
//!
//! The console's memory and the graphics processor's pictures are brought together only where one
//! needs the other. A picture drawn to is newer there than in the memory until something reads
//! the memory: the display, a copy, a texture that is only a part of it. A texture that is exactly
//! such a picture is read where it is, and nothing is copied. A texture in the memory is sent when
//! its bytes are not the ones sent before.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use ash::vk;

use super::draw::{self, FLOATS, Four, HALVES, Pass, SMALL, Sampler, Vertex};
use super::memory::Memory;
use super::place::{self, Plan};
use super::shade;
use crate::vulkan::raster::{self, Frame, Image, Made, Mix, Module, Painter, Pipeline, Sets, Shader, Target};
use crate::vulkan::{Buffer, Device, Use};

/// The file, in the folder shaders are kept in, of what the graphics processor made of them.
const KEPT: &str = "made.bin";
/// How many shapes wait to be drawn at the most before the graphics processor is given them.
const WAITING: u32 = 4096;

/// The bytes of vertices, numbers and texels that can wait to be drawn with, and of a picture
/// that can be read back.
const ROOM: usize = 96 << 20;
const BACK: usize = 72 << 20;
/// What every part of the first of these starts at a multiple of.
const ALIGN: usize = 256;
/// The most textures and pictures kept before all are let go of.
const TEXTURES: usize = 1024;
const SURFACES: usize = 64;

/// Which of a picture's two copies is the newer.
#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Same,
    /// The graphics processor's.
    Newer,
    /// The memory's.
    Older,
}

/// A picture that is drawn to.
struct Surface {
    at: u32,
    pitch: u32,
    form: u32,
    size: [u32; 2],
    image: Image,
    frame: Frame,
    state: State,
}

impl Surface {
    /// Where in this picture a texture is, if it is all in it, in rows as this is, and the
    /// graphics processor has the newer pixels: how far across and down.
    fn within(&self, texture: &Sampler) -> Option<[u32; 2]> {
        if self.state != State::Newer || texture.at < self.at || !texture.rows {
            return None;
        }
        let (each, from) = (draw::pixel_size(self.form), texture.at - self.at);
        // A texture whose texels are not as large as the picture's pixels is of the same bytes
        // read another way, which only the memory gives.
        let texel = match texture.form {
            0x84 => 2,
            0x85 => 4,
            0x9a => 8,
            0x9b => 16,
            _ => 0,
        };
        if texel != each {
            return None;
        }
        let (across, down) = (from % self.pitch, from / self.pitch);
        let fits = across % each == 0 && across / each + texture.width <= self.size[0] && down + texture.height <= self.size[1];
        (fits && (texture.height == 1 || texture.pitch == self.pitch)).then_some([across / each, down])
    }

    fn is_over(&self, at: u32, length: u32) -> bool {
        let (from, to) = (u64::from(self.at), u64::from(self.at) + u64::from(self.pitch) * u64::from(self.size[1]));
        u64::from(at) < to && from < u64::from(at) + u64::from(length)
    }
}

/// What tells one texture in the memory from another.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Kind {
    at: u32,
    form: u32,
    size: [u32; 2],
    pitch: u32,
    rows: bool,
}

struct Texture {
    image: Image,
    /// Of the bytes it was made of, and the turn of commands they were last looked at in.
    hash: u64,
    turn: u64,
}

/// A shape's vertices.
pub(super) enum Points<'a> {
    /// Placed by the host.
    Placed(&'a [Vertex]),
    /// To be placed by their program: each vertex's own numbers one after the other, four parts
    /// of four bytes each in the order the program's plan has them, with the numbers the program
    /// reads by name and the bits its jumps ask about.
    Given { plan: &'a Plan, inputs: &'a [u8], numbers: &'a [Four], branches: u32 },
}

/// What tells one way of drawing from another, past the shader's numbers and textures.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Look {
    program: (u64, u64),
    form: u32,
    mix: Option<([u32; 4], [u32; 2])>,
    write: [bool; 4],
}

/// What tells one thing said of what a shader reads from another: the shader, how many bytes
/// its pixel's numbers and its vertex's are, and its textures with how each is read.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Said {
    program: (u64, u64),
    sizes: [usize; 2],
    read: [(vk::ImageView, vk::Sampler); 16],
}

/// Which of a shape's vertices its triangles are made of, three each.
#[derive(Clone, Copy)]
pub(super) enum Corners<'a> {
    /// The numbers of the vertices, among those given.
    Named(&'a [u32]),
    /// Those of a shape of a kind with so many vertices, given in the order the shape has them.
    Run(u32, u32),
}

/// The renderer. What waits on the graphics processor is first, to be let go of first.
pub struct Gpu {
    /// The window the display's picture is shown in, once there is one, or why it is not.
    #[cfg(windows)]
    screen: Option<Result<crate::vulkan::present::Screen, String>>,
    /// The commands being written, and those the graphics processor was given last.
    painter: Painter,
    other: Painter,
    /// How many shapes the commands not yet given draw.
    waiting: u32,
    sets: Sets,
    said: HashMap<Said, vk::DescriptorSet>,
    /// What the graphics processor makes of shaders, kept in the folder between runs, and
    /// whether this run added to it.
    kept: Made,
    added: bool,
    pipelines: HashMap<Look, Pipeline>,
    /// For each kind of shape, the corners of one whose vertices are in order, for so many
    /// vertices: a shape of fewer has the first of the same corners.
    runs: HashMap<u32, (Buffer, u32)>,
    /// The shaders of one kind each, by the names of the files they are kept in, and those
    /// put together, by the shapes of the pixel's program and the vertex's.
    modules: HashMap<String, Result<Arc<Module>, String>>,
    programs: HashMap<(u64, u64), Arc<Shader>>,
    surfaces: Vec<Surface>,
    textures: HashMap<Kind, Texture>,
    samplers: HashMap<(u32, u32, bool), raster::Sampler>,
    targets: HashMap<u32, Target>,
    blank: Image,
    staging: Buffer,
    used: usize,
    back: Buffer,
    device: Arc<Device>,
    /// The picture being drawn to, if commands to draw to one were started.
    open: Option<usize>,
    scratch: Vec<u8>,
    /// The bytes of a shape's numbers, the pixel's and the vertex's, kept from shape to shape.
    numbers: [Vec<u8>; 2],
    /// Where shaders are kept between runs.
    folder: Option<PathBuf>,
    /// How many shaders were made in this run, and how many were found made.
    pub made: u32,
    pub found: u32,
    /// The host's time that went to finding a shape's shader, the picture it is drawn to and
    /// its textures, to giving the graphics processor its vertices and numbers, and to the
    /// commands that draw it.
    pub spent: [std::time::Duration; 5],
}

impl std::fmt::Debug for Gpu {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Gpu({})", self.device.name)
    }
}

fn format(form: u32) -> vk::Format {
    match form {
        SMALL => vk::Format::R5G6B5_UNORM_PACK16,
        HALVES => vk::Format::R16G16B16A16_SFLOAT,
        FLOATS => vk::Format::R32G32B32A32_SFLOAT,
        _ => vk::Format::B8G8R8A8_UNORM,
    }
}

/// Turns pixels of the console's byte order into the host's, or back: the bytes of each number
/// of a form are reversed.
fn turned(bytes: &mut [u8], form: u32) {
    let group = if matches!(form, SMALL | HALVES) { 2 } else { 4 };
    for number in bytes.chunks_exact_mut(group) {
        number.reverse();
    }
}

fn factor(how: u32) -> vk::BlendFactor {
    use vk::BlendFactor as By;
    match how {
        0 => By::ZERO,
        0x300 => By::SRC_COLOR,
        0x301 => By::ONE_MINUS_SRC_COLOR,
        0x302 => By::SRC_ALPHA,
        0x303 => By::ONE_MINUS_SRC_ALPHA,
        0x304 => By::DST_ALPHA,
        0x305 => By::ONE_MINUS_DST_ALPHA,
        0x306 => By::DST_COLOR,
        0x307 => By::ONE_MINUS_DST_COLOR,
        0x308 => By::SRC_ALPHA_SATURATE,
        0x8001 => By::CONSTANT_COLOR,
        0x8002 => By::ONE_MINUS_CONSTANT_COLOR,
        0x8003 => By::CONSTANT_ALPHA,
        0x8004 => By::ONE_MINUS_CONSTANT_ALPHA,
        _ => By::ONE,
    }
}

fn way(how: u32) -> vk::BlendOp {
    match how {
        0x8007 => vk::BlendOp::MIN,
        0x8008 => vk::BlendOp::MAX,
        0x800a => vk::BlendOp::SUBTRACT,
        0x800b => vk::BlendOp::REVERSE_SUBTRACT,
        _ => vk::BlendOp::ADD,
    }
}

/// How many bytes of the memory a texture is.
fn length(texture: &Sampler) -> u32 {
    let (width, height) = (texture.width, texture.height);
    let each = match texture.form {
        0x86 => return width.div_ceil(4) * height.div_ceil(4) * 8,
        0x87 | 0x88 => return width.div_ceil(4) * height.div_ceil(4) * 16,
        0x81 => 1,
        0x85 => 4,
        0x9a => 8,
        0x9b => 16,
        _ => 2,
    };
    if texture.rows && texture.pitch != 0 { texture.pitch.saturating_mul(height) } else { (width * height).saturating_mul(each) }
}

/// A number that tells bytes from others. Four words are taken at a time, each into a number
/// of its own, so that one does not wait for the one before it.
fn hash(bytes: &[u8]) -> u64 {
    const BY: u64 = 0x0000_0100_0000_01b3;
    let mut four = [0x9e37_79b9_7f4a_7c15u64, 0xc2b2_ae3d_27d4_eb4f, 0x1656_67b1_9e37_79f9, 0x27d4_eb2f_1656_67c5];
    let (blocks, rest) = bytes.as_chunks::<32>();
    for block in blocks {
        for (one, word) in four.iter_mut().zip(block.as_chunks::<8>().0) {
            *one = (*one ^ u64::from_le_bytes(*word)).wrapping_mul(BY).rotate_left(29);
        }
    }
    let mut hash = four.iter().fold(bytes.len() as u64, |all, one| (all ^ one).wrapping_mul(BY).rotate_left(29));
    for byte in rest {
        hash = (hash ^ u64::from(*byte)).wrapping_mul(BY).rotate_left(29);
    }
    hash
}

impl Gpu {
    /// Opens the host's graphics processor. Shaders are kept in `folder` between runs.
    pub fn new(folder: Option<PathBuf>) -> Result<Self, String> {
        let device = Device::open_to_show()?;
        let mut painter = Painter::new(&device)?;
        let blank = Image::new(&device, vk::Format::R8G8B8A8_UNORM, [1, 1], false)?;
        let mut staging = Buffer::new(&device, ROOM, Use::Upload)?;
        let back = Buffer::new(&device, BACK, Use::Download)?;
        if let Some(folder) = &folder {
            std::fs::create_dir_all(folder).map_err(|why| format!("{}: {why}", folder.display()))?;
        }
        let before = folder.as_ref().and_then(|folder| std::fs::read(folder.join(KEPT)).ok()).unwrap_or_default();
        let kept = Made::new(&device, &before)?;
        let sets = Sets::new(&device)?;
        // A texture that is not there reads as black that lets nothing through.
        painter.begin()?;
        painter.ready(&blank);
        staging.write(0, &[0, 0, 0, 255]);
        painter.upload(&staging, 0, &blank);
        painter.barrier();
        Ok(Self {
            #[cfg(windows)]
            screen: None,
            painter,
            other: Painter::new(&device)?,
            waiting: 0,
            sets,
            said: HashMap::new(),
            kept,
            added: false,
            runs: HashMap::new(),
            numbers: [Vec::new(), Vec::new()],
            pipelines: HashMap::new(),
            modules: HashMap::new(),
            programs: HashMap::new(),
            surfaces: Vec::new(),
            textures: HashMap::new(),
            samplers: HashMap::new(),
            targets: HashMap::new(),
            blank,
            staging,
            used: ALIGN,
            back,
            device,
            open: None,
            scratch: Vec::new(),
            folder,
            made: 0,
            found: 0,
            spent: [std::time::Duration::ZERO; 5],
        })
    }

    /// The graphics processor's name.
    pub fn name(&self) -> &str {
        &self.device.name
    }

    /// Ends the commands that draw to a picture, if any were started.
    fn close(&mut self) {
        if self.open.take().is_some() {
            self.painter.end();
            self.painter.barrier();
        }
    }

    /// Has the graphics processor do all that was asked of it, waits until it has, and starts
    /// over: what it copied can be read, and nothing it was given is in use any more.
    fn flush(&mut self) -> Result<(), String> {
        self.pass()?;
        self.other.wait()?;
        self.used = 0;
        Ok(())
    }

    /// Gives the graphics processor what was asked of it so far, and goes on asking while it
    /// does that. There are two lists of commands for this: the one written next is the one
    /// given the time before, which is all that is waited for. The bytes put for the graphics
    /// processor stay where they are, and more are put after them.
    fn pass(&mut self) -> Result<(), String> {
        self.close();
        self.painter.give()?;
        std::mem::swap(&mut self.painter, &mut self.other);
        self.painter.begin()?;
        self.waiting = 0;
        Ok(())
    }

    /// A picture is complete: the graphics processor starts on it now, and not when the next
    /// one needs something of it and has to wait for all of this one.
    pub(super) fn asked(&mut self) -> Result<(), String> {
        self.pass()
    }

    /// Lets go of all that was said of what shaders read: a texture or a picture some of it
    /// names is about to go. The graphics processor is to be done with all it was given.
    fn forget(&mut self) -> Result<(), String> {
        self.said.clear();
        self.sets.forget()
    }

    /// Makes sure so many bytes can be put.
    fn room(&mut self, bytes: usize) -> Result<(), String> {
        if bytes + ALIGN > ROOM {
            return Err(format!("{bytes} bytes at once, more than there is room for"));
        }
        if self.used + bytes + ALIGN > ROOM {
            self.flush()?;
        }
        Ok(())
    }

    /// Puts bytes where the graphics processor reads them. Gives where.
    fn put(&mut self, bytes: &[u8]) -> usize {
        let at = self.used;
        self.staging.write(at, bytes);
        self.used = (at + bytes.len()).next_multiple_of(ALIGN);
        at
    }

    /// Sends a picture's pixels from the memory.
    fn fill(&mut self, memory: &Memory, which: usize) -> Result<(), String> {
        let surface = &self.surfaces[which];
        let (at, pitch, form, size) = (surface.at, surface.pitch, surface.form, surface.size);
        let row = (size[0] * draw::pixel_size(form)) as usize;
        let mut pixels = vec![0u8; row * size[1] as usize];
        for (y, row) in pixels.chunks_exact_mut(row).enumerate() {
            // A row that is not all there stays nothing.
            let _ = memory.read(at + y as u32 * pitch, row);
        }
        turned(&mut pixels, form);
        self.room(pixels.len())?;
        self.close();
        let from = self.put(&pixels);
        self.painter.upload(&self.staging, from, &self.surfaces[which].image);
        self.painter.barrier();
        self.surfaces[which].state = State::Same;
        Ok(())
    }

    /// Brings the memory up to date where the graphics processor has drawn to it.
    pub(super) fn settle(&mut self, memory: &mut Memory, at: u32, length: u32) -> Result<(), String> {
        while let Some(which) = self.surfaces.iter().position(|surface| surface.state == State::Newer && surface.is_over(at, length)) {
            self.close();
            self.painter.download(&self.surfaces[which].image, &self.back, 0);
            self.flush()?;
            let surface = &mut self.surfaces[which];
            let row = (surface.size[0] * draw::pixel_size(surface.form)) as usize;
            let mut pixels = std::mem::take(&mut self.scratch);
            pixels.clear();
            pixels.extend_from_slice(self.back.bytes(0, row * surface.size[1] as usize));
            turned(&mut pixels, surface.form);
            for (y, row) in pixels.chunks_exact(row).enumerate() {
                let _ = memory.write(surface.at + y as u32 * surface.pitch, row);
            }
            surface.state = State::Same;
            self.scratch = pixels;
        }
        Ok(())
    }

    /// Gives the display a picture as the graphics processor has it: the pixels of its first
    /// rows and columns, red, green and blue in the three low bytes of each. The memory is left
    /// as it is. Gives whether it did, which it does when the graphics processor has the newer
    /// pixels of all of the picture, four bytes each, and of nothing else that is there.
    pub(super) fn shown(&mut self, at: u32, pitch: u32, size: [u32; 2], pixels: &mut [u32]) -> Result<bool, String> {
        let length = pitch.saturating_mul(size[1]);
        let mut newer =
            self.surfaces.iter().enumerate().filter(|(_, surface)| surface.state == State::Newer && surface.is_over(at, length));
        let (Some((which, surface)), None) = (newer.next(), newer.next()) else { return Ok(false) };
        let whole = surface.at == at && surface.pitch == pitch && surface.size[0] >= size[0] && surface.size[1] >= size[1];
        if !whole || format(surface.form) != vk::Format::B8G8R8A8_UNORM || size[0] == 0 {
            return Ok(false);
        }
        self.close();
        self.painter.download(&self.surfaces[which].image, &self.back, 0);
        self.flush()?;
        let row = self.surfaces[which].size[0] as usize * 4;
        let read = self.back.bytes(0, row * size[1] as usize);
        for (to, from) in pixels.chunks_exact_mut(size[0] as usize).zip(read.chunks_exact(row)) {
            for (pixel, bytes) in to.iter_mut().zip(from.as_chunks::<4>().0) {
                *pixel = u32::from_le_bytes(*bytes) & 0xff_ffff;
            }
        }
        Ok(true)
    }

    /// Shows the display's picture in a window of the host's, from where the graphics processor
    /// keeps it: where the picture is in the memory, its row length and its size, or none while
    /// the display has none, which is shown black. The picture is as large as fits the window in
    /// the shape a console's has, each pixel the nearest of its own, and no pixel of it comes
    /// to the host. When this gives why it cannot, the window is another's to show in.
    #[cfg(windows)]
    pub(super) fn show(&mut self, memory: &mut Memory, window: isize, picture: Option<(u32, u32, [u32; 2])>) -> Result<(), String> {
        // A window that cannot be shown in is asked about once.
        let device = &self.device;
        if let Err(why) = self.screen.get_or_insert_with(|| crate::vulkan::present::Screen::new(device, window)) {
            return Err(why.clone());
        }
        let which = match picture {
            Some((at, pitch, size)) => Some((self.displayed(memory, at, pitch, size)?, size)),
            None => None,
        };
        let Some(Ok(screen)) = &mut self.screen else { return Ok(()) };
        let Some(taken) = screen.take()? else { return Ok(()) };
        self.close();
        let picture = which.map(|(which, size)| {
            let area = (taken.size[0] as i32, taken.size[1] as i32);
            let (left, top, width, height) = crate::window::fit(area, (size[0], size[1]));
            (&self.surfaces[which].image, size, [left, top, left + width, top + height])
        });
        self.painter.show(picture, taken.image);
        self.painter.give_between(&[taken.free], &[taken.written])?;
        std::mem::swap(&mut self.painter, &mut self.other);
        self.painter.begin()?;
        self.waiting = 0;
        match &mut self.screen {
            Some(Ok(screen)) => screen.put(&taken),
            _ => Ok(()),
        }
    }

    /// Lets go of the window shown in, which is about to close.
    #[cfg(windows)]
    pub(super) fn leave(&mut self) {
        self.screen = None;
    }

    /// The display's picture as one the graphics processor keeps: the one it drew, or one made
    /// of what the memory has where something else wrote the newer pixels.
    #[cfg(windows)]
    fn displayed(&mut self, memory: &mut Memory, at: u32, pitch: u32, size: [u32; 2]) -> Result<usize, String> {
        let length = pitch.saturating_mul(size[1]);
        let mut newer =
            self.surfaces.iter().enumerate().filter(|(_, surface)| surface.state == State::Newer && surface.is_over(at, length));
        if let (Some((which, surface)), None) = (newer.next(), newer.next())
            && surface.at == at
            && surface.pitch == pitch
            && surface.size[0] >= size[0]
            && surface.size[1] >= size[1]
            && format(surface.form) == vk::Format::B8G8R8A8_UNORM
        {
            return Ok(which);
        }
        self.settle(memory, at, length)?;
        self.surface(memory, at, pitch, draw::BYTES, size)
    }

    /// The memory was written to here by something else than the graphics processor.
    pub(super) fn wrote(&mut self, at: u32, length: u32) {
        for surface in &mut self.surfaces {
            if surface.is_over(at, length) {
                surface.state = State::Older;
            }
        }
    }

    /// The picture at a place of the memory, as one the graphics processor draws to.
    fn surface(&mut self, memory: &mut Memory, at: u32, pitch: u32, form: u32, size: [u32; 2]) -> Result<usize, String> {
        let found = self.surfaces.iter().position(|surface| surface.at == at && surface.pitch == pitch && surface.form == form);
        // A picture that is drawn to further across or down than before is made anew, as large
        // as both: one place in the memory is one picture, whatever part of it is drawn to.
        let mut size = size;
        if let Some(which) = found {
            let has = self.surfaces[which].size;
            if size[0] <= has[0] && size[1] <= has[1] {
                if self.surfaces[which].state == State::Older {
                    self.fill(memory, which)?;
                }
                return Ok(which);
            }
            size = [size[0].max(has[0]), size[1].max(has[1])];
        }
        if size[0] == 0 || size[1] == 0 || size[0] > 4096 || size[1] > 4096 || pitch < size[0] * draw::pixel_size(form) {
            return Err(format!("a picture of {} by {} with rows of {pitch} bytes", size[0], size[1]));
        }
        if (size[0] * size[1] * draw::pixel_size(form)) as usize > BACK {
            return Err(format!("a picture of {} by {}, more than can be read back", size[0], size[1]));
        }
        // Whatever was drawn to where this one is goes to the memory first, and is let go of.
        let length = pitch * size[1];
        self.settle(memory, at, length)?;
        let many = self.surfaces.len() >= SURFACES;
        if many {
            self.settle(memory, 0, u32::MAX)?;
        }
        if many || self.surfaces.iter().any(|surface| surface.is_over(at, length)) {
            self.flush()?;
            self.forget()?;
            self.surfaces.retain(|surface| !many && !surface.is_over(at, length));
        }
        if !self.targets.contains_key(&form) {
            self.targets.insert(form, Target::new(&self.device, format(form))?);
        }
        let image = Image::new(&self.device, format(form), size, true)?;
        let frame = Frame::new(&self.targets[&form], &image)?;
        self.close();
        self.painter.ready(&image);
        self.surfaces.push(Surface { at, pitch, form, size, image, frame, state: State::Older });
        let which = self.surfaces.len() - 1;
        self.fill(memory, which)?;
        Ok(which)
    }

    /// A texture in the memory, as one the graphics processor reads: red, green, blue and alpha
    /// as the memory has them, before the chip reorders them.
    fn texture(&mut self, memory: &Memory, texture: &Sampler, turn: u64) -> Result<vk::ImageView, String> {
        let kind =
            Kind { at: texture.at, form: texture.form, size: [texture.width, texture.height], pitch: texture.pitch, rows: texture.rows };
        if let Some(kept) = self.textures.get(&kind)
            && kept.turn == turn
        {
            return Ok(kept.image.view);
        }
        let (width, height) = (texture.width, texture.height);
        if width > 4096 || height > 4096 {
            return Err(format!("a texture of {width} by {height}"));
        }
        self.scratch.clear();
        self.scratch.resize(length(texture) as usize, 0);
        let _ = memory.read(texture.at, &mut self.scratch);
        let hash = hash(&self.scratch);
        if let Some(kept) = self.textures.get_mut(&kind)
            && kept.hash == hash
        {
            kept.turn = turn;
            return Ok(kept.image.view);
        }
        let floats = matches!(texture.form, 0x9a | 0x9b);
        let mut pixels = Vec::with_capacity((width * height) as usize * if floats { 16 } else { 4 });
        for y in 0..height as i32 {
            for x in 0..width as i32 {
                let [alpha, red, green, blue] = draw::texel_raw(memory, texture, x, y);
                for part in [red, green, blue, alpha] {
                    if floats {
                        pixels.extend_from_slice(&part.to_le_bytes());
                    } else {
                        pixels.push((part * 255.0 + 0.5) as u8);
                    }
                }
            }
        }
        self.room(pixels.len())?;
        self.close();
        if !self.textures.contains_key(&kind) {
            let form = if floats { vk::Format::R32G32B32A32_SFLOAT } else { vk::Format::R8G8B8A8_UNORM };
            let image = Image::new(&self.device, form, [width, height], false)?;
            self.painter.ready(&image);
            self.textures.insert(kind, Texture { image, hash, turn });
        }
        let from = self.put(&pixels);
        let kept = self.textures.get_mut(&kind).ok_or("a texture went missing")?;
        (kept.hash, kept.turn) = (hash, turn);
        self.painter.upload(&self.staging, from, &kept.image);
        self.painter.barrier();
        Ok(kept.image.view)
    }

    /// A shader of one kind, a vertex's (`v`) or a pixel's (`p`), by the shape of the program it
    /// is of: the one made before, the one kept in the folder, or a new one of the text asked for.
    fn module(&mut self, whose: &str, shape: u64, text: impl FnOnce() -> Result<String, String>) -> Result<Arc<Module>, String> {
        let name = shade::name(whose, shape);
        if let Some(known) = self.modules.get(&name) {
            return known.clone();
        }
        let file = self.folder.as_ref().map(|folder| folder.join(&name));
        let kept = file.as_ref().and_then(|file| std::fs::read(file).ok()).filter(|bytes| !bytes.is_empty() && bytes.len() % 4 == 0);
        let words: Result<Vec<u32>, String> = match kept {
            Some(bytes) => {
                self.found += 1;
                Ok(bytes.as_chunks::<4>().0.iter().map(|word| u32::from_le_bytes(*word)).collect())
            }
            None => {
                let told = crate::notice::making();
                let words = text().and_then(|text| shade::compile(&text)).inspect(|words| {
                    self.made += 1;
                    if let Some(file) = &file {
                        // A shader that is not kept is made again the next time.
                        let _ = std::fs::write(file, words.iter().flat_map(|word| word.to_le_bytes()).collect::<Vec<u8>>());
                    }
                });
                told.over(words.is_ok());
                words
            }
        };
        let made = words.and_then(|words| Module::new(&self.device, &words)).map(Arc::new);
        self.modules.insert(name, made.clone());
        made
    }

    /// The shaders for a pixel's program and for the vertex's that goes with it, or for vertices
    /// the host has placed.
    fn program(&mut self, pass: &Pass, vertex: Option<&Plan>) -> Result<((u64, u64), Arc<Shader>), String> {
        let key = (pass.shape, vertex.map_or(0, |plan| plan.shape));
        if let Some(known) = self.programs.get(&key) {
            return Ok((key, known.clone()));
        }
        let pixel = self.module("p", key.0, || shade::pixel(&pass.steps, pass.half))?;
        let placer = self.module("v", key.1, || Ok(vertex.map_or_else(shade::placed, place::write)))?;
        let made = Arc::new(Shader::new(&placer, &pixel, &shade::textures(&pass.steps), vertex.is_some())?);
        self.programs.insert(key, made.clone());
        Ok((key, made))
    }
    /// The part of a picture that may be written, within the picture.
    fn part(clip: [i32; 4], size: [u32; 2]) -> Option<[u32; 4]> {
        let part = [0, 1, 2, 3].map(|n| clip[n].clamp(0, size[n % 2] as i32) as u32);
        (part[2] > part[0] && part[3] > part[1]).then_some(part)
    }

    /// Starts the commands that draw to a picture, unless they are the ones started.
    fn start(&mut self, which: usize) {
        if self.open != Some(which) {
            self.close();
            let surface = &self.surfaces[which];
            self.painter.start(&self.targets[&surface.form], &surface.frame);
            self.open = Some(which);
        }
    }

    /// Fills the part of a picture that may be written with one colour.
    pub(super) fn clear(
        &mut self,
        memory: &mut Memory,
        pass: (u32, u32, u32, [i32; 4]),
        size: [u32; 2],
        colour: Four,
    ) -> Result<(), String> {
        let (at, pitch, form, clip) = pass;
        let Some(part) = Self::part(clip, size) else { return Ok(()) };
        let which = self.surface(memory, at, pitch, form, size)?;
        self.start(which);
        self.painter.clear(part, colour);
        self.surfaces[which].state = State::Newer;
        Ok(())
    }

    /// Draws a shape's triangles. When this gives why it cannot, nothing was drawn.
    pub(super) fn draw(
        &mut self,
        memory: &mut Memory,
        pass: &Pass,
        size: [u32; 2],
        points: Points<'_>,
        corners: Corners<'_>,
        turn: u64,
    ) -> Result<(), String> {
        if !pass.more.is_empty() {
            return Err("several pictures drawn to at once".to_owned());
        }
        let Some(part) = Self::part(pass.clip, size) else { return Ok(()) };
        let count = match corners {
            Corners::Named(named) => named.len() as u32,
            Corners::Run(primitive, vertices) => draw::cornered(primitive, vertices).ok_or("a shape of a kind that is not known")?,
        };
        if count == 0 {
            return Ok(());
        }
        let plan = match &points {
            Points::Placed(_) => None,
            Points::Given { plan, .. } => Some(*plan),
        };
        let clock = std::time::Instant::now();
        let (key, program) = self.program(pass, plan)?;
        self.spent[0] += clock.elapsed();
        let clock = std::time::Instant::now();
        if self.waiting >= WAITING {
            self.pass()?;
        }
        if self.textures.len() >= TEXTURES {
            self.flush()?;
            self.forget()?;
            self.textures.clear();
        }
        let target = self.surface(memory, pass.at, pass.pitch, pass.form, size)?;
        let size = self.surfaces[target].size;
        // The corners of a shape whose vertices are in order are kept for every such shape: for
        // one of more vertices than any before, they are made anew for twice as many.
        if let Corners::Run(primitive, vertices) = corners
            && self.runs.get(&primitive).is_none_or(|(_, most)| *most < vertices)
        {
            let most = vertices.next_power_of_two().max(1 << 12) * 2;
            let all = draw::corners(primitive, &(0..most).collect::<Vec<u32>>(), None).ok_or("a shape of a kind that is not known")?;
            let mut buffer = Buffer::new(&self.device, all.len() * 4, Use::Upload)?;
            buffer.write(0, bytes_of(&all));
            // The ones kept before may still be drawn with.
            self.flush()?;
            self.runs.insert(primitive, (buffer, most));
        }
        self.spent[1] += clock.elapsed();
        let clock = std::time::Instant::now();
        // What the shader reads: the test of alpha, each texture's size and order, its numbers.
        let bounded = pass.form != HALVES && pass.form != FLOATS;
        let test =
            [pass.alpha.map_or(7.0, |(how, _)| (how & 7) as f32), pass.alpha.map_or(0.0, |(_, against)| against), f32::from(bounded), 0.0];
        let [mut numbers, mut place] = std::mem::take(&mut self.numbers);
        numbers.clear();
        place.clear();
        numbers.extend(test.iter().flat_map(|part| part.to_le_bytes()));
        let mut units = [([1f32, 1.0, 0.0, 0.0], [-1e30f32, -1e30, 1e30, 1e30], 0xaae4u32); 16];
        let mut read = [(vk::ImageView::null(), vk::Sampler::null()); 16];
        for (nth, &unit) in program.textures.iter().enumerate() {
            let texture = &pass.samplers[unit as usize];
            let (width, height) = (texture.width as f32, texture.height as f32);
            let mut view = self.blank.view;
            if texture.width != 0 && texture.height != 0 {
                // A texture that is a picture drawn to, or a part of one, is read where it is:
                // but not the part of a picture that is being drawn to now.
                let drawn = self.surfaces.iter().enumerate().find_map(|(which, surface)| {
                    let from = surface.within(texture)?;
                    let apart = from[0] >= part[2]
                        || from[1] >= part[3]
                        || from[0] + texture.width <= part[0]
                        || from[1] + texture.height <= part[1];
                    (which != target || apart).then_some((which, from))
                });
                let (over, from) = match drawn {
                    Some((which, from)) => {
                        view = self.surfaces[which].image.view;
                        (self.surfaces[which].size, from)
                    }
                    None => {
                        self.settle(memory, texture.at, length(texture))?;
                        view = self.texture(memory, texture, turn)?;
                        ([texture.width, texture.height], [0, 0])
                    }
                };
                let (across, down) = (over[0] as f32, over[1] as f32);
                let scale = if texture.whole { [1.0 / across, 1.0 / down] } else { [width / across, height / down] };
                let start = [from[0] as f32 / across, from[1] as f32 / down];
                // A part of a picture is not read past its edges, nor half a texel within them
                // where what is beside would be mixed in.
                let edges = if drawn.is_some() && over != [texture.width, texture.height] {
                    let (left, top) = ((from[0] as f32 + 0.5) / across, (from[1] as f32 + 0.5) / down);
                    [left, top, left + (width - 1.0) / across, top + (height - 1.0) / down]
                } else {
                    [-1e30, -1e30, 1e30, 1e30]
                };
                units[unit as usize] = ([scale[0], scale[1], start[0], start[1]], edges, texture.remap);
            }
            let how = (texture.wrap[0], texture.wrap[1], texture.smooth);
            if !self.samplers.contains_key(&how) {
                let mode = |wrap: u32| match wrap {
                    1 => vk::SamplerAddressMode::REPEAT,
                    2 => vk::SamplerAddressMode::MIRRORED_REPEAT,
                    _ => vk::SamplerAddressMode::CLAMP_TO_EDGE,
                };
                self.samplers.insert(how, raster::Sampler::new(&self.device, [mode(how.0), mode(how.1)], how.2)?);
            }
            *read.get_mut(nth).ok_or("a shader that reads more textures than there are")? = (view, self.samplers[&how].raw);
        }
        self.spent[2] += clock.elapsed();
        let clock = std::time::Instant::now();
        for (scale, edges, remap) in units {
            numbers.extend(scale.iter().chain(&edges).flat_map(|part| part.to_le_bytes()));
            numbers.extend([remap, 0, 0, 0].iter().flat_map(|part| part.to_le_bytes()));
        }
        let among = shade::numbers(&pass.steps);
        for number in among.iter().chain(among.is_empty().then_some(&[0.0; 4])) {
            numbers.extend(number.iter().flat_map(|part| part.to_le_bytes()));
        }
        // The chip's own scale and offset make a place in the picture, which is put back as the
        // graphics processor wants it: from one edge to the other is two.
        let (across, down) = (2.0 / size[0] as f32, 2.0 / size[1] as f32);
        let (placed, inputs): (Vec<u8>, u32);
        let points: &[u8] = match points {
            Points::Placed(vertices) => {
                let mut all: Vec<u8> = Vec::with_capacity(vertices.len() * 16 * (2 + shade::GIVEN.len()));
                let mut push = |four: Four| all.extend(four.iter().flat_map(|part| part.to_le_bytes()));
                for vertex in vertices {
                    let [x, y, z, w] = vertex[0];
                    let x = (x * pass.scale[0] + pass.offset[0] * w) * across - w;
                    let y = (y * pass.scale[1] + pass.offset[1] * w) * down - w;
                    push([x, y, 0.5 * w, w]);
                    push([if w == 0.0 { 0.0 } else { z / w * pass.scale[2] + pass.offset[2] }, 0.0, 0.0, 0.0]);
                    for input in shade::GIVEN {
                        push(vertex[draw::given(input)]);
                    }
                }
                (placed, inputs) = (all, 2 + shade::GIVEN.len() as u32);
                &placed
            }
            Points::Given { plan, inputs: given, numbers, branches } => {
                let scale = [pass.scale[0] * across, pass.scale[1] * down, pass.scale[2], 0.0];
                let offset = [pass.offset[0] * across, pass.offset[1] * down, pass.offset[2], 0.0];
                place.extend(scale.iter().chain(&offset).flat_map(|part| part.to_le_bytes()));
                place.extend([branches, 0, 0, 0].iter().flat_map(|part| part.to_le_bytes()));
                for n in 0..plan.numbers {
                    place.extend(numbers.get(n).copied().unwrap_or_default().iter().flat_map(|part| part.to_le_bytes()));
                }
                inputs = plan.inputs.len() as u32;
                given
            }
        };
        self.spent[3] += clock.elapsed();
        let clock = std::time::Instant::now();
        let look = Look { program: key, form: pass.form, mix: pass.blend.then_some((pass.factors, pass.equation)), write: pass.write };
        if !self.pipelines.contains_key(&look) {
            let mix = look.mix.map(|(factors, ways)| Mix { factors: factors.map(factor), ways: ways.map(way) });
            // The host's graphics processor compiles the shaders for a look when it is first drawn.
            let told = crate::notice::making();
            let made = Pipeline::new(&program, &self.targets[&pass.form], &self.kept, inputs, mix, pass.write);
            told.over(made.is_ok());
            self.pipelines.insert(look, made?);
            self.added = true;
        }
        // What the shader reads is said once for the shader and its textures, and kept. All of
        // it is let go of when there is room for no more, once nothing waits to be drawn with it.
        let said = Said { program: key, sizes: [numbers.len(), place.len()], read };
        let set = match self.said.get(&said) {
            Some(set) => *set,
            None => {
                if !self.sets.has_room() {
                    self.flush()?;
                    self.forget()?;
                }
                let placing = (!place.is_empty()).then_some((&self.staging, place.len()));
                let set = self.sets.say(&program, (&self.staging, numbers.len()), placing, &read[..program.textures.len()])?;
                self.said.insert(said, set);
                set
            }
        };
        self.spent[4] += clock.elapsed();
        let clock = std::time::Instant::now();
        // Nothing of the shape is put before there is room for all of it: making room has the
        // graphics processor do what waits, and start over where the bytes are put.
        let named = match corners {
            Corners::Named(named) => bytes_of(named),
            Corners::Run(..) => &[],
        };
        self.room(numbers.len() + place.len() + points.len() + named.len() + 4 * ALIGN)?;
        let (numbers_at, points_at) = (self.put(&numbers), self.put(points));
        let place_at = (!place.is_empty()).then(|| self.put(&place));
        let first = (!named.is_empty()).then(|| (self.put(named) / 4) as u32);
        self.spent[3] += clock.elapsed();
        let clock = std::time::Instant::now();
        self.start(target);
        let parts = [numbers_at as u32, place_at.unwrap_or(0) as u32];
        let parts = &parts[..1 + usize::from(place_at.is_some())];
        let indices = match (corners, first) {
            (Corners::Run(primitive, _), _) => (&self.runs[&primitive].0, 0, count),
            (Corners::Named(_), first) => (&self.staging, first.unwrap_or(0), count),
        };
        self.painter.draw(&self.pipelines[&look], &program, set, parts, (&self.staging, points_at), indices, part, pass.constant);
        self.surfaces[target].state = State::Newer;
        self.waiting += 1;
        self.numbers = [numbers, place];
        self.spent[4] += clock.elapsed();
        Ok(())
    }
}

/// Numbers of four bytes each as their bytes, in the host's order, which is the graphics
/// processor's.
fn bytes_of(numbers: &[u32]) -> &[u8] {
    // SAFETY: numbers of four bytes each are that many bytes, and any byte is one.
    unsafe { std::slice::from_raw_parts(numbers.as_ptr().cast(), std::mem::size_of_val(numbers)) }
}

impl Drop for Gpu {
    fn drop(&mut self) {
        // Nothing is let go of while the graphics processor may still use it.
        let _ = (self.painter.wait(), self.other.wait());
        // What it made of shaders in this run is kept for the next, which otherwise makes the
        // same again at the first shape drawn with each.
        if let (true, Some(folder), Ok(bytes)) = (self.added, &self.folder, self.kept.bytes()) {
            let _ = std::fs::write(folder.join(KEPT), bytes);
        }
    }
}
