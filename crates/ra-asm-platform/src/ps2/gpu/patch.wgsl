// Stores what the console wrote to pages of the memory whose other bits are the drawing's: for
// each page its number, then its words, then the bits of each that are the console's.

@group(0) @binding(0) var<storage, read_write> memory: array<atomic<u32>>;
@group(0) @binding(1) var<storage, read> patches: array<u32>;

const PATCH: u32 = 4097u;

@compute @workgroup_size(256)
fn main(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) local: u32) {
    // A page is eight groups.
    let patch_at = (group.x >> 3u) * PATCH;
    let word = (group.x & 7u) * 256u + local;
    let mask = patches[patch_at + 2049u + word];
    if mask != 0u {
        let at = patches[patch_at] * 2048u + word;
        atomicStore(&memory[at], atomicLoad(&memory[at]) & ~mask | patches[patch_at + 1u + word] & mask);
    }
}
