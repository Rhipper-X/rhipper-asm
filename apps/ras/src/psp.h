/* The words the C of a PlayStation Portable module is written in. */
#pragma once

typedef unsigned char u8;
typedef unsigned short u16;
typedef unsigned int u32;
typedef unsigned long long u64;
typedef signed char s8;
typedef short s16;
typedef int s32;
typedef long long s64;

/* What is at an address: memory, or a register of a device. */
#define U8(at) (*(volatile u8 *)(at))
#define U16(at) (*(volatile u16 *)(at))
#define U32(at) (*(volatile u32 *)(at))

#define RA_UNUSED __attribute__((unused))
#define RA_ALIGNED(n) __attribute__((aligned(n)))
#define trap() __builtin_trap()
#define RA_UNREACHABLE() __builtin_unreachable()

/* A round of a loop that only takes its time, as long as the console's own. */
#define WAIT() __asm__ volatile("nop\n\tnop\n\tnop\n\tnop\n\tnop\n\tnop")

/* The arguments past `last`, one after the other. */
#define MORE(last) ({ __builtin_va_list more; __builtin_va_start(more, last); *(u32 *)&more; })

/* Whatever a register happens to have: an argument its function does not look at. */
#define ANY() ({ u32 any; __asm__("" : "=r"(any)); any; })

/* The 64 bits of two words. */
#define PAIR(low, high) ((u64)(u32)(high) << 32 | (u32)(low))

/* Where the function goes back to. */
#define RETURNS_TO() ((u32)__builtin_return_address(0))

/* An instruction that gives a word, and one that takes a word. */
#define RA_OUT(text, n) ({ u32 got; __asm__ volatile(text : "=r"(got) : "i"(n) : "memory"); got; })
#define RA_IN(text, n, value) __asm__ volatile(text : : "dJ"((u32)(value)), "i"(n) : "memory")

/* Coprocessor 0 and its control registers, the interrupt switch and the debugger's registers. */
#define MFC0(n) RA_OUT("mfc0 %0,$%1", n)
#define MTC0(n, value) RA_IN("mtc0 %z0,$%1", n, value)
#define CFC0(n) RA_OUT("cfc0 %0,$%1", n)
#define CTC0(n, value) RA_IN("ctc0 %z0,$%1", n, value)
#define MFIC(n) RA_OUT(".set push\n\t.set noat\n\t.word 0x70000024 | (%1 << 11) | (1 << 16)\n\tmove %0,$1\n\t.set pop", n)
#define MTIC(n, value) RA_IN(".set push\n\t.set noat\n\tmove $1,%z0\n\t.word 0x70000026 | (%1 << 11) | (1 << 16)\n\t.set pop", n, value)
#define MFDR(n) RA_OUT(".set push\n\t.set noat\n\t.word 0x7000003d | (%1 << 11) | (1 << 16)\n\tmove %0,$1\n\t.set pop", n)
#define MTDR(n, value) RA_IN(".set push\n\t.set noat\n\tmove $1,%z0\n\t.word 0x7080003d | (%1 << 11) | (1 << 16)\n\t.set pop", n, value)

#define SYNC() __asm__ volatile("sync" : : : "memory")
#define HALT() __asm__ volatile(".word 0x70000000" : : : "memory")
#define BREAK(code) __asm__ volatile(".word 0x0000000d | (%0 << 6)" : : "i"(code) : "memory")
#define CACHE(operation, at) __asm__ volatile("cache %0,0(%1)" : : "i"(operation), "r"((u32)(at)) : "memory")

/* The registers the kernel keeps for itself: what a system call was made with. */
#define K0() ({ u32 got; __asm__ volatile("move %0,$26" : "=r"(got)); got; })
#define K1() ({ u32 got; __asm__ volatile("move %0,$27" : "=r"(got)); got; })
#define SET_K0(value) __asm__ volatile("move $26,%z0" : : "dJ"((u32)(value)) : "memory")
#define SET_K1(value) __asm__ volatile("move $27,%z0" : : "dJ"((u32)(value)) : "memory")

/* The global pointer, which a module gives another's function when it calls one through a pointer. */
#define GP() ({ u32 got; __asm__ volatile("move %0,$28" : "=r"(got)); got; })
#define SET_GP(value) __asm__ volatile("move $28,%z0" : : "dJ"((u32)(value)) : "memory")

/* The stack of a thread that had hardly any: what a compiler makes of its C may keep more there. */
#define RA_STACK(size) ((size) + 0x400u)

/* What the processor has an instruction for and C no word. */
static inline __attribute__((always_inline)) u32 CLZ(u32 x) { u32 got; __asm__("clz %0,%1" : "=r"(got) : "r"(x)); return got; }
#define FSHR(high, low, n) ((u32)(PAIR(low, high) >> ((n) & 31)))
static inline __attribute__((always_inline)) u32 ROTR(u32 x, u32 n) { return x >> (n & 31) | x << (-n & 31); }
static inline __attribute__((always_inline)) u32 SWAP(u32 x) { u32 got; __asm__("wsbw %0,%1" : "=r"(got) : "r"(x)); return got; }
static inline __attribute__((always_inline)) u32 REVERSE(u32 x) { u32 got; __asm__("bitrev %0,%1" : "=r"(got) : "r"(x)); return got; }

/* The smaller and the larger of two, which it has instructions for. */
static inline __attribute__((always_inline)) s32 ra_smin_i32(s32 a, s32 b) { return a < b ? a : b; }
static inline __attribute__((always_inline)) s32 ra_smax_i32(s32 a, s32 b) { return a > b ? a : b; }
static inline __attribute__((always_inline)) u32 ra_umin_i32(u32 a, u32 b) { return a < b ? a : b; }
static inline __attribute__((always_inline)) u32 ra_umax_i32(u32 a, u32 b) { return a > b ? a : b; }

/* A single at an address, and the word a single has the bits of. */
#define F32(at) (*(volatile float *)(at))
static inline __attribute__((always_inline)) u32 BITS(float x) { union { float x; u32 bits; } of = { .x = x }; return of.bits; }
static inline __attribute__((always_inline)) float FLOAT(u32 bits) { union { u32 bits; float x; } of = { .bits = bits }; return of.x; }

/* What the FPU has instructions for: the sign, the root, and a word in the four roundings and in
   the one that is set. The names in a word that takes a value are none a function has. */
#define RA_FPU(text, x) ({ float ra_got; __asm__(text " %0,%1" : "=f"(ra_got) : "f"((float)(x))); ra_got; })
#define ABS(x) RA_FPU("abs.s", x)
#define NEG(x) RA_FPU("neg.s", x)
#define SQRT(x) RA_FPU("sqrt.s", x)
#define ROUND(x) BITS(RA_FPU("round.w.s", x))
#define TRUNC(x) BITS(RA_FPU("trunc.w.s", x))
#define CEIL(x) BITS(RA_FPU("ceil.w.s", x))
#define FLOOR(x) BITS(RA_FPU("floor.w.s", x))
#define CVT(x) BITS(RA_FPU("cvt.w.s", x))
#define ANYF() ({ float any; __asm__("" : "=f"(any)); any; })

/* A result with a single in f0 beside it, for a caller that is not known to read only one. */
#define RA_WITH_F0(type, value, x) ({ type ra_word = (value); float ra_x = (x); register float ra_f0 __asm__("$f0") = ra_x; __asm__ volatile("" : "+r"(ra_word) : "f"(ra_f0)); ra_word; })
#define WITH_F0(value, x) RA_WITH_F0(u32, value, x)
#define WITH_F0_LONG(value, x) RA_WITH_F0(u64, value, x)

/* prototypes */
