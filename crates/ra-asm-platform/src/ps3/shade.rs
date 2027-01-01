//! A pixel's program as a shader for the host's graphics processor: the same instructions, one
//! after the other, written in WGSL and made into SPIR-V.
//!
//! A shader is made for the shape of a program, not for its numbers: the numbers a program has
//! among its instructions are read from a buffer, so a program that is given new ones from one
//! picture to the next keeps its shader. What a shape is, is in [`shape`]; two programs of one
//! shape give the same text.
//!
//! The chip's own arithmetic is kept where it is not the host's: nothing times anything is
//! nothing, and nothing divided by anything is nothing.

use std::fmt::Write as _;

use super::draw::{Four, Operand, Step};

/// The inputs of a pixel's program that a vertex can give it, past the place: two colours, fog
/// and the texture places.
pub(super) const GIVEN: std::ops::Range<usize> = 1..13;

/// Which writer of shaders this is: a shader kept by another is not this one's.
const WRITER: u32 = 3;

/// The name of the file a shader is kept in: whose it is, a vertex's or a pixel's, and the shape
/// of the program it was made of.
pub(super) fn name(whose: &str, shape: u64) -> String {
    format!("{whose}-{shape:016x}-{WRITER}.spv")
}

/// The textures a program reads.
pub(super) fn textures(steps: &[Step]) -> Vec<u32> {
    (0..16).filter(|n| steps.iter().any(|step| is_read(step.op) && step.texture == *n as usize)).collect()
}

/// The numbers a program has among its instructions, in the order the shader reads them.
pub(super) fn numbers(steps: &[Step]) -> Vec<Four> {
    steps.iter().flat_map(|step| reads(step).iter().filter(|operand| operand.kind >= 2).map(|operand| operand.constant)).collect()
}

/// What an instruction reads. One that chooses reads nothing.
fn reads(step: &Step) -> &[Operand] {
    if step.op == 0x42 { &[] } else { &step.from }
}

fn is_read(op: u32) -> bool {
    matches!(op, 0x17 | 0x18 | 0x2f | 0x31)
}

/// A number that two programs share when the same shader does for both: all of a program but
/// the numbers among its instructions.
pub(super) fn shape(steps: &[Step], half: bool) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    let mut take = |value: u64| hash = (hash ^ value).wrapping_mul(0x0000_0100_0000_01b3).rotate_left(23);
    take(u64::from(half));
    for step in steps {
        let bits =
            [step.nowhere, step.to_half, step.saturate, step.sets, step.signed, step.mask[0], step.mask[1], step.mask[2], step.mask[3]];
        take(
            u64::from(step.op)
                | (step.to as u64) << 8
                | (step.input as u64) << 16
                | (step.texture as u64) << 24
                | u64::from(step.scale) << 32,
        );
        take(bits.iter().fold(0, |all, bit| all << 1 | u64::from(*bit)) | u64::from(step.when) << 16 | (step.when_of as u64) << 24);
        take(step.when_swizzle.iter().fold(step.sets_of as u64, |all, part| all << 2 | *part as u64));
        take((step.otherwise as u64) << 32 | step.after as u64);
        for operand in reads(step) {
            let bits = u64::from(operand.half) | u64::from(operand.negate) << 1 | u64::from(operand.absolute) << 2;
            take(
                operand
                    .swizzle
                    .iter()
                    .fold(u64::from(operand.kind) << 16 | (operand.index as u64) << 8 | bits, |all, part| all << 2 | *part as u64),
            );
        }
    }
    hash
}

const PARTS: [char; 4] = ['x', 'y', 'z', 'w'];

/// Whether a number passes a condition of less, equal and greater, as three bits.
fn passes(value: &str, when: u32) -> String {
    let ways: Vec<String> =
        [(1, "<"), (2, "=="), (4, ">")].iter().filter(|(bit, _)| when & bit != 0).map(|(_, how)| format!("{value} {how} 0.0")).collect();
    if ways.is_empty() { "false".to_owned() } else { format!("({})", ways.join(" || ")) }
}

/// What goes from a vertex's shader to a pixel's. It is the same for every one of them, so that
/// any vertex's shader goes with any pixel's: the place, the depth, and every input a vertex can
/// give a pixel's program, whether or not either has a use for it.
pub(super) fn between() -> String {
    let mut text =
        "struct Between {\n    @builtin(position) place: vec4f,\n    @location(0) @interpolate(linear) depth: vec4f,\n".to_owned();
    for input in GIVEN {
        let _ = writeln!(text, "    @location({input}) v{input}: vec4f,");
    }
    text.push_str("}\n");
    text
}

/// The text of the shader for vertices the host has placed: each comes with its place, its
/// depth, and every input a vertex can give a pixel's program.
pub(super) fn placed() -> String {
    let mut source = between();
    let _ = writeln!(source, "@vertex fn vs_main(@location(0) place: vec4f, @location(1) depth: vec4f");
    for input in GIVEN {
        let _ = writeln!(source, "    , @location({}) a{input}: vec4f", input + 1);
    }
    let _ = writeln!(source, ") -> Between {{\n    var out: Between;\n    out.place = place;\n    out.depth = depth;");
    for input in GIVEN {
        let _ = writeln!(source, "    out.v{input} = a{input};");
    }
    source.push_str("    return out;\n}\n");
    source
}

/// The text of the shader for a pixel's program, or why there is none.
pub(super) fn pixel(steps: &[Step], half: bool) -> Result<String, String> {
    let textures = textures(steps);
    let mut writer = Writer { steps, body: String::new(), whole: 0, halves: 0, numbers: 0 };
    writer.part(0, steps.len(), 1)?;
    let (body, numbers) = (writer.body, writer.numbers);
    let mut source = String::new();
    let _ = writeln!(source, "struct Unit {{ size: vec4f, edges: vec4f, remap: vec4u }}");
    let _ = writeln!(source, "struct Numbers {{ test: vec4f, units: array<Unit, 16>, k: array<vec4f, {}> }}", numbers.max(1));
    let _ = writeln!(source, "@group(0) @binding(0) var<uniform> u: Numbers;");
    for texture in &textures {
        let _ = writeln!(source, "@group(0) @binding({}) var t{texture}: texture_2d<f32>;", 1 + 2 * texture);
        let _ = writeln!(source, "@group(0) @binding({}) var s{texture}: sampler;", 2 + 2 * texture);
    }
    source.push_str(&between());
    source.push_str(BEFORE);
    let _ = writeln!(source, "@fragment fn fs_main(in: Between) -> @location(0) vec4f {{");
    let _ = writeln!(source, "    let in0 = vec4f(in.place.xy, in.depth.x, in.place.w);\n    var c0: vec4f;\n    var c1: vec4f;");
    for n in 0..64 {
        // The colour a program ends with is read whether or not the program wrote it.
        if writer.whole >> n & 1 != 0 || (n == 0 && !half) {
            let _ = writeln!(source, "    var r{n}: vec4f;");
        }
        if writer.halves >> n & 1 != 0 || (n == 0 && half) {
            let _ = writeln!(source, "    var h{n}: vec4f;");
        }
    }
    source.push_str(&body);
    let _ = writeln!(source, "    var colour = {};", if half { "h0" } else { "r0" });
    source.push_str(AFTER);
    Ok(source)
}

/// What every pixel's shader has before its own part: the chip's arithmetic, and how a texture
/// is read.
const BEFORE: &str = "fn tm(a: vec4f, b: vec4f) -> vec4f {
    return select(a * b, vec4f(0.0), (a == vec4f(0.0)) | (b == vec4f(0.0)));
}
fn at(place: vec2f, unit: u32) -> vec2f {
    let size = u.units[unit].size;
    let edges = u.units[unit].edges;
    return clamp(place * size.xy + size.zw, edges.xy, edges.zw);
}
fn pick(raw: vec4f, how: u32, shift: u32) -> f32 {
    let kind = (how >> (shift + 8u)) & 3u;
    if kind == 0u { return 0.0; }
    if kind == 1u { return 1.0; }
    return raw[(how >> shift) & 3u];
}
fn read(texel: vec4f, unit: u32) -> vec4f {
    let how = u.units[unit].remap.x;
    let raw = vec4f(texel.a, texel.r, texel.g, texel.b);
    return vec4f(pick(raw, how, 2u), pick(raw, how, 4u), pick(raw, how, 6u), pick(raw, how, 0u));
}
";

/// What every shader ends with: what is no number is nothing, a picture of whole numbers takes
/// none past one, and the test of alpha.
const AFTER: &str = "    colour = select(colour, vec4f(0.0), colour != colour);
    if u.test.z != 0.0 { colour = clamp(colour, vec4f(0.0), vec4f(1.0)); }
    let how = u32(u.test.x);
    let alpha = colour.a;
    let against = u.test.y;
    var kept = true;
    switch how {
        case 0u { kept = false; }
        case 1u { kept = alpha < against; }
        case 2u { kept = alpha == against; }
        case 3u { kept = alpha <= against; }
        case 4u { kept = alpha > against; }
        case 5u { kept = alpha != against; }
        case 6u { kept = alpha >= against; }
        default { }
    }
    if !kept { discard; }
    return colour;
}
";

struct Writer<'a> {
    steps: &'a [Step],
    body: String,
    /// The registers that are read or written, a bit each.
    whole: u64,
    halves: u64,
    /// How many numbers from the buffer were named so far.
    numbers: usize,
}

impl Writer<'_> {
    fn operand(&mut self, step: &Step, n: usize) -> String {
        let operand = &step.from[n];
        let from = match operand.kind {
            0 if operand.half => {
                self.halves |= 1 << operand.index;
                format!("h{}", operand.index)
            }
            0 => {
                self.whole |= 1 << operand.index;
                format!("r{}", operand.index)
            }
            1 if step.input == 0 => "in0".to_owned(),
            1 if GIVEN.contains(&step.input) => format!("in.v{}", step.input),
            1 => "vec4f(0.0)".to_owned(),
            _ => {
                self.numbers += 1;
                format!("u.k[{}]", self.numbers - 1)
            }
        };
        let swizzle: String = operand.swizzle.iter().map(|part| PARTS[*part]).collect();
        let mut text = format!("{from}.{swizzle}");
        if operand.absolute {
            text = format!("abs({text})");
        }
        if operand.negate {
            text = format!("-({text})");
        }
        text
    }

    /// The instructions from one to another, each line so many steps in.
    fn part(&mut self, from: usize, to: usize, depth: usize) -> Result<(), String> {
        let pad = "    ".repeat(depth);
        let mut next = from;
        while next < to {
            let step = self.steps[next];
            let at = next;
            next += 1;
            let of = format!("c{}", step.when_of);
            let allowed: Vec<String> = step.when_swizzle.iter().map(|part| passes(&format!("{of}.{}", PARTS[*part]), step.when)).collect();
            if step.op == 0x42 {
                if step.otherwise <= at || step.after < step.otherwise || step.after > to {
                    return Err(format!("a pixel's program that chooses from {at} to {} and {}", step.otherwise, step.after));
                }
                let when = if step.when == 7 { "true".to_owned() } else { allowed.join(" || ") };
                let _ = writeln!(self.body, "{pad}if {when} {{");
                self.part(next, step.otherwise, depth + 1)?;
                let _ = writeln!(self.body, "{pad}}} else {{");
                self.part(step.otherwise, step.after, depth + 1)?;
                let _ = writeln!(self.body, "{pad}}}");
                next = step.after;
                continue;
            }
            if matches!(step.op, 0x00 | 0x3d | 0x3e) {
                // The operands are still counted, for the numbers to stay in their places.
                for n in 0..3 {
                    let _ = self.operand(&step, n);
                }
                continue;
            }
            let (a, b, c) = (self.operand(&step, 0), self.operand(&step, 1), self.operand(&step, 2));
            if step.op == 0x12 {
                let when = if step.when == 7 { "true".to_owned() } else { allowed.join(" || ") };
                let _ = writeln!(self.body, "{pad}if {when} {{ discard; }}");
                continue;
            }
            let unit = step.texture;
            let value = match step.op {
                0x02 => "tm(a, b)".to_owned(),
                0x03 => "a + b".to_owned(),
                0x04 => "tm(a, b) + c".to_owned(),
                0x05 => "vec4f(dot(tm(a, b).xyz, vec3f(1.0)))".to_owned(),
                0x06 => "vec4f(dot(tm(a, b), vec4f(1.0)))".to_owned(),
                0x07 => "vec4f(1.0, tm(a, b).y, a.z, b.w)".to_owned(),
                0x08 => "min(a, b)".to_owned(),
                0x09 => "max(a, b)".to_owned(),
                0x0a => "select(vec4f(0.0), vec4f(1.0), a < b)".to_owned(),
                0x0b => "select(vec4f(0.0), vec4f(1.0), a >= b)".to_owned(),
                0x0c => "select(vec4f(0.0), vec4f(1.0), a <= b)".to_owned(),
                0x0d => "select(vec4f(0.0), vec4f(1.0), a > b)".to_owned(),
                0x0e => "select(vec4f(0.0), vec4f(1.0), a != b)".to_owned(),
                0x0f => "select(vec4f(0.0), vec4f(1.0), a == b)".to_owned(),
                0x10 => "a - floor(a)".to_owned(),
                0x11 => "floor(a)".to_owned(),
                0x15 => "dpdx(a)".to_owned(),
                0x16 => "dpdy(a)".to_owned(),
                0x17 | 0x18 | 0x2f | 0x31 => {
                    let place = if step.op == 0x18 { "a.xy / a.w" } else { "a.xy" };
                    let read = format!("read(textureSampleLevel(t{unit}, s{unit}, at(({place}), {unit}u), 0.0), {unit}u)");
                    if step.signed { format!("{read} * 2.0 - vec4f(1.0)") } else { read }
                }
                0x1a => "vec4f(1.0 / a.x)".to_owned(),
                0x1b => "vec4f(1.0 / sqrt(abs(a.x)))".to_owned(),
                0x1c => "vec4f(exp2(a.x))".to_owned(),
                0x1d => "vec4f(log2(a.x))".to_owned(),
                0x1e => "vec4f(1.0, max(a.x, 0.0), select(0.0, pow(max(a.y, 0.0), a.w), a.x > 0.0), 1.0)".to_owned(),
                0x1f => "tm(a, b - c) + c".to_owned(),
                0x20 => "vec4f(1.0)".to_owned(),
                0x21 => "vec4f(0.0)".to_owned(),
                0x22 => "vec4f(cos(a.x))".to_owned(),
                0x23 => "vec4f(sin(a.x))".to_owned(),
                0x26 => "vec4f(pow(a.x, b.x))".to_owned(),
                0x38 => "vec4f(dot(tm(a, b).xy, vec2f(1.0)))".to_owned(),
                0x39 => "(a / sqrt(dot(a.xyz, a.xyz))).xyzz".to_owned(),
                0x3a => "select(a / b.x, vec4f(0.0), a == vec4f(0.0))".to_owned(),
                0x3b => "select(a / sqrt(abs(b.x)), vec4f(0.0), a == vec4f(0.0))".to_owned(),
                0x3c => "vec4f(1.0, a.y, select(0.0, exp2(a.w), a.y > 0.0), 1.0)".to_owned(),
                _ => "a".to_owned(),
            };
            let _ = writeln!(self.body, "{pad}{{");
            let _ = writeln!(self.body, "{pad}    let a = {a};\n{pad}    let b = {b};\n{pad}    let c = {c};");
            let scale = ["", " * 2.0", " * 4.0", " * 8.0", "", " * 0.5", " * 0.25", " * 0.125"][step.scale as usize];
            let scaled = if scale.is_empty() { value } else { format!("({value}){scale}") };
            let bounded = if step.saturate { format!("clamp({scaled}, vec4f(0.0), vec4f(1.0))") } else { scaled };
            let _ = writeln!(self.body, "{pad}    let v = {bounded};");
            // What allows each part is read before any of the parts is written.
            if step.when != 7 {
                for (n, allowed) in allowed.iter().enumerate() {
                    if step.mask[n] {
                        let _ = writeln!(self.body, "{pad}    let ok{n} = {allowed};");
                    }
                }
            }
            for n in 0..4 {
                if !step.mask[n] {
                    continue;
                }
                let part = PARTS[n];
                let mut sets = String::new();
                if !step.nowhere {
                    if step.to_half {
                        self.halves |= 1 << step.to;
                        let _ = write!(sets, "h{}.{part} = v.{part}; ", step.to);
                    } else {
                        self.whole |= 1 << step.to;
                        let _ = write!(sets, "r{}.{part} = v.{part}; ", step.to);
                    }
                }
                if step.sets {
                    let _ = write!(sets, "c{}.{part} = v.{part}; ", step.sets_of);
                }
                if sets.is_empty() {
                    continue;
                }
                if step.when == 7 {
                    let _ = writeln!(self.body, "{pad}    {sets}");
                } else {
                    let _ = writeln!(self.body, "{pad}    if ok{n} {{ {sets}}}");
                }
            }
            let _ = writeln!(self.body, "{pad}}}");
        }
        Ok(())
    }
}

/// Makes SPIR-V of a shader's text.
pub(super) fn compile(source: &str) -> Result<Vec<u32>, String> {
    use naga::proc::{BoundsCheckPolicies, BoundsCheckPolicy};
    use naga::valid::{Capabilities, ValidationFlags, Validator};

    let module = naga::front::wgsl::parse_str(source).map_err(|why| why.emit_to_string(source))?;
    let info = Validator::new(ValidationFlags::all(), Capabilities::empty()).validate(&module).map_err(|why| why.emit_to_string(source))?;
    // Every index is one the writer made or masks.
    let unchecked = BoundsCheckPolicy::Unchecked;
    let options = naga::back::spv::Options {
        lang_version: (1, 3),
        flags: naga::back::spv::WriterFlags::empty(),
        bounds_check_policies: BoundsCheckPolicies { index: unchecked, buffer: unchecked, image_load: unchecked, binding_array: unchecked },
        ..Default::default()
    };
    naga::back::spv::write_vec(&module, &info, &options, None).map_err(|why| why.to_string())
}
