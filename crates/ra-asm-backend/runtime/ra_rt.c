/* The integer helpers the back end calls for what a processor does not do itself: division and
 * remainder, 64-bit shifts by a count in a register, and 32-bit ones for a processor with no
 * such shift. Every operation here is one the back end writes inline on every processor:
 * shifts by a constant, additions, comparisons. So the file compiles for any of them and calls
 * nothing.
 *
 * `ra_rt.ll` is this file through stock clang, with the two `target` lines taken out so that
 * the module takes the layout of the processor it is compiled for (the only memory it reads and
 * writes is whole variables of its own frames):
 *
 *   clang --target=mipsel-unknown-elf -O2 -ffreestanding -fno-builtin -S -emit-llvm ra_rt.c
 */

typedef unsigned int u32;
typedef int i32;
typedef unsigned long long u64;
typedef long long i64;

/* Shifts: one constant shift for each bit of the count. The optimizer would join the steps into
 * a shift by a register, which is the very thing these stand in for, so it is kept off them. */
#define PLAIN __attribute__((optnone, noinline))

PLAIN u32 __ra_shl32(u32 x, u32 n) {
    if (n & 16) x <<= 16;
    if (n & 8) x <<= 8;
    if (n & 4) x <<= 4;
    if (n & 2) x <<= 2;
    if (n & 1) x <<= 1;
    return x;
}

PLAIN u32 __ra_lshr32(u32 x, u32 n) {
    if (n & 16) x >>= 16;
    if (n & 8) x >>= 8;
    if (n & 4) x >>= 4;
    if (n & 2) x >>= 2;
    if (n & 1) x >>= 1;
    return x;
}

PLAIN i32 __ra_ashr32(i32 x, u32 n) {
    if (n & 16) x >>= 16;
    if (n & 8) x >>= 8;
    if (n & 4) x >>= 4;
    if (n & 2) x >>= 2;
    if (n & 1) x >>= 1;
    return x;
}

PLAIN u64 __ra_shl64(u64 x, u32 n) {
    if (n & 32) x <<= 32;
    if (n & 16) x <<= 16;
    if (n & 8) x <<= 8;
    if (n & 4) x <<= 4;
    if (n & 2) x <<= 2;
    if (n & 1) x <<= 1;
    return x;
}

PLAIN u64 __ra_lshr64(u64 x, u32 n) {
    if (n & 32) x >>= 32;
    if (n & 16) x >>= 16;
    if (n & 8) x >>= 8;
    if (n & 4) x >>= 4;
    if (n & 2) x >>= 2;
    if (n & 1) x >>= 1;
    return x;
}

PLAIN i64 __ra_ashr64(i64 x, u32 n) {
    if (n & 32) x >>= 32;
    if (n & 16) x >>= 16;
    if (n & 8) x >>= 8;
    if (n & 4) x >>= 4;
    if (n & 2) x >>= 2;
    if (n & 1) x >>= 1;
    return x;
}

/* Division a bit at a time: the remainder takes the next bit of the dividend, and gives up the
 * divisor where it holds it. The bit shifted out of the remainder counts: with it set the
 * remainder is above any divisor. A division by zero gives whatever falls out. */

static inline __attribute__((always_inline)) u32 divide32(u32 n, u32 d, u32 *rest) {
    u32 q = 0, r = 0;
    for (int i = 0; i < 32; i++) {
        u32 out = r >> 31;
        r = (r << 1) | (n >> 31);
        n <<= 1;
        q <<= 1;
        if (out | (r >= d)) {
            r -= d;
            q |= 1;
        }
    }
    *rest = r;
    return q;
}

static inline __attribute__((always_inline)) u64 divide64(u64 n, u64 d, u64 *rest) {
    u64 q = 0, r = 0;
    for (int i = 0; i < 64; i++) {
        u32 out = (u32)(r >> 63);
        r = (r << 1) | (n >> 63);
        n <<= 1;
        q <<= 1;
        if (out | (r >= d)) {
            r -= d;
            q |= 1;
        }
    }
    *rest = r;
    return q;
}

u32 __ra_udiv32(u32 n, u32 d) {
    u32 r;
    return divide32(n, d, &r);
}

u32 __ra_urem32(u32 n, u32 d) {
    u32 r;
    divide32(n, d, &r);
    return r;
}

i32 __ra_sdiv32(i32 n, i32 d) {
    u32 r;
    u32 q = divide32(n < 0 ? 0u - (u32)n : (u32)n, d < 0 ? 0u - (u32)d : (u32)d, &r);
    return (i32)((n < 0) != (d < 0) ? 0u - q : q);
}

i32 __ra_srem32(i32 n, i32 d) {
    u32 r;
    divide32(n < 0 ? 0u - (u32)n : (u32)n, d < 0 ? 0u - (u32)d : (u32)d, &r);
    return (i32)(n < 0 ? 0u - r : r);
}

u64 __ra_udiv64(u64 n, u64 d) {
    u64 r;
    return divide64(n, d, &r);
}

u64 __ra_urem64(u64 n, u64 d) {
    u64 r;
    divide64(n, d, &r);
    return r;
}

i64 __ra_sdiv64(i64 n, i64 d) {
    u64 r;
    u64 q = divide64(n < 0 ? 0ull - (u64)n : (u64)n, d < 0 ? 0ull - (u64)d : (u64)d, &r);
    return (i64)((n < 0) != (d < 0) ? 0ull - q : q);
}

i64 __ra_srem64(i64 n, i64 d) {
    u64 r;
    divide64(n < 0 ? 0ull - (u64)n : (u64)n, d < 0 ? 0ull - (u64)d : (u64)d, &r);
    return (i64)(n < 0 ? 0ull - r : r);
}
