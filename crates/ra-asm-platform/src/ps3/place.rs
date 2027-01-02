//! A vertex's program as a shader for the host's graphics processor: the instructions that can
//! be reached from where the program starts, written in WGSL.
//!
//! A program that goes straight through is written straight through. One that jumps, calls or
//! returns is cut where it does and where it lands, and the pieces are run one after the other
//! by a number that says which is next, so any jump can be made.
//!
//! The numbers the program reads by name are not part of it: they come in a buffer, as do the
//! bits its jumps ask about and the chip's scale and offset of a place.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use super::{draw, shade};

/// The most instructions the chip holds, and the most numbers.
const LONGEST: usize = 512;
const NUMBERS: usize = 512;

/// One instruction's four words.
type Words = [u32; 4];

/// A vertex's program, read for what a shader of it needs to know.
#[derive(Debug)]
pub(super) struct Plan {
    start: usize,
    /// The instructions that can be reached, by where they are.
    reached: Vec<(usize, Words)>,
    /// Where a piece starts, when the program does not go straight through.
    pieces: BTreeSet<usize>,
    /// The vertex's own numbers the program reads, in the order a vertex gives them.
    pub(super) inputs: Vec<usize>,
    /// How many of the numbers read by name the shader is given.
    pub(super) numbers: usize,
    /// A number two programs share when the same shader does for both.
    pub(super) shape: u64,
}

fn vector(words: &Words) -> u32 {
    words[1] >> 22 & 0x1f
}

fn scalar(words: &Words) -> u32 {
    words[1] >> 27 & 0x1f
}

fn target(words: &Words) -> usize {
    ((words[0] >> 23 & 1) << 9 | (words[2] & 0x3f) << 3 | words[3] >> 29) as usize
}

/// What each of the three things an instruction reads is said with.
fn sources(words: &Words) -> [u32; 3] {
    let [_, d1, d2, d3] = *words;
    [(d1 & 0xff) << 9 | d2 >> 23, (d2 >> 6) & 0x1_ffff, (d2 & 0x3f) << 11 | d3 >> 21]
}

fn is_jump(words: &Words) -> bool {
    matches!(scalar(words), 0x08 | 0x09 | 0x11)
}

fn is_call(words: &Words) -> bool {
    matches!(scalar(words), 0x0a | 0x0b | 0x12)
}

fn is_return(words: &Words) -> bool {
    scalar(words) == 0x0c
}

fn is_last(words: &Words) -> bool {
    words[3] & 1 != 0
}

/// Reads the program from the instruction it starts at.
pub(super) fn read(program: &[u32], start: usize) -> Plan {
    let at = |n: usize| -> Option<Words> {
        let words = program.get(n * 4..n * 4 + 4)?;
        (n < LONGEST).then(|| [words[0], words[1], words[2], words[3]])
    };
    let (mut seen, mut next) = (BTreeSet::new(), vec![start]);
    let mut pieces = BTreeSet::new();
    while let Some(n) = next.pop() {
        let Some(words) = at(n) else { continue };
        if !seen.insert(n) {
            continue;
        }
        if is_jump(&words) || is_call(&words) {
            pieces.extend([target(&words), n + 1]);
            next.push(target(&words));
        }
        if is_return(&words) {
            pieces.insert(n + 1);
        }
        if !is_last(&words) {
            next.push(n + 1);
        }
    }
    if !pieces.is_empty() {
        pieces.insert(start);
    }
    let reached: Vec<(usize, Words)> = seen.iter().filter_map(|n| Some((*n, at(*n)?))).collect();
    let (mut inputs, mut numbers) = (BTreeSet::new(), 0);
    let mut shape = 0xcbf2_9ce4_8422_2325u64;
    let mut take = |value: u64| shape = (shape ^ value).wrapping_mul(0x0000_0100_0000_01b3).rotate_left(23);
    take(start as u64);
    for (n, words) in &reached {
        take(*n as u64);
        take(u64::from(words[0]) << 32 | u64::from(words[1]));
        take(u64::from(words[2]) << 32 | u64::from(words[3]));
        for bits in sources(words) {
            match bits & 3 {
                2 => {
                    inputs.insert((words[1] >> 8 & 0xf) as usize);
                }
                // A number whose place is added to at run time may be any of them.
                3 if words[3] & 2 != 0 => numbers = NUMBERS,
                3 => numbers = numbers.max((words[1] >> 12 & 0x1ff) as usize + 1),
                _ => {}
            }
        }
    }
    Plan { start, reached, pieces, inputs: inputs.into_iter().collect(), numbers: numbers.max(1), shape }
}

const PARTS: [char; 4] = ['x', 'y', 'z', 'w'];

/// Whether each part of a condition passes a test of less, equal and greater, as three bits.
fn passes(of: &str, swizzle: [u32; 4], when: u32) -> String {
    let parts: Vec<String> = swizzle
        .iter()
        .map(|part| {
            let value = format!("{of}.{}", PARTS[*part as usize]);
            let ways: Vec<String> = [(1, "<"), (2, "=="), (4, ">")]
                .iter()
                .filter(|(bit, _)| when & bit != 0)
                .map(|(_, how)| format!("{value} {how} 0.0"))
                .collect();
            if ways.is_empty() { "false".to_owned() } else { format!("({})", ways.join(" || ")) }
        })
        .collect();
    format!("vec4<bool>({})", parts.join(", "))
}

struct Writer {
    body: String,
    /// The registers that are read or written, a bit each.
    kept: u64,
}

impl Writer {
    fn source(&mut self, words: &Words, n: usize) -> String {
        let [d0, d1, _, d3] = *words;
        let bits = sources(words)[n];
        let from = match bits & 3 {
            1 => {
                self.kept |= 1 << (bits >> 2 & 0x3f);
                format!("t{}", bits >> 2 & 0x3f)
            }
            2 => format!("i{}", d1 >> 8 & 0xf),
            3 if d3 & 2 != 0 => format!("u_place.k[(({} + a{}.{}) & 511)]", d1 >> 12 & 0x3ff, d0 >> 24 & 1, PARTS[(d0 & 3) as usize]),
            3 => format!("u_place.k[{}]", d1 >> 12 & 0x1ff),
            _ => "vec4f(0.0)".to_owned(),
        };
        let swizzle: String = [14, 12, 10, 8].iter().map(|shift| PARTS[(bits >> shift & 3) as usize]).collect();
        let mut text = format!("{from}.{swizzle}");
        if d0 >> (21 + n) & 1 != 0 {
            text = format!("abs({text})");
        }
        if bits >> 16 & 1 != 0 {
            text = format!("-({text})");
        }
        text
    }

    /// One instruction. `after` is what is next when a program in pieces does not jump.
    fn step(&mut self, at: usize, words: &Words, pad: &str, in_pieces: bool) {
        let [d0, _, _, d3] = *words;
        let (a, b, c) = (self.source(words, 0), self.source(words, 1), self.source(words, 2));
        let when = d0 >> 10 & 7;
        let of = format!("c{}", d0 >> 25 & 1);
        let tested = passes(&of, [8, 6, 4, 2].map(|shift| d0 >> shift & 3), when);
        let _ = writeln!(self.body, "{pad}{{");
        let _ = writeln!(self.body, "{pad}    let a = {a};\n{pad}    let b = {b};\n{pad}    let c = {c};\n{pad}    let ok = {tested};");
        let any = match when {
            7 => "true",
            0 => "false",
            _ => "any(ok)",
        };
        let first = match vector(words) {
            0x01 | 0x0d => Some("a"),
            0x02 => Some("a * b"),
            0x03 => Some("a + c"),
            0x04 => Some("a * b + c"),
            0x05 => Some("vec4f(dot(a.xyz, b.xyz))"),
            0x06 => Some("vec4f(dot(a.xyz, b.xyz) + b.w)"),
            0x07 => Some("vec4f(dot(a, b))"),
            0x08 => Some("vec4f(1.0, a.y * b.y, a.z, b.w)"),
            0x09 => Some("min(a, b)"),
            0x0a => Some("max(a, b)"),
            0x0b => Some("select(vec4f(0.0), vec4f(1.0), a < b)"),
            0x0c => Some("select(vec4f(0.0), vec4f(1.0), a >= b)"),
            0x0e => Some("a - floor(a)"),
            0x0f => Some("floor(a)"),
            0x10 => Some("select(vec4f(0.0), vec4f(1.0), a == b)"),
            0x11 => Some("vec4f(0.0)"),
            0x12 => Some("select(vec4f(0.0), vec4f(1.0), a > b)"),
            0x13 => Some("select(vec4f(0.0), vec4f(1.0), a <= b)"),
            0x14 => Some("select(vec4f(0.0), vec4f(1.0), a != b)"),
            0x15 => Some("vec4f(1.0)"),
            0x16 => Some("sign(a)"),
            _ => None,
        };
        let second = match scalar(words) {
            0x01 => Some("vec4f(c.x)"),
            0x02 => Some("vec4f(1.0 / c.x)"),
            0x03 => Some("vec4f(clamp(1.0 / c.x, -1.8e19, 1.8e19))"),
            0x04 => Some("vec4f(1.0 / sqrt(abs(c.x)))"),
            0x05 | 0x0e => Some("vec4f(exp2(c.x))"),
            0x06 | 0x0d => Some("vec4f(log2(abs(c.x)))"),
            0x07 => Some("vec4f(1.0, max(c.x, 0.0), select(0.0, pow(max(c.y, 0.0), c.w), c.x > 0.0), 1.0)"),
            0x0f => Some("vec4f(sin(c.x))"),
            0x10 => Some("vec4f(cos(c.x))"),
            _ => None,
        };
        for (is_scalar, value) in [(false, first), (true, second)] {
            let Some(value) = value else { continue };
            if when == 0 {
                continue;
            }
            let mask = if is_scalar { [20, 19, 18, 17] } else { [16, 15, 14, 13] }.map(|shift| d3 >> shift & 1 != 0);
            let bounded = if d0 >> 26 & 1 != 0 { format!("clamp({value}, vec4f(0.0), vec4f(1.0))") } else { value.to_owned() };
            let _ = writeln!(self.body, "{pad}    {{\n{pad}        let v = {bounded};");
            let tests = d0 >> 13 & 1 != 0 && when != 7;
            let is_result = (d0 >> 30 & 1 != 0) != is_scalar;
            let (result, kept) = (d3 >> 2 & 0x1f, if is_scalar { d3 >> 7 } else { d0 >> 15 } & 0x3f);
            for n in 0..4 {
                if !mask[n] {
                    continue;
                }
                let part = PARTS[n];
                let mut sets = String::new();
                if is_result && result < 16 {
                    let _ = write!(sets, "o{result}.{part} = v.{part}; ");
                }
                if kept != 0x3f {
                    if vector(words) == 0x0d && !is_scalar {
                        let _ = write!(sets, "a{}.{part} = i32(floor(v.{part})); ", kept & 1);
                    } else {
                        self.kept |= 1 << kept;
                        let _ = write!(sets, "t{kept}.{part} = v.{part}; ");
                    }
                }
                if d0 >> 14 & 1 != 0 || d0 >> 29 & 1 != 0 {
                    let _ = write!(sets, "{of}.{part} = v.{part}; ");
                }
                if sets.is_empty() {
                    continue;
                }
                if tests {
                    let _ = writeln!(self.body, "{pad}        if ok.{part} {{ {sets}}}");
                } else {
                    let _ = writeln!(self.body, "{pad}        {sets}");
                }
            }
            let _ = writeln!(self.body, "{pad}    }}");
        }
        if in_pieces {
            let bit = format!("(((u_place.branches.x >> {}u) & 1u) != 0u) == {}", d3 >> 23 & 0x1f, d3 >> 28 & 1 != 0);
            let whether = |by_bit: bool| if by_bit { bit.clone() } else { any.to_owned() };
            let (to, after) = (target(words), at + 1);
            let _ = writeln!(self.body, "{pad}    pc = {after};");
            if is_jump(words) {
                let _ = writeln!(self.body, "{pad}    if {} {{ pc = {to}; }}", whether(scalar(words) == 0x11));
            } else if is_call(words) {
                let whether = whether(scalar(words) == 0x12);
                let _ = writeln!(self.body, "{pad}    if {whether} {{ stack[sp & 7] = {after}; sp += 1; pc = {to}; }}");
            } else if is_return(words) {
                let _ = writeln!(self.body, "{pad}    if {any} {{ if sp > 0 {{ sp -= 1; pc = stack[sp & 7]; }} else {{ pc = -1; }} }}");
            }
            if is_last(words) {
                let _ = writeln!(self.body, "{pad}    pc = -1;");
            }
        }
        let _ = writeln!(self.body, "{pad}}}");
    }
}

/// The text of the shader for a vertex's program: what it reads, and `vs_main`, which gives a
/// pixel's shader the place, the depth, and every input a vertex can give a pixel's program.
pub(super) fn write(plan: &Plan) -> String {
    let mut writer = Writer { body: String::new(), kept: 0 };
    if plan.pieces.is_empty() {
        for (at, words) in &plan.reached {
            writer.step(*at, words, "    ", false);
        }
    } else {
        // Each piece is the instructions from where it starts to where the next one does.
        let _ = writeln!(writer.body, "    var pc: i32 = {};\n    var sp: i32 = 0;\n    var stack: array<i32, 8>;", plan.start);
        let _ = writeln!(
            writer.body,
            "    var turns: i32 = 0;\n    loop {{\n        if pc < 0 || turns >= 4096 {{ break; }}\n        turns += 1;"
        );
        let _ = writeln!(writer.body, "        switch pc {{");
        let mut open = false;
        for (n, (at, words)) in plan.reached.iter().enumerate() {
            if plan.pieces.contains(at) || !open {
                if open {
                    let _ = writeln!(writer.body, "            }}");
                }
                let _ = writeln!(writer.body, "            case {at} {{");
                open = true;
            }
            writer.step(*at, words, "                ", true);
            // What is not reached ends the piece, and the program with it.
            let next = plan.reached.get(n + 1).map(|(next, _)| *next);
            if next != Some(at + 1) && !is_jump(words) && !is_call(words) && !is_return(words) && !is_last(words) {
                let _ = writeln!(writer.body, "                pc = -1;");
            }
            if next != Some(at + 1) {
                let _ = writeln!(writer.body, "            }}");
                open = false;
            }
        }
        if open {
            let _ = writeln!(writer.body, "            }}");
        }
        let _ = writeln!(writer.body, "            default {{ pc = -1; }}\n        }}\n    }}");
    }
    let mut source = shade::between();
    let _ = writeln!(source, "struct Place {{ scale: vec4f, offset: vec4f, branches: vec4u, k: array<vec4f, {}> }}", plan.numbers);
    let _ = writeln!(source, "@group(0) @binding(40) var<uniform> u_place: Place;");
    let _ = writeln!(source, "@vertex fn vs_main(");
    for (n, input) in plan.inputs.iter().enumerate() {
        let _ = writeln!(source, "    @location({n}) i{input}: vec4f,");
    }
    let _ = writeln!(source, ") -> Between {{\n    var c0: vec4f;\n    var c1: vec4f;\n    var a0: vec4<i32>;\n    var a1: vec4<i32>;");
    // An input no vertex gives reads as nothing.
    for n in 0..16 {
        if !plan.inputs.contains(&n) {
            let _ = writeln!(source, "    let i{n} = vec4f(0.0, 0.0, 0.0, 1.0);");
        }
        let _ = writeln!(source, "    var o{n} = vec4f(0.0, 0.0, 0.0, 1.0);");
    }
    for n in 0..64 {
        if writer.kept >> n & 1 != 0 {
            let _ = writeln!(source, "    var t{n}: vec4f;");
        }
    }
    source.push_str(&writer.body);
    // The chip's scale and offset make a place in the picture, which the buffer has as the
    // graphics processor wants it: from one edge to the other is two.
    let _ = writeln!(source, "    var out: Between;");
    let _ = writeln!(source, "    out.place = vec4f(o0.xy * u_place.scale.xy + o0.w * u_place.offset.xy - vec2f(o0.w), 0.5 * o0.w, o0.w);");
    let _ = writeln!(
        source,
        "    out.depth = vec4f(select(o0.z / o0.w * u_place.scale.z + u_place.offset.z, 0.0, o0.w == 0.0), 0.0, 0.0, 0.0);"
    );
    for input in shade::GIVEN {
        let _ = writeln!(source, "    out.v{input} = o{};", draw::given(input));
    }
    source.push_str("    return out;\n}\n");
    source
}

/// The program in a file's bytes, as the chip holds it once it is loaded where it asks to be:
/// the words, and the instruction it starts at.
pub(super) fn held(code: &[u8], slot: usize) -> (Vec<u32>, usize) {
    let mut program = vec![0; LONGEST * 4];
    for (n, word) in code.as_chunks::<4>().0.iter().enumerate() {
        if let Some(held) = program.get_mut(slot * 4 + n) {
            *held = u32::from_be_bytes(*word);
        }
    }
    (program, slot)
}
