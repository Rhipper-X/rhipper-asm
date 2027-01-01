/* The words the C of a PlayStation 3 program or module is written in. */
#pragma once

typedef unsigned char u8;
typedef unsigned short u16;
typedef unsigned int u32;
typedef unsigned long long u64;
typedef signed char s8;
typedef short s16;
typedef int s32;
typedef long long s64;

#define RA_INLINE static inline __attribute__((always_inline, unused))

/* What is at an address. */
typedef u16 __attribute__((may_alias, aligned(1))) ra_u16;
typedef u32 __attribute__((may_alias, aligned(1))) ra_u32;
typedef u64 __attribute__((may_alias, aligned(1))) ra_u64;
typedef float __attribute__((may_alias, aligned(1))) ra_f32;
typedef double __attribute__((may_alias, aligned(1))) ra_f64;
#define U8(at) (*(u8 *)(u64)(at))
#define U16(at) (*(ra_u16 *)(u64)(at))
#define U32(at) (*(ra_u32 *)(u64)(at))
#define U64(at) (*(ra_u64 *)(u64)(at))
#define F32(at) (*(ra_f32 *)(u64)(at))
#define F64(at) (*(ra_f64 *)(u64)(at))

/* A function's own part of the stack: what the processor's code kept below the stack pointer it
   was entered with is kept in this, and `sp` is that stack pointer. */
#define FRAME(size) u8 ra_frame[size] __attribute__((aligned(16))); u64 sp = (u64)(ra_frame + (size))
/* The words right above it, where the code kept what it goes back to. */
#define LINK() u64 ra_link[6]; u64 link = (u64)ra_link
/* The stack pointer the function was really entered with: above it is what its caller passed in
   memory, and the room the caller left for the arguments of the registers. */
#define ENTRY_SP() ((u64)__builtin_dwarf_cfa())

/* A call the compiler does not see as one is made in a frame of its own: what is called may
   write its arguments into the room a caller leaves for them, and a function with no call the
   compiler knows of has no such room. */

/* The table of contents the code was entered with, and the thread's own register. */
#define TOC() ({ u64 ra_got; __asm__("mr %0,2" : "=r"(ra_got)); ra_got; })
#define R13() ({ u64 ra_got; __asm__("mr %0,13" : "=r"(ra_got)); ra_got; })

/* What a register has that the function did not write: nothing it may count on. */
#define UNSET() ({ u64 ra_got; __asm__("" : "=r"(ra_got)); ra_got; })
#define FUNSET() ({ double ra_got; __asm__("" : "=f"(ra_got)); ra_got; })

/* The halves of an address that the loader writes into an instruction. */
#define LO(x) ((u64)(s64)(s16)(x))
#define LO16(x) ((u64)(u16)(x))
#define HA(x) ((u64)(s64)(s16)(((x) + 0x8000) >> 16) << 16)
#define HI(x) ((u64)(s64)(s16)((x) >> 16) << 16)

/* The thread's own register set, which every function after reads. */
#define SET_R13(x) __asm__ volatile("mr 13,%0" : : "r"((u64)(x)))

/* A function by its code's address and its table of contents, as one of a given type. */
#define CALLP(type, code, toc) ((type)(u64[3]){ (code), (toc), 0 })

/* A call through a pointer: of the code at an address, with a table of contents, and what the
   registers of the arguments have. It is made by the instructions themselves: a compiler takes
   a function's descriptor for what never changes, and reads it before it is written. */
RA_INLINE u64 CALLR(u64 code, u64 toc, u64 a, u64 b, u64 c, u64 d, u64 e, u64 f, u64 g, u64 h) {
    register u64 r3 __asm__("r3") = a;
    register u64 r4 __asm__("r4") = b;
    register u64 r5 __asm__("r5") = c;
    register u64 r6 __asm__("r6") = d;
    register u64 r7 __asm__("r7") = e;
    register u64 r8 __asm__("r8") = f;
    register u64 r9 __asm__("r9") = g;
    register u64 r10 __asm__("r10") = h;
    register u64 r11 __asm__("r11") = code;
    register u64 r12 __asm__("r12") = toc;
    __asm__ volatile("stdu 1,-112(1)\n\tstd 2,40(1)\n\tmtctr 11\n\tmr 2,12\n\tbctrl\n\tld 2,40(1)\n\taddi 1,1,112"
                     : "+r"(r3), "+r"(r4), "+r"(r5), "+r"(r6), "+r"(r7), "+r"(r8), "+r"(r9), "+r"(r10), "+r"(r11), "+r"(r12)
                     :
                     : "r0", "lr", "ctr", "xer", "cr0", "cr1", "cr5", "cr6", "cr7", "f0", "f1", "f2", "f3", "f4", "f5", "f6", "f7", "f8", "f9", "f10", "f11", "f12", "f13", "memory");
    return r3;
}

/* A call of a function by its name with numbers in the registers of fractions, which gives what
   it leaves in `r3` and writes what it leaves in `f1`: both of a function's results. */
#define CALLF(name, a, b, c, d, e, f, g, h, x1, x2, x3, x4, x5, x6, x7, x8, x9, x10, x11, x12, x13, gives) ({ \
    register u64 ra_3 __asm__("r3") = (a); \
    register u64 ra_4 __asm__("r4") = (b); \
    register u64 ra_5 __asm__("r5") = (c); \
    register u64 ra_6 __asm__("r6") = (d); \
    register u64 ra_7 __asm__("r7") = (e); \
    register u64 ra_8 __asm__("r8") = (f); \
    register u64 ra_9 __asm__("r9") = (g); \
    register u64 ra_10 __asm__("r10") = (h); \
    register double ra_f1 __asm__("f1") = (x1); \
    register double ra_f2 __asm__("f2") = (x2); \
    register double ra_f3 __asm__("f3") = (x3); \
    register double ra_f4 __asm__("f4") = (x4); \
    register double ra_f5 __asm__("f5") = (x5); \
    register double ra_f6 __asm__("f6") = (x6); \
    register double ra_f7 __asm__("f7") = (x7); \
    register double ra_f8 __asm__("f8") = (x8); \
    register double ra_f9 __asm__("f9") = (x9); \
    register double ra_f10 __asm__("f10") = (x10); \
    register double ra_f11 __asm__("f11") = (x11); \
    register double ra_f12 __asm__("f12") = (x12); \
    register double ra_f13 __asm__("f13") = (x13); \
    __asm__ volatile("stdu 1,-112(1)\n\tbl " #name "\n\tnop\n\taddi 1,1,112" \
                     : "+r"(ra_3), "+r"(ra_4), "+r"(ra_5), "+r"(ra_6), "+r"(ra_7), "+r"(ra_8), "+r"(ra_9), "+r"(ra_10), "+f"(ra_f1), "+f"(ra_f2), \
                       "+f"(ra_f3), "+f"(ra_f4), "+f"(ra_f5), "+f"(ra_f6), "+f"(ra_f7), "+f"(ra_f8), "+f"(ra_f9), "+f"(ra_f10), "+f"(ra_f11), \
                       "+f"(ra_f12), "+f"(ra_f13) \
                     : \
                     : "r0", "r11", "r12", "lr", "ctr", "xer", "cr0", "cr1", "cr5", "cr6", "cr7", "f0", "memory"); \
    *(gives) = ra_f1; \
    ra_3; })

/* The same with `count` arguments in memory beside those of the registers, taken from `from` on
   and put where what is called looks for them, in a frame of `size` bytes made for the call.
   A call of C with a list of arguments that is not the one the function is written with is
   not this: a compiler that sees both makes the one fit the other, argument by argument. */
#define CALLS(name, size, count, from, a, b, c, d, e, f, g, h, x1, x2, x3, x4, x5, x6, x7, x8, x9, x10, x11, x12, x13, gives) ({ \
    register u64 ra_3 __asm__("r3") = (a); \
    register u64 ra_4 __asm__("r4") = (b); \
    register u64 ra_5 __asm__("r5") = (c); \
    register u64 ra_6 __asm__("r6") = (d); \
    register u64 ra_7 __asm__("r7") = (e); \
    register u64 ra_8 __asm__("r8") = (f); \
    register u64 ra_9 __asm__("r9") = (g); \
    register u64 ra_10 __asm__("r10") = (h); \
    register double ra_f1 __asm__("f1") = (x1); \
    register double ra_f2 __asm__("f2") = (x2); \
    register double ra_f3 __asm__("f3") = (x3); \
    register double ra_f4 __asm__("f4") = (x4); \
    register double ra_f5 __asm__("f5") = (x5); \
    register double ra_f6 __asm__("f6") = (x6); \
    register double ra_f7 __asm__("f7") = (x7); \
    register double ra_f8 __asm__("f8") = (x8); \
    register double ra_f9 __asm__("f9") = (x9); \
    register double ra_f10 __asm__("f10") = (x10); \
    register double ra_f11 __asm__("f11") = (x11); \
    register double ra_f12 __asm__("f12") = (x12); \
    register double ra_f13 __asm__("f13") = (x13); \
    u64 ra_from = (u64)(from); \
    __asm__ volatile("stdu 1,-" #size "(1)\n\tli 0," #count "\n\tmtctr 0\n\taddi 12,%[ra_source],-8\n\taddi 11,1,104\n" \
                     "1:\tldu 0,8(12)\n\tstdu 0,8(11)\n\tbdnz 1b\n\tbl " #name "\n\tnop\n\taddi 1,1," #size \
                     : "+r"(ra_3), "+r"(ra_4), "+r"(ra_5), "+r"(ra_6), "+r"(ra_7), "+r"(ra_8), "+r"(ra_9), "+r"(ra_10), "+f"(ra_f1), "+f"(ra_f2), \
                       "+f"(ra_f3), "+f"(ra_f4), "+f"(ra_f5), "+f"(ra_f6), "+f"(ra_f7), "+f"(ra_f8), "+f"(ra_f9), "+f"(ra_f10), "+f"(ra_f11), \
                       "+f"(ra_f12), "+f"(ra_f13) \
                     : [ra_source] "b"(ra_from) \
                     : "r0", "r11", "r12", "lr", "ctr", "xer", "cr0", "cr1", "cr5", "cr6", "cr7", "f0", "memory"); \
    *(gives) = ra_f1; \
    ra_3; })

/* The same with numbers in the registers of fractions, and the one it gives there. */
RA_INLINE u64 CALLRF(u64 code, u64 toc, u64 a, u64 b, u64 c, u64 d, u64 e, u64 f, u64 g, u64 h, double x1, double x2, double x3, double x4,
                     double x5, double x6, double x7, double x8, double x9, double x10, double x11, double x12, double x13, double *gives) {
    register u64 r3 __asm__("r3") = a;
    register u64 r4 __asm__("r4") = b;
    register u64 r5 __asm__("r5") = c;
    register u64 r6 __asm__("r6") = d;
    register u64 r7 __asm__("r7") = e;
    register u64 r8 __asm__("r8") = f;
    register u64 r9 __asm__("r9") = g;
    register u64 r10 __asm__("r10") = h;
    register u64 r11 __asm__("r11") = code;
    register u64 r12 __asm__("r12") = toc;
    register double f1 __asm__("f1") = x1;
    register double f2 __asm__("f2") = x2;
    register double f3 __asm__("f3") = x3;
    register double f4 __asm__("f4") = x4;
    register double f5 __asm__("f5") = x5;
    register double f6 __asm__("f6") = x6;
    register double f7 __asm__("f7") = x7;
    register double f8 __asm__("f8") = x8;
    register double f9 __asm__("f9") = x9;
    register double f10 __asm__("f10") = x10;
    register double f11 __asm__("f11") = x11;
    register double f12 __asm__("f12") = x12;
    register double f13 __asm__("f13") = x13;
    __asm__ volatile("stdu 1,-112(1)\n\tstd 2,40(1)\n\tmtctr 11\n\tmr 2,12\n\tbctrl\n\tld 2,40(1)\n\taddi 1,1,112"
                     : "+r"(r3), "+r"(r4), "+r"(r5), "+r"(r6), "+r"(r7), "+r"(r8), "+r"(r9), "+r"(r10), "+r"(r11), "+r"(r12), "+f"(f1), "+f"(f2), "+f"(f3),
                       "+f"(f4), "+f"(f5), "+f"(f6), "+f"(f7), "+f"(f8), "+f"(f9), "+f"(f10), "+f"(f11), "+f"(f12), "+f"(f13)
                     :
                     : "r0", "lr", "ctr", "xer", "cr0", "cr1", "cr5", "cr6", "cr7", "f0", "memory");
    *gives = f1;
    return r3;
}

/* A result with a number in f1 beside it, for a caller that reads either. */
#define WITH_F1(value, x) ({ u64 ra_word = (value); register double ra_f1 __asm__("f1") = (x); __asm__ volatile("" : "+r"(ra_word) : "f"(ra_f1)); ra_word; })

#define TRAP() __builtin_trap()

/* How two values compare, as a field of the condition register has it: less 8, greater 4, equal
   2; two numbers of which one is none, 1. */
#define CMP(a, b) ((u64)((a) < (b) ? 8 : (a) > (b) ? 4 : 2))
#define FCMP(a, b) ((u64)((a) < (b) ? 8 : (a) > (b) ? 4 : (a) == (b) ? 2 : 1))
/* A bit of a field set to what holds. */
#define CRBIT(field, bit, holds) ((field) = ((field) & ~(u64)(bit)) | ((holds) ? (bit) : 0))

#define S32(x) ((s64)(s32)(x))
#define Z32(x) ((u64)(u32)(x))

RA_INLINE u64 ROTL32(u64 x, u64 n) { u32 low = (u32)x; n &= 31; return (u32)(low << n | low >> (-n & 31)); }
RA_INLINE u64 ROTL64(u64 x, u64 n) { n &= 63; return x << n | x >> (-n & 63); }
/* The low word turned, in both halves. */
RA_INLINE u64 ROTW(u64 x, u64 n) { u64 turned = ROTL32(x, n); return turned << 32 | turned; }

/* A sum of three with its carry. */
RA_INLINE u64 ADD3(u64 a, u64 b, u64 in, u64 *carry) { u64 sum = a + b; u64 all = sum + in; *carry = (sum < a) | (all < sum); return all; }

/* The shifts of a word and of a doubleword by what a register says, which may be more than all. */
RA_INLINE u64 SLW(u64 x, u64 n) { n &= 63; return n > 31 ? 0 : (u32)((u32)x << n); }
RA_INLINE u64 SRW(u64 x, u64 n) { n &= 63; return n > 31 ? 0 : (u32)x >> n; }
RA_INLINE u64 SLD(u64 x, u64 n) { n &= 127; return n > 63 ? 0 : x << n; }
RA_INLINE u64 SRD(u64 x, u64 n) { n &= 127; return n > 63 ? 0 : x >> n; }
RA_INLINE u64 SRAW(u64 x, u64 n, u64 *carry) {
    s64 value = S32(x);
    n &= 63;
    if (n > 31) { *carry = value < 0; return (u64)(value >> 31); }
    *carry = value < 0 && ((u32)x & (((u32)1 << n) - 1)) != 0;
    return (u64)(value >> n);
}
RA_INLINE u64 SRAD(u64 x, u64 n, u64 *carry) {
    s64 value = (s64)x;
    n &= 127;
    if (n > 63) { *carry = value < 0; return (u64)(value >> 63); }
    *carry = value < 0 && n != 0 && (x & (((u64)1 << n) - 1)) != 0;
    return (u64)(value >> n);
}
RA_INLINE u64 CLZ32(u64 x) { return (u32)x ? (u64)__builtin_clz((u32)x) : 32; }
RA_INLINE u64 CLZ64(u64 x) { return x ? (u64)__builtin_clzll(x) : 64; }

/* Divisions, which give nothing of use where the processor's do not. */
RA_INLINE u64 DIVW(u64 a, u64 b) { s32 x = (s32)a, y = (s32)b; return y == 0 || (x == (s32)0x80000000 && y == -1) ? 0 : (u32)(x / y); }
RA_INLINE u64 DIVWU(u64 a, u64 b) { return (u32)b == 0 ? 0 : (u32)a / (u32)b; }
RA_INLINE u64 DIVD(u64 a, u64 b) { s64 x = (s64)a, y = (s64)b; return y == 0 || (x == (s64)0x8000000000000000ull && y == -1) ? 0 : (u64)(x / y); }
RA_INLINE u64 DIVDU(u64 a, u64 b) { return b == 0 ? 0 : a / b; }
RA_INLINE u64 MULHD(u64 a, u64 b) { return (u64)(((__int128)(s64)a * (s64)b) >> 64); }
RA_INLINE u64 MULHDU(u64 a, u64 b) { return (u64)(((unsigned __int128)a * b) >> 64); }

RA_INLINE u64 SWAP16(u64 x) { return __builtin_bswap16((u16)x); }
RA_INLINE u64 SWAP32(u64 x) { return __builtin_bswap32((u32)x); }

/* The bits of a number, and the number of some bits. */
RA_INLINE u64 BITS(double x) { union { double x; u64 bits; } of = { .x = x }; return of.bits; }
RA_INLINE double NUMBER(u64 bits) { union { u64 bits; double x; } of = { .bits = bits }; return of.x; }

/* What the processor has an instruction for and C no word. */
#define RA_F1(text, x) ({ double ra_got; __asm__(text " %0,%1" : "=f"(ra_got) : "f"((double)(x))); ra_got; })
#define FCTIW(x) RA_F1("fctiw", x)
#define FCTIWZ(x) RA_F1("fctiwz", x)
#define FCTID(x) RA_F1("fctid", x)
#define FCTIDZ(x) RA_F1("fctidz", x)
#define FCFID(x) RA_F1("fcfid", x)
#define FSQRT(x) RA_F1("fsqrt", x)
#define FSQRTS(x) RA_F1("fsqrts", x)
#define FRES(x) RA_F1("fres", x)
#define FRSQRTE(x) RA_F1("frsqrte", x)
#define FSEL(a, c, b) ({ double ra_got; __asm__("fsel %0,%1,%2,%3" : "=f"(ra_got) : "f"((double)(a)), "f"((double)(c)), "f"((double)(b))); ra_got; })
#define MFFS() ({ double ra_got; __asm__ volatile("mffs %0" : "=f"(ra_got)); ra_got; })
#define MTFSF(mask, x) __asm__ volatile("mtfsf %0,%1" : : "i"(mask), "f"((double)(x)))
#define MTFSFI(field, value) __asm__ volatile("mtfsfi %0,%1" : : "i"(field), "i"(value))
#define MTFSB0(bit) __asm__ volatile("mtfsb0 %0" : : "i"(bit))
#define MTFSB1(bit) __asm__ volatile("mtfsb1 %0" : : "i"(bit))

/* A load that reserves and the store that holds if nothing else wrote since: 2 if it held. */
#define LWARX(at) ({ u64 ra_got; __asm__ volatile("lwarx %0,0,%1" : "=r"(ra_got) : "r"((u64)(at)) : "memory"); ra_got; })
#define LDARX(at) ({ u64 ra_got; __asm__ volatile("ldarx %0,0,%1" : "=r"(ra_got) : "r"((u64)(at)) : "memory"); ra_got; })
#define STWCX(value, at) ({ u64 ra_got; __asm__ volatile("stwcx. %1,0,%2\n\tmfcr %0" : "=&r"(ra_got) : "r"((u64)(value)), "r"((u64)(at)) : "cr0", "memory"); ra_got >> 28 & 2; })
#define STDCX(value, at) ({ u64 ra_got; __asm__ volatile("stdcx. %1,0,%2\n\tmfcr %0" : "=&r"(ra_got) : "r"((u64)(value)), "r"((u64)(at)) : "cr0", "memory"); ra_got >> 28 & 2; })

#define SYNC() __asm__ volatile("sync" : : : "memory")
#define ISYNC() __asm__ volatile("isync" : : : "memory")
#define EIEIO() __asm__ volatile("eieio" : : : "memory")
#define MFTB() ({ u64 ra_got; __asm__ volatile("mftb %0" : "=r"(ra_got)); ra_got; })
/* A block of the cache made zeros. */
#define DCBZ(at) __asm__ volatile("dcbz 0,%0" : : "r"((u64)(at)) : "memory")

/* A call of the kernel: its number, and the registers of the arguments, which have after it
   what the kernel left in them: some calls give more than one result. */
#define SC(number, a, b, c, d, e, f, g, h) do { \
    register u64 ra_3 __asm__("r3") = (a); \
    register u64 ra_4 __asm__("r4") = (b); \
    register u64 ra_5 __asm__("r5") = (c); \
    register u64 ra_6 __asm__("r6") = (d); \
    register u64 ra_7 __asm__("r7") = (e); \
    register u64 ra_8 __asm__("r8") = (f); \
    register u64 ra_9 __asm__("r9") = (g); \
    register u64 ra_10 __asm__("r10") = (h); \
    register u64 ra_11 __asm__("r11") = (number); \
    __asm__ volatile("sc" : "+r"(ra_3), "+r"(ra_4), "+r"(ra_5), "+r"(ra_6), "+r"(ra_7), "+r"(ra_8), "+r"(ra_9), "+r"(ra_10), "+r"(ra_11) : : "r0", "r12", "cr0", "cr1", "cr5", "cr6", "cr7", "ctr", "xer", "memory"); \
    (a) = ra_3; (b) = ra_4; (c) = ra_5; (d) = ra_6; (e) = ra_7; (f) = ra_8; (g) = ra_9; (h) = ra_10; \
} while (0)

/* prototypes */
