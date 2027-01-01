/* The conversions between 64-bit integers and floating point, for a processor whose
 * floating-point unit does singles and doubles but converts only 32-bit integers (the SH-4).
 * They are written with the unit's own arithmetic, so they are of no use to a processor
 * without one.
 *
 * `ra_rt_fp.ll` is this file through stock clang, with the two `target` lines taken out:
 *
 *   clang --target=mipsel-unknown-elf -O2 -ffreestanding -fno-builtin -S -emit-llvm ra_rt_fp.c
 */

typedef unsigned int u32;
typedef int i32;
typedef unsigned long long u64;
typedef long long i64;

#define TWO32 4294967296.0

/* The two halves are exact as doubles, and so is the high one scaled; the sum rounds once. */
double __ra_u64_to_f64(u64 x) {
    return (double)(u32)(x >> 32) * TWO32 + (double)(u32)x;
}

double __ra_i64_to_f64(i64 x) {
    return (double)(i32)(x >> 32) * TWO32 + (double)(u32)x;
}

/* A single has 24 bits, so a double in between would round twice. Above 53 bits the low
 * eleven are folded into one bit that says whether any was set: the double is then exact, and
 * the one rounding to a single sees all it needs. */
float __ra_u64_to_f32(u64 x) {
    if (x >> 53) {
        u64 folded = (x >> 11) | ((x & 0x7ff) != 0);
        return (float)__ra_u64_to_f64(folded) * 2048.0f;
    }
    return (float)__ra_u64_to_f64(x);
}

float __ra_i64_to_f32(i64 x) {
    if (x < 0) return -__ra_u64_to_f32(0ull - (u64)x);
    return __ra_u64_to_f32((u64)x);
}

/* Toward zero. The high word is the value over two to the 32, and what is left is the low. */
u64 __ra_f64_to_u64(double x) {
    u32 hi = (u32)(x / TWO32);
    u32 lo = (u32)(x - (double)hi * TWO32);
    return (u64)hi << 32 | lo;
}

i64 __ra_f64_to_i64(double x) {
    if (x < 0) return (i64)(0ull - __ra_f64_to_u64(-x));
    return (i64)__ra_f64_to_u64(x);
}

u64 __ra_f32_to_u64(float x) {
    return __ra_f64_to_u64((double)x);
}

i64 __ra_f32_to_i64(float x) {
    return __ra_f64_to_i64((double)x);
}
