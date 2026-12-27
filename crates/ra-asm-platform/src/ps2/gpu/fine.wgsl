// The same primitives drawn finer, into a copy of the memory in which each word is there once for
// every part of a pixel: the parts of a word's pixels, a row after a row, then the next word's. A
// workgroup is eight by eight parts, its second number says which of the tile's.

@group(0) @binding(0) var<storage, read_write> finer: array<atomic<u32>>;
@group(0) @binding(7) var<storage, read> before: array<u32>;
// The memory itself, for the textures nobody drew.
@group(0) @binding(8) var<storage, read> memory: array<u32>;

fn word_of(flags: u32, at: u32, part: u32) -> u32 {
    if (flags & FINE) == 0u {
        return memory[at];
    }
    let there = at << (2u * fine) | part;
    if (flags & FROM_BEFORE) != 0u {
        return before[there];
    }
    return atomicLoad(&finer[there]);
}

@compute @workgroup_size(8, 8)
fn main(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_id) local: vec3<u32>) {
    fine = (firstLeadingBit(arrayLength(&finer)) - 20u) / 2u;
    let last = (1u << fine) - 1u;
    let tile = tiles[group.x];
    let at = local.xy + 8u * vec2(group.y & last, group.y >> fine);
    let x = tile.x + (at.x >> fine);
    let y = tile.y + (at.y >> fine);
    if x >= tile.stride {
        return;
    }
    let part = at & vec2(last);
    let number = part.y << fine | part.x;
    let frame_place = place(tile.frame_format, tile.frame, tile.stride, x, y);
    let depth_place = place(tile.depth_format, tile.depth, tile.stride, x, y);
    let frame_at = frame_place.x << (2u * fine) | number;
    let depth_at = depth_place.x << (2u * fine) | number;
    let was = vec2(
        atomicLoad(&finer[frame_at]) >> frame_place.y & mask_of(tile.frame_format),
        atomicLoad(&finer[depth_at]) >> depth_place.y & mask_of(tile.depth_format),
    );
    let now = drawn(tile, vec2<i32>(vec2(x, y)), vec2<i32>(part), was);
    if now.x != was.x {
        atomicXor(&finer[frame_at], (now.x ^ was.x) << frame_place.y);
    }
    if now.y != was.y {
        atomicXor(&finer[depth_at], (now.y ^ was.y) << depth_place.y);
    }
}
