/* The 6502 and its relatives for a host's compiler: the registers, the flags and what the
 * statements of the C call. `ras rebuild` does not read this file. */
#pragma once
#include "retro.h"

extern uint8_t A, X, Y, S;
extern bool N, V, D, I, Z, C, T;

/* The memory: a byte at an address, one of the zero page, and a pointer there. */
uint8_t *byte_at(uint16_t address);
#define U8(address) (*byte_at((uint16_t)(address)))
#define S8(value) ((int8_t)(value))
#define U16(address) ((uint16_t)(U8(address) | U8((address) + 1) << 8))
#ifndef ZERO_PAGE
#define ZERO_PAGE 0
#endif
#define ZP(address) U8(ZERO_PAGE + (uint8_t)(address))
#define ZP16(address) ((uint16_t)(ZP(address) | ZP((address) + 1) << 8))

/* The NMOS part leaves the flags of the binary result after adding decimal numbers. */
#ifndef DECIMAL_FLAGS
#define DECIMAL_FLAGS ((void)0)
#endif

/* The zero and sign flags of a value, and the value. */
static inline uint8_t NZ(uint8_t v) { Z = v == 0; N = v >> 7; return v; }

static inline void ADC(uint8_t v) {
    uint16_t sum = (uint16_t)(A + v + C);
    if (D) {
        uint16_t low = (uint16_t)((A & 15) + (v & 15) + C);
        if (low > 9) low += 6;
        uint16_t all = (uint16_t)((A & 0xf0) + (v & 0xf0) + (low > 15 ? 16 : 0) + (low & 15));
        Z = (uint8_t)sum == 0;
        N = all >> 7 & 1;
        V = (~(A ^ v) & (A ^ all) & 0x80) != 0;
        if (all > 0x9f) all += 0x60;
        C = all > 0xff;
        A = (uint8_t)all;
        DECIMAL_FLAGS;
        return;
    }
    V = (~(A ^ v) & (A ^ sum) & 0x80) != 0;
    C = sum > 0xff;
    A = NZ((uint8_t)sum);
}

static inline void SBC(uint8_t v) {
    uint8_t a = A;
    bool d = D, borrow = !C;
    D = 0;
    ADC((uint8_t)~v);
    D = d;
    if (d) {
        int low = (a & 15) - (v & 15) - borrow, high = (a >> 4) - (v >> 4);
        if (low < 0) { low -= 6; high--; }
        if (high < 0) high -= 6;
        A = (uint8_t)(high << 4 | (low & 15));
        DECIMAL_FLAGS;
    }
}

static inline void CMP(uint8_t a, uint8_t v) { C = a >= v; NZ((uint8_t)(a - v)); }
static inline void BIT(uint8_t v) { Z = (A & v) == 0; N = v >> 7; V = v >> 6 & 1; }
static inline void BIT_Z(uint8_t v) { Z = (A & v) == 0; }
static inline void TST(uint8_t mask, uint8_t v) { Z = (mask & v) == 0; N = v >> 7; V = v >> 6 & 1; }

/* Shifts of a place, by way of the carry. */
static inline uint8_t asl(uint8_t v) { C = v >> 7; return NZ((uint8_t)(v << 1)); }
static inline uint8_t lsr(uint8_t v) { C = v & 1; return NZ(v >> 1); }
static inline uint8_t rol(uint8_t v) { bool c = C; C = v >> 7; return NZ((uint8_t)(v << 1 | c)); }
static inline uint8_t ror(uint8_t v) { bool c = C; C = v & 1; return NZ((uint8_t)(v >> 1 | c << 7)); }
#define CHANGE(place, how) do { uint8_t *at = &(place); *at = how(*at); } while (0)
#define ASL(place) CHANGE(place, asl)
#define LSR(place) CHANGE(place, lsr)
#define ROL(place) CHANGE(place, rol)
#define ROR(place) CHANGE(place, ror)
#ifdef HUC6280
#define TEST(v) BIT(v)
#define ALWAYS 0x10
#else
#define TEST(v) BIT_Z(v)
#define ALWAYS 0x30
#endif
#define TRB(place) do { uint8_t *at = &(place); TEST(*at); *at &= (uint8_t)~A; } while (0)
#define TSB(place) do { uint8_t *at = &(place); TEST(*at); *at |= A; } while (0)

#define BIT_OF(place, n) ((place) >> (n) & 1)
#define SET_BIT(place, n) ((place) |= 1 << (n))
#define CLEAR_BIT(place, n) ((place) &= (uint8_t)~(1 << (n)))
#define SWAP(a, b) do { uint8_t was = (a); (a) = (b); (b) = was; } while (0)

static inline void PUSH(uint8_t v) { U8(ZERO_PAGE + 0x100 + S) = v; S--; }
static inline uint8_t PULL(void) { S++; return U8(ZERO_PAGE + 0x100 + S); }
static inline uint8_t FLAGS(void) { return (uint8_t)(N << 7 | V << 6 | ALWAYS | D << 3 | I << 2 | Z << 1 | C); }
static inline void SET_FLAGS(uint8_t p) { N = p >> 7; V = p >> 6 & 1; D = p >> 3 & 1; I = p >> 2 & 1; Z = p >> 1 & 1; C = p & 1; }

#define NOP(...) ((void)0)
#define RETURN_IRQ() return
void BRK(uint8_t number);

/* What the NMOS part does by accident, two instructions in one. */
#define SLO(place) do { ASL(place); NZ(A |= (place)); } while (0)
#define RLA(place) do { ROL(place); NZ(A &= (place)); } while (0)
#define SRE(place) do { LSR(place); NZ(A ^= (place)); } while (0)
#define RRA(place) do { ROR(place); ADC(place); } while (0)
#define DCP(place) do { (place)--; CMP(A, (place)); } while (0)
#define ISC(place) do { (place)++; SBC(place); } while (0)
#define LAX(v) do { A = X = NZ(v); } while (0)
#define LXA(v) LAX(v)
#define ANC(v) do { NZ(A &= (v)); C = N; } while (0)
#define ALR(v) do { A &= (v); LSR(A); } while (0)
#define ARR(v) do { A &= (v); A = NZ((uint8_t)(A >> 1 | C << 7)); C = A >> 6 & 1; V = (A >> 6 ^ A >> 5) & 1; } while (0)
#define AXS(v) do { uint8_t both = A & X; CMP(both, (v)); X = (uint8_t)(both - (v)); } while (0)
void XAA(uint8_t v);
#define AHX(place) ((void)&(place))
#define SHX(place) ((void)&(place))
#define SHY(place) ((void)&(place))
#define TAS(place) ((void)&(place))
#define LAS(v) do { A = X = S = NZ((v) & S); } while (0)

/* The PC Engine's part: the video chip's three ports, the banks, the block copies, the clock. */
void VDC_SELECT(uint8_t v);
void VDC_LOW(uint8_t v);
void VDC_HIGH(uint8_t v);
void SET_BANK(uint8_t parts);
void GET_BANK(uint8_t parts);
void COPY(uint16_t from, uint16_t to, uint16_t count);
void COPY_DOWN(uint16_t from, uint16_t to, uint16_t count);
void COPY_TO_PORT(uint16_t from, uint16_t to, uint16_t count);
void COPY_TO_PAIR(uint16_t from, uint16_t to, uint16_t count);
void COPY_FROM_PAIR(uint16_t from, uint16_t to, uint16_t count);
void SLOW(void);
void FAST(void);
