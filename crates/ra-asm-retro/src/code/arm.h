/* The ARM7TDMI for a host's compiler: the registers, the flags and what the statements of the C
 * call. `ras rebuild` does not read this file. */
#pragma once
#include "retro.h"

/* Which of the two instruction sets a function is in. */
#define ARM
#define THUMB

extern uint32_t reg[16];
extern bool N, Z, C, V;
#define r0 reg[0]
#define r1 reg[1]
#define r2 reg[2]
#define r3 reg[3]
#define r4 reg[4]
#define r5 reg[5]
#define r6 reg[6]
#define r7 reg[7]
#define r8 reg[8]
#define r9 reg[9]
#define r10 reg[10]
#define r11 reg[11]
#define r12 reg[12]
#define r13 reg[13]
#define r14 reg[14]
#define r15 reg[15]
/* The stack, where an instruction of THUMB can mean no other register. */
#define sp reg[13]

/* What the program counter gives an instruction: the address of the instruction and 8 more, or 4
 * more in THUMB. The number has to be that one. */
#define HERE(address) ((uint32_t)(address))
#define SIGNED(value) ((int32_t)(value))

/* The memory. A load of a word turns it if the address is not a whole number of words, and one of
 * half a word likewise; a store is to the whole number below. */
uint8_t *mem_at(uint32_t address);
typedef struct __attribute__((packed)) { uint16_t v; } Two;
typedef struct __attribute__((packed)) { uint32_t v; } Four;
static inline uint32_t m32_(uint32_t a) {
    uint32_t v = ((Four *)mem_at(a & ~3u))->v, by = (a & 3) * 8;
    return by ? v >> by | v << (32 - by) : v;
}
static inline uint32_t m16_(uint32_t a) {
    uint32_t v = ((Two *)mem_at(a & ~1u))->v;
    return a & 1 ? v >> 8 | v << 24 : v;
}
static inline uint32_t ms16_(uint32_t a) {
    return a & 1 ? (uint32_t)(int8_t)*mem_at(a) : (uint32_t)(int16_t)((Two *)mem_at(a))->v;
}
#define M32(address) m32_(address)
#define M16(address) m16_(address)
#define M8(address) ((uint32_t)*mem_at(address))
#define MS16(address) ms16_(address)
#define MS8(address) ((uint32_t)(int8_t)*mem_at(address))
#define SET32(address, value) do { uint32_t a_ = (address); ((Four *)mem_at(a_ & ~3u))->v = (value); } while (0)
#define SET16(address, value) do { uint32_t a_ = (address); ((Two *)mem_at(a_ & ~1u))->v = (uint16_t)(value); } while (0)
#define SET8(address, value) do { uint32_t a_ = (address); *mem_at(a_) = (uint8_t)(value); } while (0)
/* The address a register has, which then moves on. */
static inline uint32_t post_(uint32_t *r, uint32_t to) { uint32_t at = *r; *r = to; return at; }
#define POST_ADD(r, n) post_(&(r), (r) + (n))
#define POST_SUB(r, n) post_(&(r), (r) - (n))

/* Shifts as the processor does them: by a register it is the register's low byte, and 32 places
 * or more are not nothing. With _C the bit that is shifted out last is kept for LOGIC. */
static bool carry_;
static inline uint32_t lsl_(uint32_t v, uint32_t n, bool keep) {
    n &= 0xff;
    if (!n) return v;
    if (keep) carry_ = n <= 32 ? v >> (32 - n) & 1 : 0;
    return n < 32 ? v << n : 0;
}
static inline uint32_t lsr_(uint32_t v, uint32_t n, bool keep) {
    n &= 0xff;
    if (!n) return v;
    if (keep) carry_ = n <= 32 ? v >> (n - 1) & 1 : 0;
    return n < 32 ? v >> n : 0;
}
static inline uint32_t asr_(uint32_t v, uint32_t n, bool keep) {
    n &= 0xff;
    if (!n) return v;
    if (n > 32) n = 32;
    if (keep) carry_ = v >> (n - 1) & 1;
    return (uint32_t)((int32_t)v >> (n < 32 ? n : 31));
}
static inline uint32_t ror_(uint32_t v, uint32_t n, bool keep) {
    n &= 0xff;
    if (!n) return v;
    n &= 31;
    if (keep) carry_ = n ? v >> (n - 1) & 1 : v >> 31;
    return n ? v >> n | v << (32 - n) : v;
}
static inline uint32_t rrx_(uint32_t v, bool keep) {
    if (keep) carry_ = v & 1;
    return (uint32_t)C << 31 | v >> 1;
}
#define LSL(v, n) lsl_(v, n, 0)
#define LSR(v, n) lsr_(v, n, 0)
#define ASR(v, n) asr_(v, n, 0)
#define ROR(v, n) ror_(v, n, 0)
#define RRX(v) rrx_(v, 0)
#define LSR32(v) lsr_(v, 32, 0)
#define ASR32(v) asr_(v, 32, 0)
#define LSL_C(v, n) lsl_(v, n, 1)
#define LSR_C(v, n) lsr_(v, n, 1)
#define ASR_C(v, n) asr_(v, n, 1)
#define ROR_C(v, n) ror_(v, n, 1)
#define RRX_C(v) rrx_(v, 1)
#define LSR32_C(v) lsr_(v, 32, 1)
#define ASR32_C(v) asr_(v, 32, 1)
/* A number that is more than a byte was turned to where it is, and its top bit is the carry. */
static inline uint32_t imm_c_(uint32_t v) { if (v > 0xff) carry_ = v >> 31; return v; }
#define IMM_C(v) imm_c_(v)

/* A value with the flags it leaves: the sign, whether it is nothing, and the carry of its shift. */
static inline uint32_t logic_(uint32_t v) { N = v >> 31; Z = !v; C = carry_; return v; }
#define LOGIC(value) (carry_ = C, logic_(value))
#define TST(a, b) ((void)LOGIC((a) & (b)))
#define TEQ(a, b) ((void)LOGIC((a) ^ (b)))

/* Sums and differences with all four flags. The carry of a difference is set where nothing was
 * borrowed. */
static inline uint32_t adds_(uint32_t a, uint32_t b, bool c) {
    uint64_t wide = (uint64_t)a + b + c;
    uint32_t sum = (uint32_t)wide;
    N = sum >> 31; Z = !sum; C = wide >> 32; V = (~(a ^ b) & (a ^ sum)) >> 31;
    return sum;
}
#define ADDS(a, b) adds_(a, b, 0)
#define ADCS(a, b) adds_(a, b, C)
#define SUBS(a, b) adds_(a, ~(uint32_t)(b), 1)
#define SBCS(a, b) adds_(a, ~(uint32_t)(b), C)
#define NEGS(value) SUBS(0, value)
#define CMP(a, b) ((void)SUBS(a, b))
#define CMN(a, b) ((void)ADDS(a, b))

/* Products: of 32 bits, or of 64 in two registers, the low one first. */
static inline uint32_t muls_(uint32_t v) { N = v >> 31; Z = !v; return v; }
#define MULS(a, b) muls_((a) * (b))
#define MLAS(a, b, more) muls_((a) * (b) + (more))
#define LONG_(low, high, product, flags) do { \
    uint64_t p_ = (product); (low) = (uint32_t)p_; (high) = (uint32_t)(p_ >> 32); \
    if (flags) { N = p_ >> 63; Z = !p_; } } while (0)
#define BOTH_(low, high) ((uint64_t)(high) << 32 | (low))
#define SIGNED_(a, b) ((uint64_t)((int64_t)(int32_t)(a) * (int32_t)(b)))
#define UMULL(low, high, a, b) LONG_(low, high, (uint64_t)(a) * (b), 0)
#define UMLAL(low, high, a, b) LONG_(low, high, (uint64_t)(a) * (b) + BOTH_(low, high), 0)
#define SMULL(low, high, a, b) LONG_(low, high, SIGNED_(a, b), 0)
#define SMLAL(low, high, a, b) LONG_(low, high, SIGNED_(a, b) + BOTH_(low, high), 0)
#define UMULLS(low, high, a, b) LONG_(low, high, (uint64_t)(a) * (b), 1)
#define UMLALS(low, high, a, b) LONG_(low, high, (uint64_t)(a) * (b) + BOTH_(low, high), 1)
#define SMULLS(low, high, a, b) LONG_(low, high, SIGNED_(a, b), 1)
#define SMLALS(low, high, a, b) LONG_(low, high, SIGNED_(a, b) + BOTH_(low, high), 1)

/* A register and the memory change places. */
static inline uint32_t swp_(uint32_t a, uint32_t v) { uint32_t was = m32_(a); SET32(a, v); return was; }
static inline uint32_t swpb_(uint32_t a, uint32_t v) { uint32_t was = *mem_at(a); *mem_at(a) = (uint8_t)v; return was; }
#define SWP(address, value) swp_(address, value)
#define SWPB(address, value) swpb_(address, value)

/* What THUMB does to one register with another, with the flags. */
#define ADDS_TO(d, v) ((d) = ADDS(d, v))
#define SUBS_TO(d, v) ((d) = SUBS(d, v))
#define ADCS_TO(d, v) ((d) = ADCS(d, v))
#define SBCS_TO(d, v) ((d) = SBCS(d, v))
#define ANDS_TO(d, v) ((d) = LOGIC((d) & (v)))
#define EORS_TO(d, v) ((d) = LOGIC((d) ^ (v)))
#define ORRS_TO(d, v) ((d) = LOGIC((d) | (v)))
#define BICS_TO(d, v) ((d) = LOGIC((d) & ~(v)))
#define MULS_TO(d, v) ((d) = MULS(d, v))
#define LSL_TO(d, n) ((d) = LSL(d, n))
#define LSR_TO(d, n) ((d) = LSR(d, n))
#define ASR_TO(d, n) ((d) = ASR(d, n))
#define ROR_TO(d, n) ((d) = ROR(d, n))
#define LSLS_TO(d, n) ((d) = LOGIC(LSL_C(d, n)))
#define LSRS_TO(d, n) ((d) = LOGIC(LSR_C(d, n)))
#define ASRS_TO(d, n) ((d) = LOGIC(ASR_C(d, n)))
#define RORS_TO(d, n) ((d) = LOGIC(ROR_C(d, n)))

/* The registers of a list, each a bit of it, to the memory or from it: the lowest register at the
 * lowest address. I is upwards and D downwards, A at the address and B past it first; with _W the
 * register keeps where it got to. USER_ is of the registers a program has that is no part of the
 * system, or with the program counter in the list the way back from the system. */
static inline void stm_(unsigned rn, uint32_t list, bool before, bool up, bool keeps) {
    uint32_t base = reg[rn], bytes = 4 * (uint32_t)__builtin_popcount(list & 0xffff);
    uint32_t low = up ? base : base - bytes, at = (before == up ? low + 4 : low) & ~3u;
    uint32_t after = up ? base + bytes : base - bytes;
    bool first = true;
    for (unsigned n = 0; n < 16; n++) {
        if (!(list >> n & 1)) continue;
        ((Four *)mem_at(at))->v = n == rn && !first && keeps ? after : reg[n];
        at += 4;
        first = false;
    }
    if (keeps) reg[rn] = after;
}
static inline void ldm_(unsigned rn, uint32_t list, bool before, bool up, bool keeps) {
    uint32_t base = reg[rn], bytes = 4 * (uint32_t)__builtin_popcount(list & 0xffff);
    uint32_t low = up ? base : base - bytes, at = (before == up ? low + 4 : low) & ~3u;
    if (keeps) reg[rn] = up ? base + bytes : base - bytes;
    for (unsigned n = 0; n < 16; n++) {
        if (!(list >> n & 1)) continue;
        reg[n] = ((Four *)mem_at(at))->v;
        at += 4;
    }
}
#define STMDA(r, list) stm_(&(r) - reg, list, 0, 0, 0)
#define STMIA(r, list) stm_(&(r) - reg, list, 0, 1, 0)
#define STMDB(r, list) stm_(&(r) - reg, list, 1, 0, 0)
#define STMIB(r, list) stm_(&(r) - reg, list, 1, 1, 0)
#define STMDA_W(r, list) stm_(&(r) - reg, list, 0, 0, 1)
#define STMIA_W(r, list) stm_(&(r) - reg, list, 0, 1, 1)
#define STMDB_W(r, list) stm_(&(r) - reg, list, 1, 0, 1)
#define STMIB_W(r, list) stm_(&(r) - reg, list, 1, 1, 1)
#define LDMDA(r, list) ldm_(&(r) - reg, list, 0, 0, 0)
#define LDMIA(r, list) ldm_(&(r) - reg, list, 0, 1, 0)
#define LDMDB(r, list) ldm_(&(r) - reg, list, 1, 0, 0)
#define LDMIB(r, list) ldm_(&(r) - reg, list, 1, 1, 0)
#define LDMDA_W(r, list) ldm_(&(r) - reg, list, 0, 0, 1)
#define LDMIA_W(r, list) ldm_(&(r) - reg, list, 0, 1, 1)
#define LDMDB_W(r, list) ldm_(&(r) - reg, list, 1, 0, 1)
#define LDMIB_W(r, list) ldm_(&(r) - reg, list, 1, 1, 1)
#define USER_STMDA(r, list) STMDA(r, list)
#define USER_STMIA(r, list) STMIA(r, list)
#define USER_STMDB(r, list) STMDB(r, list)
#define USER_STMIB(r, list) STMIB(r, list)
#define USER_STMDA_W(r, list) STMDA_W(r, list)
#define USER_STMIA_W(r, list) STMIA_W(r, list)
#define USER_STMDB_W(r, list) STMDB_W(r, list)
#define USER_STMIB_W(r, list) STMIB_W(r, list)
#define USER_LDMDA(r, list) LDMDA(r, list)
#define USER_LDMIA(r, list) LDMIA(r, list)
#define USER_LDMDB(r, list) LDMDB(r, list)
#define USER_LDMIB(r, list) LDMIB(r, list)
#define USER_LDMDA_W(r, list) LDMDA_W(r, list)
#define USER_LDMIA_W(r, list) LDMIA_W(r, list)
#define USER_LDMDB_W(r, list) LDMDB_W(r, list)
#define USER_LDMIB_W(r, list) LDMIB_W(r, list)
/* The stack of THUMB: the eight low registers of a list, and the way back or the place to go. */
#define PUSH(list) stm_(13, list, 1, 0, 1)
#define PUSH_LR(list) stm_(13, (list) | 0x4000, 1, 0, 1)
#define POP(list) ldm_(13, list, 0, 1, 1)
#define POP_PC(list) do { ldm_(13, (list) | 0x8000, 0, 1, 1); return; } while (0)

/* The status: the flags, whether interrupts are let in, and the mode. The first number of a SET
 * is which of its four bytes are written, the flags being 8. */
uint32_t CPSR(void);
uint32_t SPSR(void);
void SET_CPSR(unsigned bytes, uint32_t value);
void SET_SPSR(unsigned bytes, uint32_t value);
/* A call of the system, by its number. */
void SWI(uint32_t number);

/* Ways out of a function. BX goes to an address whose lowest bit says that THUMB is there, and
 * RETURN is that with the register a call leaves its way back in; GO stays in the instruction set
 * it is in. The others are back from a call of the system and from an interrupt. */
void go_(uint32_t address);
#define GO(address) do { go_(address); return; } while (0)
#define GO_BACK(address) GO(address)
#define BX(address) GO(address)
#define RETURN() return
#define RETURN_ARM() return
#define RETURN_THUMB() return
#define RETURN_SWI() return
#define RETURN_IRQ(back) return
/* The halves of a call of THUMB where they are apart. */
#define SET_LR(address) (r14 = (address))
#define CALL_LR(away) go_(r14 + (away))
