// The graphics synthesizer's pixels, drawn into its own memory. A workgroup is a tile of the frame
// buffer and an invocation one of its pixels: what is in the buffers is read once, has the tile's
// primitives drawn over it, and is stored once.

@group(0) @binding(0) var<storage, read_write> memory: array<atomic<u32>>;
@group(0) @binding(7) var<storage, read> before: array<u32>;

fn word_of(flags: u32, at: u32, part: u32) -> u32 {
    if (flags & FROM_BEFORE) != 0u {
        return before[at];
    }
    return atomicLoad(&memory[at]);
}

@compute @workgroup_size(8, 8)
fn main(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_id) local: vec3<u32>) {
    fine = 0u;
    let tile = tiles[group.x];
    let x = tile.x + local.x;
    let y = tile.y + local.y;
    // What is past the buffer's width is another row's.
    if x >= tile.stride {
        return;
    }
    let frame_place = place(tile.frame_format, tile.frame, tile.stride, x, y);
    let depth_place = place(tile.depth_format, tile.depth, tile.stride, x, y);
    let was = vec2(
        atomicLoad(&memory[frame_place.x]) >> frame_place.y & mask_of(tile.frame_format),
        atomicLoad(&memory[depth_place.x]) >> depth_place.y & mask_of(tile.depth_format),
    );
    let now = drawn(tile, vec2<i32>(vec2(x, y)), vec2(0), was);
    // The words may hold other pixels, or another buffer's bits, that others store meanwhile.
    if now.x != was.x {
        atomicXor(&memory[frame_place.x], (now.x ^ was.x) << frame_place.y);
    }
    if now.y != was.y {
        atomicXor(&memory[depth_place.x], (now.y ^ was.y) << depth_place.y);
    }
}
