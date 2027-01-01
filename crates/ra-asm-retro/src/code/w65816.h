/* The 65816 of the Super Nintendo for a host's compiler: the registers, the flags and what the
 * statements of the C call. `ras rebuild` does not read this file.
 *
 * The registers are 16 bits wide, and AL, XL and YL are their low halves. REP(0x20) makes the
 * instructions on A work on all of it and SEP(0x20) on AL alone; 0x10 does the same to X and Y,
 * whose high halves are zero while they are narrow. The statements say which they are. */
#pragma once
#include "retro.h"

typedef union { uint16_t all; uint8_t low; } Half;
extern Half a_, x_, y_, s_;
extern uint16_t DP;
extern uint8_t DB, PB;
extern bool N, V, DEC, I, Z, C, NARROW_A, NARROW_X, OLD;
#define A a_.all
#define AL a_.low
#define X x_.all
#define XL x_.low
#define Y y_.all
#define YL y_.low
#define S s_.all
#define SL s_.low

/* The memory: a place of the 24-bit addresses (U), of the data bank (B), of the program's (P) and of
 * the page at DP (D). */
uint8_t *byte_at(uint32_t address);
typedef struct __attribute__((packed)) { uint16_t v; } Two;
#define U8(address) (*byte_at((uint32_t)(address)))
#define U16(address) (((Two *)byte_at((uint32_t)(address)))->v)
#define U24(address) (U16(address) | (uint32_t)U8((address) + 2) << 16)
#define B8(address) U8(((uint32_t)DB << 16) + (address))
#define B16(address) U16(((uint32_t)DB << 16) + (address))
#define P16(address) U16((uint32_t)PB << 16 | (uint16_t)(address))
#define D8(address) U8((uint16_t)(DP + (address)))
#define D16(address) U16((uint16_t)(DP + (address)))
#define D24(address) U24((uint16_t)(DP + (address)))
#define HERE(address) (address)
#define SIGNED(v) _Generic((v), uint8_t: (int8_t)(v), default: (int16_t)(v))

/* The zero and sign flags of a value, and the value. */
static inline uint8_t NZ8(uint8_t v) { Z = v == 0; N = v >> 7; return v; }
static inline uint16_t NZ16(uint16_t v) { Z = v == 0; N = v >> 15; return v; }

static inline uint32_t sum(uint32_t a, uint32_t v, int bits, bool minus) {
    uint32_t out = 0, carry = C, top = 1u << (bits - 1);
    if (minus) v ^= bits == 8 ? 0xff : 0xffff;
    if (!DEC) {
        out = a + v + carry;
        V = (~(a ^ v) & (a ^ out) & top) != 0;
    } else {
        for (int at = 0; at < bits; at += 4) {
            uint32_t digit = (a >> at & 15) + (v >> at & 15) + carry;
            if (at + 4 == bits) V = (~(a ^ v) & (a ^ (out | digit << at)) & top) != 0;
            if (minus) {
                carry = digit > 15;
                if (!carry) digit -= 6;
            } else {
                if (digit > 9) digit += 6;
                carry = digit > 15;
            }
            out |= (digit & 15) << at;
        }
        out |= carry << bits;
    }
    C = out >> bits & 1;
    return out;
}
static inline void ADC8(uint8_t v) { AL = NZ8((uint8_t)sum(AL, v, 8, 0)); }
static inline void SBC8(uint8_t v) { AL = NZ8((uint8_t)sum(AL, v, 8, 1)); }
static inline void ADC16(uint16_t v) { A = NZ16((uint16_t)sum(A, v, 16, 0)); }
static inline void SBC16(uint16_t v) { A = NZ16((uint16_t)sum(A, v, 16, 1)); }

static inline void cmp8(uint8_t a, uint8_t v) { C = a >= v; NZ8((uint8_t)(a - v)); }
static inline void cmp16(uint16_t a, uint16_t v) { C = a >= v; NZ16((uint16_t)(a - v)); }
#define CMP(a, v) _Generic((a), uint8_t: cmp8, default: cmp16)(a, v)
static inline void BIT8(uint8_t v) { Z = (AL & v) == 0; N = v >> 7; V = v >> 6 & 1; }
static inline void BIT16(uint16_t v) { Z = (A & v) == 0; N = v >> 15; V = v >> 14 & 1; }
#define BIT_Z8(v) (Z = (AL & (v)) == 0)
#define BIT_Z16(v) (Z = (A & (v)) == 0)

/* Shifts of a place, by way of the carry: how wide it is, the place says. */
static inline uint32_t turned(uint32_t v, int bits, bool left, bool in) {
    bool c = left ? v >> (bits - 1) & 1 : v & 1;
    v = left ? v << 1 | in : v >> 1 | (uint32_t)in << (bits - 1);
    if (bits == 8) NZ8((uint8_t)v); else NZ16((uint16_t)v);
    C = c;
    return v;
}
#define TURN(place, left, in) do { __typeof__(place) *at_ = &(place); *at_ = (__typeof__(place))turned(*at_, sizeof *at_ * 8, left, in); } while (0)
#define ASL(place) TURN(place, 1, 0)
#define LSR(place) TURN(place, 0, 0)
#define ROL(place) TURN(place, 1, C)
#define ROR(place) TURN(place, 0, C)
#define MASK(at) (__typeof__(*(at)))(sizeof *(at) == 1 ? AL : A)
#define TSB(place) do { __typeof__(place) *at_ = &(place); Z = (*at_ & MASK(at_)) == 0; *at_ |= MASK(at_); } while (0)
#define TRB(place) do { __typeof__(place) *at_ = &(place); Z = (*at_ & MASK(at_)) == 0; *at_ &= (__typeof__(place))~MASK(at_); } while (0)

static inline void PUSH8(uint8_t v) { U8(S) = v; S--; }
static inline void PUSH16(uint16_t v) { PUSH8(v >> 8); PUSH8((uint8_t)v); }
static inline uint8_t PULL8(void) { S++; return U8(S); }
static inline uint16_t PULL16(void) { uint8_t low = PULL8(); return (uint16_t)(low | PULL8() << 8); }
static inline uint8_t FLAGS(void) {
    return (uint8_t)(N << 7 | V << 6 | NARROW_A << 5 | NARROW_X << 4 | DEC << 3 | I << 2 | Z << 1 | C);
}
static inline void SET_FLAGS(uint8_t p) {
    N = p >> 7; V = p >> 6 & 1; DEC = p >> 3 & 1; I = p >> 2 & 1; Z = p >> 1 & 1; C = p & 1;
    NARROW_A = p >> 5 & 1;
    NARROW_X = p >> 4 & 1;
    if (NARROW_X) { X &= 0xff; Y &= 0xff; }
}
#define REP(bits) SET_FLAGS((uint8_t)(FLAGS() & ~(bits)))
#define SEP(bits) SET_FLAGS((uint8_t)(FLAGS() | (bits)))
void SWAP_CE(void);
static inline void SWAP_A(void) { A = (uint16_t)(A << 8 | A >> 8); NZ8(AL); }

static inline void copy(uint8_t to, uint8_t from, int by) {
    DB = to;
    do {
        U8((uint32_t)to << 16 | Y) = U8((uint32_t)from << 16 | X);
        X += by;
        Y += by;
        if (NARROW_X) { X &= 0xff; Y &= 0xff; }
    } while (A-- != 0);
}
/* A bank to, a bank from: A and one more bytes, from X to Y. */
#define COPY(to, from) copy(to, from, 1)
#define COPY_DOWN(to, from) copy(to, from, -1)

#define NOP() ((void)0)
#define RETURN_LONG() return
#define RETURN_IRQ() return
void WAIT(void);
void STOP(void);
void BRK(uint8_t number);
void COP(uint8_t number);
void WDM(uint8_t number);
