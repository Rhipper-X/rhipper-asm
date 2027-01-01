//! The PSP's graphics engine: the display list and the registers that run it, and the way of a
//! vertex from the list to the screen. What becomes of its pixels is [`super::pixels`]'s.
//!
//! A list is words with a command in the high byte and 24 bits of data. All state is the last
//! data each command had, so a drawing reads what it needs of it; only the matrices, whose
//! commands feed them a number at a time, and the palette are kept apart.

use std::sync::atomic::AtomicU32;
use std::sync::atomic::Ordering::Relaxed;

use super::pixels::{Corner, Image, Painter};

/// The memory the engine reaches.
pub struct Reach<'a> {
    pub ram: &'a mut [u8],
    pub vram: &'a mut [u8],
}

impl Reach<'_> {
    /// The bytes from an address on, to the end of the memory it is in.
    pub fn at(&self, at: u32) -> &[u8] {
        let at = at & 0x1fff_ffff;
        match at {
            0x0800_0000..0x0a00_0000 => &self.ram[(at - 0x0800_0000) as usize..],
            0x0400_0000..0x0480_0000 => &self.vram[(at & 0x1f_ffff) as usize..],
            _ => &[],
        }
    }

    pub fn at_mut(&mut self, at: u32) -> &mut [u8] {
        let at = at & 0x1fff_ffff;
        match at {
            0x0800_0000..0x0a00_0000 => &mut self.ram[(at - 0x0800_0000) as usize..],
            0x0400_0000..0x0480_0000 => &mut self.vram[(at & 0x1f_ffff) as usize..],
            _ => &mut [],
        }
    }

    /// Both memories for several threads at once.
    pub fn shared(&mut self) -> Memory<'_> {
        Memory { ram: words(self.ram), vram: words(self.vram) }
    }

    pub fn word(&self, at: u32) -> u32 {
        self.at(at & !3).first_chunk().map_or(0, |four| u32::from_le_bytes(*four))
    }
}

fn words(bytes: &mut [u8]) -> &[AtomicU32] {
    // SAFETY: any bytes are a word, an atomic one is laid out as a plain one, and the borrow is the
    // only one there is.
    let (before, words, _) = unsafe { bytes.align_to::<AtomicU32>() };
    assert!(before.is_empty(), "the memory starts at a word");
    words
}

/// The memory as the threads that draw reach it, a word at a time.
#[derive(Clone, Copy)]
pub struct Memory<'a> {
    ram: &'a [AtomicU32],
    pub vram: &'a [AtomicU32],
}

impl Memory<'_> {
    /// The word that the byte at an address is in.
    #[inline]
    pub fn word(&self, at: u32) -> u32 {
        let at = at & 0x1fff_ffff;
        let (memory, at) = match at {
            0x0800_0000..0x0a00_0000 => (self.ram, at - 0x0800_0000),
            0x0400_0000..0x0480_0000 => (self.vram, at & 0x1f_ffff),
            _ => return 0,
        };
        memory.get(at as usize / 4).map_or(0, |word| word.load(Relaxed))
    }
}

/// The commands, by the high byte of their word.
pub mod op {
    pub const VERTICES: usize = 0x01;
    pub const INDICES: usize = 0x02;
    pub const PRIMITIVE: usize = 0x04;
    pub const BEZIER: usize = 0x05;
    pub const SPLINE: usize = 0x06;
    pub const BOX: usize = 0x07;
    pub const JUMP: usize = 0x08;
    pub const BOX_JUMP: usize = 0x09;
    pub const CALL: usize = 0x0a;
    pub const RETURN: usize = 0x0b;
    pub const END: usize = 0x0c;
    pub const SIGNAL: usize = 0x0e;
    pub const FINISH: usize = 0x0f;
    pub const BASE: usize = 0x10;
    pub const VERTEX: usize = 0x12;
    pub const OFFSET: usize = 0x13;
    pub const ORIGIN: usize = 0x14;
    pub const REGION: usize = 0x15;
    pub const LIGHTING: usize = 0x17;
    pub const LIGHT: usize = 0x18;
    pub const DEPTH_CLAMP: usize = 0x1c;
    pub const CULLING: usize = 0x1d;
    pub const TEXTURING: usize = 0x1e;
    pub const FOGGING: usize = 0x1f;
    pub const DITHERING: usize = 0x20;
    pub const BLENDING: usize = 0x21;
    pub const ALPHA_TESTING: usize = 0x22;
    pub const DEPTH_TESTING: usize = 0x23;
    pub const STENCIL_TESTING: usize = 0x24;
    pub const COLOR_TESTING: usize = 0x27;
    pub const LOGIC: usize = 0x28;
    pub const BONE: usize = 0x2a;
    pub const MORPH: usize = 0x2c;
    pub const DIVISION: usize = 0x36;
    pub const PATCH: usize = 0x37;
    pub const PATCH_FACE: usize = 0x38;
    pub const WORLD: usize = 0x3a;
    pub const VIEW: usize = 0x3c;
    pub const PROJECTION: usize = 0x3e;
    pub const TEXTURE: usize = 0x40;
    pub const VIEWPORT: usize = 0x42;
    pub const TEXTURE_SCALE: usize = 0x48;
    pub const SCREEN: usize = 0x4c;
    pub const SHADING: usize = 0x50;
    pub const REVERSED: usize = 0x51;
    pub const MATERIAL: usize = 0x53;
    pub const EMISSIVE: usize = 0x54;
    pub const AMBIENT: usize = 0x55;
    pub const DIFFUSE: usize = 0x56;
    pub const SPECULAR: usize = 0x57;
    pub const AMBIENT_ALPHA: usize = 0x58;
    pub const SHININESS: usize = 0x5b;
    pub const SCENE: usize = 0x5c;
    pub const SCENE_ALPHA: usize = 0x5d;
    pub const LIGHT_MODE: usize = 0x5e;
    pub const LIGHT_KIND: usize = 0x5f;
    pub const LIGHT_PLACE: usize = 0x63;
    pub const LIGHT_WAY: usize = 0x6f;
    pub const LIGHT_FALL: usize = 0x7b;
    pub const LIGHT_EXPONENT: usize = 0x87;
    pub const LIGHT_CUT: usize = 0x8b;
    pub const LIGHT_COLOR: usize = 0x8f;
    pub const CULL: usize = 0x9b;
    pub const FRAME: usize = 0x9c;
    pub const FRAME_WIDTH: usize = 0x9d;
    pub const DEPTH: usize = 0x9e;
    pub const DEPTH_WIDTH: usize = 0x9f;
    pub const IMAGE: usize = 0xa0;
    pub const IMAGE_WIDTH: usize = 0xa8;
    pub const PALETTE: usize = 0xb0;
    pub const PALETTE_HIGH: usize = 0xb1;
    pub const COPY_FROM: usize = 0xb2;
    pub const COPY_FROM_WIDTH: usize = 0xb3;
    pub const COPY_TO: usize = 0xb4;
    pub const COPY_TO_WIDTH: usize = 0xb5;
    pub const IMAGE_SIZE: usize = 0xb8;
    pub const MAPPING: usize = 0xc0;
    pub const SHADE_MAP: usize = 0xc1;
    pub const IMAGE_MODE: usize = 0xc2;
    pub const IMAGE_FORMAT: usize = 0xc3;
    pub const LOAD_PALETTE: usize = 0xc4;
    pub const PALETTE_FORMAT: usize = 0xc5;
    pub const FILTER: usize = 0xc6;
    pub const WRAP: usize = 0xc7;
    pub const LEVEL: usize = 0xc8;
    pub const FUNCTION: usize = 0xc9;
    pub const ENVIRONMENT: usize = 0xca;
    pub const FOG_END: usize = 0xcd;
    pub const FOG_SLOPE: usize = 0xce;
    pub const FOG_COLOR: usize = 0xcf;
    pub const LEVEL_SLOPE: usize = 0xd0;
    pub const PIXEL: usize = 0xd2;
    pub const CLEAR: usize = 0xd3;
    pub const SCISSOR: usize = 0xd4;
    pub const DEPTH_LEAST: usize = 0xd6;
    pub const DEPTH_MOST: usize = 0xd7;
    pub const COLOR_TEST: usize = 0xd8;
    pub const COLOR_WANTED: usize = 0xd9;
    pub const COLOR_MASK: usize = 0xda;
    pub const ALPHA_TEST: usize = 0xdb;
    pub const STENCIL_TEST: usize = 0xdc;
    pub const STENCIL_DOES: usize = 0xdd;
    pub const DEPTH_TEST: usize = 0xde;
    pub const BLEND: usize = 0xdf;
    pub const BLEND_FIXED: usize = 0xe0;
    pub const DITHER: usize = 0xe2;
    pub const LOGIC_OP: usize = 0xe6;
    pub const DEPTH_KEPT: usize = 0xe7;
    pub const KEPT: usize = 0xe8;
    pub const KEPT_ALPHA: usize = 0xe9;
    pub const COPY: usize = 0xea;
    pub const COPY_FROM_AT: usize = 0xeb;
    pub const COPY_TO_AT: usize = 0xec;
    pub const COPY_SIZE: usize = 0xee;
}

/// The interrupts: a signal, a list's end, its finish.
const SIGNALLED: u32 = 1;
const ENDED: u32 = 2;
const FINISHED: u32 = 4;

/// The 24-bit float of a command.
pub fn float(data: u32) -> f32 {
    f32::from_bits(data << 8)
}

pub type Three = [f32; 3];

fn dot(a: Three, b: Three) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn unit(a: Three) -> Three {
    let length = dot(a, a).sqrt();
    if length > 0.0 { a.map(|x| x / length) } else { [0.0, 0.0, 1.0] }
}

/// A point through a matrix of three rows by four: its first three columns turn, the last moves.
fn through(m: &[f32], p: Three, moved: f32) -> Three {
    std::array::from_fn(|n| m[n] * p[0] + m[n + 3] * p[1] + m[n + 6] * p[2] + m[n + 9] * moved)
}

/// A vertex as the program wrote it.
#[derive(Debug, Clone, Copy, Default)]
struct Vertex {
    place: Three,
    normal: Three,
    color: [f32; 4],
    texture: [f32; 2],
    weights: [f32; 8],
}

/// How a vertex lies in memory.
struct Layout {
    kind: u32,
    size: u32,
    texture: u32,
    color: u32,
    normal: u32,
    place: u32,
    weights: u32,
    morphs: u32,
}

impl Layout {
    fn new(kind: u32) -> Self {
        // The sizes of a part's numbers, by its format: nothing, bytes, halves, floats.
        const SIZES: [u32; 4] = [0, 1, 2, 4];
        let mut at = 0u32;
        let mut widest = 1;
        let mut part = |size: u32, count: u32| {
            if size == 0 {
                return 0;
            }
            at = at.next_multiple_of(size);
            widest = widest.max(size);
            let from = at;
            at += size * count;
            from
        };
        let weights = (kind >> 14 & 7) + 1;
        part(SIZES[(kind >> 9 & 3) as usize], weights);
        let texture = part(SIZES[(kind & 3) as usize], 2);
        let color = part([0, 0, 0, 0, 2, 2, 2, 4][(kind >> 2 & 7) as usize], 1);
        let normal = part(SIZES[(kind >> 5 & 3) as usize], 3);
        let place = part(SIZES[(kind >> 7 & 3) as usize], 3);
        Self { kind, size: at.next_multiple_of(widest), texture, color, normal, place, weights, morphs: (kind >> 18 & 7) + 1 }
    }

    /// A signed number of a part, a fraction of its format's largest.
    fn signed(bytes: &[u8], format: u32, n: usize) -> f32 {
        match format {
            1 => f32::from(bytes[n] as i8) / 128.0,
            2 => f32::from(i16::from_le_bytes([bytes[2 * n], bytes[2 * n + 1]])) / 32768.0,
            _ => f32::from_le_bytes([bytes[4 * n], bytes[4 * n + 1], bytes[4 * n + 2], bytes[4 * n + 3]]),
        }
    }

    fn unsigned(bytes: &[u8], format: u32, n: usize) -> f32 {
        match format {
            1 => f32::from(bytes[n]) / 128.0,
            2 => f32::from(u16::from_le_bytes([bytes[2 * n], bytes[2 * n + 1]])) / 32768.0,
            _ => f32::from_le_bytes([bytes[4 * n], bytes[4 * n + 1], bytes[4 * n + 2], bytes[4 * n + 3]]),
        }
    }

    fn one(&self, bytes: &[u8], plain: [f32; 4]) -> Vertex {
        let flat = self.kind >> 23 & 1 != 0;
        let mut out = Vertex { color: plain, normal: [0.0, 0.0, 1.0], ..Vertex::default() };
        let format = self.kind >> 9 & 3;
        if format != 0 {
            for n in 0..self.weights as usize {
                out.weights[n] = Self::unsigned(bytes, format, n);
            }
        }
        let format = self.kind & 3;
        if format != 0 {
            let bytes = &bytes[self.texture as usize..];
            // On the screen's own coordinates these are texels.
            let whole = if flat { [1.0, 128.0, 32768.0, 1.0][format as usize] } else { 1.0 };
            out.texture = [Self::unsigned(bytes, format, 0) * whole, Self::unsigned(bytes, format, 1) * whole];
        }
        let format = self.kind >> 2 & 7;
        if format >= 4 {
            let bytes = &bytes[self.color as usize..];
            let color = match format {
                7 => u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
                _ => super::pixels::widened(u32::from(u16::from_le_bytes([bytes[0], bytes[1]])), format - 4),
            };
            out.color = color.to_le_bytes().map(f32::from);
        }
        let format = self.kind >> 5 & 3;
        if format != 0 {
            let bytes = &bytes[self.normal as usize..];
            out.normal = std::array::from_fn(|n| Self::signed(bytes, format, n));
        }
        let format = self.kind >> 7 & 3;
        if format != 0 {
            let bytes = &bytes[self.place as usize..];
            out.place = std::array::from_fn(|n| Self::signed(bytes, format, n));
            if flat && format != 3 {
                let whole = [1.0, 128.0, 32768.0][format as usize];
                out.place = out.place.map(|x| x * whole);
                if format == 2 && out.place[2] < 0.0 {
                    out.place[2] += 65536.0;
                }
            }
        }
        out
    }
}

/// A vertex on its way to the screen: before the division, with what is interpolated.
#[derive(Debug, Clone, Copy, Default)]
struct Placed {
    clip: [f32; 4],
    color: [f32; 4],
    shine: Three,
    texture: Three,
    fog: f32,
}

impl Placed {
    fn between(&self, other: &Self, t: f32) -> Self {
        fn mix<const N: usize>(a: [f32; N], b: [f32; N], t: f32) -> [f32; N] {
            std::array::from_fn(|n| a[n] + (b[n] - a[n]) * t)
        }
        Self {
            clip: mix(self.clip, other.clip, t),
            color: mix(self.color, other.color, t),
            shine: mix(self.shine, other.shine, t),
            texture: mix(self.texture, other.texture, t),
            fog: self.fog + (other.fog - self.fog) * t,
        }
    }
}

pub struct Engine {
    /// The data each command had last, its command still in the high byte.
    pub state: [u32; 256],
    bones: [f32; 96],
    world: [f32; 12],
    view: [f32; 12],
    projection: [f32; 16],
    texture: [f32; 12],
    /// Where the next number of each matrix goes.
    feeds: [usize; 5],
    palette: Vec<u8>,
    /// The registers that run the list.
    runs: bool,
    list: u32,
    stall: u32,
    returns: [u32; 2],
    offsets: [u32; 2],
    offset: u32,
    vertices: u32,
    indices: u32,
    depth: u32,
    status: u32,
    mask: u32,
    kept: std::collections::BTreeMap<u32, u32>,
    /// The interrupts of a list that ran, and when they are due.
    due: Option<(u64, u32)>,
    /// What the last list took, in pixels and vertices, for its time.
    work: u64,
    /// The primitives and the pixels drawn, for a report.
    pub drawn: u64,
    pub painted: u64,
    /// What is drawn, a line for each primitive, while there is a list for it.
    pub told: Option<Vec<String>>,
}

impl Default for Engine {
    fn default() -> Self {
        Self {
            state: std::array::from_fn(|n| (n as u32) << 24),
            bones: [0.0; 96],
            world: [0.0; 12],
            view: [0.0; 12],
            projection: [0.0; 16],
            texture: [0.0; 12],
            feeds: [0; 5],
            palette: vec![0; 1024 + 64],
            runs: false,
            list: 0,
            stall: 0,
            returns: [0; 2],
            offsets: [0; 2],
            offset: 0,
            vertices: 0,
            indices: 0,
            depth: 0,
            status: 0,
            mask: 0,
            kept: std::collections::BTreeMap::new(),
            due: None,
            work: 0,
            drawn: 0,
            painted: 0,
            told: None,
        }
    }
}

impl Engine {
    /// Starts anew, as when the console does; what was counted for the report stays.
    pub fn reset(&mut self) {
        *self = Self { drawn: self.drawn, painted: self.painted, told: self.told.take(), ..Self::default() };
    }

    pub fn line(&self) -> bool {
        self.status & self.mask != 0
    }

    pub fn data(&self, op: usize) -> u32 {
        self.state[op] & 0xff_ffff
    }

    fn on(&self, op: usize) -> bool {
        self.state[op] & 1 != 0
    }

    fn color(&self, op: usize) -> Three {
        let color = self.data(op).to_le_bytes();
        [0, 1, 2].map(|n| f32::from(color[n]) / 255.0)
    }

    pub fn load(&self, at: u32) -> u32 {
        match at {
            0x000 => 0,
            // The video memory's size, in kilobytes.
            0x008 => 0x800,
            0x100 => u32::from(self.runs || self.due.is_some()) | [0, 0x100, 0x300][self.depth.min(2) as usize],
            0x108 => self.list,
            0x10c => self.stall,
            0x110 | 0x114 => self.returns[(at as usize - 0x110) / 4],
            0x118 => self.vertices,
            0x11c => self.indices,
            0x120 => self.offset,
            0x124 | 0x128 => self.offsets[(at as usize - 0x124) / 4],
            0x304 => self.status,
            0x308 => self.mask,
            0x800..0xc00 => self.state[(at as usize - 0x800) / 4],
            0xc00..0xd80 => self.bones[(at as usize - 0xc00) / 4].to_bits() >> 8,
            0xd80..0xdb0 => self.world[(at as usize - 0xd80) / 4].to_bits() >> 8,
            0xdb0..0xde0 => self.view[(at as usize - 0xdb0) / 4].to_bits() >> 8,
            0xde0..0xe20 => self.projection[(at as usize - 0xde0) / 4].to_bits() >> 8,
            0xe20..0xe50 => self.texture[(at as usize - 0xe20) / 4].to_bits() >> 8,
            _ => self.kept.get(&at).copied().unwrap_or(0),
        }
    }

    pub fn store(&mut self, at: u32, value: u32, now: u64, reach: &mut Reach) {
        match at {
            0x000 => {}
            0x100 => {
                self.runs = value & 1 != 0;
                self.depth = u32::from(value & 0x100 != 0) + u32::from(value & 0x200 != 0);
                self.go(now, reach);
            }
            0x108 => self.list = value,
            0x10c => {
                self.stall = value;
                self.go(now, reach);
            }
            0x110 | 0x114 => self.returns[(at as usize - 0x110) / 4] = value,
            0x118 => self.vertices = value,
            0x11c => self.indices = value,
            0x120 => self.offset = value,
            0x124 | 0x128 => self.offsets[(at as usize - 0x124) / 4] = value,
            0x308 => self.mask |= value,
            0x30c => self.mask &= !value,
            0x310 => self.status &= !value,
            _ => {
                self.kept.insert(at, value);
            }
        }
    }

    /// Lets the interrupts of a list that ran come when they are due; whether one did.
    pub fn tick(&mut self, now: u64) -> bool {
        match self.due {
            Some((at, bits)) if at <= now => {
                self.due = None;
                self.status |= bits;
                true
            }
            _ => false,
        }
    }

    /// Runs the list up to its stall address or its end.
    fn go(&mut self, now: u64, reach: &mut Reach) {
        if !self.runs || self.due.is_some() {
            return;
        }
        self.work = 0;
        let mut asks = 0;
        while self.list != self.stall {
            let word = reach.word(self.list);
            self.list = self.list.wrapping_add(4);
            let (op, data) = ((word >> 24) as usize, word & 0xff_ffff);
            self.work += 1;
            self.state[op] = word;
            match op {
                op::VERTICES => self.vertices = self.address(data),
                op::INDICES => self.indices = self.address(data),
                op::OFFSET => self.offset = data << 8,
                op::ORIGIN => self.offset = self.list.wrapping_sub(4),
                op::JUMP => self.list = self.address(data) & !3,
                // Every box is taken to be in sight.
                op::BOX | op::BOX_JUMP => {}
                op::CALL => {
                    if let Some(kept) = self.returns.get_mut(self.depth as usize) {
                        *kept = self.list;
                        self.offsets[self.depth as usize] = self.offset;
                        self.depth += 1;
                    }
                    self.list = self.address(data) & !3;
                }
                op::RETURN => {
                    if self.depth > 0 {
                        self.depth -= 1;
                        self.list = self.returns[self.depth as usize];
                        self.offset = self.offsets[self.depth as usize];
                    }
                }
                op::SIGNAL => asks |= SIGNALLED,
                op::FINISH => asks |= FINISHED,
                op::END => {
                    self.runs = false;
                    asks |= ENDED;
                    break;
                }
                op::PRIMITIVE => self.primitive(data, reach),
                op::BEZIER | op::SPLINE => self.patch(op == op::SPLINE, data, reach),
                op::BONE | op::WORLD | op::VIEW | op::PROJECTION | op::TEXTURE => {
                    let which = [op::BONE, op::WORLD, op::VIEW, op::PROJECTION, op::TEXTURE].iter().position(|m| *m == op).unwrap_or(0);
                    self.feeds[which] = data as usize & 0x7f;
                }
                0x2b | 0x3b | 0x3d | 0x3f | 0x41 => {
                    let (which, matrix): (usize, &mut [f32]) = match op {
                        0x2b => (0, &mut self.bones),
                        0x3b => (1, &mut self.world),
                        0x3d => (2, &mut self.view),
                        0x3f => (3, &mut self.projection),
                        _ => (4, &mut self.texture),
                    };
                    if let Some(number) = matrix.get_mut(self.feeds[which]) {
                        *number = float(data);
                    }
                    self.feeds[which] += 1;
                }
                op::LOAD_PALETTE => {
                    let from = self.data(op::PALETTE) | (self.data(op::PALETTE_HIGH) & 0xf_0000) << 8;
                    let size = (data as usize & 0x3f) * 32;
                    let bytes = reach.at(from);
                    let size = size.min(bytes.len()).min(self.palette.len());
                    self.palette[..size].copy_from_slice(&bytes[..size]);
                }
                op::COPY => self.copy(data, reach),
                _ => {}
            }
        }
        if asks != 0 {
            self.due = Some((now + 200 + self.work, asks));
        }
    }

    fn address(&self, data: u32) -> u32 {
        ((self.data(op::BASE) << 8 & 0xff00_0000 | data).wrapping_add(self.offset)) & 0x0fff_ffff
    }

    /// Copies a rectangle of pixels from one place in memory to another.
    fn copy(&mut self, data: u32, reach: &mut Reach) {
        let bytes = if data & 1 != 0 { 4 } else { 2 };
        let place = |from: usize, wide: usize| (self.data(from) & 0xff_fff0 | (self.data(wide) & 0xff_0000) << 8, self.data(wide) & 0x7fc);
        let two = |op: usize| (self.data(op) & 0x3ff, self.data(op) >> 10 & 0x3ff);
        let (from, from_wide) = place(op::COPY_FROM, op::COPY_FROM_WIDTH);
        let (to, to_wide) = place(op::COPY_TO, op::COPY_TO_WIDTH);
        let ((from_x, from_y), (to_x, to_y), (wide, high)) = (two(op::COPY_FROM_AT), two(op::COPY_TO_AT), two(op::COPY_SIZE));
        let row = ((wide + 1) * bytes) as usize;
        self.work += u64::from((wide + 1) * (high + 1)) / 2;
        for y in 0..=high {
            let source = from + ((from_y + y) * from_wide + from_x) * bytes;
            let target = to + ((to_y + y) * to_wide + to_x) * bytes;
            let line = reach.at(source).get(..row).map(<[u8]>::to_vec);
            if let (Some(line), Some(there)) = (line, reach.at_mut(target).get_mut(..row)) {
                there.copy_from_slice(&line);
            }
        }
    }

    /// The vertices of a drawing, `count` of them, and moves the list's pointers past them.
    fn vertices(&mut self, count: u32, reach: &Reach) -> Vec<Vertex> {
        let layout = Layout::new(self.data(op::VERTEX));
        let wide = layout.size * layout.morphs;
        let alpha = self.data(op::AMBIENT_ALPHA) & 0xff;
        let plain = (self.data(op::AMBIENT) | alpha << 24).to_le_bytes().map(f32::from);
        let format = layout.kind >> 11 & 3;
        let mut out = Vec::with_capacity(count as usize);
        for n in 0..count {
            let which = match format {
                1 => u32::from(reach.at(self.indices + n).first().copied().unwrap_or(0)),
                2 => u32::from(reach.at(self.indices + 2 * n).first_chunk().map_or(0, |two| u16::from_le_bytes(*two))),
                3 => reach.word(self.indices + 4 * n),
                _ => n,
            };
            let from = self.vertices.wrapping_add(which.wrapping_mul(wide));
            let Some(bytes) = reach.at(from).get(..wide as usize) else {
                out.push(Vertex::default());
                continue;
            };
            if layout.morphs == 1 {
                out.push(layout.one(bytes, plain));
                continue;
            }
            // A morphed vertex is the sum of its forms, each by its weight.
            let mut sum = Vertex::default();
            for (form, bytes) in bytes.chunks_exact(layout.size as usize).enumerate() {
                let (one, weight) = (layout.one(bytes, plain), float(self.data(op::MORPH + form)));
                (0..3).for_each(|n| sum.place[n] += one.place[n] * weight);
                (0..3).for_each(|n| sum.normal[n] += one.normal[n] * weight);
                (0..4).for_each(|n| sum.color[n] += one.color[n] * weight);
                (0..2).for_each(|n| sum.texture[n] += one.texture[n] * weight);
                (0..8).for_each(|n| sum.weights[n] += one.weights[n] * weight);
            }
            out.push(sum);
        }
        match format {
            0 => self.vertices = self.vertices.wrapping_add(count * wide),
            _ => self.indices = self.indices.wrapping_add(count << (format - 1)),
        }
        out
    }

    fn is_flat(&self) -> bool {
        self.data(op::VERTEX) >> 23 & 1 != 0
    }

    /// A vertex through the matrices and the lights.
    fn placed(&self, vertex: &Vertex) -> Placed {
        if self.is_flat() {
            let [x, y, z] = vertex.place;
            return Placed {
                clip: [x, y, z, 1.0],
                color: vertex.color,
                shine: [0.0; 3],
                texture: [vertex.texture[0], vertex.texture[1], 1.0],
                fog: 1.0,
            };
        }
        let kind = self.data(op::VERTEX);
        let (mut place, mut normal) = (vertex.place, vertex.normal);
        if self.on(op::REVERSED) {
            normal = normal.map(|x| -x);
        }
        if kind >> 9 & 3 != 0 {
            let (mut to, mut turned) = ([0.0; 3], [0.0; 3]);
            for n in 0..(kind >> 14 & 7) as usize + 1 {
                let (bone, weight) = (&self.bones[12 * n..12 * n + 12], vertex.weights[n]);
                let (moved, way) = (through(bone, place, 1.0), through(bone, normal, 0.0));
                (0..3).for_each(|n| to[n] += moved[n] * weight);
                (0..3).for_each(|n| turned[n] += way[n] * weight);
            }
            (place, normal) = (to, turned);
        }
        let world = through(&self.world, place, 1.0);
        let turned = unit(through(&self.world, normal, 0.0));
        let seen = through(&self.view, world, 1.0);
        let p = &self.projection;
        let clip = std::array::from_fn(|n| p[n] * seen[0] + p[n + 4] * seen[1] + p[n + 8] * seen[2] + p[n + 12]);
        let (color, shine) = if self.on(op::LIGHTING) { self.lit(vertex, world, turned) } else { (vertex.color, [0.0; 3]) };
        let scale = |n: usize| float(self.data(op::TEXTURE_SCALE + n));
        let texture = match self.data(op::MAPPING) & 3 {
            1 => {
                let from = match self.data(op::MAPPING) >> 8 & 3 {
                    0 => vertex.place,
                    1 => [vertex.texture[0], vertex.texture[1], 0.0],
                    2 => unit(vertex.normal),
                    _ => vertex.normal,
                };
                through(&self.texture, from, 1.0)
            }
            2 => {
                // The two lights whose directions span the picture of the surroundings.
                let of = |n: u32| (dot(unit(self.three(op::LIGHT_PLACE + 3 * n as usize)), turned) + 1.0) / 2.0;
                let map = self.data(op::SHADE_MAP);
                [of(map & 3), of(map >> 8 & 3), 1.0]
            }
            _ => [vertex.texture[0] * scale(0) + scale(2), vertex.texture[1] * scale(1) + scale(3), 1.0],
        };
        let fog = if self.on(op::FOGGING) {
            ((seen[2] + float(self.data(op::FOG_END))) * float(self.data(op::FOG_SLOPE))).clamp(0.0, 1.0)
        } else {
            1.0
        };
        Placed { clip, color, shine, texture, fog }
    }

    fn three(&self, op: usize) -> Three {
        [0, 1, 2].map(|n| float(self.data(op + n)))
    }

    /// The colour the lights give a vertex, and the shine on it.
    fn lit(&self, vertex: &Vertex, world: Three, normal: Three) -> ([f32; 4], Three) {
        let own: Three = [0, 1, 2].map(|n| vertex.color[n] / 255.0);
        let colored = self.data(op::VERTEX) >> 2 & 7 != 0;
        let from = if colored { self.data(op::MATERIAL) } else { 0 };
        let material = |bit: u32, op: usize| if from >> bit & 1 != 0 { own } else { self.color(op) };
        let (ambient, diffuse, specular) = (material(0, op::AMBIENT), material(1, op::DIFFUSE), material(2, op::SPECULAR));
        let alpha = if from & 1 != 0 { vertex.color[3] / 255.0 } else { (self.data(op::AMBIENT_ALPHA) & 0xff) as f32 / 255.0 };
        let scene = self.color(op::SCENE);
        let emitted = self.color(op::EMISSIVE);
        let mut sum: Three = std::array::from_fn(|n| emitted[n] + ambient[n] * scene[n]);
        let mut shine = [0.0; 3];
        let exponent = float(self.data(op::SHININESS));
        for light in (0..4).filter(|light| self.on(op::LIGHT + light)) {
            let kind = self.data(op::LIGHT_KIND + light);
            let (computes, shape) = (kind & 3, kind >> 8 & 3);
            let place = self.three(op::LIGHT_PLACE + 3 * light);
            let mut way = if shape == 0 { place } else { std::array::from_fn(|n| place[n] - world[n]) };
            let far = dot(way, way).sqrt();
            way = unit(way);
            let mut strength = 1.0;
            if shape != 0 {
                let fall = self.three(op::LIGHT_FALL + 3 * light);
                strength = (1.0 / (fall[0] + fall[1] * far + fall[2] * far * far)).clamp(0.0, 1.0);
            }
            if shape == 2 {
                let toward = unit(self.three(op::LIGHT_WAY + 3 * light));
                let inside = -dot(way, toward);
                strength *= if inside >= float(self.data(op::LIGHT_CUT + light)) {
                    inside.max(0.0).powf(float(self.data(op::LIGHT_EXPONENT + light)))
                } else {
                    0.0
                };
            }
            let colors = [0, 1, 2].map(|n| self.color(op::LIGHT_COLOR + 3 * light + n));
            let mut faced = dot(way, normal);
            if computes == 2 {
                faced = faced.max(0.0).powf(exponent);
            }
            let faced = faced.max(0.0);
            (0..3).for_each(|n| sum[n] += (colors[0][n] * ambient[n] + colors[1][n] * diffuse[n] * faced) * strength);
            if computes == 1 && faced > 0.0 {
                let half = unit([way[0], way[1], way[2] + 1.0]);
                let glint = dot(half, normal).max(0.0).powf(exponent);
                (0..3).for_each(|n| shine[n] += colors[2][n] * specular[n] * glint * strength);
            }
        }
        let alpha = alpha * (self.data(op::SCENE_ALPHA) & 0xff) as f32;
        // The shine goes on after the texture, or with the rest before it.
        if self.on(op::LIGHT_MODE) {
            ([sum[0], sum[1], sum[2]].map(|x| x.clamp(0.0, 1.0) * 255.0).with_alpha(alpha), shine.map(|x| x.clamp(0.0, 1.0) * 255.0))
        } else {
            let whole: Three = std::array::from_fn(|n| (sum[n] + shine[n]).clamp(0.0, 1.0) * 255.0);
            (whole.with_alpha(alpha), [0.0; 3])
        }
    }

    /// A vertex on the screen, in sixteenths of a pixel.
    fn cornered(&self, placed: &Placed) -> Corner {
        let color = |n: usize| placed.color[n].clamp(0.0, 255.0);
        let mut corner = Corner {
            color: std::array::from_fn(color),
            shine: placed.shine,
            texture: placed.texture,
            fog: placed.fog,
            ..Corner::default()
        };
        if self.is_flat() {
            (corner.x, corner.y) = ((placed.clip[0] * 16.0) as i32, (placed.clip[1] * 16.0) as i32);
            (corner.z, corner.part) = (placed.clip[2].clamp(0.0, 65535.0), 1.0);
            return corner;
        }
        let part = 1.0 / placed.clip[3];
        let port = |n: usize| placed.clip[n] * part * float(self.data(op::VIEWPORT + n)) + float(self.data(op::VIEWPORT + 3 + n));
        let moved = |n: usize| (self.data(op::SCREEN + n) & 0xffff) as i32;
        // The screen's coordinates wrap nowhere, but a wild one must stay in range.
        let sixteenths = |x: f32| (x * 16.0).clamp(-1.0e6, 1.0e6) as i32;
        (corner.x, corner.y) = (sixteenths(port(0)) - moved(0), sixteenths(port(1)) - moved(1));
        corner.z = port(2).clamp(0.0, 65535.0);
        corner.part = part;
        corner.texture = placed.texture.map(|x| x * part);
        corner
    }

    fn painter(&self) -> Painter {
        let mut painter = Painter::new(&self.state, self.is_flat());
        if painter.image.is_some() {
            painter.palette.copy_from_slice(&self.palette[..1024]);
        }
        painter
    }

    fn primitive(&mut self, data: u32, reach: &mut Reach) {
        let (count, kind) = (data & 0xffff, data >> 16 & 7);
        let vertices: Vec<Placed> = self.vertices(count, reach).iter().map(|vertex| self.placed(vertex)).collect();
        self.work += 8 * u64::from(count);
        self.drawn += 1;
        let mut painter = self.painter();
        self.draw(&mut painter, kind, &vertices);
        painter.finish(reach);
        self.work += painter.painted / 4;
        self.painted += painter.painted;
        if let Some(told) = &mut self.told {
            let on = |op: usize| self.state[op] & 1;
            let word = |op: usize| self.state[op] & 0xff_ffff;
            let corners: Vec<String> =
                vertices.iter().take(3).map(|v| format!("{:.1?} rgba {:.0?} uv {:.1?}", v.clip, v.color, v.texture)).collect();
            told.push(format!(
                "kind {kind} count {count} type {:06x} painted {} to {:06x}/{:06x}.{} clear {:06x} image {} {:06x}/{:06x} {:x} f{:x} fn {:06x} blend {} {:06x} alpha {} {:06x} depth {} {:06x} stencil {} {:06x} {:06x} keep {:06x} {:06x} light {} fog {} cull {} scissor {:06x} {:06x}: {}",
                word(op::VERTEX), painter.painted, word(op::FRAME), word(op::FRAME_WIDTH), word(op::PIXEL), word(op::CLEAR),
                on(op::TEXTURING), word(op::IMAGE), word(op::IMAGE_WIDTH), word(op::IMAGE_SIZE), word(op::IMAGE_FORMAT), word(op::FUNCTION),
                on(op::BLENDING), word(op::BLEND), on(op::ALPHA_TESTING), word(op::ALPHA_TEST), on(op::DEPTH_TESTING), word(op::DEPTH_TEST),
                on(op::STENCIL_TESTING), word(op::STENCIL_TEST), word(op::STENCIL_DOES), word(op::KEPT), word(op::KEPT_ALPHA),
                on(op::LIGHTING), on(op::FOGGING), on(op::CULLING), word(op::SCISSOR), word(op::SCISSOR + 1), corners.join(" | "),
            ));
        }
    }

    fn draw(&self, painter: &mut Painter, kind: u32, v: &[Placed]) {
        match kind {
            0 => v.iter().filter(|a| self.is_flat() || a.clip[3] > 0.0).for_each(|a| painter.point(&self.cornered(a))),
            1 => v.chunks_exact(2).for_each(|two| self.line_between(painter, [two[0], two[1]])),
            2 => v.windows(2).for_each(|two| self.line_between(painter, [two[0], two[1]])),
            3 => v.chunks_exact(3).for_each(|three| self.triangle(painter, [three[0], three[1], three[2]])),
            4 => {
                for (n, three) in v.windows(3).enumerate() {
                    let three = if n & 1 == 0 { [three[0], three[1], three[2]] } else { [three[1], three[0], three[2]] };
                    // A strip is as flat as its last vertex.
                    self.triangle(painter, three);
                }
            }
            5 => {
                for two in v.get(1..).unwrap_or(&[]).windows(2) {
                    self.triangle(painter, [v[0], two[0], two[1]]);
                }
            }
            6 => {
                for two in v.chunks_exact(2) {
                    if self.is_flat() || two[0].clip[3] > 0.0 && two[1].clip[3] > 0.0 {
                        painter.sprite(&self.cornered(&two[0]), &self.cornered(&two[1]));
                    }
                }
            }
            _ => {}
        }
    }

    fn line_between(&self, painter: &mut Painter, two: [Placed; 2]) {
        if self.is_flat() || two.iter().all(|a| a.clip[3] > 0.0) {
            painter.line(&self.cornered(&two[0]), &self.cornered(&two[1]));
        }
    }

    /// A triangle, cut at the plane nothing is seen before.
    fn triangle(&self, painter: &mut Painter, three: [Placed; 3]) {
        // The side that is left out, when one is.
        let hidden = (self.on(op::CULLING) && !painter.clears()).then(|| self.on(op::CULL));
        let mut paint = |three: [&Placed; 3]| {
            let corners = three.map(|a| self.cornered(a));
            let [a, b, c] = &corners;
            let area = i64::from(b.x - a.x) * i64::from(c.y - a.y) - i64::from(b.y - a.y) * i64::from(c.x - a.x);
            if hidden.is_none_or(|front| if front { area > 0 } else { area < 0 }) {
                painter.triangle(&corners);
            }
        };
        if self.is_flat() {
            paint([&three[0], &three[1], &three[2]]);
            return;
        }
        let before = |a: &Placed| a.clip[2] + a.clip[3];
        if three.iter().all(|a| before(a) >= 0.0 && a.clip[3] > 0.0) {
            // One that is wholly past the far plane is not drawn, unless depths are clamped.
            if self.on(op::DEPTH_CLAMP) || three.iter().any(|a| a.clip[2] <= a.clip[3]) {
                paint([&three[0], &three[1], &three[2]]);
            }
            return;
        }
        let mut kept: Vec<Placed> = Vec::with_capacity(4);
        for n in 0..3 {
            let (a, b) = (&three[n], &three[(n + 1) % 3]);
            let (from, to) = (before(a), before(b));
            if from >= 0.0 {
                kept.push(*a);
            }
            if (from >= 0.0) != (to >= 0.0) {
                kept.push(a.between(b, from / (from - to)));
            }
        }
        for n in 1..kept.len().saturating_sub(1) {
            if [0, n, n + 1].iter().all(|n| kept[*n].clip[3] > 0.0) {
                paint([&kept[0], &kept[n], &kept[n + 1]]);
            }
        }
    }

    /// A curved surface over a net of control points, drawn as the triangles it is divided in.
    fn patch(&mut self, spline: bool, data: u32, reach: &mut Reach) {
        let (wide, high) = ((data & 0xff) as usize, (data >> 8 & 0xff) as usize);
        let points = self.vertices((wide * high) as u32, reach);
        if wide < 4 || high < 4 {
            return;
        }
        let division = |n: u32| ((self.data(op::DIVISION) >> n & 0x7f) as usize).max(1);
        let (across, down) = (division(0), division(8));
        let along = |count: usize, division: usize, ends: u32| {
            if spline { spline_weights(count, division, ends) } else { bezier_weights(count, division) }
        };
        let (us, vs) = (along(wide, across, data >> 16 & 3), along(high, down, data >> 18 & 3));
        let textured = self.data(op::VERTEX) & 3 != 0;
        let mut net = Vec::with_capacity(us.len() * vs.len());
        for (v, by_v, slope_v, t) in &vs {
            for (u, by_u, slope_u, s) in &us {
                let mut out = Vertex::default();
                let (mut du, mut dv) = ([0.0f32; 3], [0.0f32; 3]);
                for j in 0..4 {
                    for i in 0..4 {
                        let (point, weight) = (&points[(v + j) * wide + u + i], by_u[i] * by_v[j]);
                        for n in 0..3 {
                            out.place[n] += point.place[n] * weight;
                            du[n] += point.place[n] * slope_u[i] * by_v[j];
                            dv[n] += point.place[n] * by_u[i] * slope_v[j];
                        }
                        (0..4).for_each(|n| out.color[n] += point.color[n] * weight);
                        (0..2).for_each(|n| out.texture[n] += point.texture[n] * weight);
                    }
                }
                if !textured {
                    out.texture = [*s, *t];
                }
                out.normal = unit([du[1] * dv[2] - du[2] * dv[1], du[2] * dv[0] - du[0] * dv[2], du[0] * dv[1] - du[1] * dv[0]]);
                if self.on(op::PATCH_FACE) {
                    out.normal = out.normal.map(|x| -x);
                }
                net.push(self.placed(&out));
            }
        }
        self.work += 20 * net.len() as u64;
        self.drawn += 1;
        let mut painter = self.painter();
        let row = us.len();
        let kind = self.data(op::PATCH) & 3;
        for y in 0..vs.len() - 1 {
            for x in 0..row - 1 {
                let [a, b, c, d] = [y * row + x, y * row + x + 1, (y + 1) * row + x, (y + 1) * row + x + 1].map(|n| net[n]);
                match kind {
                    0 => {
                        self.triangle(&mut painter, [a, c, b]);
                        self.triangle(&mut painter, [b, c, d]);
                    }
                    1 => {
                        self.line_between(&mut painter, [a, b]);
                        self.line_between(&mut painter, [a, c]);
                    }
                    _ => painter.point(&self.cornered(&a)),
                }
            }
        }
        painter.finish(reach);
        self.work += painter.painted / 4;
        self.painted += painter.painted;
    }

    /// The image the state names, for a report.
    pub fn image(&self) -> Option<Image> {
        Image::new(&self.state)
    }
}

trait WithAlpha {
    fn with_alpha(self, alpha: f32) -> [f32; 4];
}

impl WithAlpha for Three {
    fn with_alpha(self, alpha: f32) -> [f32; 4] {
        [self[0], self[1], self[2], alpha]
    }
}

/// A step along one side of a patch: the first of its four control points, their weights, the
/// weights' slopes, and the texture coordinate when the points have none.
type Step = (usize, [f32; 4], [f32; 4], f32);

fn bezier_weights(count: usize, division: usize) -> Vec<Step> {
    let patches = (count - 1) / 3;
    (0..=patches * division)
        .map(|n| {
            let patch = (n / division).min(patches - 1);
            let t = (n - patch * division) as f32 / division as f32;
            let s = 1.0 - t;
            let weights = [s * s * s, 3.0 * t * s * s, 3.0 * t * t * s, t * t * t];
            let slopes = [-3.0 * s * s, 3.0 * s * s - 6.0 * t * s, 6.0 * t * s - 3.0 * t * t, 3.0 * t * t];
            (3 * patch, weights, slopes, patch as f32 + t)
        })
        .collect()
}

/// The weights of a cubic spline whose ends are open or closed, a bit each.
fn spline_weights(count: usize, division: usize, ends: u32) -> Vec<Step> {
    let patches = count - 3;
    let mut knots: Vec<f32> = (0..count + 4).map(|n| n as f32 - 3.0).collect();
    if ends & 1 != 0 {
        knots[..3].fill(0.0);
    }
    if ends & 2 != 0 {
        knots[count + 1..].fill(patches as f32);
    }
    let basis = |first: usize, t: f32, degree: usize| {
        // The weights of the points `first..first + 4` by the recurrence over the degrees.
        let mut weights = [0.0f32; 5];
        weights[3] = 1.0;
        for d in 1..=degree {
            for n in 0..4 {
                let k = first + n;
                let left = knots[k + d] - knots[k];
                let right = knots[k + d + 1] - knots[k + 1];
                let a = if left > 0.0 { (t - knots[k]) / left * weights[n] } else { 0.0 };
                let b = if right > 0.0 { (knots[k + d + 1] - t) / right * weights[n + 1] } else { 0.0 };
                weights[n] = a + b;
            }
        }
        [weights[0], weights[1], weights[2], weights[3]]
    };
    (0..=patches * division)
        .map(|n| {
            let patch = (n / division).min(patches - 1);
            let t = n as f32 / division as f32;
            let near = basis(patch, t, 3);
            let (from, to) = (basis(patch, t - 0.01, 3), basis(patch, t + 0.01, 3));
            (patch, near, std::array::from_fn(|n| (to[n] - from[n]) * 50.0), t)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(engine: &mut Engine, ram: &mut [u8], vram: &mut [u8], words: &[u32]) {
        for (n, word) in words.iter().enumerate() {
            ram[4 * n..4 * n + 4].copy_from_slice(&word.to_le_bytes());
        }
        let mut reach = Reach { ram, vram };
        engine.store(0x108, 0x0800_0000, 0, &mut reach);
        engine.store(0x10c, 0, 0, &mut reach);
        engine.store(0x100, 1, 0, &mut reach);
    }

    fn word(op: usize, data: u32) -> u32 {
        (op as u32) << 24 | data
    }

    #[test]
    fn a_sprite_fills_its_rectangle_and_the_end_asks() {
        let (mut engine, mut ram, mut vram) = (Engine::default(), vec![0; 0x1000], vec![0; 0x20_0000]);
        // A colour of 32 bits, then x, y and z in halves, on the screen's coordinates.
        for (at, color, x, y) in [(0x800, 0u32, 2i16, 1i16), (0x80c, 0xff33_2211, 5, 3)] {
            ram[at..at + 4].copy_from_slice(&color.to_le_bytes());
            ram[at + 4..at + 6].copy_from_slice(&x.to_le_bytes());
            ram[at + 6..at + 8].copy_from_slice(&y.to_le_bytes());
        }
        engine.store(0x308, 0xe, 0, &mut Reach { ram: &mut [], vram: &mut [] });
        run(
            &mut engine,
            &mut ram,
            &mut vram,
            &[
                word(op::BASE, 0x08_0000),
                word(op::VERTEX, 1 << 23 | 2 << 7 | 7 << 2),
                word(op::VERTICES, 0x800),
                word(op::FRAME_WIDTH, 0x04_0000 | 512),
                word(op::PIXEL, 3),
                word(op::SCISSOR + 1, 271 << 10 | 479),
                word(op::REGION + 1, 271 << 10 | 479),
                word(op::PRIMITIVE, 6 << 16 | 2),
                word(op::FINISH, 0),
                word(op::END, 0),
            ],
        );
        let pixel = |x: usize, y: usize| u32::from_le_bytes(vram[4 * (512 * y + x)..][..4].try_into().unwrap()) & 0xff_ffff;
        assert_eq!([pixel(1, 1), pixel(2, 1), pixel(4, 2), pixel(5, 2), pixel(4, 3)], [0, 0x33_2211, 0x33_2211, 0, 0]);
        assert!(!engine.line());
        assert_eq!(engine.load(0x100) & 1, 1, "it is busy until it asks");
        engine.tick(1 << 30);
        assert!(engine.line());
        assert_eq!((engine.load(0x304), engine.load(0x100) & 1), (FINISHED | ENDED, 0));
    }

    #[test]
    fn a_list_waits_at_its_stall_address() {
        let (mut engine, mut ram, mut vram) = (Engine::default(), vec![0; 0x100], vec![]);
        ram[8..12].copy_from_slice(&word(op::END, 0).to_le_bytes());
        let mut reach = Reach { ram: &mut ram, vram: &mut vram };
        engine.store(0x108, 0x0800_0000, 0, &mut reach);
        engine.store(0x10c, 0x0800_0008, 0, &mut reach);
        engine.store(0x100, 1, 0, &mut reach);
        assert_eq!((engine.load(0x108), engine.load(0x100)), (0x0800_0008, 1));
        engine.store(0x10c, 0, 0, &mut reach);
        assert_eq!(engine.load(0x108), 0x0800_000c);
    }

    #[test]
    fn the_weights_of_a_curve_sum_to_one() {
        for steps in [bezier_weights(7, 4), spline_weights(6, 4, 0), spline_weights(6, 4, 3)] {
            for (_, weights, slopes, _) in steps {
                assert!((weights.iter().sum::<f32>() - 1.0).abs() < 1e-4, "{weights:?}");
                assert!(slopes.iter().sum::<f32>().abs() < 1e-2, "{slopes:?}");
            }
        }
    }
}
