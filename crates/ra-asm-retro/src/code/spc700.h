/* The SPC700, the Super Nintendo's sound processor, for a host's compiler: the registers, the flags
 * and what the statements of the C call. `ras rebuild` does not read this file. */
#pragma once
#include "retro.h"

typedef union { uint16_t both; struct { uint8_t low, high; } half; } Both;
extern Both ya;
extern uint8_t X, SP;
extern bool N, V, P, BREAK, HC, I, Z, C;
#define YA ya.both
#define A ya.half.low
#define Y ya.half.high

/* The memory: a byte or a pair at an address, and in the direct page, which P puts at 0 or 0x100.
 * P16 is an address there: one in the last byte goes on in the first. (A pair of D16 there does the
 * same in the processor, and not here.) */
uint8_t *byte_at(uint16_t address);
typedef struct __attribute__((packed)) { uint16_t v; } Two;
#define U8(address) (*byte_at((uint16_t)(address)))
#define U16(address) (((Two *)byte_at((uint16_t)(address)))->v)
#define D8(address) U8(P << 8 | (uint8_t)(address))
#define D16(address) U16(P << 8 | (uint8_t)(address))
#define P16(address) ((uint16_t)(D8(address) | D8((address) + 1) << 8))
#define S8(value) ((int8_t)(value))

/* The zero and sign flags of a value, and the value. */
static inline uint8_t NZ(uint8_t v) { Z = v == 0; N = v >> 7; return v; }
static inline uint16_t NZ16(uint16_t v) { Z = v == 0; N = v >> 15; return v; }

static inline uint8_t add(uint8_t a, uint8_t v, bool c) {
    int all = a + v + c;
    uint8_t out = (uint8_t)all;
    V = (~(a ^ v) & (a ^ out)) >> 7 & 1;
    HC = (a ^ v ^ out) >> 4 & 1;
    C = all > 0xff;
    return NZ(out);
}
#define ADC(place, v) do { uint8_t v_ = (v), *at_ = &(place); *at_ = add(*at_, v_, C); } while (0)
#define SBC(place, v) do { uint8_t v_ = (uint8_t)~(v), *at_ = &(place); *at_ = add(*at_, v_, C); } while (0)
static inline void CMP(uint8_t a, uint8_t v) { C = a >= v; NZ((uint8_t)(a - v)); }
static inline void add_ya(uint16_t v, bool c) { A = add(A, (uint8_t)v, c); Y = add(Y, v >> 8, C); NZ16(YA); }
#define ADD_YA(v) add_ya(v, 0)
#define SUB_YA(v) add_ya((uint16_t)~(v), 1)
static inline void CMP_YA(uint16_t v) { C = YA >= v; NZ16((uint16_t)(YA - v)); }

static inline uint8_t asl(uint8_t v) { C = v >> 7; return NZ((uint8_t)(v << 1)); }
static inline uint8_t lsr(uint8_t v) { C = v & 1; return NZ(v >> 1); }
static inline uint8_t rol(uint8_t v) { bool c = C; C = v >> 7; return NZ((uint8_t)(v << 1 | c)); }
static inline uint8_t ror(uint8_t v) { bool c = C; C = v & 1; return NZ((uint8_t)(v >> 1 | c << 7)); }
#define CHANGE(place, how) do { uint8_t *at_ = &(place); *at_ = how(*at_); } while (0)
#define ASL(place) CHANGE(place, asl)
#define LSR(place) CHANGE(place, lsr)
#define ROL(place) CHANGE(place, rol)
#define ROR(place) CHANGE(place, ror)
#define TSB(place) do { uint8_t *at_ = &(place); NZ((uint8_t)(A - *at_)); *at_ |= A; } while (0)
#define TRB(place) do { uint8_t *at_ = &(place); NZ((uint8_t)(A - *at_)); *at_ &= (uint8_t)~A; } while (0)

/* A comparison that leaves the flags as they are. */
#define DIFFERS(a, b) ((a) != (b))
#define BIT(value, n) ((value) >> (n) & 1)
#define SET_BIT(place, n) ((place) |= 1 << (n))
#define CLEAR_BIT(place, n) ((place) &= (uint8_t)~(1 << (n)))
#define PUT_BIT(place, n, bit) do { uint8_t *at_ = &(place); *at_ = (uint8_t)((*at_ & ~(1 << (n))) | (bit) << (n)); } while (0)
#define FLIP_BIT(place, n) ((place) ^= 1 << (n))

static inline void MUL(void) { YA = (uint16_t)(Y * A); NZ(Y); }
static inline void DIV(void) {
    uint32_t v = YA, x = X;
    V = Y >= X;
    HC = (Y & 15) >= (X & 15);
    if (Y < x << 1) { A = (uint8_t)(v / x); Y = (uint8_t)(v % x); }
    else { A = (uint8_t)(255 - (v - (x << 9)) / (256 - x)); Y = (uint8_t)(x + (v - (x << 9)) % (256 - x)); }
    NZ(A);
}
static inline void DAA(void) {
    if (C || A > 0x99) { A += 0x60; C = 1; }
    if (HC || (A & 15) > 9) A += 6;
    NZ(A);
}
static inline void DAS(void) {
    if (!C || A > 0x99) { A -= 0x60; C = 0; }
    if (!HC || (A & 15) > 9) A -= 6;
    NZ(A);
}
static inline void XCN(void) { A = NZ((uint8_t)(A << 4 | A >> 4)); }

static inline void PUSH(uint8_t v) { U8(0x100 + SP) = v; SP--; }
static inline uint8_t POP(void) { SP++; return U8(0x100 + SP); }
static inline uint8_t FLAGS(void) {
    return (uint8_t)(N << 7 | V << 6 | P << 5 | BREAK << 4 | HC << 3 | I << 2 | Z << 1 | C);
}
static inline void SET_FLAGS(uint8_t p) {
    N = p >> 7; V = p >> 6 & 1; P = p >> 5 & 1; BREAK = p >> 4 & 1; HC = p >> 3 & 1; I = p >> 2 & 1; Z = p >> 1 & 1; C = p & 1;
}

#define NOP() ((void)0)
#define RETURN_IRQ() return
void SLEEP(void);
void STOP(void);
void BRK(void);
void TCALL(int number);
