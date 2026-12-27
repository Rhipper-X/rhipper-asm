// Has pages of the finer copy as the memory has them: every part of a pixel is what the pixel is.

@group(0) @binding(0) var<storage, read_write> finer: array<u32>;
@group(0) @binding(1) var<storage, read> memory: array<u32>;
@group(0) @binding(2) var<storage, read> pages: array<u32>;

@compute @workgroup_size(256)
fn main(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) local: u32) {
    // A page is eight groups.
    let word = pages[group.x >> 3u] * 2048u + (group.x & 7u) * 256u + local;
    let parts = arrayLength(&finer) >> 20u;
    let value = memory[word];
    for (var at = word * parts; at < (word + 1u) * parts; at++) {
        finer[at] = value;
    }
}
