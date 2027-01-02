//! What the graphics chip draws. A program gives it vertices, a program that places each of them,
//! a program that colours each pixel between them, textures to read, and where the picture is in
//! its memory; this runs both programs as they are and writes the pixels there. What a program
//! asks for that is not drawn is kept by name, to be said at the end of a run.

use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;

use super::gpu::{Corners, Gpu, Points};
use super::kernel::Kernel;
use super::memory::Memory;
use super::place::{self, Plan};
use super::rsx::LOCAL;
use super::shade;
use crate::host::Frame;

pub(super) type Four = [f32; 4];

/// What a vertex carries out of its program: its place, then colours, fog and texture places.
pub(super) type Vertex = [Four; 16];

/// The memory a command names that is the program's own, not the chip's.
const MAIN: u32 = 0xfeed_0001;

/// What is kept between commands.
#[derive(Debug)]
pub struct Draw {
    /// The program that places vertices, four words an instruction, and where the next is loaded.
    program: Vec<u32>,
    load: usize,
    /// The numbers that program reads, and where the next are loaded.
    constants: Vec<Four>,
    constant: usize,
    /// What a vertex has for an input no array gives.
    defaults: [Four; 16],
    /// The shape being drawn, and the numbers of its vertices so far.
    primitive: u32,
    indices: Vec<u32>,
    /// What was asked for that is not drawn.
    pub missing: BTreeSet<String>,
    /// How many triangles were drawn, and in how many shapes.
    pub triangles: u64,
    pub shapes: u64,
    /// Shapes that take this many milliseconds of the host's time or more are said.
    pub slow: Option<u128>,
    /// Only every so many pictures are drawn, when this is more than one: the rest keep what
    /// was in their buffers. For getting through a run, not for looking at one.
    pub every: u64,
    /// The picture, by how many were shown before it, whose shapes are said one by one as they
    /// are drawn, and a folder the picture each is drawn to is written to after it.
    pub told: Option<(u64, Option<std::path::PathBuf>)>,
    /// The shapes of every picture that are left out, by their numbers within it: from one up
    /// to another.
    pub left: Vec<(u64, u64)>,
    /// How many shapes were drawn since a picture was last asked to be shown.
    nth: u64,
    /// The host's graphics processor, when it draws in place of the host.
    pub gpu: Option<Gpu>,
    /// How many times commands were read: what the memory has does not change within one.
    pub(super) turn: u64,
    /// The host's time that went to placing vertices, to drawing, and to bringing the memory up
    /// to date with the graphics processor.
    pub spent: [std::time::Duration; 3],
    /// The program that places vertices as it was last read from where it starts, until a word
    /// of it is loaded that is not the one it had.
    plan: Option<(usize, Rc<Plan>)>,
    /// The pixels' programs read before, by where in the memory each is.
    read: HashMap<u32, Read>,
    /// What the vertices of a shape are given to the graphics processor in, what their arrays
    /// are read into, and the numbers of those its triangles are made of, kept from shape to
    /// shape.
    given: Vec<u8>,
    arrays: Vec<u8>,
    named: Vec<u32>,
}

/// A pixel's program as it was read: the bytes the memory had for it, its instructions, what
/// could not be read of it, and its shape for each way its colours are kept.
#[derive(Debug)]
struct Read {
    bytes: Vec<u8>,
    steps: Rc<[Step]>,
    unread: Option<String>,
    shapes: [Option<u64>; 2],
}

/// The most programs read that are kept before all are let go of.
const KEPT: usize = 256;

impl Read {
    /// Takes the numbers among the instructions from other bytes for the program, when that
    /// is all they differ in: an instruction that reads such numbers has them after it. Gives
    /// whether it did, and then has those bytes in place of its own.
    fn renumbered(&mut self, bytes: &mut Vec<u8>) -> bool {
        let (mut at, mut other) = (0, Vec::new());
        for (nth, step) in self.steps.iter().enumerate() {
            if bytes[at..at + 16] != self.bytes[at..at + 16] {
                return false;
            }
            at += 16;
            if let Some(first) = step.from.iter().position(|operand| operand.kind == 2) {
                if bytes[at..at + 16] != self.bytes[at..at + 16] {
                    other.push((nth, first, at));
                }
                at += 16;
            }
        }
        if bytes[at..] != self.bytes[at..] {
            return false;
        }
        // The instructions are changed where they are unless a shape still holds them.
        if Rc::get_mut(&mut self.steps).is_none() {
            self.steps = self.steps.iter().copied().collect();
        }
        let steps = Rc::get_mut(&mut self.steps).expect("the instructions are held here alone");
        for (nth, first, at) in other {
            let (words, _) = bytes[at..at + 16].as_chunks::<4>();
            let number = [0, 1, 2, 3].map(|part| float(u32::from_be_bytes(words[part]).rotate_left(16)));
            // The numbers are kept with the operand that reads them and with those after it.
            steps[nth].from[first..].iter_mut().for_each(|operand| operand.constant = number);
        }
        std::mem::swap(&mut self.bytes, bytes);
        true
    }
}

impl Draw {
    /// Has the host's graphics processor draw from here on, keeping its shaders in a folder
    /// between runs. Gives its name.
    pub fn draw_with_vulkan(&mut self, folder: Option<std::path::PathBuf>) -> Result<String, String> {
        let gpu = Gpu::new(folder)?;
        let name = gpu.name().to_owned();
        self.gpu = Some(gpu);
        Ok(name)
    }
}

impl Default for Draw {
    fn default() -> Self {
        Self {
            program: vec![0; 512 * 4],
            load: 0,
            constants: vec![[0.0; 4]; 512],
            constant: 0,
            defaults: [[0.0, 0.0, 0.0, 1.0]; 16],
            primitive: 0,
            indices: Vec::new(),
            missing: BTreeSet::new(),
            triangles: 0,
            shapes: 0,
            slow: None,
            every: 0,
            told: None,
            left: Vec::new(),
            nth: 0,
            gpu: None,
            turn: 0,
            spent: [std::time::Duration::ZERO; 3],
            plan: None,
            read: HashMap::new(),
            given: Vec::new(),
            arrays: Vec::new(),
            named: Vec::new(),
        }
    }
}

/// One array of a vertex's inputs: where it is, how far apart its entries are, and their form.
#[derive(Clone, Copy)]
pub(super) struct Array {
    pub(super) at: u32,
    pub(super) stride: u32,
    pub(super) size: u32,
    pub(super) form: u32,
}

/// A texture as a pixel's program reads it.
#[derive(Clone, Copy, Default)]
pub(super) struct Sampler {
    pub(super) at: u32,
    pub(super) form: u32,
    pub(super) rows: bool,
    pub(super) whole: bool,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) pitch: u32,
    pub(super) wrap: [u32; 2],
    pub(super) smooth: bool,
    pub(super) remap: u32,
}

/// One thing a pixel's instruction reads.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Operand {
    pub(super) kind: u32,
    pub(super) index: usize,
    pub(super) half: bool,
    pub(super) swizzle: [usize; 4],
    pub(super) negate: bool,
    pub(super) absolute: bool,
    pub(super) constant: Four,
}

/// One instruction of a pixel's program.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Step {
    pub(super) op: u32,
    pub(super) to: usize,
    pub(super) to_half: bool,
    pub(super) nowhere: bool,
    pub(super) mask: [bool; 4],
    pub(super) saturate: bool,
    pub(super) sets: bool,
    pub(super) input: usize,
    pub(super) texture: usize,
    pub(super) signed: bool,
    pub(super) scale: u32,
    pub(super) from: [Operand; 3],
    pub(super) when: u32,
    pub(super) when_swizzle: [usize; 4],
    pub(super) when_of: usize,
    pub(super) sets_of: usize,
    /// For an instruction that chooses: the instruction its other part starts at, and the one
    /// after both parts.
    pub(super) otherwise: usize,
    pub(super) after: usize,
}

/// Everything a triangle's pixels need.
pub(super) struct Pass {
    pub(super) at: u32,
    pub(super) pitch: u32,
    /// The other pictures drawn to at once.
    pub(super) more: Vec<(u32, u32)>,
    /// Whether the program asks how fast something changes from a pixel to the next.
    pub(super) sloped: bool,
    pub(super) form: u32,
    pub(super) clip: [i32; 4],
    pub(super) offset: Four,
    pub(super) scale: Four,
    pub(super) steps: Rc<[Step]>,
    /// What [`shade::shape`] gives for the program and the way its colours are kept.
    pub(super) shape: u64,
    pub(super) used: u32,
    pub(super) half: bool,
    pub(super) samplers: [Sampler; 16],
    pub(super) blend: bool,
    pub(super) factors: [u32; 4],
    pub(super) equation: [u32; 2],
    pub(super) constant: Four,
    pub(super) alpha: Option<(u32, f32)>,
    pub(super) write: [bool; 4],
}

impl Array {
    /// How many bytes an entry is.
    fn bytes(&self) -> usize {
        let each = match self.form {
            2 => 4,
            4 | 7 => 1,
            _ => 2,
        };
        self.size.min(4) as usize * each
    }

    /// An entry from its bytes, as four parts. A form that is not known is kept.
    pub(super) fn decode(&self, bytes: &[u8], unknown: &mut Option<u32>) -> Four {
        let mut value = [0.0, 0.0, 0.0, 1.0];
        let short = |part: usize| u16::from_be_bytes([bytes[part * 2], bytes[part * 2 + 1]]);
        for part in 0..self.size.min(4) as usize {
            value[part] = match self.form {
                1 => f32::from(short(part) as i16) / 32767.0,
                2 => f32::from_be_bytes([bytes[part * 4], bytes[part * 4 + 1], bytes[part * 4 + 2], bytes[part * 4 + 3]]),
                3 => half(short(part)),
                // Bytes have no order to turn: four of them are the four parts as they lie.
                4 => f32::from(bytes[part]) / 255.0,
                5 => f32::from(short(part) as i16),
                7 => f32::from(bytes[part]),
                other => {
                    *unknown = Some(other);
                    0.0
                }
            };
        }
        value
    }

    /// The entries of the vertices one after the other, `stride` bytes apart in `read`, each as
    /// four numbers of four bytes in the host's order: for each vertex they are put `at` bytes
    /// into its `each` bytes of `out`.
    fn decode_all(&self, read: &[u8], stride: usize, out: &mut [u8], each: usize, at: usize, unknown: &mut Option<u32>) {
        let size = self.bytes();
        let vertices = out.chunks_exact_mut(each).enumerate();
        // Numbers of four bytes, which most are, are the same bits in the other order.
        if self.form == 2 {
            let rest = [0f32, 0.0, 0.0, 1.0].map(f32::to_le_bytes);
            for (n, vertex) in vertices {
                let (from, to) = (&read[n * stride..n * stride + size], &mut vertex[at..at + 16]);
                let (given, _) = from.as_chunks::<4>();
                for (part, to) in to.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    *to = given.get(part).map_or(rest[part], |bytes| [bytes[3], bytes[2], bytes[1], bytes[0]]);
                }
            }
            return;
        }
        for (n, vertex) in vertices {
            let value = self.decode(&read[n * stride..n * stride + size], unknown);
            for (to, part) in vertex[at..at + 16].as_chunks_mut::<4>().0.iter_mut().zip(value) {
                *to = part.to_le_bytes();
            }
        }
    }

    /// The entry of a number. One that is not all there reads as nothing.
    fn read(&self, memory: &Memory, index: u32, unknown: &mut Option<u32>) -> Four {
        let mut bytes = [0u8; 16];
        let _ = memory.read(self.at.wrapping_add(self.stride.wrapping_mul(index)), &mut bytes[..self.bytes()]);
        self.decode(&bytes, unknown)
    }
}

/// The places, among the numbers of a shape's vertices, of the corners of its triangles, three
/// each. A number that is the one to start over at is no vertex: the shape starts anew after
/// it. Nothing for a kind of shape that is not known.
pub(super) fn corners(primitive: u32, indices: &[u32], over: Option<u32>) -> Option<Vec<u32>> {
    let mut all = Vec::with_capacity(indices.len() * 3);
    let mut from = 0;
    while from <= indices.len() {
        let rest = &indices[from..];
        let count = over.and_then(|over| rest.iter().position(|index| *index == over)).unwrap_or(rest.len()) as u32;
        let at = |n: u32| from as u32 + n;
        match primitive {
            5 => all.extend((0..count - count % 3).map(at)),
            6 => (0..count.saturating_sub(2)).for_each(|n| all.extend([n, n + 1, n + 2].map(at))),
            7 | 10 => (0..count.saturating_sub(2)).for_each(|n| all.extend([0, n + 1, n + 2].map(at))),
            8 => (0..count / 4).for_each(|n| all.extend([n * 4, n * 4 + 1, n * 4 + 2, n * 4, n * 4 + 2, n * 4 + 3].map(at))),
            9 => (0..count.saturating_sub(2) / 2)
                .for_each(|n| all.extend([n * 2, n * 2 + 1, n * 2 + 2, n * 2 + 1, n * 2 + 3, n * 2 + 2].map(at))),
            _ => return None,
        }
        from += count as usize + 1;
    }
    Some(all)
}

/// How many corners [`corners`] gives for a shape of so many vertices that never starts anew:
/// they are the first of those it gives for a shape of more.
pub(super) fn cornered(primitive: u32, count: u32) -> Option<u32> {
    Some(match primitive {
        5 => count - count % 3,
        6 | 7 | 10 => count.saturating_sub(2) * 3,
        8 => count / 4 * 6,
        9 => count.saturating_sub(2) / 2 * 6,
        _ => return None,
    })
}

fn float(word: u32) -> f32 {
    f32::from_bits(word)
}

fn half(word: u16) -> f32 {
    let (sign, exponent, fraction) = (word >> 15, (word >> 10) & 0x1f, f32::from(word & 0x3ff));
    let value = match exponent {
        0 => fraction / 1024.0 * 2f32.powi(-14),
        31 if fraction == 0.0 => f32::INFINITY,
        31 => f32::NAN,
        _ => (1.0 + fraction / 1024.0) * 2f32.powi(i32::from(exponent) - 15),
    };
    if sign == 1 { -value } else { value }
}

fn dot(a: Four, b: Four, most: usize) -> f32 {
    (0..most).map(|n| a[n] * b[n]).sum()
}

fn each(a: Four, b: Four, with: impl Fn(f32, f32) -> f32) -> Four {
    [with(a[0], b[0]), with(a[1], b[1]), with(a[2], b[2]), with(a[3], b[3])]
}

fn truth(yes: bool) -> f32 {
    if yes { 1.0 } else { 0.0 }
}

/// Whether a number passes a condition of less, equal and greater, as three bits.
fn passes(value: f32, when: u32) -> bool {
    (value < 0.0 && when & 1 != 0) || (value == 0.0 && when & 2 != 0) || (value > 0.0 && when & 4 != 0)
}

/// Runs the program that places a vertex, from the instruction it starts at.
pub(super) fn transform(program: &[u32], start: usize, constants: &[Four], branches: u32, input: &Vertex) -> Vertex {
    let mut out = [[0.0, 0.0, 0.0, 1.0]; 16];
    let mut temp = [[0f32; 4]; 64];
    let mut conditions = [[0f32; 4]; 2];
    let mut address = [[0i32; 4]; 2];
    let mut stack = Vec::new();
    let mut at = start;
    for _ in 0..4096 {
        let Some(&[d0, d1, d2, d3]) = program.get(at * 4..at * 4 + 4) else { break };
        at += 1;
        let source = |n: usize, temp: &[Four; 64]| -> Four {
            let bits = [(d1 & 0xff) << 9 | d2 >> 23, (d2 >> 6) & 0x1_ffff, (d2 & 0x3f) << 11 | d3 >> 21][n];
            let whole = match bits & 3 {
                1 => temp[(bits >> 2 & 0x3f) as usize],
                2 => input[(d1 >> 8 & 0xf) as usize],
                3 => {
                    let mut index = (d1 >> 12 & 0x3ff) as i32;
                    if d3 & 2 != 0 {
                        index += address[(d0 >> 24 & 1) as usize][(d0 & 3) as usize];
                    }
                    constants.get((index & 511) as usize).copied().unwrap_or_default()
                }
                _ => [0.0; 4],
            };
            let mut value = [14, 12, 10, 8].map(|shift| whole[(bits >> shift & 3) as usize]);
            if d0 >> (21 + n) & 1 != 0 {
                value = value.map(f32::abs);
            }
            if bits >> 16 & 1 != 0 {
                value = value.map(|part| -part);
            }
            value
        };
        let (a, b, c) = (source(0, &temp), source(1, &temp), source(2, &temp));
        let when = d0 >> 10 & 7;
        let tested = |conditions: &[Four; 2]| -> [bool; 4] {
            let of = conditions[(d0 >> 25 & 1) as usize];
            [8, 6, 4, 2].map(|shift| passes(of[(d0 >> shift & 3) as usize], when))
        };
        let any = when == 7 || (when != 0 && tested(&conditions).contains(&true));
        let vector = d1 >> 22 & 0x1f;
        let scalar = d1 >> 27 & 0x1f;
        let mut results: [Option<Four>; 2] = [None, None];
        results[0] = match vector {
            0x01 | 0x0d => Some(a),
            0x02 => Some(each(a, b, |a, b| a * b)),
            // A sum is of the first operand and the third: the second is only multiplied by.
            0x03 => Some(each(a, c, |a, c| a + c)),
            0x04 => Some([a[0] * b[0] + c[0], a[1] * b[1] + c[1], a[2] * b[2] + c[2], a[3] * b[3] + c[3]]),
            0x05 => Some([dot(a, b, 3); 4]),
            0x06 => Some([dot(a, b, 3) + b[3]; 4]),
            0x07 => Some([dot(a, b, 4); 4]),
            0x08 => Some([1.0, a[1] * b[1], a[2], b[3]]),
            0x09 => Some(each(a, b, f32::min)),
            0x0a => Some(each(a, b, f32::max)),
            0x0b => Some(each(a, b, |a, b| truth(a < b))),
            0x0c => Some(each(a, b, |a, b| truth(a >= b))),
            0x0e => Some(a.map(|part| part - part.floor())),
            0x0f => Some(a.map(f32::floor)),
            0x10 => Some(each(a, b, |a, b| truth(a == b))),
            0x11 => Some([0.0; 4]),
            0x12 => Some(each(a, b, |a, b| truth(a > b))),
            0x13 => Some(each(a, b, |a, b| truth(a <= b))),
            0x14 => Some(each(a, b, |a, b| truth(a != b))),
            0x15 => Some([1.0; 4]),
            0x16 => Some(a.map(|part| {
                if part > 0.0 {
                    1.0
                } else if part < 0.0 {
                    -1.0
                } else {
                    0.0
                }
            })),
            _ => None,
        };
        let target = ((d0 >> 23 & 1) << 9 | (d2 & 0x3f) << 3 | d3 >> 29) as usize;
        let bit = (branches >> (d3 >> 23 & 0x1f) & 1 != 0) == (d3 >> 28 & 1 != 0);
        results[1] = match scalar {
            0x01 => Some([c[0]; 4]),
            0x02 => Some([1.0 / c[0]; 4]),
            0x03 => Some([(1.0 / c[0]).clamp(-1.8e19, 1.8e19); 4]),
            0x04 => Some([1.0 / c[0].abs().sqrt(); 4]),
            0x05 | 0x0e => Some([c[0].exp2(); 4]),
            0x06 | 0x0d => Some([c[0].abs().log2(); 4]),
            0x07 => Some([1.0, c[0].max(0.0), if c[0] > 0.0 { c[1].max(0.0).powf(c[3]) } else { 0.0 }, 1.0]),
            0x0f => Some([c[0].sin(); 4]),
            0x10 => Some([c[0].cos(); 4]),
            0x08 | 0x09 | 0x11 => {
                if if scalar == 0x11 { bit } else { any } {
                    at = target;
                }
                None
            }
            0x0a | 0x0b | 0x12 => {
                if if scalar == 0x12 { bit } else { any } {
                    stack.push(at);
                    at = target;
                }
                None
            }
            0x0c => {
                if any {
                    match stack.pop() {
                        Some(back) => at = back,
                        None => break,
                    }
                }
                None
            }
            _ => None,
        };
        for (is_scalar, result) in results.into_iter().enumerate() {
            let Some(mut value) = result else { continue };
            if when == 0 {
                continue;
            }
            let is_scalar = is_scalar == 1;
            let mask = if is_scalar { [20, 19, 18, 17] } else { [16, 15, 14, 13] }.map(|shift| d3 >> shift & 1 != 0);
            if d0 >> 26 & 1 != 0 {
                value = value.map(|part| part.clamp(0.0, 1.0));
            }
            let allowed = if d0 >> 13 & 1 != 0 && when != 7 { tested(&conditions) } else { [true; 4] };
            let is_result = (d0 >> 30 & 1 != 0) != is_scalar;
            let (result, kept) = ((d3 >> 2 & 0x1f) as usize, (if is_scalar { d3 >> 7 } else { d0 >> 15 } & 0x3f) as usize);
            for n in 0..4 {
                if !(mask[n] && allowed[n]) {
                    continue;
                }
                if is_result && result < 16 {
                    out[result][n] = value[n];
                }
                if kept != 0x3f {
                    if vector == 0x0d && !is_scalar {
                        address[kept & 1][n] = value[n].floor() as i32;
                    } else {
                        temp[kept][n] = value[n];
                    }
                }
                if d0 >> 14 & 1 != 0 || d0 >> 29 & 1 != 0 {
                    conditions[(d0 >> 25 & 1) as usize][n] = value[n];
                }
            }
        }
        if d3 & 1 != 0 {
            break;
        }
    }
    out
}

/// The most instructions a pixel's program is read for.
const LONGEST: usize = 4096;

/// Reads a pixel's program from its words, each asked for by how far it is from the first.
/// Gives its instructions and what it could not read, by name.
pub(super) fn steps_of(word: impl Fn(u32) -> Option<u32>) -> (Vec<Step>, Option<String>) {
    let mut all: Vec<Step> = Vec::new();
    let mut at = 0u32;
    let start = at;
    // Where each instruction is from the program's start, and where the ones that choose go,
    // which they say the same way.
    let mut places = Vec::new();
    let mut choices = Vec::new();
    let mut unread = None;
    for _ in 0..LONGEST {
        let (Some(to), Some(a), Some(b), Some(c)) = (word(at), word(at + 4), word(at + 8), word(at + 12)) else { break };
        places.push(at - start);
        at += 16;
        let mut step = Step {
            op: to >> 24 & 0x3f | (b >> 31) << 6,
            to: (to >> 1 & 0x3f) as usize,
            to_half: to >> 7 & 1 != 0,
            nowhere: to >> 30 & 1 != 0,
            mask: [9, 10, 11, 12].map(|shift| to >> shift & 1 != 0),
            saturate: to >> 31 != 0,
            sets: to >> 8 & 1 != 0,
            input: (to >> 13 & 0xf) as usize,
            texture: (to >> 17 & 0xf) as usize,
            signed: to >> 21 & 1 != 0,
            scale: b >> 28 & 7,
            from: [Operand::default(); 3],
            when: a >> 18 & 7,
            when_swizzle: [21, 23, 25, 27].map(|shift| (a >> shift & 3) as usize),
            when_of: (a >> 31) as usize,
            sets_of: (a >> 30 & 1) as usize,
            otherwise: 0,
            after: 0,
        };
        if step.op == 0x42 {
            choices.push((all.len(), (b & 0x7fff_ffff) << 2, c << 2));
            all.push(step);
            if to & 1 != 0 {
                break;
            }
            continue;
        }
        if step.op >= 0x40 {
            unread = Some(format!("a pixel's program with instruction {:#x}", step.op));
            break;
        }
        let mut constant = None;
        for (n, bits) in [a, b, c].into_iter().enumerate() {
            let kind = bits & 3;
            if kind == 2 && constant.is_none() {
                let mut read = [0.0; 4];
                for (part, value) in read.iter_mut().enumerate() {
                    *value = float(word(at + 4 * part as u32).unwrap_or(0));
                }
                constant = Some(read);
            }
            step.from[n] = Operand {
                kind,
                index: (bits >> 2 & 0x3f) as usize,
                half: bits >> 8 & 1 != 0,
                swizzle: [9, 11, 13, 15].map(|shift| (bits >> shift & 3) as usize),
                negate: bits >> 17 & 1 != 0,
                absolute: bits >> if n == 0 { 29 } else { 18 } & 1 != 0,
                constant: constant.unwrap_or_default(),
            };
        }
        if constant.is_some() {
            at += 16;
        }
        all.push(step);
        if to & 1 != 0 {
            break;
        }
    }
    let index = |place: u32| places.iter().position(|at| *at >= place).unwrap_or(places.len());
    for (step, otherwise, after) in choices {
        all[step].otherwise = index(otherwise);
        all[step].after = index(after);
    }
    (all, unread)
}

/// The place of a texel that is stored in the order that keeps neighbours close.
fn woven(x: u32, y: u32, width: u32, height: u32) -> u32 {
    let (mut at, mut shift) = (0, 0);
    let (mut x, mut y, mut width, mut height) = (x, y, width, height);
    while width > 1 || height > 1 {
        if width > 1 {
            at |= (x & 1) << shift;
            shift += 1;
            x >>= 1;
            width >>= 1;
        }
        if height > 1 {
            at |= (y & 1) << shift;
            shift += 1;
            y >>= 1;
            height >>= 1;
        }
    }
    at
}

fn five_six_five(word: u16) -> [f32; 3] {
    [f32::from(word >> 11) / 31.0, f32::from(word >> 5 & 0x3f) / 63.0, f32::from(word & 0x1f) / 31.0]
}

/// One texel of a texture in blocks of four by four: alpha, red, green, blue.
fn block(memory: &Memory, texture: &Sampler, x: u32, y: u32) -> Four {
    let size = if texture.form == 0x86 { 8 } else { 16 };
    let at = texture.at + (y / 4 * texture.width.div_ceil(4) + x / 4) * size;
    let Some(bytes) = memory.load::<16>(at) else { return [1.0; 4] };
    let colours = if size == 8 { &bytes[..8] } else { &bytes[8..] };
    let (first, second) = (u16::from_le_bytes([colours[0], colours[1]]), u16::from_le_bytes([colours[2], colours[3]]));
    let (one, two) = (five_six_five(first), five_six_five(second));
    let which = u32::from_le_bytes([colours[4], colours[5], colours[6], colours[7]]) >> ((y % 4 * 4 + x % 4) * 2) & 3;
    let mix = |a: f32, b: f32| [0, 1, 2].map(|n| (one[n] * a + two[n] * b) / (a + b));
    let (mut alpha, colour) = match which {
        0 => (1.0, one),
        1 => (1.0, two),
        2 if size == 8 && first <= second => (1.0, mix(1.0, 1.0)),
        2 => (1.0, mix(2.0, 1.0)),
        _ if size == 8 && first <= second => (0.0, [0.0; 3]),
        _ => (1.0, mix(1.0, 2.0)),
    };
    let texel = u64::from(y % 4 * 4 + x % 4);
    if texture.form == 0x87 {
        let all = u64::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7]]);
        alpha = (all >> (texel * 4) & 0xf) as f32 / 15.0;
    } else if texture.form == 0x88 {
        let (low, high) = (f32::from(bytes[0]), f32::from(bytes[1]));
        let all = u64::from_le_bytes([bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7], 0, 0]);
        let which = (all >> (texel * 3) & 7) as f32;
        alpha = match which as u32 {
            0 => low,
            1 => high,
            n if low > high => ((8.0 - which) * low + (which - 1.0) * high) / 7.0 + 0.0 * n as f32,
            6 => 0.0,
            7 => 255.0,
            _ => ((6.0 - which) * low + (which - 1.0) * high) / 5.0,
        } / 255.0;
    }
    [alpha, colour[0], colour[1], colour[2]]
}

/// One texel, as red, green, blue and alpha, after the texture's own reordering of them.
fn texel(memory: &Memory, texture: &Sampler, x: i32, y: i32) -> Four {
    let raw = texel_raw(memory, texture, x, y);
    [2, 4, 6, 0].map(|shift| match texture.remap >> (shift + 8) & 3 {
        0 => 0.0,
        1 => 1.0,
        _ => raw[(texture.remap >> shift & 3) as usize],
    })
}

/// Which of a vertex's numbers an input of a pixel's program is made of.
pub(super) fn given(input: usize) -> usize {
    match input {
        1 | 2 => input,
        3 => 5,
        _ => input + 3,
    }
}

/// One texel as the memory has it: alpha, red, green and blue.
pub(super) fn texel_raw(memory: &Memory, texture: &Sampler, x: i32, y: i32) -> Four {
    let wrapped = |at: i32, size: u32, how: u32| -> u32 {
        let size = size.max(1) as i32;
        (match how {
            1 => at.rem_euclid(size),
            2 => {
                let twice = at.rem_euclid(size * 2);
                if twice < size { twice } else { size * 2 - 1 - twice }
            }
            _ => at.clamp(0, size - 1),
        }) as u32
    };
    let (x, y) = (wrapped(x, texture.width, texture.wrap[0]), wrapped(y, texture.height, texture.wrap[1]));
    let bytes = if texture.form == 0x81 {
        1
    } else if texture.form == 0x85 {
        4
    } else {
        2
    };
    let place = |bytes: u32| {
        texture.at + if texture.rows { y * texture.pitch + x * bytes } else { woven(x, y, texture.width, texture.height) * bytes }
    };
    match texture.form {
        0x81 => {
            let value = f32::from(memory.u8(place(1)).unwrap_or(0)) / 255.0;
            [1.0, value, value, value]
        }
        0x82 => {
            let word = memory.u16(place(2)).unwrap_or(0);
            [f32::from(word >> 15), f32::from(word >> 10 & 31) / 31.0, f32::from(word >> 5 & 31) / 31.0, f32::from(word & 31) / 31.0]
        }
        0x83 => {
            let word = memory.u16(place(2)).unwrap_or(0);
            [12, 8, 4, 0].map(|shift| f32::from(word >> shift & 15) / 15.0)
        }
        0x84 => {
            let [red, green, blue] = five_six_five(memory.u16(place(2)).unwrap_or(0));
            [1.0, red, green, blue]
        }
        0x85 => memory.load::<4>(place(bytes)).unwrap_or([255; 4]).map(|part| f32::from(part) / 255.0),
        0x86..=0x88 => block(memory, texture, x, y),
        // Four numbers of sixteen bits each, which may be past one: red, green, blue, alpha.
        0x9a => {
            let all = memory.load::<8>(place(8)).unwrap_or([0; 8]);
            [6, 0, 2, 4].map(|at| half(u16::from_be_bytes([all[at], all[at + 1]])))
        }
        // The same of thirty-two bits each.
        0x9b => {
            let all = memory.load::<16>(place(16)).unwrap_or([0; 16]);
            [12, 0, 4, 8].map(|at| f32::from_be_bytes([all[at], all[at + 1], all[at + 2], all[at + 3]]))
        }
        _ => [1.0; 4],
    }
}

/// A texture read at a place, between its texels when it is smooth.
fn sample(memory: &Memory, texture: &Sampler, u: f32, v: f32) -> Four {
    if texture.width == 0 || texture.height == 0 {
        return [0.0, 0.0, 0.0, 1.0];
    }
    let (u, v) = if texture.whole { (u, v) } else { (u * texture.width as f32, v * texture.height as f32) };
    if !texture.smooth {
        return texel(memory, texture, u.floor() as i32, v.floor() as i32);
    }
    let (u, v) = (u - 0.5, v - 0.5);
    let (x, y, right, down) = (u.floor() as i32, v.floor() as i32, u - u.floor(), v - v.floor());
    let corners = [
        texel(memory, texture, x, y),
        texel(memory, texture, x + 1, y),
        texel(memory, texture, x, y + 1),
        texel(memory, texture, x + 1, y + 1),
    ];
    let mut mixed = [0.0; 4];
    for (n, part) in mixed.iter_mut().enumerate() {
        let (top, bottom) =
            (corners[0][n] + (corners[1][n] - corners[0][n]) * right, corners[2][n] + (corners[3][n] - corners[2][n]) * right);
        *part = top + (bottom - top) * down;
    }
    mixed
}

/// A product as the chip makes it: nothing times anything is nothing, even what has no number.
#[inline]
fn times(a: f32, b: f32) -> f32 {
    if a == 0.0 || b == 0.0 { 0.0 } else { a * b }
}

/// Runs a pixel's program to its end, or to an instruction, with what the pixels to the right
/// and below are given where the program asks how fast something changes.
fn shade(memory: &Memory, pass: &Pass, inputs: &[Four; 16], beside: Option<&[[Four; 16]; 2]>, stop: Option<usize>) -> Shaded {
    let mut whole = [[0f32; 4]; 64];
    let mut halves = [[0f32; 4]; 64];
    let mut conditions = [[0f32; 4]; 2];
    // The parts chosen that are being run: where each ends, and where the program goes on.
    let mut chosen = [(0, 0); 8];
    let (mut depth, mut next) = (0, 0);
    while next < pass.steps.len() {
        if depth > 0 && next == chosen[depth - 1].0 {
            depth -= 1;
            next = chosen[depth].1;
            continue;
        }
        let step = &pass.steps[next];
        next += 1;
        if step.op == 0x42 {
            let of = conditions[step.when_of];
            if step.when == 7 || step.when_swizzle.iter().any(|part| passes(of[*part], step.when)) {
                if depth < chosen.len() {
                    chosen[depth] = (step.otherwise, step.after);
                    depth += 1;
                }
            } else {
                next = step.otherwise;
            }
            continue;
        }
        let get = |n: usize| -> Four {
            let operand = &step.from[n];
            let all = match operand.kind {
                0 if operand.half => halves[operand.index],
                0 => whole[operand.index],
                1 => inputs[step.input],
                _ => operand.constant,
            };
            let mut value = operand.swizzle.map(|part| all[part]);
            if operand.absolute {
                value = value.map(f32::abs);
            }
            if operand.negate {
                value = value.map(|part| -part);
            }
            value
        };
        let (a, b, c) = (get(0), get(1), get(2));
        if stop == Some(next - 1) {
            return Shaded::Operand(a);
        }
        let of = conditions[step.when_of];
        let allowed = if step.when == 7 { [true; 4] } else { step.when_swizzle.map(|part| passes(of[part], step.when)) };
        let mut value = match step.op {
            0x00 => continue,
            0x02 => each(a, b, times),
            0x03 => each(a, b, |a, b| a + b),
            0x04 => [0, 1, 2, 3].map(|n| times(a[n], b[n]) + c[n]),
            0x05 => [(0..3).map(|n| times(a[n], b[n])).sum(); 4],
            0x06 => [(0..4).map(|n| times(a[n], b[n])).sum(); 4],
            0x07 => [1.0, times(a[1], b[1]), a[2], b[3]],
            0x08 => each(a, b, f32::min),
            0x09 => each(a, b, f32::max),
            0x0a => each(a, b, |a, b| truth(a < b)),
            0x0b => each(a, b, |a, b| truth(a >= b)),
            0x0c => each(a, b, |a, b| truth(a <= b)),
            0x0d => each(a, b, |a, b| truth(a > b)),
            0x0e => each(a, b, |a, b| truth(a != b)),
            0x0f => each(a, b, |a, b| truth(a == b)),
            0x10 => a.map(|part| part - part.floor()),
            0x11 => a.map(f32::floor),
            0x12 => {
                if allowed.contains(&true) && stop.is_none() {
                    return Shaded::Dropped;
                }
                continue;
            }
            // How fast a value changes across or down: what it is a pixel on, less what it is here.
            0x15 | 0x16 => match beside.map(|beside| shade(memory, pass, &beside[(step.op - 0x15) as usize], None, Some(next - 1))) {
                Some(Shaded::Operand(there)) => each(there, a, |there, here| there - here),
                _ => [0.0; 4],
            },
            0x3c => [1.0, a[1], if a[1] > 0.0 { a[3].exp2() } else { 0.0 }, 1.0],
            // Marks that keep the chip from reordering, which do nothing.
            0x3d | 0x3e => continue,
            0x17 | 0x18 | 0x2f | 0x31 => {
                let (u, v) = if step.op == 0x18 { (a[0] / a[3], a[1] / a[3]) } else { (a[0], a[1]) };
                let read = sample(memory, &pass.samplers[step.texture], u, v);
                if step.signed { read.map(|part| part * 2.0 - 1.0) } else { read }
            }
            0x1a => [1.0 / a[0]; 4],
            0x1b => [1.0 / a[0].abs().sqrt(); 4],
            0x1c => [a[0].exp2(); 4],
            0x1d => [a[0].log2(); 4],
            0x1e => [1.0, a[0].max(0.0), if a[0] > 0.0 { a[1].max(0.0).powf(a[3]) } else { 0.0 }, 1.0],
            0x1f => [0, 1, 2, 3].map(|n| times(a[n], b[n] - c[n]) + c[n]),
            0x20 => [1.0; 4],
            0x21 => [0.0; 4],
            0x22 => [a[0].cos(); 4],
            0x23 => [a[0].sin(); 4],
            0x26 => [a[0].powf(b[0]); 4],
            0x38 => [times(a[0], b[0]) + times(a[1], b[1]); 4],
            0x39 => {
                let long = dot(a, a, 3).sqrt();
                [a[0] / long, a[1] / long, a[2] / long, a[2] / long]
            }
            // The chip gives nothing for nothing divided, whatever it is divided by.
            0x3a => a.map(|part| if part == 0.0 { 0.0 } else { part / b[0] }),
            0x3b => a.map(|part| if part == 0.0 { 0.0 } else { part / b[0].abs().sqrt() }),
            _ => a,
        };
        let scale = [1.0, 2.0, 4.0, 8.0, 1.0, 0.5, 0.25, 0.125][step.scale as usize];
        if scale != 1.0 {
            value = value.map(|part| part * scale);
        }
        if step.saturate {
            value = value.map(|part| part.clamp(0.0, 1.0));
        }
        for n in 0..4 {
            if !(step.mask[n] && allowed[n]) {
                continue;
            }
            if !step.nowhere {
                if step.to_half {
                    halves[step.to][n] = value[n];
                } else {
                    whole[step.to][n] = value[n];
                }
            }
            if step.sets {
                conditions[step.sets_of][n] = value[n];
            }
        }
    }
    Shaded::Colours(if pass.half { [halves[0], halves[4], halves[6], halves[8]] } else { [whole[0], whole[2], whole[3], whole[4]] })
}

/// How a pixel's program ended.
enum Shaded {
    /// The program dropped the pixel.
    Dropped,
    /// Its colours, one for each picture that may be drawn to at once.
    Colours([Four; 4]),
    /// What the first operand of the instruction it was stopped at is.
    Operand(Four),
}

/// What a colour is multiplied by before it is mixed with the other.
fn factor(how: u32, new: Four, old: Four, constant: Four) -> Four {
    match how {
        0 => [0.0; 4],
        0x300 => new,
        0x301 => new.map(|part| 1.0 - part),
        0x302 => [new[3]; 4],
        0x303 => [1.0 - new[3]; 4],
        0x304 => [old[3]; 4],
        0x305 => [1.0 - old[3]; 4],
        0x306 => old,
        0x307 => old.map(|part| 1.0 - part),
        0x308 => {
            let least = new[3].min(1.0 - old[3]);
            [least, least, least, 1.0]
        }
        0x8001 => constant,
        0x8002 => constant.map(|part| 1.0 - part),
        0x8003 => [constant[3]; 4],
        0x8004 => [1.0 - constant[3]; 4],
        _ => [1.0; 4],
    }
}

/// Where one of the pixels written from the commands goes, across and down: they are one row
/// from the point the commands gave, as wide as they said. The commands come in pairs, so a row
/// of an odd number of pixels is followed by a word that is no pixel: nothing is written for a
/// word past the row's width, which would be in what lies a row further on.
pub(super) fn written(point: u32, size: u32, nth: u32) -> Option<[u32; 2]> {
    (nth < size & 0xffff).then_some([(point & 0xffff) + nth, point >> 16])
}

/// The forms of a picture that is drawn to: sixteen bits a pixel, eight bits a part, and a
/// number of sixteen or thirty-two bits a part that may be past one.
pub(super) const SMALL: u32 = 3;
pub(super) const BYTES: u32 = 8;
pub(super) const HALVES: u32 = 11;
pub(super) const FLOATS: u32 = 12;

/// How many bytes a pixel of a form is.
pub(super) fn pixel_size(form: u32) -> u32 {
    match form {
        SMALL => 2,
        HALVES => 8,
        FLOATS => 16,
        _ => 4,
    }
}

/// The number of sixteen bits nearest a number.
fn to_half(value: f32) -> u16 {
    let bits = value.to_bits();
    let (sign, exponent, fraction) = ((bits >> 16 & 0x8000) as u16, (bits >> 23 & 0xff) as i32 - 127, bits & 0x7f_ffff);
    if value.is_nan() {
        return sign | 0x7e00;
    }
    if exponent > 15 {
        return sign | 0x7c00;
    }
    if exponent >= -14 {
        return sign | ((exponent + 15) as u16) << 10 | (fraction >> 13) as u16;
    }
    if exponent >= -24 {
        return sign | ((fraction | 0x80_0000) >> (-exponent - 1)) as u16;
    }
    sign
}

/// A pixel of a picture that is drawn to: red, green, blue, alpha.
fn pixel(memory: &Memory, form: u32, at: u32) -> Four {
    match form {
        SMALL => {
            let [red, green, blue] = five_six_five(memory.u16(at).unwrap_or(0));
            [red, green, blue, 1.0]
        }
        HALVES => {
            let all = memory.load::<8>(at).unwrap_or([0; 8]);
            [0, 2, 4, 6].map(|part| half(u16::from_be_bytes([all[part], all[part + 1]])))
        }
        FLOATS => {
            let all = memory.load::<16>(at).unwrap_or([0; 16]);
            [0, 4, 8, 12].map(|part| f32::from_be_bytes([all[part], all[part + 1], all[part + 2], all[part + 3]]))
        }
        _ => {
            let [alpha, red, green, blue] = memory.load::<4>(at).unwrap_or([0; 4]).map(|part| f32::from(part) / 255.0);
            [red, green, blue, alpha]
        }
    }
}

fn set_pixel(memory: &mut Memory, form: u32, at: u32, colour: Four) {
    let byte = |part: f32| (part * 255.0 + 0.5) as u32;
    match form {
        SMALL => {
            let word = (colour[0] * 31.0 + 0.5) as u16 * 0x800 | (colour[1] * 63.0 + 0.5) as u16 * 0x20 | (colour[2] * 31.0 + 0.5) as u16;
            memory.store(at, word.to_be_bytes());
        }
        HALVES => {
            let mut all = [0; 8];
            for (part, value) in colour.into_iter().enumerate() {
                all[part * 2..part * 2 + 2].copy_from_slice(&to_half(value).to_be_bytes());
            }
            memory.store(at, all);
        }
        FLOATS => {
            let mut all = [0; 16];
            for (part, value) in colour.into_iter().enumerate() {
                all[part * 4..part * 4 + 4].copy_from_slice(&value.to_be_bytes());
            }
            memory.store(at, all);
        }
        _ => {
            memory.set_u32(at, byte(colour[3]) << 24 | byte(colour[0]) << 16 | byte(colour[1]) << 8 | byte(colour[2]));
        }
    }
}

/// Draws one triangle's pixels.
pub(super) fn triangle(memory: &mut Memory, pass: &Pass, corners: [&Vertex; 3]) {
    let mut place = [[0f32; 4]; 3];
    for (n, corner) in corners.iter().enumerate() {
        let [x, y, z, w] = corner[0];
        if w <= 0.0 {
            return;
        }
        place[n] = [
            x / w * pass.scale[0] + pass.offset[0],
            y / w * pass.scale[1] + pass.offset[1],
            z / w * pass.scale[2] + pass.offset[2],
            1.0 / w,
        ];
    }
    let fixed = |n: usize| ((place[n][0] * 16.0).round() as i64, (place[n][1] * 16.0).round() as i64);
    let (mut p, mut order) = ([fixed(0), fixed(1), fixed(2)], [0, 1, 2]);
    let edge = |a: (i64, i64), b: (i64, i64), x: i64, y: i64| (b.0 - a.0) * (y - a.1) - (b.1 - a.1) * (x - a.0);
    let mut area = edge(p[0], p[1], p[2].0, p[2].1);
    if area == 0 {
        return;
    }
    if area < 0 {
        p.swap(1, 2);
        order.swap(1, 2);
        area = -area;
    }
    // A pixel on an edge is of the triangle whose left or top edge it is.
    let bias = |a: (i64, i64), b: (i64, i64)| if b.1 < a.1 || (b.1 == a.1 && b.0 > a.0) { 0 } else { -1 };
    let biases = [bias(p[1], p[2]), bias(p[2], p[0]), bias(p[0], p[1])];
    let left = (p.iter().map(|at| at.0).min().unwrap_or(0) >> 4).max(i64::from(pass.clip[0])) as i32;
    let top = (p.iter().map(|at| at.1).min().unwrap_or(0) >> 4).max(i64::from(pass.clip[1])) as i32;
    let right = ((p.iter().map(|at| at.0).max().unwrap_or(0) >> 4) + 1).min(i64::from(pass.clip[2])) as i32;
    let bottom = ((p.iter().map(|at| at.1).max().unwrap_or(0) >> 4) + 1).min(i64::from(pass.clip[3])) as i32;
    let (first, second, third) = (corners[order[0]], corners[order[1]], corners[order[2]]);
    let depths = [place[order[0]], place[order[1]], place[order[2]]];
    // What the program is given at a place, in sixteenths of a pixel.
    let given = |at_x: i64, at_y: i64, inputs: &mut [Four; 16]| {
        let weights = [edge(p[1], p[2], at_x, at_y), edge(p[2], p[0], at_x, at_y), edge(p[0], p[1], at_x, at_y)];
        let share = weights.map(|weight| weight as f32 / area as f32);
        let near = [share[0] * depths[0][3], share[1] * depths[1][3], share[2] * depths[2][3]];
        let all = near[0] + near[1] + near[2];
        let depth = share[0] * depths[0][2] + share[1] * depths[1][2] + share[2] * depths[2][2];
        inputs[0] = [at_x as f32 / 16.0, at_y as f32 / 16.0, depth, all];
        for n in 1..14 {
            if pass.used >> n & 1 == 0 {
                continue;
            }
            let from = given(n);
            if from > 15 {
                continue;
            }
            for part in 0..4 {
                inputs[n][part] = (near[0] * first[from][part] + near[1] * second[from][part] + near[2] * third[from][part]) / all;
            }
        }
    };
    let mut inputs = [[0f32; 4]; 16];
    for y in top..bottom {
        for x in left..right {
            let (at_x, at_y) = (i64::from(x) * 16 + 8, i64::from(y) * 16 + 8);
            let weights = [edge(p[1], p[2], at_x, at_y), edge(p[2], p[0], at_x, at_y), edge(p[0], p[1], at_x, at_y)];
            if (0..3).any(|n| weights[n] + biases[n] < 0) {
                continue;
            }
            given(at_x, at_y, &mut inputs);
            // A program that asks how fast something changes is run at the pixels beside too.
            let beside = pass.sloped.then(|| {
                let mut beside = [inputs; 2];
                given(at_x + 16, at_y, &mut beside[0]);
                given(at_x, at_y + 16, &mut beside[1]);
                beside
            });
            let Shaded::Colours(colours) = shade(memory, pass, &inputs, beside.as_ref(), None) else { continue };
            let bounded = pass.form != HALVES && pass.form != FLOATS;
            let bound = |part: f32| if bounded { part.clamp(0.0, 1.0) } else { part };
            let [mut colour, others @ ..] = colours.map(|colour| colour.map(|part| if part.is_nan() { 0.0 } else { bound(part) }));
            if let Some((how, against)) = pass.alpha {
                let alpha = colour[3];
                let kept = match how & 7 {
                    0 => false,
                    1 => alpha < against,
                    2 => alpha == against,
                    3 => alpha <= against,
                    4 => alpha > against,
                    5 => alpha != against,
                    6 => alpha >= against,
                    _ => true,
                };
                if !kept {
                    continue;
                }
            }
            let at = pass.at + y as u32 * pass.pitch + x as u32 * pixel_size(pass.form);
            let there = if pass.blend || pass.write.contains(&false) { pixel(memory, pass.form, at) } else { [0.0; 4] };
            if pass.blend {
                let colours =
                    (factor(pass.factors[0], colour, there, pass.constant), factor(pass.factors[2], colour, there, pass.constant));
                let alphas = (factor(pass.factors[1], colour, there, pass.constant), factor(pass.factors[3], colour, there, pass.constant));
                let mut mixed = [0.0; 4];
                for (n, part) in mixed.iter_mut().enumerate() {
                    let (new, old, how) = if n == 3 {
                        (colour[3] * alphas.0[3], there[3] * alphas.1[3], pass.equation[1])
                    } else {
                        (colour[n] * colours.0[n], there[n] * colours.1[n], pass.equation[0])
                    };
                    *part = bound(match how {
                        0x8007 => colour[n].min(there[n]),
                        0x8008 => colour[n].max(there[n]),
                        0x800a => new - old,
                        0x800b => old - new,
                        _ => new + old,
                    });
                }
                colour = mixed;
            }
            for n in 0..4 {
                if !pass.write[n] {
                    colour[n] = there[n];
                }
            }
            set_pixel(memory, pass.form, at, colour);
            // The other pictures drawn to at once take the program's other colours as they are.
            for (n, (at, pitch)) in pass.more.iter().enumerate() {
                set_pixel(memory, pass.form, at + y as u32 * pitch + x as u32 * pixel_size(pass.form), others[n]);
            }
        }
    }
}

impl Kernel {
    /// The last value a command was given.
    fn rsx_register(&self, command: u32) -> u32 {
        self.rsx.context.as_ref().and_then(|context| context.registers.get((command >> 2) as usize)).copied().unwrap_or(0)
    }

    /// Where an offset is in the program's addresses: in its own memory as the chip has it
    /// mapped, or in the chip's.
    fn rsx_place(&self, main: bool, offset: u32) -> Option<u32> {
        if !main {
            return (offset < self.rsx.local).then_some(LOCAL + offset);
        }
        let context = self.rsx.context.as_ref()?;
        context.map.get((offset >> 20) as usize).copied().flatten().map(|base| base + (offset & 0xf_ffff))
    }

    fn rsx_missing(&mut self, what: String) {
        self.rsx.draw.missing.insert(what);
    }

    /// The commands that draw, and those whose values are not kept one to a command.
    pub(super) fn draw_command(&mut self, command: u32, value: u32) {
        match command {
            0x0b80..=0x0bfc => {
                let draw = &mut self.rsx.draw;
                let part = (command as usize >> 2) & 3;
                if let Some(word) = draw.program.get_mut(draw.load * 4 + part)
                    && *word != value
                {
                    *word = value;
                    draw.plan = None;
                }
                if part == 3 {
                    draw.load += 1;
                }
            }
            0x1e9c => self.rsx.draw.load = value as usize,
            0x1efc => self.rsx.draw.constant = value as usize,
            0x1f00..=0x1f7c => {
                let draw = &mut self.rsx.draw;
                let n = (command as usize - 0x1f00) >> 2;
                if let Some(constant) = draw.constants.get_mut(draw.constant + n / 4) {
                    constant[n % 4] = float(value);
                }
            }
            0x1c00..=0x1cfc => {
                let n = (command as usize - 0x1c00) >> 2;
                self.rsx.draw.defaults[n / 4][n % 4] = float(value);
            }
            0x1d94 => self.draw_clear(value),
            0x1808 if value != 0 => {
                self.rsx.draw.primitive = value;
                self.rsx.draw.indices.clear();
            }
            0x1808 => self.draw_end(),
            0x1814 => self.draw_fetch((value & 0xff_ffff..(value & 0xff_ffff) + (value >> 24) + 1).collect()),
            0x1824 => {
                let (first, count) = (value & 0xff_ffff, (value >> 24) + 1);
                let (how, offset) = (self.rsx_register(0x1820), self.rsx_register(0x181c));
                let Some(at) = self.rsx_place(how & 0xf == 1, offset) else { return };
                let short = how >> 4 & 0xf == 1;
                let indices = (first..first + count)
                    .map(|n| if short { self.memory.u16(at + n * 2).map(u32::from) } else { self.memory.u32(at + n * 4) }.unwrap_or(0))
                    .collect();
                self.draw_fetch(indices);
            }
            0x1818 => self.rsx_missing("vertices given among the commands".to_owned()),
            // A few pixels written from the commands themselves to somewhere in memory.
            0xa400..=0xbffc => {
                let n = (command - 0xa400) >> 2;
                let (point, size) = (self.rsx_register(0xa304), self.rsx_register(0xa308));
                let (form, pitch) = (self.rsx_register(0x6300), self.rsx_register(0x6304) >> 16);
                let Some([x, y]) = written(point, size, n) else { return };
                let Some(base) = self.rsx_place(self.rsx_register(0x6188) == MAIN, self.rsx_register(0x630c)) else { return };
                match form {
                    0xa | 0xb => {
                        self.draw_by_hand(base + y * pitch + x * 4, 4);
                        self.memory.set_u32(base + y * pitch + x * 4, value);
                    }
                    other => self.rsx_missing(format!("pixels of form {other:#x} written from the commands")),
                }
            }
            // A picture copied from one place in memory to another, stretched on the way: the
            // command that says where in the picture to start is the one that does it.
            0xc40c => self.draw_copy(value),
            _ => {}
        }
    }

    /// Copies a picture as the commands before this one said: its pixels are taken as they are,
    /// each pixel written being the nearest one of those read.
    fn draw_copy(&mut self, start: u32) {
        let register = |command| self.rsx_register(command);
        if register(0xc198) != 0x3133_71c3 {
            self.rsx_missing("a picture copied to one stored the woven way".to_owned());
            return;
        }
        let bytes = match register(0xc300) {
            3 | 4 => 4,
            1 | 2 | 7 => 2,
            other => {
                self.rsx_missing(format!("a picture copied of form {other}"));
                return;
            }
        };
        let (out_at, out_size, step_x, step_y) = (register(0xc310), register(0xc314), register(0xc318), register(0xc31c));
        let (in_size, in_form, in_offset) = (register(0xc400), register(0xc404), register(0xc408));
        let (cut_at, cut_size) = (register(0xc308), register(0xc30c));
        let (Some(from), Some(to)) =
            (self.rsx_place(register(0xc184) == MAIN, in_offset), self.rsx_place(register(0x6188) == MAIN, register(0x630c)))
        else {
            return;
        };
        let (in_pitch, out_pitch) = (in_form & 0xffff, register(0x6304) >> 16);
        let (in_width, in_height) = (in_size & 0xffff, in_size >> 16);
        // Where to start is in sixteenths of a pixel, and the steps in parts of two to the twentieth.
        let (first_x, first_y) = (u64::from(start & 0xffff) << 16, u64::from(start >> 16) << 16);
        // The copy is made in the memory, and what the graphics processor drew of the picture
        // copied from is brought there first. A program asks for such a copy to read with its
        // own processor what the chip drew, and nothing tells the chip when it does: so the
        // bytes are to be in the memory now. A copy between two of the graphics processor's
        // pictures moves the same bytes, and leaves the program reading the ones from before.
        self.draw_settle(from, in_pitch.saturating_mul(in_height));
        self.draw_by_hand(to, out_pitch.saturating_mul((out_at >> 16) + (out_size >> 16)));
        let mut pixel = [0u8; 4];
        for y in 0..out_size >> 16 {
            let row = (out_at >> 16) + y;
            if row < cut_at >> 16 || row >= (cut_at >> 16) + (cut_size >> 16) {
                continue;
            }
            let source_y = (((first_y + u64::from(y) * u64::from(step_y)) >> 20) as u32).min(in_height.saturating_sub(1));
            for x in 0..out_size & 0xffff {
                let column = (out_at & 0xffff) + x;
                if column < cut_at & 0xffff || column >= (cut_at & 0xffff) + (cut_size & 0xffff) {
                    continue;
                }
                let source_x = (((first_x + u64::from(x) * u64::from(step_x)) >> 20) as u32).min(in_width.saturating_sub(1));
                if self.memory.read(from + source_y * in_pitch + source_x * bytes, &mut pixel[..bytes as usize]) {
                    self.memory.write(to + row * out_pitch + column * bytes, &pixel[..bytes as usize]);
                }
            }
        }
    }

    /// The picture being drawn to: where it is, its row length, the form of its pixels, and the
    /// part of it that may be written.
    fn draw_target(&mut self) -> Option<(u32, u32, u32, [i32; 4])> {
        let register = |command| self.rsx_register(command);
        let (offset, pitch, memory) = match register(0x0220) {
            0 => return None,
            2 => (register(0x0218), register(0x021c), register(0x018c)),
            _ => (register(0x0210), register(0x020c), register(0x0194)),
        };
        let small = match register(0x0208) & 0x1f {
            3 => SMALL,
            5 | 8 => BYTES,
            11 => HALVES,
            12 => FLOATS,
            other => {
                self.rsx_missing(format!("a picture drawn to of form {other}"));
                return None;
            }
        };
        let at = self.rsx_place(memory == MAIN, offset)?;
        let (across, down, cut_across, cut_down) = (register(0x0200), register(0x0204), register(0x08c0), register(0x08c4));
        let span = |whole: u32, cut: u32| {
            let (from, to) = (whole & 0xffff, (whole & 0xffff) + (whole >> 16));
            ((from.max(cut & 0xffff)) as i32, to.min((cut & 0xffff) + (cut >> 16)) as i32)
        };
        let ((left, right), (top, bottom)) = (span(across, cut_across), span(down, cut_down));
        Some((at, pitch, small, [left, top, right, bottom]))
    }

    /// How far the picture being drawn to goes across and down.
    fn draw_extent(&self) -> [u32; 2] {
        [0x0200, 0x0204].map(|command| {
            let whole = self.rsx_register(command);
            (whole & 0xffff) + (whole >> 16)
        })
    }

    /// Has the host's graphics processor do something, if it is the one that draws. Gives
    /// whether it did; why it could not is kept with what was not drawn.
    fn draw_there(&mut self, what: impl FnOnce(&mut Gpu, &mut Memory) -> Result<(), String>) -> bool {
        let Some(mut gpu) = self.rsx.draw.gpu.take() else { return false };
        let done = what(&mut gpu, &mut self.memory);
        self.rsx.draw.gpu = Some(gpu);
        match done {
            Ok(()) => true,
            Err(why) => {
                self.rsx_missing(format!("by the graphics processor: {why}"));
                false
            }
        }
    }

    /// Brings a part of the memory up to date with what the graphics processor drew to it.
    fn draw_settle(&mut self, at: u32, length: u32) {
        let started = std::time::Instant::now();
        self.draw_there(|gpu, memory| gpu.settle(memory, at, length));
        self.rsx.draw.spent[2] += started.elapsed();
    }

    /// A picture is asked to be shown: the graphics processor is given what was drawn of it.
    pub(super) fn draw_asked(&mut self) {
        self.rsx.draw.nth = 0;
        self.draw_there(|gpu, _| gpu.asked());
    }

    /// A part of the memory is about to be written here and not by the graphics processor.
    fn draw_by_hand(&mut self, at: u32, length: u32) {
        self.draw_there(|gpu, memory| {
            gpu.settle(memory, at, length)?;
            gpu.wrote(at, length);
            Ok(())
        });
    }

    /// The pictures drawn to at once beside the first: where each is, and its row length.
    fn draw_more(&self) -> Vec<(u32, u32)> {
        let register = |command| self.rsx_register(command);
        let count = match register(0x0220) {
            0x13 => 1,
            0x17 => 2,
            0x1f => 3,
            _ => 0,
        };
        [(0x0218, 0x021c, 0x018c), (0x0288, 0x0280, 0x01b4), (0x028c, 0x0284, 0x01b8)]
            .into_iter()
            .take(count)
            .filter_map(|(offset, pitch, memory)| Some((self.rsx_place(register(memory) == MAIN, register(offset))?, register(pitch))))
            .collect()
    }

    fn draw_clear(&mut self, what: u32) {
        if what & 0xf0 == 0 || self.draw_skipped() {
            return;
        }
        let Some((at, pitch, small, [left, top, right, bottom])) = self.draw_target() else { return };
        let colour = self.rsx_register(0x1d90);
        let parts = [16, 8, 0, 24].map(|shift| (colour >> shift & 0xff) as f32 / 255.0);
        let extent = self.draw_extent();
        if self.rsx.draw.told.as_ref().is_some_and(|(picture, _)| *picture == self.rsx.flips) {
            eprintln!("cleared: {at:#x} of form {small} within {:?} to {parts:?}", [left, top, right, bottom]);
        }
        if self.draw_there(|gpu, memory| gpu.clear(memory, (at, pitch, small, [left, top, right, bottom]), extent, parts)) {
            return;
        }
        self.draw_by_hand(at, pitch.saturating_mul(bottom.max(0) as u32));
        for y in top..bottom {
            for x in left..right {
                set_pixel(&mut self.memory, small, at + y as u32 * pitch + x as u32 * pixel_size(small), parts);
            }
        }
    }

    /// Whether the picture being drawn is one of those left out, to get through a run sooner.
    fn draw_skipped(&self) -> bool {
        self.rsx.draw.every > 1 && self.rsx.asks % self.rsx.draw.every != 0
    }

    /// Keeps the numbers of the vertices a shape is made of, until the shape is complete.
    fn draw_fetch(&mut self, indices: Vec<u32>) {
        if !self.draw_skipped() {
            self.rsx.draw.indices.extend(indices);
        }
    }

    /// The arrays a vertex's own numbers are read from.
    fn draw_arrays(&self) -> [Option<Array>; 16] {
        let (base, first) = (self.rsx_register(0x1738), self.rsx_register(0x173c));
        let mut arrays = [None; 16];
        for (n, array) in arrays.iter_mut().enumerate() {
            let (form, offset) = (self.rsx_register(0x1740 + 4 * n as u32), self.rsx_register(0x1680 + 4 * n as u32));
            let size = form >> 4 & 0xf;
            if size == 0 {
                continue;
            }
            let stride = form >> 8 & 0xff;
            let at = self.rsx_place(offset >> 31 != 0, (offset & 0x7fff_ffff).wrapping_add(base));
            *array = at.map(|at| Array { at: at.wrapping_add(stride.wrapping_mul(first)), stride, size, form: form & 0xf });
        }
        arrays
    }

    /// Reads the vertices of these numbers from their arrays and places each with the program.
    fn draw_placed(&mut self, indices: &[u32]) -> Vec<Vertex> {
        let arrays = self.draw_arrays();
        let (start, branches) = (self.rsx_register(0x1ea0) as usize, self.rsx_register(0x1fd8));
        let mut unknown = None;
        let draw = &self.rsx.draw;
        let mut vertices = Vec::with_capacity(indices.len());
        for index in indices {
            let mut input = draw.defaults;
            for (n, array) in arrays.iter().enumerate() {
                if let Some(array) = array {
                    input[n] = array.read(&self.memory, *index, &mut unknown);
                }
            }
            vertices.push(transform(&draw.program, start, &draw.constants, branches, &input));
        }
        if let Some(form) = unknown {
            self.rsx_missing(format!("a vertex's numbers of form {form}"));
        }
        vertices
    }

    /// What the graphics processor needs to place a shape's vertices itself: the program read,
    /// the numbers of every vertex from the least of these to the most as the program reads
    /// them, and the least. Nothing when the host places them.
    /// `run` is the first of the numbers when each is one more than the one before and none
    /// starts the shape anew.
    fn draw_given(&mut self, indices: &[u32], over: Option<u32>, run: Option<u32>) -> Option<(Rc<Plan>, Vec<u8>, u32)> {
        self.rsx.draw.gpu.as_ref()?;
        let started = std::time::Instant::now();
        let (least, most) = match run {
            Some(first) => (first, first + (indices.len() as u32 - 1)),
            None => {
                let named = || indices.iter().copied().filter(|index| Some(*index) != over);
                (named().min()?, named().max()?)
            }
        };
        if most - least >= 1 << 20 {
            return None;
        }
        // The program is read anew only when it starts elsewhere or a word of it has changed.
        let start = self.rsx_register(0x1ea0) as usize;
        let plan = match &self.rsx.draw.plan {
            Some((from, plan)) if *from == start => plan.clone(),
            _ => {
                let plan = Rc::new(place::read(&self.rsx.draw.program, start));
                self.rsx.draw.plan = Some((start, plan.clone()));
                plan
            }
        };
        let arrays = self.draw_arrays();
        let mut unknown = None;
        let (count, each) = ((most - least + 1) as usize, plan.inputs.len() * 16);
        let mut inputs = std::mem::take(&mut self.rsx.draw.given);
        inputs.clear();
        inputs.resize(count * each, 0);
        let mut read = std::mem::take(&mut self.rsx.draw.arrays);
        for (nth, &input) in plan.inputs.iter().enumerate() {
            let put = |inputs: &mut [u8], n: usize, value: Four| {
                for (part, value) in value.iter().enumerate() {
                    let at = n * each + nth * 16 + part * 4;
                    inputs[at..at + 4].copy_from_slice(&value.to_le_bytes());
                }
            };
            let Some(array) = &arrays[input] else {
                let value = self.rsx.draw.defaults[input];
                (0..count).for_each(|n| put(&mut inputs, n, value));
                continue;
            };
            // The whole of what the array has for these vertices is read at once where it is
            // all there, and entry by entry where it is not.
            let (size, stride) = (array.bytes(), array.stride as usize);
            read.clear();
            read.resize(stride * (count - 1) + size, 0);
            if self.memory.read(array.at.wrapping_add(array.stride.wrapping_mul(least)), &mut read) {
                array.decode_all(&read, stride, &mut inputs, each, nth * 16, &mut unknown);
            } else {
                (0..count).for_each(|n| put(&mut inputs, n, array.read(&self.memory, least + n as u32, &mut unknown)));
            }
        }
        self.rsx.draw.arrays = read;
        if let Some(form) = unknown {
            self.rsx_missing(format!("a vertex's numbers of form {form}"));
        }
        self.rsx.draw.spent[0] += started.elapsed();
        Some((plan, inputs, least))
    }

    /// The pixel's program at a place in the memory: its instructions, what could not be read
    /// of it, and its shape. It is read anew only when the memory has other instructions for
    /// it than the last time: a program is often given new numbers among its instructions from
    /// one shape to the next, and then only those are read.
    fn draw_read(&mut self, place: u32, half: bool) -> (Rc<[Step]>, Option<String>, u64) {
        let draw = &mut self.rsx.draw;
        let mut bytes = std::mem::take(&mut draw.arrays);
        let same = draw.read.get_mut(&place).is_some_and(|kept| {
            bytes.clear();
            bytes.resize(kept.bytes.len(), 0);
            self.memory.read(place, &mut bytes) && (bytes == kept.bytes || kept.renumbered(&mut bytes))
        });
        if !same {
            let far = std::cell::Cell::new(0);
            let (steps, unread) = steps_of(|from| {
                far.set(far.get().max(from + 4));
                self.memory.u32(place.wrapping_add(from)).map(|word| word.rotate_left(16))
            });
            bytes.clear();
            bytes.resize(far.get() as usize, 0);
            if draw.read.len() >= KEPT {
                draw.read.clear();
            }
            // A program that is not all there is not kept: it is read again the next time.
            if !self.memory.read(place, &mut bytes) {
                draw.read.remove(&place);
                draw.arrays = bytes;
                let shape = shade::shape(&steps, half);
                return (steps.into(), unread, shape);
            }
            draw.read.insert(place, Read { bytes: bytes.clone(), steps: steps.into(), unread, shapes: [None; 2] });
        }
        draw.arrays = bytes;
        let kept = draw.read.get_mut(&place).expect("the program was kept or found kept");
        let shape = *kept.shapes[usize::from(half)].get_or_insert_with(|| shade::shape(&kept.steps, half));
        (kept.steps.clone(), kept.unread.clone(), shape)
    }

    /// Everything the pixels of what is drawn now need, read from the commands' values.
    fn draw_pass(&mut self) -> Option<Pass> {
        let (at, pitch, form, clip) = self.draw_target()?;
        let more = self.draw_more();
        let (program, half) = (self.rsx_register(0x08e4), self.rsx_register(0x1d60) & 0x40 == 0);
        let place = self.rsx_place(program & 3 == 2, program & !3)?;
        let (steps, unread, shape) = self.draw_read(place, half);
        let register = |command| self.rsx_register(command);
        let endless = (steps.len() >= LONGEST).then(|| {
            let words: Vec<String> = (0..12).map(|n| format!("{:08x}", self.memory.u32(place + n * 4).unwrap_or(0))).collect();
            format!("a pixel's program without an end at {program:#x} ({place:#x}): {}", words.join(" "))
        });
        let mut used = 0;
        for step in steps.iter() {
            if step.from.iter().any(|operand| operand.kind == 1) {
                used |= 1 << step.input;
            }
        }
        let mut samplers = [Sampler::default(); 16];
        let mut unknown = Vec::new();
        for (n, sampler) in samplers.iter_mut().enumerate() {
            let unit = 0x1a00 + 0x20 * n as u32;
            let (offset, form, control) = (register(unit), register(unit + 4), register(unit + 0xc));
            if control >> 31 == 0 {
                continue;
            }
            let Some(at) = self.rsx_place(form & 3 == 2, offset) else {
                unknown.push("a texture where nothing is mapped".to_owned());
                continue;
            };
            let (wrap, filter, size) = (register(unit + 8), register(unit + 0x14), register(unit + 0x18));
            let kind = form >> 8 & 0x9f;
            if !matches!(kind, 0x81..=0x88 | 0x9a | 0x9b) {
                unknown.push(format!("a texture of form {kind:#x}"));
            }
            *sampler = Sampler {
                at,
                form: kind,
                rows: form >> 8 & 0x20 != 0 || matches!(kind, 0x86..=0x88),
                whole: form >> 8 & 0x40 != 0,
                width: size >> 16,
                height: size & 0xffff,
                pitch: register(0x1840 + 4 * n as u32) & 0xf_ffff,
                wrap: [wrap & 0xf, wrap >> 8 & 0xf],
                smooth: filter >> 24 & 0xf == 2,
                remap: register(unit + 0x10),
            };
        }
        let (source, target, equation, constant) = (register(0x0314), register(0x0318), register(0x0320), register(0x031c));
        let mask = register(0x0324);
        let pass = Pass {
            at,
            pitch,
            more,
            sloped: steps.iter().any(|step| matches!(step.op, 0x15 | 0x16)),
            form,
            clip,
            offset: [0x0a20, 0x0a24, 0x0a28, 0x0a2c].map(|command| float(register(command))),
            scale: [0x0a30, 0x0a34, 0x0a38, 0x0a3c].map(|command| float(register(command))),
            steps,
            shape,
            used,
            half,
            samplers,
            blend: register(0x0310) != 0,
            factors: [source & 0xffff, source >> 16, target & 0xffff, target >> 16],
            equation: [equation & 0xffff, equation >> 16],
            constant: [16, 8, 0, 24].map(|shift| (constant >> shift & 0xff) as f32 / 255.0),
            alpha: (register(0x0304) != 0).then(|| (register(0x0308), (register(0x030c) & 0xff) as f32 / 255.0)),
            write: [16, 8, 0, 24].map(|shift| mask >> shift & 0xff != 0),
        };
        if register(0x0a74) != 0 {
            unknown.push("a test of depth".to_owned());
        }
        if register(0x0328) != 0 {
            unknown.push("a stencil".to_owned());
        }
        unknown.extend(unread);
        unknown.extend(endless);
        for what in unknown {
            self.rsx_missing(what);
        }
        Some(pass)
    }

    /// The shape is complete: its triangles are drawn.
    fn draw_end(&mut self) {
        let indices = std::mem::take(&mut self.rsx.draw.indices);
        let primitive = std::mem::take(&mut self.rsx.draw.primitive);
        if self.draw_skipped() {
            return;
        }
        if primitive == 0 {
            return;
        }
        let over = (self.rsx_register(0x1dac) != 0).then(|| self.rsx_register(0x1db0));
        // Vertices that come one after the other, with none that starts the shape anew, have
        // the corners of every such shape of their kind: those are not made for each, where
        // the graphics processor draws.
        let run = indices.first().copied().filter(|first| {
            let within = |number: u32| number.checked_sub(*first).is_some_and(|nth| (nth as usize) < indices.len());
            let all = indices.len() as u64 + u64::from(*first) <= 1 << 32;
            all && indices.iter().zip(*first..=u32::MAX).all(|(number, one)| *number == one) && !over.is_some_and(within)
        });
        let run = run.filter(|_| self.rsx.draw.gpu.is_some());
        let made = match run {
            Some(_) => cornered(primitive, indices.len() as u32).map(|count| (None, count as usize / 3)),
            None => corners(primitive, &indices, over).map(|all| {
                let count = all.len() / 3;
                (Some(all), count)
            }),
        };
        let Some((mut listed, count)) = made else {
            self.rsx_missing(format!("a shape of kind {primitive}"));
            return;
        };
        let begun = std::time::Instant::now();
        let Some(pass) = self.draw_pass() else { return };
        let nth = self.rsx.draw.nth;
        self.rsx.draw.nth += 1;
        if self.rsx.draw.left.iter().any(|(from, to)| (*from..*to).contains(&nth)) {
            return;
        }
        let told = self.rsx.draw.told.as_ref().is_some_and(|(picture, _)| *picture == self.rsx.flips);
        if told {
            self.draw_tell(nth, primitive, count, &indices, &pass);
        }
        let started = self.rsx.draw.slow.map(|_| std::time::Instant::now());
        self.rsx.draw.triangles += count as u64;
        self.rsx.draw.shapes += 1;
        let (extent, turn) = (self.draw_extent(), self.rsx.draw.turn);
        // The graphics processor places the vertices itself when it can: it is given each
        // vertex once, as the arrays have it, and the numbers of those each triangle is made of.
        let mut drawn = false;
        if let Some((plan, inputs, least)) = self.draw_given(&indices, over, run)
            && let Some(mut gpu) = self.rsx.draw.gpu.take()
        {
            let mut named = std::mem::take(&mut self.rsx.draw.named);
            named.clear();
            let corners = match &listed {
                Some(all) => {
                    named.extend(all.iter().map(|at| indices[*at as usize].wrapping_sub(least)));
                    Corners::Named(&named)
                }
                None => Corners::Run(primitive, indices.len() as u32),
            };
            let draw = &self.rsx.draw;
            let points = Points::Given { plan: &plan, inputs: &inputs, numbers: &draw.constants, branches: self.rsx_register(0x1fd8) };
            let done = gpu.draw(&mut self.memory, &pass, extent, points, corners, turn);
            self.rsx.draw.gpu = Some(gpu);
            (self.rsx.draw.given, self.rsx.draw.named) = (inputs, named);
            match done {
                Ok(()) => drawn = true,
                Err(why) => self.rsx_missing(format!("by the graphics processor: {why}")),
            }
        }
        if !drawn {
            let corners = listed.take().or_else(|| corners(primitive, &indices, over)).unwrap_or_default();
            let placing = std::time::Instant::now();
            let vertices = self.draw_placed(&indices);
            self.rsx.draw.spent[0] += placing.elapsed();
            if !self.draw_there(|gpu, memory| gpu.draw(memory, &pass, extent, Points::Placed(&vertices), Corners::Named(&corners), turn)) {
                // By the host: what it reads and writes is brought up to date first.
                if self.rsx.draw.gpu.is_some() {
                    for texture in pass.samplers.iter().filter(|texture| texture.width != 0) {
                        self.draw_settle(texture.at, texture.pitch.max(texture.width * 16).saturating_mul(texture.height));
                    }
                    for (at, pitch) in pass.more.iter().copied().chain([(pass.at, pass.pitch)]) {
                        self.draw_by_hand(at, pitch.saturating_mul(pass.clip[3].max(0) as u32));
                    }
                }
                for three in corners.chunks_exact(3) {
                    triangle(&mut self.memory, &pass, [0, 1, 2].map(|n| &vertices[three[n] as usize]));
                }
            }
        }
        self.rsx.draw.spent[1] += begun.elapsed();
        if told {
            self.draw_kept(nth, &pass);
        }
        if let (Some(least), Some(started)) = (self.rsx.draw.slow, started) {
            let took = started.elapsed().as_millis();
            if took >= least {
                let textures: Vec<String> = pass
                    .samplers
                    .iter()
                    .filter(|texture| texture.width != 0)
                    .map(|texture| format!("{:#x} {}x{}", texture.form, texture.width, texture.height))
                    .collect();
                eprintln!(
                    "a shape of kind {primitive} took {took} ms: {count} triangles, a pixel's program of {} instructions, drawn within {:?} of form {} at {:#x}, textures {textures:?}",
                    pass.steps.len(),
                    pass.clip,
                    pass.form,
                    pass.at
                );
            }
        }
    }

    /// Says a shape as it is about to be drawn: where to, how it is mixed and tested, its first
    /// vertices as their program places them, the textures its pixels' program reads and that
    /// program's instructions. For finding which shape of a picture is drawn wrongly, and why.
    fn draw_tell(&mut self, nth: u64, primitive: u32, count: usize, indices: &[u32], pass: &Pass) {
        let register = |command| self.rsx_register(command);
        eprintln!(
            "shape {nth}: kind {primitive}, {count} triangles of {} vertices, to {:#x} of form {} ({:#x}) rows of {} within {:?}, {} more",
            indices.len(),
            pass.at,
            pass.form,
            register(0x0208),
            pass.pitch,
            pass.clip,
            pass.more.len()
        );
        eprintln!(
            "  mixed {} by {:x?} as {:x?} with {:?}; alpha tested {:?}; written {:?}; depth tested {} as {:#x} written {}; stencil {}; faces dropped {} {:#x} front {:#x}",
            pass.blend,
            pass.factors,
            pass.equation,
            pass.constant,
            pass.alpha,
            pass.write,
            register(0x0a74),
            register(0x0a6c),
            register(0x0a70),
            register(0x0328),
            register(0x183c),
            register(0x1830),
            register(0x1834)
        );
        eprintln!(
            "  scale {:?} offset {:?}; control {:#x}, shading {:#x}, two sides {}, outputs {:#x}, fog {:#x}, program {:#x}",
            pass.scale,
            pass.offset,
            register(0x1d60),
            register(0x0368),
            register(0x142c),
            register(0x1ff4),
            register(0x08cc),
            register(0x08e4)
        );
        // The vertices' own numbers: the arrays they are read from, and what stands in for the rest.
        let arrays: Vec<String> = self
            .draw_arrays()
            .iter()
            .enumerate()
            .filter_map(|(n, array)| {
                array.map(|array| format!("{n}: {} of form {} every {} at {:#x}", array.size, array.form, array.stride, array.at))
            })
            .collect();
        eprintln!("  arrays {}; the rest {:?}", arrays.join(", "), self.rsx.draw.defaults);
        // The program that places them: each instruction's words, its two operations, where the
        // vector one's value goes, and what its three operands read.
        let mut at = self.rsx_register(0x1ea0) as usize;
        while let Some(&[d0, d1, d2, d3]) = self.rsx.draw.program.get(at * 4..at * 4 + 4) {
            let reads: Vec<String> = [(d1 & 0xff) << 9 | d2 >> 23, (d2 >> 6) & 0x1_ffff, (d2 & 0x3f) << 11 | d3 >> 21]
                .iter()
                .map(|bits| {
                    let what = match bits & 3 {
                        1 => format!("r{}", bits >> 2 & 0x3f),
                        2 => format!("in{}", d1 >> 8 & 0xf),
                        3 => {
                            let index = (d1 >> 12 & 0x3ff) as usize;
                            format!("c{index}{:?}", self.rsx.draw.constants.get(index & 511).copied().unwrap_or_default())
                        }
                        _ => "-".to_owned(),
                    };
                    let parts: String = [14, 12, 10, 8].iter().map(|shift| ['x', 'y', 'z', 'w'][(bits >> shift & 3) as usize]).collect();
                    format!("{}{what}.{parts}", if bits >> 16 & 1 != 0 { "-" } else { "" })
                })
                .collect();
            eprintln!(
                "  v{at}: {d0:08x} {d1:08x} {d2:08x} {d3:08x}: vector {:#x} scalar {:#x} to out {} kept r{} <- {}",
                d1 >> 22 & 0x1f,
                d1 >> 27 & 0x1f,
                d3 >> 2 & 0x1f,
                d0 >> 15 & 0x3f,
                reads.join(", ")
            );
            at += 1;
            if d3 & 1 != 0 || at >= 512 {
                break;
            }
        }
        // The first vertices, and of a shape of many a few more from among all of them.
        let mut first = indices[..indices.len().min(4)].to_vec();
        if indices.len() > 64 {
            first.extend(indices.iter().step_by(indices.len() / 24).skip(1));
        }
        for (index, vertex) in first.iter().zip(self.draw_placed(&first)) {
            let used: Vec<String> = (0..16)
                .filter(|n| *n == 0 || (1..14).any(|input| pass.used >> input & 1 != 0 && given(input) == *n))
                .map(|n| format!("{n}: {:?}", vertex[n]))
                .collect();
            eprintln!("  vertex {index}: {}", used.join(", "));
        }
        // The textures the program reads, each with its texels at the corners and in the middle.
        for unit in shade::textures(&pass.steps) {
            let (unit, texture) = (unit as usize, &pass.samplers[unit as usize]);
            let at = 0x1a00 + 0x20 * unit as u32;
            let registers: Vec<String> = (0..8).map(|n| format!("{:08x}", self.rsx_register(at + 4 * n))).collect();
            self.draw_settle(texture.at, texture.pitch.max(texture.width * 16).saturating_mul(texture.height));
            let (right, down) = (texture.width.max(1) as i32 - 1, texture.height.max(1) as i32 - 1);
            let texels: Vec<String> = [(0, 0), (right, 0), (right / 2, down / 2), (0, down), (right, down)]
                .iter()
                .map(|(x, y)| format!("{:?}", texel(&self.memory, texture, *x, *y)))
                .collect();
            eprintln!("  texels of {unit}: {}", texels.join(" "));
            eprintln!(
                "  texture {unit}: at {:#x} of form {:#x}, {} by {}, rows of {}, in rows {}, whole places {}, wrapped {:?}, smooth {}, order {:#x}: {}",
                texture.at,
                texture.form,
                texture.width,
                texture.height,
                texture.pitch,
                texture.rows,
                texture.whole,
                texture.wrap,
                texture.smooth,
                texture.remap,
                registers.join(" ")
            );
        }
        for (n, step) in pass.steps.iter().enumerate() {
            let from: Vec<String> = step
                .from
                .iter()
                .map(|operand| {
                    let what = match operand.kind {
                        0 if operand.half => format!("h{}", operand.index),
                        0 => format!("r{}", operand.index),
                        1 => format!("in{}", step.input),
                        _ => format!("{:?}", operand.constant),
                    };
                    let parts: String = operand.swizzle.iter().map(|part| ['x', 'y', 'z', 'w'][*part]).collect();
                    format!("{}{}{what}.{parts}", if operand.negate { "-" } else { "" }, if operand.absolute { "|" } else { "" })
                })
                .collect();
            let mask: String = step.mask.iter().zip(['x', 'y', 'z', 'w']).filter(|(on, _)| **on).map(|(_, part)| part).collect();
            eprintln!(
                "  {n}: {:#04x} {}{}{}.{mask}{} texture {} scale {} when {} <- {}",
                step.op,
                if step.nowhere { "nowhere " } else { "" },
                if step.to_half { "h" } else { "r" },
                step.to,
                if step.saturate { " bounded" } else { "" },
                step.texture,
                step.scale,
                step.when,
                from.join(", ")
            );
        }
    }

    /// Writes the picture a shape was drawn to into the folder for them, by the shape's number.
    fn draw_kept(&mut self, nth: u64, pass: &Pass) {
        let Some((_, Some(folder))) = self.rsx.draw.told.clone() else { return };
        let [width, height] = self.draw_extent();
        if pass.form != BYTES || width == 0 || width > 4096 || height > 4096 {
            return;
        }
        self.draw_settle(pass.at, pass.pitch.saturating_mul(height));
        let mut frame = Frame::new(width, height);
        let mut row = vec![0u8; width as usize * 4];
        for y in 0..height {
            if !self.memory.read(pass.at + y * pass.pitch, &mut row) {
                break;
            }
            for (x, pixel) in row.chunks_exact(4).enumerate() {
                frame.pixels[(y * width) as usize + x] = u32::from(pixel[1]) << 16 | u32::from(pixel[2]) << 8 | u32::from(pixel[3]);
            }
        }
        let _ = std::fs::write(folder.join(format!("{nth:03}.png")), crate::png::encode(&frame));
    }

    /// The picture the display shows now, if a program has shown one.
    pub fn rsx_picture(&mut self) -> Option<Frame> {
        let context = self.rsx.context.as_ref()?;
        let (process, buffer) = (context.process, *context.buffers.get(self.rsx.showing? as usize)?);
        if buffer.width == 0 || buffer.width > 4096 || buffer.height > 4096 {
            return None;
        }
        let before = self.process;
        self.switch(process);
        let mut frame = Frame::new(buffer.width, buffer.height);
        // A picture the graphics processor has the newer pixels of goes from there to the
        // display, and the memory is left for whatever reads it to bring up to date.
        let place = self.rsx_place(false, buffer.offset);
        if let (Some(at), Some(gpu)) = (place, &mut self.rsx.draw.gpu) {
            let started = std::time::Instant::now();
            let shown = gpu.shown(at, buffer.pitch, [buffer.width, buffer.height], &mut frame.pixels);
            self.rsx.draw.spent[2] += started.elapsed();
            if shown == Ok(true) {
                self.switch(before);
                return Some(frame);
            }
        }
        if let Some(at) = place {
            self.draw_settle(at, buffer.pitch.saturating_mul(buffer.height));
        }
        let mut row = vec![0u8; buffer.width as usize * 4];
        for y in 0..buffer.height {
            let Some(at) = self.rsx_place(false, buffer.offset + y * buffer.pitch) else { break };
            if !self.memory.read(at, &mut row) {
                break;
            }
            for (x, pixel) in row.chunks_exact(4).enumerate() {
                frame.pixels[(y * buffer.width) as usize + x] = u32::from(pixel[1]) << 16 | u32::from(pixel[2]) << 8 | u32::from(pixel[3]);
            }
        }
        self.switch(before);
        Some(frame)
    }

    /// Shows the picture the display shows now in a window of the host's, black while a program
    /// has shown none, without the host having its pixels. Gives whether it did: the host's
    /// graphics processor is the one that can, where it draws and shows in windows.
    #[cfg(windows)]
    pub fn rsx_window(&mut self, window: isize) -> bool {
        if self.rsx.draw.gpu.is_none() {
            return false;
        }
        let shown = self.rsx.context.as_ref().and_then(|context| {
            let buffer = *context.buffers.get(self.rsx.showing? as usize)?;
            (buffer.width != 0 && buffer.width <= 4096 && buffer.height != 0 && buffer.height <= 4096).then_some((context.process, buffer))
        });
        let before = self.process;
        let picture = shown.and_then(|(process, buffer)| {
            self.switch(process);
            Some((self.rsx_place(false, buffer.offset)?, buffer.pitch, [buffer.width, buffer.height]))
        });
        let done = self.draw_there(|gpu, memory| gpu.show(memory, window, picture));
        self.switch(before);
        done
    }

    /// The window shown in is about to close.
    #[cfg(windows)]
    pub fn rsx_leave(&mut self) {
        if let Some(gpu) = &mut self.rsx.draw.gpu {
            gpu.leave();
        }
    }
}
