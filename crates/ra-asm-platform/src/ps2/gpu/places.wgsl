// Where pixels are in the graphics synthesizer's memory, and what their bits say.

// For each of the 64 formats a word (the table's first entry, the page's size as powers of two,
// the pixel's bits), then the tables: a pixel's byte in its page, doubled, and its half.
@group(0) @binding(1) var<storage, read> places: array<u32>;

const WORDS: u32 = 0xfffffu;

// The place of a pixel: its word, and the bit it starts at.
fn place(format: u32, base: u32, stride: u32, x: u32, y: u32) -> vec2<u32> {
    let info = places[format & 63u];
    let across = info >> 16u & 15u;
    let down = info >> 20u & 15u;
    let pages = max(stride >> 6u >> u32(across == 7u), 1u);
    let page = (y >> down) * pages + (x >> across);
    let within = (y & ((1u << down) - 1u)) << across | x & ((1u << across) - 1u);
    let at = places[64u + (info & 0xffffu) + within];
    let byte = base + page * 8192u + (at >> 1u);
    return vec2(byte >> 2u & WORDS, (byte & 3u) * 8u + (at & 1u) * 4u);
}

fn mask_of(format: u32) -> u32 {
    return 0xffffffffu >> (32u - (places[format & 63u] >> 24u));
}

fn widened(raw: u32, bits: u32) -> u32 {
    if bits == 16u {
        return (raw & 0x1fu) << 3u | (raw & 0x3e0u) << 6u | (raw & 0x7c00u) << 9u | (raw & 0x8000u) << 16u;
    }
    if bits == 24u {
        return raw | 0x80000000u;
    }
    return raw;
}

fn narrowed(value: u32) -> u32 {
    return value >> 3u & 0x1fu | value >> 6u & 0x3e0u | value >> 9u & 0x7c00u | value >> 16u & 0x8000u;
}
