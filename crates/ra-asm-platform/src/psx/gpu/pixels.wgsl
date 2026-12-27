// The PlayStation's pixels, drawn into its video memory. A workgroup is a tile of the memory and
// an invocation one of its pixels, which takes the shapes over the tile in their order: what the
// memory holds is read once, goes through every shape's texel, dither, blend and mask as the
// console's arithmetic has them, and is stored once.

var<workgroup> made: array<u32, 64>;

fn texel(n: u32, u: u32, v: u32) -> u32 {
    if (shapes[n].flags >> 10u & 3u) >= 2u {
        return held(shapes[n].page.x + u, shapes[n].page.y + v);
    }
    return indexed(n, u, v);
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
        if shapes[n].rows != WHOLE {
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
        var taken = 0u;
        if (flags & TEXTURED) != 0u {
            let v = (shapes[n].v.x + shapes[n].v.y * off.x + shapes[n].v.z * off.y) >> 24u;
            let keep = shapes[n].keep;
            let fixed = shapes[n].fixed;
            taken = texel(n, here.w & (keep & 255u) | (fixed & 255u), v & (keep >> 8u) | fixed >> 8u);
            if taken == 0u {
                continue;
            }
        }
        pixel = mixed(flags, pixel, vec3<i32>(here.xyz), taken, place) | set_mask;
    }
    // A word holds two pixels: the left one's invocation stores both.
    let own = local.y * 8u + local.x;
    made[own] = pixel;
    workgroupBarrier();
    if (local.x & 1u) == 0u {
        memory[place.y * 512u + (place.x >> 1u)] = made[own] | made[own + 1u] << 16u;
    }
}
