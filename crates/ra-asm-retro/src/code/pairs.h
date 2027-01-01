/* The registers of the 8080's relatives, by themselves and in pairs, on a host whose low byte is
 * the first. `ras rebuild` does not read this file. */
#pragma once
#include "retro.h"

typedef union {
    uint16_t pair;
    struct { uint8_t low, high; } half;
} Pair;

extern uint8_t A;
extern Pair bc, de, hl;
extern uint16_t SP;
extern bool Z, CY, N, HC;

#define BC bc.pair
#define B bc.half.high
#define C bc.half.low
#define DE de.pair
#define D de.half.high
#define E de.half.low
#define HL hl.pair
#define H hl.half.high
#define L hl.half.low

/* The memory: a byte at an address, and a pair of them. */
uint8_t *byte_at(uint16_t address);
#define U8(address) (*byte_at((uint16_t)(address)))
#define S8(value) ((int8_t)(value))
typedef struct __attribute__((packed)) { uint16_t v; } Two;
#define U16(address) (((Two *)byte_at((uint16_t)(address)))->v)

#define BIT(value, n) ((value) >> (n) & 1)
#define SET_BIT(place, n) ((place) |= 1 << (n))
#define CLEAR_BIT(place, n) ((place) &= (uint8_t)~(1 << (n)))

static inline void PUSH(uint16_t v) { SP -= 2; U8(SP + 1) = v >> 8; U8(SP) = (uint8_t)v; }
static inline uint16_t POP(void) { uint16_t v = (uint16_t)(U8(SP) | U8(SP + 1) << 8); SP += 2; return v; }

/* A place that is changed by a function of its value. */
#define CHANGE(place, how) do { uint8_t *at = &(place); *at = how(*at); } while (0)

#define NOP() ((void)0)
#define RETURN_IRQ() return
void DI(void);
void EI(void);
void HALT(void);
