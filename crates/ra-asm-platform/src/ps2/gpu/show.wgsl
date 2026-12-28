// The picture the two read circuits make of the finer copy, as `Registers::frame` makes it of the
// memory: the first mixed over the second.

struct Circuit {
    base: u32,
    stride: u32,
    format: u32,
    // Whether it is on.
    on: u32,
    // The first pixel in the buffer, the first on the screen, and how many there are.
    start: vec2<i32>,
    at: vec2<i32>,
    size: vec2<i32>,
    pad: vec2<i32>,
}

struct Screen {
    circuits: array<Circuit, 2>,
    corner: vec2<i32>,
    size: vec2<i32>,
    pmode: u32,
    background: u32,
    // The rows of parts the picture is lower than its field, which is half a line for every other.
    lower: i32,
    pad: u32,
}

@group(0) @binding(0) var<storage, read> finer: array<u32>;
@group(0) @binding(2) var<storage, read> screen: Screen;
@group(0) @binding(3) var<storage, read_write> picture: array<u32>;

// The colour a circuit has for a part of the screen, and whether it has one.
fn seen(n: u32, at: vec2<i32>, fine: u32) -> vec2<u32> {
    let circuit = screen.circuits[n];
    let gone = at - ((circuit.at - screen.corner) << vec2(fine));
    if circuit.on == 0u || any(gone < vec2(0)) || any(gone >= circuit.size << vec2(fine)) {
        return vec2(0u);
    }
    let there = vec2<u32>(gone + (circuit.start << vec2(fine)));
    let last = (1u << fine) - 1u;
    let place = place(circuit.format, circuit.base, circuit.stride, there.x >> fine, there.y >> fine);
    let word = finer[place.x << (2u * fine) | (there.y & last) << fine | there.x & last];
    return vec2(widened(word >> place.y & mask_of(circuit.format), places[circuit.format & 63u] >> 24u), 1u);
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let fine = (firstLeadingBit(arrayLength(&finer)) - 20u) / 2u;
    let size = vec2<u32>(screen.size) << vec2(fine);
    if any(id.xy >= size) {
        return;
    }
    let at = vec2(i32(id.x), max(i32(id.y) - screen.lower, 0));
    var out = screen.background;
    if (screen.pmode & 0x80u) == 0u {
        let under = seen(1u, at, fine);
        out = select(out, under.x, under.y != 0u);
    }
    let over = seen(0u, at, fine);
    if over.y != 0u {
        let is_fixed = (screen.pmode & 0x20u) != 0u;
        let fixed_alpha = screen.pmode >> 8u & 255u;
        var alpha = min(select((over.x >> 24u) * 2u, fixed_alpha, is_fixed), 255u);
        // Nothing under it: as it is.
        if screen.circuits[1].on == 0u && (screen.pmode & 0x80u) == 0u {
            alpha = 255u;
        }
        let shifts = vec3(0u, 8u, 16u);
        let mixed = ((vec3(over.x) >> shifts & vec3(255u)) * alpha + (vec3(out) >> shifts & vec3(255u)) * (255u - alpha)) / 255u;
        out = mixed.x | mixed.y << 8u | mixed.z << 16u;
    }
    picture[id.y * size.x + id.x] = (out & 0xffu) << 16u | out & 0xff00u | out >> 16u & 0xffu;
}
