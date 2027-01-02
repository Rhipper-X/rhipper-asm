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

/* And the same through a pointer: of the code at an address, with a table of contents. */
#define CALLRS(code, toc, size, count, from, a, b, c, d, e, f, g, h, x1, x2, x3, x4, x5, x6, x7, x8, x9, x10, x11, x12, x13, gives) ({ \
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
    u64 ra_from = (u64)(from), ra_code = (code), ra_toc = (toc); \
    __asm__ volatile("stdu 1,-" #size "(1)\n\tstd 2,40(1)\n\tli 0," #count "\n\tmtctr 0\n\taddi 12,%[ra_source],-8\n\taddi 11,1,104\n" \
                     "1:\tldu 0,8(12)\n\tstdu 0,8(11)\n\tbdnz 1b\n\tmtctr %[ra_to]\n\tmr 11,%[ra_to]\n\tmr 2,%[ra_contents]\n\tbctrl\n" \
                     "\tld 2,40(1)\n\taddi 1,1," #size \
                     : "+r"(ra_3), "+r"(ra_4), "+r"(ra_5), "+r"(ra_6), "+r"(ra_7), "+r"(ra_8), "+r"(ra_9), "+r"(ra_10), "+f"(ra_f1), "+f"(ra_f2), \
                       "+f"(ra_f3), "+f"(ra_f4), "+f"(ra_f5), "+f"(ra_f6), "+f"(ra_f7), "+f"(ra_f8), "+f"(ra_f9), "+f"(ra_f10), "+f"(ra_f11), \
                       "+f"(ra_f12), "+f"(ra_f13) \
                     : [ra_source] "b"(ra_from), [ra_to] "b"(ra_code), [ra_contents] "b"(ra_toc) \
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

/* The number a call that was just made left in f1, for a function that gives it on as its own
   and does other things with fractions before it returns. */
#define F1() ({ register double ra_f1 __asm__("f1"); __asm__ volatile("" : "=f"(ra_f1)); ra_f1; })

/* The vector unit. A register of it is sixteen bytes, which are also eight halfwords, four words
   or four numbers with fractions, the first of each the one memory has first. A function's
   registers of it are locals; the unit's own are left as they are, so that what a caller passes
   in them to what a function calls goes through. */
typedef union { u8 b[16]; s8 sb[16]; u16 h[8]; s16 sh[8]; u32 w[4]; s32 sw[4]; float f[4]; u64 d[2]; } __attribute__((aligned(16))) ra_v;
#define VUNSET() ((ra_v){ .d = { 0, 0 } })
/* A vector that a caller passes, or that what was called gives, is in the unit's own register:
   it is taken from there, and what a function passes or gives is put there. */
#define VGET(n) ({ ra_v ra_got; __asm__ volatile("stvx " #n ",0,%0" : : "b"((u64)&ra_got) : "memory"); ra_got; })
#define VPUT(n, x) do { ra_v ra_put = (x); __asm__ volatile("lvx " #n ",0,%0" : : "b"((u64)&ra_put) : "v" #n, "memory"); } while (0)
#define VZERO() ((ra_v){ .d = { 0, 0 } })
#define VONES() ((ra_v){ .d = { ~0ull, ~0ull } })

/* The unit's status says that a value was kept within its limits. It is the unit's own, which
   other functions read: an instruction that keeps a value so sets it, in the first register,
   which has nothing of anyone's between two functions. */
#define RA_SAT() __asm__ volatile("vspltisb 0,-1\n\tvaddubs 0,0,0" : : : "v0")
RA_INLINE s64 ra_keep(s64 value, s64 low, s64 high) {
    if (value < low) { RA_SAT(); return low; }
    if (value > high) { RA_SAT(); return high; }
    return value;
}
#define RA_U8(x) ((u8)ra_keep((x), 0, 255))
#define RA_S8(x) ((u8)ra_keep((x), -128, 127))
#define RA_U16(x) ((u16)ra_keep((x), 0, 0xffff))
#define RA_S16(x) ((u16)ra_keep((x), -0x8000, 0x7fff))
#define RA_U32(x) ((u32)ra_keep((x), 0, 0xffffffffll))
#define RA_S32(x) ((u32)ra_keep((x), -0x80000000ll, 0x7fffffffll))
#define MFVSCR() ({ ra_v ra_got = VZERO(); __asm__ volatile("mfvscr 0\n\tstvx 0,0,%0" : : "b"((u64)&ra_got) : "v0", "memory"); ra_got; })
#define MTVSCR(x) do { ra_v ra_put = (x); __asm__ volatile("lvx 0,0,%0\n\tmtvscr 0" : : "b"((u64)&ra_put) : "v0", "memory"); } while (0)

/* What is done to each byte, halfword or word of two registers: `p` of the first, `q` of the
   second, `n` its number. */
#define RA_VB(NAME, result) RA_INLINE ra_v NAME(ra_v a, ra_v b) { ra_v r; for (int n = 0; n < 16; n++) { u8 p = a.b[n], q = b.b[n]; r.b[n] = (u8)(result); } return r; }
#define RA_VH(NAME, result) RA_INLINE ra_v NAME(ra_v a, ra_v b) { ra_v r; for (int n = 0; n < 8; n++) { u16 p = a.h[n], q = b.h[n]; r.h[n] = (u16)(result); } return r; }
#define RA_VW(NAME, result) RA_INLINE ra_v NAME(ra_v a, ra_v b) { ra_v r; for (int n = 0; n < 4; n++) { u32 p = a.w[n], q = b.w[n]; r.w[n] = (u32)(result); } return r; }
/* What each byte, halfword or word of the result is, of the registers `a` and `b`. */
#define RA_VBN(NAME, result) RA_INLINE ra_v NAME(ra_v a, ra_v b) { ra_v r; for (int n = 0; n < 16; n++) r.b[n] = (u8)(result); return r; }
#define RA_VHN(NAME, result) RA_INLINE ra_v NAME(ra_v a, ra_v b) { ra_v r; for (int n = 0; n < 8; n++) r.h[n] = (u16)(result); return r; }
#define RA_VWN(NAME, result) RA_INLINE ra_v NAME(ra_v a, ra_v b) { ra_v r; for (int n = 0; n < 4; n++) r.w[n] = (u32)(result); return r; }
/* The same of one register, and of three. */
#define RA_VH1(NAME, result) RA_INLINE ra_v NAME(ra_v b) { ra_v r; for (int n = 0; n < 8; n++) r.h[n] = (u16)(result); return r; }
#define RA_VW1(NAME, result) RA_INLINE ra_v NAME(ra_v b) { ra_v r; for (int n = 0; n < 4; n++) r.w[n] = (u32)(result); return r; }
#define RA_VB3(NAME, result) RA_INLINE ra_v NAME(ra_v a, ra_v b, ra_v c) { ra_v r; for (int n = 0; n < 16; n++) r.b[n] = (u8)(result); return r; }
#define RA_VH3(NAME, result) RA_INLINE ra_v NAME(ra_v a, ra_v b, ra_v c) { ra_v r; for (int n = 0; n < 8; n++) r.h[n] = (u16)(result); return r; }
#define RA_VW3(NAME, result) RA_INLINE ra_v NAME(ra_v a, ra_v b, ra_v c) { ra_v r; for (int n = 0; n < 4; n++) r.w[n] = (u32)(result); return r; }

/* Sums and differences: around the end, the carry alone, and kept within the limits. */
RA_VB(VADDUBM, p + q)
RA_VH(VADDUHM, p + q)
RA_VW(VADDUWM, p + q)
RA_VW(VADDCUW, ((u64)p + q) >> 32)
RA_VB(VADDUBS, RA_U8((s64)p + q))
RA_VH(VADDUHS, RA_U16((s64)p + q))
RA_VW(VADDUWS, RA_U32((s64)p + q))
RA_VB(VADDSBS, RA_S8((s64)(s8)p + (s8)q))
RA_VH(VADDSHS, RA_S16((s64)(s16)p + (s16)q))
RA_VW(VADDSWS, RA_S32((s64)(s32)p + (s32)q))
RA_VB(VSUBUBM, p - q)
RA_VH(VSUBUHM, p - q)
RA_VW(VSUBUWM, p - q)
RA_VW(VSUBCUW, p >= q)
RA_VB(VSUBUBS, RA_U8((s64)p - q))
RA_VH(VSUBUHS, RA_U16((s64)p - q))
RA_VW(VSUBUWS, RA_U32((s64)p - q))
RA_VB(VSUBSBS, RA_S8((s64)(s8)p - (s8)q))
RA_VH(VSUBSHS, RA_S16((s64)(s16)p - (s16)q))
RA_VW(VSUBSWS, RA_S32((s64)(s32)p - (s32)q))

/* The greater and the lesser, and the mean rounded up. */
RA_VB(VMAXUB, p > q ? p : q)
RA_VH(VMAXUH, p > q ? p : q)
RA_VW(VMAXUW, p > q ? p : q)
RA_VB(VMAXSB, (s8)p > (s8)q ? p : q)
RA_VH(VMAXSH, (s16)p > (s16)q ? p : q)
RA_VW(VMAXSW, (s32)p > (s32)q ? p : q)
RA_VB(VMINUB, p < q ? p : q)
RA_VH(VMINUH, p < q ? p : q)
RA_VW(VMINUW, p < q ? p : q)
RA_VB(VMINSB, (s8)p < (s8)q ? p : q)
RA_VH(VMINSH, (s16)p < (s16)q ? p : q)
RA_VW(VMINSW, (s32)p < (s32)q ? p : q)
RA_VB(VAVGUB, ((u64)p + q + 1) >> 1)
RA_VH(VAVGUH, ((u64)p + q + 1) >> 1)
RA_VW(VAVGUW, ((u64)p + q + 1) >> 1)
RA_VB(VAVGSB, ((s64)(s8)p + (s8)q + 1) >> 1)
RA_VH(VAVGSH, ((s64)(s16)p + (s16)q + 1) >> 1)
RA_VW(VAVGSW, ((s64)(s32)p + (s32)q + 1) >> 1)

/* Turns and shifts of each by what the other register's has. */
RA_VB(VRLB, (u32)p << (q & 7) | (u32)p >> (8 - (q & 7)))
RA_VH(VRLH, (u32)p << (q & 15) | (u32)p >> (16 - (q & 15)))
RA_VW(VRLW, ROTL32(p, q))
RA_VB(VSLB, (u32)p << (q & 7))
RA_VH(VSLH, (u32)p << (q & 15))
RA_VW(VSLW, p << (q & 31))
RA_VB(VSRB, p >> (q & 7))
RA_VH(VSRH, p >> (q & 15))
RA_VW(VSRW, p >> (q & 31))
RA_VB(VSRAB, (s8)p >> (q & 7))
RA_VH(VSRAH, (s16)p >> (q & 15))
RA_VW(VSRAW, (s32)p >> (q & 31))
/* The whole register shifted by the bits, or by the bytes, its last byte says. */
RA_INLINE ra_v VSL(ra_v a, ra_v b) {
    u32 by = b.b[15] & 7;
    ra_v r = a;
    if (by) { r.d[0] = a.d[0] << by | a.d[1] >> (64 - by); r.d[1] = a.d[1] << by; }
    return r;
}
RA_INLINE ra_v VSR(ra_v a, ra_v b) {
    u32 by = b.b[15] & 7;
    ra_v r = a;
    if (by) { r.d[1] = a.d[1] >> by | a.d[0] << (64 - by); r.d[0] = a.d[0] >> by; }
    return r;
}
RA_VBN(VSLO, n + (b.b[15] >> 3 & 15) < 16 ? a.b[n + (b.b[15] >> 3 & 15)] : 0)
RA_VBN(VSRO, n >= (b.b[15] >> 3 & 15) ? a.b[n - (b.b[15] >> 3 & 15)] : 0)

RA_INLINE ra_v VAND(ra_v a, ra_v b) { ra_v r; r.d[0] = a.d[0] & b.d[0]; r.d[1] = a.d[1] & b.d[1]; return r; }
RA_INLINE ra_v VANDC(ra_v a, ra_v b) { ra_v r; r.d[0] = a.d[0] & ~b.d[0]; r.d[1] = a.d[1] & ~b.d[1]; return r; }
RA_INLINE ra_v VOR(ra_v a, ra_v b) { ra_v r; r.d[0] = a.d[0] | b.d[0]; r.d[1] = a.d[1] | b.d[1]; return r; }
RA_INLINE ra_v VXOR(ra_v a, ra_v b) { ra_v r; r.d[0] = a.d[0] ^ b.d[0]; r.d[1] = a.d[1] ^ b.d[1]; return r; }
RA_INLINE ra_v VNOR(ra_v a, ra_v b) { ra_v r; r.d[0] = ~(a.d[0] | b.d[0]); r.d[1] = ~(a.d[1] | b.d[1]); return r; }
/* The bits of the second where the third has a one, of the first where it has none. */
RA_INLINE ra_v VSEL(ra_v a, ra_v b, ra_v c) {
    ra_v r;
    r.d[0] = (a.d[0] & ~c.d[0]) | (b.d[0] & c.d[0]);
    r.d[1] = (a.d[1] & ~c.d[1]) | (b.d[1] & c.d[1]);
    return r;
}
/* The bytes of two registers that a third names, and those from a place on. */
RA_VB3(VPERM, (c.b[n] & 31) < 16 ? a.b[c.b[n] & 31] : b.b[(c.b[n] & 31) - 16])
RA_INLINE ra_v VSLDOI(ra_v a, ra_v b, u32 from) {
    ra_v r;
    for (u32 n = 0; n < 16; n++) r.b[n] = n + from < 16 ? a.b[n + from] : b.b[n + from - 16];
    return r;
}

/* Products of the odd and of the even, each twice as wide. */
RA_VHN(VMULOUB, (u32)a.b[2 * n + 1] * b.b[2 * n + 1])
RA_VHN(VMULEUB, (u32)a.b[2 * n] * b.b[2 * n])
RA_VHN(VMULOSB, (s32)a.sb[2 * n + 1] * b.sb[2 * n + 1])
RA_VHN(VMULESB, (s32)a.sb[2 * n] * b.sb[2 * n])
RA_VWN(VMULOUH, (u32)a.h[2 * n + 1] * b.h[2 * n + 1])
RA_VWN(VMULEUH, (u32)a.h[2 * n] * b.h[2 * n])
RA_VWN(VMULOSH, (s32)a.sh[2 * n + 1] * b.sh[2 * n + 1])
RA_VWN(VMULESH, (s32)a.sh[2 * n] * b.sh[2 * n])
/* Products with a third added, of halfwords and of the parts of a word. */
RA_VH3(VMHADDSHS, RA_S16((((s64)a.sh[n] * b.sh[n]) >> 15) + c.sh[n]))
RA_VH3(VMHRADDSHS, RA_S16((((s64)a.sh[n] * b.sh[n] + 0x4000) >> 15) + c.sh[n]))
RA_VH3(VMLADDUHM, (u32)a.h[n] * b.h[n] + c.h[n])
RA_VW3(VMSUMUBM, c.w[n] + (u32)a.b[4 * n] * b.b[4 * n] + (u32)a.b[4 * n + 1] * b.b[4 * n + 1] + (u32)a.b[4 * n + 2] * b.b[4 * n + 2]
                     + (u32)a.b[4 * n + 3] * b.b[4 * n + 3])
RA_VW3(VMSUMMBM, c.w[n] + (u32)((s32)a.sb[4 * n] * b.b[4 * n]) + (u32)((s32)a.sb[4 * n + 1] * b.b[4 * n + 1])
                     + (u32)((s32)a.sb[4 * n + 2] * b.b[4 * n + 2]) + (u32)((s32)a.sb[4 * n + 3] * b.b[4 * n + 3]))
RA_VW3(VMSUMUHM, c.w[n] + (u32)a.h[2 * n] * b.h[2 * n] + (u32)a.h[2 * n + 1] * b.h[2 * n + 1])
RA_VW3(VMSUMUHS, RA_U32((s64)c.w[n] + (s64)((u64)a.h[2 * n] * b.h[2 * n]) + (s64)((u64)a.h[2 * n + 1] * b.h[2 * n + 1])))
RA_VW3(VMSUMSHM, c.w[n] + (u32)((s32)a.sh[2 * n] * b.sh[2 * n]) + (u32)((s32)a.sh[2 * n + 1] * b.sh[2 * n + 1]))
RA_VW3(VMSUMSHS, RA_S32((s64)c.sw[n] + (s64)a.sh[2 * n] * b.sh[2 * n] + (s64)a.sh[2 * n + 1] * b.sh[2 * n + 1]))
/* Sums across a register, added to the other's. */
RA_VWN(VSUM4UBS, RA_U32((s64)b.w[n] + a.b[4 * n] + a.b[4 * n + 1] + a.b[4 * n + 2] + a.b[4 * n + 3]))
RA_VWN(VSUM4SBS, RA_S32((s64)b.sw[n] + a.sb[4 * n] + a.sb[4 * n + 1] + a.sb[4 * n + 2] + a.sb[4 * n + 3]))
RA_VWN(VSUM4SHS, RA_S32((s64)b.sw[n] + a.sh[2 * n] + a.sh[2 * n + 1]))
RA_VWN(VSUM2SWS, n % 2 ? RA_S32((s64)a.sw[n - 1] + a.sw[n] + b.sw[n]) : 0)
RA_VWN(VSUMSWS, n == 3 ? RA_S32((s64)b.sw[3] + a.sw[0] + a.sw[1] + a.sw[2] + a.sw[3]) : 0)

/* The halves of two registers, one of each in turn. */
RA_VBN(VMRGHB, n % 2 ? b.b[n / 2] : a.b[n / 2])
RA_VBN(VMRGLB, n % 2 ? b.b[8 + n / 2] : a.b[8 + n / 2])
RA_VHN(VMRGHH, n % 2 ? b.h[n / 2] : a.h[n / 2])
RA_VHN(VMRGLH, n % 2 ? b.h[4 + n / 2] : a.h[4 + n / 2])
RA_VWN(VMRGHW, n % 2 ? b.w[n / 2] : a.w[n / 2])
RA_VWN(VMRGLW, n % 2 ? b.w[2 + n / 2] : a.w[2 + n / 2])
/* One of a register's, or a small number, in all. */
RA_INLINE ra_v VSPLTB(ra_v b, u32 which) { ra_v r; for (int n = 0; n < 16; n++) r.b[n] = b.b[which & 15]; return r; }
RA_INLINE ra_v VSPLTH(ra_v b, u32 which) { ra_v r; for (int n = 0; n < 8; n++) r.h[n] = b.h[which & 7]; return r; }
RA_INLINE ra_v VSPLTW(ra_v b, u32 which) { ra_v r; for (int n = 0; n < 4; n++) r.w[n] = b.w[which & 3]; return r; }
RA_INLINE ra_v VSPLTISB(s32 value) { ra_v r; for (int n = 0; n < 16; n++) r.b[n] = (u8)value; return r; }
RA_INLINE ra_v VSPLTISH(s32 value) { ra_v r; for (int n = 0; n < 8; n++) r.h[n] = (u16)value; return r; }
RA_INLINE ra_v VSPLTISW(s32 value) { ra_v r; for (int n = 0; n < 4; n++) r.w[n] = (u32)value; return r; }
/* Two registers' made half as wide, cut or kept within the limits; one's half made twice as
   wide; and the same of pictures' points. */
RA_VBN(VPKUHUM, n < 8 ? a.h[n] : b.h[n - 8])
RA_VHN(VPKUWUM, n < 4 ? a.w[n] : b.w[n - 4])
RA_VBN(VPKUHUS, RA_U8((s64)(n < 8 ? a.h[n] : b.h[n - 8])))
RA_VHN(VPKUWUS, RA_U16((s64)(n < 4 ? a.w[n] : b.w[n - 4])))
RA_VBN(VPKSHUS, RA_U8((s64)(n < 8 ? a.sh[n] : b.sh[n - 8])))
RA_VHN(VPKSWUS, RA_U16((s64)(n < 4 ? a.sw[n] : b.sw[n - 4])))
RA_VBN(VPKSHSS, RA_S8((s64)(n < 8 ? a.sh[n] : b.sh[n - 8])))
RA_VHN(VPKSWSS, RA_S16((s64)(n < 4 ? a.sw[n] : b.sw[n - 4])))
RA_VH1(VUPKHSB, (s16)b.sb[n])
RA_VH1(VUPKLSB, (s16)b.sb[8 + n])
RA_VW1(VUPKHSH, (s32)b.sh[n])
RA_VW1(VUPKLSH, (s32)b.sh[4 + n])
RA_INLINE u32 ra_point(u32 point) { return (point >> 9 & 0x8000) | (point >> 9 & 0x7c00) | (point >> 6 & 0x3e0) | (point >> 3 & 0x1f); }
RA_INLINE u32 ra_wide_point(u32 point) {
    return (point & 0x8000 ? 0xff000000u : 0) | (point >> 10 & 31) << 16 | (point >> 5 & 31) << 8 | (point & 31);
}
RA_VHN(VPKPX, ra_point(n < 4 ? a.w[n] : b.w[n - 4]))
RA_VW1(VUPKHPX, ra_wide_point(b.h[n]))
RA_VW1(VUPKLPX, ra_wide_point(b.h[4 + n]))

/* Comparisons: all ones where it holds. The sixth field of the condition register has whether
   it held for all, 8, and for none, 2. */
RA_VB(VCMPEQUB, p == q ? 0xff : 0)
RA_VH(VCMPEQUH, p == q ? 0xffff : 0)
RA_VW(VCMPEQUW, p == q ? ~0u : 0)
RA_VB(VCMPGTUB, p > q ? 0xff : 0)
RA_VH(VCMPGTUH, p > q ? 0xffff : 0)
RA_VW(VCMPGTUW, p > q ? ~0u : 0)
RA_VB(VCMPGTSB, (s8)p > (s8)q ? 0xff : 0)
RA_VH(VCMPGTSH, (s16)p > (s16)q ? 0xffff : 0)
RA_VW(VCMPGTSW, (s32)p > (s32)q ? ~0u : 0)
RA_INLINE u64 VCR6(ra_v x) { return ((x.d[0] & x.d[1]) == ~0ull ? 8 : 0) | ((x.d[0] | x.d[1]) == 0 ? 2 : 0); }
/* Of the comparison with bounds, only that all are within them. */
RA_INLINE u64 VCR6B(ra_v x) { return (x.d[0] | x.d[1]) == 0 ? 2 : 0; }

/* The unit's numbers with fractions. It rounds to the nearest and raises nothing, whatever the
   mode of the other numbers with fractions says: that mode is put away around its arithmetic.
   A result of an operand that is no number is the first such operand, made quiet, and what is
   no number of itself is the unit's own. */
#define RA_VF_ENTER() double ra_mode = MFFS(); MTFSFI(6, 0); MTFSFI(7, 0)
#define RA_VF_LEAVE() MTFSF(255, ra_mode)
RA_INLINE int ra_none(u32 bits) { return (bits & 0x7fffffffu) > 0x7f800000u; }
RA_INLINE u32 ra_single(float result, u32 a, u32 b, u32 c) {
    union { float x; u32 bits; } of = { .x = result };
    if (ra_none(a)) return a | 0x00400000u;
    if (ra_none(b)) return b | 0x00400000u;
    if (ra_none(c)) return c | 0x00400000u;
    return ra_none(of.bits) ? 0x7fc00000u : of.bits;
}
/* A number made whole: to the nearest with a tie to the even, toward zero, up, or down. */
RA_INLINE float ra_whole(float x, int how) {
    union { float x; u32 bits; } of = { .x = x };
    u32 sign = of.bits & 0x80000000u;
    float whole, rest;
    if ((of.bits & 0x7fffffffu) >= 0x4b000000u) return x;
    whole = (float)(s32)x;
    rest = x - whole;
    if (rest < 0) rest = -rest;
    if (how == 0 && (rest > 0.5f || (rest == 0.5f && ((s32)whole & 1)))) whole += sign ? -1.0f : 1.0f;
    if (how == 2 && whole < x) whole += 1.0f;
    if (how == 3 && whole > x) whole -= 1.0f;
    of.x = whole;
    of.bits = (of.bits & 0x7fffffffu) | sign;
    return of.x;
}
#define RA_VF(NAME, result) RA_INLINE ra_v NAME(ra_v a, ra_v b) { ra_v r; RA_VF_ENTER(); \
    for (int n = 0; n < 4; n++) { float p = a.f[n], q = b.f[n]; r.w[n] = ra_single((result), a.w[n], b.w[n], 0); } RA_VF_LEAVE(); return r; }
#define RA_VF1(NAME, result) RA_INLINE ra_v NAME(ra_v b) { ra_v r; RA_VF_ENTER(); \
    for (int n = 0; n < 4; n++) { float q = b.f[n]; r.w[n] = ra_single((result), b.w[n], 0, 0); } RA_VF_LEAVE(); return r; }
#define RA_VF3(NAME, result) RA_INLINE ra_v NAME(ra_v a, ra_v b, ra_v c) { ra_v r; RA_VF_ENTER(); \
    for (int n = 0; n < 4; n++) { float p = a.f[n], q = b.f[n], s = c.f[n]; r.w[n] = ra_single((result), a.w[n], b.w[n], c.w[n]); } RA_VF_LEAVE(); return r; }
#define RA_VFC(NAME, result) RA_INLINE ra_v NAME(ra_v a, ra_v b) { ra_v r; RA_VF_ENTER(); \
    for (int n = 0; n < 4; n++) { float p = a.f[n], q = b.f[n]; r.w[n] = (u32)(result); } RA_VF_LEAVE(); return r; }
RA_VF(VADDFP, p + q)
RA_VF(VSUBFP, p - q)
RA_VF(VMAXFP, p > q || (p == q && b.w[n] >> 31) ? p : q)
RA_VF(VMINFP, p < q || (p == q && a.w[n] >> 31) ? p : q)
RA_VF3(VMADDFP, __builtin_fmaf(p, s, q))
RA_VF3(VNMSUBFP, -__builtin_fmaf(p, s, -q))
RA_VF1(VRFIN, ra_whole(q, 0))
RA_VF1(VRFIZ, ra_whole(q, 1))
RA_VF1(VRFIP, ra_whole(q, 2))
RA_VF1(VRFIM, ra_whole(q, 3))
RA_VFC(VCMPEQFP, p == q ? ~0u : 0)
RA_VFC(VCMPGEFP, p >= q ? ~0u : 0)
RA_VFC(VCMPGTFP, p > q ? ~0u : 0)
RA_VFC(VCMPBFP, (u32)!(p <= q) << 31 | (u32)!(p >= -q) << 30)
/* Whole numbers as numbers with fractions, over a power of two, and back, kept within the
   limits: what is no number is nought. */
RA_INLINE ra_v VCFUX(ra_v b, u32 power) {
    ra_v r;
    RA_VF_ENTER();
    for (int n = 0; n < 4; n++) r.f[n] = (float)((double)b.w[n] / (double)(1u << (power & 31)));
    RA_VF_LEAVE();
    return r;
}
RA_INLINE ra_v VCFSX(ra_v b, u32 power) {
    ra_v r;
    RA_VF_ENTER();
    for (int n = 0; n < 4; n++) r.f[n] = (float)((double)b.sw[n] / (double)(1u << (power & 31)));
    RA_VF_LEAVE();
    return r;
}
RA_INLINE ra_v VCTUXS(ra_v b, u32 power) {
    ra_v r;
    RA_VF_ENTER();
    for (int n = 0; n < 4; n++) {
        double scaled = (double)b.f[n] * (double)(1u << (power & 31));
        if (ra_none(b.w[n])) { r.w[n] = 0; continue; }
        if (scaled < -1.0) scaled = -1.0;
        if (scaled > 4.3e9) scaled = 4.3e9;
        r.w[n] = RA_U32((s64)scaled);
    }
    RA_VF_LEAVE();
    return r;
}
RA_INLINE ra_v VCTSXS(ra_v b, u32 power) {
    ra_v r;
    RA_VF_ENTER();
    for (int n = 0; n < 4; n++) {
        double scaled = (double)b.f[n] * (double)(1u << (power & 31));
        if (ra_none(b.w[n])) { r.w[n] = 0; continue; }
        if (scaled < -2.2e9) scaled = -2.2e9;
        if (scaled > 2.2e9) scaled = 2.2e9;
        r.w[n] = RA_S32((s64)scaled);
    }
    RA_VF_LEAVE();
    return r;
}
/* What the unit only estimates is its own instruction's to say. */
#define RA_V1(text, x) ({ ra_v ra_got = (x); __asm__ volatile("lvx 0,0,%0\n\t" text " 0,0\n\tstvx 0,0,%0" : : "b"((u64)&ra_got) : "v0", "memory"); ra_got; })
#define VREFP(x) RA_V1("vrefp", x)
#define VRSQRTEFP(x) RA_V1("vrsqrtefp", x)
#define VEXPTEFP(x) RA_V1("vexptefp", x)
#define VLOGEFP(x) RA_V1("vlogefp", x)

/* The unit's loads and stores. A whole register is read and written where its sixteen bytes
   start, whatever the address says of the place within them. */
RA_INLINE ra_v LVX(u64 at) { ra_v r; at &= ~15ull; r.d[0] = U64(at); r.d[1] = U64(at + 8); return r; }
RA_INLINE void STVX(ra_v x, u64 at) { at &= ~15ull; U64(at) = x.d[0]; U64(at + 8) = x.d[1]; }
RA_INLINE void STVEBX(ra_v x, u64 at) { U8(at) = x.b[at & 15]; }
RA_INLINE void STVEHX(ra_v x, u64 at) { U16(at & ~1ull) = x.h[(at & 15) >> 1]; }
RA_INLINE void STVEWX(ra_v x, u64 at) { U32(at & ~3ull) = x.w[(at & 15) >> 2]; }
/* What turns a register by an address's place within sixteen bytes, to the left and to the right. */
RA_INLINE ra_v LVSL(u64 at) { ra_v r; for (int n = 0; n < 16; n++) r.b[n] = (u8)((at & 15) + n); return r; }
RA_INLINE ra_v LVSR(u64 at) { ra_v r; for (int n = 0; n < 16; n++) r.b[n] = (u8)(16 - (at & 15) + n); return r; }
/* The bytes from an address to the end of its sixteen, at the register's start; and those from
   the sixteen's start up to the address, at the register's end. */
RA_INLINE ra_v LVLX(u64 at) { ra_v r = VZERO(); u64 within = at & 15; for (u64 n = 0; n < 16 - within; n++) r.b[n] = U8(at + n); return r; }
RA_INLINE ra_v LVRX(u64 at) { ra_v r = VZERO(); u64 within = at & 15; for (u64 n = 0; n < within; n++) r.b[16 - within + n] = U8(at - within + n); return r; }
RA_INLINE void STVLX(ra_v x, u64 at) { u64 within = at & 15; for (u64 n = 0; n < 16 - within; n++) U8(at + n) = x.b[n]; }
RA_INLINE void STVRX(ra_v x, u64 at) { u64 within = at & 15; for (u64 n = 0; n < within; n++) U8(at - within + n) = x.b[16 - within + n]; }

/* prototypes */
