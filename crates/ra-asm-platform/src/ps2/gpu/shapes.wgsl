// The graphics synthesizer's primitives over one pixel: `drawn` takes those of its tile in their
// order, each through the tests and the blend as the hardware's arithmetic has them.
//
// A pixel may be drawn finer than it is, as 2^`fine` parts across and down: the first of them is
// where the pixel itself is, so that it comes out as the pixel does. What the words of the textures
// are is the shader's that this goes before: `word_of`.

struct Tile {
    // The tile's first pixel, and its part of the list of primitives.
    x: u32,
    y: u32,
    first: u32,
    count: u32,
    // The buffers: the first byte, the width in pixels and the format of each.
    frame: u32,
    frame_format: u32,
    depth: u32,
    depth_format: u32,
    stride: u32,
    pad_a: u32,
    pad_b: u32,
    pad_c: u32,
}

struct Draw {
    // Each edge's value at the bounds' first pixel, less than nothing outside, and what a pixel
    // across and down adds.
    edge: vec3<i32>,
    state: u32,
    edge_x: vec3<i32>,
    kind: u32,
    edge_y: vec3<i32>,
    // Five bits for each edge: what is below its value, in sixteenths, and whether the pixels
    // exactly on it are another's.
    rest: u32,
    // The depth there and what a pixel adds (for a line, a step), of 64 bits, 28 below the point.
    z: vec2<u32>,
    z_x: vec2<u32>,
    z_y: vec2<u32>,
    // Where the other attributes are counted from, in sixteenths of a pixel.
    origin: vec2<i32>,
    // The texture's coordinates. Those that go straight are as the depth is: one and what it adds
    // across and down, then the other. In perspective each part is S, T or Q, of f32.
    texture: array<vec4<u32>, 3>,
    rgba: vec4<f32>,
    rgba_x: vec4<f32>,
    rgba_y: vec4<f32>,
    // Left, top, right, bottom.
    bounds: vec4<i32>,
    // The same before they are whole pixels, in sixteenths.
    extent: vec4<i32>,
    // A line's two ends.
    line: vec4<i32>,
    fog: vec4<f32>,
}

struct State {
    wrap_u: vec4<i32>,
    wrap_v: vec4<i32>,
    fog: vec4<i32>,
    flags: u32,
    test: u32,
    alpha: u32,
    fixed_alpha: i32,
    mask: u32,
    texture: u32,
    texture_stride: u32,
    texture_format: u32,
    function: u32,
    // The first of the texture's colours by index, or all ones.
    palette: u32,
    // What `TEXA` makes of a colour without alpha: the low value, the high one, and black's.
    alpha_low: u32,
    alpha_high: u32,
}

const BLEND: u32 = 1u;
const TEXTURED: u32 = 2u;
const SMOOTH: u32 = 4u;
const FOG: u32 = 8u;
const TEXTURE_ALPHA: u32 = 16u;
const CLAMP: u32 = 32u;
const SET_ALPHA: u32 = 64u;
const PABE: u32 = 128u;
const KEEP_DEPTH: u32 = 256u;
const CLEAR_BLACK: u32 = 512u;
// The primitive draws over its own texture, which it reads as it was.
const FROM_BEFORE: u32 = 1024u;
// The texture was drawn, so that there are finer texels of it.
const FINE: u32 = 2048u;

const TRIANGLE: u32 = 1u;
const LINE: u32 = 2u;
// Whether its texture is in perspective, beside the kind.
const PERSPECTIVE: u32 = 4u;

@group(0) @binding(2) var<storage, read> tiles: array<Tile>;
@group(0) @binding(3) var<storage, read> list: array<u32>;
@group(0) @binding(4) var<storage, read> draws: array<Draw>;
@group(0) @binding(5) var<storage, read> states: array<State>;
@group(0) @binding(6) var<storage, read> palettes: array<u32>;

// The parts of a pixel across and down, as a power of two.
var<private> fine: u32;

fn parts(colour: u32) -> vec4<i32> {
    return vec4<i32>(vec4(colour, colour >> 8u, colour >> 16u, colour >> 24u) & vec4(255u));
}

// The texel at `at` along one axis and its part, where `at` counts the 2^`by` parts of each.
fn wrapped(wrap: vec4<i32>, at: i32, by: u32) -> vec2<u32> {
    let texel = (at >> by & wrap.x) | wrap.y;
    let last = (1i << by) - 1;
    // Past an end is the end's last part.
    let part = select(select(at & last, 0, texel < wrap.z), last, texel > wrap.w);
    return vec2(u32(min(max(texel, wrap.z), wrap.w)), u32(part));
}

fn texel(state: u32, u: vec2<u32>, v: vec2<u32>) -> u32 {
    let format = states[state].texture_format;
    let flags = states[state].flags;
    let at = place(format, states[state].texture, states[state].texture_stride, u.x, v.x);
    let raw = word_of(flags, at.x, v.y << fine | u.y) >> at.y & mask_of(format);
    let palette = states[state].palette;
    if palette != 0xffffffffu {
        return palettes[palette + raw];
    }
    let bits = places[format & 63u] >> 24u;
    if bits == 32u {
        return raw;
    }
    let colour = widened(raw, bits);
    let rgb = colour & 0xffffffu;
    if bits == 16u && (colour >> 24u) != 0u {
        return rgb | states[state].alpha_high;
    }
    if (flags & CLEAR_BLACK) != 0u && rgb == 0u {
        return 0u;
    }
    return rgb | states[state].alpha_low;
}

fn floored(at: f32) -> i32 {
    return i32(floor(clamp(at, -2147483000.0, 2147483000.0)));
}

// Numbers of 64 bits, the lower half first.
fn sum(a: vec2<u32>, b: vec2<u32>) -> vec2<u32> {
    let low = a.x + b.x;
    return vec2(low, a.y + b.y + u32(low < a.x));
}

// `a` times a whole number below 2^16.
fn times(a: vec2<u32>, n: u32) -> vec2<u32> {
    let low = (a.x & 0xffffu) * n;
    let high = (a.x >> 16u) * n + (low >> 16u);
    return vec2(high << 16u | low & 0xffffu, a.y * n + (high >> 16u));
}

// The same for a whole number that may be less than nothing.
fn steps(a: vec2<u32>, n: i32) -> vec2<u32> {
    if n < 0 {
        return times(sum(~a, vec2(1u, 0u)), u32(-n));
    }
    return times(a, u32(n));
}

// What the part `part` of a pixel is from the pixel, where a whole one adds `x` and `y`.
fn within(x: vec2<u32>, y: vec2<u32>, part: vec2<i32>) -> vec2<u32> {
    if fine == 0u {
        return vec2(0u);
    }
    let all = sum(times(x, u32(part.x)), times(y, u32(part.y)));
    return vec2(all.x >> fine | all.y << (32u - fine), u32(i32(all.y) >> fine));
}

// The whole part of a depth, held to what 32 bits have.
fn whole(z: vec2<u32>) -> u32 {
    if (z.y >> 31u) != 0u {
        return 0u;
    }
    return select(z.y << 4u | z.x >> 28u, 0xffffffffu, (z.y >> 28u) != 0u);
}

fn sixteenths(at: vec2<u32>) -> i32 {
    return i32(at.y << 8u | at.x >> 24u);
}

// One of the texture's coordinates where it goes straight, in sixteenths of the 2^`by` parts of a
// texel. With `stay` a texel that is read as it is, and not from half its size, has its parts under
// the pixel's own, wherever in the texel the pixel points.
fn straight(first: vec2<u32>, x: vec2<u32>, y: vec2<u32>, gone: vec2<i32>, part: vec2<i32>, by: u32, stay: bool) -> i32 {
    let here = sum(first, sum(steps(x, gone.x), steps(y, gone.y)));
    let more = within(x, y, part);
    if stay && max(abs(sixteenths(x)), abs(sixteenths(y))) >= 15 {
        let texel = i32(here.y << 4u | here.x >> 28u);
        return ((texel << by) + i32(more.y << (4u + by) | more.x >> (28u - by))) << 4u;
    }
    let at = sum(here, more);
    return i32(at.y << (8u + by) | at.x >> (24u - by));
}

// The texture's colour at `at`, in sixteenths of the 2^`by` parts of a texel.
fn sampled(state: u32, at: vec2<i32>, by: u32) -> vec4<i32> {
    let wrap_u = states[state].wrap_u;
    let wrap_v = states[state].wrap_v;
    if (states[state].flags & SMOOTH) == 0u {
        return parts(texel(state, wrapped(wrap_u, at.x >> 4u, by), wrapped(wrap_v, at.y >> 4u, by)));
    }
    // A texel's middle is where its colour is whole.
    let x = at.x - (8i << by);
    let y = at.y - (8i << by);
    let fu = x & 15;
    let fv = y & 15;
    let left = wrapped(wrap_u, x >> 4u, by);
    let right = wrapped(wrap_u, (x >> 4u) + 1, by);
    let top = wrapped(wrap_v, y >> 4u, by);
    let bottom = wrapped(wrap_v, (y >> 4u) + 1, by);
    let sum = parts(texel(state, left, top)) * ((16 - fu) * (16 - fv))
        + parts(texel(state, right, top)) * (fu * (16 - fv))
        + parts(texel(state, left, bottom)) * ((16 - fu) * fv)
        + parts(texel(state, right, bottom)) * (fu * fv);
    return sum >> vec4(8u);
}

fn shaded(state: u32, texel: vec4<i32>, rgba: vec4<i32>) -> vec4<i32> {
    let function = states[state].function;
    let has_alpha = (states[state].flags & TEXTURE_ALPHA) != 0u;
    let modulated = (texel * rgba) >> vec4(7u);
    var out: vec4<i32>;
    if function == 0u {
        out = vec4(modulated.xyz, select(rgba.w, modulated.w, has_alpha));
    } else if function == 1u {
        out = vec4(texel.xyz, select(rgba.w, texel.w, has_alpha));
    } else {
        let more = select(0, rgba.w, function == 2u);
        out = vec4(modulated.xyz + vec3(rgba.w), select(rgba.w, texel.w + more, has_alpha));
    }
    return min(out, vec4(255));
}

fn alpha_passes(test: u32, alpha: i32) -> bool {
    let reference = i32(test >> 4u & 255u);
    switch test >> 1u & 7u {
        case 0u: { return false; }
        case 1u: { return true; }
        case 2u: { return alpha < reference; }
        case 3u: { return alpha <= reference; }
        case 4u: { return alpha == reference; }
        case 5u: { return alpha >= reference; }
        case 6u: { return alpha > reference; }
        default: { return alpha != reference; }
    }
}

// One of the blend's three colours: the primitive's, the buffer's or none.
fn picked(which: u32, colour: vec3<i32>, behind: vec3<i32>) -> vec3<i32> {
    if which == 0u {
        return colour;
    }
    return select(vec3(0), behind, which == 1u);
}

// How far along a line its pixel is, in steps, or less than nothing for one not on it.
fn along_line(line: vec4<i32>, at: vec2<i32>) -> i32 {
    let d = line.zw - line.xy;
    let size = abs(d);
    let steps = max(size.x, size.y);
    let gone = at - line.xy;
    if steps == 0 {
        return select(-1, 0, all(gone == vec2(0)));
    }
    let step = select(gone.y * sign(d.y), gone.x * sign(d.x), size.x == steps);
    if step < 0 || step > steps {
        return -1;
    }
    let on = (d * step * 2 + sign(d) * steps) / vec2(steps * 2);
    return select(-1, step, all(on == gone));
}

// Whether the part of the pixel `gone` from the bounds' first is on the inner side of every edge.
fn inside(draw: u32, gone: vec2<i32>, part: vec2<i32>) -> bool {
    var at = draws[draw].edge + draws[draw].edge_x * gone.x + draws[draw].edge_y * gone.y;
    if fine != 0u {
        let rest = vec3<i32>(vec3(draws[draw].rest) >> vec3(0u, 5u, 10u) & vec3(15u));
        let others = vec3<i32>(vec3(draws[draw].rest) >> vec3(4u, 9u, 14u) & vec3(1u));
        // The value was made less by one where that says a pixel on the edge is another's.
        at += others * vec3<i32>(rest == vec3(0));
        // No part of a pixel adds as much as is left.
        at = clamp(at, vec3(-(1i << 24u)), vec3(1i << 24u)) << vec3(fine);
        at += draws[draw].edge_x * part.x + draws[draw].edge_y * part.y + ((rest << vec3(fine)) - others >> vec3(4u));
    }
    return (at.x | at.y | at.z) >= 0;
}

// What is in the two buffers at the part `part` of the pixel `at` once the tile's primitives are
// over what `was` there.
fn drawn(tile: Tile, at: vec2<i32>, part: vec2<i32>, was: vec2<u32>) -> vec2<u32> {
    let frame_bits = places[tile.frame_format & 63u] >> 24u;
    let frame_mask = mask_of(tile.frame_format);
    let depth_mask = mask_of(tile.depth_format);
    let share = 1.0 / f32(1u << fine);
    let sixteenth = ((at << vec2(fine)) + part) << vec2(4u);
    var frame = was.x;
    var depth = was.y;

    for (var n = 0u; n < tile.count; n++) {
        let draw = list[tile.first + n];
        let extent = draws[draw].extent << vec4(fine);
        if any(sixteenth < extent.xy) || any(sixteenth >= extent.zw) {
            continue;
        }
        let perspective = (draws[draw].kind & PERSPECTIVE) != 0u;
        let kind = draws[draw].kind & 3u;
        // How far the pixel is from where the attributes are counted.
        var a: f32;
        var d: f32;
        var gone = at - draws[draw].bounds.xy;
        var past = part;
        if kind == LINE {
            let line = draws[draw].line;
            let step = along_line(line, at);
            if step < 0 {
                continue;
            }
            let size = abs(line.zw - line.xy);
            a = f32(step) / f32(max(max(size.x, size.y), 1));
            d = 0.0;
            gone = vec2(step, 0);
            past = vec2(0);
        } else {
            if kind == TRIANGLE && !inside(draw, gone, part) {
                continue;
            }
            let origin = draws[draw].origin;
            a = f32(at.x * 16 - origin.x) * 0.0625 + f32(part.x) * share;
            d = f32(at.y * 16 - origin.y) * 0.0625 + f32(part.y) * share;
        }

        let state = draws[draw].state;
        let flags = states[state].flags;
        let test = states[state].test;
        let tests_depth = (test & 0x10000u) != 0u;
        var z = 0u;
        if tests_depth {
            let more = sum(steps(draws[draw].z_x, gone.x), steps(draws[draw].z_y, gone.y));
            let there = sum(more, within(draws[draw].z_x, draws[draw].z_y, past));
            z = whole(sum(draws[draw].z, there)) & depth_mask;
            let how = test >> 17u & 3u;
            if how == 0u || (how == 2u && z < depth) || (how == 3u && z <= depth) {
                continue;
            }
        }
        let rgba = vec4<i32>(draws[draw].rgba + a * draws[draw].rgba_x + d * draws[draw].rgba_y);
        var colour = rgba;
        if (flags & TEXTURED) != 0u {
            let first = draws[draw].texture[0];
            let second = draws[draw].texture[1];
            let third = draws[draw].texture[2];
            let by = select(0u, fine, (flags & FINE) != 0u);
            var texel: vec2<i32>;
            if perspective {
                let s = bitcast<vec4<f32>>(first);
                let t = bitcast<vec4<f32>>(second);
                let q = bitcast<vec4<f32>>(third);
                let share = f32(16u << by) / (q.x + a * q.y + d * q.z);
                texel = vec2(floored((s.x + a * s.y + d * s.z) * share), floored((t.x + a * t.y + d * t.z) * share));
            } else {
                let stay = by != 0u && (flags & SMOOTH) == 0u;
                texel = vec2(
                    straight(first.xy, first.zw, second.xy, gone, past, by, stay),
                    straight(second.zw, third.xy, third.zw, gone, past, by, stay),
                );
            }
            colour = shaded(state, sampled(state, texel, by), rgba);
        }
        if (flags & FOG) != 0u {
            let fogs = draws[draw].fog;
            let fog = i32(fogs.x + a * fogs.y + d * fogs.z);
            colour = vec4((colour.xyz * fog + states[state].fog.xyz * (256 - fog)) >> vec3(8u), colour.w);
        }

        var write_colour = true;
        var write_depth = tests_depth && (flags & KEEP_DEPTH) == 0u;
        var keep = states[state].mask;
        if (test & 1u) != 0u && !alpha_passes(test, colour.w) {
            let instead = test >> 12u & 3u;
            if instead == 0u {
                continue;
            }
            write_colour = instead != 2u;
            write_depth = write_depth && instead == 2u;
            if instead == 3u {
                keep |= 0xff000000u;
            }
        }
        let behind_raw = widened(frame, frame_bits);
        if (test & 0x4000u) != 0u && ((behind_raw >> 31u) != 0u) != ((test & 0x8000u) != 0u) {
            continue;
        }
        if write_depth {
            depth = z;
        }
        if !write_colour {
            continue;
        }
        if (flags & BLEND) != 0u && ((flags & PABE) == 0u || (colour.w & 0x80) != 0) {
            // (A - B) * C / 128 + D, each of the primitive's, the buffer's or none.
            let behind = parts(behind_raw);
            let alpha = states[state].alpha;
            let which = alpha >> 4u & 3u;
            var factor = states[state].fixed_alpha;
            if which == 0u {
                factor = colour.w;
            } else if which == 1u {
                factor = behind.w;
            }
            let one = picked(alpha & 3u, colour.xyz, behind.xyz);
            let two = picked(alpha >> 2u & 3u, colour.xyz, behind.xyz);
            let base = picked(alpha >> 6u & 3u, colour.xyz, behind.xyz);
            let mixed = (((one - two) * factor) >> vec3(7u)) + base;
            colour = vec4(select(mixed & vec3(255), clamp(mixed, vec3(0), vec3(255)), (flags & CLAMP) != 0u), colour.w);
        }
        let c = vec4<u32>(clamp(colour, vec4(0), vec4(255)));
        var out = c.x | c.y << 8u | c.z << 16u | c.w << 24u;
        if (flags & SET_ALPHA) != 0u {
            out |= 0x80000000u;
        }
        if frame_bits == 16u {
            out = narrowed(out);
            keep = narrowed(keep);
        }
        frame = (frame & keep | out & ~keep) & frame_mask;
    }
    return vec2(frame, depth);
}
