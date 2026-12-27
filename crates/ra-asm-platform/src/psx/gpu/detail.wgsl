// The PlayStation's shapes once more, into a copy of its video memory with `scale` pixels for each
// one across and down: what a person is shown. A triangle's edges, colours and texels are worked
// out anew for each of them; everything else is the console's own pixels, larger.
//
// Pixels are counted three ways here: `fine` in the large copy, `at` in the video memory, and
// `part`, which of the fine ones in that pixel it is.

@group(0) @binding(6) var<storage, read_write> detail: array<u32>;

var<workgroup> made: array<u32, 64>;

fn detailed(x: u32, y: u32, part: vec2<u32>, scale: u32) -> u32 {
    let fine = vec2((x & 1023u) * scale + part.x, (y & 511u) * scale + part.y);
    return detail[fine.y * 512u * scale + (fine.x >> 1u)] >> ((fine.x & 1u) * 16u) & 0xffffu;
}

fn corner(word: u32) -> vec2<i32> {
    return vec2(bitcast<i32>(word << 16u) >> 16u, bitcast<i32>(word) >> 16u);
}

fn bytes(word: u32) -> vec3<f32> {
    return vec3<f32>(vec3(word, word >> 8u, word >> 16u) & vec3(255u));
}

// Whether the edge has what lies on it: a left one, or a level one at the top.
fn short_of(edge: vec2<i32>) -> i32 {
    return select(1, 0, edge.y < 0 || (edge.y == 0 && edge.x > 0));
}

@compute @workgroup_size(8, 8)
fn main(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_id) local: vec3<u32>) {
    // The copy is so many times the video memory's 262144 words.
    let scale = u32(sqrt(f32(arrayLength(&detail) / 262144u)) + 0.5);
    let tile = tiles[group.x];
    let fine = vec2(tile.x, tile.y) * scale + vec2(group.y % scale, group.y / scale) * 8u + local.xy;
    let part = fine % vec2(scale);
    let place = fine / vec2(scale);
    let at = vec2<i32>(place);
    var pixel = detailed(place.x, place.y, part, scale);
    for (var next = tile.first; next < tile.first + tile.count; next++) {
        let n = list[next];
        let bounds = shapes[n].bounds;
        if any(at < bounds.xy) || any(at >= bounds.zw) {
            continue;
        }
        let flags = shapes[n].flags;
        if (flags & CHECK_MASK) != 0u && (pixel & 0x8000u) != 0u {
            continue;
        }
        let first = shapes[n].rows;
        var rgb: vec3<i32>;
        // The texel, and which of the fine ones in it.
        var uv: vec2<u32>;
        var within = part;
        let set_mask = select(0u, 0x8000u, (flags & SET_MASK) != 0u);
        if (flags & TRIANGLE) != 0u {
            let times = i32(scale);
            let a = corner(rows[first - 9u]) * times;
            let b = corner(rows[first - 6u]) * times;
            let c = corner(rows[first - 3u]) * times;
            let whole = (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x);
            // Wound the one way, each weight is of the corner its edge is across from.
            let turn = select(-1, 1, whole > 0);
            let edges = array(turn * (c - b), turn * (a - c), turn * (b - a));
            let p = vec2<i32>(fine);
            let weights = vec3(
                edges[0].x * (p.y - b.y) - edges[0].y * (p.x - b.x),
                edges[1].x * (p.y - c.y) - edges[1].y * (p.x - c.x),
                edges[2].x * (p.y - a.y) - edges[2].y * (p.x - a.x),
            );
            if any(weights < vec3(short_of(edges[0]), short_of(edges[1]), short_of(edges[2]))) {
                continue;
            }
            let area = f32(abs(whole));
            let share = vec3<f32>(weights) / area;
            let colours = mat3x3(bytes(rows[first - 8u]), bytes(rows[first - 5u]), bytes(rows[first - 2u]));
            rgb = vec3<i32>(clamp(colours * share + vec3(0.5), vec3(0.0), vec3(255.0)));
            if (flags & TEXTURED) != 0u {
                // The fine pixels of one lie about where the console looks at it, so that a texel
                // drawn as large as a pixel has all of them; past the corners' texels is another
                // picture.
                let texels = mat3x3(bytes(rows[first - 7u]), bytes(rows[first - 4u]), bytes(rows[first - 1u]));
                let back = 0.5 - 0.5 * f32(scale);
                let slopes = vec3(f32(edges[0].x - edges[0].y), f32(edges[1].x - edges[1].y), f32(edges[2].x - edges[2].y));
                let seen = (texels * (share + slopes * back / area)).xy + vec2(0.5);
                let low = min(min(texels[0], texels[1]), texels[2]).xy;
                let high = max(max(texels[0], texels[1]), texels[2]).xy;
                let kept = clamp(seen, low, high + vec2(0.999));
                uv = vec2<u32>(kept);
                within = min(vec2<u32>(fract(kept) * f32(scale)), vec2(scale - 1u));
            }
        } else {
            if first != WHOLE {
                let row = rows[first + u32(at.y - bounds.y)];
                if place.x < (row & 0xffffu) || place.x >= row >> 16u {
                    continue;
                }
            }
            let off = vec2<u32>(at - shapes[n].origin);
            let value = shapes[n].value;
            if (flags & LOAD) != 0u {
                pixel = given(shapes[n].data + (off.y & 511u) * value.x + (off.x & 1023u)) | set_mask;
                continue;
            }
            if (flags & COPY) != 0u {
                pixel = detailed(value.x + (off.x & 1023u), value.y + (off.y & 511u), part, scale) | set_mask;
                continue;
            }
            let here = (value + shapes[n].value_x * off.x + shapes[n].value_y * off.y) >> vec4(24u);
            rgb = vec3<i32>(here.xyz);
            uv = vec2(here.w, (shapes[n].v.x + shapes[n].v.y * off.x + shapes[n].v.z * off.y) >> 24u);
            // A flipped rectangle goes through each texel backwards as well.
            let back = vec2(shapes[n].value_x.w, shapes[n].v.z) >= vec2(0x80000000u);
            within = select(part, vec2(scale - 1u) - part, back);
        }
        var taken = 0u;
        if (flags & TEXTURED) != 0u {
            let keep = shapes[n].keep;
            let fixed = shapes[n].fixed;
            let u = uv.x & (keep & 255u) | (fixed & 255u);
            let v = uv.y & (keep >> 8u) | fixed >> 8u;
            if (flags >> 10u & 3u) >= 2u {
                // What was drawn there has the detail too.
                taken = detailed(shapes[n].page.x + u, shapes[n].page.y + v, within, scale);
            } else {
                taken = indexed(n, u, v);
            }
            if taken == 0u {
                continue;
            }
        }
        pixel = mixed(flags, pixel, rgb, taken, fine) | set_mask;
    }
    let own = local.y * 8u + local.x;
    made[own] = pixel;
    workgroupBarrier();
    if (local.x & 1u) == 0u {
        detail[fine.y * 512u * scale + (fine.x >> 1u)] = made[own] | made[own + 1u] << 16u;
    }
}
