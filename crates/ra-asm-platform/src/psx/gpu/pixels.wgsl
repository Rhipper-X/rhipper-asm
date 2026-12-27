// The PlayStation's pixels, drawn into its video memory. A workgroup is a tile of the memory and
// an invocation one of its pixels, which takes the shapes over the tile in their order: what the
// memory holds is read once, goes through every shape's texel, dither, blend and mask as the
// console's arithmetic has them, and is stored once.

struct Tile {
    x: u32,
    y: u32,
    // Its part of the list of shapes.
    first: u32,
    count: u32,
}

struct Shape {
    // Left, top, right, bottom.
    bounds: vec4<i32>,
    // Where the values below are counted from.
    origin: vec2<i32>,
    // The first of its rows, or all ones for one that has every pixel of its bounds.
    rows: u32,
    flags: u32,
    // Red, green, blue and U in 8.24 fixed point, and what a pixel across and down adds. For a
    // copy the first two are where it comes from, for a load the first is the pixels in a row.
    value: vec4<u32>,
    value_x: vec4<u32>,
    value_y: vec4<u32>,
    // V likewise; then the first of the palette's words or the load's pixels.
    v: vec3<u32>,
    data: u32,
    // The texture's page, and the bits of the coordinates its window keeps and sets.
    page: vec2<u32>,
    keep: u32,
    fixed: u32,
}

const TEXTURED: u32 = 1u;
const RAW: u32 = 2u;
const SEMI: u32 = 4u;
const DITHER: u32 = 8u;
const SET_MASK: u32 = 16u;
const CHECK_MASK: u32 = 32u;
const LOAD: u32 = 64u;
const COPY: u32 = 128u;

@group(0) @binding(0) var<storage, read_write> memory: array<u32>;
@group(0) @binding(1) var<storage, read> tiles: array<Tile>;
@group(0) @binding(2) var<storage, read> list: array<u32>;
@group(0) @binding(3) var<storage, read> shapes: array<Shape>;
// The first pixel of each row, and in the high half the one after its last.
@group(0) @binding(4) var<storage, read> rows: array<u32>;
@group(0) @binding(5) var<storage, read> data: array<u32>;

var<workgroup> made: array<u32, 64>;

fn held(x: u32, y: u32) -> u32 {
    return memory[(y & 511u) * 512u + ((x & 1023u) >> 1u)] >> ((x & 1u) * 16u) & 0xffffu;
}

fn given(at: u32) -> u32 {
    return data[at >> 1u] >> ((at & 1u) * 16u) & 0xffffu;
}

// -4 0 -3 1 / 2 -2 3 -1 / -3 1 -4 0 / 3 -1 2 -2, four more each and four bits apart.
fn dither(x: u32, y: u32) -> i32 {
    var row = 0x5140u;
    switch y & 3u {
        case 1u: { row = 0x3726u; }
        case 2u: { row = 0x4051u; }
        case 3u: { row = 0x2637u; }
        default: {}
    }
    return i32(row >> ((x & 3u) * 4u) & 15u) - 4;
}

fn five(pixel: u32) -> vec3<i32> {
    return vec3<i32>(vec3(pixel, pixel >> 5u, pixel >> 10u) & vec3(31u));
}

fn texel(n: u32, u: u32, v: u32) -> u32 {
    let page = shapes[n].page;
    let y = page.y + v;
    switch shapes[n].flags >> 10u & 3u {
        case 0u: { return given(shapes[n].data * 2u + (held(page.x + (u >> 2u), y) >> ((u & 3u) * 4u) & 15u)); }
        case 1u: { return given(shapes[n].data * 2u + (held(page.x + (u >> 1u), y) >> ((u & 1u) * 8u) & 255u)); }
        default: { return held(page.x + u, y); }
    }
}

@compute @workgroup_size(8, 8)
fn main(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_id) local: vec3<u32>) {
    let tile = tiles[group.x];
    let place = vec2(tile.x + local.x, tile.y + local.y);
    let at = vec2<i32>(place);
    var pixel = held(place.x, place.y);
    for (var next = tile.first; next < tile.first + tile.count; next++) {
        let n = list[next];
        let bounds = shapes[n].bounds;
        if any(at < bounds.xy) || any(at >= bounds.zw) {
            continue;
        }
        if shapes[n].rows != 0xffffffffu {
            let row = rows[shapes[n].rows + u32(at.y - bounds.y)];
            if place.x < (row & 0xffffu) || place.x >= row >> 16u {
                continue;
            }
        }
        let flags = shapes[n].flags;
        if (flags & CHECK_MASK) != 0u && (pixel & 0x8000u) != 0u {
            continue;
        }
        let off = vec2<u32>(at - shapes[n].origin);
        let value = shapes[n].value;
        let set_mask = select(0u, 0x8000u, (flags & SET_MASK) != 0u);
        if (flags & LOAD) != 0u {
            pixel = given(shapes[n].data + (off.y & 511u) * value.x + (off.x & 1023u)) | set_mask;
            continue;
        }
        if (flags & COPY) != 0u {
            pixel = held(value.x + (off.x & 1023u), value.y + (off.y & 511u)) | set_mask;
            continue;
        }
        let here = (value + shapes[n].value_x * off.x + shapes[n].value_y * off.y) >> vec4(24u);
        let rgb = vec3<i32>(here.xyz);
        var added = 0;
        if (flags & DITHER) != 0u {
            added = dither(place.x, place.y);
        }
        var blend = (flags & SEMI) != 0u;
        var mask = 0u;
        var eight = rgb;
        if (flags & TEXTURED) != 0u {
            let v = (shapes[n].v.x + shapes[n].v.y * off.x + shapes[n].v.z * off.y) >> 24u;
            let keep = shapes[n].keep;
            let fixed = shapes[n].fixed;
            let taken = texel(n, here.w & (keep & 255u) | (fixed & 255u), v & (keep >> 8u) | fixed >> 8u);
            if taken == 0u {
                continue;
            }
            mask = taken & 0x8000u;
            blend = blend && mask != 0u;
            if (flags & RAW) != 0u {
                eight = five(taken) << vec3(3u);
            } else {
                eight = (five(taken) * rgb) >> vec3(4u);
            }
        }
        var colour = clamp(eight + vec3(added), vec3(0), vec3(255)) >> vec3(3u);
        if blend {
            let behind = five(pixel);
            switch flags >> 8u & 3u {
                case 0u: { colour = (behind + colour) >> vec3(1u); }
                case 1u: { colour = behind + colour; }
                case 2u: { colour = behind - colour; }
                default: { colour = behind + (colour >> vec3(2u)); }
            }
            colour = clamp(colour, vec3(0), vec3(31));
        }
        let out = vec3<u32>(colour);
        pixel = out.x | out.y << 5u | out.z << 10u | mask | set_mask;
    }
    // A word holds two pixels: the left one's invocation stores both.
    let own = local.y * 8u + local.x;
    made[own] = pixel;
    workgroupBarrier();
    if (local.x & 1u) == 0u {
        memory[place.y * 512u + (place.x >> 1u)] = made[own] | made[own + 1u] << 16u;
    }
}
