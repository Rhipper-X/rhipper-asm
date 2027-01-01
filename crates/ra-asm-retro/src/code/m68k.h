/* The 68000 for a host's compiler: the registers, the flags and what the statements of the C call.
 * `ras rebuild` does not read this file. */
#pragma once
#include "retro.h"

/* A register is 32 bits: D0 is all of it, D0w its low 16 and D0b its low 8. */
typedef union { uint32_t l; uint16_t w; uint8_t b; } Reg;
extern Reg dr[8], ar[8];
extern bool X, N, Z, V, C;
#define D0 dr[0].l
#define D1 dr[1].l
#define D2 dr[2].l
#define D3 dr[3].l
#define D4 dr[4].l
#define D5 dr[5].l
#define D6 dr[6].l
#define D7 dr[7].l
#define D0w dr[0].w
#define D1w dr[1].w
#define D2w dr[2].w
#define D3w dr[3].w
#define D4w dr[4].w
#define D5w dr[5].w
#define D6w dr[6].w
#define D7w dr[7].w
#define D0b dr[0].b
#define D1b dr[1].b
#define D2b dr[2].b
#define D3b dr[3].b
#define D4b dr[4].b
#define D5b dr[5].b
#define D6b dr[6].b
#define D7b dr[7].b
#define A0 ar[0].l
#define A1 ar[1].l
#define A2 ar[2].l
#define A3 ar[3].l
#define A4 ar[4].l
#define A5 ar[5].l
#define A6 ar[6].l
#define A7 ar[7].l
#define A0w ar[0].w
#define A1w ar[1].w
#define A2w ar[2].w
#define A3w ar[3].w
#define A4w ar[4].w
#define A5w ar[5].w
#define A6w ar[6].w
#define A7w ar[7].w

/* The memory: 8, 16 or 32 bits at an address. A value of several bytes is kept here in the host's
 * order, and not with the high byte first as the processor has it. POST is at a register that goes
 * on past it, PRE at one that goes back first; a byte moves the stack by two. */
uint8_t *mem_at(uint32_t address);
typedef struct __attribute__((packed)) { uint16_t v; } Two;
typedef struct __attribute__((packed)) { uint32_t v; } Four;
#define M8(address) (*mem_at((uint32_t)(address)))
#define M16(address) (((Two *)mem_at((uint32_t)(address)))->v)
#define M32(address) (((Four *)mem_at((uint32_t)(address)))->v)
static inline uint32_t post_(uint32_t *r, uint32_t step) { uint32_t at = *r; *r += step; return at; }
static inline uint32_t pre_(uint32_t *r, uint32_t step) { return *r -= step; }
#define STEP8_(r) (&(r) == &A7 ? 2u : 1u)
#define POST8(r) M8(post_(&(r), STEP8_(r)))
#define POST16(r) M16(post_(&(r), 2))
#define POST32(r) M32(post_(&(r), 4))
#define PRE8(r) M8(pre_(&(r), STEP8_(r)))
#define PRE16(r) M16(pre_(&(r), 2))
#define PRE32(r) M32(pre_(&(r), 4))

/* A value with its sign. */
#define S8(value) ((int8_t)(value))
#define S16(value) ((int16_t)(value))
#define S32(value) ((int32_t)(value))
#define SIGNED(r) _Generic((r), uint8_t: (int8_t)(r), uint16_t: (int16_t)(r), default: (int32_t)(r))

static inline uint32_t mask_(unsigned size) { return size == 4 ? 0xffffffffu : (1u << size * 8) - 1; }
static inline uint32_t top_(unsigned size) { return 1u << (size * 8 - 1); }

/* The flags of a value that is moved, and the value. */
static inline uint32_t test_(uint32_t v, unsigned size) {
    v &= mask_(size);
    N = (v & top_(size)) != 0; Z = v == 0; V = 0; C = 0;
    return v;
}
#define TEST8(v) ((uint8_t)test_((uint8_t)(v), 1))
#define TEST16(v) ((uint16_t)test_((uint16_t)(v), 2))
#define TEST32(v) test_((uint32_t)(v), 4)
#define TST8(v) ((void)TEST8(v))
#define TST16(v) ((void)TEST16(v))
#define TST32(v) ((void)TEST32(v))

/* With `keep`, a result of zero leaves the zero flag as it is: the sum goes on from another. */
static inline uint32_t add_(uint32_t a, uint32_t b, uint32_t x, unsigned size, bool keep) {
    uint64_t all = (uint64_t)a + b + x;
    uint32_t out = (uint32_t)all & mask_(size);
    C = X = all > mask_(size);
    V = (~(a ^ b) & (a ^ out) & top_(size)) != 0;
    N = (out & top_(size)) != 0;
    if (!keep || out) Z = out == 0;
    return out;
}
static inline uint32_t sub_(uint32_t a, uint32_t b, uint32_t x, unsigned size, bool keep, bool extend) {
    uint32_t out = (a - b - x) & mask_(size);
    C = (uint64_t)b + x > a;
    if (extend) X = C;
    V = ((a ^ b) & (a ^ out) & top_(size)) != 0;
    N = (out & top_(size)) != 0;
    if (!keep || out) Z = out == 0;
    return out;
}

/* The second operand is read first, as the processor does. */
#define ARITH_(dst, src, how) \
    do { __typeof__(dst) s_ = (__typeof__(dst))(src), *d_ = &(dst); *d_ = (__typeof__(dst))(how); } while (0)
#define UNARY_(dst, how) do { __typeof__(dst) *d_ = &(dst); *d_ = (__typeof__(dst))(how); } while (0)
#define MOVE(dst, src) do { __typeof__(dst) s_ = (__typeof__(dst))(src); (dst) = s_; test_(s_, sizeof s_); } while (0)
#define ADD(dst, src) ARITH_(dst, src, add_(*d_, s_, 0, sizeof *d_, 0))
#define SUB(dst, src) ARITH_(dst, src, sub_(*d_, s_, 0, sizeof *d_, 0, 1))
#define ADDX(dst, src) ARITH_(dst, src, add_(*d_, s_, X, sizeof *d_, 1))
#define SUBX(dst, src) ARITH_(dst, src, sub_(*d_, s_, X, sizeof *d_, 1, 1))
#define AND(dst, src) ARITH_(dst, src, test_(*d_ & s_, sizeof *d_))
#define OR(dst, src) ARITH_(dst, src, test_(*d_ | s_, sizeof *d_))
#define EOR(dst, src) ARITH_(dst, src, test_(*d_ ^ s_, sizeof *d_))
#define CMP_(type, a, b) do { type b_ = (type)(b), a_ = (type)(a); sub_(a_, b_, 0, sizeof a_, 0, 0); } while (0)
#define CMP8(a, b) CMP_(uint8_t, a, b)
#define CMP16(a, b) CMP_(uint16_t, a, b)
#define CMP32(a, b) CMP_(uint32_t, a, b)
#define CLR(dst) do { (dst) = 0; test_(0, 1); } while (0)
#define NEG(dst) UNARY_(dst, sub_(0, *d_, 0, sizeof *d_, 0, 1))
#define NEGX(dst) UNARY_(dst, sub_(0, *d_, X, sizeof *d_, 1, 1))
#define NOT(dst) UNARY_(dst, test_(~(uint32_t)*d_, sizeof *d_))
/* The low half of a part with its sign in all of the part, and the halves of a register changed. */
#define EXT(r) \
    do { if (sizeof(r) == 2) (r) = (__typeof__(r))(int8_t)(r); else (r) = (__typeof__(r))(int16_t)(r); test_((r), sizeof(r)); } while (0)
#define SWAP(r) do { (r) = (r) << 16 | (r) >> 16; test_((r), 4); } while (0)
#define EXG(a, b) do { uint32_t t_ = (a); (a) = (b); (b) = t_; } while (0)
#define LOAD(a, v) do { uint32_t v_ = (uint32_t)(v); (a) = v_; } while (0)
#define ADDA(a, v) do { uint32_t v_ = (uint32_t)(v); (a) += v_; } while (0)
#define SUBA(a, v) do { uint32_t v_ = (uint32_t)(v); (a) -= v_; } while (0)

/* The shifts: by their kind, 0 to 7, in the order of the names below. */
static inline uint32_t shift_(unsigned kind, uint32_t v, uint32_t count, unsigned size) {
    uint32_t mask = mask_(size), top = top_(size);
    bool left = kind & 1, carry = kind >> 1 == 2 && X, over = false;
    v &= mask;
    for (uint32_t i = 0; i < count; i++) {
        uint32_t x = X, fill, now;
        carry = (v & (left ? top : 1)) != 0;
        switch (kind >> 1) {
        case 0: fill = left ? 0 : v & top; break;
        case 1: fill = 0; break;
        case 2: fill = x * (left ? 1 : top); break;
        default: fill = carry * (left ? 1 : top); break;
        }
        now = (left ? v << 1 & mask : v >> 1) | fill;
        over |= ((now ^ v) & top) != 0;
        v = now;
        if (kind >> 1 != 3) X = carry;
    }
    test_(v, size);
    C = carry;
    V = over && kind == 1;
    return v;
}
#define SHIFT_(kind, dst, count) \
    do { uint32_t n_ = (uint32_t)(count) & 63; __typeof__(dst) *d_ = &(dst); *d_ = (__typeof__(dst))shift_(kind, *d_, n_, sizeof *d_); } while (0)
#define ASR(dst, count) SHIFT_(0, dst, count)
#define ASL(dst, count) SHIFT_(1, dst, count)
#define LSR(dst, count) SHIFT_(2, dst, count)
#define LSL(dst, count) SHIFT_(3, dst, count)
#define ROXR(dst, count) SHIFT_(4, dst, count)
#define ROXL(dst, count) SHIFT_(5, dst, count)
#define ROR(dst, count) SHIFT_(6, dst, count)
#define ROL(dst, count) SHIFT_(7, dst, count)

/* A bit of a register, of its 32, or of a byte. */
#define BTST(value, n) ((void)(Z = !((value) >> ((n) % (sizeof(value) * 8)) & 1)))
#define BIT_(dst, n, how) \
    do { __typeof__(dst) *d_ = &(dst), b_ = (__typeof__(dst))1 << ((n) % (sizeof(dst) * 8)); Z = !(*d_ & b_); *d_ = how; } while (0)
#define BCHG(dst, n) BIT_(dst, n, *d_ ^ b_)
#define BCLR(dst, n) BIT_(dst, n, *d_ & ~b_)
#define BSET(dst, n) BIT_(dst, n, *d_ | b_)
#define TAS(dst) do { uint8_t *d_ = &(dst); test_(*d_, 1); *d_ |= 0x80; } while (0)
#define SCC(dst, cond) ((dst) = (cond) ? 0xff : 0)
/* What a loop goes on by: the count goes down unless the condition ends it. */
#define LOOP_UNLESS(cond, r) ((cond) ? 0 : (r)-- != 0)

static inline void mulu_(uint32_t *r, uint16_t by) { *r = test_((*r & 0xffff) * by, 4); }
static inline void muls_(uint32_t *r, int16_t by) { *r = test_((uint32_t)((int16_t)*r * by), 4); }
void DIVIDE_BY_ZERO(void);
static inline void divu_(uint32_t *r, uint16_t by) {
    if (!by) { DIVIDE_BY_ZERO(); return; }
    uint32_t quotient = *r / by;
    if (quotient > 0xffff) { V = N = 1; C = 0; return; }
    *r = (*r % by) << 16 | quotient;
    test_(quotient, 2);
}
static inline void divs_(uint32_t *r, int16_t by) {
    if (!by) { DIVIDE_BY_ZERO(); return; }
    int64_t a = (int32_t)*r, quotient = a / by;
    if (quotient != (int16_t)quotient) { V = N = 1; C = 0; return; }
    *r = ((uint32_t)(a % by) & 0xffff) << 16 | ((uint32_t)quotient & 0xffff);
    test_((uint32_t)quotient, 2);
}
#define MULU(r, v) do { uint16_t v_ = (uint16_t)(v); mulu_(&(r), v_); } while (0)
#define MULS(r, v) do { uint16_t v_ = (uint16_t)(v); muls_(&(r), (int16_t)v_); } while (0)
#define DIVU(r, v) do { uint16_t v_ = (uint16_t)(v); divu_(&(r), v_); } while (0)
#define DIVS(r, v) do { uint16_t v_ = (uint16_t)(v); divs_(&(r), (int16_t)v_); } while (0)

/* Sums of two decimal digits to a byte. */
static inline uint8_t decimal_(int a, int b, bool minus) {
    int low, high;
    bool carry;
    if (minus) {
        low = (a & 15) - (b & 15) - X; high = (a >> 4) - (b >> 4);
        if (low < 0) { low += 10; high--; }
        carry = high < 0;
        if (carry) high += 10;
    } else {
        low = (a & 15) + (b & 15) + X; high = (a >> 4) + (b >> 4);
        if (low > 9) { low -= 10; high++; }
        carry = high > 9;
        if (carry) high -= 10;
    }
    uint8_t out = (uint8_t)(high * 16 + low);
    C = X = carry;
    if (out) Z = 0;
    return out;
}
#define ABCD(dst, src) ARITH_(dst, src, decimal_(*d_, s_, 0))
#define SBCD(dst, src) ARITH_(dst, src, decimal_(*d_, s_, 1))
#define NBCD(dst) UNARY_(dst, decimal_(0, *d_, 1))

/* Every other byte from an address, the high one first. */
#define MOVEP_LOAD(r, address) \
    do { uint32_t a_ = (address), v_ = 0; for (unsigned i_ = 0; i_ < sizeof(r); i_++) v_ = v_ << 8 | M8(a_ + i_ * 2); (r) = (__typeof__(r))v_; } while (0)
#define MOVEP_SAVE(address, r) \
    do { uint32_t a_ = (address); for (unsigned i_ = 0; i_ < sizeof(r); i_++) M8(a_ + i_ * 2) = (uint8_t)((r) >> (sizeof(r) - 1 - i_) * 8); } while (0)

/* The stack, and the registers of a list: bit 0 is D0 and bit 15 is A7, and the other way around
 * where they are pushed. Halves come back with their sign. */
#define PUSH32(v) do { uint32_t v_ = (v); A7 -= 4; M32(A7) = v_; } while (0)
#define LINK(r, n) do { uint32_t v_ = (r); A7 -= 4; M32(A7) = v_; (r) = A7; A7 += (uint32_t)(int16_t)(n); } while (0)
#define UNLK(r) do { A7 = (r); uint32_t v_ = M32(A7); A7 += 4; (r) = v_; } while (0)
static inline uint32_t *reg_(unsigned n) { return n < 8 ? &dr[n].l : &ar[n - 8].l; }
static inline void put_(uint32_t at, unsigned size, uint32_t v) { if (size == 2) M16(at) = (uint16_t)v; else M32(at) = v; }
static inline uint32_t get_(uint32_t at, unsigned size) { return size == 2 ? (uint32_t)(int16_t)M16(at) : M32(at); }
static inline void push_all_(uint32_t *r, uint16_t list, unsigned size) {
    uint32_t at = *r;
    for (unsigned n = 0; n < 16; n++) if (list >> n & 1) { at -= size; put_(at, size, *reg_(15 - n)); }
    *r = at;
}
static inline void save_all_(uint32_t at, uint16_t list, unsigned size) {
    for (unsigned n = 0; n < 16; n++) if (list >> n & 1) { put_(at, size, *reg_(n)); at += size; }
}
static inline uint32_t load_all_(uint32_t at, uint16_t list, unsigned size) {
    for (unsigned n = 0; n < 16; n++) if (list >> n & 1) { *reg_(n) = get_(at, size); at += size; }
    return at;
}
#define PUSH_ALL16(r, list) push_all_(&(r), list, 2)
#define PUSH_ALL32(r, list) push_all_(&(r), list, 4)
#define SAVE_ALL16(address, list) save_all_(address, list, 2)
#define SAVE_ALL32(address, list) save_all_(address, list, 4)
#define LOAD_ALL16(address, list) ((void)load_all_(address, list, 2))
#define LOAD_ALL32(address, list) ((void)load_all_(address, list, 4))
#define POP_ALL16(r, list) ((r) = load_all_(r, list, 2))
#define POP_ALL32(r, list) ((r) = load_all_(r, list, 4))

/* The flags as the low byte of the status register, which is the program's to keep. */
static inline uint8_t CCR(void) { return (uint8_t)(X << 4 | N << 3 | Z << 2 | V << 1 | C); }
static inline void SET_CCR(unsigned v) { X = v >> 4 & 1; N = v >> 3 & 1; Z = v >> 2 & 1; V = v >> 1 & 1; C = v & 1; }
uint16_t SR(void);
void SET_SR(uint16_t value);
#define GET_SR(dst) ((dst) = SR())
uint32_t USP(void);
void PUT_USP(uint32_t value);
#define SET_USP(r) PUT_USP(r)
#define GET_USP(r) ((r) = USP())

#define NOP() ((void)0)
#define RETURN_IRQ() return
#define RETURN_CCR() return
void STOP(uint16_t status);
void RESET(void);
void TRAP(int number);
void ILLEGAL(void);
void OVERFLOWED(void);
void OUT_OF_BOUNDS(void);
#define TRAPV() do { if (V) OVERFLOWED(); } while (0)
#define CHK(r, bound) do { int16_t b_ = (int16_t)(bound), v_ = (int16_t)(r); if (v_ < 0 || v_ > b_) { N = v_ < 0; OUT_OF_BOUNDS(); } } while (0)
