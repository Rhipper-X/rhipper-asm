//! The shaders made of the chip's programs and the shapes its commands make, tried with no
//! graphics processor: a shader that is made is one the host's own compiler takes.

use super::ahead::{Made, ahead};
use super::draw::{self, Operand, Pass, Sampler, Step, Vertex};
use super::gpu::{Corners, Gpu, Points};
use super::memory::Memory;
use super::{place, shade};

/// An instruction of a pixel's program that reads register 0 three times as it is and writes
/// all of register 0, whatever the conditions are.
fn step(op: u32) -> Step {
    let from = Operand { swizzle: [0, 1, 2, 3], ..Operand::default() };
    Step { op, mask: [true; 4], when: 7, when_swizzle: [0, 1, 2, 3], from: [from; 3], ..Step::default() }
}

#[test]
fn every_instruction_of_a_pixels_program_makes_a_shader() {
    for op in 0x01..0x3f {
        let mut one = step(op);
        (one.from[0].kind, one.input) = (1, 4);
        (one.from[1].kind, one.from[1].constant) = (2, [0.5; 4]);
        let text = shade::pixel(&[one], false).expect("a program that goes straight through has a shader");
        if let Err(why) = shade::compile(&text) {
            panic!("instruction {op:#x}: {why}");
        }
    }
}

#[test]
fn a_pixels_program_that_chooses_makes_a_shader_of_both_parts() {
    let choose = Step { when: 4, otherwise: 2, after: 3, ..step(0x42) };
    let tested = Step { when: 1, sets: true, ..step(0x01) };
    let text = shade::pixel(&[choose, step(0x20), tested], true).expect("both parts are in the program");
    assert!(text.contains("} else {"), "{text}");
    shade::compile(&text).expect("the shader is taken");
    // One that would go back has no shader: the host draws with it.
    assert!(shade::pixel(&[Step { otherwise: 0, ..choose }, step(0x20)], true).is_err());
}

#[test]
fn a_pixels_shader_is_for_its_programs_shape_not_its_numbers() {
    let mut one = step(0x02);
    (one.from[1].kind, one.from[1].constant) = (2, [1.0; 4]);
    let mut other = one;
    other.from[1].constant = [2.0; 4];
    assert_eq!(shade::shape(&[one], false), shade::shape(&[other], false));
    assert_eq!(shade::pixel(&[one], false), shade::pixel(&[other], false));
    assert_eq!(shade::numbers(&[other]), vec![[2.0; 4]]);
    assert_ne!(shade::shape(&[one], false), shade::shape(&[one], true));
    assert_ne!(shade::shape(&[one], false), shade::shape(&[Step { op: 0x03, ..one }], false));
    // The texture an instruction reads is one the shader is given.
    assert_eq!(shade::textures(&[Step { texture: 3, ..step(0x17) }, one]), vec![3]);
}

/// An instruction of a vertex's program that reads `source` three times and writes all of
/// output 0 from its first result, always: a vertex's own number 0 as it is, or the number
/// read by name that `number` says.
fn placing(vector: u32, scalar: u32, target: Option<u32>, number: Option<u32>, last: bool) -> [u32; 4] {
    // The parts in their order, then what is read: a vertex's own number, or one by name.
    let source = 0x1b00 | if number.is_some() { 3 } else { 2 };
    let d0 = 1 << 30 | 0x3f << 15 | 7 << 10 | (target.unwrap_or(0) >> 9 & 1) << 23;
    let d1 = scalar << 27 | vector << 22 | number.unwrap_or(0) << 12 | source >> 9;
    // A jump says where to in the place of the third thing read.
    let (high, low) = target.map_or((source >> 11, (source & 0x7ff) << 21), |target| (target >> 3 & 0x3f, (target & 7) << 29));
    let d2 = (source & 0x1ff) << 23 | source << 6 | high;
    let d3 = low | 0xf << 17 | 0xf << 13 | 0x3f << 7 | u32::from(last);
    [d0, d1, d2, d3]
}

fn program(instructions: &[[u32; 4]]) -> Vec<u32> {
    instructions.iter().flatten().copied().collect()
}

#[test]
fn a_vertexs_program_that_goes_straight_through_makes_a_shader() {
    let plan = place::read(&program(&[placing(1, 0, None, None, false), placing(3, 0, None, Some(5), true)]), 0);
    assert_eq!((plan.inputs.clone(), plan.numbers), (vec![0], 6));
    let text = place::write(&plan);
    assert!(!text.contains("switch"), "{text}");
    shade::compile(&text).expect("the shader is taken");
}

#[test]
fn a_vertexs_sum_is_of_its_first_operand_and_its_third() {
    // A sum whose first two operands are the vertex's own number 0 and whose third is the
    // number read by name 5: the second is not part of it.
    let mut sum = placing(3, 0, None, None, true);
    let named = 0x1b03;
    sum[1] |= 5 << 12;
    sum[2] = sum[2] & !0x3f | named >> 11;
    sum[3] = sum[3] & 0x1f_ffff | (named & 0x7ff) << 21;
    let words = program(&[sum]);
    let mut numbers = vec![[0.0; 4]; 8];
    numbers[5] = [10.0, 20.0, 30.0, 40.0];
    let mut input = [[0.0, 0.0, 0.0, 1.0]; 16];
    input[0] = [1.0, 2.0, 3.0, 4.0];
    assert_eq!(draw::transform(&words, 0, &numbers, 0, &input)[0], [11.0, 22.0, 33.0, 44.0]);
    // The shader the graphics processor places vertices with says the same.
    let text = place::write(&place::read(&words, 0));
    assert!(text.contains("let v = a + c;"), "{text}");
    shade::compile(&text).expect("the shader is taken");
}

#[test]
fn a_vertexs_bytes_are_its_parts_in_the_order_they_lie_in() {
    // Four bytes to a vertex, each a part of one at most: red, green, blue, then alpha.
    let colour = draw::Array { at: 0, stride: 4, size: 4, form: 4 };
    let mut unknown = None;
    assert_eq!(colour.decode(&[255, 0, 51, 102], &mut unknown), [1.0, 0.0, 0.2, 0.4]);
    // Fewer than four leave the rest as a vertex has them with no array.
    let two = draw::Array { size: 2, ..colour };
    assert_eq!(two.decode(&[255, 51, 9, 9], &mut unknown), [1.0, 0.2, 0.0, 1.0]);
    assert_eq!(unknown, None);
}

#[test]
fn pixels_written_from_the_commands_are_one_row_and_no_wider() {
    // A row of three from 4 across and 2 down: the commands come in pairs, so a fourth word
    // follows that is no pixel.
    let (point, size) = (2 << 16 | 4, 1 << 16 | 3);
    assert_eq!(draw::written(point, size, 0), Some([4, 2]));
    assert_eq!(draw::written(point, size, 2), Some([6, 2]));
    assert_eq!(draw::written(point, size, 3), None);
    // A row of one has one pixel, whatever is sent after it.
    assert_eq!(draw::written(point, 1 << 16 | 1, 0), Some([4, 2]));
    assert_eq!(draw::written(point, 1 << 16 | 1, 1), None);
}

#[test]
fn a_vertexs_program_that_jumps_calls_and_returns_makes_a_shader_in_pieces() {
    // A jump over an instruction, a call of the last two, and the return from them.
    let words = program(&[
        placing(1, 0x08, Some(2), None, false),
        placing(1, 0, None, None, false),
        placing(1, 0x0a, Some(4), None, false),
        placing(1, 0, None, None, true),
        placing(2, 0, None, None, false),
        placing(1, 0x0c, None, None, true),
    ]);
    let plan = place::read(&words, 0);
    let text = place::write(&plan);
    for piece in ["case 0 {", "case 2 {", "case 3 {", "case 4 {", "stack[sp & 7] = 3"] {
        assert!(text.contains(piece), "{piece} is not in:\n{text}");
    }
    shade::compile(&text).expect("the shader is taken");
    // The same words started elsewhere are another shape, and the same again the same.
    assert_ne!(plan.shape, place::read(&words, 1).shape);
    assert_eq!(plan.shape, place::read(&words, 0).shape);
    // What cannot be reached is no part of the shape.
    let mut other = words.clone();
    other.extend(placing(9, 0, None, None, true));
    assert_eq!(plan.shape, place::read(&other, 0).shape);
}

#[test]
fn the_shader_for_placed_vertices_goes_with_any_pixels() {
    shade::compile(&shade::placed()).expect("the shader is taken");
    assert!(shade::placed().contains(&shade::between()));
    assert!(shade::pixel(&[step(0x01)], false).expect("a shader").contains(&shade::between()));
    assert!(place::write(&place::read(&program(&[placing(1, 0, None, None, true)]), 0)).contains(&shade::between()));
}

#[test]
fn a_shape_starts_anew_at_the_number_that_says_so() {
    const OVER: u32 = 0xffff;
    // A strip of three, then one of four: the triangles are of each strip alone.
    assert_eq!(draw::corners(6, &[7, 8, 9, OVER, 1, 2, 3, 4], Some(OVER)), Some(vec![0, 1, 2, 4, 5, 6, 5, 6, 7]));
    assert_eq!(draw::corners(6, &[7, 8, 9, OVER], None), Some(vec![0, 1, 2, 1, 2, 3]));
    assert_eq!(draw::corners(8, &[0, 1, 2, 3], None), Some(vec![0, 1, 2, 0, 2, 3]));
    assert_eq!(draw::corners(5, &[0, 1, 2, 3], None), Some(vec![0, 1, 2]));
    assert_eq!(draw::corners(7, &[4, 5, 6, 7], None), Some(vec![0, 1, 2, 0, 2, 3]));
    assert_eq!(draw::corners(99, &[0, 1, 2], None), None);
    // A shape of fewer vertices has the first corners of one of more, and as many as are counted.
    let most: Vec<u32> = (0..23).collect();
    for kind in 5..=10 {
        let all = draw::corners(kind, &most, None).expect("a kind that is known");
        for count in 0..most.len() {
            let fewer = draw::corners(kind, &most[..count], None).expect("a kind that is known");
            assert_eq!(draw::cornered(kind, count as u32), Some(fewer.len() as u32), "kind {kind}, {count} vertices");
            assert_eq!(fewer, all[..fewer.len()], "kind {kind}, {count} vertices");
        }
    }
    assert_eq!(draw::cornered(99, 3), None);
}

/// A program as a file of the console's has it: what it is, then about it, then its words.
fn file(kind: u32, about: [u8; 24], code: &[u32]) -> Vec<u8> {
    let size = (code.len() * 4) as u32;
    let mut bytes: Vec<u8> = [kind, 6, 56 + size, 0, 0, 32, size, 56].iter().flat_map(|word| word.to_be_bytes()).collect();
    bytes.extend(about);
    bytes.extend(code.iter().flat_map(|word| word.to_be_bytes()));
    bytes
}

#[test]
fn the_programs_in_a_file_are_made_into_shaders_ahead_of_a_run() {
    use std::io::Write as _;
    // A pixel's program that gives the colour it is given, as the chip is given it: the halves
    // of each word the other way.
    let colour = [0x01 << 24 | 0xf << 9 | 1, 1 | 1 << 11 | 2 << 13 | 3 << 15, 0, 0u32].map(|word| word.rotate_right(16));
    let mut from_halves = [0; 24];
    from_halves[19] = 1;
    let mut packed = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    packed.write_all(&file(0x1b5c, from_halves, &colour)).expect("bytes are packed");
    let mut bytes = vec![0x55; 100];
    bytes.extend(file(0x1b5c, [0; 24], &colour));
    bytes.extend([0x78, 0x01, 0xaa]);
    bytes.extend(file(0x1b5b, [0; 24], &placing(1, 0, None, None, true)));
    bytes.extend(packed.finish().expect("bytes are packed"));
    bytes.extend([0; 40]);
    let folder = std::env::temp_dir().join(format!("ras-shaders-ahead-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    assert_eq!(ahead(&bytes, &folder).expect("the folder is written"), Made { vertex: 1, pixel: 2, kept: 0, failed: 0 });
    assert_eq!(ahead(&bytes, &folder).expect("the folder is read"), Made { vertex: 0, pixel: 0, kept: 3, failed: 0 });
    // Each is under the name a run looks for it by.
    let (steps, _) = draw::steps_of(|from| colour.get(from as usize / 4).map(|word| word.rotate_left(16)));
    assert_eq!(steps.len(), 1);
    for half in [false, true] {
        assert!(folder.join(shade::name("p", shade::shape(&steps, half))).is_file());
    }
    let plan = place::read(&place::held(&file(0x1b5b, [0; 24], &placing(1, 0, None, None, true))[56..], 0).0, 0);
    assert!(folder.join(shade::name("v", plan.shape)).is_file());
    // A file with no program in it makes nothing, not even the folder.
    let none = folder.join("none");
    assert_eq!(ahead(&[0x78, 0xda, 1, 2, 3], &none).expect("nothing is written"), Made::default());
    assert!(!none.exists());
    let _ = std::fs::remove_dir_all(&folder);
}

/// Where the tests that draw keep a picture and a texture.
const PICTURE: u32 = 0x3000_0000;
const TEXTURE: u32 = 0x3000_8000;

/// What a rectangle's pixels need: a picture of sixteen by sixteen pixels of four bytes, and
/// the chip's scale and offset that put a place of one either way at its edges.
fn pass(steps: Vec<Step>) -> Pass {
    let used = steps.iter().filter(|step| step.from.iter().any(|operand| operand.kind == 1)).fold(0, |all, step| all | 1 << step.input);
    let shape = shade::shape(&steps, false);
    Pass {
        at: PICTURE,
        pitch: 64,
        more: Vec::new(),
        sloped: false,
        form: draw::BYTES,
        clip: [0, 0, 16, 16],
        offset: [8.0, 8.0, 0.5, 0.0],
        scale: [8.0, 8.0, 0.5, 0.0],
        steps: steps.into(),
        shape,
        used,
        half: false,
        samplers: [Sampler::default(); 16],
        blend: false,
        factors: [1, 1, 0, 0],
        equation: [0x8006; 2],
        constant: [0.0; 4],
        alpha: None,
        write: [true; 4],
    }
}

fn memory() -> Memory {
    let mut memory = Memory::new();
    memory.map(PICTURE, 0x1_0000);
    memory
}

/// The corners of a rectangle whose edges are between pixels, as two triangles.
const CORNERS: [u32; 6] = [0, 1, 2, 0, 2, 3];
const PLACES: [[f32; 2]; 4] = [[-0.75, -0.75], [0.75, -0.75], [0.75, 0.5], [-0.75, 0.5]];

/// Draws the rectangle with the host and with the graphics processor, and says where the two
/// pictures are not the same to within two parts of 255. Nothing is said where there is no
/// graphics processor to draw with.
fn differences(pass: &Pass, mut by_host: Memory, draw: impl FnOnce(&mut Gpu, &mut Memory) -> Result<(), String>, vertices: &[Vertex]) {
    let Ok(mut gpu) = Gpu::new(None) else {
        eprintln!("no graphics processor here: nothing is compared");
        return;
    };
    let mut by_gpu = memory();
    let mut texture = vec![0u8; 0x8000];
    assert!(by_host.read(TEXTURE, &mut texture) && by_gpu.write(TEXTURE, &texture));
    for three in CORNERS.chunks_exact(3) {
        draw::triangle(&mut by_host, pass, [0, 1, 2].map(|n| &vertices[three[n] as usize]));
    }
    draw(&mut gpu, &mut by_gpu).expect("the graphics processor draws");
    gpu.settle(&mut by_gpu, PICTURE, 64 * 16).expect("the picture is read back");
    let (mut host, mut there) = ([0u8; 64 * 16], [0u8; 64 * 16]);
    assert!(by_host.read(PICTURE, &mut host) && by_gpu.read(PICTURE, &mut there));
    assert!(host.iter().any(|byte| *byte != 0), "the host drew nothing");
    for (at, (host, there)) in host.iter().zip(&there).enumerate() {
        assert!(
            host.abs_diff(*there) <= 2,
            "byte {} of the pixel at {}, {}: {host} by the host, {there} there",
            at % 4,
            at / 4 % 16,
            at / 64
        );
    }
}

#[test]
fn the_graphics_processor_draws_placed_vertices_as_the_host_does() {
    // The colour a vertex gives, times a number of the program's own.
    let mut colour = step(0x02);
    (colour.from[0].kind, colour.input) = (1, 1);
    (colour.from[1].kind, colour.from[1].constant) = (2, [1.0, 0.5, 0.25, 1.0]);
    let pass = pass(vec![colour]);
    let vertices: Vec<Vertex> = PLACES
        .iter()
        .enumerate()
        .map(|(n, [x, y])| {
            let mut vertex = [[0.0, 0.0, 0.0, 1.0]; 16];
            // Further away at one side, so that what is between the corners is not a straight mix.
            let far = 1.0 + n as f32 / 2.0;
            vertex[0] = [x * far, y * far, 0.0, far];
            vertex[1] = [n as f32 / 3.0, 1.0 - n as f32 / 3.0, (n % 2) as f32, 1.0];
            vertex
        })
        .collect();
    differences(
        &pass,
        memory(),
        |gpu, memory| gpu.draw(memory, &pass, [16, 16], Points::Placed(&vertices), Corners::Named(&CORNERS), 1),
        &vertices,
    );
}

#[test]
fn the_graphics_processor_places_vertices_and_reads_textures_as_the_host_does() {
    // The vertex's program: the place as it is given, and the place times itself as the first
    // colour, which the host does with the same words.
    let mut squared = placing(2, 0, None, None, true);
    squared[3] |= 1 << 2;
    let words = program(&[placing(1, 0, None, None, false), squared]);
    let plan = place::read(&words, 0);
    let numbers = vec![[0.0; 4]; 4];
    // The pixel's: a texture read at the first colour's place, plus the colour.
    let mut read = step(0x17);
    (read.from[0].kind, read.input, read.texture, read.to) = (1, 1, 2, 1);
    let mut sum = step(0x03);
    (sum.from[0].index, sum.from[1].kind, sum.input) = (1, 1, 1);
    let mut pass = pass(vec![read, sum]);
    pass.samplers[2] = Sampler {
        at: TEXTURE,
        form: 0x85,
        rows: true,
        whole: false,
        width: 4,
        height: 4,
        pitch: 16,
        wrap: [1, 3],
        smooth: false,
        remap: 0xaae4,
    };
    let texels: Vec<u8> = (0..64u32).map(|n| (n * 37 % 128) as u8).collect();
    let (mut inputs, mut vertices) = (Vec::new(), Vec::new());
    for [x, y] in PLACES {
        let mut input = [[0.0, 0.0, 0.0, 1.0]; 16];
        input[0] = [x, y, 0.25, 1.0];
        inputs.extend(input[0].iter().flat_map(|part| part.to_le_bytes()));
        vertices.push(draw::transform(&words, 0, &numbers, 0, &input));
    }
    // Once with the corners named, and once as the four vertices of a shape of four corners,
    // which the graphics processor has the corners of itself.
    for corners in [Corners::Named(&CORNERS), Corners::Run(8, 4)] {
        let mut by_host = memory();
        assert!(by_host.write(TEXTURE, &texels));
        let points = Points::Given { plan: &plan, inputs: &inputs, numbers: &numbers, branches: 0 };
        differences(&pass, by_host, |gpu, memory| gpu.draw(memory, &pass, [16, 16], points, corners, 1), &vertices);
    }
}
